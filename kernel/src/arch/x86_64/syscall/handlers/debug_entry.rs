pub(super) fn sys_exo_abort(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    if crate::proc::current_pid().is_none() {
        return (-EPERM) as usize;
    }
    0
}

// ---------------- Minimal env/proc syscalls (L5-4) ----------------
// Design note: For now we piggyback on existing single address space setup.
// We return pid=2 and a dummy "root page table" capability, and reuse
// exo_page_map() to map pages and set entry/stack in-place. yield_to() invokes
// a direct iretq to provided entry/stack (one-shot), sufficient for hello_world.

static RESUME_CONTEXT_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static RESUME_CONTEXT_READERS: AtomicU32 = AtomicU32::new(0);
static RESUME_ENTRY: AtomicU64 = AtomicU64::new(0);
static RESUME_STACK: AtomicU64 = AtomicU64::new(0);
pub(crate) static WAIT_RESUME_SEQ_KERNEL: AtomicU64 = AtomicU64::new(0);
pub(crate) static WAIT_RESUME_ENTRY: AtomicU64 = AtomicU64::new(0);
pub(crate) static WAIT_RESUME_STACK: AtomicU64 = AtomicU64::new(0);
// 親（DisplayOS）へ復帰する際に戻すCR3（物理フレーム）
static RESUME_CR3: AtomicU64 = AtomicU64::new(0);
static RESUME_ROOT_INCARNATION: AtomicU64 = AtomicU64::new(0);
static RESUME_ADDRESS_REVISION: AtomicU64 = AtomicU64::new(0);
static SET_RESUME_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const SET_RESUME_LOG_LIMIT: usize = 16;
static SET_RESUME_IGNORE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const SET_RESUME_IGNORE_LOG_LIMIT: usize = 4;

pub(super) fn sys_exo_set_entry(
    root_cap_ptr: usize,
    entry: usize,
    stack: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    // Validate pointer
    if root_cap_ptr == 0 {
        return (-1isize) as usize;
    }
    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-1isize) as usize;
    };
    let physical_memory_offset = x86_64::VirtAddr::new(boot_info.physical_memory_offset);
    let (caller_root, _) = x86_64::registers::control::Cr3::read();
    let Some(root_capability) = read_root_mutation_capability_v1(
        caller_root.start_address(),
        physical_memory_offset,
        root_cap_ptr,
    ) else {
        return (-1isize) as usize;
    };
    let Some(authority) = RootMutationAuthorityV1::capture(root_capability) else {
        return (-1isize) as usize;
    };
    let pid = authority.target_pid();
    {
        use crate::arch::x86_64::paging::{translate_addr_at, user_accessible_leaf_flags_at};
        use x86_64::structures::paging::PageTableFlags;
        use x86_64::{PhysAddr, VirtAddr};

        let Some(pe) = crate::proc::PROC_TABLE
            .lock()
            .get_opt(pid)
            .filter(|pe| pe.cr3_phys == authority.expected_root())
        else {
            crate::serial_println!("[ERROR] set_entry: pid={} has no active address space", pid);
            return (-1isize) as usize;
        };
        if entry == 0 || stack == 0 {
            return (-1isize) as usize;
        }
        let Ok(entry_va) = VirtAddr::try_new(entry as u64) else {
            return (-1isize) as usize;
        };
        let Ok(stack_va) = VirtAddr::try_new((stack as u64 - 1) & !0xfffu64) else {
            return (-1isize) as usize;
        };
        let pml4_phys = PhysAddr::new(pe.cr3_phys);
        let phys_off = VirtAddr::new(crate::BOOT_INFO.get().unwrap().physical_memory_offset);
        let Some(entry_flags) = user_accessible_leaf_flags_at(pml4_phys, entry_va, phys_off) else {
            crate::serial_println!(
                "[ERROR] set_entry: entry is not user accessible va=0x{:x}",
                entry
            );
            return (-1isize) as usize;
        };
        if entry_flags.contains(PageTableFlags::NO_EXECUTE | PageTableFlags::WRITABLE) {
            crate::serial_println!("[ERROR] set_entry: entry violates W^X va=0x{:x}", entry);
            return (-1isize) as usize;
        }
        let Some(stack_flags) = user_accessible_leaf_flags_at(pml4_phys, stack_va, phys_off) else {
            crate::serial_println!(
                "[ERROR] set_entry: stack is not user accessible va=0x{:x}",
                stack_va.as_u64()
            );
            return (-1isize) as usize;
        };
        if !stack_flags.contains(PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE) {
            crate::serial_println!(
                "[ERROR] set_entry: stack is not writable NX va=0x{:x}",
                stack_va.as_u64()
            );
            return (-1isize) as usize;
        }
        let Some(entry_pa) = translate_addr_at(pml4_phys, entry_va, phys_off) else {
            return (-1isize) as usize;
        };
        let Some(stack_pa) = translate_addr_at(pml4_phys, stack_va, phys_off) else {
            return (-1isize) as usize;
        };
        crate::serial_println!(
            "[VERIFY] child entry/stack maps va=0x{:x}->0x{:x} stack=0x{:x}->0x{:x}",
            entry,
            entry_pa.as_u64(),
            stack_va.as_u64(),
            stack_pa.as_u64()
        );
    }
    {
        if !authority.revalidate(authority.expected_root()) {
            return (-1isize) as usize;
        }
        let mut tbl = crate::proc::PROC_TABLE.lock();
        if let Err(err) = tbl.set_entry_stack(pid, entry as u64, stack as u64) {
            crate::serial_println!(
                "[ERROR] set_entry: failed to record entry/stack for pid={}: {:?}",
                pid,
                err
            );
            return (-1isize) as usize;
        }
    }
    crate::serial_println!(
        "[DEBUG] set_entry: entry=0x{:x}, stack=0x{:x}",
        entry,
        stack
    );
    0
}

