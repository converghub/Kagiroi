static SPAWN_CLEANUP_POISONED_RESERVED: AtomicU32 = AtomicU32::new(0);
static EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED: AtomicBool = AtomicBool::new(false);

/// FD-table migration stage 0b: give a Linux image with a restricted identity
/// that this service is still creating a native scope of its own-process
/// calls, so the libOS image the loader mapped into it can register the SVC
/// redirect (665). The Kernel keeps the scope within the confined classes
/// (`native_scope_admits_confined_v1`); the scope conveys no authority by
/// itself. Called before the image is marked prepared (`SET_CREATED`).
fn linux_libos_set_scope(proc: &ioos::proc::ProcCap) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let root = *proc.root_authority();
        // An exit elsewhere refuses this for a moment, before any effect.
        kagiroi_rt::sys::ask_again(|| {
            // SAFETY: the capability outlives the call; the Kernel copies it.
            unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_NATIVE_SCOPE_V1,
                    abi::native_scope::NATIVE_SCOPE_OP_SET_CREATED_V1 as usize,
                    &root as *const _ as usize,
                    abi::native_scope::NATIVE_CLASS_SELF_V1 as usize,
                )
            }
        })
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = proc;
        0
    }
}

#[must_use = "a failed exact-consumer rollback poisons spawn publication"]
fn record_exact_ephemeral_private_file_rollback_result_v1(success: bool) -> Result<(), ()> {
    if success {
        return Ok(());
    }
    EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.store(true, Ordering::Release);
    Err(())
}

/// Linear rollback custody for a kernel-bound ephemeral private-file
/// consumer. It remains armed across scheduler publication until either the
/// exact active-publication cleanup frontier succeeds or teardown custody for
/// the now-runnable child has transferred to the initial-image cleanup ledger.
pub(super) struct ExactEphemeralPrivateFileConsumerBindingV1 {
    permit: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    consumer_pid: u32,
    rollback_armed: bool,
}

impl ExactEphemeralPrivateFileConsumerBindingV1 {
    fn bind(
        permit: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        consumer_pid: u32,
    ) -> Result<Self, ()> {
        let mut binding = Self {
            permit,
            consumer_pid,
            rollback_armed: true,
        };
        let request = binding
            .permit
            .bind_request(consumer_pid, consumer_pid)
            .map_err(|_| ())?;
        if exact_ephemeral_private_file_consumer_operation_v1(request)
            != Some(
                abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied,
            )
        {
            // No binding exists to roll back when the bind syscall itself
            // failed. Disarm before the owned authority is zeroized by Drop.
            binding.rollback_armed = false;
            return Err(());
        }
        Ok(binding)
    }

    /// Active publication is the terminal success frontier. Only after it
    /// succeeds does DisplayOS become the sole owner of normal release/revoke.
    fn disarm_after_active_publication(mut self) {
        self.rollback_armed = false;
    }

    #[must_use = "exact-consumer rollback must complete or poison spawn publication"]
    fn rollback_exact(&mut self) -> Result<(), ()> {
        if !self.rollback_armed {
            return Ok(());
        }
        let success = self
            .permit
            .rollback_unbind_request(self.consumer_pid, self.consumer_pid)
            .ok()
            .and_then(exact_ephemeral_private_file_consumer_operation_v1)
            .is_some_and(|outcome| {
                matches!(
                    outcome,
                    abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied
                        | abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal
                )
            });
        // Bind/unbind is a one-shot authority transition. Never replay the
        // syscall from Drop after an observed failure; the sticky poison is
        // the only safe terminal posture once its outcome is not successful.
        self.rollback_armed = false;
        record_exact_ephemeral_private_file_rollback_result_v1(success)
    }
}

/// Closes the runnable frontier without losing either exact child teardown or
/// auth-binding custody. `publish_scheduler_active` consumes the committed
/// owner: on failure its linear cleanup owner has already quarantined the
/// exact PID into the kill/reap ledger before this function can unbind auth.
/// On success the cleanup ledger owns normal active observation and DisplayOS
/// retains the original (non-handoff) capability used for release/revoke.
fn publish_scheduler_active_with_exact_consumer_custody_v1(
    committed_owner: SpawnInitialImageCommittedCustodyV1,
    scheduler_receipt: sched::StagedTaskPublishedReceiptV1,
    qos_receipt: SpawnInitialImageQosReceiptV1,
    exact_consumer_binding: &mut Option<ExactEphemeralPrivateFileConsumerBindingV1>,
) -> libos_common::Result<uproc::ProcCap> {
    let publication = committed_owner.publish_scheduler_active(scheduler_receipt, qos_receipt);
    match publication {
        Ok(proc_cap) => {
            if let Some(binding) = exact_consumer_binding.take() {
                binding.disarm_after_active_publication();
            }
            Ok(proc_cap)
        }
        Err(error) => {
            // The consumed committed owner has transferred exact-PID
            // termination/reap custody before auth can be unbound here.
            if let Some(mut binding) = exact_consumer_binding.take()
                && binding.rollback_exact().is_err()
            {
                serial_println!(
                    "[ORCH][SPAWN] post-runnable exact private-file consumer rollback failed pid={} action=spawn_server_fail_stop role=ephemeral_private_file_exact_consumer acceptance_eligible=0 direct_merge=0 release_proof=0",
                    binding.consumer_pid
                );
            }
            Err(error)
        }
    }
}

fn exact_ephemeral_private_file_consumer_operation_v1(
    mut request: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileRequestV1,
) -> Option<abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1> {
    let result = kagiroi_rt::sys::syscall3(
        abi::syscall::SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1,
        (&raw const request) as usize,
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileRequestV1::wire_size(),
        0,
    );
    request.volatile_zeroize_authority();
    result.ok().and_then(|value| {
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1::from_syscall_result(
            value as isize,
        )
    })
}

impl Drop for ExactEphemeralPrivateFileConsumerBindingV1 {
    fn drop(&mut self) {
        if self.rollback_exact().is_err() {
            serial_println!(
                "[ORCH][SPAWN] exact private-file consumer rollback failed pid={} action=spawn_server_fail_stop role=ephemeral_private_file_exact_consumer acceptance_eligible=0 direct_merge=0 release_proof=0",
                self.consumer_pid
            );
        }
        self.permit.volatile_zeroize();
    }
}

struct InitialImageEndpointRequestContextV1<'a> {
    endpoint: ConsumerEndpointRequestContext,
    trace_id: u64,
    original_spawn_abi_version: u16,
    original_validated_payload: &'a [u8],
}

struct InitialImageEndpointRequestSnapshotV1<'a> {
    endpoint: ConsumerEndpointRequestContext,
    transport: &'a SpawnTransportRequestSnapshot,
    original_spawn_abi_version: u16,
}

impl<'a> InitialImageEndpointRequestSnapshotV1<'a> {
    fn payload(&self) -> &'a [u8] {
        &self.transport.payload
    }

    fn into_registration_context(self) -> InitialImageEndpointRequestContextV1<'a> {
        InitialImageEndpointRequestContextV1 {
            endpoint: self.endpoint,
            trace_id: self.transport.trace_id,
            original_spawn_abi_version: self.original_spawn_abi_version,
            original_validated_payload: &self.transport.payload,
        }
    }

    fn into_request_parts(
        self,
    ) -> (
        SpawnRingEntryView<'a>,
        InitialImageEndpointRequestContextV1<'a>,
    ) {
        let transport = self.transport;
        let entry = SpawnRingEntryView {
            kind: transport.kind,
            flags: transport.flags,
            seq: transport.transport_seq,
            trace_id: transport.trace_id,
            transport_endpoint_generation: transport.transport_endpoint_generation,
            payload: &transport.payload,
        };
        let context = InitialImageEndpointRequestContextV1 {
            endpoint: self.endpoint,
            trace_id: transport.trace_id,
            original_spawn_abi_version: self.original_spawn_abi_version,
            original_validated_payload: &transport.payload,
        };
        (entry, context)
    }
}

/// V2-only mutable transport custody. Authority-bearing V2 envelopes cannot
/// enter the shared snapshot API because parsing must consume their trailer.
struct InitialImageEndpointOwnedRequestSnapshotV2<'a> {
    endpoint: ConsumerEndpointRequestContext,
    transport: &'a mut SpawnTransportRequestSnapshot,
    original_spawn_abi_version: u16,
}

impl<'a> InitialImageEndpointOwnedRequestSnapshotV2<'a> {
    fn into_validated_request(
        self,
    ) -> Result<
        (
            abi::spawn::SpawnRequestRefV2<'a>,
            InitialImageEndpointRequestContextV1<'a>,
        ),
        abi::spawn::SpawnValidateError,
    > {
        let endpoint = self.endpoint;
        let original_spawn_abi_version = self.original_spawn_abi_version;
        let transport = self.transport;
        let trace_id = transport.trace_id;
        let payload: &'a mut [u8] = transport.payload.as_mut_slice();
        let request = abi::spawn::validate_spawn_request_v2_owned(payload)?;
        let context = InitialImageEndpointRequestContextV1 {
            endpoint,
            trace_id,
            original_spawn_abi_version,
            original_validated_payload: request.validated_payload(),
        };
        Ok((request, context))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageCreationPathV1 {
    BootstrapReserved,
    DynamicEndpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageRequestClassV1 {
    ReservedBootstrap,
    DynamicEndpoint,
}

fn select_initial_image_creation_path_v1(
    final_plan: &NamespaceProvisioningPlan,
    request_class: InitialImageRequestClassV1,
) -> Result<InitialImageCreationPathV1, SpawnFailure> {
    let reserved = final_plan.bootstrap_reserved_target_pid().is_some();
    match (reserved, request_class) {
        (true, InitialImageRequestClassV1::ReservedBootstrap) => {
            Ok(InitialImageCreationPathV1::BootstrapReserved)
        }
        (false, InitialImageRequestClassV1::DynamicEndpoint) => {
            Ok(InitialImageCreationPathV1::DynamicEndpoint)
        }
        _ => Err(SpawnFailure {
            status: SPAWN_RESP_STATUS_DENIED,
            reason: SPAWN_REASON_POLICY_DENY,
        }),
    }
}

fn capture_initial_image_endpoint_request_v1<'a>(
    request: &'a mut ConsumerBoundSpawnRequest,
    original_spawn_abi_version: u16,
) -> Result<InitialImageEndpointRequestSnapshotV1<'a>, SpawnFailure> {
    let endpoint = take_initial_image_endpoint_request_context_v1(request)?;
    let transport = &request.transport;
    Ok(InitialImageEndpointRequestSnapshotV1 {
        endpoint,
        transport,
        original_spawn_abi_version,
    })
}

fn capture_initial_image_endpoint_request_v2_owned<'a>(
    request: &'a mut ConsumerBoundSpawnRequest,
) -> Result<InitialImageEndpointOwnedRequestSnapshotV2<'a>, SpawnFailure> {
    let endpoint = take_initial_image_endpoint_request_context_v1(request)?;
    let transport = &mut request.transport;
    Ok(InitialImageEndpointOwnedRequestSnapshotV2 {
        endpoint,
        transport,
        original_spawn_abi_version: SPAWN_REQUEST_ABI_V2 as u16,
    })
}

fn take_initial_image_endpoint_request_context_v1(
    request: &mut ConsumerBoundSpawnRequest,
) -> Result<ConsumerEndpointRequestContext, SpawnFailure> {
    let transport_seq = request.transport.transport_seq;
    let endpoint = request.take_endpoint_context().ok_or_else(|| {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=endpoint_context_already_consumed action=fail_closed role=initial_image_endpoint_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            transport_seq
        );
        SpawnFailure {
            status: SPAWN_RESP_STATUS_INVALID,
            reason: SPAWN_REASON_BAD_REQUEST,
        }
    })?;
    let transport = &request.transport;
    if endpoint.request_sequence == 0
        || transport.transport_seq == 0
        || transport.payload.is_empty()
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=invalid_initial_image_request_identity action=fail_closed role=initial_image_endpoint_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            transport.transport_seq
        );
        return Err(SpawnFailure {
            status: SPAWN_RESP_STATUS_INVALID,
            reason: SPAWN_REASON_BAD_REQUEST,
        });
    }
    Ok(endpoint)
}

fn initial_image_trace_id_v1(trace_id: u64) -> abi::proof::TraceId128 {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&trace_id.to_le_bytes());
    abi::proof::TraceId128::from_bytes(bytes)
}

fn prepare_initial_image_registration_input_v1<'a>(
    context: InitialImageEndpointRequestContextV1<'a>,
    admission_class: u32,
    resolved_image_kind: ImageKind,
    resolved_image_digest: abi::proof::Digest256,
) -> Result<uproc::InitialImageRegistrationInputV1<'a>, SpawnFailure> {
    let endpoint_pid = kagiroi_rt::process::getpid().map_err(|_| {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=endpoint_pid_unavailable action=fail_closed role=initial_image_endpoint_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            context.endpoint.request_sequence
        );
        SpawnFailure {
            status: SPAWN_RESP_STATUS_ERROR,
            reason: SPAWN_REASON_INTERNAL,
        }
    })?;
    Ok(uproc::InitialImageRegistrationInputV1 {
        admission_class,
        initiator_pid: endpoint_pid,
        endpoint_lease: context.endpoint.endpoint_lease,
        request_sequence: context.endpoint.request_sequence,
        trace_id: initial_image_trace_id_v1(context.trace_id),
        original_spawn_abi_version: context.original_spawn_abi_version,
        original_validated_payload: context.original_validated_payload,
        resolved_image_kind,
        resolved_image_digest,
    })
}

fn reserved_cleanup_poison_bit(flavor: SpawnFlavor) -> u32 {
    match flavor {
        SpawnFlavor::Storage => 1 << 0,
        SpawnFlavor::Network => 1 << 1,
        SpawnFlavor::Diagnostics => 1 << 2,
        SpawnFlavor::Display => 1 << 3,
        SpawnFlavor::UserPosix | SpawnFlavor::UserWindows | SpawnFlavor::AgentWorkspaceBroker => 0,
    }
}

fn reserved_cleanup_poisoned(flavor: SpawnFlavor) -> bool {
    let bit = reserved_cleanup_poison_bit(flavor);
    bit != 0 && (SPAWN_CLEANUP_POISONED_RESERVED.load(Ordering::Acquire) & bit) != 0
}

fn record_initial_image_abort_result(
    seq: u64,
    pid: u32,
    stage: &str,
    flavor: SpawnFlavor,
    result: libos_common::Result<abi::proc::EnvAbortReceiptV1>,
) {
    sched::remove_task(pid);
    match result {
        Ok(receipt) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup abort committed pid={} stage={} root=0x{:x} unmapped_pages={} unmapped_blocks={} role=spawn_abort_receipt acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                pid,
                stage,
                receipt.root,
                receipt.unmapped_pages,
                receipt.unmapped_blocks
            );
        }
        Err(err) => {
            let bit = reserved_cleanup_poison_bit(flavor);
            if bit != 0 {
                SPAWN_CLEANUP_POISONED_RESERVED.fetch_or(bit, Ordering::AcqRel);
            }
            // 0 means no 606/624 refusal was observed for this attempt: the
            // failure came from a libOS step before or after the syscall.
            let kernel_ret = kagiroi_compat_rt::take_last_exo_abort_env_ret();
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup abort failed pid={} stage={} err={:?} kernel_ret={} action=poison_fail_closed role=spawn_abort_receipt acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                pid,
                stage,
                err,
                kernel_ret
            );
        }
    }
}

