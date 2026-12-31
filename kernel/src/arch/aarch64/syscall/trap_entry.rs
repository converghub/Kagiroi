#[unsafe(no_mangle)]
/// # Safety
///
/// `frame` must point to the trap frame saved by the AArch64 EL0 sync vector.
pub unsafe extern "C" fn sync_el0_rust(frame: *mut TrapFrame, esr: u64, far: u64) {
    let tf = unsafe { &mut *frame };
    let ec = (esr >> 26) & 0x3f;
    #[cfg(kagiroi_linux_personality_active)]
    static LINUX_DISPATCH_TTBR_RETAIN_LOG: AtomicU32 = AtomicU32::new(0);
    let current_pid = crate::proc::current_pid();
    // SVC from AArch64 EL0
    if ec == 0x15 {
        let nr = tf.x(8) as usize; // x8 = syscall number
        #[cfg(kagiroi_linux_personality_active)]
        let Some(filtered) = crate::proc::call_filter_active::before_syscall(current_pid, nr, tf) else {
            return;
        };
        // Experimental native scope: a set scope removes whole native classes
        // before any handler reads user memory or a capability.
        if nr >= abi::native_scope::NATIVE_SCOPE_FIRST_NATIVE_V1
            && let Some(pid) = current_pid
            && !crate::proc::native_scope::NATIVE_SCOPES.admits_call(
                pid,
                nr,
                &core::array::from_fn(|i| tf.x(i)),
            )
        {
            crate::proc::native_scope::note_denial(pid, nr);
            tf.set_x(0, (-abi::errno::EPERM) as u64);
            return;
        }
        // Experimental SVC redirect: a selected personality call returns to the
        // execution's own handler after any filter above has admitted it.
        if nr < abi::native_scope::NATIVE_SCOPE_FIRST_NATIVE_V1
            && let Some(pid) = current_pid
            && svc_redirect_enter(pid, nr, tf)
        {
            return;
        }
        crate::stop::stamp_progress(
            abi::stop_record::ProgressPhase::SyscallDispatch,
            Some(nr as u64),
        );
        if let Some(pid) = current_pid {
            let _ = handoff_consume_syscall_budget_on_trap(pid, nr);
        } else {
            let _ = handoff_disarm_current_core();
        }
        LAST_SYSCALL_NR.store(nr as u32, Ordering::Relaxed);
        if let Some(pid) = current_pid {
            LAST_SYSCALL_PID.store(pid, Ordering::Relaxed);
        }
        // Reserve address pins for the current task’s admitted low calls.
        // Keep its temporary address scope inside the same number route; native
        // handlers retain their own permission/usercopy/image validation below.
        #[cfg(kagiroi_linux_personality_active)]
        let handled_linux = crate::proc::resident_call::dispatch_trap(tf, nr, current_pid, |tf, call| {
            // exit/exit_group retire the current address space. A temporary TTBR0
            // scope pins that very address identity and prevents its release writer
            // from being acquired. These syscalls take no user pointer arguments;
            // clear_child_tid has its own exact usercopy scope, closed before release.
            // Address-free descriptor operations, signal send and identity queries use
            // registers and Kernel-owned state. Unrecognized calls retain the scope.
            let installed_scope = call.address_scope(tf.x(1), |pid| {
                let scope = match crate::arch::aarch64::usermode::enter_ttbr0_for_pid(pid) {
                    Ok(scope) => scope,
                    Err(_) => crate::arch::aarch64::usermode::context::fail_stop_scoped_ttbr0_transition(),
                };
                (pid, scope)
            });
            let handled_linux = crate::proc::resident_call::dispatch(tf, call);
            let retained_scope = match installed_scope {
                Some((pid, installed_ttbr0)) => match crate::proc::current_pid() {
                    Some(current) if current == pid => {
                        installed_ttbr0.restore_infallible();
                        None
                    }
                    Some(current) => {
                        let successor = match crate::arch::aarch64::usermode::context::
                            capture_installed_ttbr0_successor_receipt()
                        {
                            Ok(successor) => successor,
                            Err(_) => installed_ttbr0.fail_stop(),
                        };
                        installed_ttbr0.disarm_and_release_infallible(successor);
                        Some((pid, current))
                    }
                    None => installed_ttbr0.fail_stop(),
                },
                None => None,
            };
            if let Some((pid, current)) = retained_scope
                && crate::log::linux_syscall_trace_enabled()
            {
                let n = LINUX_DISPATCH_TTBR_RETAIN_LOG.fetch_add(1, Ordering::Relaxed);
                if n < 32 {
                    let _ = writeln!(
                        UartWriter,
                        "[LINUX][TTBR0] retain prev_restore=0 pid_before={} pid_after={}",
                        pid, current
                    );
                }
            }
            if handled_linux {
                linux_dispatch_handoff_if_current_blocked(tf, current_pid, nr);
            }
            handled_linux
        });
        #[cfg(kagiroi_linux_personality_active)]
        if handled_linux {
            return;
        }
        #[cfg(kagiroi_linux_personality_active)]
        if filtered {
            tf.set_x(0, -abi::errno::ENOSYS as u64);
            return;
        }
        match nr {
            syscall::SYS_WRITE => {
                let fd = tf.x(0);
                let buf = tf.x(1);
                let count = tf.x(2);
                let ret = sys_write_uart(fd, buf, count);
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_READ => {
                let fd = tf.x(0);
                let buf = tf.x(1);
                let count = tf.x(2);
                let ret = sys_read_uart(fd, buf, count);
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_GETPID => {
                let ret = sys_getpid();
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_GET_SCANCODE => {
                let sc = pop_scancode_queue();
                let n = SYS_GET_SC_LOG.fetch_add(1, Ordering::Relaxed);
                if n < 16 || sc != 0 {
                    let _ = writeln!(
                        UartWriter,
                        "[IRQ] sys_get_scancode sample={} available={} content=<redacted>",
                        n + 1,
                        (sc != 0) as u8
                    );
                }
                tf.set_x(0, sc as u64);
                return;
            }
            syscall::SYS_EXIT => {
                let status = tf.x(0);
                let _ = writeln!(UartWriter, "[EXIT] user status={}", status);
                crate::stop::kernel_stop(
                    abi::stop_record::StopClass::Invariant,
                    crate::stop::SyscallStopReason::NativeExitWithoutDispatch,
                    &[crate::stop::held(crate::stop::held_key::STATUS, status)],
                );
            }
            syscall::SYS_MMAP => {
                let ret = sys_mmap(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_MUNMAP => {
                let ret = sys_munmap(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_MPROTECT => {
                let ret = sys_mprotect(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_CLAIM => {
                let ret = sys_exo_claim(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_GRANT => {
                let ret = sys_exo_grant(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_EVENTTX_OBSERVE_V1 => {
                let result = sys_exo_eventtx_observe_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2 => {
                let result = sys_exo_iommu_activation_prepare_v2(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_ACTIVATION_MAPPING_V2 => {
                let result = sys_exo_iommu_activation_mapping_v2(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2 => {
                let result = sys_exo_iommu_activation_device_v2(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_EVENTTX_PROJECTION_V1 => {
                let result = sys_exo_eventtx_projection_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_REVOKE => {
                let ret = sys_exo_revoke(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_CREATE_ENV_V3 => {
                let ret =
                    sys_exo_create_env_v3(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_CREATE_ENV_V3_RECONCILE => {
                let ret = sys_exo_create_env_v3_reconcile(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE => {
                let ret = sys_exo_create_bootstrap_initial_image_reconcile(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE => {
                let ret = sys_exo_create_bootstrap_initial_image(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_INITIAL_IMAGE_PREPARED => {
                let ret = sys_exo_initial_image_prepared(tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SPAWN_ENDPOINT_BIND => {
                let ret = sys_exo_spawn_endpoint_bind(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_INITIAL_IMAGE_QUARANTINE => {
                let ret = sys_exo_initial_image_quarantine(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SET_ENTRY => {
                let ret = sys_exo_set_entry(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_INITIAL_SERVICE_V1 => {
                let ret = sys_exo_linux_initial_user_v1(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5), true);
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_INITIAL_USER_V1 => {
                let ret = sys_exo_linux_initial_user_v1(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5), false);
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_PROC_IMAGE_ENROLL => {
                let ret = sys_exo_linux_proc_image_enroll(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ROOTFS_READ_AT => {
                let mode = tf.x(5);
                #[cfg(kagiroi_linux_personality_active)]
                if matches!(
                    mode,
                    abi::rootfs::READ_ARCHIVE_MEMBER_MODE_V2
                        | abi::rootfs::READ_GLOBAL_BOUND_MODE_V1
                ) {
                    let ret = sys_exo_rootfs_read_bound(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), mode);
                    tf.set_x(0, ret as u64);
                    return;
                }
                let _ = mode;
                // Neither retired unbound/clocked forms nor a disabled
                // Linux personality can supply boot bytes here.
                tf.set_x(4, 0);
                tf.set_x(0, (-errno::EINVAL) as u64);
                return;
            }
            syscall::SYS_EXO_BOOT_WALLCLOCK_BASE_V1 => {
                let result = if (0..6).all(|i| tf.x(i) == 0) {
                    crate::arch::aarch64::timer::boot_wallclock_base_seconds() as isize
                } else {
                    -errno::EINVAL
                };
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_MACHINE_POWER_V1 => {
                let ret = crate::arch::aarch64::machine_power::sys_exo_machine_power_v1(
                    tf.x(0),
                    [tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5)],
                );
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(feature = "aarch64-live-kernel")]
            syscall::SYS_EXO_KERNEL_CODE_V1 => {
                let ret = crate::arch::aarch64::live_code::syscall(
                    current_pid,
                    [tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5)],
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SVC_REDIRECT_V1 => {
                let Some(pid) = current_pid else {
                    tf.set_x(0, (-abi::errno::EPERM) as u64);
                    return;
                };
                match tf.x(0) {
                    abi::svc_redirect::SVC_REDIRECT_OP_RETURN_V1 if (2..6).all(|i| tf.x(i) == 0) => {
                        if let Err(errno) = svc_redirect_return(pid, tf.x(1), tf) {
                            tf.set_x(0, errno as u64);
                        }
                    }
                    abi::svc_redirect::SVC_REDIRECT_OP_REGISTER_V1
                        if tf.x(2) as usize
                            == core::mem::size_of::<abi::svc_redirect::SvcRedirectConfigV1>()
                            && (3..6).all(|i| tf.x(i) == 0) =>
                    {
                        let mut raw =
                            [0u8; core::mem::size_of::<abi::svc_redirect::SvcRedirectConfigV1>()];
                        let result = if copy_unlocked_from_user(tf.x(1), &mut raw).is_err() {
                            -abi::errno::EFAULT
                        } else {
                            // SAFETY: plain repr(C) integers; every bit pattern is a value.
                            let config = unsafe {
                                core::ptr::read_unaligned(
                                    raw.as_ptr().cast::<abi::svc_redirect::SvcRedirectConfigV1>(),
                                )
                            };
                            crate::proc::svc_redirect::register(pid, config)
                                .map_or_else(|errno| errno, |()| 0)
                        };
                        tf.set_x(0, result as u64);
                    }
                    abi::svc_redirect::SVC_REDIRECT_OP_STACK_V1 if (3..6).all(|i| tf.x(i) == 0) => {
                        let (base, len) = (tf.x(1), tf.x(2));
                        let result = match abi::svc_redirect::SvcRedirectStackV1::new(base, len) {
                            Some(stack) if validate_user_range(base, len as usize) => {
                                crate::proc::svc_redirect::register_stack(pid, stack)
                                    .map_or_else(|errno| errno, |()| 0)
                            }
                            _ => -abi::errno::EINVAL,
                        };
                        tf.set_x(0, result as u64);
                    }
                    abi::svc_redirect::SVC_REDIRECT_OP_CLEAR_V1 if (1..6).all(|i| tf.x(i) == 0) => {
                        crate::proc::svc_redirect::SVC_REDIRECTS.clear(pid);
                        tf.set_x(0, 0);
                    }
                    _ => tf.set_x(0, (-abi::errno::EINVAL) as u64),
                }
                return;
            }
            syscall::SYS_EXO_NATIVE_SCOPE_V1 => {
                let result = match (current_pid, tf.x(0)) {
                    (Some(pid), abi::native_scope::NATIVE_SCOPE_OP_NARROW_SELF_V1)
                        if (2..6).all(|i| tf.x(i) == 0) =>
                    {
                        crate::proc::native_scope::NATIVE_SCOPES
                            .narrow(pid, tf.x(1))
                            .map_or_else(|errno| errno, |scope| scope as isize)
                    }
                    (Some(pid), abi::native_scope::NATIVE_SCOPE_OP_SET_CREATED_V1)
                        if (3..6).all(|i| tf.x(i) == 0) =>
                    {
                        native_scope_set_created(pid, tf.x(1), tf.x(2))
                    }
                    (Some(pid), abi::native_scope::NATIVE_SCOPE_OP_QUERY_SELF_V1)
                        if (1..6).all(|i| tf.x(i) == 0) =>
                    {
                        crate::proc::native_scope::NATIVE_SCOPES.query(pid) as isize
                    }
                    _ => -abi::errno::EINVAL,
                };
                tf.set_x(0, result as u64);
                return;
            }
            syscall::SYS_EXO_RANDOM_BYTES_V1 => {
                let result = crate::arch::aarch64::entropy::native_random_bytes(
                    tf.x(0),
                    tf.x(1) as usize,
                    [
                        tf.x(2) as usize,
                        tf.x(3) as usize,
                        tf.x(4) as usize,
                        tf.x(5) as usize,
                    ],
                );
                tf.set_x(0, result as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_FIDO_DIAGNOSTIC_V1 => {
                let ret = crate::arch::aarch64::fido_console::diagnostic_transfer(
                    current_pid,
                    [tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5)],
                );
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_ROOTFS_METADATA_V1 => {
                let ret = sys_exo_rootfs_metadata_v1(core::array::from_fn(|i| tf.x(i)));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_MAPPING_LEASE_BIND => {
                let feature_enabled =
                    abi::version::exo_abi_feature_word_for_arch(abi::version::EXO_ABI_ARCH_AARCH64)
                        & abi::version::EXO_ABI_FEATURE_PINNED_MAPPING_LEASE_V1
                        != 0;
                let ret = if feature_enabled {
                    sys_exo_mapping_lease_bind(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5))
                } else {
                    // M1a compiles the bounded registry and AArch64 adapter,
                    // but remains externally unavailable until mutation-path
                    // and invalidation transport coverage are complete.
                    -errno::ENOSYS
                };
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_BIND => {
                let answer = sys_exo_execution_lifecycle_bind_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT => {
                let answer = sys_exo_execution_lifecycle_offer_submit_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE => {
                let answer = sys_exo_execution_lifecycle_endpoint_dequeue_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK => {
                let answer = sys_exo_execution_lifecycle_endpoint_ack_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE => {
                let answer = sys_exo_execution_lifecycle_creator_dequeue_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK => {
                let answer = sys_exo_execution_lifecycle_creator_ack_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY => {
                let answer = sys_exo_protected_endpoint_local_projection_verify_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE => {
                let ret = sys_exo_commit_local_initial_image(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_OPAQUE_UART_RX_LEASE_V1 => {
                let ret = crate::arch::aarch64::uart_rx_lease::sys_exo_opaque_uart_rx_lease_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1 => {
                let ret = sys_exo_linux_compat_ephemeral_private_file_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SET_PGFAULT => {
                let ret = sys_exo_set_pgfault(tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SET_PGFAULT_V1 => {
                let ret = sys_exo_set_pgfault_v1(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_PGFAULT_RETURN => match sys_exo_pgfault_return(tf) {
                Ok(()) => return,
                Err(ret) => {
                    tf.set_x(0, ret as u64);
                    return;
                }
            },
            syscall::SYS_EXO_YIELD_TO => {
                let ret = sys_exo_yield_to(tf, tf.x(0));
                if ret != 0 {
                    tf.set_x(0, ret as u64);
                }
                return;
            }
            syscall::SYS_EXO_SCHED_HANDOFF => {
                let ret = sys_exo_sched_handoff(tf, tf.x(0), tf.x(1));
                if ret != 0 {
                    tf.set_x(0, ret as u64);
                }
                return;
            }
            syscall::SYS_EXO_WAIT => {
                let ret = sys_exo_wait(tf, tf.x(0), tf.x(1), tf.x(2));
                if ret != 0 {
                    tf.set_x(0, ret as u64);
                }
                return;
            }
            syscall::SYS_EXO_KILL => {
                let ret = sys_exo_kill(tf, tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ABORT_ENV => {
                let ret = sys_exo_abort_initial_image(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ABORT_ENV_RECONCILE => {
                let ret = sys_exo_abort_initial_image_reconcile(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_COMMIT_ENV => {
                let ret = sys_exo_commit_initial_image_v2(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_WAITSET_WAIT => {
                let before = crate::proc::current_pid();
                let ret = sys_exo_waitset_wait(tf, tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                let after = crate::proc::current_pid();
                if before == after {
                    tf.set_x(0, ret as u64);
                }
                return;
            }
            syscall::SYS_EXO_WAITSET_CTL => {
                let ret = sys_exo_waitset_ctl(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_SET_NEXT => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_ALLOC_AND_MAP => {
                let ret = sys_exo_alloc_and_map(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_INITIAL_IMAGE_FILE_RANGE_V1 => {
                tf.set_x(0, sys_exo_initial_image_file_range(tf.x(0), tf.x(1), tf.x(2), tf.x(3)) as u64);
                return;
            }
            syscall::SYS_EXO_MEMCPY => {
                let ret = sys_exo_memcpy(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_PAGE_MAP => {
                let ret = sys_exo_page_map(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_PT_COMMIT => {
                let ret = sys_exo_pt_commit(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_LEASE_POLL => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_LEASE_ACK => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_LEASE_QUERY => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_COMMIT => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_LEASE_STATS => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_RECLAIM_POLL => {
                let ret = sys_exo_reclaim_poll(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_RECLAIM_RELEASE => {
                let ret = sys_exo_reclaim_release(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_RECLAIM_STATUS => {
                let ret = sys_exo_reclaim_status(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_MAP_CAPS => {
                // Bulk map caps: (cap_array_uva, count, dest_uva, perm)
                const EPERM: isize = errno::EPERM;
                const EACCES: isize = errno::EACCES;

                let cap_array_uva = tf.x(0);
                let count = tf.x(1) as usize;
                let dest_uva = tf.x(2);
                let base_perm = tf.x(3) as u32;

                if cap_array_uva == 0 || count == 0 {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                }
                if dest_uva == 0 || (dest_uva & 0xFFF) != 0 {
                    tf.set_x(0, (-EPERM as i64) as u64);
                    return;
                }
                if (dest_uva & 0xFFFF_8000_0000_0000u64) != 0 {
                    tf.set_x(0, (-EPERM as i64) as u64);
                    return;
                }
                if !is_userhi12_uva(dest_uva) {
                    tf.set_x(0, (-EPERM as i64) as u64);
                    return;
                }

                let Some(current_pid) = crate::proc::current_pid() else {
                    tf.set_x(0, (-EPERM as i64) as u64);
                    return;
                };
                let Some(mutation_len) = count
                    .checked_mul(4096)
                    .and_then(|len| u64::try_from(len).ok())
                else {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                };
                let caps = match crate::memory::capability_input::capture_capability_array(
                    cap_array_uva,
                    count,
                    // Read before any authority is taken (12-10).
                    copy_unlocked_from_user,
                ) {
                    Ok(caps) => caps,
                    Err(_) => {
                        tf.set_x(0, (-EACCES as i64) as u64);
                        return;
                    }
                };
                let mut ok = true;
                let mut staged = Vec::new();
                let mut capability_requests = Vec::new();
                let mut mappings = Vec::new();
                if staged.try_reserve_exact(count).is_err()
                    || capability_requests.try_reserve_exact(count).is_err()
                    || mappings.try_reserve_exact(count).is_err()
                {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                }
                for (i, cap) in caps.into_iter().enumerate() {
                    let kcap = crate::cap::Capability {
                        res_id: cap.res_id,
                        rights: cap.rights,
                        mac: cap.mac,
                    };
                    let res_id = cap.res_id;
                    let ty = (res_id >> 28) & 0xF;
                    if abi::capability::typed_resource_generic_operation_denied_v2(ty as u8) {
                        ok = false;
                        break;
                    }
                    let payload = res_id & 0x0FFF_FFFF;
                    let phys = (payload as u64) << 12;
                    let is_mmio = ty == 0x3;
                    let mut perm = base_perm;
                    if crate::iommu::dma::is_registered_dma_pfn(payload) {
                        // DMA pages on aarch64 default to WB; UC is opt-in at the caller.
                        perm &= !PERM_X;
                    }
                    if !(ty == 0x0 || ty == 0x3) {
                        ok = false;
                        break;
                    }
                    let res = crate::cap::resid::ResId::new(res_id);
                    let dest = match dest_uva.checked_add((i as u64) << 12) {
                        Some(v) => v,
                        None => {
                            ok = false;
                            break;
                        }
                    };
                    // rights check (R/W/X + M for MMIO)
                    let mut need = 0u32;
                    if (perm & PERM_R) != 0 {
                        need |= RIGHT_R;
                    }
                    if (perm & PERM_W) != 0 {
                        need |= RIGHT_W;
                    }
                    if (perm & PERM_X) != 0 {
                        need |= RIGHT_X;
                    }
                    if is_mmio {
                        need |= RIGHT_M;
                    }
                    if (cap.rights & need) != need {
                        ok = false;
                        break;
                    }
                    capability_requests.push(
                        crate::cap::table::ExactCapabilityMutationRequestV1::resident(
                            current_pid,
                            kcap,
                            0,
                        ),
                    );
                    staged.push((kcap, dest, phys, res, perm, is_mmio));
                }
                let address_authority = if ok {
                    crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
                        current_pid,
                        &[(dest_uva, mutation_len)],
                    )
                    .ok()
                } else {
                    None
                };
                let Some(address_authority) = address_authority else {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                };
                let capability_authority = if ok {
                    crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(
                        &capability_requests,
                    )
                } else {
                    None
                };
                let Some(capability_authority) = capability_authority else {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                };
                for (cap, dest, phys, res, perm, is_mmio) in staged {
                    let Some(owner) = capability_authority.resource_owner_for(cap) else {
                        ok = false;
                        break;
                    };
                    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
                    let is_shared_rw_d = !is_mmio
                        && rights.contains(
                            crate::cap::Rights::R | crate::cap::Rights::W | crate::cap::Rights::D,
                        )
                        && !crate::iommu::dma::is_registered_dma_pfn(res.payload());
                    if !is_shared_rw_d
                        && owner != current_pid
                        && owner != crate::storage::DISPLAYOS_PID
                        && owner != crate::storage::ORCHESTRATOROS_PID
                    {
                        ok = false;
                        break;
                    }
                    mappings.push((dest, phys, res, perm, is_mmio));
                }
                if ok
                    && crate::memory::proc_mem::map_external_pages_authorized(
                        current_pid,
                        &mappings,
                        &address_authority,
                        &capability_authority,
                    )
                    .is_err()
                {
                    ok = false;
                }
                if !ok {
                    tf.set_x(0, (-EACCES as i64) as u64);
                    return;
                }
                tf.set_x(0, 0);
                return;
            }
            syscall::SYS_EXO_CACHE_MAINT => {
                let ret = sys_exo_cache_maint(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_CONTROL_V2 => {
                let ret = sys_exo_iommu_control_v2(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_BINDING_DELEGATION_V2 => {
                let ret = sys_exo_iommu_binding_delegation_v2(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_MAP_RUN_V2 => {
                let ret = sys_exo_iommu_map_run_v2(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IOMMU_PROBE_V2 => {
                let ret = sys_exo_iommu_probe_v2(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ENDPOINT_MMIO_V1 => {
                let ret = sys_exo_endpoint_mmio_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ENDPOINT_DMA_V1 => {
                let ret = sys_exo_endpoint_dma_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_PCI_IRQ_CONTROL_V1 => {
                let ret = sys_exo_pci_irq_control_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_INITIAL_IMAGE_READONLY_CAP_V1 => {
                let ret = sys_exo_initial_image_readonly_cap_v1(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1 => {
                let answer = sys_exo_initial_image_activate_v1(
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(4),
                    tf.x(5),
                );
                set_lifecycle_answer_v1(tf, answer);
                return;
            }
            syscall::SYS_EXO_REGISTER_DMA_V2 => {
                let ret = sys_exo_register_dma(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            534 => {
                // Retired unbound DMA input: never forward or decode as V2.
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_BIND_IRQ => {
                // Legacy user-UVA EventRing delivery cannot retain exact
                // address-space custody after return. BIND_IRQ2 is the sole
                // owned-page IRQ route.
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_BIND_IRQ2 => {
                let Ok(ring_len) = u32::try_from(tf.x(1)) else {
                    tf.set_x(0, -(errno::EINVAL as i64) as u64);
                    return;
                };
                let ret = sys_exo_bind_irq2(tf.x(0), ring_len, tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SET_RESUME => {
                let ret = sys_exo_set_resume(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_NAMESPACE_QUERY => {
                let ret = sys_exo_namespace_query(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1 => {
                let ret = sys_exo_alloc_unmapped_ram_v1(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_CAP_QUERY => {
                let ret = sys_cap_query(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_ROUTE_SET => {
                let route = tf.x(0) as usize;
                let ret = crate::log::sys_route_set_current(route);
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_FWD_CFG => {
                let ret =
                    crate::proc::compat_service_binding::query(current_pid, tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_FWD_BIND => {
                let ret = crate::proc::compat_service_binding::nominate(current_pid, tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SELF_RESOURCE_FACTS_V1 => {
                #[cfg(not(kagiroi_linux_personality_active))]
                let none = abi::self_resource_facts::DATA_UNLIMITED_V1;
                let ret = sys_exo_self_resource_facts_v1(
                    current_pid, tf.x(0), tf.x(1), [tf.x(2), tf.x(3), tf.x(4), tf.x(5)],
                    #[cfg(kagiroi_linux_personality_active)]
                    crate::memory::data_ceiling::own_signal_and_data_facts,
                    #[cfg(not(kagiroi_linux_personality_active))]
                    |_| (0, none, none, 0),
                );
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LEND_SHARED_DMA_READ_V1 => {
                let ret = sys_exo_lend_shared_read(tf.x(0), tf.x(1), tf.x(2),
                    |pid, addr, bytes| crate::proc::resident_task::TASKS.retained_service_read(pid, addr, bytes));
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(kagiroi_linux_personality_active)]
            syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1
            | syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1
            | syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1
            | syscall::SYS_EXO_BOOT_VIEW_V1
            | syscall::SYS_EXO_POLL_ARM_V1
            | syscall::SYS_EXO_CHANNEL_V1
            | syscall::SYS_EXO_SIGNAL_V1
            | syscall::SYS_EXO_CHILD_EXIT_V1
            | syscall::SYS_EXO_FIDO_DEVICE_V1
            | syscall::SYS_EXO_PROC_SELF_V1
            | syscall::SYS_EXO_IMAGE_REPLACEMENT_V1 => {
                use crate::proc::resident_task::ResidentFiles;
                let pid = current_pid;
                let args = core::array::from_fn(|i| tf.x(i));
                let ret = match nr {
                    syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1 => crate::storage::workspace_runtime::syscall(args),
                    syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1 => crate::proc::resident_connections::service(pid, args),
                    syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1 => crate::proc::resident_connections::own(pid, args),
                    syscall::SYS_EXO_BOOT_VIEW_V1 => crate::storage::boot_view_runtime::syscall(pid, args),
                    syscall::SYS_EXO_POLL_ARM_V1 => crate::sched::wait_request::sys_exo_poll_arm_v1(pid, args),
                    syscall::SYS_EXO_CHANNEL_V1 => crate::ipc::resident_channel::syscall(pid, args),
                    syscall::SYS_EXO_SIGNAL_V1 => crate::proc::event_upcall::syscall(pid, args),
                    syscall::SYS_EXO_CHILD_EXIT_V1 => crate::sched::wait_request::sys_exo_child_exit_v1(pid, args),
                    syscall::SYS_EXO_FIDO_DEVICE_V1 => crate::arch::aarch64::fido_events::syscall::<ResidentFiles>(pid, args),
                    syscall::SYS_EXO_PROC_SELF_V1 => crate::proc::view_output::syscall(pid, args),
                    syscall::SYS_EXO_IMAGE_REPLACEMENT_V1 => crate::proc::own_image_custody::syscall(args),
                    _ => -abi::errno::ENOSYS,
                };
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_BIND_STDOUT => {
                let ret = sys_exo_bind_stdout(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_LOG_REGISTER_SINK => {
                let ret = sys_log_register_sink(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_LOG_BIND => {
                let ret = sys_log_bind(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_STORAGE_NAMESPACE_GRANT => {
                let ret = sys_storage_namespace_grant(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_STORAGE_IPC_SUBMIT => {
                // Phase 1.5-5: legacy kernel-managed storage IPC queue is removed.
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_DMA_ATTACH => {
                let ret = sys_storage_dma_attach(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_STORAGE_QUEUE_DMA_INFO => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_QUEUE_DEBUG_SLOT => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_DMA_FETCH => {
                // Retired: StorageOS bounce-copies client payloads from its own
                // storage.request_channel.v1 mapping; no kernel storage copy.
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_DMA_COPY => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_DMA_REGIONS => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_GET_PID => {
                let ret = sys_storage_get_pid();
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_STORAGE_WAIT_RESUME_SHARE => {
                let ret = sys_storage_wait_resume_share(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_STORAGE_COMPLETION_PUSH => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_STORAGE_COMPLETION_POLL => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_SCHED_PULL_NEXT => {
                let ret = sys_sched_pull_next(tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_FETCH_PREEMPTED => {
                let ret = sys_sched_fetch_preempted(tf.x(0));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_PREEMPT_EVENT_QUERY => {
                let ret = sys_sched_preempt_event_query(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_PREEMPT_EVENT_ACK => {
                let ret = sys_sched_preempt_event_ack(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            // Retired terminal selectors remain reserved.
            syscall::SYS_EXO_LINUX_TERMINAL_COMPLETION_DEQUEUE
            | syscall::SYS_EXO_LINUX_TERMINAL_COMPLETION_ACK
            | syscall::SYS_EXO_LINUX_TERMINAL_ARM_RESERVATION_DEQUEUE
            | syscall::SYS_EXO_LINUX_TERMINAL_ARM_SUBMIT
            | syscall::SYS_EXO_LINUX_TERMINAL_ORIGIN_DEQUEUE
            | syscall::SYS_EXO_LINUX_TERMINAL_ORIGIN_SUBMIT => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_SCHED_CONFIG_SET => {
                let ret = sys_exo_sched_config_set(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SCHED_CONFIG_GET => {
                let ret = sys_exo_sched_config_get(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SCHED_AFFINITY_SET => {
                let ret = sys_exo_sched_affinity_set(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_SCHED_AFFINITY_GET => {
                let ret = sys_exo_sched_affinity_get(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_RESERVATION_CREATE => {
                let ret = sys_sched_reservation_create(tf.x(0), tf.x(1), tf.x(2), tf.x(3));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_RESERVATION_UPDATE => {
                let ret = sys_sched_reservation_update(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_RESERVATION_ATTACH => {
                let ret = sys_sched_reservation_attach(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_SCHED_RESERVATION_STATS => {
                let ret = sys_sched_reservation_stats(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IRQ_AFFINITY_SET => {
                let ret = sys_exo_irq_affinity_set(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_IRQ_AFFINITY_GET => {
                let ret = sys_exo_irq_affinity_get(tf.x(0), tf.x(1), tf.x(2));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_DEBUG_DMESG_DUMP => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            syscall::SYS_EXO_PROC_STATS => {
                let ret = sys_exo_proc_stats(tf.x(0), tf.x(1), tf.x(2), tf.x(3), tf.x(4), tf.x(5));
                tf.set_x(0, ret as u64);
                return;
            }
            #[cfg(feature = "aarch64-live-entry-cycle")]
            syscall::SYS_EXO_TELEMETRY if tf.x(2) == abi::LIVE_ROLLBACK_OBSERVATION_V1 => {
                // Same filter and native scope as ordinary telemetry. Only
                // the fixed boot DisplayOS can read the trial's four words.
                let status = if current_pid != Some(crate::storage::DISPLAYOS_PID) {
                    -errno::EPERM
                } else if tf.x(0) == 0
                    || tf.x(1) != core::mem::size_of::<abi::LiveRollbackObservationV1>() as u64
                    || tf.x(3) | tf.x(4) | tf.x(5) != 0
                {
                    -errno::EINVAL
                } else if let Some(sample) = crate::arch::aarch64::exception::rollback_observation()
                {
                    let mut bytes = [0u8; core::mem::size_of::<abi::LiveRollbackObservationV1>()];
                    bytes[..8].copy_from_slice(&abi::LIVE_ROLLBACK_OBSERVATION_V1.to_le_bytes());
                    for (word, value) in bytes[8..].chunks_exact_mut(8).zip(sample) {
                        word.copy_from_slice(&value.to_le_bytes());
                    }
                    match copy_unlocked_to_user(tf.x(0), &bytes) {
                        Ok(()) => 0,
                        Err(()) => -errno::EFAULT,
                    }
                } else {
                    -errno::EAGAIN
                };
                tf.set_x(0, status as u64);
                return;
            }
            syscall::SYS_EXO_TELEMETRY => {
                let ret = sys_exo_telemetry(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_ABI_QUERY => {
                let ret = sys_exo_abi_query(tf.x(0), tf.x(1));
                tf.set_x(0, ret as u64);
                return;
            }
            syscall::SYS_EXO_EVENT_CREATE => {
                // (out_ptr, rate, burst, target_pid, flags, _)
                const EINVAL: isize = errno::EINVAL;
                static EVTX_CREATE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

                let out_ptr = tf.x(0);
                let (Ok(rate), Ok(burst), Ok(target_pid)) = (
                    u32::try_from(tf.x(1)),
                    u32::try_from(tf.x(2)),
                    u32::try_from(tf.x(3)),
                ) else {
                    tf.set_x(0, (-EINVAL as i64) as u64);
                    return;
                };
                let flags = tf.x(4);
                let ticket = EVTX_CREATE_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                let evtx_trace = ticket < 8 || ticket.is_power_of_two();
                if evtx_trace {
                    let _ = writeln!(
                        UartWriter,
                        "[EVTX] create enter out=0x{:x} rate={} burst={} target={} flags=0x{:x}",
                        out_ptr, rate, burst, target_pid, flags
                    );
                }

                if out_ptr == 0 || flags != 0 {
                    if evtx_trace {
                        let _ = writeln!(UartWriter, "[EVTX] create fail bad_args");
                    }
                    tf.set_x(0, (-EINVAL as i64) as u64);
                    return;
                }
                let Some(owner_pid) = crate::proc::current_pid() else {
                    tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                    return;
                };
                // Prepared before the event exists, with no lock held (12-10).
                let user_output = match crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(
                    out_ptr,
                    core::mem::size_of::<crate::cap::Capability>(),
                ) {
                    Ok(output) => output,
                    Err(_) => {
                        tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                        return;
                    }
                };
                let result =
                    crate::event::tx::prepare_create_event(owner_pid, rate, burst, target_pid);
                match result {
                    Ok(creation) => {
                        use abi::capability::CapabilityDomain;
                        let cap = creation.capability();
                        let binding = crate::namespace::binding_or_unbound(owner_pid);
                        let publication = match crate::cap::table::insert_with_publication_custody(
                            owner_pid,
                            cap,
                            binding.pid,
                            CapabilityDomain::PID,
                            true,
                        ) {
                            Ok(publication) => publication,
                            Err(_) => {
                                tf.set_x(0, (-(errno::EBUSY as i64)) as u64);
                                return;
                            }
                        };
                        let creation = creation.compose_capability_publication(publication);
                        let bytes = unsafe {
                            core::slice::from_raw_parts(
                                (&cap as *const crate::cap::Capability).cast::<u8>(),
                                core::mem::size_of::<crate::cap::Capability>(),
                            )
                        };
                        if user_output.copy_exact(bytes).is_err() {
                            tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                            return;
                        }
                        creation.commit_infallible();
                        let res_id = cap.res_id;
                        let rights = cap.rights;
                        if evtx_trace {
                            let _ = writeln!(
                                UartWriter,
                                "[EVTX] create ok res=0x{:08x} rights=0x{:x}",
                                res_id, rights
                            );
                        }
                        tf.set_x(0, 0);
                        return;
                    }
                    Err(err) => {
                        let code = match err {
                            crate::event::tx::EventTxError::Invalid => errno::EINVAL,
                            crate::event::tx::EventTxError::Busy => errno::EBUSY,
                            crate::event::tx::EventTxError::NotFound => errno::ENOENT,
                            crate::event::tx::EventTxError::Perm => errno::EPERM,
                        };
                        if evtx_trace {
                            let _ = writeln!(UartWriter, "[EVTX] create fail code={}", code);
                        }
                        tf.set_x(0, (-(code as i64)) as u64);
                        return;
                    }
                }
            }
            syscall::SYS_EXO_EVENT_SIGNAL => {
                // (cap_ptr, flags, _)
                const EINVAL: isize = errno::EINVAL;
                const EPERM: isize = errno::EPERM;

                let cap_ptr = tf.x(0) as *const u8;
                let flags = tf.x(1);
                if cap_ptr.is_null() || flags != 0 {
                    tf.set_x(0, (-EINVAL as i64) as u64);
                    return;
                }
                let cap = match read_user_cap(cap_ptr as u64) {
                    Ok(c) => c,
                    Err(code) => {
                        tf.set_x(0, (code as i64) as u64);
                        return;
                    }
                };
                let kcap = crate::cap::Capability {
                    res_id: cap.res_id,
                    rights: cap.rights,
                    mac: cap.mac,
                };
                if !crate::cap::verify(&kcap) {
                    tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                    return;
                }
                let res_id = cap.res_id;
                let ty = (res_id >> 28) & 0xF;
                if ty != crate::event::tx::EVENT_TX_RESOURCE_TYPE as u32 {
                    tf.set_x(0, (-(errno::EINVAL as i64)) as u64);
                    return;
                }
                let Some(pid) = crate::proc::current_pid() else {
                    tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                    return;
                };
                let res = crate::cap::resid::ResId::new(cap.res_id);
                if !crate::cap::table::contains(pid, res) {
                    tf.set_x(0, (-EPERM as i64) as u64);
                    return;
                }
                if (cap.rights & RIGHT_W) == 0 {
                    tf.set_x(0, (-(errno::EPERM as i64)) as u64);
                    return;
                }
                let event_id = res.payload();
                match crate::event::tx::signal_event(event_id) {
                    Ok(_outcome) => {
                        tf.set_x(0, 0);
                        return;
                    }
                    Err(code) => {
                        let errno = match code {
                            crate::event::tx::EventTxError::Invalid => errno::EINVAL,
                            crate::event::tx::EventTxError::Busy => errno::EBUSY,
                            crate::event::tx::EventTxError::NotFound => errno::ENOENT,
                            crate::event::tx::EventTxError::Perm => errno::EPERM,
                        };
                        tf.set_x(0, (-(errno as i64)) as u64);
                        return;
                    }
                }
            }
            syscall::SYS_EXO_EVENT_QUERY => {
                // (out_ptr, len, event_id)
                const EINVAL: isize = errno::EINVAL;
                const EPERM: isize = errno::EPERM;

                let out_ptr = tf.x(0) as *mut u8;
                let len = tf.x(1) as usize;
                let event_id = (tf.x(2) as u32) & 0x0FFF_FFFF;
                let flags = tf.x(3);

                if out_ptr.is_null() || flags != 0 {
                    tf.set_x(0, (-EINVAL as i64) as u64);
                    return;
                }
                let required = core::mem::size_of::<abi::eventtx::EventTxStatsV1>();
                if len < required {
                    tf.set_x(0, (-EINVAL as i64) as u64);
                    return;
                }
                if event_id != 0 {
                    let Some(pid) = crate::proc::current_pid() else {
                        tf.set_x(0, (-EPERM as i64) as u64);
                        return;
                    };
                    let res = crate::cap::resid::ResId::make(
                        crate::event::tx::EVENT_TX_RESOURCE_TYPE,
                        event_id,
                    );
                    if !crate::cap::table::contains(pid, res) {
                        tf.set_x(0, (-EPERM as i64) as u64);
                        return;
                    }
                }
                let stats = crate::event::tx::query_stats(event_id);
                if event_id != 0 && stats.active_events == 0 {
                    tf.set_x(0, (-(errno::ENOENT as i64)) as u64);
                    return;
                }
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        (&stats as *const abi::eventtx::EventTxStatsV1).cast::<u8>(),
                        core::mem::size_of::<abi::eventtx::EventTxStatsV1>(),
                    )
                };
                if copy_unlocked_to_user(out_ptr as u64, bytes).is_err() {
                    tf.set_x(0, (-(errno::EINVAL as i64)) as u64);
                    return;
                }
                tf.set_x(0, 0);
                return;
            }
            syscall::SYS_DEBUG_PTE_QUERY => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
            _ => {
                tf.set_x(0, -(errno::ENOSYS as i64) as u64);
                return;
            }
        }
    }

    // Debug aid: DisplayOS の protection fault (特に PC=stack) をカーネル側で最小限ダンプする。
    // import/app_runtime 経路で稀に「スタック上へ分岐して Instruction abort」になる事象の切り分け用。
    static DOS_PROT_FAULT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    static UPCALL_BEGIN_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    static UPCALL_NESTED_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    static APP_LOWADDR_FAULT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    struct PgfaultUpcallBeginLog {
        pid: u32,
        far: u64,
        esr: u64,
        code: u32,
        pc: u64,
        sp_el0: u64,
        cfg_handler: u64,
        cfg_stack: u64,
    }
    fn log_pgfault_upcall_begin(entry: PgfaultUpcallBeginLog) {
        let n = UPCALL_BEGIN_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n >= 32 {
            return;
        }
        let last_nr = LAST_SYSCALL_NR.load(Ordering::Relaxed);
        let last_pid = LAST_SYSCALL_PID.load(Ordering::Relaxed);
        let ttbr0 = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
        let _ = writeln!(
            UartWriter,
            "[PF][upcall][begin] n={} pid={} far=0x{:x} code=0x{:x} esr=0x{:x} pc=0x{:x} sp=0x{:x} handler=0x{:x} handler_page=0x{:x} stack=0x{:x} ttbr0=0x{:x} reserved={} last_syscall={{pid={},nr={}}}",
            n + 1,
            entry.pid,
            entry.far,
            entry.code,
            entry.esr,
            entry.pc,
            entry.sp_el0,
            entry.cfg_handler,
            entry.cfg_handler & !0xfffu64,
            entry.cfg_stack,
            ttbr0,
            crate::proc::is_reserved_pid(entry.pid) as u8,
            last_pid,
            last_nr
        );
    }
    fn log_pgfault_upcall_nested(pid: u32, far: u64, esr: u64, code: u32) {
        let n = UPCALL_NESTED_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n >= 32 {
            return;
        }
        let mut cur_elr: u64 = 0;
        let mut cur_sp: u64 = 0;
        unsafe {
            asm!(
                "mrs {pc}, elr_el1",
                "mrs {sp}, sp_el0",
                pc = out(reg) cur_elr,
                sp = out(reg) cur_sp,
                options(nostack, preserves_flags)
            );
        }
        let ttbr0 = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
        let _ = writeln!(
            UartWriter,
            "[PF][upcall][nested] n={} pid={} far=0x{:x} code=0x{:x} esr=0x{:x} elr=0x{:x} sp=0x{:x} ttbr0=0x{:x}",
            n + 1,
            pid,
            far,
            code,
            esr,
            cur_elr,
            cur_sp,
            ttbr0
        );
    }
    fn log_displayos_prot_fault(
        pid: u32,
        far: u64,
        esr: u64,
        code: u32,
        sp_el0: u64,
        pc: u64,
        tf: &TrapFrame,
    ) {
        // 1回のクラッシュで大量に出ないよう、バーストを強めに制限する。
        let n = DOS_PROT_FAULT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n >= 8 {
            return;
        }
        let last_nr = LAST_SYSCALL_NR.load(Ordering::Relaxed);
        let last_pid = LAST_SYSCALL_PID.load(Ordering::Relaxed);
        let fp = tf.x(29);
        let lr = tf.x(30);
        let _ = writeln!(
            UartWriter,
            "[PF][upcall][dos] n={} pid={} far=0x{:x} code=0x{:x} esr=0x{:x} pc=0x{:x} sp=0x{:x} fp=0x{:x} lr=0x{:x} last_syscall={{pid={},nr={}}}",
            n + 1,
            pid,
            far,
            code,
            esr,
            pc,
            sp_el0,
            fp,
            lr,
            last_pid,
            last_nr
        );

        // AAPCS64 frame pointer unwind: [fp] = prev_fp, [fp+8] = saved_lr.
        let mut cur_fp = fp;
        for i in 0..8u32 {
            if cur_fp == 0 || !validate_user_range(cur_fp, 16) {
                break;
            }
            let mut raw = [0u8; 16];
            if copy_bytes_from_user(cur_fp, &mut raw).is_err() {
                break;
            }
            let mut w0 = [0u8; 8];
            let mut w1 = [0u8; 8];
            w0.copy_from_slice(&raw[..8]);
            w1.copy_from_slice(&raw[8..16]);
            let saved_fp = u64::from_le_bytes(w0);
            let saved_lr = u64::from_le_bytes(w1);
            let _ = writeln!(
                UartWriter,
                "[PF][upcall][dos] bt#{} fp=0x{:x} lr=0x{:x}",
                i, cur_fp, saved_lr
            );
            // 防衛: 前進しない/不正範囲なら打ち切る。
            if saved_fp == 0 || saved_fp <= cur_fp || !validate_user_range(saved_fp, 16) {
                break;
            }
            cur_fp = saved_fp;
        }

        // Stack peek: sp 先頭 8word を読む（成功した場合のみ）。
        if validate_user_range(sp_el0, 64) {
            let mut buf = [0u8; 64];
            if copy_bytes_from_user(sp_el0, &mut buf).is_ok() {
                for j in 0..8usize {
                    let mut w = [0u8; 8];
                    w.copy_from_slice(&buf[j * 8..(j + 1) * 8]);
                    let v = u64::from_le_bytes(w);
                    let _ = writeln!(
                        UartWriter,
                        "[PF][upcall][dos] sp+0x{:02x}=0x{:016x}",
                        j * 8,
                        v
                    );
                }
            }
        }
    }

    fn log_app_lowaddr_fault(pid: u32, far: u64, esr: u64, code: u32, tf: &TrapFrame) {
        let n = APP_LOWADDR_FAULT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n >= 32 {
            return;
        }
        let last_nr = LAST_SYSCALL_NR.load(Ordering::Relaxed);
        let last_pid = LAST_SYSCALL_PID.load(Ordering::Relaxed);
        let mut sp_el0: u64 = 0;
        let mut elr_el1: u64 = 0;
        let mut tpidr_el0: u64 = 0;
        unsafe {
            asm!(
                "mrs {sp}, sp_el0",
                "mrs {pc}, elr_el1",
                "mrs {tp}, tpidr_el0",
                sp = out(reg) sp_el0,
                pc = out(reg) elr_el1,
                tp = out(reg) tpidr_el0,
                options(nostack, preserves_flags)
            );
        }
        let _ = writeln!(
            UartWriter,
            "[PF][app-low] n={} pid={} far=0x{:x} code=0x{:x} esr=0x{:x} elr=0x{:x} sp=0x{:x} tp=0x{:x} x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x} x19=0x{:x} x20=0x{:x} x21=0x{:x} x22=0x{:x} x23=0x{:x} x24=0x{:x} x25=0x{:x} x26=0x{:x} x27=0x{:x} x28=0x{:x} x29=0x{:x} x30=0x{:x} last_syscall={{pid={},nr={}}}",
            n + 1,
            pid,
            far,
            code,
            esr,
            elr_el1,
            sp_el0,
            tpidr_el0,
            tf.x(0),
            tf.x(1),
            tf.x(2),
            tf.x(3),
            tf.x(19),
            tf.x(20),
            tf.x(21),
            tf.x(22),
            tf.x(23),
            tf.x(24),
            tf.x(25),
            tf.x(26),
            tf.x(27),
            tf.x(28),
            tf.x(29),
            tf.x(30),
            last_pid,
            last_nr
        );

        // AAPCS64 frame pointer unwind: [fp] = prev_fp, [fp+8] = saved_lr.
        // caller 逆引き用に最大4段だけ追跡し、失敗時は fail-closed で打ち切る。
        let mut cur_fp = tf.x(29);
        for i in 0..4usize {
            if cur_fp == 0 {
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][fp] stop frame={} reason=fp_zero",
                    i
                );
                break;
            }
            if !validate_user_range(cur_fp, 16) {
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][fp] stop frame={} reason=range fp=0x{:x}",
                    i, cur_fp
                );
                break;
            }

            let mut pair = [0u8; 16];
            if copy_bytes_from_user(cur_fp, &mut pair).is_err() {
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][fp] stop frame={} reason=read fp=0x{:x}",
                    i, cur_fp
                );
                break;
            }

            let mut a = [0u8; 8];
            let mut b = [0u8; 8];
            a.copy_from_slice(&pair[0..8]);
            b.copy_from_slice(&pair[8..16]);
            let next_fp = u64::from_le_bytes(a);
            let ret = u64::from_le_bytes(b);
            let _ = writeln!(
                UartWriter,
                "[PF][app-low][fp] frame={} fp=0x{:x} ret=0x{:x}",
                i, cur_fp, ret
            );

            if next_fp == 0 {
                break;
            }
            if next_fp <= cur_fp || !validate_user_range(next_fp, 16) {
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][fp] stop frame={} reason=next_invalid next=0x{:x}",
                    i, next_fp
                );
                break;
            }
            cur_fp = next_fp;
        }

        let dump_user_words = |label: &str, base: u64| {
            if base == 0 || !validate_user_range(base, 0x40) {
                return;
            }
            let mut raw = [0u8; 0x40];
            if copy_bytes_from_user(base, &mut raw).is_err() {
                return;
            }
            for i in 0..8usize {
                let off = i * 8;
                let mut w = [0u8; 8];
                w.copy_from_slice(&raw[off..off + 8]);
                let v = u64::from_le_bytes(w);
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][mem] {}+0x{:02x}=0x{:016x}",
                    label, off, v
                );
            }
        };
        let dump_user_word_at = |label: &str, base: u64, off: usize| {
            if base == 0 {
                return;
            }
            let Some(addr) = base.checked_add(off as u64) else {
                return;
            };
            if !validate_user_range(addr, 8) {
                return;
            }
            let mut raw = [0u8; 8];
            if copy_bytes_from_user(addr, &mut raw).is_err() {
                return;
            }
            let v = u64::from_le_bytes(raw);
            let _ = writeln!(
                UartWriter,
                "[PF][app-low][probe] {}+0x{:x}=0x{:016x}",
                label, off, v
            );
        };
        dump_user_words("x19", tf.x(19));
        dump_user_word_at("x1", tf.x(1), 0x0f90);
        dump_user_words("x21", tf.x(21));
        dump_user_words("x25", tf.x(25));
        dump_user_words("x29", tf.x(29));

        // fault pc 周辺命令（読み出せる場合のみ）
        let pc = elr_el1;
        if pc >= 8 && validate_user_range(pc - 8, 16) {
            let mut code16 = [0u8; 16];
            if copy_bytes_from_user(pc - 8, &mut code16).is_ok() {
                let word_at = |idx: usize| -> u32 {
                    let mut w = [0u8; 4];
                    w.copy_from_slice(&code16[idx..idx + 4]);
                    u32::from_le_bytes(w)
                };
                let _ = writeln!(
                    UartWriter,
                    "[PF][app-low][insn] pc-8=0x{:08x} pc-4=0x{:08x} pc=0x{:08x} pc+4=0x{:08x}",
                    word_at(0),
                    word_at(4),
                    word_at(8),
                    word_at(12)
                );
            }
        }
    }

    // Instruction/Data abort from EL0: deliver pgfault upcall or fallback to DisplayOS event.
    if matches!(ec, 0x20 | 0x21 | 0x24 | 0x25) {
        let pid = crate::proc::current_pid().unwrap_or(0);
        let code = el0_abort_access::el0_abort_pf_code_v1(ec, esr);
        USER_PAGE_FAULT_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_USER_PAGE_FAULT_ADDR.store(far, Ordering::Relaxed);
        LAST_USER_PAGE_FAULT_CODE.store(code, Ordering::Relaxed);
        LAST_USER_PAGE_FAULT_PID.store(pid, Ordering::Relaxed);
        if !crate::proc::is_reserved_pid(pid) && far < 0x4000 {
            log_app_lowaddr_fault(pid, far, esr, code, tf);
        }

        // Linux process-image page faults that the memory contract cannot satisfy
        // must fail closed inside the Linux bridge. Letting them fall through into
        // the DisplayOS PF ring can create fault storms and starve RemoteOps.
        let fault_elr: u64;
        unsafe {
            asm!("mrs {pc}, elr_el1", pc=out(reg)fault_elr, options(nostack,preserves_flags));
        }
        let failure = core::cell::Cell::new(None);
        let (memory_contract_handled, unhandled_returned) =
            crate::sched::arch::observe_first_memory_fault_call(
                crate::sched::dispatch_wait_observation_core::FirstMemoryFaultV1 {
                    core: crate::sched::arch::current_core_id() as u32,
                    pid,
                    elr: fault_elr,
                    esr,
                    far,
                },
                || match crate::memory::proc_mem::handle_user_page_fault_from_el0(pid, far, code, ec == 0x24) {
                    Ok(()) => true,
                    Err(record) => {
                        failure.set(Some(record));
                        false
                    }
                },
                || {
                    #[cfg(kagiroi_linux_personality_active)]
                    {
                        use el0_abort_access::UserFault;
                        let record = el0_abort_access::bind_failure(
                            failure.take(), pid, far, code, fault_elr, esr, || {
                                let root: u64;
                                let psr: u64;
                                // SAFETY: the unresolved EL0 trap is still current.
                                unsafe {
                                    asm!("mrs {root}, ttbr0_el1", "mrs {psr}, spsr_el1",
                                        root = out(reg) root, psr = out(reg) psr,
                                        options(nostack, preserves_flags));
                                }
                                (crate::arch::aarch64::paging::ttbr_base(root), psr)
                            },
                        );
                        el0_abort_access::handle_user_fault(
                            tf, pid, far, esr, fault_elr, UserFault::Memory(record),
                        )
                    }
                    #[cfg(not(kagiroi_linux_personality_active))]
                    {
                        false
                    }
                },
            );
        if memory_contract_handled || unhandled_returned {
            return;
        }

        let cfg = crate::proc::pgfault::config(pid);
        if cfg.is_enabled() {
            if crate::proc::pgfault::try_begin(pid) {
                let mut ctx = crate::proc::pgfault::PgfaultContext::default();
                ctx.regs.copy_from_slice(tf.regs());
                unsafe {
                    asm!(
                        "mrs {sp}, sp_el0",
                        "mrs {pc}, elr_el1",
                        "mrs {psr}, spsr_el1",
                        "mrs {tp}, tpidr_el0",
                        sp = out(reg) ctx.sp_el0,
                        pc = out(reg) ctx.elr_el1,
                        psr = out(reg) ctx.spsr_el1,
                        tp = out(reg) ctx.tpidr_el0,
                        options(nostack, preserves_flags)
                    );
                }
                log_pgfault_upcall_begin(PgfaultUpcallBeginLog {
                    pid,
                    far,
                    esr,
                    code,
                    pc: ctx.elr_el1,
                    sp_el0: ctx.sp_el0,
                    cfg_handler: cfg.handler,
                    cfg_stack: cfg.stack_top,
                });
                // DisplayOS の protection fault は「戻り先破損/関数ポインタ破損」系が多いため、
                // カーネル側で最小限の backtrace/stack を吐いて原因特定を助ける。
                if pid == crate::storage::DISPLAYOS_PID && (code & 1) != 0 {
                    log_displayos_prot_fault(pid, far, esr, code, ctx.sp_el0, ctx.elr_el1, tf);
                }
                crate::proc::pgfault::save_context(pid, ctx);
                let stack = cfg.stack_top & !0xFu64;
                if stack == 0 {
                    crate::proc::pgfault::end(pid);
                    let _ = crate::proc::pgfault::take_context(pid);
                    let _ = writeln!(
                        UartWriter,
                        "[PF][upcall] invalid stack pid={} stack=0x{:x}",
                        pid, cfg.stack_top
                    );
                } else {
                    if let Ok(execution_introduction) =
                        crate::sched::execution_retirement::begin_introduction(pid)
                    {
                        unsafe {
                            asm!(
                                "msr sp_el0, {sp}",
                                "msr elr_el1, {pc}",
                                "msr spsr_el1, {psr}",
                                "msr tpidr_el0, {tp}",
                                sp = in(reg) stack,
                                pc = in(reg) cfg.handler,
                                psr = in(reg) ctx.spsr_el1,
                                tp = in(reg) ctx.tpidr_el0,
                                options(nostack, preserves_flags)
                            );
                        }
                        tf.set_x(0, far);
                        tf.set_x(1, code as u64);
                        tf.set_x(30, ctx.elr_el1);
                        crate::sched::execution_retirement::validate_same_current_introduction_infallible(
                            &execution_introduction,
                        );
                        return;
                    }
                    crate::proc::pgfault::end(pid);
                    let _ = crate::proc::pgfault::take_context(pid);
                }
            } else {
                log_pgfault_upcall_nested(pid, far, esr, code);
                let _ = writeln!(
                    UartWriter,
                    "[PF][upcall] inflight pid={} addr=0x{:x}",
                    pid, far
                );
            }
        }

        crate::event::push_page_fault_event(far, code);
        let resume_entry = RESUME_ENTRY.load(Ordering::Acquire);
        let mut resume_stack = RESUME_STACK.load(Ordering::Acquire);
        if resume_entry != 0 && resume_stack != 0 {
            resume_stack &= !0xFu64;
            let target_pid = crate::storage::DISPLAYOS_PID;
            if pid != target_pid && switch_to_displayos_after_abort(tf) != 0 {
                let mut cur_elr: u64 = 0;
                unsafe {
                    asm!(
                        "mrs {val}, elr_el1",
                        val = out(reg) cur_elr,
                        options(nostack, preserves_flags)
                    );
                }
                let mut saved_fp = 0u64;
                let mut saved_lr = 0u64;
                let mut tz0 = 0u64;
                let mut tz1 = 0u64;
                let mut tm0 = 0u64;
                let mut tm1 = 0u64;
                let mut tm2 = 0u64;
                let mut tm3 = 0u64;
                let mut caller_x19 = 0u64;
                if tf.x(29) != 0 {
                    let mut raw = [0u8; 16];
                    if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tf.x(29), &mut raw)).is_ok()
                    {
                        let mut w0 = [0u8; 8];
                        let mut w1 = [0u8; 8];
                        w0.copy_from_slice(&raw[..8]);
                        w1.copy_from_slice(&raw[8..16]);
                        saved_fp = u64::from_le_bytes(w0);
                        saved_lr = u64::from_le_bytes(w1);
                    }
                    let mut raw_x19 = [0u8; 8];
                    if with_ttbr0_for_pid(pid, || {
                        copy_bytes_from_user(tf.x(29).saturating_add(0x10), &mut raw_x19)
                    })
                    .is_ok()
                    {
                        caller_x19 = u64::from_le_bytes(raw_x19);
                    }
                }
                if saved_fp != 0 {
                    let mut tm_raw = [0u8; 32];
                    let tm_addr = saved_fp.saturating_add(0x58);
                    if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tm_addr, &mut tm_raw))
                        .is_ok()
                    {
                        let mut w0 = [0u8; 8];
                        let mut w1 = [0u8; 8];
                        let mut w2 = [0u8; 8];
                        let mut w3 = [0u8; 8];
                        w0.copy_from_slice(&tm_raw[0..8]);
                        w1.copy_from_slice(&tm_raw[8..16]);
                        w2.copy_from_slice(&tm_raw[16..24]);
                        w3.copy_from_slice(&tm_raw[24..32]);
                        tm0 = u64::from_le_bytes(w0);
                        tm1 = u64::from_le_bytes(w1);
                        tm2 = u64::from_le_bytes(w2);
                        tm3 = u64::from_le_bytes(w3);
                    }
                }
                if tf.x(30) >= 0x997b8 {
                    let libc_base = tf.x(30).saturating_sub(0x997b8);
                    let tz_addr = libc_base.saturating_add(0x1a1390);
                    let mut raw = [0u8; 16];
                    if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tz_addr, &mut raw)).is_ok() {
                        let mut w0 = [0u8; 8];
                        let mut w1 = [0u8; 8];
                        w0.copy_from_slice(&raw[..8]);
                        w1.copy_from_slice(&raw[8..16]);
                        tz0 = u64::from_le_bytes(w0);
                        tz1 = u64::from_le_bytes(w1);
                    }
                }
                let _ = writeln!(
                    UartWriter,
                    "[ERROR] user abort regs pid={} x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x} x19=0x{:x} x20=0x{:x} x21=0x{:x} x22=0x{:x} x23=0x{:x} x29=0x{:x} x30=0x{:x} fp_saved=0x{:x} lr_saved=0x{:x} caller_x19=0x{:x} tz0=0x{:x} tz1=0x{:x} tm0=0x{:x} tm1=0x{:x} tm2=0x{:x} tm3=0x{:x}",
                    pid,
                    tf.x(0),
                    tf.x(1),
                    tf.x(2),
                    tf.x(3),
                    tf.x(19),
                    tf.x(20),
                    tf.x(21),
                    tf.x(22),
                    tf.x(23),
                    tf.x(29),
                    tf.x(30),
                    saved_fp,
                    saved_lr,
                    caller_x19,
                    tz0,
                    tz1,
                    tm0,
                    tm1,
                    tm2,
                    tm3
                );
                let _ = writeln!(
                    UartWriter,
                    "[ERROR] no resume context; halt after user abort pid={} far=0x{:x} esr=0x{:x} elr=0x{:x}",
                    pid, far, esr, cur_elr
                );
                user_abort_without_resume_stop(pid, esr, far, cur_elr);
            }
            unsafe {
                // EL0t + DAIF mask (D/A/F masked; I unmasked).
                let psr: u64 = 0b1101 << 6;
                asm!(
                    "msr sp_el0, {sp}",
                    "msr elr_el1, {pc}",
                    "msr spsr_el1, {psr}",
                    sp = in(reg) resume_stack,
                    pc = in(reg) resume_entry,
                    psr = in(reg) psr,
                    options(nostack, preserves_flags)
                );
            }
            tf.set_x(0, crate::arch::aarch64::paging::BOOTINFO_UVA);
            tf.set_x(1, crate::arch::aarch64::paging::BOOTINFO_UVA);
            return;
        }
        if switch_to_displayos_after_abort(tf) != 0 {
            let mut cur_elr: u64 = 0;
            unsafe {
                asm!(
                    "mrs {val}, elr_el1",
                    val = out(reg) cur_elr,
                    options(nostack, preserves_flags)
                );
            }
            let mut saved_fp = 0u64;
            let mut saved_lr = 0u64;
            let mut tz0 = 0u64;
            let mut tz1 = 0u64;
            let mut tm0 = 0u64;
            let mut tm1 = 0u64;
            let mut tm2 = 0u64;
            let mut tm3 = 0u64;
            let mut caller_x19 = 0u64;
            if tf.x(29) != 0 {
                let mut raw = [0u8; 16];
                if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tf.x(29), &mut raw)).is_ok() {
                    let mut w0 = [0u8; 8];
                    let mut w1 = [0u8; 8];
                    w0.copy_from_slice(&raw[..8]);
                    w1.copy_from_slice(&raw[8..16]);
                    saved_fp = u64::from_le_bytes(w0);
                    saved_lr = u64::from_le_bytes(w1);
                }
                let mut raw_x19 = [0u8; 8];
                if with_ttbr0_for_pid(pid, || {
                    copy_bytes_from_user(tf.x(29).saturating_add(0x10), &mut raw_x19)
                })
                .is_ok()
                {
                    caller_x19 = u64::from_le_bytes(raw_x19);
                }
            }
            if saved_fp != 0 {
                let mut tm_raw = [0u8; 32];
                let tm_addr = saved_fp.saturating_add(0x58);
                if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tm_addr, &mut tm_raw)).is_ok() {
                    let mut w0 = [0u8; 8];
                    let mut w1 = [0u8; 8];
                    let mut w2 = [0u8; 8];
                    let mut w3 = [0u8; 8];
                    w0.copy_from_slice(&tm_raw[0..8]);
                    w1.copy_from_slice(&tm_raw[8..16]);
                    w2.copy_from_slice(&tm_raw[16..24]);
                    w3.copy_from_slice(&tm_raw[24..32]);
                    tm0 = u64::from_le_bytes(w0);
                    tm1 = u64::from_le_bytes(w1);
                    tm2 = u64::from_le_bytes(w2);
                    tm3 = u64::from_le_bytes(w3);
                }
            }
            if tf.x(30) >= 0x997b8 {
                let libc_base = tf.x(30).saturating_sub(0x997b8);
                let tz_addr = libc_base.saturating_add(0x1a1390);
                let mut raw = [0u8; 16];
                if with_ttbr0_for_pid(pid, || copy_bytes_from_user(tz_addr, &mut raw)).is_ok() {
                    let mut w0 = [0u8; 8];
                    let mut w1 = [0u8; 8];
                    w0.copy_from_slice(&raw[..8]);
                    w1.copy_from_slice(&raw[8..16]);
                    tz0 = u64::from_le_bytes(w0);
                    tz1 = u64::from_le_bytes(w1);
                }
            }
            let _ = writeln!(
                UartWriter,
                "[ERROR] user abort regs pid={} x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x} x19=0x{:x} x20=0x{:x} x21=0x{:x} x22=0x{:x} x23=0x{:x} x29=0x{:x} x30=0x{:x} fp_saved=0x{:x} lr_saved=0x{:x} caller_x19=0x{:x} tz0=0x{:x} tz1=0x{:x} tm0=0x{:x} tm1=0x{:x} tm2=0x{:x} tm3=0x{:x}",
                pid,
                tf.x(0),
                tf.x(1),
                tf.x(2),
                tf.x(3),
                tf.x(19),
                tf.x(20),
                tf.x(21),
                tf.x(22),
                tf.x(23),
                tf.x(29),
                tf.x(30),
                saved_fp,
                saved_lr,
                caller_x19,
                tz0,
                tz1,
                tm0,
                tm1,
                tm2,
                tm3
            );
            let _ = writeln!(
                UartWriter,
                "[ERROR] no resume context; halt after user abort pid={} far=0x{:x} esr=0x{:x} elr=0x{:x}",
                pid, far, esr, cur_elr
            );
            user_abort_without_resume_stop(pid, esr, far, cur_elr);
        }
        return;
    }

    // EL0 WFI/WFE (EC 0x01) are wait hints: complete them at the next
    // instruction. The process is not ended and the core is not stopped; a
    // wait loop passes the EL0 return boundary on every trap.
    if ec == 0x01 {
        let pc: u64;
        unsafe {
            asm!("mrs {pc}, elr_el1", pc = out(reg) pc, options(nostack, preserves_flags));
            asm!("msr elr_el1, {pc}", pc = in(reg) pc.wrapping_add(4), options(nostack, preserves_flags));
        }
        return;
    }
    // Capture faulting PC/state for EL0 sync exceptions.
    let mut elr: u64 = 0;
    let mut spsr: u64 = 0;
    let mut fault_ttbr0: u64 = 0;
    let fault_sp: u64;
    let fault_tcr: u64;
    let (fault_fp, fault_lr, fault_x0) = (tf.x(29), tf.x(30), tf.x(0));
    unsafe {
        asm!(
            "mrs {val}, elr_el1",
            val = out(reg) elr,
            options(nostack, preserves_flags)
        );
        asm!(
            "mrs {val}, spsr_el1",
            val = out(reg) spsr,
            options(nostack, preserves_flags)
        );
        asm!(
            "mrs {val}, ttbr0_el1",
            val = out(reg) fault_ttbr0,
            options(nostack, preserves_flags)
        );
        asm!("mrs {sp}, sp_el0", "mrs {tcr}, tcr_el1", sp = out(reg) fault_sp, tcr = out(reg) fault_tcr, options(nostack, preserves_flags));
    }
    let pid = crate::proc::current_pid().unwrap_or(0);
    let _ = writeln!(
        UartWriter,
        "[EXC] el0 sync ec=0x{:x} esr=0x{:x} far=0x{:x} elr=0x{:x} spsr=0x{:x} pid={}",
        ec, esr, far, elr, spsr, pid
    );
    #[cfg(kagiroi_linux_personality_active)]
    if el0_abort_access::handle_user_fault(
        tf, pid, far, esr, elr, el0_abort_access::UserFault::Instruction(spsr),
    ) {
        return;
    }
    // Only values this trap already holds: the TrapFrame registers and the
    // live EL1 system registers read above. No Proc or address lookup.
    use crate::stop::{held, held_key as k};
    let held = [
        held(k::PID, u64::from(pid)),
        held(
            k::ROOT,
            crate::arch::aarch64::paging::ttbr_base(fault_ttbr0),
        ),
        held(k::FRAME_POINTER, fault_fp),
        held(k::TCR, fault_tcr),
        held(k::X0, fault_x0),
    ];
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::HwException,
        crate::stop::ExceptionStopReason::UserException,
        &held,
    );
    request.hw = [
        Some(esr),
        Some(far),
        Some(elr),
        Some(spsr),
        Some(fault_sp),
        Some(fault_lr),
    ];
    crate::stop::kernel_stop_with(&request)
}

/// After a user abort, DisplayOS can still be waiting, running elsewhere
/// or temporarily excluded by an exact writer. Retry only after the failed
/// selection has released its custody. Invalid targets stay terminal.
#[track_caller]
fn switch_to_displayos_after_abort(tf: &mut TrapFrame) -> isize {
    const TRIES: u32 = 2000;
    let mut ret = switch_to_pid(crate::storage::DISPLAYOS_PID, tf);
    for _ in 0..TRIES {
        if ret != -abi::errno::EAGAIN {
            break;
        }
        crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return();
        ret = switch_to_pid(crate::storage::DISPLAYOS_PID, tf);
    }
    ret
}

/// An EL0 abort with no resume context and no DisplayOS fallback stops the
/// core with the exception words it already holds.
fn user_abort_without_resume_stop(pid: u32, esr: u64, far: u64, elr: u64) -> ! {
    let held = [crate::stop::held(
        crate::stop::held_key::PID,
        u64::from(pid),
    )];
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::HwException,
        crate::stop::SyscallStopReason::UserAbortWithoutResume,
        &held,
    );
    request.hw = [Some(esr), Some(far), Some(elr), None, None, None];
    crate::stop::kernel_stop_with(&request)
}

/// A4.2: the ThreadClone endpoint decision (syscall 628) is served by the
/// Kernel-internal creator, whose closed-child build writes the transitional
/// Linux personality mirror (section 7.2, decision 5). It is handed to the
/// Linux personality at this same trap boundary that hands Linux syscalls to
/// it; the removal condition is the A5 owned nr94 cutover with B2.3B
/// wait/reap.
#[cfg(kagiroi_linux_personality_active)]
fn hand_thread_clone_decision_to_linux_personality_v1(
    current_pid: u32,
    decision: abi::execution_lifecycle::ExecutionLifecycleEndpointDecisionV1,
) -> Result<Option<abi::execution_lifecycle::ExecutionLifecycleAdmittedReceiptV1>, isize> {
    crate::proc::clone_child::acknowledge_thread_clone_decision_v1(current_pid, decision)
}

#[cfg(kagiroi_linux_personality_active)]
fn linux_dispatch_handoff_if_current_blocked(
    tf: &mut TrapFrame,
    current_pid: Option<u32>,
    nr: usize,
) {
    let Some(pid) = current_pid else {
        return;
    };
    if crate::proc::current_pid() != Some(pid) {
        return;
    }
    match crate::sched::waitset::local_registered_return_revision(pid) {
        Ok(Some(_)) => {
            crate::arch::aarch64::usermode::context::finish_registered_blocked_syscall(
                tf,
                pid,
                |wait| registered_wait_handoff_target(pid, wait),
            );
        }
        Ok(None) => linux_dispatch_handoff_for_unmigrated_wait(tf, current_pid, nr),
        Err(_) => crate::arch::aarch64::usermode::context::fail_stop_scoped_ttbr0_transition(),
    }
}

// Existing forward/legacy-waitpid/futex/ppoll/epoll/NetOS start points do not yet own
// the prepublication saved-context contract. Their old caller boundary is kept
// explicit; the migrated exec start never selects this route on an error.
#[cfg(kagiroi_linux_personality_active)]
fn linux_dispatch_handoff_for_unmigrated_wait(
    tf: &mut TrapFrame,
    current_pid: Option<u32>,
    nr: usize,
) {
    static LINUX_DISPATCH_BLOCKED_HANDOFF_LOG: AtomicU32 = AtomicU32::new(0);

    let Some(pid) = current_pid else {
        return;
    };
    if crate::proc::current_pid() != Some(pid) {
        return;
    }
    let crate::sched::waitset::WaitsetAccessOutcomeV1::Applied(wait) =
        crate::sched::waitset::snapshot_exact(pid)
    else {
        return;
    };
    if !wait.blocked || wait.wait_mask == 0 {
        return;
    }
    let sample = LINUX_DISPATCH_BLOCKED_HANDOFF_LOG.fetch_add(1, Ordering::Relaxed);
    match crate::arch::aarch64::usermode::context::switch_to_next_dispatch_matching(
        tf,
        |candidate| candidate != pid,
    ) {
        Ok(SwitchToNextDispatchOutcomeV1::Empty) => {
            if sample < 64 || sample.is_power_of_two() {
                let _ = writeln!(
                    UartWriter,
                    "[LINUX][DISPATCH_BLOCKED_HANDOFF] phase=no_target pid={} syscall={} source=runq blocked_reason={} wait_mask=0x{:x} ready_mask=0x{:x} target=0 role=linux_dispatch_blocked_handoff acceptance_eligible=0 direct_merge=0 release_proof=0",
                    pid, nr, wait.blocked_reason, wait.wait_mask, wait.ready_mask
                );
            }
        }
        Ok(SwitchToNextDispatchOutcomeV1::Switched { pid: target, .. }) => {
            if sample < 64 || sample.is_power_of_two() {
                let _ = writeln!(
                    UartWriter,
                    "[LINUX][DISPATCH_BLOCKED_HANDOFF] phase=switch pid={} syscall={} source=runq target={} ret=0 blocked_reason={} wait_mask=0x{:x} ready_mask=0x{:x} role=linux_dispatch_blocked_handoff acceptance_eligible=0 direct_merge=0 release_proof=0",
                    pid, nr, target, wait.blocked_reason, wait.wait_mask, wait.ready_mask
                );
            }
        }
        Err(error) => {
            let _ = writeln!(
                UartWriter,
                "[LINUX][DISPATCH_BLOCKED_HANDOFF] phase=switch_error pid={} syscall={} source=runq target=0 ret={} blocked_reason={} wait_mask=0x{:x} ready_mask=0x{:x} role=linux_dispatch_blocked_handoff acceptance_eligible=0 direct_merge=0 release_proof=0",
                pid, nr, error, wait.blocked_reason, wait.wait_mask, wait.ready_mask
            );
        }
    }
}

// The producer owns the optional target selection. The return gate admits only
// an already-runnable exact target; it never resumes/wakes a target or interprets
// a Linux wait selector. Rejected preferences use normal runqueue selection.
#[cfg(kagiroi_linux_personality_active)]
fn registered_wait_handoff_target(
    pid: u32,
    wait: crate::sched::waitset::WaitStateSnapshot,
) -> Option<u32> {
    let target = wait.handoff_target;
    if !wait.blocked || target == 0 || target == pid {
        return None;
    }
    if crate::proc::PROC_TABLE.lock().get_opt(target).is_none() {
        return None;
    }
    let core = crate::sched::arch::current_core_id();
    for other_core in 0..crate::sched::arch::max_core() {
        if other_core != core && crate::proc::current_pid_for_core(other_core) == Some(target) {
            return None;
        }
    }
    if !matches!(
        crate::sched::waitset::snapshot_exact(target),
        crate::sched::waitset::WaitsetAccessOutcomeV1::Applied(state) if !state.blocked
    ) || !crate::sched::config::pid_allowed_on_core(target, core)
        || !crate::sched::reservation::can_run(target, core)
    {
        return None;
    }
    Some(target)
}

/// Enter the execution's own handler for a selected personality call.
/// Returns false (and changes nothing) when the call is not redirected or
/// the frame cannot be written; the Kernel's implementation then runs.
/// Re-execute the `svc` that trapped: the caller has changed nothing, so the
/// next trap repeats the same call.
fn restart_trapped_svc() {
    unsafe {
        asm!("mrs {pc}, elr_el1", "sub {pc}, {pc}, #4", "msr elr_el1, {pc}",
            pc = out(reg) _, options(nomem, nostack, preserves_flags));
    }
}

/// A user copy that failed only because other cores held the address space
/// (the same reading as `linux_io_copy_failure`): repeating it can succeed.
fn svc_redirect_copy_is_transient(
    failure: crate::arch::aarch64::usermode::copy::UserCopyFailureV1,
    pid: u32,
) -> bool {
    failure.prefault_access_contended_for(pid) || failure.is_pre_copy_admission_unavailable()
}

/// Returns true when the call was consumed here (redirected, repeated or
/// refused). A call the handler selected never falls through to the Kernel's
/// own implementation, except the thread's exit whose frame cannot be
/// written (`svc_redirect_unwritable`).
fn svc_redirect_enter(pid: u32, nr: usize, tf: &mut TrapFrame) -> bool {
    use abi::svc_redirect::{SvcRedirectFrameV1, svc_redirect_frame_address_v1};
    let (config, stack) = match crate::proc::svc_redirect::current_target(pid) {
        Ok(Some(config)) => config,
        Ok(None) => return false,
        Err(()) => {
            restart_trapped_svc();
            return true;
        }
    };
    let (sp, pc, pstate): (u64, u64, u64);
    unsafe {
        asm!("mrs {sp}, sp_el0", "mrs {pc}, elr_el1", "mrs {psr}, spsr_el1",
            sp = out(reg) sp, pc = out(reg) pc, psr = out(reg) pstate,
            options(nomem, nostack, preserves_flags));
    }
    if !config.selects(nr, pc.wrapping_sub(4)) || pstate & 0x1f != 0 {
        return false;
    }
    let interrupted_sp = sp;
    // An exhausted nested stack cannot be used. The ordinary unwritable
    // frame rule also covers this case (address zero admits no frame).
    let sp = stack.select(interrupted_sp).unwrap_or(0);
    let Some(frame_at) = svc_redirect_frame_address_v1(sp) else {
        return svc_redirect_unwritable(nr, tf);
    };
    let mut frame = SvcRedirectFrameV1 {
        sp: interrupted_sp,
        pc,
        pstate,
        nr: nr as u64,
        ..Default::default()
    };
    frame.x.copy_from_slice(&tf.regs()[..31]);
    // SAFETY: plain repr(C) integers viewed as bytes for the user copy.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&raw const frame).cast::<u8>(),
            core::mem::size_of::<SvcRedirectFrameV1>(),
        )
    };
    match crate::arch::aarch64::usermode::copy::copy_bytes_to_user_classified(frame_at, bytes) {
        Ok(()) => {}
        Err(failure) if svc_redirect_copy_is_transient(failure, pid) => {
            restart_trapped_svc();
            return true;
        }
        Err(_) => return svc_redirect_unwritable(nr, tf),
    }
    unsafe {
        asm!("msr sp_el0, {sp}", "msr elr_el1, {pc}",
            sp = in(reg) frame_at, pc = in(reg) config.handler,
            options(nostack, preserves_flags));
    }
    #[cfg(kagiroi_linux_personality_active)]
    crate::proc::call_filter_active::retain_redirected_exec(pid, nr);
    tf.set_x(0, frame_at);
    tf.set_x(1, nr as u64);
    true
}

/// A selected call whose frame cannot be written
/// (`svc_redirect::unwritable_frame`): `false` hands the thread's exit to the
/// dispatch below, which ends it as any exit; every other call is EFAULT.
fn svc_redirect_unwritable(nr: usize, tf: &mut TrapFrame) -> bool {
    use crate::proc::svc_redirect::UnwritableFrame;
    match crate::proc::svc_redirect::unwritable_frame(nr) {
        UnwritableFrame::Unredirected => false,
        UnwritableFrame::Refused => {
            tf.set_x(0, (-abi::errno::EFAULT) as u64);
            true
        }
    }
}

/// Resume from a redirect frame. Only NZCV comes from the frame's PSTATE.
fn svc_redirect_return(pid: u32, frame_at: u64, tf: &mut TrapFrame) -> Result<(), isize> {
    use abi::svc_redirect::{SvcRedirectFrameV1, svc_redirect_resume_pstate_v1};
    let mut raw = [0u8; core::mem::size_of::<SvcRedirectFrameV1>()];
    if frame_at & 0xf != 0 {
        return Err(-abi::errno::EFAULT);
    }
    match crate::arch::aarch64::usermode::copy::copy_bytes_from_user_classified(frame_at, &mut raw)
    {
        Ok(()) => {}
        Err(failure) if svc_redirect_copy_is_transient(failure, pid) => {
            // Nothing changed yet: the handler's return call runs again.
            restart_trapped_svc();
            return Ok(());
        }
        Err(_) => return Err(-abi::errno::EFAULT),
    }
    // SAFETY: plain repr(C) integers; every bit pattern is a value.
    let frame = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<SvcRedirectFrameV1>()) };
    let entry: u64;
    unsafe {
        asm!("mrs {psr}, spsr_el1", psr = out(reg) entry, options(nomem, nostack, preserves_flags));
    }
    let pstate = svc_redirect_resume_pstate_v1(frame.pstate, entry).ok_or(-abi::errno::EINVAL)?;
    let mut regs = *tf.regs();
    regs[..31].copy_from_slice(&frame.x);
    tf.set_regs(&regs);
    unsafe {
        asm!("msr sp_el0, {sp}", "msr elr_el1, {pc}", "msr spsr_el1, {psr}",
            sp = in(reg) frame.sp, pc = in(reg) frame.pc, psr = in(reg) pstate,
            options(nostack, preserves_flags));
    }
    Ok(())
}

/// Give an image this caller is still creating a native scope no wider than
/// the caller's own. Authority: the image's ENV_ROOT capability with M and the
/// creator's custody of the unpublished initial image.
fn native_scope_set_created(creator: u32, root_cap_ptr: u64, requested: u64) -> isize {
    use abi::native_scope::NATIVE_CLASS_ALL_V1;
    if requested & !u64::from(NATIVE_CLASS_ALL_V1) != 0 {
        return -abi::errno::EINVAL;
    }
    let request = match RootMutationRequestV1::read_with(root_cap_ptr, read_user_cap) {
        Ok(request) => request,
        Err(code) => return code,
    };
    let authority = match RootMutationAuthorityV1::capture_with_additional(request, &[]) {
        Ok(authority) => authority,
        Err(code) => return code,
    };
    let target = authority.target_pid();
    let custody = match crate::proc::initial_image::InitialImageMutationCustodyV1::capture(
        target,
        authority.expected_root(),
        creator,
    ) {
        Ok(custody) => custody,
        Err(crate::proc::initial_image::InitialImageCaptureError::RegistryContended) => {
            return -abi::errno::EAGAIN;
        }
        Err(crate::proc::initial_image::InitialImageCaptureError::InvalidOwner) => {
            return -abi::errno::EBUSY;
        }
    };
    let ceiling = crate::proc::native_scope::NATIVE_SCOPES
        .get(creator)
        .unwrap_or(NATIVE_CLASS_ALL_V1);
    let result = crate::proc::native_scope::NATIVE_SCOPES.narrow(target, requested & u64::from(ceiling));
    drop(custody);
    drop(authority);
    result.map_or_else(|errno| errno, |scope| scope as isize)
}

/// The caller's own resource facts (`abi::self_resource_facts`, stage C1b):
/// the scheduler's CPU mask of the calling thread (within the online CPUs)
/// and the frame allocator's pages for user faults, and (stage M) the
/// thread's signal mask and its group's data ceiling, which the personality
/// bridge reads and passes in (`personality`). Only reads; no target, no
/// Linux layout. 0, or EINVAL for a malformed call, ESRCH for a caller
/// without a scheduler record, EFAULT for an output it cannot write.
pub(crate) fn sys_exo_self_resource_facts_v1(
    current_pid: Option<u32>,
    out: u64,
    len: u64,
    reserved: [u64; 4],
    personality: impl FnOnce(u32) -> (u64, u64, u64, u64),
) -> isize {
    use abi::self_resource_facts::{SelfResourceFactsV1, request_ok};
    if !request_ok(len, reserved) {
        return -errno::EINVAL;
    }
    let Some(pid) = current_pid else {
        return -errno::ESRCH;
    };
    let online = crate::sched::arch::online_cpu_bitmap();
    let cpu_mask = match crate::sched::config::current_affinity(pid) {
        Some(mask) => mask & online,
        // A fixed service may run on cores before its scheduler enrollment.
        None if crate::proc::is_reserved_pid(pid) => (0..u64::BITS).fold(0, |mask, core| {
            let bit = 1u64 << core;
            if online & bit != 0 && crate::sched::config::pid_allowed_on_core(pid, core as usize) {
                mask | bit
            } else {
                mask
            }
        }),
        None => return -errno::ESRCH,
    };
    let (available, total) = crate::arch::aarch64::paging::user_fault_frame_headroom();
    // The caller's open interval on this core is charged first, so its own
    // time runs up to this call; other threads' up to their last mark.
    crate::sched::arch::mark_cpu_time(crate::sched::arch::current_core_id());
    let (signal_mask, data_soft, data_hard, flags) = personality(pid);
    let facts = SelfResourceFactsV1 {
        cpu_mask,
        user_pages_total: total,
        user_pages_free: available.min(total),
        boot_wallclock_seconds: crate::arch::aarch64::timer::boot_wallclock_base_seconds(),
        thread_cpu_ns: crate::sched::arch::pid_cpu_nanos(pid).unwrap_or(0),
        group_cpu_ns: crate::sched::arch::address_space_cpu_nanos(pid),
        monotonic_virtual: u64::from(crate::arch::aarch64::cpu::linux_virtual_clock_available()),
        signal_mask,
        data_soft,
        data_hard,
        flags,
    };
    match crate::arch::aarch64::usermode::copy::copy_bytes_to_user_quiescent_diagnostic(
        out,
        &facts.to_bytes(),
    ) {
        Ok(()) => 0,
        Err(_) => -errno::EFAULT,
    }
}
