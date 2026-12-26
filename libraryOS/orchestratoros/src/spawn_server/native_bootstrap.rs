//! Native service creation after the exact lifecycle handoff is consumed.
//! This driver owns issue-once progress, not Kernel authority or live proof.

use super::*;

fn readiness_for_target(
    target: BootInfoLiteKind,
    display: impl FnOnce() -> crate::iommu_bootstrap::EndpointActivationReadiness,
    storage: impl FnOnce() -> crate::iommu_bootstrap::EndpointActivationReadiness,
) -> crate::iommu_bootstrap::EndpointActivationReadiness {
    if target.requires_input_activation() {
        display()
    } else if target.requires_storage_activation() {
        storage()
    } else {
        crate::iommu_bootstrap::EndpointActivationReadiness::Ready
    }
}

fn native_target_readiness(
    target: BootInfoLiteKind,
) -> crate::iommu_bootstrap::EndpointActivationReadiness {
    if target.is_network_role() {
        return crate::iommu_bootstrap::network_projection_readiness();
    }
    readiness_for_target(
        target,
        crate::iommu_bootstrap::display_input_readiness,
        crate::iommu_bootstrap::storage_projection_readiness,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NativeBootstrapStopV1 {
    DirectoryUnavailable,
    InvalidTopology,
    ProductResourcesUnavailable,
    MissingImage,
    SequenceExhausted,
    RequestRejected,
    AdmissionUnavailable,
    TransportUnavailable,
    OutcomeUnknown {
        target_pid: u32,
        sequence: u64,
    },
    InputReceiverUnavailable,
    InputIrqUnavailable(crate::iommu_bootstrap::InputIrqUnavailableReason),
    StorageEndpointUnavailable,
    NetworkCreateOutcomeUnknown {
        sequence: u64,
        frontier: libos_common::input_create_diagnostic::Frontier,
        error: u32,
        response_status: u32,
        response_reason: u32,
    },
    StorageCreateOutcomeUnknown {
        sequence: u64,
        frontier: libos_common::input_create_diagnostic::Frontier,
        error: u32,
        response_status: u32,
        response_reason: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeBootstrapPhaseV1 {
    AwaitingEntryLive,
    PreparingResources,
    PreparingTransport,
    Ready,
    Creating { target_pid: u32, sequence: u64 },
    Finished,
    FinishedWithRejectedTargets,
    ServicingTransport,
    Stopped(NativeBootstrapStopV1),
}

#[derive(Clone, Copy)]
struct NativeBootstrapAttemptV1 {
    target: BootstrapTarget,
    target_pid: u32,
    sequence: u64,
}

pub(super) struct NativeBootstrapDriverV1 {
    phase: NativeBootstrapPhaseV1,
    targets: Vec<BootstrapTarget>,
    next: usize,
    diag_state: DiagGrantState,
    request_doorbell: Option<Capability>,
    rejected_before_create: Option<bootinfo_lite::DiagnosticsBootstrapRejectionV1>,
    rejection_reported: bool,
}

impl NativeBootstrapDriverV1 {
    pub(super) fn new() -> Self {
        Self {
            phase: NativeBootstrapPhaseV1::AwaitingEntryLive,
            targets: Vec::new(),
            next: 0,
            diag_state: DiagGrantState::new(),
            request_doorbell: None,
            rejected_before_create: None,
            rejection_reported: false,
        }
    }

    pub(super) fn drive(
        &mut self,
        boot_info: &BootInfo,
        entry_live: bool,
    ) -> Option<NativeBootstrapStopV1> {
        let stop = self.drive_with_readiness(
            entry_live,
            &BOOTSTRAP_SEQ,
            || prepare_native_bootstrap_targets_v1(boot_info),
            || prepare_native_spawn_transport_v1(boot_info),
            native_target_readiness,
            |target| {
                bootinfo_lite::preflight_diagnostics_bootstrap(target)
                    .map_err(|_| NativeBootstrapStopV1::ProductResourcesUnavailable)
            },
            |attempt, diag_state, request_doorbell| {
                let kind = attempt
                    .target
                    .kind
                    .ok_or(NativeBootstrapStopV1::InvalidTopology)?;
                let payload = build_bootstrap_request(kind, attempt.target.label)
                    .map_err(|_| NativeBootstrapStopV1::RequestRejected)?;
                let admission = snapshot_bootstrap_initial_image_admission(attempt.target_pid)
                    .map_err(|_| NativeBootstrapStopV1::AdmissionUnavailable)?;
                let request = ReservedBootstrapSpawnRequest::new(
                    SPAWN_MSG_KIND_REQUEST,
                    0,
                    attempt.sequence,
                    0,
                    &payload,
                    admission,
                );
                Ok(handle_reserved_bootstrap_request_v1(
                    request,
                    boot_info,
                    diag_state,
                    Some(request_doorbell),
                ))
            },
        );
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        ))]
        {
            let published = BOOTSTRAP_DONE.load(Ordering::Acquire);
            if self.completion_already_published(published, libos_common::resident::executing()) {
                return stop;
            }
            if published && self.phase == NativeBootstrapPhaseV1::Finished {
                super::resident::record(super::resident::Stage::Recheck);
            }
        }
        if self.all_targets_completed() {
            BOOTSTRAP_DONE.store(true, Ordering::Release);
        }
        stop
    }

    pub(super) fn service(&mut self, boot_info: &BootInfo) -> Option<NativeBootstrapStopV1> {
        // A reserved socket client created before NetworkOS published its
        // admission doorbell receives it here, followed by one wake.
        bootinfo_lite::network_admission::service();
        self.service_with(|| service_native_spawn_transport_v1(boot_info))
    }

    /// Read-only: the phase only advances inside `drive`, and `Ready` means
    /// the next `drive` issues the next target (or records `Finished`)
    /// without any new event. The caller's wait must not block on events.
    pub(super) fn drive_pass_pending(&self) -> bool {
        self.phase == NativeBootstrapPhaseV1::Ready
    }

    // Only skip a repeated publication after drive_with_readiness has
    // already checked this pass's directory and retained failure states.
    #[cfg(any(
        test,
        all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        )
    ))]
    fn completion_already_published(&self, published: bool, image: u32) -> bool {
        image == 2
            && published
            && self.phase == NativeBootstrapPhaseV1::Finished
            && self.rejected_before_create.is_none()
    }

    fn all_targets_completed(&self) -> bool {
        self.phase == NativeBootstrapPhaseV1::Finished
            && self.rejected_before_create.is_none()
            && self.targets.iter().all(|target| target.completed())
    }

    pub(super) fn take_precreate_rejection_notice(
        &mut self,
    ) -> Option<bootinfo_lite::DiagnosticsBootstrapRejectionV1> {
        if self.rejection_reported {
            return None;
        }
        let rejection = self.rejected_before_create?;
        self.rejection_reported = true;
        Some(rejection)
    }

    fn service_with(
        &mut self,
        service: impl FnOnce() -> Result<(), SpawnRingError>,
    ) -> Option<NativeBootstrapStopV1> {
        if self.phase == NativeBootstrapPhaseV1::ServicingTransport {
            return self.stop(NativeBootstrapStopV1::TransportUnavailable);
        }
        if !matches!(
            self.phase,
            NativeBootstrapPhaseV1::Finished | NativeBootstrapPhaseV1::FinishedWithRejectedTargets
        ) {
            return None;
        }
        let finished_phase = self.phase;
        self.phase = NativeBootstrapPhaseV1::ServicingTransport;
        if service().is_err() {
            return self.stop(NativeBootstrapStopV1::TransportUnavailable);
        }
        self.phase = finished_phase;
        None
    }

    // Existing lifecycle fault tests supply an already-valid resource preflight;
    // rejection tests below execute the same production state machine explicitly.
    #[cfg(test)]
    fn drive_with(
        &mut self,
        entry_live: bool,
        sequence: &AtomicU64,
        prepare: impl FnOnce() -> Result<Vec<BootstrapTarget>, NativeBootstrapStopV1>,
        prepare_transport: impl FnOnce() -> Result<Capability, NativeBootstrapStopV1>,
        create: impl FnOnce(
            NativeBootstrapAttemptV1,
            &mut DiagGrantState,
            Capability,
        ) -> Result<SpawnResponsePacket, NativeBootstrapStopV1>,
    ) -> Option<NativeBootstrapStopV1> {
        self.drive_with_preflight(
            entry_live,
            sequence,
            prepare,
            prepare_transport,
            |_| Ok(None),
            create,
        )
    }

    // The preflight consumes neither a sequence nor admission/creation custody.
    // Every error after the Creating frontier retains the original Unknown path.
    #[cfg(test)]
    fn drive_with_preflight(
        &mut self,
        entry_live: bool,
        sequence: &AtomicU64,
        prepare: impl FnOnce() -> Result<Vec<BootstrapTarget>, NativeBootstrapStopV1>,
        prepare_transport: impl FnOnce() -> Result<Capability, NativeBootstrapStopV1>,
        preflight: impl FnOnce(
            BootInfoLiteKind,
        ) -> Result<
            Option<bootinfo_lite::DiagnosticsBootstrapRejectionV1>,
            NativeBootstrapStopV1,
        >,
        create: impl FnOnce(
            NativeBootstrapAttemptV1,
            &mut DiagGrantState,
            Capability,
        ) -> Result<SpawnResponsePacket, NativeBootstrapStopV1>,
    ) -> Option<NativeBootstrapStopV1> {
        self.drive_with_readiness(
            entry_live,
            sequence,
            prepare,
            prepare_transport,
            |_| crate::iommu_bootstrap::EndpointActivationReadiness::Ready,
            preflight,
            create,
        )
    }
    fn drive_with_readiness(
        &mut self,
        entry_live: bool,
        sequence: &AtomicU64,
        prepare: impl FnOnce() -> Result<Vec<BootstrapTarget>, NativeBootstrapStopV1>,
        prepare_transport: impl FnOnce() -> Result<Capability, NativeBootstrapStopV1>,
        readiness: impl FnOnce(BootInfoLiteKind) -> crate::iommu_bootstrap::EndpointActivationReadiness,
        preflight: impl FnOnce(
            BootInfoLiteKind,
        ) -> Result<
            Option<bootinfo_lite::DiagnosticsBootstrapRejectionV1>,
            NativeBootstrapStopV1,
        >,
        create: impl FnOnce(
            NativeBootstrapAttemptV1,
            &mut DiagGrantState,
            Capability,
        ) -> Result<SpawnResponsePacket, NativeBootstrapStopV1>,
    ) -> Option<NativeBootstrapStopV1> {
        match self.phase {
            NativeBootstrapPhaseV1::Stopped(_) => return None,
            NativeBootstrapPhaseV1::Finished
            | NativeBootstrapPhaseV1::FinishedWithRejectedTargets => {
                return if entry_live {
                    None
                } else {
                    self.stop(NativeBootstrapStopV1::DirectoryUnavailable)
                };
            }
            NativeBootstrapPhaseV1::Creating {
                target_pid,
                sequence,
            } => {
                return self.stop(NativeBootstrapStopV1::OutcomeUnknown {
                    target_pid,
                    sequence,
                });
            }
            NativeBootstrapPhaseV1::PreparingResources => {
                return self.stop(NativeBootstrapStopV1::ProductResourcesUnavailable);
            }
            NativeBootstrapPhaseV1::PreparingTransport
            | NativeBootstrapPhaseV1::ServicingTransport => {
                return self.stop(NativeBootstrapStopV1::TransportUnavailable);
            }
            _ => {}
        }
        if !entry_live {
            return if self.phase == NativeBootstrapPhaseV1::AwaitingEntryLive {
                None
            } else {
                self.stop(NativeBootstrapStopV1::DirectoryUnavailable)
            };
        }
        if self.phase == NativeBootstrapPhaseV1::AwaitingEntryLive {
            self.phase = NativeBootstrapPhaseV1::PreparingResources;
            self.targets = match prepare() {
                Ok(targets) if native_bootstrap_targets_are_exact_v1(&targets) => targets,
                Ok(_) => return self.stop(NativeBootstrapStopV1::InvalidTopology),
                Err(error) => return self.stop(error),
            };
            // Mapping, endpoint binding and doorbell creation can have effects.
            // Record their issue-once phase before calling them. A failure or
            // unwind retains transport custody and never retries initialization.
            self.phase = NativeBootstrapPhaseV1::PreparingTransport;
            self.request_doorbell = match prepare_transport() {
                Ok(cap) => Some(cap),
                Err(error) => return self.stop(error),
            };
            self.phase = NativeBootstrapPhaseV1::Ready;
        }
        let Some(target) = self.targets.get(self.next).copied() else {
            self.phase = if self.rejected_before_create.is_some() {
                NativeBootstrapPhaseV1::FinishedWithRejectedTargets
            } else {
                NativeBootstrapPhaseV1::Finished
            };
            return None;
        };
        let Some(request_doorbell) = self.request_doorbell else {
            return self.stop(NativeBootstrapStopV1::TransportUnavailable);
        };
        let Some((kind, target_pid, exact)) = reserved_native_target_v1(target) else {
            return self.stop(NativeBootstrapStopV1::InvalidTopology);
        };
        match readiness(exact) {
            crate::iommu_bootstrap::EndpointActivationReadiness::Ready => {}
            crate::iommu_bootstrap::EndpointActivationReadiness::Pending => return None,
            crate::iommu_bootstrap::EndpointActivationReadiness::Failed
                if exact.requires_storage_activation() =>
            {
                return self.stop(NativeBootstrapStopV1::StorageEndpointUnavailable);
            }
            crate::iommu_bootstrap::EndpointActivationReadiness::Failed => {
                return self.stop(NativeBootstrapStopV1::InputReceiverUnavailable);
            }
            crate::iommu_bootstrap::EndpointActivationReadiness::IrqUnavailable(reason) => {
                return self.stop(NativeBootstrapStopV1::InputIrqUnavailable(reason));
            }
        }
        match preflight(exact) {
            Ok(None) => {}
            Ok(Some(rejection)) => {
                if kind != SandboxServiceKind::DIAGNOSTICS
                    || rejection.target_pid != target_pid
                    || self.rejected_before_create.is_some()
                {
                    return self.stop(NativeBootstrapStopV1::InvalidTopology);
                }
                if crate::iommu_bootstrap::endpoint_receiver_required() {
                    return self.stop(NativeBootstrapStopV1::InputReceiverUnavailable);
                }
                self.rejected_before_create = Some(rejection);
                self.next += 1;
                // Keep the service completion flag false. The immutable
                // projection cannot become ready through a same-generation retry.
                return None;
            }
            Err(error) => return self.stop(error),
        }
        let seq = match sequence.fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            (current != 0).then(|| current.checked_add(1)).flatten()
        }) {
            Ok(seq) => seq,
            Err(_) => return self.stop(NativeBootstrapStopV1::SequenceExhausted),
        };
        // Record the attempt before entering code that can create, commit or
        // publish a child. Unwind/re-entry never returns this target to Ready.
        self.phase = NativeBootstrapPhaseV1::Creating {
            target_pid,
            sequence: seq,
        };
        create_diagnostic::begin(target_pid, seq);
        let packet = match create(
            NativeBootstrapAttemptV1 {
                target,
                target_pid,
                sequence: seq,
            },
            &mut self.diag_state,
            request_doorbell,
        ) {
            Ok(packet) => packet,
            Err(error) => {
                let _ = create_diagnostic::finish(seq, None);
                return self.stop(error);
            }
        };
        let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
        if packet.deferred_endpoint_bound.is_some()
            || response.req_seq != seq
            || response.pid != target_pid
            || response.status != SPAWN_RESP_STATUS_OK
            || response.reason != SPAWN_REASON_NONE
        {
            if let Some((frontier, error)) = create_diagnostic::finish(seq, Some(&packet)) {
                if exact.is_network_role() {
                    return self.stop(NativeBootstrapStopV1::NetworkCreateOutcomeUnknown {
                        sequence: seq,
                        frontier,
                        error,
                        response_status: response.status,
                        response_reason: response.reason,
                    });
                }
                return self.stop(NativeBootstrapStopV1::StorageCreateOutcomeUnknown {
                    sequence: seq,
                    frontier,
                    error,
                    response_status: response.status,
                    response_reason: response.reason,
                });
            }
            return self.stop(NativeBootstrapStopV1::OutcomeUnknown {
                target_pid,
                sequence: seq,
            });
        }
        // The native handler reports OK only after exact creation, QoS and
        // scheduler publication. This is not proof of a guest task or receipt.
        if exact.requires_storage_activation() || exact.is_network_role() {
            let _ = create_diagnostic::finish(seq, Some(&packet));
        }
        target.mark_completed();
        self.next += 1;
        self.phase = NativeBootstrapPhaseV1::Ready;
        None
    }

    fn stop(&mut self, error: NativeBootstrapStopV1) -> Option<NativeBootstrapStopV1> {
        self.phase = NativeBootstrapPhaseV1::Stopped(error);
        Some(error)
    }

    /// When the creation drive or the request transport can advance next.
    /// `input` is the endpoint activation's own condition
    /// (`service_input_lifecycle`): a target waiting for input readiness
    /// advances only when that machine does. Its consumer is the wait loop
    /// (#164); `dead_code` is denied, so it is compiled for host tests until
    /// that loop reads it.
    #[cfg(test)]
    pub(super) fn next_wake(
        &self,
        input: crate::iommu_bootstrap::NextWake,
    ) -> crate::iommu_bootstrap::NextWake {
        self.next_wake_with(native_target_readiness, input)
    }

    #[cfg(test)]
    fn next_wake_with(
        &self,
        readiness: impl FnOnce(BootInfoLiteKind) -> crate::iommu_bootstrap::EndpointActivationReadiness,
        input: crate::iommu_bootstrap::NextWake,
    ) -> crate::iommu_bootstrap::NextWake {
        use crate::iommu_bootstrap::{EndpointActivationReadiness, NextWake};
        match self.phase {
            // The execution lifecycle drive consumes the handoff; the Kernel
            // wakes it with the lifecycle bit.
            NativeBootstrapPhaseV1::AwaitingEntryLive => {
                NextWake::event(abi::waitset::WAITSET_EXECUTION_LIFECYCLE)
            }
            NativeBootstrapPhaseV1::Ready => {
                let pending = self
                    .targets
                    .get(self.next)
                    .copied()
                    .and_then(reserved_native_target_v1)
                    .map(|(_, _, exact)| readiness(exact))
                    == Some(EndpointActivationReadiness::Pending);
                // Otherwise the next drive creates, finishes or stops.
                if pending { input } else { NextWake::NOW }
            }
            // The request ring's doorbell is an EventTx signal.
            NativeBootstrapPhaseV1::Finished
            | NativeBootstrapPhaseV1::FinishedWithRejectedTargets => {
                NextWake::event(abi::waitset::WAITSET_IPC_STOR)
            }
            NativeBootstrapPhaseV1::Stopped(_) => NextWake::IDLE,
            // An interrupted issue-once step stops on the next call.
            NativeBootstrapPhaseV1::PreparingResources
            | NativeBootstrapPhaseV1::PreparingTransport
            | NativeBootstrapPhaseV1::Creating { .. }
            | NativeBootstrapPhaseV1::ServicingTransport => NextWake::NOW,
        }
    }
}

