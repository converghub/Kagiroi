pub mod sched_reservation_pool_v1 {
    use abi::sched::{
        RESERVATION_STATS_VERSION_V1, RESERVATION_VERSION_V1, SCHED_RES_FLAG_ALLOW_BURST,
        SCHED_RES_FLAG_BEST_EFFORT, SCHED_RES_FLAG_HARD_RT, SchedReservationStatsV1,
        SchedReservationV1,
    };
    use libos_common::cap::Capability;

    const EMPTY_SPEC: SchedReservationV1 = SchedReservationV1 {
        version: 0,
        flags: 0,
        period_ns: 0,
        budget_ns: 0,
        deadline_ns: 0,
        core_mask: 0,
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SchedReservationPoolSlotStateV1 {
        Vacant,
        Creating,
        Retained,
        Quarantined,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SchedReservationQuarantineReasonV1 {
        CapabilityEmpty,
        StatsUnavailable,
        StatsProfileMismatch,
        OperationEpochExhausted,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SchedReservationSpecErrorV1 {
        WrongVersion,
        UnknownFlags,
        ConflictingPolicyFlags,
        PeriodIsZero,
        BudgetIsZero,
        BudgetExceedsPeriod,
        DeadlineBeforeBudget,
        DeadlineExceedsPeriod,
        CoreMaskIsZero,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SchedReservationAttachOutcomeV1 {
        Attached,
        Busy,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SchedReservationPoolSourceV1 {
        ReusedRetained,
        Created,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SchedReservationPoolReceiptV1 {
        pub slot_index: usize,
        pub source: SchedReservationPoolSourceV1,
        pub canonical_spec: SchedReservationV1,
        pub capability: Capability,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SchedReservationPoolSlotSnapshotV1 {
        pub state: SchedReservationPoolSlotStateV1,
        pub canonical_spec: Option<SchedReservationV1>,
        pub capability: Option<Capability>,
        pub operation_in_flight: bool,
        pub quarantine_reason: Option<SchedReservationQuarantineReasonV1>,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct SchedReservationPoolStateCountsV1 {
        pub vacant: usize,
        pub creating: usize,
        pub retained: usize,
        pub quarantined: usize,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum SchedReservationPoolErrorV1<CreateError, AttachError> {
        InvalidPid,
        InvalidSpec(SchedReservationSpecErrorV1),
        PoolFull {
            capacity: usize,
            state: SchedReservationPoolStateCountsV1,
        },
        AllMatchingReservationsBusy {
            attempted: usize,
        },
        MatchingReservationsInFlight {
            in_flight: usize,
        },
        OperationEpochExhausted {
            slot_index: usize,
        },
        CreateFailed(CreateError),
        CreatedCapabilityQuarantined {
            slot_index: usize,
            reason: SchedReservationQuarantineReasonV1,
        },
        CreatedReservationBusy {
            slot_index: usize,
        },
        AttachFailed {
            slot_index: usize,
            source: SchedReservationPoolSourceV1,
            error: AttachError,
        },
        InternalStateInvalid {
            slot_index: usize,
        },
    }

    /// Hooks keep the pool policy independent from syscall transport. The
    /// production integration supplies exact Kernel create/stats/attach calls;
    /// host tests supply deterministic fakes.
    pub trait SchedReservationPoolHooksV1 {
        type CreateError;
        type StatsError;
        type AttachError;

        fn create(
            &self,
            canonical_spec: &SchedReservationV1,
        ) -> Result<Capability, Self::CreateError>;

        fn stats(
            &self,
            capability: &Capability,
        ) -> Result<SchedReservationStatsV1, Self::StatsError>;

        fn attach(
            &self,
            capability: &Capability,
            pid: u32,
        ) -> Result<SchedReservationAttachOutcomeV1, Self::AttachError>;
    }

    #[derive(Clone, Copy)]
    struct SchedReservationPoolSlotV1 {
        state: SchedReservationPoolSlotStateV1,
        canonical_spec: SchedReservationV1,
        capability: Capability,
        operation_epoch: u64,
        operation_in_flight: bool,
        quarantine_reason: Option<SchedReservationQuarantineReasonV1>,
    }

    impl SchedReservationPoolSlotV1 {
        const fn vacant() -> Self {
            Self {
                state: SchedReservationPoolSlotStateV1::Vacant,
                canonical_spec: EMPTY_SPEC,
                capability: Capability::empty(),
                operation_epoch: 0,
                operation_in_flight: false,
                quarantine_reason: None,
            }
        }

        fn snapshot(self) -> SchedReservationPoolSlotSnapshotV1 {
            let has_spec = self.state != SchedReservationPoolSlotStateV1::Vacant;
            let has_capability = matches!(
                self.state,
                SchedReservationPoolSlotStateV1::Retained
                    | SchedReservationPoolSlotStateV1::Quarantined
            );
            SchedReservationPoolSlotSnapshotV1 {
                state: self.state,
                canonical_spec: has_spec.then_some(self.canonical_spec),
                capability: has_capability.then_some(self.capability),
                operation_in_flight: self.operation_in_flight,
                quarantine_reason: self.quarantine_reason,
            }
        }

        fn advance_operation_epoch(&mut self) -> Option<u64> {
            let next = self.operation_epoch.checked_add(1)?;
            self.operation_epoch = next;
            Some(next)
        }
    }

    struct SchedReservationPoolInnerV1<const CAPACITY: usize> {
        slots: [SchedReservationPoolSlotV1; CAPACITY],
    }

    impl<const CAPACITY: usize> SchedReservationPoolInnerV1<CAPACITY> {
        const fn new() -> Self {
            Self {
                slots: [SchedReservationPoolSlotV1::vacant(); CAPACITY],
            }
        }

        fn state_counts(&self) -> SchedReservationPoolStateCountsV1 {
            let mut counts = SchedReservationPoolStateCountsV1 {
                vacant: 0,
                creating: 0,
                retained: 0,
                quarantined: 0,
            };
            for slot in &self.slots {
                match slot.state {
                    SchedReservationPoolSlotStateV1::Vacant => counts.vacant += 1,
                    SchedReservationPoolSlotStateV1::Creating => counts.creating += 1,
                    SchedReservationPoolSlotStateV1::Retained => counts.retained += 1,
                    SchedReservationPoolSlotStateV1::Quarantined => counts.quarantined += 1,
                }
            }
            counts
        }
    }

    #[derive(Clone, Copy)]
    struct ClaimedReservationV1 {
        slot_index: usize,
        operation_epoch: u64,
        canonical_spec: SchedReservationV1,
        capability: Capability,
        source: SchedReservationPoolSourceV1,
    }

    #[derive(Clone, Copy)]
    struct CreationReservationV1 {
        slot_index: usize,
        operation_epoch: u64,
        canonical_spec: SchedReservationV1,
    }

    pub struct SchedReservationPoolV1<const CAPACITY: usize> {
        inner: spin::Mutex<SchedReservationPoolInnerV1<CAPACITY>>,
    }

    impl<const CAPACITY: usize> Default for SchedReservationPoolV1<CAPACITY> {
        fn default() -> Self {
            Self::new()
        }
    }

    impl<const CAPACITY: usize> SchedReservationPoolV1<CAPACITY> {
        pub const fn new() -> Self {
            Self {
                inner: spin::Mutex::new(SchedReservationPoolInnerV1::new()),
            }
        }

        pub fn slot_snapshot(
            &self,
            slot_index: usize,
        ) -> Option<SchedReservationPoolSlotSnapshotV1> {
            self.inner
                .lock()
                .slots
                .get(slot_index)
                .copied()
                .map(SchedReservationPoolSlotV1::snapshot)
        }

        pub fn state_counts(&self) -> SchedReservationPoolStateCountsV1 {
            self.inner.lock().state_counts()
        }

        pub fn attach_or_create<H: SchedReservationPoolHooksV1>(
            &self,
            hooks: &H,
            requested_spec: SchedReservationV1,
            pid: u32,
        ) -> Result<
            SchedReservationPoolReceiptV1,
            SchedReservationPoolErrorV1<H::CreateError, H::AttachError>,
        > {
            if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
                return Err(SchedReservationPoolErrorV1::InvalidPid);
            }
            let canonical_spec = canonicalize_sched_reservation_spec_v1(requested_spec)
                .map_err(SchedReservationPoolErrorV1::InvalidSpec)?;
            let mut attempted = [false; CAPACITY];
            let mut busy_attempts = 0usize;

            loop {
                let mut matching_in_flight = 0usize;
                let mut retained_candidate = None;
                let mut creation_reservation = None;
                let state_if_full;

                {
                    let mut inner = self.inner.lock();
                    for (slot_index, slot) in inner.slots.iter_mut().enumerate() {
                        if slot.state != SchedReservationPoolSlotStateV1::Retained
                            || slot.canonical_spec != canonical_spec
                            || attempted[slot_index]
                        {
                            continue;
                        }
                        if slot.operation_in_flight {
                            matching_in_flight += 1;
                            continue;
                        }
                        let Some(operation_epoch) = slot.advance_operation_epoch() else {
                            slot.state = SchedReservationPoolSlotStateV1::Quarantined;
                            slot.operation_in_flight = false;
                            slot.quarantine_reason =
                                Some(SchedReservationQuarantineReasonV1::OperationEpochExhausted);
                            return Err(SchedReservationPoolErrorV1::OperationEpochExhausted {
                                slot_index,
                            });
                        };
                        slot.operation_in_flight = true;
                        retained_candidate = Some(ClaimedReservationV1 {
                            slot_index,
                            operation_epoch,
                            canonical_spec,
                            capability: slot.capability,
                            source: SchedReservationPoolSourceV1::ReusedRetained,
                        });
                        break;
                    }

                    if retained_candidate.is_none() {
                        for (slot_index, slot) in inner.slots.iter_mut().enumerate() {
                            if slot.state != SchedReservationPoolSlotStateV1::Vacant {
                                continue;
                            }
                            let Some(operation_epoch) = slot.advance_operation_epoch() else {
                                return Err(SchedReservationPoolErrorV1::OperationEpochExhausted {
                                    slot_index,
                                });
                            };
                            slot.state = SchedReservationPoolSlotStateV1::Creating;
                            slot.canonical_spec = canonical_spec;
                            slot.capability = Capability::empty();
                            slot.operation_in_flight = true;
                            slot.quarantine_reason = None;
                            creation_reservation = Some(CreationReservationV1 {
                                slot_index,
                                operation_epoch,
                                canonical_spec,
                            });
                            break;
                        }
                    }
                    state_if_full = inner.state_counts();
                }

                if let Some(candidate) = retained_candidate {
                    match self.validate_and_attach(hooks, candidate, pid)? {
                        CandidateAttachDispositionV1::Attached(receipt) => return Ok(receipt),
                        CandidateAttachDispositionV1::Busy => {
                            attempted[candidate.slot_index] = true;
                            busy_attempts += 1;
                            continue;
                        }
                        CandidateAttachDispositionV1::Quarantined => {
                            attempted[candidate.slot_index] = true;
                            continue;
                        }
                    }
                }

                if let Some(reservation) = creation_reservation {
                    let capability = match hooks.create(&reservation.canonical_spec) {
                        Ok(capability) => capability,
                        Err(error) => {
                            self.rollback_creation(reservation);
                            return Err(SchedReservationPoolErrorV1::CreateFailed(error));
                        }
                    };
                    let candidate = self.publish_created_capability(reservation, capability);
                    if !capability_is_nonempty(&candidate.capability) {
                        self.quarantine_candidate(
                            candidate,
                            SchedReservationQuarantineReasonV1::CapabilityEmpty,
                        );
                        return Err(SchedReservationPoolErrorV1::CreatedCapabilityQuarantined {
                            slot_index: candidate.slot_index,
                            reason: SchedReservationQuarantineReasonV1::CapabilityEmpty,
                        });
                    }
                    match self.validate_and_attach(hooks, candidate, pid)? {
                        CandidateAttachDispositionV1::Attached(receipt) => return Ok(receipt),
                        CandidateAttachDispositionV1::Busy => {
                            return Err(SchedReservationPoolErrorV1::CreatedReservationBusy {
                                slot_index: candidate.slot_index,
                            });
                        }
                        CandidateAttachDispositionV1::Quarantined => {
                            let snapshot = self.slot_snapshot(candidate.slot_index).ok_or(
                                SchedReservationPoolErrorV1::InternalStateInvalid {
                                    slot_index: candidate.slot_index,
                                },
                            )?;
                            let reason = snapshot.quarantine_reason.ok_or(
                                SchedReservationPoolErrorV1::InternalStateInvalid {
                                    slot_index: candidate.slot_index,
                                },
                            )?;
                            return Err(
                                SchedReservationPoolErrorV1::CreatedCapabilityQuarantined {
                                    slot_index: candidate.slot_index,
                                    reason,
                                },
                            );
                        }
                    }
                }

                if busy_attempts != 0 {
                    return Err(SchedReservationPoolErrorV1::AllMatchingReservationsBusy {
                        attempted: busy_attempts,
                    });
                }
                if matching_in_flight != 0 {
                    return Err(SchedReservationPoolErrorV1::MatchingReservationsInFlight {
                        in_flight: matching_in_flight,
                    });
                }
                return Err(SchedReservationPoolErrorV1::PoolFull {
                    capacity: CAPACITY,
                    state: state_if_full,
                });
            }
        }

        fn publish_created_capability(
            &self,
            reservation: CreationReservationV1,
            capability: Capability,
        ) -> ClaimedReservationV1 {
            let mut inner = self.inner.lock();
            let slot = &mut inner.slots[reservation.slot_index];
            assert!(
                slot.state == SchedReservationPoolSlotStateV1::Creating
                    && slot.operation_in_flight
                    && slot.operation_epoch == reservation.operation_epoch
                    && slot.canonical_spec == reservation.canonical_spec,
                "scheduler reservation creation ownership lost"
            );
            slot.state = SchedReservationPoolSlotStateV1::Retained;
            slot.capability = capability;
            ClaimedReservationV1 {
                slot_index: reservation.slot_index,
                operation_epoch: reservation.operation_epoch,
                canonical_spec: reservation.canonical_spec,
                capability,
                source: SchedReservationPoolSourceV1::Created,
            }
        }

        fn rollback_creation(&self, reservation: CreationReservationV1) {
            let mut inner = self.inner.lock();
            let slot = &mut inner.slots[reservation.slot_index];
            assert!(
                slot.state == SchedReservationPoolSlotStateV1::Creating
                    && slot.operation_in_flight
                    && slot.operation_epoch == reservation.operation_epoch
                    && slot.canonical_spec == reservation.canonical_spec,
                "scheduler reservation creation rollback ownership lost"
            );
            slot.state = SchedReservationPoolSlotStateV1::Vacant;
            slot.canonical_spec = EMPTY_SPEC;
            slot.capability = Capability::empty();
            slot.operation_in_flight = false;
            slot.quarantine_reason = None;
        }

        fn validate_and_attach<H: SchedReservationPoolHooksV1>(
            &self,
            hooks: &H,
            candidate: ClaimedReservationV1,
            pid: u32,
        ) -> Result<
            CandidateAttachDispositionV1,
            SchedReservationPoolErrorV1<H::CreateError, H::AttachError>,
        > {
            let quarantine_reason = match hooks.stats(&candidate.capability) {
                Ok(stats) if stats_match_canonical_spec(&stats, &candidate.canonical_spec) => None,
                Ok(_) => Some(SchedReservationQuarantineReasonV1::StatsProfileMismatch),
                Err(_) => Some(SchedReservationQuarantineReasonV1::StatsUnavailable),
            };
            if let Some(reason) = quarantine_reason {
                if !self.quarantine_candidate(candidate, reason) {
                    return Err(SchedReservationPoolErrorV1::InternalStateInvalid {
                        slot_index: candidate.slot_index,
                    });
                }
                return Ok(CandidateAttachDispositionV1::Quarantined);
            }

            match hooks.attach(&candidate.capability, pid) {
                Ok(SchedReservationAttachOutcomeV1::Attached) => {
                    if !self.release_candidate(candidate) {
                        return Err(SchedReservationPoolErrorV1::InternalStateInvalid {
                            slot_index: candidate.slot_index,
                        });
                    }
                    Ok(CandidateAttachDispositionV1::Attached(
                        SchedReservationPoolReceiptV1 {
                            slot_index: candidate.slot_index,
                            source: candidate.source,
                            canonical_spec: candidate.canonical_spec,
                            capability: candidate.capability,
                        },
                    ))
                }
                Ok(SchedReservationAttachOutcomeV1::Busy) => {
                    if !self.release_candidate(candidate) {
                        return Err(SchedReservationPoolErrorV1::InternalStateInvalid {
                            slot_index: candidate.slot_index,
                        });
                    }
                    Ok(CandidateAttachDispositionV1::Busy)
                }
                Err(error) => {
                    if !self.release_candidate(candidate) {
                        return Err(SchedReservationPoolErrorV1::InternalStateInvalid {
                            slot_index: candidate.slot_index,
                        });
                    }
                    Err(SchedReservationPoolErrorV1::AttachFailed {
                        slot_index: candidate.slot_index,
                        source: candidate.source,
                        error,
                    })
                }
            }
        }

        fn release_candidate(&self, candidate: ClaimedReservationV1) -> bool {
            let mut inner = self.inner.lock();
            let slot = &mut inner.slots[candidate.slot_index];
            if !slot_matches_candidate(slot, candidate) {
                return false;
            }
            slot.operation_in_flight = false;
            true
        }

        fn quarantine_candidate(
            &self,
            candidate: ClaimedReservationV1,
            reason: SchedReservationQuarantineReasonV1,
        ) -> bool {
            let mut inner = self.inner.lock();
            let slot = &mut inner.slots[candidate.slot_index];
            if !slot_matches_candidate(slot, candidate) {
                return false;
            }
            slot.state = SchedReservationPoolSlotStateV1::Quarantined;
            slot.operation_in_flight = false;
            slot.quarantine_reason = Some(reason);
            true
        }
    }

    enum CandidateAttachDispositionV1 {
        Attached(SchedReservationPoolReceiptV1),
        Busy,
        Quarantined,
    }

    fn slot_matches_candidate(
        slot: &SchedReservationPoolSlotV1,
        candidate: ClaimedReservationV1,
    ) -> bool {
        slot.state == SchedReservationPoolSlotStateV1::Retained
            && slot.operation_in_flight
            && slot.operation_epoch == candidate.operation_epoch
            && slot.canonical_spec == candidate.canonical_spec
            && capability_exact_eq(slot.capability, candidate.capability)
    }

    fn capability_is_nonempty(capability: &Capability) -> bool {
        capability.res_id != 0 || capability.rights != 0 || capability.mac != 0
    }

    fn capability_exact_eq(lhs: Capability, rhs: Capability) -> bool {
        lhs.res_id == rhs.res_id && lhs.rights == rhs.rights && lhs.mac == rhs.mac
    }

    fn stats_match_canonical_spec(
        stats: &SchedReservationStatsV1,
        canonical_spec: &SchedReservationV1,
    ) -> bool {
        stats.version == RESERVATION_STATS_VERSION_V1
            && stats.flags == canonical_spec.flags
            && stats.period_ns == canonical_spec.period_ns
            && stats.budget_ns == canonical_spec.budget_ns
            && stats.deadline_ns == canonical_spec.deadline_ns
            && stats.core_mask == canonical_spec.core_mask
    }

    pub fn canonicalize_sched_reservation_spec_v1(
        mut spec: SchedReservationV1,
    ) -> Result<SchedReservationV1, SchedReservationSpecErrorV1> {
        if spec.version != RESERVATION_VERSION_V1 {
            return Err(SchedReservationSpecErrorV1::WrongVersion);
        }
        let known_flags =
            SCHED_RES_FLAG_HARD_RT | SCHED_RES_FLAG_ALLOW_BURST | SCHED_RES_FLAG_BEST_EFFORT;
        if spec.flags & !known_flags != 0 {
            return Err(SchedReservationSpecErrorV1::UnknownFlags);
        }
        if spec.flags & SCHED_RES_FLAG_HARD_RT != 0 && spec.flags & SCHED_RES_FLAG_BEST_EFFORT != 0
        {
            return Err(SchedReservationSpecErrorV1::ConflictingPolicyFlags);
        }
        if spec.period_ns == 0 {
            return Err(SchedReservationSpecErrorV1::PeriodIsZero);
        }
        if spec.budget_ns == 0 {
            return Err(SchedReservationSpecErrorV1::BudgetIsZero);
        }
        if spec.budget_ns > spec.period_ns {
            return Err(SchedReservationSpecErrorV1::BudgetExceedsPeriod);
        }
        if spec.deadline_ns == 0 {
            spec.deadline_ns = spec.period_ns;
        }
        if spec.deadline_ns < spec.budget_ns {
            return Err(SchedReservationSpecErrorV1::DeadlineBeforeBudget);
        }
        if spec.deadline_ns > spec.period_ns {
            return Err(SchedReservationSpecErrorV1::DeadlineExceedsPeriod);
        }
        if spec.core_mask == 0 {
            return Err(SchedReservationSpecErrorV1::CoreMaskIsZero);
        }
        Ok(spec)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier, Mutex};

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum TestCreateError {
            Injected,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum TestStatsError {
            Missing,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum TestAttachError {
            Injected,
        }

        struct TestHooks {
            next_cap: AtomicU32,
            create_calls: AtomicUsize,
            fail_next_create: AtomicBool,
            invalid_stats_for_cap: AtomicU32,
            busy_cap: AtomicU32,
            busy_pid: AtomicU32,
            attach_error_pid: AtomicU32,
            specs: Mutex<[Option<SchedReservationV1>; 16]>,
        }

        impl TestHooks {
            fn new() -> Self {
                Self {
                    next_cap: AtomicU32::new(1),
                    create_calls: AtomicUsize::new(0),
                    fail_next_create: AtomicBool::new(false),
                    invalid_stats_for_cap: AtomicU32::new(0),
                    busy_cap: AtomicU32::new(0),
                    busy_pid: AtomicU32::new(0),
                    attach_error_pid: AtomicU32::new(0),
                    specs: Mutex::new([None; 16]),
                }
            }

            fn stats_for(spec: SchedReservationV1) -> SchedReservationStatsV1 {
                SchedReservationStatsV1 {
                    version: RESERVATION_STATS_VERSION_V1,
                    flags: spec.flags,
                    period_ns: spec.period_ns,
                    budget_ns: spec.budget_ns,
                    deadline_ns: spec.deadline_ns,
                    core_mask: spec.core_mask,
                    run_ns: 0,
                    throttle_count: 0,
                    period_count: 0,
                    deadline_miss_count: 0,
                }
            }
        }

        impl SchedReservationPoolHooksV1 for TestHooks {
            type CreateError = TestCreateError;
            type StatsError = TestStatsError;
            type AttachError = TestAttachError;

            fn create(
                &self,
                canonical_spec: &SchedReservationV1,
            ) -> Result<Capability, Self::CreateError> {
                self.create_calls.fetch_add(1, Ordering::SeqCst);
                if self.fail_next_create.swap(false, Ordering::SeqCst) {
                    return Err(TestCreateError::Injected);
                }
                let id = self.next_cap.fetch_add(1, Ordering::SeqCst);
                self.specs.lock().unwrap()[id as usize] = Some(*canonical_spec);
                Ok(Capability {
                    res_id: 0xB000_0000 | id,
                    rights: 0x43,
                    mac: u64::from(id) + 0x1000,
                })
            }

            fn stats(
                &self,
                capability: &Capability,
            ) -> Result<SchedReservationStatsV1, Self::StatsError> {
                let id = capability.res_id & 0x0FFF_FFFF;
                let spec =
                    self.specs.lock().unwrap()[id as usize].ok_or(TestStatsError::Missing)?;
                let mut stats = Self::stats_for(spec);
                if self.invalid_stats_for_cap.load(Ordering::SeqCst) == id {
                    stats.version = 0;
                }
                Ok(stats)
            }

            fn attach(
                &self,
                capability: &Capability,
                pid: u32,
            ) -> Result<SchedReservationAttachOutcomeV1, Self::AttachError> {
                if self.attach_error_pid.load(Ordering::SeqCst) == pid {
                    return Err(TestAttachError::Injected);
                }
                let id = capability.res_id & 0x0FFF_FFFF;
                if self.busy_cap.load(Ordering::SeqCst) == id
                    && self.busy_pid.load(Ordering::SeqCst) == pid
                {
                    return Ok(SchedReservationAttachOutcomeV1::Busy);
                }
                Ok(SchedReservationAttachOutcomeV1::Attached)
            }
        }

        fn spec(core_mask: u64) -> SchedReservationV1 {
            SchedReservationV1 {
                version: RESERVATION_VERSION_V1,
                flags: SCHED_RES_FLAG_BEST_EFFORT,
                period_ns: 20_000_000,
                budget_ns: 2_000_000,
                deadline_ns: 0,
                core_mask,
            }
        }

        const PID_A: u32 =
            (1 << abi::proc::PID_INDEX_BITS_V1) | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
        const PID_B: u32 = (2 << abi::proc::PID_INDEX_BITS_V1)
            | (abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 + 1);

        #[test]
        fn attach_rejects_noncanonical_or_generation_ambiguous_pid() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            for invalid_pid in [
                0,
                abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32,
                (1 << abi::proc::PID_INDEX_BITS_V1)
                    | libos_common::spawn_policy::DISPLAYOS_PID,
                abi::proc::PID_VALUE_MASK_V1 + 1,
            ] {
                assert_eq!(
                    pool.attach_or_create(&hooks, spec(1), invalid_pid),
                    Err(SchedReservationPoolErrorV1::InvalidPid),
                );
            }
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 0);
            assert_eq!(pool.state_counts().vacant, 1);
        }

        #[test]
        fn exact_profile_reuses_one_retained_capability() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();

            let first = pool.attach_or_create(&hooks, spec(1), PID_A).unwrap();
            let second = pool.attach_or_create(&hooks, spec(1), PID_B).unwrap();

            assert_eq!(first.source, SchedReservationPoolSourceV1::Created);
            assert_eq!(second.source, SchedReservationPoolSourceV1::ReusedRetained);
            assert_eq!(first.slot_index, second.slot_index);
            assert!(capability_exact_eq(first.capability, second.capability));
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn busy_retained_candidate_falls_back_to_a_new_bounded_slot() {
            let pool = SchedReservationPoolV1::<2>::new();
            let hooks = TestHooks::new();
            let first = pool.attach_or_create(&hooks, spec(1), PID_A).unwrap();
            hooks
                .busy_cap
                .store(first.capability.res_id & 0x0FFF_FFFF, Ordering::SeqCst);
            hooks.busy_pid.store(PID_B, Ordering::SeqCst);

            let second = pool.attach_or_create(&hooks, spec(1), PID_B).unwrap();

            assert_eq!(second.source, SchedReservationPoolSourceV1::Created);
            assert_ne!(first.slot_index, second.slot_index);
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 2);
        }

        #[test]
        fn all_busy_full_pool_returns_typed_error_without_creating() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            let first = pool.attach_or_create(&hooks, spec(1), PID_A).unwrap();
            hooks
                .busy_cap
                .store(first.capability.res_id & 0x0FFF_FFFF, Ordering::SeqCst);
            hooks.busy_pid.store(PID_B, Ordering::SeqCst);

            let error = pool.attach_or_create(&hooks, spec(1), PID_B).unwrap_err();

            assert_eq!(
                error,
                SchedReservationPoolErrorV1::AllMatchingReservationsBusy { attempted: 1 }
            );
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn full_pool_returns_typed_error_without_creating() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            pool.attach_or_create(&hooks, spec(1), PID_A).unwrap();

            let error = pool.attach_or_create(&hooks, spec(2), PID_B).unwrap_err();

            assert!(matches!(
                error,
                SchedReservationPoolErrorV1::PoolFull { capacity: 1, .. }
            ));
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn creation_failure_rolls_the_reserved_slot_back_to_vacant() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            hooks.fail_next_create.store(true, Ordering::SeqCst);

            assert_eq!(
                pool.attach_or_create(&hooks, spec(1), PID_A),
                Err(SchedReservationPoolErrorV1::CreateFailed(
                    TestCreateError::Injected
                ))
            );
            assert_eq!(
                pool.slot_snapshot(0).unwrap().state,
                SchedReservationPoolSlotStateV1::Vacant
            );
            assert!(pool.attach_or_create(&hooks, spec(1), PID_B).is_ok());
        }

        #[test]
        fn invalid_created_capability_is_quarantined_and_retained() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            hooks.invalid_stats_for_cap.store(1, Ordering::SeqCst);

            let error = pool.attach_or_create(&hooks, spec(1), PID_A).unwrap_err();
            assert_eq!(
                error,
                SchedReservationPoolErrorV1::CreatedCapabilityQuarantined {
                    slot_index: 0,
                    reason: SchedReservationQuarantineReasonV1::StatsProfileMismatch,
                }
            );
            let snapshot = pool.slot_snapshot(0).unwrap();
            assert_eq!(snapshot.state, SchedReservationPoolSlotStateV1::Quarantined);
            let retained_res_id = snapshot.capability.unwrap().res_id;
            assert_eq!(retained_res_id, 0xB000_0001);
        }

        struct ConcurrentHooks {
            barrier: Barrier,
            next_cap: AtomicU32,
            create_calls: AtomicUsize,
            canonical_spec: SchedReservationV1,
        }

        impl SchedReservationPoolHooksV1 for ConcurrentHooks {
            type CreateError = TestCreateError;
            type StatsError = TestStatsError;
            type AttachError = TestAttachError;

            fn create(
                &self,
                _canonical_spec: &SchedReservationV1,
            ) -> Result<Capability, Self::CreateError> {
                self.create_calls.fetch_add(1, Ordering::SeqCst);
                self.barrier.wait();
                let id = self.next_cap.fetch_add(1, Ordering::SeqCst);
                Ok(Capability {
                    res_id: 0xB000_0000 | id,
                    rights: 0x43,
                    mac: u64::from(id) + 0x1000,
                })
            }

            fn stats(
                &self,
                _capability: &Capability,
            ) -> Result<SchedReservationStatsV1, Self::StatsError> {
                Ok(TestHooks::stats_for(self.canonical_spec))
            }

            fn attach(
                &self,
                _capability: &Capability,
                _pid: u32,
            ) -> Result<SchedReservationAttachOutcomeV1, Self::AttachError> {
                Ok(SchedReservationAttachOutcomeV1::Attached)
            }
        }

        #[test]
        fn concurrent_creation_reserves_distinct_slots_and_sources() {
            let canonical_spec = canonicalize_sched_reservation_spec_v1(spec(1)).unwrap();
            let pool = Arc::new(SchedReservationPoolV1::<2>::new());
            let hooks = Arc::new(ConcurrentHooks {
                barrier: Barrier::new(2),
                next_cap: AtomicU32::new(1),
                create_calls: AtomicUsize::new(0),
                canonical_spec,
            });

            let first_pool = Arc::clone(&pool);
            let first_hooks = Arc::clone(&hooks);
            let first = std::thread::spawn(move || {
                first_pool.attach_or_create(first_hooks.as_ref(), spec(1), PID_A)
            });
            let second_pool = Arc::clone(&pool);
            let second_hooks = Arc::clone(&hooks);
            let second = std::thread::spawn(move || {
                second_pool.attach_or_create(second_hooks.as_ref(), spec(1), PID_B)
            });

            let first = first.join().unwrap().unwrap();
            let second = second.join().unwrap().unwrap();
            assert_eq!(first.source, SchedReservationPoolSourceV1::Created);
            assert_eq!(second.source, SchedReservationPoolSourceV1::Created);
            assert_ne!(first.slot_index, second.slot_index);
            assert!(!capability_exact_eq(first.capability, second.capability));
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 2);
            assert_eq!(pool.state_counts().retained, 2);
        }

        #[test]
        fn attach_failure_keeps_created_capability_for_exact_reuse() {
            let pool = SchedReservationPoolV1::<1>::new();
            let hooks = TestHooks::new();
            hooks.attach_error_pid.store(PID_A, Ordering::SeqCst);

            let error = pool.attach_or_create(&hooks, spec(1), PID_A).unwrap_err();
            let retained_capability = match error {
                SchedReservationPoolErrorV1::AttachFailed {
                    slot_index: 0,
                    source: SchedReservationPoolSourceV1::Created,
                    error: TestAttachError::Injected,
                } => pool.slot_snapshot(0).unwrap().capability.unwrap(),
                other => panic!("unexpected error: {other:?}"),
            };
            assert_eq!(
                pool.slot_snapshot(0).unwrap().state,
                SchedReservationPoolSlotStateV1::Retained
            );

            hooks.attach_error_pid.store(0, Ordering::SeqCst);
            let reused = pool.attach_or_create(&hooks, spec(1), PID_B).unwrap();
            assert_eq!(reused.source, SchedReservationPoolSourceV1::ReusedRetained);
            assert!(capability_exact_eq(reused.capability, retained_capability));
            assert_eq!(hooks.create_calls.load(Ordering::SeqCst), 1);
        }
    }
}
