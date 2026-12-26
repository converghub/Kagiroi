//! Retained parent source/output owner. Proposal bytes grant no authority.
use abi::{
    capability::CapToken, eventtx::*, input_lifecycle::InputLifecycleGrantV1, proof::Digest256,
};
use alloc::sync::Arc;
use libos_common::{
    eventtx::EventTxProjectionEffectV1,
    input_lifecycle::{ParentInputLifecycleV1, ParentPhaseV1},
    namespace_plan::NamespaceProvisioningPlan,
};
use spin::Mutex;

use super::NextWake;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Empty,
    Preparing,
    Prepared,
    Bound,
    Closing,
    Closed,
    Quarantined,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Create(usize),
    Preview(usize),
    Observe(usize),
    Release(usize),
}
struct State {
    phase: Phase,
    pending: Option<Step>,
    record: Option<InputLifecycleGrantV1>,
    plan_digest: Option<Digest256>,
    root: Option<CapToken>,
    protocol: Option<Arc<ParentInputLifecycleV1>>,
    bindings: Option<Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>>,
    projection: Option<Arc<super::EndpointProjectionOwner>>,
    target_window: Option<Arc<super::InputTargetOwner>>,
    release_cursor: usize,
    release_status: Option<isize>,
}
pub(crate) struct InputLifecycleOwner {
    grantor_pid: u32,
    target_pid: u32,
    namespace: u32,
    binding_digest: Digest256,
    // Separate stable cells survive a create callback writing output and then
    // unwinding. The owner lock is never held across that callback.
    source_cells: [Mutex<CapToken>; 2],
    state: Mutex<State>,
}
pub(super) trait Backend {
    fn create(&mut self, output: &mut CapToken) -> libos_common::Result<()>;
    fn project(&mut self, request: &EventTxProjectionRequestV1) -> EventTxProjectionEffectV1;
    fn observe(&mut self, cap: &CapToken) -> libos_common::Result<EventTxObserveReplyV1>;
}
impl InputLifecycleOwner {
    pub(super) fn new(
        grantor_pid: u32,
        plan: &NamespaceProvisioningPlan,
    ) -> libos_common::Result<Self> {
        let target_pid = plan
            .bootstrap_reserved_target_pid()
            .ok_or(libos_common::Error::PermissionDenied)?;
        let binding_digest = plan
            .input_binding_digest()
            .ok_or(libos_common::Error::PermissionDenied)?;
        if !abi::proc::exact_pid_identity_is_valid_v1(grantor_pid)
            || grantor_pid == target_pid
            || plan.input_lifecycle().is_some()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        Ok(Self {
            grantor_pid,
            target_pid,
            namespace: plan.namespace_config().pid.raw(),
            binding_digest,
            source_cells: [
                Mutex::new(CapToken::default()),
                Mutex::new(CapToken::default()),
            ],
            state: Mutex::new(State {
                phase: Phase::Empty,
                pending: None,
                record: None,
                plan_digest: None,
                root: None,
                protocol: None,
                bindings: None,
                projection: None,
                target_window: None,
                release_cursor: 0,
                release_status: None,
            }),
        })
    }
    fn begin(&self, step: Step) -> libos_common::Result<()> {
        let mut state = self.state.lock();
        if state.phase != Phase::Preparing || state.pending.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        state.pending = Some(step);
        Ok(())
    }
    fn finish(&self) {
        self.state.lock().pending = None;
    }
    fn quarantine(&self) -> libos_common::Error {
        self.state.lock().phase = Phase::Quarantined;
        libos_common::Error::IOError
    }
    pub(super) fn prepare_with(
        &self,
        io: &mut impl Backend,
    ) -> libos_common::Result<InputLifecycleGrantV1> {
        {
            let mut state = self.state.lock();
            if state.phase != Phase::Empty {
                return Err(libos_common::Error::PermissionDenied);
            }
            state.phase = Phase::Preparing;
        }
        let full = (abi::capability::Rights::R
            | abi::capability::Rights::W
            | abi::capability::Rights::D
            | abi::capability::Rights::S)
            .bits();
        for slot in 0..2 {
            self.begin(Step::Create(slot))?;
            {
                let mut output = self.source_cells[slot].lock();
                io.create(&mut output).map_err(|_| self.quarantine())?;
                if output.res_id >> 28 != u32::from(abi::capability::EVENT_TX_RESOURCE_TYPE_V1)
                    || output.mac == 0
                    || output.rights != full
                {
                    return Err(self.quarantine());
                }
            }
            self.finish();
        }
        let sources = [*self.source_cells[0].lock(), *self.source_cells[1].lock()];
        if sources[0].res_id == sources[1].res_id {
            return Err(self.quarantine());
        }
        let mut reduced = [CapToken::default(); 2];
        for slot in 0..2 {
            self.begin(Step::Preview(slot))?;
            let request = EventTxProjectionRequestV1 {
                version: 1,
                size: 56,
                operation: PROJECTION_PREVIEW_V1,
                rights: [2, 1][slot],
                source: sources[slot],
                ..Default::default()
            };
            let reply = match io.project(&request) {
                EventTxProjectionEffectV1::Complete(Some(reply))
                    if reply.canonical_for(&request) =>
                {
                    reply
                }
                _ => return Err(self.quarantine()),
            };
            reduced[slot] = reply.capability;
            self.finish();
        }
        let mut baseline = [EventTxObserveReplyV1::default(); 2];
        for slot in 0..2 {
            self.begin(Step::Observe(slot))?;
            let reply = io.observe(&sources[slot]).map_err(|_| self.quarantine())?;
            if !reply.canonical_for(&EventTxObserveRequestV1::new(sources[slot]))
                || reply.stats.owner_pid != self.grantor_pid
                || reply.stats.signals_total != 0
            {
                return Err(self.quarantine());
            }
            baseline[slot] = reply;
            self.finish();
        }
        let record = InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: self.grantor_pid,
            target_pid: self.target_pid,
            target_namespace: self.namespace,
            request_signal: reduced[0],
            completion_read: reduced[1],
            binding_set_digest: self.binding_digest,
            ..Default::default()
        };
        let protocol = ParentInputLifecycleV1::from_prepared(record, sources, baseline[0])
            .map_err(|_| self.quarantine())?;
        let mut state = self.state.lock();
        state.record = Some(record);
        state.protocol = Some(Arc::new(protocol));
        state.phase = Phase::Prepared;
        Ok(record)
    }
    pub(super) fn seal_plan(&self, plan: &NamespaceProvisioningPlan) -> libos_common::Result<()> {
        let mut state = self.state.lock();
        if state.phase != Phase::Prepared
            || state.plan_digest.is_some()
            || plan.input_lifecycle() != state.record
            || plan.input_binding_digest() != Some(self.binding_digest)
            || plan.bootstrap_reserved_target_pid() != Some(self.target_pid)
            || plan.namespace_config().pid.raw() != self.namespace
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        state.plan_digest =
            Some(libos_common::initial_image_registration::initial_image_plan_digest_v1(plan));
        Ok(())
    }
    pub(crate) fn matches_plan(&self, plan: &NamespaceProvisioningPlan) -> bool {
        let state = self.state.lock();
        matches!(state.phase, Phase::Prepared | Phase::Bound)
            && state.plan_digest
                == Some(
                    libos_common::initial_image_registration::initial_image_plan_digest_v1(plan),
                )
            && plan.input_lifecycle() == state.record
            && state.record.is_some()
    }

    pub(crate) fn prepared_for_creation_plan(&self, plan: &NamespaceProvisioningPlan) -> bool {
        if !self.matches_plan(plan) {
            return false;
        }
        let state = self.state.lock();
        state.phase == Phase::Prepared
            && state.root.is_none()
            && state.pending.is_none()
            && state.protocol.is_some()
    }
    pub(crate) fn bind_created_root(
        &self,
        root: CapToken,
        plan: &NamespaceProvisioningPlan,
    ) -> libos_common::Result<()> {
        if !self.matches_plan(plan) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let protocol = {
            let state = self.state.lock();
            if state.phase != Phase::Prepared || state.root.is_some() {
                return Err(libos_common::Error::PermissionDenied);
            }
            state
                .protocol
                .clone()
                .ok_or(libos_common::Error::PermissionDenied)?
        };
        protocol.bind_created_root(root)?;
        let mut state = self.state.lock();
        state.root = Some(root);
        state.phase = Phase::Bound;
        Ok(())
    }
    pub(crate) fn target_pid(&self) -> u32 {
        self.target_pid
    }
    pub(crate) fn matches_root(&self, root: CapToken, plan: &NamespaceProvisioningPlan) -> bool {
        self.matches_plan(plan) && self.state.lock().root == Some(root)
    }
    pub(crate) fn publish(&self) -> libos_common::Result<()> {
        self.protocol()?.publish_with(|request| {
            use libos_common::input_create_diagnostic::{Detail, ReturnKind};
            let result = libos_common::eventtx::invoke_event_projection(request);
            let (kind, status) = match result {
                EventTxProjectionEffectV1::Complete(_) => (ReturnKind::KernelStatus, 0),
                EventTxProjectionEffectV1::Rejected(status) => {
                    (ReturnKind::KernelStatus, status as i64)
                }
                EventTxProjectionEffectV1::Unknown { status, .. } => {
                    (ReturnKind::KernelUnknown, status as i64)
                }
            };
            crate::spawn_server::create_diagnostic::note(
                self.target_pid,
                Detail {
                    kind,
                    status,
                    operation: u32::from(request.operation),
                    resource: request.source.res_id,
                    rights: request.rights,
                    selector: u64::from(request.target_root.res_id),
                    descriptor: None,
                },
            );
            result
        })
    }
    pub(crate) fn prepare_native_target_window(&self) -> libos_common::Result<()> {
        let lease = crate::bootinfo_lite::native_input_evidence_lease()
            .map_err(|_| libos_common::Error::PermissionDenied)?;
        let expected_mode = if cfg!(feature = "mac-graphics-workload") {
            libos_common::input_target_window::ExpectedStoppedMode::Virgl
        } else {
            // Existing normal CPU/GIO builds select the CPU factory explicitly.
            libos_common::input_target_window::ExpectedStoppedMode::Cpu2d
        };
        let owner = Arc::new(super::InputTargetOwner::new(lease, expected_mode));
        {
            let mut state = self.state.lock();
            if state.phase != Phase::Prepared || state.target_window.is_some() {
                return Err(libos_common::Error::PermissionDenied);
            }
            state.target_window = Some(owner.clone()); // before the first map effect
        }
        owner.map_native()
    }
    pub(crate) fn native_target_window_prepared(&self) -> bool {
        self.state
            .lock()
            .target_window
            .as_ref()
            .is_some_and(|owner| owner.prepared())
    }
    pub(crate) fn bind_native_target(
        &self,
        target: &ioos::proc::ProcCap,
        plan: &NamespaceProvisioningPlan,
    ) -> libos_common::Result<()> {
        if !self.matches_root(*target.root_authority(), plan) {
            return Err(libos_common::Error::PermissionDenied);
        }
        self.state
            .lock()
            .target_window
            .as_ref()
            .ok_or(libos_common::Error::PermissionDenied)?
            .bind_created(target)
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    pub(crate) fn retirement_config(
        &self,
    ) -> Option<libos_common::control_retirement_transport::Config> {
        self.state.lock().target_window.clone()?.retirement_config()
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    pub(crate) fn retirement_drain(
        &self,
    ) -> Option<libos_common::control_retirement_transport::DrainStart> {
        self.state.lock().target_window.clone()?.retirement_drain()
    }
    pub(crate) fn withdraw_precommit(&self) -> libos_common::Result<()> {
        self.protocol()?
            .withdraw_precommit_with(libos_common::eventtx::invoke_event_projection)?;
        let window = self.state.lock().target_window.clone();
        if let Some(window) = window {
            window.withdraw_before_publish()?;
        }
        Ok(())
    }
    fn protocol(&self) -> libos_common::Result<Arc<ParentInputLifecycleV1>> {
        self.state
            .lock()
            .protocol
            .clone()
            .ok_or(libos_common::Error::PermissionDenied)
    }
    pub(crate) fn precommit_closed(&self) -> bool {
        self.protocol()
            .is_ok_and(|p| p.phase() == ParentPhaseV1::Withdrawn)
            && self
                .state
                .lock()
                .target_window
                .as_ref()
                .is_none_or(|w| w.withdrawn())
    }
    pub(crate) fn target_retirement_resolved(&self) -> bool {
        let Ok(protocol) = self.protocol() else {
            return false;
        };
        if protocol.phase() == ParentPhaseV1::Withdrawn {
            return self.precommit_closed();
        }
        let phase = protocol.phase();
        if phase != ParentPhaseV1::Completed {
            return false;
        }
        let (window, record, root) = {
            let state = self.state.lock();
            (state.target_window.clone(), state.record, state.root)
        };
        window.is_none_or(|w| {
            record.is_some_and(|record| {
                // This pre-existing final check can publish once too. Observe only
                // that actual effect call, not the ordinary cleanup-query prefix.
                let attempt = super::KAGIROI_INPUT_PARENT_SERVICE_DIAGNOSTIC_V2.attempt();
                attempt.protocol_phase(phase);
                if let Some(root) = root {
                    attempt.root(root.res_id);
                }
                let result = w.final_acked(record, &attempt);
                attempt.finish(Ok(result));
                result
            })
        })
    }
    pub(crate) fn sources_closed(&self) -> bool {
        self.state.lock().phase == Phase::Closed
    }
    /// Caller has exact Kernel target-teardown evidence. No scalar recovery,
    /// absence inference, automatic retries, or cleanup from Drop.
    pub(crate) fn close_sources_with(
        &self,
        mut revoke: impl FnMut(&CapToken) -> isize,
    ) -> libos_common::Result<()> {
        if !self.target_retirement_resolved() {
            return Err(libos_common::Error::PermissionDenied);
        }
        {
            let mut state = self.state.lock();
            if state.phase == Phase::Closed {
                return Ok(());
            }
            if state.phase != Phase::Bound || state.pending.is_some() {
                return Err(libos_common::Error::PermissionDenied);
            }
            state.phase = Phase::Closing;
        }
        for cursor in 0..2 {
            let slot = 1 - cursor;
            {
                let mut state = self.state.lock();
                if state.release_cursor != cursor || state.pending.is_some() {
                    return Err(libos_common::Error::PermissionDenied);
                }
                state.pending = Some(Step::Release(slot));
                state.release_status = None;
            }
            let cap = *self.source_cells[slot].lock();
            let status = revoke(&cap);
            let mut state = self.state.lock();
            state.release_status = Some(status);
            if status != 0 {
                state.phase = Phase::Quarantined;
                return Err(libos_common::Error::IOError);
            }
            state.release_cursor += 1;
            state.pending = None;
        }
        self.state.lock().phase = Phase::Closed;
        Ok(())
    }
    pub(crate) fn attach_retirement_owners(
        &self,
        root: CapToken,
        plan: &NamespaceProvisioningPlan,
        binding: Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>,
        projection: Arc<super::EndpointProjectionOwner>,
    ) -> libos_common::Result<()> {
        if !self.matches_root(root, plan)
            || !binding.matches_created_root(root, plan)
            || !projection.matches_created_root(root, plan)
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let mut state = self.state.lock();
        if state.bindings.is_some() || state.projection.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        state.bindings = Some(binding);
        state.projection = Some(projection);
        Ok(())
    }
    /// Returns whether the stop path completed, and when it can advance next.
    pub(crate) fn service(
        &self,
        attempt: &super::parent_diagnostic::Attempt<'_>,
    ) -> libos_common::Result<(bool, NextWake)> {
        use super::ParentStage as S;
        attempt.owner_tuple(
            self.grantor_pid,
            self.target_pid,
            self.namespace,
            self.binding_digest,
        );
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            // Bound is still a live, mapped owner. Observe its initial held
            // record before the retirement-only early return below. This
            // passive data read never polls or advances retirement authority.
            let window = self.state.lock().target_window.clone();
            if let Some(window) = window {
                window.observe_initial_frame();
            }
        }
        attempt.stage(S::Protocol);
        let protocol = self.protocol()?;
        let phase = protocol.phase();
        attempt.protocol_phase(phase);
        if matches!(
            phase,
            ParentPhaseV1::Prepared | ParentPhaseV1::Bound | ParentPhaseV1::Withdrawn
        ) {
            // Publication and withdrawal belong to this process's creation and
            // cleanup stages, which report their own progress.
            return Ok((false, NextWake::IDLE));
        }
        let (binding, projection, root, window, record) = {
            let state = self.state.lock();
            (
                state
                    .bindings
                    .clone()
                    .ok_or(libos_common::Error::PermissionDenied)?,
                state
                    .projection
                    .clone()
                    .ok_or(libos_common::Error::PermissionDenied)?,
                state.root.ok_or(libos_common::Error::PermissionDenied)?,
                state.target_window.clone(),
                state.record.ok_or(libos_common::Error::PermissionDenied)?,
            )
        };
        attempt.root(root.res_id);
        let phase = protocol.phase();
        attempt.protocol_phase(phase);
        if phase == ParentPhaseV1::Completed {
            let acked = window.is_none_or(|window| window.final_acked(record, attempt));
            // The observer acknowledges the final record on its own page.
            return Ok((acked, stop_wake(false, phase, !acked)));
        }
        // An open observer session is ordered before the retirement: its stop
        // record must be acknowledged first. A target that published nothing
        // has no session; its stop request alone starts the retirement.
        let unobserved = match &window {
            Some(window) if window.session_absent() => Some(window),
            Some(window) => {
                if !window.stop_acked(&projection, record, attempt)? {
                    // The observer acknowledges the stop record on its page.
                    return Ok((false, NextWake::NEXT_TICK));
                }
                None
            }
            None => None,
        };
        attempt.stage(S::Poll);
        let completed = protocol.poll_and_retire_with(
            |cap| {
                attempt.stage(S::EventObserve);
                libos_common::eventtx::event_observe(cap)
            },
            |actual_root| {
                attempt.stage(S::ExactRoot);
                if actual_root != root
                    || binding.target_pid() != self.target_pid
                    || projection.target_pid() != self.target_pid
                {
                    return Err(libos_common::Error::PermissionDenied);
                }
                if let Some(window) = unobserved {
                    window.close_unobserved()?;
                }
                attempt.stage(S::Withdraw);
                binding
                    .withdraw_all_with(
                        libos_common::iommu_binding_custody::invoke_kernel_binding_effect_v2,
                    )
                    .map_err(|_| libos_common::Error::IOError)?;
                attempt.stage(S::Projection);
                let projection_was_retired = projection.is_retired();
                let progress = projection
                    .retire_observed_with(
                        attempt,
                        super::invoke_endpoint_projection_kernel,
                        super::input_projection::retirement_clock,
                    )
                    .map_err(|_| libos_common::Error::IOError)?;
                if progress == libos_common::input_lifecycle::RetirementProgressV1::Pending
                    || !projection_was_retired
                {
                    return Ok(libos_common::input_lifecycle::RetirementProgressV1::Pending);
                }
                super::retire_endpoint_controller(attempt)
            },
            |cap| {
                attempt.stage(S::EventSignal);
                libos_common::eventtx::event_signal(cap)
            },
        )?;
        Ok((
            completed,
            stop_wake(completed, protocol.phase(), window.is_some()),
        ))
    }
}