/// The service kind, reserved pid and exact BootInfo target of one native
/// bootstrap target, or `None` for a topology the driver cannot create.
fn reserved_native_target_v1(
    target: BootstrapTarget,
) -> Option<(SandboxServiceKind, u32, BootInfoLiteKind)> {
    let kind = target.kind?;
    let flavor = spawn_flavor_for_request(kind, RuntimeId::NATIVE);
    let target_pid = reserved_pid_for_flavor(flavor)?;
    let exact = reserved_bootinfo_target_for_flavor(flavor, target_pid).ok()?;
    Some((kind, target_pid, exact))
}

fn native_bootstrap_targets_are_exact_v1(targets: &[BootstrapTarget]) -> bool {
    if targets.is_empty() || targets.len() > 4 {
        return false;
    }
    let mut pids = [0u32; 4];
    for (index, target) in targets.iter().enumerate() {
        let Some(pid) = target.kind.and_then(|kind| {
            reserved_pid_for_flavor(spawn_flavor_for_request(kind, RuntimeId::NATIVE))
        }) else {
            return false;
        };
        if pid == 0 || pids[..index].contains(&pid) || target.image.is_empty() {
            return false;
        }
        pids[index] = pid;
    }
    true
}

fn prepare_native_bootstrap_targets_v1(
    boot_info: &BootInfo,
) -> Result<Vec<BootstrapTarget>, NativeBootstrapStopV1> {
    let for_display = crate::iommu_bootstrap::display_receiver_required();
    let for_storage = crate::iommu_bootstrap::storage_receiver_required();
    if (for_display || for_storage) && !bootstrap_diag_enabled() {
        return Err(NativeBootstrapStopV1::InputReceiverUnavailable);
    }
    let mut targets = strict_bootstrap_targets_with_endpoint_receiver(for_display, for_storage)
        .ok_or(NativeBootstrapStopV1::InvalidTopology)?;
    targets.retain(|target| match target.kind {
        None => false, // Topology aliases do not issue a second creation.
        Some(SandboxServiceKind::NETWORK) => bootstrap_network_enabled(),
        Some(SandboxServiceKind::DIAGNOSTICS) => bootstrap_diag_enabled(),
        Some(_) => true,
    });
    if targets.is_empty() || targets.iter().any(|target| target.image.is_empty()) {
        return Err(NativeBootstrapStopV1::MissingImage);
    }
    let resource_targets = native_bootstrap_resource_targets_v1(&targets)?;
    bootinfo_lite::init_native_for_targets(boot_info, &resource_targets)
        .map_err(|_| NativeBootstrapStopV1::ProductResourcesUnavailable)?;
    Ok(targets)
}