/// Run one abort with a cleared Kernel-answer slot, so the failure log reads
/// this attempt's 606/624 return and not an earlier one.
fn abort_with_fresh_kernel_answer_v1<T>(abort: impl FnOnce() -> T) -> T {
    let _ = kagiroi_compat_rt::take_last_exo_abort_env_ret();
    abort()
}

trait AbortCreatingInitialImageCustodyV1 {
    fn pid(&self) -> u32;
    fn abort_exact(self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1>;
}

impl AbortCreatingInitialImageCustodyV1 for SpawnInitialImageTargetCustodyV1 {
    fn pid(&self) -> u32 {
        self.proc().pid()
    }

    fn abort_exact(self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        self.abort()
    }
}

impl AbortCreatingInitialImageCustodyV1 for InitialImageAdmissionBoundTargetV1 {
    fn pid(&self) -> u32 {
        self.target().proc().pid()
    }

    fn abort_exact(self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        let (target, _) = self.into_parts();
        target.abort()
    }
}

impl AbortCreatingInitialImageCustodyV1 for SpawnInitialImageCreatingCustodyV1 {
    fn pid(&self) -> u32 {
        self.proc().pid()
    }

    fn abort_exact(self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        self.abort()
    }
}

fn abort_creating_initial_image_fail_closed<Owner>(
    seq: u64,
    owner: Owner,
    stage: &str,
    flavor: SpawnFlavor,
) where
    Owner: AbortCreatingInitialImageCustodyV1,
{
    let pid = owner.pid();
    let result = abort_with_fresh_kernel_answer_v1(|| owner.abort_exact());
    record_initial_image_abort_result(seq, pid, stage, flavor, result);
}

fn abort_prepared_initial_image_fail_closed(
    seq: u64,
    owner: SpawnInitialImagePreparedCustodyV1,
    stage: &str,
    flavor: SpawnFlavor,
) {
    let pid = owner.proc().pid();
    let result = abort_with_fresh_kernel_answer_v1(|| owner.abort());
    record_initial_image_abort_result(seq, pid, stage, flavor, result);
}

fn record_initial_image_unknown_outcome(seq: u64, pid: u32, stage: &str, _flavor: SpawnFlavor) {
    sched::remove_task(pid);
    serial_println!(
        "[ORCH][SPAWN] seq={} initial image transition unknown pid={} stage={} action=cleanup_ledger_retry role=initial_image_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
        seq,
        pid,
        stage
    );
}

/// Response a refused runqueue-slot reservation returns. A full table is a
/// shortage the caller may retry after another process exits; nothing was
/// created, so it is not an internal failure.
fn spawn_task_slot_refusal_v1(error: sched::TaskSlotReserveErrorV1) -> (u32, u32) {
    match error {
        sched::TaskSlotReserveErrorV1::TableFull { .. } => {
            (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_RESOURCE_EXHAUSTED)
        }
        sched::TaskSlotReserveErrorV1::EpochExhausted => {
            (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL)
        }
    }
}

/// Promise the child's runqueue slot before the Kernel creates it. The
/// promise is bound to the PID only after `mark_prepared`, so a full table
/// refuses here with no process to abort.
fn reserve_spawn_task_slot_v1(seq: u64) -> Result<sched::TaskSlotReservationV1, (u32, u32)> {
    sched::reserve_task_slot().map_err(|error| {
        let (occupied, reserved) = match error {
            sched::TaskSlotReserveErrorV1::TableFull {
                occupied, reserved, ..
            } => (occupied, reserved),
            sched::TaskSlotReserveErrorV1::EpochExhausted => (0, 0),
        };
        serial_println!(
            "[ORCH][SPAWN] seq={} task slot unavailable err={} occupied={} reserved={} capacity={} action=reject_before_create role=scheduler_admission acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq,
            error.label(),
            occupied,
            reserved,
            sched::MAX_TASKS_PER_CORE
        );
        spawn_task_slot_refusal_v1(error)
    })
}

static SPAWN_STDOUT_SINK_CREATE_LOCK: Mutex<()> = Mutex::new(());
static SPAWN_STDOUT_SINK_ROUTE_POISONED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
enum SpawnCreateWithStdoutSinkError<E> {
    RoutePoisoned,
    BindTarget { source: E, restore: Option<E> },
    Create { source: E, restore: Option<E> },
    RestoreAfterCreate(E),
}

fn create_with_spawn_stdout_sink<T, E, FBind, FRestore, FCreate, FCleanup>(
    binding: Option<SpawnStdoutSinkBinding>,
    route_poisoned: &AtomicBool,
    mut bind: FBind,
    mut restore_serial: FRestore,
    create: FCreate,
    cleanup: FCleanup,
) -> Result<T, SpawnCreateWithStdoutSinkError<E>>
where
    FBind: FnMut(&abi::log::LogSinkCapabilityV1) -> Result<(), E>,
    FRestore: FnMut() -> Result<(), E>,
    FCreate: FnOnce() -> Result<T, E>,
    FCleanup: FnOnce(T),
{
    // LogSink routing is global to the current OrchestratorOS process. Every
    // spawn ABI must share this lock, including untracked creates, so no child
    // can accidentally inherit another request's temporary sink.
    let _guard = SPAWN_STDOUT_SINK_CREATE_LOCK.lock();
    if route_poisoned.load(Ordering::Acquire) {
        return Err(SpawnCreateWithStdoutSinkError::RoutePoisoned);
    }
    let Some(binding) = binding else {
        return create().map_err(|source| SpawnCreateWithStdoutSinkError::Create {
            source,
            restore: None,
        });
    };

    if let Err(source) = bind(&binding.capability) {
        let restore = restore_serial().err();
        if restore.is_some() {
            route_poisoned.store(true, Ordering::Release);
        }
        return Err(SpawnCreateWithStdoutSinkError::BindTarget { source, restore });
    }
    let created = match create() {
        Ok(created) => created,
        Err(source) => {
            let restore = restore_serial().err();
            if restore.is_some() {
                route_poisoned.store(true, Ordering::Release);
            }
            return Err(SpawnCreateWithStdoutSinkError::Create { source, restore });
        }
    };
    if let Err(err) = restore_serial() {
        route_poisoned.store(true, Ordering::Release);
        cleanup(created);
        return Err(SpawnCreateWithStdoutSinkError::RestoreAfterCreate(err));
    }
    Ok(created)
}

const ROOTFS_OPTION_KERNEL_FALLBACK: &str = "kagiroi-kernel-rootfs-fallback=1";
const ROOTFS_OPTION_KERNEL_ONLY: &str = ioos::oci::sealed_kernel_config::KERNEL_ONLY_OPTION;

fn rootfs_options_kernel_only(options: &str) -> bool {
    options
        .split(',')
        .any(|opt| opt.trim() == ROOTFS_OPTION_KERNEL_ONLY)
}

fn rootfs_options_allow_kernel_fallback(options: &str) -> bool {
    options
        .split(',')
        .any(|opt| opt.trim() == ROOTFS_OPTION_KERNEL_FALLBACK)
}

fn interp_source_for_rootfs_options(
    options: &str,
) -> libos_common::Result<uelf::LinuxInterpSource> {
    match (
        rootfs_options_allow_kernel_fallback(options),
        rootfs_options_kernel_only(options),
    ) {
        (true, true) => Err(libos_common::Error::InvalidArgument),
        (false, true) => Ok(uelf::LinuxInterpSource::KernelOnly),
        (true, false) => Ok(uelf::LinuxInterpSource::KernelPreferred),
        (false, false) => Ok(uelf::LinuxInterpSource::SharedView),
    }
}

fn rootfs_options_append_kernel_fallback(options: &str) -> alloc::string::String {
    let trimmed = options.trim();
    if trimmed.is_empty() {
        return alloc::string::String::from(ROOTFS_OPTION_KERNEL_FALLBACK);
    }
    if rootfs_options_allow_kernel_fallback(trimmed) {
        return alloc::string::String::from(trimmed);
    }
    let mut out = alloc::string::String::with_capacity(
        trimmed.len() + 1 + ROOTFS_OPTION_KERNEL_FALLBACK.len(),
    );
    out.push_str(trimmed);
    out.push(',');
    out.push_str(ROOTFS_OPTION_KERNEL_FALLBACK);
    out
}

fn install_elf_loader_diag_sink() {
    uelf::set_elf_diag_sink(Some(crate::serial::serial_write_bytes));
}

struct ResolveLinuxElfSnapshotForSpawnInput<'a> {
    image_bytes: uelf::SpawnElfInput<'a>,
    namespace_hint: abi::namespace::NamespaceId,
    rootfs_info: Option<&'a BootInfoRootFs<'a>>,
    mounts: &'a [BootInfoMount<'a>],
}

fn resolve_linux_elf_snapshot_for_spawn(
    input: ResolveLinuxElfSnapshotForSpawnInput<'_>,
) -> libos_common::Result<uelf::SpawnElfSnapshot> {
    let ResolveLinuxElfSnapshotForSpawnInput {
        image_bytes,
        namespace_hint,
        rootfs_info,
        mounts,
    } = input;
    install_elf_loader_diag_sink();
    if rootfs_info.is_none() && mounts.is_empty() {
        return image_bytes.resolve(None);
    }
    let rootfs = match rootfs_info {
        Some(rootfs) if rootfs.kind == RootFsKind::PATH.0 && !rootfs.source.is_empty() => rootfs,
        _ => {
            return image_bytes.resolve(None);
        }
    };
    let interp_mounts: alloc::vec::Vec<uelf::LinuxInterpMountView<'_>> = mounts
        .iter()
        .map(|mount| uelf::LinuxInterpMountView {
            kind: MountKind(mount.kind),
            source: mount.source,
            target: mount.target,
        })
        .collect();
    let allow_kernel_rootfs_fallback = rootfs_options_allow_kernel_fallback(rootfs.options);
    if allow_kernel_rootfs_fallback || !rootfs.options.is_empty() {
        serial_println!(
            "[ORCH][SPAWN] interp_view ns={} rootfs={} allow_kernel_fallback={} options={}",
            namespace_hint.raw(),
            rootfs.source,
            if allow_kernel_rootfs_fallback { 1 } else { 0 },
            rootfs.options
        );
    }
    let interp_view = uelf::LinuxInterpLoadView {
        namespace: namespace_hint,
        rootfs_path: rootfs.source,
        mounts: interp_mounts.as_slice(),
        source: interp_source_for_rootfs_options(rootfs.options)?,
    };
    image_bytes.resolve(Some(&interp_view))
}

fn spawn_image_is_path_ref(flags: u32) -> bool {
    (flags & IMAGE_REF_FLAG_PATH_REF) != 0
}

fn parse_spawn_image_path_ref(bytes: &[u8]) -> Result<&str, SpawnFailure> {
    if bytes.is_empty() || bytes.len() > 4096 || bytes.contains(&0) {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE));
    }
    let path =
        core::str::from_utf8(bytes).map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE))?;
    if !path.starts_with('/') {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE));
    }
    for component in path.split('/') {
        if component == ".." {
            return Err(SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE));
        }
    }
    Ok(path)
}

fn digest_prefix_u32(bytes: &[u8]) -> u32 {
    let mut out = 0u32;
    for byte in bytes.iter().take(4) {
        out = (out << 8) | (*byte as u32);
    }
    out
}

