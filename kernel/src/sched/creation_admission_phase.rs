//! Reversible creation-admission transitions shared by production and host tests.
//! These guards own only the admission mirror, never Proc or image authority.

pub(super) const EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1: u8 = 253;
pub(super) const EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1: u8 = u8::MAX - 1;
pub(super) const EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1: u8 = u8::MAX;

#[cfg(any(test, target_arch = "aarch64"))]
mod transitions {
    use super::EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1 as CLOSED;
    use super::EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1 as PREPARED;
    use super::EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1 as SEALED;
    use crate::sched::execution_retirement_core::{
        CreationAdmissionQuiescenceObservationV1, CreationAdmissionTransitionRejectionV1,
        ExecutionRetirementErrorV1, ExecutionSetRetirementV1,
    };

    #[must_use = "creation phase transition must commit or restore exactly once"]
    pub(crate) struct CreationAdmissionPhaseTransitionV1<'a, const SLOTS: usize> {
        coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
        previous: u8,
        next: u8,
        active: bool,
    }

    impl<'a, const SLOTS: usize> CreationAdmissionPhaseTransitionV1<'a, SLOTS> {
        pub(crate) fn transition(
            coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
            pid: u32,
            previous: u8,
            next: u8,
        ) -> Result<Self, ExecutionRetirementErrorV1> {
            coordinator.transition_creation_admission(pid, previous, next)?;
            Ok(Self {
                coordinator,
                pid,
                previous,
                next,
                active: true,
            })
        }

        pub(crate) fn close(
            coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
            pid: u32,
            previous: u8,
            next: u8,
        ) -> Result<Self, ExecutionRetirementErrorV1> {
            Self::close_observed(coordinator, pid, previous, next)
                .map(|(writer, _)| writer)
                .map_err(CreationAdmissionTransitionRejectionV1::error)
        }

        fn close_observed(
            coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
            pid: u32,
            previous: u8,
            next: u8,
        ) -> Result<
            (Self, CreationAdmissionQuiescenceObservationV1),
            CreationAdmissionTransitionRejectionV1,
        > {
            let observation = coordinator
                .transition_creation_admission_if_quiescent_observed(pid, previous, next)?;
            Ok((
                Self {
                    coordinator,
                    pid,
                    previous,
                    next,
                    active: true,
                },
                observation,
            ))
        }

        pub(crate) fn commit(mut self) {
            self.active = false;
        }

        pub(crate) fn matches_prepared_close_exact(
            &self,
            pid: u32,
            destination: PreparedBootstrapCloseV1,
        ) -> bool {
            self.active
                && self.pid == pid
                && self.previous == PREPARED
                && self.next == destination.phase()
                && self.coordinator.creation_admission_snapshot(pid) == Ok((pid, self.next))
        }

        #[cfg(any(test, kagiroi_linux_personality_active))]
        /// This guard owns the current COMMITTED phase, rather than the
        /// phase cached when the execution generation was first published.
        pub(crate) fn matches_image_replacement_close_exact(&self, pid: u32) -> bool {
            self.active
                && self.pid == pid
                && self.previous == abi::proc::ENV_CREATION_PHASE_COMMITTED
                && self.next == CLOSED
                && self.coordinator.creation_admission_snapshot(pid) == Ok((pid, CLOSED))
        }
    }

    impl<const SLOTS: usize> Drop for CreationAdmissionPhaseTransitionV1<'_, SLOTS> {
        fn drop(&mut self) {
            if !self.active {
                return;
            }
            let restored = if self.next == PREPARED {
                // Once preparation opens mutation, even rollback must drain
                // any operation that observed that opening.
                self.coordinator.transition_creation_admission_if_quiescent(
                    self.pid,
                    self.next,
                    self.previous,
                )
            } else {
                self.coordinator
                    .transition_creation_admission(self.pid, self.next, self.previous)
            };
            if restored.is_err() {
                #[cfg(test)]
                panic!("creation admission rollback lost exact phase custody");
                #[cfg(not(test))]
                crate::stop::kernel_stop(
                    abi::stop_record::StopClass::Invariant,
                    crate::stop::SchedStopReason::CreationAdmissionPhaseDrop,
                    &[crate::stop::held(
                        crate::stop::held_key::PID,
                        u64::from(self.pid),
                    )],
                );
            }
        }
    }

    /// Every destination is closed to execution and prepared mutation. There
    /// is deliberately no COMMITTED destination on this interface.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum PreparedBootstrapCloseV1 {
        Commit,
        Abort,
        NormalizeForQuarantine,
    }

    impl PreparedBootstrapCloseV1 {
        fn phase(self) -> u8 {
            match self {
                Self::Commit => abi::proc::ENV_CREATION_PHASE_COMMITTING,
                Self::Abort => abi::proc::ENV_CREATION_PHASE_ABORTING,
                Self::NormalizeForQuarantine => abi::proc::ENV_CREATION_PHASE_CREATING,
            }
        }
    }

    fn validate_delivered_bootstrap_pid(pid: u32) -> Result<(), ExecutionRetirementErrorV1> {
        if pid == 0 || pid as usize >= abi::proc::PID_RESERVED_SERVICE_BOUND_V1 {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        Ok(())
    }

    /// Low-level phase mechanism only. Production callers must retain the
    /// EndpointBound run-admission seal; this is not a scalar scheduling API.
    pub(crate) fn begin_endpoint_initial_queue_pending_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> Result<CreationAdmissionPhaseTransitionV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        CreationAdmissionPhaseTransitionV1::transition(coordinator, pid, SEALED, PREPARED)
    }

    /// Production wraps this mechanism in the held Core-Published/actual
    /// queue suffix. A failed transition does not grant execution permission.
    pub(crate) fn open_endpoint_initial_queue_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> Result<(), ExecutionRetirementErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        CreationAdmissionPhaseTransitionV1::transition(
            coordinator,
            pid,
            PREPARED,
            abi::proc::ENV_CREATION_PHASE_COMMITTED,
        )?
        .commit();
        // Opening cannot escape in a reversible Drop owner: another
        // introduction may start immediately after this publication.
        Ok(())
    }

    /// Closing a pending EndpointBound drains resource mutations and never
    /// opens execution. Production retains exact release-writer authority.
    pub(crate) fn close_endpoint_initial_queue_pending_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> Result<CreationAdmissionPhaseTransitionV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        CreationAdmissionPhaseTransitionV1::close(coordinator, pid, PREPARED, CLOSED)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Exact phase mechanism for an already-running image. Production must
    /// also retain its actual predecessor/root custody; this guard supplies
    /// only the quiescent creation-admission mirror and restores it on Drop.
    pub(crate) fn close_committed_image_replacement_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> Result<
        (
            CreationAdmissionPhaseTransitionV1<'_, SLOTS>,
            CreationAdmissionQuiescenceObservationV1,
        ),
        CreationAdmissionTransitionRejectionV1,
    > {
        CreationAdmissionPhaseTransitionV1::close_observed(
            coordinator,
            pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTED,
            CLOSED,
        )
    }

    pub(crate) fn begin_delivered_bootstrap_prepared_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> Result<CreationAdmissionPhaseTransitionV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        validate_delivered_bootstrap_pid(pid)?;
        CreationAdmissionPhaseTransitionV1::transition(
            coordinator,
            pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            PREPARED,
        )
    }

    pub(crate) fn close_delivered_bootstrap_prepared_phase_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
        destination: PreparedBootstrapCloseV1,
    ) -> Result<CreationAdmissionPhaseTransitionV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        validate_delivered_bootstrap_pid(pid)?;
        CreationAdmissionPhaseTransitionV1::close(coordinator, pid, PREPARED, destination.phase())
    }

    pub(crate) fn delivered_bootstrap_prepared_phase_is_exact_v1<const SLOTS: usize>(
        coordinator: &ExecutionSetRetirementV1<SLOTS>,
        pid: u32,
    ) -> bool {
        validate_delivered_bootstrap_pid(pid).is_ok()
            && coordinator.creation_admission_snapshot(pid) == Ok((pid, PREPARED))
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) use transitions::close_committed_image_replacement_phase_v1;
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) use transitions::{
    CreationAdmissionPhaseTransitionV1, PreparedBootstrapCloseV1,
    begin_delivered_bootstrap_prepared_phase_v1, begin_endpoint_initial_queue_pending_phase_v1,
    close_delivered_bootstrap_prepared_phase_v1, close_endpoint_initial_queue_pending_phase_v1,
    delivered_bootstrap_prepared_phase_is_exact_v1, open_endpoint_initial_queue_phase_v1,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sched::execution_retirement_core::ExecutionSetRetirementV1;

    const COMMITTED: u8 = abi::proc::ENV_CREATION_PHASE_COMMITTED;
    const CREATING: u8 = abi::proc::ENV_CREATION_PHASE_CREATING;
    const PREPARED: u8 = EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1;

    #[test]
    fn image_replacement_close_follows_actual_creating_to_committed_transition() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let pid = 0x1006;
        let closed = EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1;
        coordinator
            .reserve_creation_admission(pid, CREATING)
            .unwrap();
        assert!(close_committed_image_replacement_phase_v1(&coordinator, pid).is_err());
        coordinator
            .transition_creation_admission(pid, CREATING, COMMITTED)
            .unwrap();
        // The former production path compared the old CREATING history,
        // which cannot acquire the current mirror after runnable publication.
        assert!(
            coordinator
                .transition_creation_admission_if_quiescent(pid, CREATING, closed)
                .is_err()
        );
        let introduction = coordinator
            .begin_introduction_for_creation_phase(pid, COMMITTED)
            .unwrap();
        assert!(close_committed_image_replacement_phase_v1(&coordinator, pid).is_err());
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, COMMITTED))
        );
        assert_eq!(coordinator.active_introduction_count(pid), Ok(1));
        drop(introduction);
        for phase in [
            CREATING,
            abi::proc::ENV_CREATION_PHASE_COMMITTING,
            abi::proc::ENV_CREATION_PHASE_POISONED,
            closed,
            EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1,
            PREPARED,
        ] {
            coordinator
                .transition_creation_admission(pid, COMMITTED, phase)
                .unwrap();
            assert!(close_committed_image_replacement_phase_v1(&coordinator, pid).is_err());
            assert_eq!(
                coordinator.creation_admission_snapshot(pid),
                Ok((pid, phase))
            );
            coordinator
                .transition_creation_admission(pid, phase, COMMITTED)
                .unwrap();
        }
        assert!(close_committed_image_replacement_phase_v1(&coordinator, pid + 0x1000).is_err());
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, COMMITTED))
        );
        {
            let (writer, observation) =
                close_committed_image_replacement_phase_v1(&coordinator, pid).unwrap();
            assert_eq!(observation.active_count, 0);
            assert_eq!(
                observation.acquisition.observed,
                observation.acquisition.expected
            );
            assert!(writer.matches_image_replacement_close_exact(pid));
            assert!(!writer.matches_image_replacement_close_exact(pid + 0x1000));
            assert!(
                coordinator
                    .begin_introduction_for_creation_phase(pid, COMMITTED)
                    .is_err()
            );
            assert_eq!(
                coordinator.creation_admission_snapshot(pid),
                Ok((pid, closed))
            );
        }
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, COMMITTED))
        );
        let introduction = coordinator
            .begin_introduction_for_creation_phase(pid, COMMITTED)
            .unwrap();
        drop(introduction);
    }

    #[test]
    fn endpoint_initial_pending_keeps_resource_prefix_but_rejects_execution_until_opened() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let pid = 0x1007;
        coordinator
            .reserve_creation_admission(pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1)
            .unwrap();
        begin_endpoint_initial_queue_pending_phase_v1(&coordinator, pid)
            .unwrap()
            .commit();
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, PREPARED))
        );
        assert!(
            coordinator
                .begin_introduction_for_creation_phase(pid, COMMITTED)
                .is_err()
        );
        assert_eq!(coordinator.active_introduction_count(pid), Ok(0));
        let mutation = coordinator
            .begin_mutation_for_creation_phases(pid, COMMITTED, PREPARED)
            .unwrap();
        assert_eq!(coordinator.active_introduction_count(pid), Ok(1));
        drop(mutation);
        open_endpoint_initial_queue_phase_v1(&coordinator, pid).unwrap();
        let introduced = coordinator
            .begin_introduction_for_creation_phase(pid, COMMITTED)
            .unwrap();
        assert_eq!(coordinator.active_introduction_count(pid), Ok(1));
        drop(introduced);
        assert!(open_endpoint_initial_queue_phase_v1(&coordinator, pid).is_err());
    }

    #[test]
    fn endpoint_phase_mechanism_rejects_alias_reserved_unsealed_and_duplicate() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let pid = 0x1007;
        coordinator
            .reserve_creation_admission(pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1)
            .unwrap();
        for wrong in [0, 2, 7, 0x2007, 0x8000_1007] {
            assert!(begin_endpoint_initial_queue_pending_phase_v1(&coordinator, wrong).is_err());
            assert!(open_endpoint_initial_queue_phase_v1(&coordinator, wrong).is_err());
            assert_eq!(
                coordinator.creation_admission_snapshot(pid),
                Ok((pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1))
            );
        }
        assert!(open_endpoint_initial_queue_phase_v1(&coordinator, pid).is_err());
        let pending = begin_endpoint_initial_queue_pending_phase_v1(&coordinator, pid).unwrap();
        assert!(begin_endpoint_initial_queue_pending_phase_v1(&coordinator, pid).is_err());
        drop(pending);
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1))
        );
        begin_endpoint_initial_queue_pending_phase_v1(&coordinator, pid)
            .unwrap()
            .commit();
        assert!(begin_delivered_bootstrap_prepared_phase_v1(&coordinator, pid).is_err());
        assert!(!delivered_bootstrap_prepared_phase_is_exact_v1(
            &coordinator,
            pid
        ));
    }

    #[test]
    fn endpoint_pending_retirement_drains_restores_pending_on_abort_and_clears_exactly() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let pid = 0x1007;
        coordinator
            .reserve_creation_admission(pid, EXECUTION_RUN_ADMISSION_SEALED_PHASE_V1)
            .unwrap();
        begin_endpoint_initial_queue_pending_phase_v1(&coordinator, pid)
            .unwrap()
            .commit();
        for wrong in [2, 0x2007] {
            assert!(close_endpoint_initial_queue_pending_phase_v1(&coordinator, wrong).is_err());
            assert_eq!(
                coordinator.creation_admission_snapshot(pid),
                Ok((pid, PREPARED))
            );
        }
        let mutation = coordinator
            .begin_mutation_for_creation_phases(pid, COMMITTED, PREPARED)
            .unwrap();
        assert!(close_endpoint_initial_queue_pending_phase_v1(&coordinator, pid).is_err());
        drop(mutation);
        let closing = close_endpoint_initial_queue_pending_phase_v1(&coordinator, pid).unwrap();
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1))
        );
        assert!(
            coordinator
                .begin_introduction_for_creation_phase(pid, COMMITTED)
                .is_err()
        );
        assert!(
            coordinator
                .begin_mutation_for_creation_phases(pid, COMMITTED, PREPARED)
                .is_err()
        );
        drop(closing);
        assert_eq!(
            coordinator.creation_admission_snapshot(pid),
            Ok((pid, PREPARED))
        );
        assert!(
            coordinator
                .begin_introduction_for_creation_phase(pid, COMMITTED)
                .is_err()
        );
        close_endpoint_initial_queue_pending_phase_v1(&coordinator, pid)
            .unwrap()
            .commit();
        assert!(
            coordinator
                .clear_creation_admission(0x2007, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
                .is_err()
        );
        coordinator
            .clear_creation_admission(pid, EXECUTION_CREATION_ADMISSION_CLOSED_PHASE_V1)
            .unwrap();
        assert_eq!(coordinator.creation_admission_snapshot(pid), Ok((0, 0)));
    }

    fn prepared(coordinator: &ExecutionSetRetirementV1<8>, pid: u32) {
        coordinator
            .reserve_creation_admission(pid, CREATING)
            .unwrap();
        begin_delivered_bootstrap_prepared_phase_v1(coordinator, pid)
            .unwrap()
            .commit();
    }

    #[test]
    fn prepared_bootstrap_admits_mutation_but_never_execution() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        coordinator.reserve_creation_admission(2, CREATING).unwrap();
        {
            let _transition: CreationAdmissionPhaseTransitionV1<'_, 8> =
                begin_delivered_bootstrap_prepared_phase_v1(&coordinator, 2).unwrap();
            assert!(delivered_bootstrap_prepared_phase_is_exact_v1(
                &coordinator,
                2
            ));
            assert!(
                coordinator
                    .begin_introduction_for_creation_phase(2, COMMITTED)
                    .is_err()
            );
            assert!(
                coordinator
                    .begin_mutation_for_creation_phases(2, COMMITTED, PREPARED)
                    .is_ok()
            );
        }
        assert_eq!(
            coordinator.creation_admission_snapshot(2),
            Ok((2, CREATING))
        );
        assert!(
            coordinator
                .begin_mutation_for_creation_phases(2, COMMITTED, PREPARED)
                .is_err()
        );
        begin_delivered_bootstrap_prepared_phase_v1(&coordinator, 2)
            .unwrap()
            .commit();
        assert!(begin_delivered_bootstrap_prepared_phase_v1(&coordinator, 2).is_err());
        for invalid in [0, 6, (1 << abi::proc::PID_INDEX_BITS_V1) | 2] {
            assert!(begin_delivered_bootstrap_prepared_phase_v1(&coordinator, invalid).is_err());
            assert!(!delivered_bootstrap_prepared_phase_is_exact_v1(
                &coordinator,
                invalid
            ));
        }
    }

    #[test]
    fn every_prepared_close_drains_mutation_and_rolls_back_failed_proc_work() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        prepared(&coordinator, 2);
        for destination in [
            PreparedBootstrapCloseV1::Commit,
            PreparedBootstrapCloseV1::Abort,
            PreparedBootstrapCloseV1::NormalizeForQuarantine,
        ] {
            let mutation = coordinator
                .begin_mutation_for_creation_phases(2, COMMITTED, PREPARED)
                .unwrap();
            assert!(
                close_delivered_bootstrap_prepared_phase_v1(&coordinator, 2, destination).is_err()
            );
            assert!(delivered_bootstrap_prepared_phase_is_exact_v1(
                &coordinator,
                2
            ));
            assert_eq!(coordinator.active_introduction_count(2), Ok(1));
            drop(mutation);
            let close =
                close_delivered_bootstrap_prepared_phase_v1(&coordinator, 2, destination).unwrap();
            assert!(close.matches_prepared_close_exact(2, destination));
            assert!(!close.matches_prepared_close_exact(3, destination));
            assert!(
                coordinator
                    .begin_mutation_for_creation_phases(2, COMMITTED, PREPARED)
                    .is_err()
            );
            assert!(
                coordinator
                    .begin_introduction_for_creation_phase(2, COMMITTED)
                    .is_err()
            );
            drop(close);
            assert!(delivered_bootstrap_prepared_phase_is_exact_v1(
                &coordinator,
                2
            ));
        }
    }

    #[test]
    fn preparation_rollback_cannot_hide_an_admitted_mutation() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        coordinator.reserve_creation_admission(2, CREATING).unwrap();
        let preparing = begin_delivered_bootstrap_prepared_phase_v1(&coordinator, 2).unwrap();
        let mutation = coordinator
            .begin_mutation_for_creation_phases(2, COMMITTED, PREPARED)
            .unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(preparing)));
        assert!(result.is_err());
        assert!(delivered_bootstrap_prepared_phase_is_exact_v1(
            &coordinator,
            2
        ));
        assert_eq!(coordinator.active_introduction_count(2), Ok(1));
        drop(mutation);
    }
}