pub(crate) fn sys_exo_yield_to(
    pid: usize,
    ret_val: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    sys_exo_yield_to_with_hint(pid, ret_val, None)
}

pub(crate) fn sys_exo_yield_to_with_hint(
    pid: usize,
    ret_val: usize,
    mut hint_take: Option<crate::sched::hint::ProductionHintTakeV1>,
) -> usize {
    let core_id = crate::arch::x86_64::cpu::current_core_id();
    let Some(current_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let tf_ptr = SYSCALL_TF_PTR[core_id].load(AtomicOrdering::Acquire) as *mut TrapFrame;
    if !tf_ptr.is_null() {
        const USER_CS: u64 = 0x23;
        const USER_SS: u64 = 0x1b;
        const USER_RFLAGS: u64 = 0x202;

        // Resolve target + capture next TrapFrame + CR3.
        let (target_pid, target_cr3, mut next_tf) = {
            let mut tbl = crate::proc::PROC_TABLE.lock();
            let resolved = if pid == 0 {
                tbl.first_active_pid().unwrap_or(0)
            } else {
                pid as u32
            };
            if resolved == 0 {
                crate::serial_println!("[ERROR] yield_to: no runnable pid available");
                return (-38isize) as usize;
            }
            if resolved == current_pid {
                crate::serial_println!(
                    "[SCHED] yield_to self pid={} -> skip (avoid reenter)",
                    current_pid
                );
                return 0;
            }
            if !crate::sched::config::pid_allowed_on_core(resolved, core_id) {
                return (-EBUSY) as usize;
            }
            if !crate::sched::reservation::can_run(resolved, core_id) {
                return (-EAGAIN) as usize;
            }

            let pe = match tbl.get_opt(resolved) {
                Some(entry) => entry,
                None => {
                    crate::serial_println!(
                        "[ERROR] yield_to: pid={} not registered in proc table",
                        resolved
                    );
                    return (-38isize) as usize;
                }
            };
            if pe.cr3_phys == 0 {
                crate::serial_println!(
                    "[SCHED] yield_to skip pid={} (not runnable: no CR3)",
                    resolved
                );
                return (-EPERM) as usize;
            }
            if pe.entry == 0 || pe.stack == 0 {
                crate::serial_println!(
                    "[SCHED] yield_to deny pid={} entry=0x{:x} stack=0x{:x}",
                    resolved,
                    pe.entry,
                    pe.stack
                );
                return (-EPERM) as usize;
            }

            // Save current TrapFrame as "resume point" for the current PID.
            if current_pid != 0 {
                let mut cur_tf = unsafe { *tf_ptr };
                cur_tf.rax = ret_val as u64;
                cur_tf.rflags |= 0x200;
                let _ = tbl.save_trapframe(current_pid, cur_tf);
            }

            let mut next_tf = tbl.load_trapframe(resolved).unwrap_or_else(|| {
                // First-run: synthesize a user TrapFrame from entry/stack.
                let mut sp = pe.stack;
                if sp >= 8 {
                    sp = (((sp) & !0xF) as u64).saturating_sub(8) as u64;
                }
                let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA as u64;
                let mut tf = TrapFrame::zeroed();
                tf.rip = pe.entry;
                tf.cs = USER_CS;
                tf.rflags = USER_RFLAGS;
                tf.rsp = sp;
                tf.ss = USER_SS;
                // Mirror switch_to_user_mode behavior: pass BootInfo UVA in rdi/rsi.
                tf.rdi = bootinfo_uva;
                tf.rsi = bootinfo_uva;
                tf
            });

            // Compatibility shim: WAIT_RESUME override for DisplayOS.
            let wait_seq = WAIT_RESUME_SEQ_KERNEL.load(AtomicOrdering::Acquire);
            let is_display = resolved == crate::storage::DISPLAYOS_PID;
            if is_display && wait_seq != 0 {
                let patched_entry = WAIT_RESUME_ENTRY.load(AtomicOrdering::Acquire);
                let patched_stack = WAIT_RESUME_STACK.load(AtomicOrdering::Acquire);
                if patched_entry != 0 && patched_stack != 0 {
                    next_tf.rip = patched_entry;
                    // Ensure SysV entry alignment (RSP % 16 == 8)
                    let mut sp = patched_stack;
                    if sp >= 8 {
                        sp = (((sp) & !0xF) as u64).saturating_sub(8) as u64;
                    }
                    next_tf.rsp = sp;
                    crate::serial_println!(
                        "[STORAGE] yield_to tf override pid={} seq=0x{:x} rip=0x{:x} rsp=0x{:x}",
                        resolved,
                        wait_seq,
                        patched_entry,
                        sp
                    );
                    WAIT_RESUME_SEQ_KERNEL.store(0, AtomicOrdering::Release);
                    WAIT_RESUME_ENTRY.store(0, AtomicOrdering::Release);
                    WAIT_RESUME_STACK.store(0, AtomicOrdering::Release);
                }
            }

            (resolved, pe.cr3_phys, next_tf)
        };

        // Switch CR3 + current pid and iretq to next TrapFrame.
        crate::serial_println!(
            "[SCHED][yield-tf] core={} current={} -> pid={} rip=0x{:x}",
            core_id,
            current_pid,
            target_pid,
            next_tf.rip
        );
        if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(target_pid) {
            return (-EBUSY) as usize;
        }
        let Ok(prepared) = crate::arch::x86_64::execution::prepare_current_publication_v1(
            (current_pid != 0).then_some(current_pid),
            target_pid,
            target_cr3,
        ) else {
            return (-EBUSY) as usize;
        };
        if hint_take.as_ref().is_some_and(|take| !take.revalidate()) {
            return (-EBUSY) as usize;
        }
        if prepared.commit_for_no_return().is_err() {
            return (-EBUSY) as usize;
        }
        if let Some(take) = hint_take.take() {
            take.consume();
        }
        // Clear (best-effort) to avoid stale pointers if we never return.
        SYSCALL_TF_PTR[core_id].store(0, AtomicOrdering::Release);
        next_tf.rflags |= 0x200;
        unsafe {
            crate::arch::x86_64::usermode::switch_to_user_mode_from_trapframe(
                &next_tf as *const TrapFrame,
            )
        }
    }

    // Decode per-proc entry/stack and CR3
    // pid==0 で呼ばれた場合のフォールバック: 子テーブルから最初の有効PIDを選ぶ
    let (target_pid, pe) = {
        let tbl = crate::proc::PROC_TABLE.lock();
        let resolved = if pid == 0 {
            tbl.first_active_pid().unwrap_or(0)
        } else {
            pid as u32
        };
        // 自分自身への譲渡は無意味かつ DisplayOS 再入ループの原因になるためスキップ
        if let Some(cur) = crate::proc::current_pid() {
            if resolved == cur {
                crate::serial_println!("[SCHED] yield_to self pid={} -> skip (avoid reenter)", cur);
                return 0;
            }
        }
        (resolved, tbl.get_opt(resolved))
    };
    if target_pid == 0 {
        crate::serial_println!("[ERROR] yield_to: no runnable pid available");
        return (-38isize) as usize;
    }
    let pe = match pe {
        Some(entry) => entry,
        None => {
            crate::serial_println!(
                "[ERROR] yield_to: pid={} not registered in proc table",
                target_pid
            );
            return (-38isize) as usize;
        }
    };
    let entry = if pe.entry != 0 { pe.entry } else { 0 };
    let stack = if pe.stack != 0 { pe.stack } else { 0 };
    // entry/stack が未設定のプロセスは実行しない
    if entry == 0 || stack == 0 {
        crate::serial_println!(
            "[SCHED] yield_to deny pid={} entry=0x{:x} stack=0x{:x}",
            target_pid,
            pe.entry,
            pe.stack
        );
        return (-EPERM) as usize;
    }
    if entry == 0 || stack == 0 {
        return (-38isize) as usize;
    }
    // SysV AMD64: function entry expects RSP % 16 == 8. Adjust the target stack accordingly.
    let mut stack_aligned = stack;
    if stack_aligned >= 8 {
        stack_aligned = (((stack_aligned) & !0xF) as u64).saturating_sub(8) as u64;
    }
    let mut entry_effective = entry;
    let mut stack_effective = stack_aligned;
    let wait_seq = WAIT_RESUME_SEQ_KERNEL.load(AtomicOrdering::SeqCst);
    let is_display = (target_pid as u32) == storage::DISPLAYOS_PID;
    if is_display && wait_seq != 0 {
        let patched_entry = WAIT_RESUME_ENTRY.load(AtomicOrdering::SeqCst);
        let patched_stack = WAIT_RESUME_STACK.load(AtomicOrdering::SeqCst);
        if patched_entry != 0 && patched_stack != 0 {
            entry_effective = patched_entry;
            stack_effective = patched_stack;
            serial_println!(
                "[STORAGE] yield_to resume override pid={} seq=0x{:x} entry=0x{:x} stack=0x{:x}",
                target_pid,
                wait_seq,
                patched_entry,
                patched_stack
            );
            WAIT_RESUME_SEQ_KERNEL.store(0, AtomicOrdering::SeqCst);
            WAIT_RESUME_ENTRY.store(0, AtomicOrdering::SeqCst);
            WAIT_RESUME_STACK.store(0, AtomicOrdering::SeqCst);
        } else {
            serial_println!(
                "[STORAGE] yield_to resume override missing pid={} seq=0x{:x} entry=0x{:x} stack=0x{:x}",
                target_pid,
                wait_seq,
                patched_entry,
                patched_stack
            );
        }
    }
    // 事前にエントリ／スタックのカノニカル性を検証しておく（デバッグ支援）
    if let Err(_) = x86_64::VirtAddr::try_new(entry_effective) {
        crate::serial_println!(
            "[ERROR] yield_to: non-canonical entry=0x{:x}",
            entry_effective
        );
    }
    if let Err(_) = x86_64::VirtAddr::try_new(stack_effective) {
        crate::serial_println!(
            "[ERROR] yield_to: non-canonical stack=0x{:x}",
            stack_effective
        );
    }
    let core_id = crate::arch::x86_64::cpu::current_core_id();
    crate::serial_println!(
        "[SCHED][yield] core={} current={} request_pid={} resolved={} entry=0x{:x} stack=0x{:x}",
        core_id,
        current_pid,
        pid,
        target_pid,
        entry_effective,
        stack_effective
    );
    trace!(
        "[DEBUG] yield_to: jumping to entry=0x{:x}, stack=0x{:x}",
        entry_effective, stack_effective
    );
    if is_display {
        let patched_entry = RESUME_ENTRY.load(AtomicOrdering::SeqCst);
        let patched_stack = RESUME_STACK.load(AtomicOrdering::SeqCst);
        serial_println!(
            "[STORAGE] yield_to resume inspect pid={} orig_entry=0x{:x} orig_stack=0x{:x} effective_entry=0x{:x} effective_stack=0x{:x} patched_entry=0x{:x} patched_stack=0x{:x} wait_seq=0x{:x}",
            pid,
            entry,
            stack_aligned,
            entry_effective,
            stack_effective,
            patched_entry,
            patched_stack,
            wait_seq
        );
    }
    // (Optional) child PTE inspection is disabled to minimize pre-switch surface.

    if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(target_pid) {
        return (-EBUSY) as usize;
    }

    // Switch to user mode; on child exit, trampoline back to RESUME_ENTRY/RESUME_STACK
    unsafe {
        let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA;

        if pe.cr3_phys == 0 {
            crate::serial_println!(
                "[ERROR] yield_to: no CR3 for pid={}, aborting switch",
                target_pid
            );
            return (-1isize) as usize;
        }
        let Ok(prepared) = crate::arch::x86_64::execution::prepare_current_publication_v1(
            (current_pid != 0).then_some(current_pid),
            target_pid,
            pe.cr3_phys,
        ) else {
            return (-EBUSY) as usize;
        };
        if hint_take.as_ref().is_some_and(|take| !take.revalidate()) {
            return (-EBUSY) as usize;
        }
        if prepared.commit_for_no_return().is_err() {
            return (-EBUSY) as usize;
        }
        if let Some(take) = hint_take.take() {
            take.consume();
        }
        crate::arch::x86_64::usermode::switch_to_user_mode(
            x86_64::VirtAddr::new_truncate(entry_effective),
            x86_64::VirtAddr::new_truncate(stack_effective),
            bootinfo_uva,
        );
    }
    // NOTE: switch_to_user_mode は戻らない
    // (Remove unreachable infinite loop for cleaner builds)
}