fn resolve_path_ref_image_snapshot(
    policy: IntegrityPolicy,
    path: &str,
    expected_hash: Option<&[u8]>,
) -> Result<uelf::SpawnElfInput<'static>, SpawnFailure> {
    if policy != IntegrityPolicy::REQUIRE_HASH {
        serial_println!(
            "[ORCH][SPAWN] path_ref integrity deny path={} reason=policy policy={} role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
            path,
            policy.0
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    let Some(expected) = expected_hash else {
        serial_println!(
            "[ORCH][SPAWN] path_ref integrity deny path={} reason=missing_expected_hash policy={} role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
            path,
            policy.0
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    };
    if expected.len() != 32 {
        serial_println!(
            "[ORCH][SPAWN] path_ref integrity deny path={} reason=bad_expected_hash_len expected_len={} role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
            path,
            expected.len()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    // A boot-archive image past the whole-read budget (the browser, the guest
    // CLIs) is read in windows the kernel binds to the file's digest, not held
    // whole, and has no length limit; where that read is not available the
    // whole file is read and checked within the installed budget. One rule for
    // every path (`ioos::process_image_replacement::image_budget`).
    use ioos::process_image_replacement::{boot_image_len, image_budget};
    let installed = if boot_image_len(path).is_some_and(image_budget::reads_in_windows) {
        uelf::SpawnElfInput::open_boot(path, usize::MAX).or_else(|| {
            uelf::SpawnElfInput::read_boot(path, image_budget::INSTALLED_WHOLE_BYTES).ok()
        })
    } else {
        uelf::read_rootfs_file_kernel_first(path).map(|bytes| {
            let digest = ioos::image_digest::digest_parts(&[&bytes]);
            (
                uelf::SpawnElfInput::from_bytes(alloc::borrow::Cow::Owned(bytes)),
                digest,
            )
        })
    };
    let (snapshot, actual) = match installed {
        Some((bytes, digest)) if bytes.len() != 0 => (bytes, digest),
        _ => {
            serial_println!(
                "[ORCH][SPAWN] path_ref integrity deny path={} reason=snapshot_unavailable role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
                path
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
        }
    };
    serial_println!(
        "[ORCH][SPAWN] path_ref integrity path={} bytes={} role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
        path,
        snapshot.len()
    );
    if actual.as_slice() != expected {
        serial_println!(
            "[ORCH][SPAWN] path_ref integrity deny path={} reason=digest_mismatch bytes={} expected_prefix=0x{:08x} actual_prefix=0x{:08x} role=orchestrator_path_ref_integrity acceptance_eligible=0 direct_merge=0 release_proof=0",
            path,
            snapshot.len(),
            digest_prefix_u32(expected),
            digest_prefix_u32(actual.as_slice())
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    Ok(snapshot)
}

fn env_key_equals(env: &[&str], key: &str, expected_value: &str) -> bool {
    env.iter().any(|entry| {
        let Some((entry_key, value)) = entry.split_once('=') else {
            return false;
        };
        entry_key == key && value == expected_value
    })
}

fn codex_cli_identity_env_matches(env: &[&str]) -> bool {
    env_key_equals(
        env,
        libos_common::spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV_KEY,
        libos_common::spawn_policy::OFFICIAL_CODEX_CLI_APP_ID,
    )
}

fn owner_file_sink_matches(trace_id: u64, sink: Option<SpawnStdoutSinkBinding>) -> bool {
    sink.is_some_and(|binding| {
        abi::spawn::spawn_trace_requires_stdout_sink_binding(trace_id)
            && binding.trace_id == trace_id
            && binding.control_seq != 0
            && binding.capability.is_structurally_valid_strict()
            && binding.capability.owner_pid == libos_common::spawn_policy::DISPLAYOS_PID
    })
}

fn stdout_sink_binding_posture_allowed(req: &abi::spawn::SpawnRequestRefV2<'_>) -> bool {
    // Diagnostic builds only (FD-table migration stage 5a and 5b probes): a
    // terminal run job of the system Python with an output binding, so
    // DisplayOS can nominate it for a private workspace. Product builds have
    // no such case. Removal condition: the 5b acceptance tests have a decided
    // regular launch and are replaced by acceptance under the product
    // workload (Chromium login, `run kagiroi-build-hello`).
    #[cfg(feature = "run-workspace-probe")]
    if req.image_bytes() == libos_common::dawn_build::PYTHON.as_bytes()
        && req.header.sandbox.service_kind == SandboxServiceKind::USER
        && req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH
    {
        return true;
    }
    if req.image_bytes() == libos_common::dawn_build::PYTHON.as_bytes() {
        use sha2::{Digest, Sha256};
        let Ok(claimed) = <&[u8; 32]>::try_from(req.integrity_hash_bytes()) else {
            return false;
        };
        if !libos_common::dawn_build::matches(req, claimed)
            && !libos_common::codex_owner_helper::matches(req, claimed)
        {
            return false;
        }
        return ioos::elf::read_kernel_rootfs_only_file(libos_common::dawn_build::PYTHON)
            .is_some_and(|image| <[u8; 32]>::from(Sha256::digest(&image)) == *claimed);
    }
    if hello_sink_admission::allows_virtio_gpu_probe(req, linked_boot_kex(&VIRTIO_GPU_PROBE_KEX)) {
        return true;
    }
    if hello_sink_admission::allows_endpoint_mmio_probe(
        req,
        linked_boot_kex(&ENDPOINT_MMIO_PROBE_KEX),
    ) {
        return true;
    }
    if hello_sink_admission::allows(req, linked_boot_kex(&HELLO_WORLD_KEX)) {
        return true;
    }
    if proc_ipc_parent::posture_allowed(req) {
        return true;
    }
    #[cfg(kagiroi_linux_hello_probe)]
    if req.argv().next().is_none()
        && hello_sink_admission::allows_pinned_elf(
            req,
            include_bytes!(concat!(env!("OUT_DIR"), "/linux-hello-probe.elf")),
        )
    {
        return true;
    }
    #[cfg(feature = "hello-hotload")]
    if hello_sink_admission::allows_pinned_elf(req, HELLO_HOTLOAD_CANDIDATE_ELF) {
        return true;
    }
    if req.header.sandbox.service_kind == SandboxServiceKind::AGENTWORKSPACEOS_BROKER {
        return false;
    }
    if req.header.sandbox.service_kind != SandboxServiceKind::USER
        || req.header.runtime != RuntimeId::LINUX
        || req.header.image.kind != ImageKind::ELF
        || (req.header.image.flags & IMAGE_REF_FLAG_PATH_REF) == 0
        || req.header.integrity.policy != IntegrityPolicy::REQUIRE_HASH
        || req.integrity_hash_bytes().len() != 32
    {
        return false;
    }
    let Ok(path) = core::str::from_utf8(req.image_bytes()) else {
        return false;
    };
    if !libos_common::spawn_policy::official_codex_cli_path_allowed(path) {
        return false;
    }
    let argv: Vec<&str> = req.argv().map(|arg| req.str_slice(arg)).collect();
    let exact_command = (argv.len() == 2 && argv[0] == "codex" && argv[1] == "--version")
        || (argv.len() == 6
            && argv[0] == "codex"
            && argv[1] == "exec"
            && argv[2] == "--skip-git-repo-check"
            && argv[3] == "--ignore-user-config"
            && argv[4] == "--json"
            && argv[5] == "ping");
    if argv.get(1) == Some(&"login") {
        return libos_common::codex_device_login::matches(req);
    }
    if !exact_command
        || req.str_slice(req.header.cwd)
            != libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD
    {
        return false;
    }
    let env: Vec<&str> = req.env().map(|entry| req.str_slice(entry)).collect();
    codex_cli_identity_env_matches(env.as_slice())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DawnBrowserLaunch {
    Desktop,
    SkyPage,
}

// Only the integrated browser launch has a second network channel. Its
// argv and env must match the interactive desktop route exactly.
fn dawn_browser_socket_request(
    req: &abi::spawn::SpawnRequestRefV2<'_>,
    flavor: SpawnFlavor,
    runtime: RuntimeId,
    path: Option<&str>,
    env: &[&str],
) -> Option<DawnBrowserLaunch> {
    if flavor != SpawnFlavor::UserPosix
        || runtime != RuntimeId::LINUX
        || req.header.integrity.policy != IntegrityPolicy::REQUIRE_HASH
        || req.integrity_hash_bytes().len() != 32
    {
        return None;
    }
    let mut argv = req.argv().map(|a| req.str_slice(a)).peekable();
    let mut canonical_startup = true;
    let app_id = match (path, argv.next()) {
        (Some("/usr/lib/chromium/chromium"), Some("chromium"))
            if argv.next() == Some("--ozone-platform=wayland") =>
        {
            let no_first_run = argv
                .next_if_eq(&libos_common::spawn_policy::DAWN_CHROMIUM_NO_FIRST_RUN)
                .is_some();
            let software = argv
                .next_if_eq(&libos_common::spawn_policy::DAWN_CHROMIUM_SOFTWARE_RENDERING)
                .is_some()
                && argv
                    .next_if_eq(&libos_common::spawn_policy::DAWN_CHROMIUM_NO_SHADER_DISK_CACHE)
                    .is_some();
            canonical_startup = no_first_run && software;
            let login_profile = argv.next_if(|arg| {
                matches!(
                    *arg,
                    "--incognito" | libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE
                )
            });
            if login_profile == Some(libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE) {
                let _ = argv.next_if_eq(&libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_TRANSPORT);
            }
            if login_profile.is_some()
                && !argv
                    .peek()
                    .is_some_and(|url| libos_common::codex_device_login::is_authorization_url(url))
            {
                return None;
            }
            "chromium"
        }
        (Some(libos_common::spawn_policy::GOOGLE_CHROME_STABLE_ELF), Some("chrome"))
            if argv.next() == Some("--ozone-platform=wayland") =>
        {
            "google-chrome"
        }
        (Some("/usr/bin/netsurf-gtk"), Some("netsurf-gtk")) => "netsurf-gtk",
        (Some(libos_common::spawn_policy::DAWN_FIREFOX_ESR_ELF), Some("firefox-esr")) => {
            "firefox-esr"
        }
        _ => return None,
    };
    let mut launch = DawnBrowserLaunch::Desktop;
    if let Some(url) = argv.next() {
        if argv.next().is_some() || url.bytes().any(|b| b <= 32 || b == 127) {
            return None;
        }
        if canonical_startup && libos_common::sky_pages::is_dawn_sky_page(url) {
            launch = DawnBrowserLaunch::SkyPage;
        } else if !(url == "about:blank"
            || url.starts_with("https://auth.openai.com/")
            || url.starts_with("https://chatgpt.com/"))
        {
            return None;
        }
    }
    let profile = ioos::oci::OciRuntimeEnvHints {
        profile: abi::spawn::AppRuntimeProfile::GTK4_RELAXED,
        wayland_required: true,
        wayland_socket_name: None,
        wayland_app_id: Some(app_id),
        package_app_id: Some(app_id),
        dbus_internal_bus: false,
        ime_enabled: false,
        ime_method: None,
    };
    let mut expected = ioos::oci::finalize_launch_env(&[], &[], Some(&profile));
    if path == Some(libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH) {
        libos_common::spawn_policy::set_dawn_desktop_user_env(&mut expected);
    }
    env.iter()
        .copied()
        .eq(expected.iter().map(|e| e.as_str()))
        .then_some(launch)
}

#[cfg(any(
    test,
    all(
        feature = "stream-client-diagnostic",
        not(feature = "stream-tls-diagnostic"),
        debug_assertions,
        not(feature = "codex-host-callback")
    )
))]
fn is_stream_client_diagnostic(
    req: &abi::spawn::SpawnRequestRefV2<'_>,
    flavor: SpawnFlavor,
) -> bool {
    #[cfg(feature = "stream-upload-diagnostic")]
    const CLIENT: &[u8] = include_bytes!(
        "../../../../tests/fixtures/network_authority/stream_client/upload-client.fixture"
    );
    #[cfg(not(feature = "stream-upload-diagnostic"))]
    const CLIENT: &[u8] = include_bytes!(
        "../../../../tests/fixtures/network_authority/stream_client/stream-client.fixture"
    );
    flavor == SpawnFlavor::UserPosix
        && req.header.runtime == RuntimeId::LINUX
        && req.header.domain.entry.kind == EntryKind::NATIVE
        && req.header.sandbox.service_kind == SandboxServiceKind::USER
        && req.header.sandbox.flags == 0
        && req.header.flags == 0
        && req.header.rootfs.kind == RootFsKind::NONE
        && req.header.namespace_hint.is_unbound()
        && req.header.image.kind == ImageKind::ELF
        && req.header.image.flags == 0
        && req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH
        && req.image_bytes() == CLIENT
        && req.integrity_hash_bytes() == Sha256::digest(CLIENT).as_slice()
        && req.str_slice(req.header.cwd) == "/"
        && req.argv().map(|a| req.str_slice(a)).eq(["stream-client"])
        && req.env().next().is_none()
        && req.mounts().next().is_none()
        && req.event_rings().next().is_none()
        && req.caps_required().next().is_none()
        && req.caps_optional().next().is_none()
}

/// Diagnostic builds only (`run-network-probe`): the socket a terminal run
/// job's wrapper reports to (`displayos::runtime::run_job`), its argument.
#[cfg(any(test, feature = "run-network-probe"))]
const RUN_JOB_SOCKET: &str = "/run/user/0/kagi-run";

/// Diagnostic builds only (`run-network-probe`, FD-table migration stage
/// B4-1): the system Python a terminal run job starts as its wrapper gets the
/// user application's NetworkOS slot. The slot's pages are delegable, so the
/// program the wrapper runs (a guest probe) inherits them across its fork and
/// exec and can open a network connection (`abi::compat_connection`, kind
/// Network) with the authority the official Codex CLI holds in a product
/// build. Product builds have no such case. Removal condition: the libOS
/// serves the Codex CLI's and the browser leader's network calls over the
/// connection (stage B4-2) and the acceptance runs under that product
/// workload.
#[cfg(any(test, feature = "run-network-probe"))]
fn network_probe_requests_user_app_slot<'a>(
    flavor: SpawnFlavor,
    runtime: RuntimeId,
    image_path: Option<&str>,
    mut argv: impl Iterator<Item = &'a str>,
) -> bool {
    flavor == SpawnFlavor::UserPosix
        && runtime == RuntimeId::LINUX
        && image_path == Some(libos_common::dawn_build::PYTHON)
        && argv.any(|arg| arg == RUN_JOB_SOCKET)
}

/// The NetworkOS slot a spawn receives for what its environment declares,
/// from the grant table (`libos_common::app_net_grant`). `digest` is the
/// image's verified SHA-256 where the request bound one. Nothing declared is
/// no slot; a declaration the table refuses denies the spawn.
fn app_net_slot_for_spawn(
    flavor: SpawnFlavor,
    runtime: RuntimeId,
    image_path: Option<&str>,
    digest: Option<&[u8; 32]>,
    argv: &[&str],
    env: &[&str],
    program_digest: impl Fn(&str) -> Option<[u8; 32]>,
) -> Result<Option<usize>, SpawnFailure> {
    use libos_common::app_net_grant as grants;
    if grants::declared(env) == grants::Declared::Nothing {
        return Ok(None);
    }
    if !matches!(flavor, SpawnFlavor::UserPosix) || runtime != RuntimeId::LINUX {
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    // The Dawn terminal's `run`: the wrapper receives the program's grant,
    // which its forked child keeps.
    let decision = match grants::decide_run_wrapper(image_path, argv, env, program_digest) {
        Ok(None) => grants::decide(image_path, digest, env),
        other => other,
    };
    match decision {
        Ok(row) => Ok(row.map(|row| row.slot)),
        Err(refusal) => {
            serial_println!(
                "[ORCH][SPAWN] app_net refused path={} reason={:?} role=orchestrator_app_net_grant acceptance_eligible=0 direct_merge=0 release_proof=0",
                image_path.unwrap_or("-"),
                refusal
            );
            Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY))
        }
    }
}

/// The digest the image's digest record lists for `path` (the program a
/// `run` wrapper starts). Only the guest has the record.
fn program_record_digest(path: &str) -> Option<[u8; 32]> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        uelf::sha256_rootfs_file_kernel_first(path)
            .ok()
            .map(|(digest, _)| digest)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = path;
        None
    }
}

/// The digest a path-ref image is loaded against. A boot file read in
/// windows is never held whole, so its load is bound to the digest this
/// request verified (the loader refuses it without one), whatever its path.
/// The retained Chromium and Codex snapshots keep their reuse of the verified
/// public digests.
fn path_ref_load_digest(
    windowed: bool,
    image_path: Option<&str>,
    integrity_hash: Option<&[u8]>,
) -> Option<[u8; 32]> {
    let bound = windowed
        || (cfg!(all(target_arch = "aarch64", feature = "dawn-browser-image"))
            && image_path.is_some_and(libos_common::spawn_policy::is_chromium_browser_elf))
        || (cfg!(all(target_arch = "aarch64", feature = "codex-guest-image"))
            && image_path == Some(libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH));
    if !bound || image_path.is_none() {
        return None;
    }
    integrity_hash.and_then(|value| value.try_into().ok())
}

fn handle_spawn_request_v2_inner(
    seq: u64,
    req: &abi::spawn::SpawnRequestRefV2<'_>,
    registration_context: InitialImageEndpointRequestContextV1<'_>,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
    audit_meta: Option<SpawnAuditV3Meta>,
    stdout_sink_binding: Option<SpawnStdoutSinkBinding>,
    sink_admission: Option<tracked_sink_admission::Admission>,
    progress: &mut gpu_progress::Observer<'_>,
) -> SpawnResponsePacket {
    if EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire) {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=exact_private_file_rollback_poisoned action=spawn_server_fail_stop role=ephemeral_private_file_exact_consumer acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0);
    }
    let (sink_admitted, gio_selected) = match sink_admission {
        Some(admission) => match admission.consume(req) {
            Ok(gio) => (true, gio),
            Err(_) => {
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_DENIED,
                    SPAWN_REASON_POLICY_DENY,
                    0,
                    0,
                );
            }
        },
        None => (false, false),
    };
    let private_owner_helper = req.image_bytes() == libos_common::dawn_build::PYTHON.as_bytes()
        && req
            .integrity_hash_bytes()
            .try_into()
            .is_ok_and(|digest| libos_common::codex_owner_helper::matches(req, digest));
    let missing_private_sink = private_owner_helper
        && !owner_file_sink_matches(registration_context.trace_id, stdout_sink_binding);
    let package_sink = stdout_sink_binding.is_some_and(|sink| {
        sink.trace_id == registration_context.trace_id
            && sink.control_seq != 0
            && sink.capability.is_structurally_valid_strict()
            && sink.capability.owner_pid == libos_common::spawn_policy::DISPLAYOS_PID
            && libos_common::pkg_source::may_bind_workspace(
                req,
                registration_context.original_validated_payload,
            )
    });
    if missing_private_sink
        || (stdout_sink_binding.is_some()
            && !sink_admitted
            && !package_sink
            && !stdout_sink_binding_posture_allowed(req))
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=stdout_sink_binding_policy role=spawn_stdout_sink_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let mmio_probe_admission = if let Some(binding) = stdout_sink_binding {
        endpoint_mmio_probe::Admission::from_exact_request(req, seq, binding)
    } else {
        None
    };
    // The process IPC app is launched only with its page and its notification
    // capability; when those cannot be prepared now, it is not launched. The
    // admission holds the page for this request and goes with its pending
    // launch; every return below that drops it gives the page back.
    let proc_ipc_admission = match stdout_sink_binding
        .map(|binding| proc_ipc_parent::Admission::from_exact_request(req, seq, binding.trace_id))
    {
        Some(Ok(admission)) => admission,
        Some(Err(_)) => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=proc_ipc_parent_busy role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            );
        }
        None => None,
    };
    let gpu_probe_admission = stdout_sink_binding
        .and_then(|binding| gpu_endpoint::Admission::from_exact_request(req, seq, binding));
    if hello_sink_admission::requires_gpu_admission(req, linked_boot_kex(&VIRTIO_GPU_PROBE_KEX))
        && gpu_probe_admission.is_none()
    {
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let runtime = req.header.runtime;
    let service_kind = req.header.sandbox.service_kind;
    if service_kind == SandboxServiceKind::AGENTWORKSPACEOS_BROKER {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=retired_process_image_broker role=agentworkspaceos_broker_initial_image acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let flavor = spawn_flavor_for_request(service_kind, runtime);
    let mut image_kind = req.header.image.kind;
    let mut image_bytes = req.image_bytes();
    let mut kex_from_user_elf = false;
    let mut embedded_kex_label: Option<&'static str> = None;
    let integrity_hash = if req.integrity_hash_bytes().is_empty() {
        None
    } else {
        Some(req.integrity_hash_bytes())
    };
    if image_kind == ImageKind::KEX && image_bytes.is_empty() {
        image_bytes = match service_kind {
            SandboxServiceKind::STORAGE => linked_boot_kex(&STORAGEOS_KEX),
            SandboxServiceKind::NETWORK => linked_boot_kex(&NETWORKOS_KEX),
            SandboxServiceKind::DIAGNOSTICS => linked_boot_kex(&DIAGNOSTICSOS_KEX),
            SandboxServiceKind::DISPLAY => display_image(),
            _ => &[],
        };
        embedded_kex_label = match service_kind {
            SandboxServiceKind::STORAGE => Some("storageos"),
            SandboxServiceKind::NETWORK => Some("networkos"),
            SandboxServiceKind::DIAGNOSTICS => Some("diagnosticsos"),
            SandboxServiceKind::DISPLAY => Some("displayos"),
            _ => None,
        };
        if image_bytes.is_empty() {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=missing_embedded_kex service={:?}",
                seq,
                service_kind
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_IMAGE,
                0,
                0,
            );
        }
    }

    if image_kind != ImageKind::KEX && image_kind != ImageKind::ELF && image_kind != ImageKind::PE {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_image kind={:?}",
            seq,
            image_kind
        );
        return build_response_packet(seq, SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_IMAGE, 0, 0);
    }

    if let Err(failure) =
        enforce_direct_image_integrity_posture(flavor, image_kind, req.header.integrity.policy)
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=unsigned_user_image kind={:?}",
            seq,
            image_kind
        );
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }

    if is_user_flavor(flavor) && image_kind == ImageKind::PE {
        serial_println!(
            "[ORCH][KEXIMP] seq={} reject reason=user_pe_unsupported",
            seq
        );
        return build_response_packet(seq, SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_IMAGE, 0, 0);
    }

    if image_kind == ImageKind::KEX {
        if req.header.domain.entry.kind != EntryKind::LIBOS {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=bad_entry kind={:?}",
                seq,
                req.header.domain.entry.kind
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
    } else if req.header.domain.entry.kind != EntryKind::NATIVE
        && req.header.domain.entry.kind != EntryKind::LIBOS
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_entry kind={:?}",
            seq,
            req.header.domain.entry.kind
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }

    let rootfs_info = match req.header.rootfs.kind {
        RootFsKind::NONE => None,
        RootFsKind::PATH => {
            let source = req.str_slice(req.header.rootfs.source);
            if source.is_empty() {
                serial_println!("[ORCH][SPAWN] reject seq={} reason=bad_rootfs", seq);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_REQUEST,
                    0,
                    0,
                );
            }
            let options = req.str_slice(req.header.rootfs.options);
            Some(BootInfoRootFs {
                kind: req.header.rootfs.kind.0,
                flags: req.header.rootfs.flags,
                source,
                options,
            })
        }
        _ => {
            serial_println!("[ORCH][SPAWN] reject seq={} reason=bad_rootfs", seq);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
    };
    let interp_rootfs_info = rootfs_info.as_ref().map(|rootfs| BootInfoRootFs {
        kind: rootfs.kind,
        flags: rootfs.flags,
        source: rootfs.source,
        options: rootfs.options,
    });

    let mut mount_infos: alloc::vec::Vec<BootInfoMount<'_>> = alloc::vec::Vec::new();
    for m in req.mounts() {
        let target = req.str_slice(m.target);
        if target.is_empty() || !target.starts_with('/') {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=bad_mount target={}",
                seq,
                target
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
        let source = req.str_slice(m.source);
        if m.kind == MountKind::BIND && source.is_empty() {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=bad_mount_source target={}",
                seq,
                target
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
        let fstype = req.str_slice(m.fstype);
        let options = req.str_slice(m.options);
        mount_infos.push(BootInfoMount {
            kind: m.kind.0,
            flags: m.flags,
            source,
            target,
            fstype,
            options,
        });
    }

    if req.header.caps.flags != 0
        || req.header.sandbox.flags != 0
        || req.header.sandbox.reserved != 0
        || req.header.domain.flags != 0
    {
        serial_println!("[ORCH][SPAWN] reject seq={} reason=bad_flags", seq);
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }

    if req.event_rings().next().is_some() {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=event_ring_influence_unverified",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }

    if !spawn_policy::runtime_allowed_for_service(service_kind, runtime) {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_runtime runtime=0x{:x}",
            seq,
            runtime.0
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }

    if let Some(reserved_pid) = reserved_pid_for_flavor(flavor) {
        if reserved_cleanup_poisoned(flavor) {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} flavor={} reason=cleanup_poisoned action=fail_closed role=spawn_abort_receipt acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                flavor.label()
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
        match reserved_spawn_occupancy(flavor, reserved_pid) {
            Ok(ReservedSpawnOccupancy::Vacant) => {}
            Ok(ReservedSpawnOccupancy::Committed) => {
                serial_println!(
                    "[ORCH][SPAWN] skip committed flavor={} pid={}",
                    flavor.label(),
                    reserved_pid
                );
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_OK,
                    resp_reason: SPAWN_REASON_NONE,
                    resp_caps: 0,
                    budget_mem: 0,
                    budget_cpu_weight: 0,
                    flavor,
                    v3_meta: audit_meta,
                });
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_OK,
                    SPAWN_REASON_NONE,
                    reserved_pid,
                    0,
                );
            }
            Ok(state) => {
                serial_println!(
                    "[ORCH][SPAWN] reject seq={} flavor={} pid={} reason=reserved_occupancy_{:?} action=fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    flavor.label(),
                    reserved_pid,
                    state
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
            Err(reason) => {
                serial_println!(
                    "[ORCH][SPAWN] reject seq={} flavor={} reason=authority_unavailable detail={} action=fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    flavor.label(),
                    reason
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        }
    }

    // Temporarily prefer direct ELF load for user apps.
    // User ELF->KEX import path is kept for future optimization but can hit
    // platform-specific load restrictions under GTK4 workloads.
    let enable_user_elf_kex_import = false;
    let imported_user_elf_kex =
        if enable_user_elf_kex_import && is_user_flavor(flavor) && image_kind == ImageKind::ELF {
            let converted = match import_user_elf_to_kex_with_cas(
                seq,
                image_bytes,
                req.header.integrity.policy,
                integrity_hash,
            ) {
                Ok(bytes) => bytes,
                Err(err) => {
                    serial_println!("[ORCH][KEXIMP] seq={} reject err={:?}", seq, err);
                    return kex_import_failure_to_response(seq, err);
                }
            };
            Some(converted)
        } else {
            None
        };
    if let Some(buf) = imported_user_elf_kex.as_ref() {
        image_kind = ImageKind::KEX;
        image_bytes = buf.as_slice();
        kex_from_user_elf = true;
    }

    if BOOT_LOG_COUNT.load(Ordering::Relaxed) < ORCH_BOOT_LOG_LIMIT {
        if let Some(label) = embedded_kex_label {
            serial_println!(
                "[ORCH][SPAWN] seq={} embed_kex label={} bytes={}",
                seq,
                label,
                image_bytes.len()
            );
            BOOT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }

    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 3));
    let caps_required: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_required().collect();
    let caps_optional: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_optional().collect();
    let mut plan = match if image_kind == ImageKind::KEX {
        build_spawn_plan_base(req.header.budget, service_kind, flavor)
    } else {
        build_spawn_plan_v2(
            &caps_required,
            &caps_optional,
            req.header.budget,
            service_kind,
            flavor,
            CapabilityPlanMode::RequestDriven,
        )
    } {
        Ok(plan) => plan,
        Err(failure) => {
            serial_println!(
                "[ORCH][SPAWN] plan build fail seq={} status={} reason={} kind=0x{:x} flavor={} image_kind={} budget_flags=0x{:x} cpu_max_usec={} caps_required={} caps_optional={} role=orchestrator_spawn_plan_builder acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                failure.status,
                failure.reason,
                service_kind.0,
                flavor.label(),
                image_kind.0,
                req.header.budget.flags,
                req.header.budget.cpu_max_usec,
                caps_required.len(),
                caps_optional.len()
            );
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        3,
        0,
    ));
    if let Err(failure) = apply_namespace_hint_policy_to_spawn_plan(
        seq,
        service_kind,
        req.header.namespace_hint,
        &mut plan,
    ) {
        rollback_plan_claims(seq, "namespace_hint", &mut plan);
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }

    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 4));
    let mut kex_view = None;
    if image_kind == ImageKind::KEX {
        let view = match ukex::parse_kex(image_bytes) {
            Ok(view) => view,
            Err(err) => {
                if matches!(err, ukex::KexError::BadSegment) {
                    if let Some(diag) = ukex::diagnose_bad_segment(image_bytes) {
                        serial_println!(
                            "[ORCH][SPAWN] seq={} kex bad-segment idx={} detail={} vaddr=0x{:x} memsz=0x{:x} filesz=0x{:x} fileoff=0x{:x} perm=0x{:x} kind={} align_log2={} flags=0x{:x} reserved=0x{:x}",
                            seq,
                            diag.index,
                            diag.detail,
                            diag.segment.vaddr,
                            diag.segment.memsz,
                            diag.segment.filesz,
                            diag.segment.fileoff,
                            diag.segment.perm,
                            diag.segment.kind,
                            diag.segment.align_log2,
                            diag.segment.flags,
                            diag.segment.reserved
                        );
                    }
                }
                serial_println!("[ORCH][SPAWN] seq={} kex parse err={:?}", seq, err);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_INVALID,
                    resp_reason: SPAWN_REASON_BAD_IMAGE,
                    resp_caps: 0,
                    budget_mem: 0,
                    budget_cpu_weight: 0,
                    flavor,
                    v3_meta: audit_meta,
                });
                rollback_plan_claims(seq, "kex_parse", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            }
        };
        let (kex_integrity_policy, kex_integrity_hash) = if kex_from_user_elf {
            (IntegrityPolicy::REQUIRE_HASH, None)
        } else {
            (req.header.integrity.policy, integrity_hash)
        };
        if let Err(failure) =
            apply_verified_kex_manifest_policy_caps(VerifiedKexManifestPolicyCapsInput {
                seq,
                kind: service_kind,
                caps_required: &caps_required,
                caps_optional: &caps_optional,
                kex: &view,
                integrity_policy: kex_integrity_policy,
                expected_hash: kex_integrity_hash,
                plan: &mut plan,
            })
        {
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: failure.status,
                resp_reason: failure.reason,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: audit_meta,
            });
            rollback_plan_claims(seq, "kex_manifest", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
        plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;
        kex_view = Some(view);
    }

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        4,
        0,
    ));
    let image_path =
        if image_kind == ImageKind::ELF && spawn_image_is_path_ref(req.header.image.flags) {
            match parse_spawn_image_path_ref(image_bytes) {
                Ok(path) => Some(path),
                Err(failure) => {
                    rollback_plan_claims(seq, "elf_path_ref_parse", &mut plan);
                    return build_response_packet(seq, failure.status, failure.reason, 0, 0);
                }
            }
        } else {
            None
        };
    let mut retained_path_image_snapshot = if let Some(path) = image_path {
        match resolve_path_ref_image_snapshot(req.header.integrity.policy, path, integrity_hash) {
            Ok(snapshot) => Some(snapshot),
            Err(failure) => {
                rollback_plan_claims(seq, "elf_path_ref_snapshot", &mut plan);
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        }
    } else {
        None
    };
    let resolved_image_bytes = retained_path_image_snapshot
        .as_ref()
        .map(uelf::SpawnElfInput::bytes)
        .unwrap_or(image_bytes);
    if matches!(image_kind, ImageKind::ELF | ImageKind::PE) && image_path.is_none() {
        if let Err(failure) = verify_raw_image_integrity(
            req.header.integrity.policy,
            resolved_image_bytes,
            integrity_hash,
        ) {
            rollback_plan_claims(seq, "resolved_image_integrity", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    }
    let resolved_elf_snapshot = if image_kind == ImageKind::ELF {
        match resolve_linux_elf_snapshot_for_spawn(ResolveLinuxElfSnapshotForSpawnInput {
            image_bytes: retained_path_image_snapshot.take().unwrap_or_else(|| {
                uelf::SpawnElfInput::from_bytes(alloc::borrow::Cow::Borrowed(image_bytes))
            }),
            namespace_hint: req.header.namespace_hint,
            rootfs_info: interp_rootfs_info.as_ref(),
            mounts: &mount_infos,
        }) {
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact ELF snapshot resolution failed err={:?}",
                    seq,
                    err
                );
                rollback_plan_claims(seq, "elf_snapshot_resolve", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            }
        }
    } else {
        None
    };
    let resolved_image_bytes = resolved_elf_snapshot
        .as_ref()
        .map(|snapshot| snapshot.main_bytes())
        .or_else(|| {
            retained_path_image_snapshot
                .as_ref()
                .map(uelf::SpawnElfInput::bytes)
        })
        .unwrap_or(image_bytes);
    let user_app_net_slot = if image_kind == ImageKind::ELF {
        let env: Vec<&str> = req
            .env()
            .map(|entry| req.str_slice(entry))
            .filter(|entry| !entry.is_empty())
            .collect();
        // The digest this spawn verified for its path-ref image.
        let verified_digest: Option<[u8; 32]> = (image_path.is_some()
            && req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH)
            .then(|| <[u8; 32]>::try_from(req.integrity_hash_bytes()).ok())
            .flatten();
        let source_install = image_path == Some(libos_common::pkg_source::PYTHON)
            && libos_common::pkg_source::may_fetch(
                registration_context.original_validated_payload,
                req.integrity_hash_bytes(),
            );
        let selection = if source_install {
            Ok(Some(abi::net::NET_XCHAN_V1_SLOT_USER_APP))
        } else if dawn_browser_socket_request(&req, flavor, runtime, image_path, &env).is_some() {
            match image_path.and_then(libos_common::app_net_grant::browser_grant) {
                Some(row) => Ok(Some(row.slot)),
                None => Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY)),
            }
        } else {
            {
                let argv: Vec<&str> = req.argv().map(|arg| req.str_slice(arg)).collect();
                app_net_slot_for_spawn(
                    flavor,
                    runtime,
                    image_path,
                    verified_digest.as_ref(),
                    &argv,
                    &env,
                    program_record_digest,
                )
            }
        };
        // Diagnostic builds only (`run-network-probe`, stage B4-1 guest
        // probe): see `network_probe_requests_user_app_slot`.
        #[cfg(all(feature = "run-network-probe", not(feature = "codex-host-callback")))]
        let selection = match selection {
            Ok(None)
                if network_probe_requests_user_app_slot(
                    flavor,
                    runtime,
                    image_path,
                    req.argv().map(|arg| req.str_slice(arg)),
                ) =>
            {
                Ok(Some(abi::net::NET_XCHAN_V1_SLOT_USER_APP))
            }
            other => other,
        };
        // This opt-in diagnostic guest reserves the user slot for one immutable
        // client. No path, application id or command line grants these pages.
        #[cfg(all(
            feature = "stream-client-diagnostic",
            debug_assertions,
            not(feature = "codex-host-callback")
        ))]
        let diagnostic_client = {
            #[cfg(feature = "stream-tls-diagnostic")]
            {
                parallel_tls::matches(req, flavor)
            }
            #[cfg(not(feature = "stream-tls-diagnostic"))]
            {
                is_stream_client_diagnostic(req, flavor)
            }
        };
        #[cfg(all(
            feature = "stream-client-diagnostic",
            debug_assertions,
            not(feature = "codex-host-callback")
        ))]
        let selection = if diagnostic_client {
            static USED: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if USED.swap(true, core::sync::atomic::Ordering::AcqRel) {
                Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY))
            } else {
                Ok(Some(abi::net::NET_XCHAN_V1_SLOT_USER_APP))
            }
        } else if matches!(selection, Ok(Some(abi::net::NET_XCHAN_V1_SLOT_USER_APP))) {
            Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY))
        } else {
            selection
        };
        #[cfg(feature = "codex-host-callback")]
        if matches!(selection, Ok(Some(abi::net::NET_XCHAN_V1_SLOT_USER_APP)))
            && !(libos_common::codex_device_login::matches(req) && req.argv().count() == 2)
        {
            rollback_plan_claims(seq, "callback_session_owner", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            );
        }
        match selection {
            Ok(slot) => slot,
            Err(failure) => {
                rollback_plan_claims(seq, "codex_net_policy", &mut plan);
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        }
    } else {
        None
    };
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 5));
    if let Err(failure) =
        prepare_service_capability_plan_with(seq, service_kind, &mut plan, |plan| {
            resolve_service_grants_into_plan(
                diag_state,
                boot_info_ptr,
                flavor,
                req_doorbell,
                user_app_net_slot,
                plan,
            )
            .map_err(|err| {
                serial_println!(
                    "[ORCH][SPAWN] seq={} service capability resolution failed flavor={} err={:?}",
                    seq,
                    flavor.label(),
                    err
                );
                if matches!(err, libos_common::Error::PermissionDenied) {
                    SpawnFailure::denied(SPAWN_REASON_POLICY_DENY)
                } else {
                    SpawnFailure::internal(SPAWN_REASON_INTERNAL)
                }
            })
        })
    {
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: failure.status,
            resp_reason: failure.reason,
            resp_caps: 0,
            budget_mem: 0,
            budget_cpu_weight: 0,
            flavor,
            v3_meta: audit_meta,
        });
        rollback_plan_claims(seq, "capability_plan", &mut plan);
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }
    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        5,
        0,
    ));
    let creation_path = match select_initial_image_creation_path_v1(
        &plan.plan,
        InitialImageRequestClassV1::DynamicEndpoint,
    ) {
        Ok(path) => path,
        Err(failure) => {
            rollback_plan_claims(seq, "initial_image_creation_path", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };
    if creation_path != InitialImageCreationPathV1::DynamicEndpoint {
        rollback_plan_claims(seq, "dynamic_endpoint_creation_path_drift", &mut plan);
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let admission_intent = InitialImageCreateIntentV1::for_dynamic_runtime(runtime);
    let admission_class = admission_intent
        .dynamic_admission_class()
        .expect("dynamic runtime must select one exact dynamic admission class");
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 6));
    let dynamic_create_request = match prepare_initial_image_registration_input_v1(
        registration_context,
        admission_class,
        image_kind,
        resolved_elf_snapshot.as_ref().map_or_else(
            || {
                libos_common::initial_image_registration::initial_image_resolved_bytes_digest_v1(
                    resolved_image_bytes,
                )
            },
            |snapshot| snapshot.digest(),
        ),
    ) {
        Ok(request) => request,
        Err(failure) => {
            rollback_plan_claims(seq, "initial_image_registration", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        6,
        0,
    ));
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 7));
    let bootinfo = match prepare_bootinfo_for_spawn(
        &mut plan.plan,
        flavor,
        req_doorbell,
        user_app_net_slot,
        rootfs_info,
        &mount_infos,
    ) {
        Ok(bootinfo) => bootinfo,
        Err(_) => {
            rollback_plan_claims(seq, "bootinfo_prepare", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        7,
        0,
    ));
    plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;

    let cleanup_capacity = match reserve_initial_image_cleanup_capacity_v1() {
        Ok(capacity) => capacity,
        Err(error) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup capacity unavailable err={:?} action=reject_before_create role=cleanup_ledger acceptance_eligible=0 release_proof=0",
                seq,
                error
            );
            rollback_plan_claims(seq, "cleanup_capacity", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    let task_slot = match reserve_spawn_task_slot_v1(seq) {
        Ok(slot) => slot,
        Err((status, reason)) => {
            rollback_plan_claims(seq, "sched_task_slot", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: status,
                resp_reason: reason,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: audit_meta,
            });
            return build_response_packet(seq, status, reason, 0, 0);
        }
    };
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 8));
    let creating_owner = match create_with_spawn_stdout_sink(
        stdout_sink_binding,
        &SPAWN_STDOUT_SINK_ROUTE_POISONED,
        lc::sys_log_bind_strict,
        lc::sys_log_bind_serial,
        || {
            bootinfo.create_with(&plan.plan, |bootinfo| {
                uproc::create_initial_image_with_plan_tracked(
                    dynamic_create_request,
                    &plan.plan,
                    bootinfo,
                    initial_image_cleanup_factory_v1(cleanup_capacity, admission_intent),
                )
                .map_err(retire_initial_image_plan_create_error_v1)
            })
        },
        |owner| abort_creating_initial_image_fail_closed(seq, owner, "stdout_sink_restore", flavor),
    ) {
        Ok(owner) => owner,
        Err(err) => {
            serial_println!("[ORCH][SPAWN] seq={} create_env err={:?}", seq, err);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: audit_meta,
            });
            rollback_plan_claims(seq, "create_env", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        8,
        0,
    ));
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 9));
    let creating_owner = match bind_initial_image_cleanup_custody_v1(
        seq,
        flavor,
        creating_owner,
        &mut plan,
    ) {
        Ok(owner) => owner,
        Err(error) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup custody setup failed err={:?} action=abort_fail_closed role=cleanup_ledger acceptance_eligible=0 release_proof=0",
                seq,
                error
            );
            rollback_plan_claims(seq, "cleanup_custody_setup", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        9,
        0,
    ));
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 10));
    if let Some(view) = &kex_view {
        if let Err(err) = map_stack_for_spawn(creating_owner.proc(), view, flavor) {
            serial_println!("[ORCH][SPAWN] seq={} stack map err={:?}", seq, err);
            abort_creating_initial_image_fail_closed(seq, creating_owner, "stack_map", flavor);
            rollback_plan_claims(seq, "stack_map", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: audit_meta,
            });
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    }

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        10,
        0,
    ));
    let stack_top = stack_top_for_spawn(flavor);
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 11));
    let mut gio_load = None;
    let load_res = match image_kind {
        ImageKind::KEX => {
            let Some(view) = &kex_view else {
                abort_creating_initial_image_fail_closed(
                    seq,
                    creating_owner,
                    "kex_view_missing",
                    flavor,
                );
                rollback_plan_claims(seq, "kex_view_missing", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            };
            let (kex_integrity_policy, kex_integrity_hash) = if kex_from_user_elf {
                (IntegrityPolicy::REQUIRE_HASH, None)
            } else {
                (req.header.integrity.policy, integrity_hash)
            };
            if runtime == RuntimeId::LINUX {
                let argv: alloc::vec::Vec<_> = req.argv().map(|arg| req.str_slice(arg)).collect();
                ukex::load_linux_kex_with_argv(
                    creating_owner.proc(),
                    view,
                    stack_top,
                    kex_integrity_policy,
                    kex_integrity_hash,
                    &argv,
                )
            } else {
                ukex::load_kex(
                    creating_owner.proc(),
                    view,
                    stack_top,
                    kex_integrity_policy,
                    kex_integrity_hash,
                )
            }
            .and_then(|()| {
                if flavor == SpawnFlavor::Display && runtime != RuntimeId::LINUX {
                    ukex::load_receipt::publish_loaded_rx(creating_owner.proc(), view, seq)?;
                }
                Ok(())
            })
        }
        ImageKind::ELF => {
            let initial_cwd = req.str_slice(req.header.cwd);
            let initial_cwd = if initial_cwd.is_empty() {
                None
            } else {
                Some(initial_cwd)
            };
            let mut argv: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
            for s in req.argv() {
                let value = req.str_slice(s);
                if !value.is_empty() {
                    argv.push(value);
                }
            }
            if argv.is_empty() {
                argv.push("posix");
            }
            let mut env: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
            for s in req.env() {
                let value = req.str_slice(s);
                if !value.is_empty() {
                    env.push(value);
                }
            }
            if is_user_flavor(flavor) {
                let mut xdg_runtime = "<unset>";
                let mut wayland_display = "<unset>";
                let mut gdk_backend = "<unset>";
                let mut wayland_debug = "<unset>";
                let mut g_dbus_debug = "<unset>";
                let mut g_messages_debug = "<unset>";
                for entry in env.iter() {
                    if let Some((key, value)) = entry.split_once('=') {
                        match key {
                            "XDG_RUNTIME_DIR" => xdg_runtime = value,
                            "WAYLAND_DISPLAY" => wayland_display = value,
                            "GDK_BACKEND" => gdk_backend = value,
                            "WAYLAND_DEBUG" => wayland_debug = value,
                            "G_DBUS_DEBUG" => g_dbus_debug = value,
                            "G_MESSAGES_DEBUG" => g_messages_debug = value,
                            _ => {}
                        }
                    }
                }
                serial_println!(
                    "[ORCH][ENV] pid={} envc={} xdg_runtime={} wayland_display={} gdk_backend={} wayland_debug={} g_dbus_debug={} g_messages_debug={}",
                    creating_owner.proc().pid(),
                    env.len(),
                    xdg_runtime,
                    wayland_display,
                    gdk_backend,
                    wayland_debug,
                    g_dbus_debug,
                    g_messages_debug
                );
            }
            if let Some(path) = image_path {
                serial_println!(
                    "[ORCH][SPAWN] path_ref immutable snapshot load seq={} pid={} path={} bytes={}",
                    seq,
                    creating_owner.proc().pid(),
                    path,
                    resolved_elf_snapshot
                        .as_ref()
                        .map_or(resolved_image_bytes.len(), |snapshot| snapshot.main_len())
                );
            }
            match resolved_elf_snapshot.as_ref() {
                Some(snapshot) => uelf::LinuxStackLayout::for_target(
                    stack_top,
                    default_stack_pages_for_flavor(flavor),
                )
                .ok_or(libos_common::Error::InvalidArgument)
                .and_then(|stack| {
                    let user = if cfg!(feature = "dawn-browser-image")
                        && req.header.sandbox.service_kind == SandboxServiceKind::USER
                        && req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH
                        && image_path == Some(libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH)
                    {
                        let id = u64::from(libos_common::spawn_policy::DAWN_DESKTOP_USER_ID);
                        let env: Vec<_> = req.env().map(|entry| req.str_slice(entry)).collect();
                        let browser = dawn_browser_socket_request(&req,flavor,runtime,image_path,&env);
                        // Flying to a public page never requests a security key.
                        Some(abi::linux_forward::InitialUserV1::new(id,id)
                            .ok_or(libos_common::Error::InvalidArgument)?
                            .with_browser_network(browser.is_some())
                            .with_fido_hid(browser == Some(DawnBrowserLaunch::Desktop))
                            .with_display_service(browser.is_some()))
                    } else {
                        None
                    };
                    // A restricted identity needs a native scope to register
                    // the libOS image's redirect; an unrestricted one needs
                    // none, and a scope would only narrow its native calls.
                    let libos_scope = uelf::LINUX_LIBOS_IMAGE_V1 && user.is_some();
                    snapshot.load_as(
                        creating_owner.proc(),
                        stack,
                        &argv,
                        &env,
                        initial_cwd,
                        image_path,
                        user,
                        path_ref_load_digest(
                            snapshot.retained().is_none(),
                            image_path,
                            integrity_hash,
                        ),
                    )
                    .map(|receipt| {
                        if gio_selected && let Some(retained) = snapshot.retained() {
                            gio_load = Some(gio_probe::Loaded::retain(retained, receipt));
                        }
                        if libos_scope {
                            let ret = linux_libos_set_scope(creating_owner.proc());
                            if ret < 0 {
                                serial_println!(
                                    "[ORCH][SPAWN][LINUX_LIBOS] scope pid={} ret={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                                    creating_owner.proc().pid(),
                                    ret
                                );
                            }
                        }
                    })
                }),
                None => Err(libos_common::Error::InvalidArgument),
            }
        }
        ImageKind::PE => upe::load_pe(creating_owner.proc(), resolved_image_bytes, stack_top),
        _ => Err(libos_common::Error::InvalidArgument),
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        11,
        if load_res.is_ok() {
            0
        } else {
            -abi::errno::EIO
        },
    ));
    if let Err(err) = load_res {
        serial_println!("[ORCH][SPAWN] seq={} load err={:?}", seq, err);
        abort_creating_initial_image_fail_closed(seq, creating_owner, "image_load", flavor);
        rollback_plan_claims(seq, "image_load", &mut plan);
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: SPAWN_RESP_STATUS_ERROR,
            resp_reason: SPAWN_REASON_INTERNAL,
            resp_caps: 0,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor,
            v3_meta: audit_meta,
        });
        return build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0);
    }

    let creating_pid = creating_owner.proc().pid();
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 12));
    let prepared_owner = match creating_owner.mark_prepared(authority_now_ms()) {
        Ok(owner) => owner,
        Err(err) => {
            record_initial_image_unknown_outcome(seq, creating_pid, "mark_prepared", flavor);
            serial_println!(
                "[ORCH][SPAWN] seq={} initial image prepare failed pid={} err={:?} action=cleanup_ledger_retry role=initial_image_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                creating_pid,
                err
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        12,
        0,
    ));
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 13));
    let staged_task = match task_slot.stage_exact(prepared_owner.proc().pid(), 3) {
        Ok(staged) => staged,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} reserved task slot stage failed pid={} err={} action=abort_fail_closed role=scheduler_admission acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                prepared_owner.proc().pid(),
                err.label()
            );
            abort_prepared_initial_image_fail_closed(
                seq,
                prepared_owner,
                "sched_stage_task",
                flavor,
            );
            rollback_plan_claims(seq, "sched_stage_task", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: plan.budget.mem_bytes,
                budget_cpu_weight: plan.budget.cpu_weight,
                flavor,
                v3_meta: audit_meta,
            });
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };

    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        13,
        0,
    ));
    let mut exact_consumer_binding = match req.take_owned_ephemeral_private_file_consumer() {
        Some(permit) => match ExactEphemeralPrivateFileConsumerBindingV1::bind(
            permit,
            prepared_owner.proc().pid(),
        ) {
            Ok(binding) => Some(binding),
            Err(()) => {
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact private-file consumer bind failed pid={} action=abort_fail_closed role=ephemeral_private_file_exact_consumer acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_owner.proc().pid()
                );
                drop(staged_task);
                abort_prepared_initial_image_fail_closed(
                    seq,
                    prepared_owner,
                    "ephemeral_private_file_consumer_bind",
                    flavor,
                );
                rollback_plan_claims(seq, "ephemeral_private_file_consumer_bind", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        },
        None => None,
    };

    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 14));
    // Channel pages are mapped only while an endpoint-bound child is still
    // unpublished; any other start would run the child without them.
    if audit_meta.is_some_and(|meta| meta.wayland_channel.is_some())
        && prepared_owner.endpoint_bound_binding().is_none()
    {
        serial_println!(
            "[ORCH][SPAWN][WAYLAND_CHANNEL] deny seq={} reason=not_endpoint_bound role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    if let Some(binding) = prepared_owner.endpoint_bound_binding() {
        return match execution_lifecycle_production::begin_deferred_endpoint_bound_packet_v1(
            seq,
            runtime,
            flavor,
            audit_meta,
            prepared_owner,
            staged_task,
            plan,
            binding,
            exact_consumer_binding,
            mmio_probe_admission,
            proc_ipc_admission,
            gpu_probe_admission,
            gio_load,
            cfg!(feature = "dawn-browser-image")
                && image_path.is_some_and(libos_common::spawn_policy::is_chromium_browser_elf),
        ) {
            Ok(packet) => packet,
            Err(mut rejected) => {
                let prepared_pid = rejected.prepared.proc().pid();
                serial_println!(
                    "[ORCH][SPAWN] seq={} lifecycle offer rejected pid={} error={:?} action=abort_fail_closed role=execution_lifecycle_v1 acceptance_eligible=0 release_proof=0",
                    seq,
                    prepared_pid,
                    rejected.error
                );
                abort_prepared_initial_image_fail_closed(
                    seq,
                    rejected.prepared,
                    "lifecycle_offer_submit",
                    flavor,
                );
                drop(rejected.staged_task);
                rollback_plan_claims(seq, "lifecycle_offer_submit", &mut rejected.plan);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_ERROR,
                    resp_reason: SPAWN_REASON_INTERNAL,
                    resp_caps: 0,
                    budget_mem: rejected.plan.budget.mem_bytes,
                    budget_cpu_weight: rejected.plan.budget.cpu_weight,
                    flavor,
                    v3_meta: audit_meta,
                });
                build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0)
            }
        };
    }

    // Only the endpoint-bound start prepares the process IPC page. An admitted
    // request that was given another kind of start is not started without it.
    if proc_ipc_admission.is_some() {
        serial_println!(
            "[ORCH][SPAWN] seq={} proc IPC start is not endpoint-bound pid={} action=abort_fail_closed role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq,
            prepared_owner.proc().pid()
        );
        abort_prepared_initial_image_fail_closed(
            seq,
            prepared_owner,
            "proc_ipc_not_endpoint_bound",
            flavor,
        );
        rollback_plan_claims(seq, "proc_ipc_not_endpoint_bound", &mut plan);
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: SPAWN_RESP_STATUS_ERROR,
            resp_reason: SPAWN_REASON_INTERNAL,
            resp_caps: 0,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor,
            v3_meta: audit_meta,
        });
        return build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0);
    }

    if let Err(reason) = record_spawn_success_authority(
        flavor,
        prepared_owner.proc().pid(),
        plan.plan.namespace_config(),
    ) {
        let prepared_pid = prepared_owner.proc().pid();
        let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
        serial_println!(
            "[ORCH][SPAWN] seq={} authority commit failed pid={} flavor={} reason={} registry_rollback={} action=abort_fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq,
            prepared_pid,
            flavor.label(),
            reason,
            u8::from(registry_rollback)
        );
        abort_prepared_initial_image_fail_closed(seq, prepared_owner, "authority_commit", flavor);
        rollback_plan_claims(seq, "authority_commit", &mut plan);
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: SPAWN_RESP_STATUS_ERROR,
            resp_reason: SPAWN_REASON_INTERNAL,
            resp_caps: 0,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor,
            v3_meta: audit_meta,
        });
        return build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0);
    }
    let bootstrap_publication = prepared_owner.bootstrap_delivery_epoch().is_some();
    let (proc_cap, mut plan) = if bootstrap_publication {
        let prepared_pid = prepared_owner.proc().pid();
        match commit_and_publish_bootstrap_spawn_exact_v1(
            prepared_owner,
            staged_task,
            plan,
            flavor,
            exact_consumer_binding.take(),
        ) {
            Ok(published) => published,
            Err(error) => {
                let registry_rollback =
                    rollback_bootstrap_precommit_registry_with_v1(error, || {
                        rollback_spawn_success_authority(flavor, prepared_pid)
                    });
                serial_println!(
                    "[ORCH][SPAWN] seq={} Bootstrap publication stopped pid={} outcome={:?} registry_rollback={} acceptance_eligible=0 release_proof=0",
                    seq,
                    prepared_pid,
                    error,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        }
    } else {
        let prepared_pid = prepared_owner.proc().pid();
        let committed_owner = match prepared_owner.commit_exact(
            &plan.plan,
            staged_task.identity(),
            None,
        ) {
            Ok(owner) => owner,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                record_initial_image_unknown_outcome(
                    seq,
                    prepared_pid,
                    "kernel_creation_commit_and_policy_publish",
                    flavor,
                );
                serial_println!(
                    "[ORCH][SPAWN] seq={} kernel creation commit/policy publish failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        // Kernel reservation attachment is valid only after the exact creation
        // transaction commits. The task remains staged and non-runnable until the
        // QoS policy has been applied (or explicitly reported unavailable).
        let qos_receipt = match maybe_apply_qos_for_pid(flavor, committed_owner.proc().pid()) {
            Ok(receipt) => receipt,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact QoS publication failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        // Do not expose an uncommitted child to kernel scheduling. Until both
        // authority commits succeed, cleanup must retain its one-shot abort path.
        let scheduler_receipt = match staged_task.publish_exact() {
            Ok(receipt) => receipt,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact scheduler publish failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        let proc_cap = match publish_scheduler_active_with_exact_consumer_custody_v1(
            committed_owner,
            scheduler_receipt,
            qos_receipt,
            &mut exact_consumer_binding,
        ) {
            Ok(proc_cap) => proc_cap,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} scheduler publication cleanup activation failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        (proc_cap, plan)
    };
    record_user_namespaces(flavor, &plan.plan);
    let expected_claim_transition = if bootstrap_publication {
        FreshClaimCustodyTransitionV1::AlreadyTerminal
    } else {
        FreshClaimCustodyTransitionV1::Consumed
    };
    if plan.terminalize_fresh_claim_owners_on_success() != expected_claim_transition {
        claim_rollback_custody_state_fail_stop();
    }

    log_spawn_audit(SpawnAuditInput {
        seq,
        runtime,
        resp_status: SPAWN_RESP_STATUS_OK,
        resp_reason: SPAWN_REASON_NONE,
        resp_caps: plan.cap_count,
        budget_mem: plan.budget.mem_bytes,
        budget_cpu_weight: plan.budget.cpu_weight,
        flavor,
        v3_meta: audit_meta,
    });
    build_response_packet(
        seq,
        SPAWN_RESP_STATUS_OK,
        SPAWN_REASON_NONE,
        proc_cap.pid(),
        plan.cap_count,
    )
}

#[cfg(test)]
mod request_v2_inner_tests {
    use super::{
        BootInfoMount, BootInfoRootFs, ConsumerBoundSpawnRequest, ConsumerEndpointRequestContext,
        EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED, InitialImageCreationPathV1,
        InitialImageRequestClassV1, ROOTFS_OPTION_KERNEL_FALLBACK, SpawnFlavor,
        SpawnStdoutSinkBinding, SpawnTransportRequestSnapshot, SpawnWarmupMode,
        app_net_slot_for_spawn, capture_initial_image_endpoint_request_v1,
        classify_initial_image_target_observation_v1, create_with_spawn_stdout_sink,
        interp_source_for_rootfs_options, path_ref_load_digest,
        record_exact_ephemeral_private_file_rollback_result_v1,
        rootfs_options_allow_kernel_fallback, rootfs_options_append_kernel_fallback,
        select_initial_image_creation_path_v1, spawn_warmup_mode,
    };

    #[test]
    fn a_windowed_boot_image_is_loaded_against_the_verified_digest_whatever_its_path() {
        let digest = [0x5a; 32];
        for path in [
            "/usr/local/bin/claude",
            "/opt/tools/bin/large",
            "/usr/lib/chromium/chromium",
        ] {
            assert_eq!(
                path_ref_load_digest(true, Some(path), Some(&digest[..])),
                Some(digest),
                "{path}"
            );
        }
        // Nothing verified, nothing bound: the loader then refuses the load.
        assert_eq!(
            path_ref_load_digest(true, Some("/usr/local/bin/claude"), None),
            None
        );
        // A digest of the wrong length is not one.
        assert_eq!(
            path_ref_load_digest(true, Some("/usr/local/bin/claude"), Some(&digest[..31])),
            None
        );
        // An image without a path has no boot file to bind.
        assert_eq!(path_ref_load_digest(true, None, Some(&digest[..])), None);
    }

    #[test]
    fn an_image_held_whole_keeps_the_previous_digest_reuse() {
        let digest = [0x5a; 32];
        assert_eq!(
            path_ref_load_digest(false, Some("/usr/local/bin/claude"), Some(&digest[..])),
            None
        );
        assert_eq!(
            path_ref_load_digest(false, Some("/usr/bin/python3.11"), Some(&digest[..])),
            None
        );
    }

    /// The official Codex CLI's grant, as before the table: its rows in the
    /// table keep the previous path, helper and identity conditions.
    fn codex_cli_user_app_net_slot_for_spawn(
        flavor: SpawnFlavor,
        runtime: abi::spawn::RuntimeId,
        image_path: Option<&str>,
        env: &[&str],
    ) -> Result<Option<usize>, super::SpawnFailure> {
        app_net_slot_for_spawn(flavor, runtime, image_path, None, &[], env, |_| None)
    }
    use abi::spawn::RuntimeId;
    use abi::spawn::{MountKind, RootFsKind};
    use alloc::rc::Rc;
    use alloc::string::{String, ToString};
    use core::cell::RefCell;
    use core::sync::atomic::Ordering;

    #[test]
    fn full_runqueue_is_refused_as_resource_exhaustion_not_internal_failure() {
        use abi::spawn::{
            SPAWN_REASON_INTERNAL, SPAWN_REASON_RESOURCE_EXHAUSTED, SPAWN_RESP_STATUS_ERROR,
        };
        use ioos::sched::TaskSlotReserveErrorV1;

        assert_eq!(
            super::spawn_task_slot_refusal_v1(TaskSlotReserveErrorV1::TableFull {
                core: 0,
                occupied: ioos::sched::MAX_TASKS_PER_CORE,
                reserved: 0,
            }),
            (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_RESOURCE_EXHAUSTED)
        );
        assert_eq!(
            super::spawn_task_slot_refusal_v1(TaskSlotReserveErrorV1::EpochExhausted),
            (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL)
        );
        let packet = super::build_response_packet(
            41,
            SPAWN_RESP_STATUS_ERROR,
            SPAWN_REASON_RESOURCE_EXHAUSTED,
            0,
            0,
        );
        let response = unsafe {
            core::ptr::read_unaligned(
                packet
                    .payload
                    .as_ptr()
                    .cast::<abi::spawn::SpawnResponseV2>(),
            )
        };
        assert_eq!(
            (
                response.status,
                response.reason,
                response.pid,
                response.cap_count,
                response.req_seq
            ),
            (
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_RESOURCE_EXHAUSTED,
                0,
                0,
                41
            )
        );
    }

    #[test]
    fn exact_private_file_rollback_failure_poison_is_sticky_until_process_restart() {
        assert!(core::mem::needs_drop::<
            super::ExactEphemeralPrivateFileConsumerBindingV1,
        >());
        EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.store(false, Ordering::Release);
        assert_eq!(
            record_exact_ephemeral_private_file_rollback_result_v1(true),
            Ok(())
        );
        assert!(!EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire));
        assert_eq!(
            record_exact_ephemeral_private_file_rollback_result_v1(false),
            Err(())
        );
        assert!(EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire));
        // Tests share this process-global fail-stop flag; production never clears it.
        EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.store(false, Ordering::Release);
    }

    #[test]
    fn post_runnable_private_file_custody_transfers_cleanup_before_unbind() {
        let shared = include_str!("request_v2_inner.rs");
        let production = shared
            .split("#[cfg(test)]\nmod request_v2_inner_tests")
            .next()
            .expect("request v2 production source");
        assert!(!production.contains("disarm_after_scheduler_publish"));

        let helper = production
            .split("fn publish_scheduler_active_with_exact_consumer_custody_v1(")
            .nth(1)
            .and_then(|source| {
                source
                    .split("\n}\n\nfn exact_ephemeral_private_file_consumer_operation_v1(")
                    .next()
            })
            .expect("post-runnable custody helper");
        let publication = helper
            .find("let publication = committed_owner.publish_scheduler_active(")
            .expect("committed cleanup publication");
        let active = helper.find("Ok(proc_cap) =>").expect("active success arm");
        let disarm = helper
            .find("binding.disarm_after_active_publication()")
            .expect("success-only ownership transfer");
        let cleanup_owned = helper
            .find("Err(error) =>")
            .expect("cleanup-owned failure arm");
        let unbind = helper
            .find("binding.rollback_exact()")
            .expect("post-cleanup exact unbind");
        assert!(publication < active && active < disarm);
        assert!(publication < cleanup_owned && cleanup_owned < unbind);

        let rollback = production
            .split("fn rollback_exact(&mut self)")
            .nth(1)
            .and_then(|source| source.split("\n    }\n}\n\n/// Closes").next())
            .expect("one-shot rollback implementation");
        let attempted = rollback
            .find("self.rollback_armed = false;")
            .expect("one-shot rollback terminal");
        let poisoned = rollback
            .find("record_exact_ephemeral_private_file_rollback_result_v1(success)")
            .expect("sticky rollback outcome");
        assert!(
            attempted < poisoned,
            "failed unbind must not replay from Drop"
        );

    }

    #[test]
    fn endpoint_snapshot_borrows_owned_transport_and_private_authority_context() {
        let payload = b"validated-original-v3".to_vec();
        let payload_ptr = payload.as_ptr();
        let endpoint_lease = abi::proc::SpawnEndpointLeaseV1 {
            version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
            size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
            endpoint_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            generation: 7,
            token: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(
                    abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                    libos_common::spawn_policy::ORCHESTRATOROS_PID,
                )
                .0,
                rights: abi::capability::Rights::S.bits(),
                mac: 0x7711,
            },
        };
        let mut bound = ConsumerBoundSpawnRequest {
            #[cfg(feature = "gtk-cold-search119")]
            cold_trace: None,
            transport: SpawnTransportRequestSnapshot {
                kind: abi::spawn::SPAWN_MSG_KIND_REQUEST,
                flags: 0,
                transport_seq: 9,
                trace_id: 17,
                transport_endpoint_generation: core::num::NonZeroU32::new(u32::MAX),
                payload,
            },
            endpoint: Some(ConsumerEndpointRequestContext {
                endpoint_lease,
                request_sequence: 19,
            }),
        };
        let snapshot = capture_initial_image_endpoint_request_v1(&mut bound, 3)
            .expect("bound endpoint snapshot");
        assert_eq!(snapshot.payload().as_ptr(), payload_ptr);
        let context = snapshot.into_registration_context();
        assert_eq!(context.endpoint.endpoint_lease.generation, 7);
        assert_eq!(context.endpoint.request_sequence, 19);
        assert_eq!(context.trace_id, 17);
        assert_eq!(context.original_spawn_abi_version, 3);
        assert_eq!(context.original_validated_payload, b"validated-original-v3");

    }

    #[test]
    fn reserved_bootstrap_and_dynamic_endpoint_routes_are_disjoint() {
        let mut reserved = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        reserved
            .select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .expect("reserved service target");
        assert_eq!(
            select_initial_image_creation_path_v1(
                &reserved,
                InitialImageRequestClassV1::ReservedBootstrap,
            )
            .unwrap(),
            InitialImageCreationPathV1::BootstrapReserved
        );
        assert!(
            select_initial_image_creation_path_v1(
                &reserved,
                InitialImageRequestClassV1::DynamicEndpoint,
            )
            .is_err()
        );

        let dynamic = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        assert!(
            select_initial_image_creation_path_v1(
                &dynamic,
                InitialImageRequestClassV1::ReservedBootstrap,
            )
            .is_err()
        );
        assert_eq!(
            select_initial_image_creation_path_v1(
                &dynamic,
                InitialImageRequestClassV1::DynamicEndpoint,
            )
            .unwrap(),
            InitialImageCreationPathV1::DynamicEndpoint
        );
    }

    #[test]
    fn proc_stats_absence_is_only_a_reap_candidate_and_tick_fails_before_spawn_lock() {
        let pid = 0x0002_0100;
        let complete = abi::proc::ProcStatsSnapshotV1::default();
        assert_eq!(
            classify_initial_image_target_observation_v1(pid, &complete, &[]),
            super::InitialImageTargetObservationV1::Terminal
        );

        let truncated = abi::proc::ProcStatsSnapshotV1 {
            truncated_count: 1,
            ..Default::default()
        };
        assert_eq!(
            classify_initial_image_target_observation_v1(pid, &truncated, &[]),
            super::InitialImageTargetObservationV1::Pending
        );
        let live = [abi::proc::ProcStatEntryV1 {
            pid,
            state: abi::proc::ProcStateV1::Runnable,
            ..Default::default()
        }];
        assert_eq!(
            classify_initial_image_target_observation_v1(pid, &complete, &live),
            super::InitialImageTargetObservationV1::Live
        );

    }

    #[test]
    fn private_owner_file_requires_the_exact_paired_display_sink() {
        use super::owner_file_sink_matches;
        let mut binding = test_stdout_sink_binding();
        let trace = binding.trace_id;
        assert!(!owner_file_sink_matches(trace, Some(binding)));
        binding.capability.token.res_id = abi::log::log_sink_resource_id(
            binding.capability.sink_id,
            binding.capability.generation,
        );
        assert!(owner_file_sink_matches(trace, Some(binding)));
        assert!(!owner_file_sink_matches(trace, None));
        assert!(!owner_file_sink_matches(
            trace.wrapping_add(1),
            Some(binding)
        ));
        assert!(!owner_file_sink_matches(
            trace & abi::spawn::SPAWN_TRACE_ID_VALUE_MASK,
            Some(binding)
        ));
        binding.capability.owner_pid = libos_common::spawn_policy::NETWORKOS_PID;
        assert!(!owner_file_sink_matches(trace, Some(binding)));
    }

    fn test_stdout_sink_binding() -> SpawnStdoutSinkBinding {
        SpawnStdoutSinkBinding {
            trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            capability: abi::log::LogSinkCapabilityV1 {
                version: abi::log::LOG_SINK_CAPABILITY_VERSION_V1,
                flags: abi::log::LOG_SINK_CAPABILITY_FLAG_STRICT,
                sink_id: 7,
                owner_pid: libos_common::spawn_policy::DISPLAYOS_PID,
                generation: 5,
                token: abi::capability::CapToken {
                    res_id: u32::from(abi::log::LOG_SINK_RESOURCE_TYPE) << 28 | 7,
                    rights: abi::log::LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
                    mac: 0x1020_3040_5060_7080,
                },
            },
            control_seq: 1,
        }
    }

    #[test]
    fn stdout_sink_binding_wraps_only_create_and_restores_default_route() {
        let calls = Rc::new(RefCell::new(alloc::vec::Vec::<String>::new()));
        let bind_calls = calls.clone();
        let create_calls = calls.clone();
        let cleanup_calls = calls.clone();
        let created = create_with_spawn_stdout_sink(
            Some(test_stdout_sink_binding()),
            &core::sync::atomic::AtomicBool::new(false),
            move |capability| {
                bind_calls.borrow_mut().push(alloc::format!(
                    "bind:{}:{}:{}",
                    capability.sink_id,
                    capability.owner_pid,
                    capability.generation
                ));
                Ok::<(), &'static str>(())
            },
            {
                let calls = calls.clone();
                move || {
                    calls.borrow_mut().push("serial".to_string());
                    Ok::<(), &'static str>(())
                }
            },
            move || {
                create_calls.borrow_mut().push("create".to_string());
                Ok::<u32, &'static str>(42)
            },
            move |_| cleanup_calls.borrow_mut().push("cleanup".to_string()),
        )
        .expect("create with inherited sink");

        assert_eq!(created, 42);
        assert_eq!(
            calls.borrow().as_slice(),
            ["bind:7:2:5", "create", "serial"]
        );

        let route_called = Rc::new(RefCell::new(false));
        let bind_called_for_closure = route_called.clone();
        let restore_called_for_closure = route_called.clone();
        let untracked = create_with_spawn_stdout_sink(
            None,
            &core::sync::atomic::AtomicBool::new(false),
            move |_| {
                *bind_called_for_closure.borrow_mut() = true;
                Ok::<(), &'static str>(())
            },
            move || {
                *restore_called_for_closure.borrow_mut() = true;
                Ok::<(), &'static str>(())
            },
            || Ok::<u32, &'static str>(43),
            |_| {},
        )
        .expect("untracked create");
        assert_eq!(untracked, 43);
        assert!(
            !*route_called.borrow(),
            "untracked create must keep serial route"
        );
    }

    #[test]
    fn stdout_sink_binding_failures_restore_and_never_leak_created_process() {
        let bind_calls = Rc::new(RefCell::new(alloc::vec::Vec::<String>::new()));
        let bind_calls_for_closure = bind_calls.clone();
        let create_called = Rc::new(RefCell::new(false));
        let create_called_for_closure = create_called.clone();
        let bind_err = create_with_spawn_stdout_sink(
            Some(test_stdout_sink_binding()),
            &core::sync::atomic::AtomicBool::new(false),
            move |capability| {
                bind_calls_for_closure
                    .borrow_mut()
                    .push(alloc::format!("bind:{}", capability.sink_id));
                Err("bind")
            },
            {
                let bind_calls = bind_calls.clone();
                move || {
                    bind_calls.borrow_mut().push("serial".to_string());
                    Ok(())
                }
            },
            move || {
                *create_called_for_closure.borrow_mut() = true;
                Ok::<u32, &'static str>(1)
            },
            |_| {},
        );
        assert!(bind_err.is_err());
        assert!(!*create_called.borrow());
        assert_eq!(bind_calls.borrow().as_slice(), ["bind:7", "serial"]);

        let calls = Rc::new(RefCell::new(alloc::vec::Vec::<String>::new()));
        let bind_calls = calls.clone();
        let create_calls = calls.clone();
        let create_err = create_with_spawn_stdout_sink(
            Some(test_stdout_sink_binding()),
            &core::sync::atomic::AtomicBool::new(false),
            move |capability| {
                bind_calls
                    .borrow_mut()
                    .push(alloc::format!("bind:{}", capability.sink_id));
                Ok::<(), &'static str>(())
            },
            {
                let calls = calls.clone();
                move || {
                    calls.borrow_mut().push("serial".to_string());
                    Ok::<(), &'static str>(())
                }
            },
            move || {
                create_calls.borrow_mut().push("create".to_string());
                Err::<u32, &'static str>("create")
            },
            |_| {},
        );
        assert!(create_err.is_err());
        assert_eq!(calls.borrow().as_slice(), ["bind:7", "create", "serial"]);

        let cleanup_called = Rc::new(RefCell::new(false));
        let cleanup_called_for_closure = cleanup_called.clone();
        let route_poisoned = core::sync::atomic::AtomicBool::new(false);
        let restore_err = create_with_spawn_stdout_sink(
            Some(test_stdout_sink_binding()),
            &route_poisoned,
            |_| Ok::<(), &'static str>(()),
            || Err("restore"),
            || Ok::<u32, &'static str>(99),
            move |created| {
                assert_eq!(created, 99);
                *cleanup_called_for_closure.borrow_mut() = true;
            },
        );
        assert!(restore_err.is_err());
        assert!(*cleanup_called.borrow());
        assert!(route_poisoned.load(core::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn stdout_sink_binding_rejects_forged_token_owner_and_generation_before_create() {
        let expected = test_stdout_sink_binding().capability;
        let forged = [
            abi::log::LogSinkCapabilityV1 {
                token: abi::capability::CapToken {
                    res_id: expected.token.res_id,
                    rights: expected.token.rights,
                    mac: expected.token.mac ^ 1,
                },
                ..expected
            },
            abi::log::LogSinkCapabilityV1 {
                owner_pid: expected.owner_pid + 1,
                ..expected
            },
            abi::log::LogSinkCapabilityV1 {
                generation: expected.generation + 1,
                ..expected
            },
        ];

        for capability in forged {
            let create_called = Rc::new(RefCell::new(false));
            let create_called_for_closure = create_called.clone();
            let mut binding = test_stdout_sink_binding();
            binding.capability = capability;
            let result = create_with_spawn_stdout_sink(
                Some(binding),
                &core::sync::atomic::AtomicBool::new(false),
                |candidate| {
                    if *candidate == expected {
                        Ok::<(), &'static str>(())
                    } else {
                        Err("kernel_rejected_capability")
                    }
                },
                || Ok::<(), &'static str>(()),
                move || {
                    *create_called_for_closure.borrow_mut() = true;
                    Ok::<u32, &'static str>(1)
                },
                |_| {},
            );
            assert!(result.is_err());
            assert!(!*create_called.borrow());
        }
    }

    fn normalize_guest_path(path: &str) -> Option<String> {
        let clean = path.trim();
        if clean.is_empty() {
            return None;
        }
        let rel = clean.trim_start_matches('/');
        let mut out = String::from("/");
        let mut wrote_component = false;
        for component in rel.split('/') {
            match component {
                "" | "." => {}
                ".." => return None,
                other => {
                    if wrote_component {
                        out.push('/');
                    }
                    out.push_str(other);
                    wrote_component = true;
                }
            }
        }
        Some(out)
    }

    fn join_guest_path(base: &str, suffix: &str) -> String {
        let base_clean = base.trim_end_matches('/');
        let suffix_clean = suffix.trim_start_matches('/');
        if base_clean.is_empty() {
            return suffix_clean.to_string();
        }
        if suffix_clean.is_empty() {
            return base_clean.to_string();
        }
        let mut out = String::with_capacity(base_clean.len() + 1 + suffix_clean.len());
        out.push_str(base_clean);
        out.push('/');
        out.push_str(suffix_clean);
        out
    }

    fn resolve_spawn_interp_view_path(
        path: &str,
        rootfs: Option<BootInfoRootFs<'_>>,
        mounts: &[BootInfoMount<'_>],
    ) -> Option<String> {
        let rootfs = rootfs.filter(|rootfs| {
            rootfs.kind == RootFsKind::PATH.0 && !rootfs.source.trim().is_empty()
        })?;
        let guest_path = normalize_guest_path(path)?;
        let mut best: Option<(usize, &BootInfoMount<'_>, &str)> = None;
        for mount in mounts {
            if mount.kind != MountKind::BIND.0 {
                continue;
            }
            let target = normalize_guest_path(mount.target)?;
            let suffix = if guest_path == target {
                ""
            } else {
                let rest = guest_path.strip_prefix(target.as_str())?;
                rest.strip_prefix('/')?
            };
            let target_len = target.len();
            if let Some((best_len, _, _)) = best {
                if target_len <= best_len {
                    continue;
                }
            }
            best = Some((target_len, mount, suffix));
        }
        if let Some((_, mount, suffix)) = best {
            return Some(join_guest_path(mount.source, suffix));
        }
        Some(join_guest_path(
            rootfs.source,
            guest_path.trim_start_matches('/'),
        ))
    }

    #[test]
    fn interp_view_prefers_bind_mount_over_rootfs() {
        let rootfs = BootInfoRootFs {
            kind: RootFsKind::PATH.0,
            flags: 0,
            source: "/apps/oci/demo.bundle/rootfs",
            options: "",
        };
        let mounts = [BootInfoMount {
            kind: MountKind::BIND.0,
            flags: 0,
            source: "/apps/oci/demo.bundle/runtime",
            target: "/lib",
            fstype: "",
            options: "",
        }];
        let mapped =
            resolve_spawn_interp_view_path("/lib/ld-linux-aarch64.so.1", Some(rootfs), &mounts)
                .expect("mapped");
        assert_eq!(
            mapped,
            "/apps/oci/demo.bundle/runtime/ld-linux-aarch64.so.1"
        );
    }

    #[test]
    fn interp_view_falls_back_to_rootfs_path() {
        let rootfs = BootInfoRootFs {
            kind: RootFsKind::PATH.0,
            flags: 0,
            source: "/apps/oci/demo.bundle/rootfs",
            options: "",
        };
        let mapped =
            resolve_spawn_interp_view_path("/lib/ld-linux-aarch64.so.1", Some(rootfs), &[])
                .expect("mapped");
        assert_eq!(
            mapped,
            "/apps/oci/demo.bundle/rootfs/lib/ld-linux-aarch64.so.1"
        );
    }

    #[test]
    fn interp_view_rejects_parent_traversal() {
        let rootfs = BootInfoRootFs {
            kind: RootFsKind::PATH.0,
            flags: 0,
            source: "/apps/oci/demo.bundle/rootfs",
            options: "",
        };
        assert!(resolve_spawn_interp_view_path("/lib/../etc/passwd", Some(rootfs), &[]).is_none());
    }

    #[test]
    fn rootfs_option_marker_is_idempotent() {
        let once = rootfs_options_append_kernel_fallback("");
        assert_eq!(once, ROOTFS_OPTION_KERNEL_FALLBACK);
        let twice = rootfs_options_append_kernel_fallback(once.as_str());
        assert_eq!(twice, ROOTFS_OPTION_KERNEL_FALLBACK);
    }

    #[test]
    fn rootfs_option_marker_detects_comma_separated_flag() {
        assert!(rootfs_options_allow_kernel_fallback(
            "ro,kagiroi-kernel-rootfs-fallback=1"
        ));
        assert!(!rootfs_options_allow_kernel_fallback("ro"));
    }

    #[test]
    fn rootfs_reader_options_reject_conflicting_source_instead_of_prioritizing_one() {
        use ioos::elf::LinuxInterpSource;
        assert_eq!(
            interp_source_for_rootfs_options(""),
            Ok(LinuxInterpSource::SharedView)
        );
        assert_eq!(
            interp_source_for_rootfs_options("ro,kagiroi-kernel-rootfs-fallback=1"),
            Ok(LinuxInterpSource::KernelPreferred)
        );
        assert_eq!(
            interp_source_for_rootfs_options("ro,kagiroi-kernel-rootfs-only=1"),
            Ok(LinuxInterpSource::KernelOnly)
        );
        assert_eq!(
            interp_source_for_rootfs_options(
                "kagiroi-kernel-rootfs-only=1,kagiroi-kernel-rootfs-fallback=1"
            ),
            Err(libos_common::Error::InvalidArgument)
        );
    }

    #[test]
    fn browser_network_requires_desktop_argv_pristine_env_and_verified_path() {
        use super::DawnBrowserLaunch;
        use abi::spawn::{
            EntryKind, IMAGE_REF_FLAG_PATH_REF, ImageKind, IntegrityPolicy, RuntimeId,
        };
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        let hints = ioos::oci::OciRuntimeEnvHints {
            profile: abi::spawn::AppRuntimeProfile::GTK4_RELAXED,
            wayland_required: true,
            wayland_socket_name: None,
            wayland_app_id: Some("chromium"),
            package_app_id: Some("chromium"),
            dbus_internal_bus: false,
            ime_enabled: false,
            ime_method: None,
        };
        let mut env = ioos::oci::finalize_launch_env(&[], &[], Some(&hints));
        libos_common::spawn_policy::set_dawn_desktop_user_env(&mut env);
        let env: alloc::vec::Vec<_> = env.iter().map(|e| e.as_str()).collect();
        let classify = |args: &[&str], env: &[&str], path: &str| {
            let mut request = SpawnRequestBuilderV2::new();
            request
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::NATIVE)
                .set_sandbox_service(abi::spawn::SandboxServiceKind::USER)
                .set_image_with_flags(ImageKind::ELF, path.as_bytes(), IMAGE_REF_FLAG_PATH_REF)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(&[1; 32]);
            for arg in args {
                request.add_arg(arg);
            }
            for entry in env {
                request.add_env(entry);
            }
            let bytes = request.build().unwrap();
            let parsed = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            super::dawn_browser_socket_request(
                &parsed,
                super::SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                env,
            )
        };
        let admitted =
            |args: &[&str], env: &[&str], path: &str| classify(args, env, path).is_some();
        let path = "/usr/lib/chromium/chromium";
        let args = ["chromium", "--ozone-platform=wayland", "about:blank"];
        assert_eq!(
            classify(&args, &env, path),
            Some(DawnBrowserLaunch::Desktop)
        );
        assert!(admitted(&args, &env, path));
        let startup = ["chromium", "--ozone-platform=wayland", "--no-first-run"];
        assert!(admitted(&startup, &env, path));
        let with_arg = |arg| admitted(&[startup[0], startup[1], startup[2], arg], &env, path);
        assert!(with_arg("https://auth.openai.com/"));
        assert!(with_arg("--disable-gpu"));
        let page = |tail| {
            admitted(
                &[
                    "chromium",
                    "--ozone-platform=wayland",
                    "--no-first-run",
                    "--disable-gpu",
                    tail,
                ],
                &env,
                path,
            )
        };
        assert!(page("about:blank"));
        let cache_switch = "--disable-gpu-shader-disk-cache";
        assert!(page(cache_switch));
        assert!(!with_arg(cache_switch));
        assert!(admitted(
            &[
                startup[0],
                startup[1],
                startup[2],
                "--disable-gpu",
                cache_switch,
                "about:blank"
            ],
            &env,
            path,
        ));
        let private_login = |mode, url| {
            admitted(
                &[
                    startup[0],
                    startup[1],
                    startup[2],
                    "--disable-gpu",
                    cache_switch,
                    mode,
                    url,
                ],
                &env,
                path,
            )
        };
        let auth = "https://auth.openai.com/oauth/authorize?response_type=code&client_id=test&code_challenge_method=S256&code_challenge=test&state=test&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback";
        for mode in [
            "--incognito",
            libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE,
        ] {
            assert!(private_login(mode, auth));
            assert!(!page(mode));
            assert!(!private_login(mode, "https://auth.openai.com/log-in"));
            assert!(!private_login(mode, "https://example.org/"));
            assert!(!private_login(mode, "--remote-debugging-port=9222"));
        }
        let quic = libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_TRANSPORT;
        let login = |tail: &[&str]| {
            let mut argv = alloc::vec![
                startup[0],
                startup[1],
                startup[2],
                "--disable-gpu",
                cache_switch
            ];
            argv.extend_from_slice(tail);
            admitted(&argv, &env, path)
        };
        let profile = libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE;
        assert!(login(&[profile, quic, auth]));
        let sky = "https://rust-lang.org/learn/";
        let sky_args = |url| {
            [
                startup[0],
                startup[1],
                startup[2],
                "--disable-gpu",
                cache_switch,
                url,
            ]
        };
        let pages = libos_common::sky_pages::CATALOG;
        assert_eq!(pages.lines().count(), 32);
        for row in pages.lines() {
            let (url, _) = row.split_once('\t').unwrap();
            assert_eq!(
                classify(&sky_args(url), &env, path),
                Some(DawnBrowserLaunch::SkyPage)
            );
        }
        assert!(login(&[sky]));
        assert!(!with_arg(sky));
        assert!(!page(sky));
        assert!(!login(&[sky, sky]));
        assert!(!login(&[profile, quic, sky]));
        assert!(!private_login("--incognito", sky));
        assert!(!admitted(&sky_args(sky), &env, "/tmp/chromium"));
        for other in [
            "https://rust-lang.org/community/",
            "http://rust-lang.org/learn/",
            "https://rust-lang.org/learn/?view=1",
            "https://rust-lang.org/learn/#",
            "https://rust-lang.org/learn/\t",
            "https://rust-lang.org.example.org/learn/",
            "https://www.nasa.gov/live/?view=unknown",
        ] {
            assert!(!login(&[other]));
        }
        for flag in [
            "--disable-background-networking",
            "--disable-component-update",
        ] {
            assert!(!login(&[profile, quic, flag, auth]));
        }
        assert!(!login(&[profile, quic, quic, auth]));
        assert!(!login(&[profile, quic, "https://example.org/"]));
        assert!(!login(&["--incognito", quic, auth]));
        assert!(!login(&[quic, auth]));
        for mode in [
            "--user-data-dir=/tmp/dawn/.config/chromium",
            "--user-data-dir=/tmp/dawn/codex-login/../other",
        ] {
            assert!(!private_login(mode, auth));
        }
        assert!(!page("--disable-gpu"));
        assert!(!page("--remote-debugging-port=9222"));
        assert!(!with_arg("--no-first-run"));
        assert!(!with_arg("--remote-debugging-port=9222"));
        assert!(!admitted(&args, &env, "/tmp/chromium"));
        assert!(!admitted(
            &[
                "chromium",
                "--ozone-platform=wayland",
                "--remote-debugging-port=9222"
            ],
            &env,
            path
        ));
        let netsurf_hints = ioos::oci::OciRuntimeEnvHints {
            package_app_id: Some("netsurf-gtk"),
            wayland_app_id: Some("netsurf-gtk"),
            ..hints
        };
        let netsurf_env = ioos::oci::finalize_launch_env(&[], &[], Some(&netsurf_hints));
        let netsurf_env: alloc::vec::Vec<_> = netsurf_env.iter().map(|e| e.as_str()).collect();
        let netsurf_path = "/usr/bin/netsurf-gtk";
        assert!(admitted(&["netsurf-gtk"], &netsurf_env, netsurf_path));
        assert_eq!(
            classify(&["netsurf-gtk", sky], &netsurf_env, netsurf_path),
            Some(DawnBrowserLaunch::SkyPage)
        );
        assert!(!admitted(&["netsurf-gtk"], &env, netsurf_path));
        assert!(!admitted(
            &["netsurf-gtk", "--verbose"],
            &netsurf_env,
            netsurf_path
        ));
        assert!(!admitted(
            &["netsurf-gtk"],
            &netsurf_env,
            "/tmp/netsurf-gtk"
        ));
        let google_hints = ioos::oci::OciRuntimeEnvHints {
            package_app_id: Some("google-chrome"),
            wayland_app_id: Some("google-chrome"),
            ..hints
        };
        let google_env = ioos::oci::finalize_launch_env(&[], &[], Some(&google_hints));
        let google_env: alloc::vec::Vec<_> = google_env.iter().map(|s| s.as_str()).collect();
        let chrome = libos_common::spawn_policy::GOOGLE_CHROME_STABLE_ELF;
        assert!(admitted(
            &["chrome", "--ozone-platform=wayland", "about:blank"],
            &google_env,
            chrome
        ));
        assert_eq!(
            classify(
                &["chrome", "--ozone-platform=wayland", sky],
                &google_env,
                chrome
            ),
            Some(DawnBrowserLaunch::SkyPage)
        );
        assert!(!admitted(&args, &google_env, chrome));
        assert!(!admitted(
            &["chrome", "--ozone-platform=wayland"],
            &env,
            chrome
        ));
        let firefox_hints = ioos::oci::OciRuntimeEnvHints {
            package_app_id: Some("firefox-esr"),
            wayland_app_id: Some("firefox-esr"),
            ..hints
        };
        let firefox_env = ioos::oci::finalize_launch_env(&[], &[], Some(&firefox_hints));
        let firefox_env: alloc::vec::Vec<_> = firefox_env.iter().map(|e| e.as_str()).collect();
        let firefox = libos_common::spawn_policy::DAWN_FIREFOX_ESR_ELF;
        assert!(admitted(
            &["firefox-esr", "about:blank"],
            &firefox_env,
            firefox
        ));
        assert_eq!(
            classify(&["firefox-esr", sky], &firefox_env, firefox),
            Some(DawnBrowserLaunch::SkyPage)
        );
        assert!(!admitted(
            &["firefox-esr", "--remote-debugging-port"],
            &firefox_env,
            firefox
        ));
        assert!(!admitted(&["firefox-esr"], &env, firefox));
        let mut extra = env.clone();
        extra.push("LD_PRELOAD=/tmp/extra.so");
        assert!(!admitted(&args, &extra, path));
        assert!(!admitted(&sky_args(sky), &extra, path));
    }

    #[test]
    fn diagnostic_stream_slot_requires_exact_inline_fixture_and_pristine_request() {
        use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        use sha2::{Digest, Sha256};
        #[cfg(feature = "stream-upload-diagnostic")]
        let fixture = include_bytes!(
            "../../../../tests/fixtures/network_authority/stream_client/upload-client.fixture"
        );
        #[cfg(not(feature = "stream-upload-diagnostic"))]
        let fixture = include_bytes!(
            "../../../../tests/fixtures/network_authority/stream_client/stream-client.fixture"
        );
        let check = |image: &[u8], hash: &[u8], name: &str, extra: bool| {
            let mut request = SpawnRequestBuilderV2::new();
            request
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::NATIVE)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_image(ImageKind::ELF, image)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(hash)
                .set_namespace_hint(abi::namespace::NamespaceId::unbound())
                .set_cwd("/")
                .add_arg(name);
            if extra {
                request.add_env("TEST_OVERRIDE=1");
            }
            let bytes = request.build().unwrap();
            let parsed = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            super::is_stream_client_diagnostic(&parsed, SpawnFlavor::UserPosix)
        };
        let hash = Sha256::digest(fixture);
        assert!(check(fixture, &hash, "stream-client", false));
        assert!(!check(fixture, &hash, "python3", false));
        assert!(!check(fixture, &hash, "stream-client", true));
        let mut other = fixture.to_vec();
        *other.last_mut().unwrap() ^= 1;
        assert!(!check(
            &other,
            &Sha256::digest(&other),
            "stream-client",
            false
        ));
        assert!(!check(
            fixture,
            &Sha256::digest(&other),
            "stream-client",
            false
        ));
    }

    #[test]
    fn only_a_terminal_run_wrapper_gets_the_diagnostic_network_slot() {
        use super::{RUN_JOB_SOCKET, SpawnFlavor, network_probe_requests_user_app_slot};
        let python = Some(libos_common::dawn_build::PYTHON);
        let wrapper = [
            "python3.11",
            "-I",
            "-S",
            "-B",
            "-c",
            "...",
            RUN_JOB_SOCKET,
            "_probe",
        ];
        assert!(network_probe_requests_user_app_slot(
            SpawnFlavor::UserPosix,
            RuntimeId::LINUX,
            python,
            wrapper.into_iter()
        ));
        let other = ["python3.11", "-c", "...", "/run/user/0/kagi-run2"];
        for (flavor, runtime, path, argv) in [
            (SpawnFlavor::UserPosix, RuntimeId::LINUX, python, &other[..]),
            (SpawnFlavor::UserPosix, RuntimeId::LINUX, python, &[][..]),
            (
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/usr/bin/python3"),
                &wrapper[..],
            ),
            (SpawnFlavor::UserPosix, RuntimeId::LINUX, None, &wrapper[..]),
            (SpawnFlavor::Network, RuntimeId::LINUX, python, &wrapper[..]),
        ] {
            assert!(!network_probe_requests_user_app_slot(
                flavor,
                runtime,
                path,
                argv.iter().copied()
            ));
        }
    }

    #[test]
    fn codex_cli_user_app_net_slot_is_narrowly_scoped() {
        let path = "/opt/kagiroi/codex/codex-aarch64-unknown-linux-musl/bin/codex";
        let env = [
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV,
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV,
        ];
        assert_eq!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                &env,
            )
            .expect("codex net accepted"),
            Some(libos_common::spawn_policy::NET_SLOT_USER_APP)
        );

        let wayland_app_id_env = [
            "KAGIROI_APP_ID=tech.kagiroi.codex",
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV,
        ];
        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                &wayland_app_id_env,
            )
            .is_err(),
            "Wayland app_id must not grant official Codex CLI network slot"
        );

        let legacy_codex_net = alloc::format!(
            "{}={}",
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV_KEY,
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV_LEGACY_VALUE
        );
        let legacy_env = [
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV,
            legacy_codex_net.as_str(),
        ];
        assert_eq!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                &legacy_env,
            )
            .expect("legacy codex net alias accepted"),
            Some(libos_common::spawn_policy::NET_SLOT_USER_APP)
        );

        assert_eq!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/usr/bin/git"),
                &env,
            )
            .expect("official Codex process-image helper net accepted"),
            Some(libos_common::spawn_policy::NET_SLOT_USER_APP)
        );
        assert_eq!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/usr/lib/git-core/git-remote-http"),
                &env,
            )
            .expect("official Codex git-remote-http helper net accepted"),
            Some(libos_common::spawn_policy::NET_SLOT_USER_APP)
        );
        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/usr/bin/git/../sh"),
                &env,
            )
            .is_err(),
            "helper path traversal must not grant official Codex network slot"
        );
        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/bin/sh"),
                &env,
            )
            .is_err(),
            "unrelated helper must not inherit official Codex network slot"
        );

        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some("/usr/bin/codex"),
                &env,
            )
            .is_err()
        );
        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::NATIVE,
                Some(path),
                &env,
            )
            .is_err()
        );
        assert!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                &[
                    "KAGIROI_CODEX_APP_ID=org.example.Other",
                    libos_common::spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV,
                ],
            )
            .is_err()
        );
        assert_eq!(
            codex_cli_user_app_net_slot_for_spawn(
                SpawnFlavor::UserPosix,
                RuntimeId::LINUX,
                Some(path),
                &[libos_common::spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV],
            )
            .expect("no request is not a denial"),
            None
        );
    }

    #[test]
    fn spawn_warmup_mode_keeps_network_hint_only() {
        assert_eq!(
            spawn_warmup_mode(SpawnFlavor::Network),
            SpawnWarmupMode::HintOnly { repeats: 16 }
        );
    }

    #[test]
    fn spawn_warmup_mode_runs_user_process_once() {
        assert_eq!(
            spawn_warmup_mode(SpawnFlavor::UserPosix),
            SpawnWarmupMode::HandoffOnce
        );
        assert_eq!(
            spawn_warmup_mode(SpawnFlavor::Display),
            SpawnWarmupMode::HandoffOnce
        );
    }
}