/// The stop path's condition after one poll, from the parent protocol phase.
/// The target's stop request is an EventTx signal, which the Kernel delivers
/// to this process as `WAITSET_IPC_STOR`. A pending retirement waits for a
/// Kernel deferral to clear (the receiver holds its own access) or issues its
/// next effect, on the next tick. A stop that completed in this call lets the
/// cleanup that reads it run now; an observer acknowledges the final record on
/// its page afterwards (`observed`).
fn stop_wake(completed_now: bool, phase: ParentPhaseV1, observed: bool) -> NextWake {
    let pending = match phase {
        ParentPhaseV1::AwaitRequest => NextWake::event(abi::waitset::WAITSET_IPC_STOR),
        ParentPhaseV1::RetirePending => NextWake::NEXT_TICK,
        ParentPhaseV1::Completed if observed => NextWake::NEXT_TICK,
        // Completed without an observer, quarantined, or an interrupted
        // transition: nothing can advance it.
        _ => NextWake::IDLE,
    };
    if completed_now {
        NextWake::NOW.or(pending)
    } else {
        pending
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) struct Native {
    pub pid: u32,
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Backend for Native {
    fn create(&mut self, out: &mut CapToken) -> libos_common::Result<()> {
        libos_common::eventtx::event_create(out, 1, 1, self.pid)
    }
    fn project(&mut self, r: &EventTxProjectionRequestV1) -> EventTxProjectionEffectV1 {
        libos_common::eventtx::invoke_event_projection(r)
    }
    fn observe(&mut self, cap: &CapToken) -> libos_common::Result<EventTxObserveReplyV1> {
        libos_common::eventtx::event_observe(cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_wake_waits_for_the_request_signal_and_polls_only_unsignalled_work() {
        let request = NextWake::event(abi::waitset::WAITSET_IPC_STOR);
        assert_eq!(stop_wake(false, ParentPhaseV1::AwaitRequest, true), request);
        assert_eq!(
            stop_wake(false, ParentPhaseV1::AwaitRequest, false),
            request
        );
        assert_eq!(
            stop_wake(false, ParentPhaseV1::RetirePending, false),
            NextWake::NEXT_TICK
        );
        // Completion lets its readers run now; an observer then acknowledges.
        assert_eq!(
            stop_wake(true, ParentPhaseV1::Completed, false),
            NextWake::NOW
        );
        assert_eq!(
            stop_wake(true, ParentPhaseV1::Completed, true),
            NextWake::NOW.or(NextWake::NEXT_TICK)
        );
        assert_eq!(
            stop_wake(false, ParentPhaseV1::Completed, true),
            NextWake::NEXT_TICK
        );
        for phase in [
            ParentPhaseV1::Completed,
            ParentPhaseV1::Quarantined,
            ParentPhaseV1::PublicationRejected,
            ParentPhaseV1::Withdrawn,
        ] {
            assert_eq!(stop_wake(false, phase, false), NextWake::IDLE, "{phase:?}");
        }
    }
    fn plan() -> NamespaceProvisioningPlan {
        crate::iommu_bootstrap::modeled_input_transport_for_test().0
    }
    struct Model {
        created: usize,
        wrong_owner: bool,
    }
    impl Backend for Model {
        fn create(&mut self, out: &mut CapToken) -> libos_common::Result<()> {
            let rights = (abi::capability::Rights::R
                | abi::capability::Rights::W
                | abi::capability::Rights::D
                | abi::capability::Rights::S)
                .bits();
            *out = CapToken {
                res_id: 0xd0000011 + self.created as u32,
                rights,
                mac: 9,
            };
            self.created += 1;
            Ok(())
        }
        fn project(&mut self, r: &EventTxProjectionRequestV1) -> EventTxProjectionEffectV1 {
            EventTxProjectionEffectV1::Complete(Some(EventTxProjectionReplyV1 {
                version: 1,
                size: 32,
                capability: CapToken {
                    rights: r.rights,
                    mac: 7,
                    ..r.source
                },
                ..Default::default()
            }))
        }
        fn observe(&mut self, cap: &CapToken) -> libos_common::Result<EventTxObserveReplyV1> {
            let pid = if self.wrong_owner {
                3
            } else {
                libos_common::spawn_policy::ORCHESTRATOROS_PID
            };
            Ok(EventTxObserveReplyV1 {
                version: 1,
                size: 112,
                capability: *cap,
                resource_incarnation: 7,
                publication_epoch: 9,
                stats: EventTxStatsV1 {
                    version: 1,
                    event_id: cap.res_id & 0x0fff_ffff,
                    owner_pid: pid,
                    target_pid: pid,
                    rate: 1,
                    burst: 1,
                    tokens: 1,
                    active_events: 1,
                    ..Default::default()
                },
                ..Default::default()
            })
        }
    }
    #[test]
    fn retained_sources_seal_record_into_full_plan_and_bind_actual_root_once() {
        let mut plan = plan();
        let owner = InputLifecycleOwner::new(libos_common::spawn_policy::ORCHESTRATOROS_PID, &plan)
            .unwrap();
        let mut io = Model {
            created: 0,
            wrong_owner: false,
        };
        let record = owner.prepare_with(&mut io).unwrap();
        plan.add_input_lifecycle(record).unwrap();
        assert!(!owner.prepared_for_creation_plan(&plan));
        plan.add_capability_for_domain(
            abi::capability::CapabilityDomain::GENERIC,
            CapToken {
                res_id: 0x00123456,
                rights: 0x43,
                mac: 71,
            },
        )
        .unwrap();
        owner.seal_plan(&plan).unwrap();
        assert!(owner.matches_plan(&plan));
        assert!(owner.prepared_for_creation_plan(&plan));
        assert!(owner.seal_plan(&plan).is_err());
        let root = CapToken {
            res_id: abi::capability::ResId::make(
                abi::proc::ENV_ROOT_RESOURCE_TYPE,
                owner.target_pid,
            )
            .0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 13,
        };
        owner.bind_created_root(root, &plan).unwrap();
        assert!(owner.matches_root(root, &plan));
        assert!(!owner.prepared_for_creation_plan(&plan));
        assert!(owner.bind_created_root(root, &plan).is_err());
        assert!(owner.prepare_with(&mut io).is_err());
        assert_eq!(io.created, 2);
    }
    #[test]
    fn wrong_kernel_observed_owner_quarantines_and_never_recreates() {
        let owner =
            InputLifecycleOwner::new(libos_common::spawn_policy::ORCHESTRATOROS_PID, &plan())
                .unwrap();
        let mut io = Model {
            created: 0,
            wrong_owner: true,
        };
        assert!(owner.prepare_with(&mut io).is_err());
        assert_eq!(owner.state.lock().phase, Phase::Quarantined);
        assert!(owner.prepare_with(&mut io).is_err());
        assert_eq!(io.created, 2);
    }
    #[test]
    fn written_source_output_survives_unwind_in_its_original_owner() {
        struct PanicCreate;
        impl Backend for PanicCreate {
            fn create(&mut self, out: &mut CapToken) -> libos_common::Result<()> {
                *out = CapToken {
                    res_id: 0xd0000011,
                    rights: 1,
                    mac: 17,
                };
                panic!("create output written then unwind")
            }
            fn project(&mut self, _: &EventTxProjectionRequestV1) -> EventTxProjectionEffectV1 {
                panic!("preview after interrupted create")
            }
            fn observe(&mut self, _: &CapToken) -> libos_common::Result<EventTxObserveReplyV1> {
                panic!("observe after interrupted create")
            }
        }
        let owner = Arc::new(
            InputLifecycleOwner::new(libos_common::spawn_policy::ORCHESTRATOROS_PID, &plan())
                .unwrap(),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            owner.prepare_with(&mut PanicCreate)
        }));
        assert!(result.is_err());
        assert_eq!(owner.state.lock().pending, Some(Step::Create(0)));
        assert_eq!(
            *owner.source_cells[0].lock(),
            CapToken {
                res_id: 0xd0000011,
                rights: 1,
                mac: 17
            }
        );
        assert!(owner.prepare_with(&mut PanicCreate).is_err());
    }

    #[test]
    fn source_cleanup_requires_resolved_target_and_releases_exact_values_once() {
        let mut plan = plan();
        let owner = InputLifecycleOwner::new(libos_common::spawn_policy::ORCHESTRATOROS_PID, &plan)
            .unwrap();
        let record = owner
            .prepare_with(&mut Model {
                created: 0,
                wrong_owner: false,
            })
            .unwrap();
        plan.add_input_lifecycle(record).unwrap();
        owner.seal_plan(&plan).unwrap();
        let root = CapToken {
            res_id: abi::capability::ResId::make(
                abi::proc::ENV_ROOT_RESOURCE_TYPE,
                owner.target_pid,
            )
            .0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 13,
        };
        owner.bind_created_root(root, &plan).unwrap();
        assert!(
            owner
                .close_sources_with(|_| panic!("source release before target resolution"))
                .is_err()
        );
        owner
            .protocol()
            .unwrap()
            .withdraw_precommit_with(|_| panic!("no target publication to withdraw"))
            .unwrap();
        let mut ids = alloc::vec::Vec::new();
        owner
            .close_sources_with(|cap| {
                assert_eq!(
                    owner.state.lock().pending,
                    Some(Step::Release(if ids.is_empty() { 1 } else { 0 }))
                );
                ids.push(cap.res_id);
                0
            })
            .unwrap();
        assert_eq!(ids, [0xd0000012, 0xd0000011]);
        assert!(owner.sources_closed());
        owner
            .close_sources_with(|_| panic!("source release replay"))
            .unwrap();
    }
    #[test]
    fn uncertain_source_release_retains_output_pending_and_forbids_reuse() {
        let mut plan = plan();
        let owner = InputLifecycleOwner::new(libos_common::spawn_policy::ORCHESTRATOROS_PID, &plan)
            .unwrap();
        let record = owner
            .prepare_with(&mut Model {
                created: 0,
                wrong_owner: false,
            })
            .unwrap();
        plan.add_input_lifecycle(record).unwrap();
        owner.seal_plan(&plan).unwrap();
        let root = CapToken {
            res_id: abi::capability::ResId::make(
                abi::proc::ENV_ROOT_RESOURCE_TYPE,
                owner.target_pid,
            )
            .0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 13,
        };
        owner.bind_created_root(root, &plan).unwrap();
        owner
            .protocol()
            .unwrap()
            .withdraw_precommit_with(|_| panic!("unpublished target"))
            .unwrap();
        assert!(owner.close_sources_with(|_| -abi::errno::EIO).is_err());
        assert!(!owner.sources_closed());
        assert_eq!(owner.state.lock().pending, Some(Step::Release(1)));
        assert_eq!({ owner.source_cells[1].lock().res_id }, 0xd0000012);
        assert!(
            owner
                .close_sources_with(|_| panic!("uncertain source replay"))
                .is_err()
        );
    }
}