fn native_bootstrap_resource_targets_v1(
    targets: &[BootstrapTarget],
) -> Result<Vec<BootInfoLiteKind>, NativeBootstrapStopV1> {
    if !native_bootstrap_targets_are_exact_v1(targets) {
        return Err(NativeBootstrapStopV1::InvalidTopology);
    }
    targets
        .iter()
        .map(|target| {
            let kind = target.kind.ok_or(NativeBootstrapStopV1::InvalidTopology)?;
            let flavor = spawn_flavor_for_request(kind, RuntimeId::NATIVE);
            let pid =
                reserved_pid_for_flavor(flavor).ok_or(NativeBootstrapStopV1::InvalidTopology)?;
            // Use the same role/PID selector as the actual creation consumer.
            reserved_bootinfo_target_for_flavor(flavor, pid)
                .map_err(|_| NativeBootstrapStopV1::InvalidTopology)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_resource_policy_does_not_force_normal_display_readiness() {
        use crate::iommu_bootstrap::EndpointActivationReadiness as R;
        assert_eq!(
            readiness_for_target(
                BootInfoLiteKind::cpu_display(2),
                || panic!("CPU data policy has no input activation consumer"),
                || panic!("CPU data policy has no storage activation consumer"),
            ),
            R::Ready
        );
        assert_eq!(
            readiness_for_target(BootInfoLiteKind::display(2), || R::Pending, || panic!()),
            R::Pending
        );
        assert_eq!(
            readiness_for_target(BootInfoLiteKind::display(2), || R::Failed, || panic!()),
            R::Failed
        );
    }

    #[test]
    fn storage_target_waits_for_its_endpoint_qualification() {
        use crate::iommu_bootstrap::EndpointActivationReadiness as R;
        assert_eq!(
            readiness_for_target(
                BootInfoLiteKind::storage(libos_common::spawn_policy::STORAGEOS_PID),
                || panic!("Storage consumes only its endpoint readiness"),
                || R::Pending,
            ),
            R::Pending
        );
    }

    #[test]
    fn storage_qualification_failure_is_terminal_before_any_creation() {
        use crate::iommu_bootstrap::EndpointActivationReadiness as R;
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(21);
        assert_eq!(
            driver.drive_with_readiness(
                true,
                &sequence,
                || Ok(vec![target(SandboxServiceKind::STORAGE)]),
                test_transport,
                |_| R::Pending,
                |_| panic!("preflight while qualification is pending"),
                |_, _, _| panic!("creation while qualification is pending"),
            ),
            None
        );
        assert_eq!(
            driver.drive_with_readiness(
                true,
                &sequence,
                || panic!("bootstrap is already prepared"),
                test_transport,
                |_| R::Failed,
                |_| panic!("preflight after qualification failed"),
                |_, _, _| panic!("creation after qualification failed"),
            ),
            Some(NativeBootstrapStopV1::StorageEndpointUnavailable)
        );
        assert_eq!(sequence.load(Ordering::Acquire), 21);
    }

    // Host-only stand-in for the exact retained EventTx token, never evidence.
    fn test_transport() -> Result<Capability, NativeBootstrapStopV1> {
        Ok(Capability {
            res_id: 0x40000021,
            rights: 0x11,
            mac: 0x8765,
        })
    }

    fn target(kind: SandboxServiceKind) -> BootstrapTarget {
        BootstrapTarget {
            node: "test-only-native-bootstrap",
            service_flag: alloc::boxed::Box::leak(alloc::boxed::Box::new(AtomicBool::new(false))),
            kind: Some(kind),
            image: &[1], // Test-only callback input, never a guest image.
            label: "test-only-native-bootstrap",
        }
    }

    fn test_diagnostics_rejection() -> bootinfo_lite::DiagnosticsBootstrapRejectionV1 {
        bootinfo_lite::DiagnosticsBootstrapRejectionV1 {
            target_pid: spawn_policy::DIAGNOSTICSOS_PID,
            projection_digest: [0x35; 32],
            reason: bootinfo_lite::DiagnosticsRingRejectionV1::TelemetryMissing,
        }
    }

    #[test]
    fn native_diagnostics_precreate_rejection_preserves_other_targets_and_transport() {
        use core::cell::{Cell, RefCell};
        let targets = vec![
            target(SandboxServiceKind::STORAGE),
            target(SandboxServiceKind::DISPLAY),
            target(SandboxServiceKind::DIAGNOSTICS),
            target(SandboxServiceKind::NETWORK),
        ];
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(11);
        let preparation_calls = Cell::new(0);
        let transport_preparations = Cell::new(0);
        let preflight_calls = Cell::new(0);
        let creates = RefCell::new(Vec::new());
        for _ in 0..8 {
            assert_eq!(
                driver.drive_with_preflight(
                    true,
                    &sequence,
                    || {
                        preparation_calls.set(preparation_calls.get() + 1);
                        Ok(targets.clone())
                    },
                    || {
                        transport_preparations.set(transport_preparations.get() + 1);
                        test_transport()
                    },
                    |exact| {
                        preflight_calls.set(preflight_calls.get() + 1);
                        Ok((exact
                            == BootInfoLiteKind::diagnostics(spawn_policy::DIAGNOSTICSOS_PID))
                        .then(test_diagnostics_rejection))
                    },
                    |attempt, _, doorbell| {
                        assert_ne!(attempt.target_pid, spawn_policy::DIAGNOSTICSOS_PID);
                        assert!(cap_eq(Some(&doorbell), Some(&test_transport().unwrap())));
                        creates
                            .borrow_mut()
                            .push((attempt.target_pid, attempt.sequence));
                        Ok(build_response_packet(
                            attempt.sequence,
                            SPAWN_RESP_STATUS_OK,
                            SPAWN_REASON_NONE,
                            attempt.target_pid,
                            1,
                        ))
                    },
                ),
                None
            );
        }
        assert_eq!(*creates.borrow(), vec![(3, 11), (2, 12), (4, 13)]);
        assert_eq!(sequence.load(Ordering::Acquire), 14);
        assert_eq!(preparation_calls.get(), 1);
        assert_eq!(transport_preparations.get(), 1);
        assert_eq!(preflight_calls.get(), 4);
        assert!(targets[0].completed() && targets[1].completed() && targets[3].completed());
        assert!(!targets[2].completed());
        assert!(!driver.all_targets_completed());
        assert_eq!(
            driver.phase,
            NativeBootstrapPhaseV1::FinishedWithRejectedTargets
        );
        assert_eq!(
            driver.take_precreate_rejection_notice(),
            Some(test_diagnostics_rejection())
        );
        assert_eq!(driver.take_precreate_rejection_notice(), None);
        assert_eq!(
            driver.rejected_before_create,
            Some(test_diagnostics_rejection())
        );
        let service_calls = Cell::new(0);
        for _ in 0..4 {
            assert_eq!(
                driver.service_with(|| {
                    service_calls.set(service_calls.get() + 1);
                    Ok(())
                }),
                None
            );
            assert_eq!(
                driver.phase,
                NativeBootstrapPhaseV1::FinishedWithRejectedTargets
            );
            assert!(!driver.all_targets_completed());
        }
        assert_eq!(service_calls.get(), 4);
        assert!(cap_eq(
            driver.request_doorbell.as_ref(),
            Some(&test_transport().unwrap())
        ));
    }

    #[test]
    fn native_diagnostics_precreate_rejection_does_not_consume_exhausted_sequence() {
        let mut driver = NativeBootstrapDriverV1::new();
        let selected = target(SandboxServiceKind::DIAGNOSTICS);
        let sequence = AtomicU64::new(u64::MAX);
        assert_eq!(
            driver.drive_with_preflight(
                true,
                &sequence,
                || Ok(vec![selected]),
                test_transport,
                |_| Ok(Some(test_diagnostics_rejection())),
                |_, _, _| panic!("precreate rejection must not enter admission/create"),
            ),
            None
        );
        assert_eq!(sequence.load(Ordering::Acquire), u64::MAX);
        assert!(!selected.completed());
        assert_eq!(driver.next, 1);
        assert_eq!(driver.phase, NativeBootstrapPhaseV1::Ready);
    }

    #[test]
    fn native_preflight_identity_or_cache_failure_stops_before_creation() {
        for wrong_target in [false, true] {
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(21);
            let stopped = driver.drive_with_preflight(
                true,
                &sequence,
                || Ok(vec![target(SandboxServiceKind::STORAGE)]),
                test_transport,
                |_| {
                    if wrong_target {
                        Ok(Some(test_diagnostics_rejection()))
                    } else {
                        Err(NativeBootstrapStopV1::ProductResourcesUnavailable)
                    }
                },
                |_, _, _| panic!("preflight failure must not create"),
            );
            assert_eq!(
                stopped,
                Some(if wrong_target {
                    NativeBootstrapStopV1::InvalidTopology
                } else {
                    NativeBootstrapStopV1::ProductResourcesUnavailable
                })
            );
            assert_eq!(sequence.load(Ordering::Acquire), 21);
            assert!(driver.rejected_before_create.is_none());
            assert_eq!(
                driver.service_with(|| panic!("global failure must not service")),
                None
            );
        }
    }

    #[test]
    fn native_postcreate_failure_is_not_a_precreate_rejection() {
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(31);
        let selected = target(SandboxServiceKind::DIAGNOSTICS);
        assert_eq!(
            driver.drive_with_preflight(
                true,
                &sequence,
                || Ok(vec![selected]),
                test_transport,
                |_| Ok(None),
                |attempt, _, _| Ok(build_response_packet(
                    attempt.sequence,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                )),
            ),
            Some(NativeBootstrapStopV1::OutcomeUnknown {
                target_pid: spawn_policy::DIAGNOSTICSOS_PID,
                sequence: 31,
            })
        );
        assert_eq!(sequence.load(Ordering::Acquire), 32);
        assert!(!selected.completed());
        assert!(driver.rejected_before_create.is_none());
        assert_eq!(
            driver.service_with(|| panic!("unknown create must not continue")),
            None
        );
    }

    #[test]
    fn native_partial_service_keeps_fatal_directory_and_transport_boundaries() {
        for directory_lost in [false, true] {
            let mut driver = NativeBootstrapDriverV1::new();
            driver.phase = NativeBootstrapPhaseV1::FinishedWithRejectedTargets;
            driver.rejected_before_create = Some(test_diagnostics_rejection());
            let stopped = if directory_lost {
                driver.drive_with_preflight(
                    false,
                    &AtomicU64::new(41),
                    || panic!("no prepare"),
                    || panic!("no transport preparation"),
                    |_| panic!("no preflight"),
                    |_, _, _| panic!("no create"),
                )
            } else {
                driver.service_with(|| Err(SpawnRingError::BadLayout))
            };
            assert_eq!(
                stopped,
                Some(if directory_lost {
                    NativeBootstrapStopV1::DirectoryUnavailable
                } else {
                    NativeBootstrapStopV1::TransportUnavailable
                })
            );
            assert_eq!(driver.service_with(|| panic!("stopped transport")), None);
            assert_eq!(
                driver.rejected_before_create,
                Some(test_diagnostics_rejection())
            );
        }
    }

    #[test]
    fn native_bootstrap_resource_selection_matches_actual_creation_recipients() {
        let display_target = if cfg!(feature = "gio-proxy-diagnostic") {
            BootInfoLiteKind::cpu_display(spawn_policy::DISPLAYOS_PID)
        } else {
            BootInfoLiteKind::display(spawn_policy::DISPLAYOS_PID)
        };
        let selected = [
            target(SandboxServiceKind::STORAGE),
            target(SandboxServiceKind::DISPLAY),
        ];
        assert_eq!(
            native_bootstrap_resource_targets_v1(&selected).unwrap(),
            vec![
                BootInfoLiteKind::storage(spawn_policy::STORAGEOS_PID),
                display_target,
            ]
        );
        let all = [
            target(SandboxServiceKind::DIAGNOSTICS),
            target(SandboxServiceKind::NETWORK),
            selected[0],
            selected[1],
        ];
        assert_eq!(
            native_bootstrap_resource_targets_v1(&all).unwrap(),
            vec![
                BootInfoLiteKind::diagnostics(spawn_policy::DIAGNOSTICSOS_PID),
                BootInfoLiteKind::network(spawn_policy::NETWORKOS_PID),
                BootInfoLiteKind::storage(spawn_policy::STORAGEOS_PID),
                display_target,
            ]
        );
        let mut alias = selected[0];
        alias.kind = None;
        let mut missing = selected[0];
        missing.image = &[];
        for invalid in [vec![], vec![selected[0]; 2], vec![alias], vec![missing]] {
            assert_eq!(
                native_bootstrap_resource_targets_v1(&invalid),
                Err(NativeBootstrapStopV1::InvalidTopology)
            );
        }
    }

    #[test]
    fn target_input_wait_precedes_preflight_sequence_and_creation_without_resetting_failure() {
        use crate::iommu_bootstrap::EndpointActivationReadiness as R;
        for failed in [false, true] {
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(51);
            let display = target(SandboxServiceKind::DISPLAY);
            for n in 0..3 {
                assert_eq!(
                    driver.drive_with_readiness(
                        true,
                        &sequence,
                        || {
                            assert_eq!(n, 0);
                            Ok(vec![display])
                        },
                        test_transport,
                        |_| R::Pending,
                        |_| panic!("no preflight while pending"),
                        |_, _, _| panic!("no create while pending")
                    ),
                    None
                );
                assert_eq!(sequence.load(Ordering::Acquire), 51);
                assert_eq!(driver.phase, NativeBootstrapPhaseV1::Ready);
            }
            let result = driver.drive_with_readiness(
                true,
                &sequence,
                || panic!("no prepare replay"),
                test_transport,
                |_| if failed { R::Failed } else { R::Ready },
                |_| Ok(None),
                |a, _, _| {
                    Ok(build_response_packet(
                        a.sequence,
                        SPAWN_RESP_STATUS_OK,
                        SPAWN_REASON_NONE,
                        a.target_pid,
                        3,
                    ))
                },
            );
            assert_eq!(
                result,
                failed.then_some(NativeBootstrapStopV1::InputReceiverUnavailable)
            );
            assert_eq!(
                sequence.load(Ordering::Acquire),
                if failed { 51 } else { 52 }
            );
            if failed {
                assert_eq!(
                    driver.drive_with_readiness(
                        true,
                        &sequence,
                        || panic!("stopped"),
                        test_transport,
                        |_| R::Ready,
                        |_| panic!("stopped"),
                        |_, _, _| panic!("stopped")
                    ),
                    None
                );
                assert_eq!(sequence.load(Ordering::Acquire), 51);
            }
        }
    }
    #[test]
    fn pending_activation_waits_without_sequence_preflight_or_creation() {
        // A discovered PCI input is activated in every build; until the
        // steps finish, Display creation waits and nothing is spent.
        let mut d = NativeBootstrapDriverV1::new();
        let s = AtomicU64::new(19);
        for _ in 0..3 {
            assert_eq!(
                d.drive_with_readiness(
                    true,
                    &s,
                    || Ok(vec![target(SandboxServiceKind::DISPLAY)]),
                    test_transport,
                    |_| crate::iommu_bootstrap::EndpointActivationReadiness::Pending,
                    |_| panic!("no preflight"),
                    |_, _, _| panic!("no creation")
                ),
                None
            );
        }
        assert_eq!(s.load(Ordering::Acquire), 19);
        assert!(!matches!(d.phase, NativeBootstrapPhaseV1::Stopped(_)));
    }
    #[test]
    fn next_wake_follows_the_driver_phase_and_inherits_pending_input() {
        use crate::iommu_bootstrap::{EndpointActivationReadiness as R, NextWake};
        let input = NextWake::NEXT_TICK;
        let mut d = NativeBootstrapDriverV1::new();
        assert_eq!(
            d.next_wake(input),
            NextWake::event(abi::waitset::WAITSET_EXECUTION_LIFECYCLE)
        );
        let s = AtomicU64::new(7);
        assert_eq!(
            d.drive_with_readiness(
                true,
                &s,
                || Ok(vec![target(SandboxServiceKind::DISPLAY)]),
                test_transport,
                |_| R::Pending,
                |_| panic!("no preflight"),
                |_, _, _| panic!("no creation")
            ),
            None
        );
        // Display waits for the activation: its condition is the activation's.
        assert_eq!(d.next_wake_with(|_| R::Pending, input), input);
        assert_eq!(
            d.next_wake_with(|_| R::Pending, NextWake::IDLE),
            NextWake::IDLE
        );
        // Once readiness is decided, the next drive creates or stops now.
        assert_eq!(d.next_wake_with(|_| R::Ready, input), NextWake::NOW);
        assert_eq!(d.next_wake_with(|_| R::Failed, input), NextWake::NOW);
        assert_eq!(
            d.stop(NativeBootstrapStopV1::TransportUnavailable),
            Some(NativeBootstrapStopV1::TransportUnavailable)
        );
        assert_eq!(d.next_wake(input), NextWake::IDLE);
        let mut finished = NativeBootstrapDriverV1::new();
        finished.phase = NativeBootstrapPhaseV1::Finished;
        assert_eq!(
            finished.next_wake(input),
            NextWake::event(abi::waitset::WAITSET_IPC_STOR)
        );
        finished.phase = NativeBootstrapPhaseV1::Creating {
            target_pid: 2,
            sequence: 7,
        };
        assert_eq!(finished.next_wake(input), NextWake::NOW);
    }
    #[test]
    fn unavailable_irq_preserves_typed_cause_before_sequence_preflight_or_creation() {
        use crate::iommu_bootstrap::{
            EndpointActivationReadiness as R, InputIrqUnavailableReason as E,
        };
        for reason in [
            E::SourceUnavailable,
            E::SourceInvalid,
            E::DiscoveryMissing,
            E::DiscoveryRejected(2),
            E::EndpointRouteMissingOrMismatched,
        ] {
            let mut d = NativeBootstrapDriverV1::new();
            let seq = AtomicU64::new(19);
            assert_eq!(
                d.drive_with_readiness(
                    true,
                    &seq,
                    || Ok(vec![target(SandboxServiceKind::DISPLAY)]),
                    test_transport,
                    |_| R::IrqUnavailable(reason),
                    |_| panic!("IRQ unavailable preflight"),
                    |_, _, _| panic!("IRQ unavailable creation")
                ),
                Some(NativeBootstrapStopV1::InputIrqUnavailable(reason))
            );
            assert_eq!(seq.load(Ordering::Acquire), 19);
            assert!(
                matches!(d.phase,NativeBootstrapPhaseV1::Stopped(NativeBootstrapStopV1::InputIrqUnavailable(r)) if r==reason)
            );
        }
    }
    #[test]
    fn completion_shortcut_never_skips_initial_creation_rejection_or_directory_failure() {
        let mut driver = NativeBootstrapDriverV1::new();
        assert!(!driver.completion_already_published(true, 2));
        driver.phase = NativeBootstrapPhaseV1::Finished;
        assert!(!driver.completion_already_published(false, 2));
        assert!(!driver.completion_already_published(true, 1));
        assert!(driver.completion_already_published(true, 2));
        driver.phase = NativeBootstrapPhaseV1::FinishedWithRejectedTargets;
        assert!(!driver.completion_already_published(true, 2));
        driver.phase = NativeBootstrapPhaseV1::Stopped(NativeBootstrapStopV1::DirectoryUnavailable);
        assert!(!driver.completion_already_published(true, 2));
    }

    #[test]
    fn native_bootstrap_waits_then_creates_each_exact_target_once() {
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(11);
        for _ in 0..3 {
            assert_eq!(
                driver.drive_with(
                    false,
                    &sequence,
                    || panic!("no resource work before EntryLive"),
                    || panic!("no transport before EntryLive"),
                    |_, _, _| panic!("no create before EntryLive")
                ),
                None
            );
        }
        // Awaiting the lifecycle entry is that driver's wake source, not this one.
        assert!(!driver.drive_pass_pending());
        assert_eq!(sequence.load(Ordering::Acquire), 11);
        // Source-current CPU coherent contract: parent transport initialization
        // finishes before any peer create. This is an ordering seam, not a
        // runtime PTE/cache-visibility observation.
        let transport_prepared = core::cell::Cell::new(false);
        let first = target(SandboxServiceKind::STORAGE);
        let second = target(SandboxServiceKind::NETWORK);
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || Ok(vec![first, second]),
                || {
                    assert!(!transport_prepared.replace(true));
                    test_transport()
                },
                |attempt, _, doorbell| {
                    assert!(transport_prepared.get());
                    assert!(cap_eq(Some(&doorbell), Some(&test_transport().unwrap())));
                    assert_eq!(attempt.target_pid, spawn_policy::STORAGEOS_PID);
                    assert_eq!(attempt.sequence, 11);
                    Ok(build_response_packet(
                        11,
                        SPAWN_RESP_STATUS_OK,
                        SPAWN_REASON_NONE,
                        spawn_policy::STORAGEOS_PID,
                        2,
                    ))
                }
            ),
            None
        );
        assert!(first.completed());
        assert!(!second.completed());
        assert_eq!(driver.next, 1);
        assert!(driver.drive_pass_pending());
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || panic!("resource preparation must not repeat"),
                || panic!("transport preparation must not repeat"),
                |attempt, _, doorbell| {
                    assert!(transport_prepared.get());
                    assert!(cap_eq(Some(&doorbell), Some(&test_transport().unwrap())));
                    assert_eq!(attempt.target_pid, spawn_policy::NETWORKOS_PID);
                    assert_eq!(attempt.sequence, 12);
                    Ok(build_response_packet(
                        12,
                        SPAWN_RESP_STATUS_OK,
                        SPAWN_REASON_NONE,
                        spawn_policy::NETWORKOS_PID,
                        3,
                    ))
                }
            ),
            None
        );
        assert!(second.completed());
        // The last create leaves Ready: one more pass records Finished.
        assert!(driver.drive_pass_pending());
        for _ in 0..3 {
            assert_eq!(
                driver.drive_with(
                    true,
                    &sequence,
                    || panic!("finished preparation replay"),
                    test_transport,
                    |_, _, _| panic!("finished creation replay")
                ),
                None
            );
        }
        assert_eq!(driver.phase, NativeBootstrapPhaseV1::Finished);
        assert!(!driver.drive_pass_pending());
        assert_eq!(sequence.load(Ordering::Acquire), 13);
    }

    #[test]
    fn native_bootstrap_rejects_wrong_response_context_and_never_reissues() {
        for mutation in 0..4 {
            let selected = target(SandboxServiceKind::STORAGE);
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(31);
            let stopped = driver.drive_with(
                true,
                &sequence,
                || Ok(vec![selected]),
                test_transport,
                |_, _, _| {
                    Ok(build_response_packet(
                        if mutation == 0 { 30 } else { 31 },
                        if mutation == 1 {
                            SPAWN_RESP_STATUS_ERROR
                        } else {
                            SPAWN_RESP_STATUS_OK
                        },
                        if mutation == 2 {
                            SPAWN_REASON_INTERNAL
                        } else {
                            SPAWN_REASON_NONE
                        },
                        if mutation == 3 {
                            spawn_policy::NETWORKOS_PID
                        } else {
                            spawn_policy::STORAGEOS_PID
                        },
                        1,
                    ))
                },
            );
            assert_eq!(
                stopped,
                Some(NativeBootstrapStopV1::OutcomeUnknown {
                    target_pid: spawn_policy::STORAGEOS_PID,
                    sequence: 31,
                })
            );
            assert!(!selected.completed());
            assert_eq!(driver.next, 0);
            for _ in 0..3 {
                assert_eq!(
                    driver.drive_with(
                        true,
                        &sequence,
                        || panic!("failed preparation replay"),
                        test_transport,
                        |_, _, _| panic!("unknown creation must never replay")
                    ),
                    None
                );
            }
            assert_eq!(sequence.load(Ordering::Acquire), 32);
        }
    }

    #[test]
    fn native_bootstrap_creation_unwind_retains_attempt_identity() {
        let selected = target(SandboxServiceKind::DISPLAY);
        let sequence = AtomicU64::new(19);
        let mut driver = NativeBootstrapDriverV1::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.drive_with(
                true,
                &sequence,
                || Ok(vec![selected]),
                test_transport,
                |_, _, _| panic!("test-only interruption after possible creation effect"),
            );
        }));
        assert!(result.is_err());
        assert_eq!(
            driver.phase,
            NativeBootstrapPhaseV1::Creating {
                target_pid: spawn_policy::DISPLAYOS_PID,
                sequence: 19,
            }
        );
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || panic!("no reprepare"),
                test_transport,
                |_, _, _| panic!("no reissue")
            ),
            Some(NativeBootstrapStopV1::OutcomeUnknown {
                target_pid: spawn_policy::DISPLAYOS_PID,
                sequence: 19,
            })
        );
        assert!(!selected.completed());
    }

    #[test]
    fn native_bootstrap_missing_resources_duplicate_targets_and_exhaustion_are_precreate() {
        let selected = target(SandboxServiceKind::STORAGE);
        for targets in [vec![], vec![selected, selected]] {
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(1);
            assert_eq!(
                driver.drive_with(
                    true,
                    &sequence,
                    || Ok(targets),
                    test_transport,
                    |_, _, _| panic!("invalid target set must not create")
                ),
                Some(NativeBootstrapStopV1::InvalidTopology)
            );
            assert_eq!(sequence.load(Ordering::Acquire), 1);
        }
        for initial in [0, u64::MAX] {
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(initial);
            assert_eq!(
                driver.drive_with(
                    true,
                    &sequence,
                    || Ok(vec![selected]),
                    test_transport,
                    |_, _, _| panic!("exhaustion must not create")
                ),
                Some(NativeBootstrapStopV1::SequenceExhausted)
            );
            assert_eq!(sequence.load(Ordering::Acquire), initial);
        }
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(1);
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || Err(NativeBootstrapStopV1::ProductResourcesUnavailable),
                || panic!("no transport when product resources are unavailable"),
                |_, _, _| panic!("missing resources must not create")
            ),
            Some(NativeBootstrapStopV1::ProductResourcesUnavailable)
        );
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || panic!("no repeated resource preparation"),
                test_transport,
                |_, _, _| panic!("no create after resource failure")
            ),
            None
        );
        assert!(!selected.completed());
    }

    #[test]
    fn native_bootstrap_preparation_unwind_and_directory_loss_are_sticky() {
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(1);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.drive_with(
                true,
                &sequence,
                || panic!("preparation interrupted"),
                test_transport,
                |_, _, _| panic!("not reached"),
            );
        }));
        assert!(result.is_err());
        assert_eq!(
            driver.drive_with(
                true,
                &sequence,
                || panic!("interrupted preparation replay"),
                test_transport,
                |_, _, _| panic!("no create")
            ),
            Some(NativeBootstrapStopV1::ProductResourcesUnavailable)
        );
        let mut driver = NativeBootstrapDriverV1::new();
        driver.phase = NativeBootstrapPhaseV1::Ready;
        assert_eq!(
            driver.drive_with(
                false,
                &sequence,
                || panic!("directory lost"),
                test_transport,
                |_, _, _| panic!("directory lost")
            ),
            Some(NativeBootstrapStopV1::DirectoryUnavailable)
        );
    }

    #[test]
    fn native_transport_failure_or_unwind_never_creates_or_reinitializes() {
        for unwind in [false, true] {
            let mut driver = NativeBootstrapDriverV1::new();
            let sequence = AtomicU64::new(71);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                driver.drive_with(
                    true,
                    &sequence,
                    || Ok(vec![target(SandboxServiceKind::DISPLAY)]),
                    || {
                        if unwind {
                            panic!("test-only interruption after possible transport effect");
                        }
                        Err(NativeBootstrapStopV1::TransportUnavailable)
                    },
                    |_, _, _| panic!("transport unavailable must not create"),
                )
            }));
            if unwind {
                assert!(result.is_err());
                assert_eq!(driver.phase, NativeBootstrapPhaseV1::PreparingTransport);
            } else {
                assert_eq!(
                    result.unwrap(),
                    Some(NativeBootstrapStopV1::TransportUnavailable)
                );
            }
            for _ in 0..3 {
                driver.drive_with(
                    true,
                    &sequence,
                    || panic!("no resource replay"),
                    || panic!("no transport replay"),
                    |_, _, _| panic!("no create after transport failure"),
                );
                assert_eq!(
                    driver.phase,
                    NativeBootstrapPhaseV1::Stopped(NativeBootstrapStopV1::TransportUnavailable)
                );
                assert_eq!(
                    driver.service_with(|| panic!("failed transport cannot serve")),
                    None
                );
            }
            assert_eq!(sequence.load(Ordering::Acquire), 71);
        }
    }

    #[test]
    fn native_transport_serves_only_after_creation_and_stops_on_transport_error() {
        let mut driver = NativeBootstrapDriverV1::new();
        let sequence = AtomicU64::new(81);
        assert_eq!(driver.service_with(|| panic!("not initialized")), None);
        driver.drive_with(
            true,
            &sequence,
            || Ok(vec![target(SandboxServiceKind::DISPLAY)]),
            test_transport,
            |attempt, _, cap| {
                assert!(cap_eq(Some(&cap), Some(&test_transport().unwrap())));
                Ok(build_response_packet(
                    attempt.sequence,
                    SPAWN_RESP_STATUS_OK,
                    SPAWN_REASON_NONE,
                    attempt.target_pid,
                    1,
                ))
            },
        );
        assert_eq!(
            driver.service_with(|| panic!("creation not finished")),
            None
        );
        driver.drive_with(
            true,
            &sequence,
            || panic!("no resource replay"),
            || panic!("no transport replay"),
            |_, _, _| panic!("no duplicate create"),
        );
        let calls = core::cell::Cell::new(0);
        for _ in 0..3 {
            assert_eq!(
                driver.service_with(|| {
                    calls.set(calls.get() + 1);
                    Ok(())
                }),
                None
            );
        }
        assert_eq!(calls.get(), 3);
        assert_eq!(
            driver.service_with(|| Err(SpawnRingError::BadLayout)),
            Some(NativeBootstrapStopV1::TransportUnavailable)
        );
        assert_eq!(driver.service_with(|| panic!("poisoned transport")), None);
        assert_eq!(sequence.load(Ordering::Acquire), 82);
    }

    #[test]
    fn native_transport_consumer_unwind_is_sticky() {
        let mut driver = NativeBootstrapDriverV1::new();
        driver.phase = NativeBootstrapPhaseV1::Finished;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.service_with(|| panic!("test-only interrupted request consumer"));
        }));
        assert!(result.is_err());
        assert_eq!(driver.phase, NativeBootstrapPhaseV1::ServicingTransport);
        assert_eq!(
            driver.service_with(|| panic!("consumer must not replay")),
            Some(NativeBootstrapStopV1::TransportUnavailable)
        );
        assert_eq!(driver.service_with(|| panic!("failed consumer")), None);
    }

    #[test]
    fn native_transport_directory_loss_after_creation_prevents_request_service() {
        let mut driver = NativeBootstrapDriverV1::new();
        driver.phase = NativeBootstrapPhaseV1::Finished;
        assert_eq!(
            driver.drive_with(
                false,
                &AtomicU64::new(91),
                || panic!("no preparation"),
                || panic!("no transport initialization"),
                |_, _, _| panic!("no creation"),
            ),
            Some(NativeBootstrapStopV1::DirectoryUnavailable)
        );
        assert_eq!(driver.service_with(|| panic!("directory lost")), None);
    }

    #[test]
    fn native_transport_requires_initialized_rings_and_retains_exact_doorbell() {
        let mut state = SpawnServerState::new();
        assert!(native_spawn_transport_doorbell_v1(&state).is_err());
        state.initialized = true;
        state.req_doorbell = Some(test_transport().unwrap());
        assert!(native_spawn_transport_doorbell_v1(&state).is_err());
        // Pure ring handles only; this test never dereferences these addresses.
        state.req_ring = Some(SpawnRing::new(
            spawn_request_base(),
            SPAWN_RING_ENTRY_COUNT,
            SPAWN_RING_ENTRY_STRIDE as u32,
        ));
        assert!(native_spawn_transport_doorbell_v1(&state).is_err());
        state.resp_ring = Some(SpawnRing::new(
            spawn_response_base(),
            SPAWN_RING_ENTRY_COUNT,
            SPAWN_RING_ENTRY_STRIDE as u32,
        ));
        assert!(cap_eq(
            Some(&native_spawn_transport_doorbell_v1(&state).unwrap()),
            state.req_doorbell.as_ref()
        ));
        state.req_doorbell = None;
        assert!(native_spawn_transport_doorbell_v1(&state).is_err());
    }
}
