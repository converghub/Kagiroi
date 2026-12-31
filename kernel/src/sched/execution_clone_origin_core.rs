//! A4.2 clone origin state core
//! (`docs/plans/linux-process-lifecycle-transport-v1.md` section 7.2).
//!
//! A clone is captured at the parent's trapped syscall and resolved exactly
//! once. This core keeps only the copyable facts that bind the parked parent
//! to that one result: the reserved closed child, the captured user-context
//! revision and origin address facts, and the lifecycle slot carrying the
//! offer. It interprets no Linux flag, owns no PID or address-space custody,
//! and never grants lifecycle transition authority; the architecture glue
//! holds the move-only owners and asks this core whether a step is exact.
//!
//! Capacity equals the lifecycle mailbox: a capture always holds one
//! lifecycle slot, so no more captures can be in flight. At most one capture
//! exists per parent PID slot.

#[cfg(any(test, kagiroi_linux_personality_active))]
pub const EXECUTION_CLONE_ORIGIN_CAPACITY_V1: usize = 64;

#[cfg(any(test, kagiroi_linux_personality_active))]
pub type ProductionExecutionCloneOriginCoreV1 =
    ExecutionCloneOriginCoreV1<EXECUTION_CLONE_ORIGIN_CAPACITY_V1>;

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneOriginErrorV1 {
    InvalidCapture,
    ParentBusy,
    CapacityExhausted,
    UnknownCapture,
    WrongIdentity,
    ReorderedTransition,
}

/// Facts the Kernel captured at the parent's trap, before any endpoint saw
/// the clone. `parent_context_revision` is the revision of the parent's
/// saved user context: the child is seeded only from that exact frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionCloneCaptureV1 {
    pub parent_pid: u32,
    pub child_pid: u32,
    pub parent_context_revision: u64,
    pub parent_root: u64,
    pub parent_address_space_incarnation: u64,
    pub parent_address_revision: u64,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// What the parked parent observes when the capture resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneParentResumeV1 {
    /// Admitted; the parent returns the plan's child TID.
    ChildTid(u32),
    /// Rejected or invalidated before admission; the parent returns this
    /// negative Linux errno and no runnable child exists.
    Errno(i32),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneOriginPhaseV1 {
    /// Offer reserved and published; the parent is parked.
    CapturedClosed,
    /// The Kernel-internal creator consumed the permit and is building the
    /// closed child; no second decision can enter.
    Executing,
    /// Admitted with an explicit vfork wait: the parent stays parked
    /// until the child's exec or exit releases it with the child TID.
    VforkParked,
    /// Resolved; waiting for the parent's single resume delivery.
    Resolved(ExecutionCloneParentResumeV1),
    /// The parent exited while the creator was executing: the execution's
    /// own admission or failure frees the record, with no resume.
    ExecutingOrphaned,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// What a parent's exit did to its capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneParentExitV1 {
    /// The record is freed; the caller releases the capture's custody.
    Retired(ExecutionCloneOriginRecordV1),
    /// The creator is executing and owns the custody; it frees the record
    /// when the execution ends.
    Orphaned,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionCloneOriginRecordV1 {
    pub capture: ExecutionCloneCaptureV1,
    pub lifecycle_slot_index: usize,
    pub lifecycle_slot_generation: u64,
    pub phase: ExecutionCloneOriginPhaseV1,
    vfork_child_tid: u32,
    vfork_child_announced: bool,
    child_completion_seen: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub struct ExecutionCloneOriginCoreV1<const CAPACITY: usize> {
    records: [Option<ExecutionCloneOriginRecordV1>; CAPACITY],
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<const CAPACITY: usize> Default for ExecutionCloneOriginCoreV1<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<const CAPACITY: usize> ExecutionCloneOriginCoreV1<CAPACITY> {
    pub const fn new() -> Self {
        Self {
            records: [None; CAPACITY],
        }
    }

    pub fn record(&self, parent_pid: u32) -> Option<ExecutionCloneOriginRecordV1> {
        self.position(parent_pid)
            .map(|index| self.records[index].unwrap())
    }

    #[cfg(test)]
    pub fn occupied(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.is_some())
            .count()
    }

    /// Whether a capture for this parent could be recorded now: its PID slot
    /// (any generation) holds none and a record is free. The architecture
    /// glue asks this before any capture effect.
    pub fn admits_parent(&self, parent_pid: u32) -> Result<(), ExecutionCloneOriginErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(parent_pid) {
            return Err(ExecutionCloneOriginErrorV1::InvalidCapture);
        }
        let parent_slot = abi::proc::pid_slot_v1(parent_pid);
        if self
            .records
            .iter()
            .flatten()
            .any(|record| abi::proc::pid_slot_v1(record.capture.parent_pid) == parent_slot)
        {
            return Err(ExecutionCloneOriginErrorV1::ParentBusy);
        }
        if self.records.iter().all(Option::is_some) {
            return Err(ExecutionCloneOriginErrorV1::CapacityExhausted);
        }
        Ok(())
    }

    /// Records a capture bound to the lifecycle slot that carries its offer.
    /// A parent PID slot (any generation) holds at most one capture.
    pub fn capture(
        &mut self,
        capture: ExecutionCloneCaptureV1,
        lifecycle_slot_index: usize,
        lifecycle_slot_generation: u64,
    ) -> Result<(), ExecutionCloneOriginErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(capture.parent_pid)
            || !abi::proc::is_dynamic_pid_v1(capture.child_pid)
            || abi::proc::pid_slot_v1(capture.parent_pid)
                == abi::proc::pid_slot_v1(capture.child_pid)
            || capture.parent_context_revision == 0
            || capture.parent_root == 0
            || capture.parent_address_space_incarnation == 0
            || capture.parent_address_revision == 0
            || lifecycle_slot_generation == 0
        {
            return Err(ExecutionCloneOriginErrorV1::InvalidCapture);
        }
        let parent_slot = abi::proc::pid_slot_v1(capture.parent_pid);
        if self.records.iter().flatten().any(|record| {
            abi::proc::pid_slot_v1(record.capture.parent_pid) == parent_slot
                || record.capture.child_pid == capture.child_pid
                || (record.lifecycle_slot_index == lifecycle_slot_index
                    && record.lifecycle_slot_generation == lifecycle_slot_generation)
        }) {
            return Err(ExecutionCloneOriginErrorV1::ParentBusy);
        }
        let free = self
            .records
            .iter()
            .position(Option::is_none)
            .ok_or(ExecutionCloneOriginErrorV1::CapacityExhausted)?;
        self.records[free] = Some(ExecutionCloneOriginRecordV1 {
            capture,
            lifecycle_slot_index,
            lifecycle_slot_generation,
            phase: ExecutionCloneOriginPhaseV1::CapturedClosed,
            vfork_child_tid: 0,
            vfork_child_announced: false,
            child_completion_seen: false,
        });
        Ok(())
    }

    /// The Kernel-internal creator takes the permit for exactly this capture.
    pub fn begin_execution(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
        lifecycle_slot_index: usize,
        lifecycle_slot_generation: u64,
    ) -> Result<ExecutionCloneCaptureV1, ExecutionCloneOriginErrorV1> {
        let record = self.exact_mut(
            parent_pid,
            child_pid,
            lifecycle_slot_index,
            lifecycle_slot_generation,
        )?;
        if record.phase != ExecutionCloneOriginPhaseV1::CapturedClosed {
            return Err(ExecutionCloneOriginErrorV1::ReorderedTransition);
        }
        record.phase = ExecutionCloneOriginPhaseV1::Executing;
        Ok(record.capture)
    }

    /// The child of a vfork is about to run. It can ask for its parent before
    /// the admission that parks the parent, which follows its publication. An
    /// orphaned execution has no parent to find.
    pub fn announce_vfork_child(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
    ) -> Result<(), ExecutionCloneOriginErrorV1> {
        let record = self.exact_parent_child_mut(parent_pid, child_pid)?;
        match record.phase {
            ExecutionCloneOriginPhaseV1::Executing => record.vfork_child_announced = true,
            ExecutionCloneOriginPhaseV1::ExecutingOrphaned => {}
            _ => return Err(ExecutionCloneOriginErrorV1::ReorderedTransition),
        }
        Ok(())
    }

    /// Admission resolves an executing capture: the parent resumes with the
    /// child TID, or stays parked as a vfork parent.
    pub fn admit(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
        child_tid: u32,
        vfork_parent: bool,
    ) -> Result<bool, ExecutionCloneOriginErrorV1> {
        let index = self.exact_parent_child_index(parent_pid, child_pid)?;
        let record = self.records[index].as_mut().unwrap();
        if record.phase == ExecutionCloneOriginPhaseV1::ExecutingOrphaned && child_tid != 0 {
            self.records[index] = None;
            return Ok(false);
        }
        if record.phase != ExecutionCloneOriginPhaseV1::Executing || child_tid == 0 {
            return Err(ExecutionCloneOriginErrorV1::ReorderedTransition);
        }
        let park = vfork_parent && !record.child_completion_seen;
        if park {
            record.phase = ExecutionCloneOriginPhaseV1::VforkParked;
            record.vfork_child_tid = child_tid;
        } else {
            record.phase = ExecutionCloneOriginPhaseV1::Resolved(
                ExecutionCloneParentResumeV1::ChildTid(child_tid),
            );
        }
        Ok(!park)
    }

    /// A reject, an invalidation or an executor failure before admission:
    /// the parent resumes with a negative errno and no runnable child.
    pub fn fail(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
        errno: i32,
    ) -> Result<(), ExecutionCloneOriginErrorV1> {
        let index = self.exact_parent_child_index(parent_pid, child_pid)?;
        let record = self.records[index].as_mut().unwrap();
        if errno < 0 && record.phase == ExecutionCloneOriginPhaseV1::ExecutingOrphaned {
            self.records[index] = None;
            return Ok(());
        }
        if errno >= 0
            || !matches!(
                record.phase,
                ExecutionCloneOriginPhaseV1::CapturedClosed
                    | ExecutionCloneOriginPhaseV1::Executing
            )
        {
            return Err(ExecutionCloneOriginErrorV1::ReorderedTransition);
        }
        record.phase =
            ExecutionCloneOriginPhaseV1::Resolved(ExecutionCloneParentResumeV1::Errno(errno));
        Ok(())
    }

    /// The vfork child's exec or exit releases its parked parent.
    pub fn release_vfork_parent(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
    ) -> Result<(), ExecutionCloneOriginErrorV1> {
        let record = self.exact_parent_child_mut(parent_pid, child_pid)?;
        if record.phase != ExecutionCloneOriginPhaseV1::VforkParked {
            return Err(ExecutionCloneOriginErrorV1::ReorderedTransition);
        }
        record.phase = ExecutionCloneOriginPhaseV1::Resolved(
            ExecutionCloneParentResumeV1::ChildTid(record.vfork_child_tid),
        );
        Ok(())
    }

    /// Delivers the single parent resume and frees the record.
    pub fn take_parent_resume(
        &mut self,
        parent_pid: u32,
    ) -> Result<ExecutionCloneParentResumeV1, ExecutionCloneOriginErrorV1> {
        let index = self
            .position(parent_pid)
            .ok_or(ExecutionCloneOriginErrorV1::UnknownCapture)?;
        let ExecutionCloneOriginPhaseV1::Resolved(resume) = self.records[index].unwrap().phase
        else {
            return Err(ExecutionCloneOriginErrorV1::ReorderedTransition);
        };
        self.records[index] = None;
        Ok(resume)
    }

    /// The parent itself exited: its capture ends without any resume. A
    /// parked capture is freed now; an executing one is orphaned and freed
    /// by the execution's own end.
    pub fn retire_exited_parent(
        &mut self,
        parent_pid: u32,
    ) -> Result<ExecutionCloneParentExitV1, ExecutionCloneOriginErrorV1> {
        let index = self
            .position(parent_pid)
            .ok_or(ExecutionCloneOriginErrorV1::UnknownCapture)?;
        let record = self.records[index].as_mut().unwrap();
        match record.phase {
            ExecutionCloneOriginPhaseV1::Executing => {
                record.phase = ExecutionCloneOriginPhaseV1::ExecutingOrphaned;
                Ok(ExecutionCloneParentExitV1::Orphaned)
            }
            ExecutionCloneOriginPhaseV1::ExecutingOrphaned => {
                Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
            }
            _ => {
                let record = *record;
                self.records[index] = None;
                Ok(ExecutionCloneParentExitV1::Retired(record))
            }
        }
    }

    /// Record a genuine exec/exit completion that beats admission of this
    /// exact child. Only an executing capture can later consume this bit.
    pub fn note_early_child_completion(&mut self, child_pid: u32) {
        if let Some(record) = self.records.iter_mut().flatten().find(|record| {
            record.capture.child_pid == child_pid
                && record.phase == ExecutionCloneOriginPhaseV1::Executing
        }) {
            record.child_completion_seen = true;
        }
    }

    /// The parent that waits for a vfork child, if any: from before the child
    /// runs (`announce_vfork_child`) until its exec or exit.
    pub fn vfork_parent_of(&self, child_pid: u32) -> Option<u32> {
        self.records.iter().flatten().find_map(|record| {
            let waits = match record.phase {
                ExecutionCloneOriginPhaseV1::VforkParked => true,
                ExecutionCloneOriginPhaseV1::Executing => {
                    record.vfork_child_announced && !record.child_completion_seen
                }
                _ => false,
            };
            (waits && record.capture.child_pid == child_pid).then_some(record.capture.parent_pid)
        })
    }

    /// The parent the admission of a vfork child parked, which the child's
    /// exec or exit releases (`release_vfork_parent`). A completion before
    /// that is kept for the admission (`note_early_child_completion`).
    pub fn parked_vfork_parent_of(&self, child_pid: u32) -> Option<u32> {
        self.records.iter().flatten().find_map(|record| {
            (record.phase == ExecutionCloneOriginPhaseV1::VforkParked
                && record.capture.child_pid == child_pid)
                .then_some(record.capture.parent_pid)
        })
    }

    /// Parents of current records, for the architecture glue's exact
    /// liveness check (a PID slot holds at most one record).
    pub fn parents(&self) -> impl Iterator<Item = u32> + '_ {
        self.records
            .iter()
            .flatten()
            .map(|record| record.capture.parent_pid)
    }

    fn position(&self, parent_pid: u32) -> Option<usize> {
        self.records
            .iter()
            .position(|record| record.is_some_and(|record| record.capture.parent_pid == parent_pid))
    }

    fn exact_parent_child_index(
        &self,
        parent_pid: u32,
        child_pid: u32,
    ) -> Result<usize, ExecutionCloneOriginErrorV1> {
        let index = self
            .position(parent_pid)
            .ok_or(ExecutionCloneOriginErrorV1::UnknownCapture)?;
        if self.records[index].unwrap().capture.child_pid != child_pid {
            return Err(ExecutionCloneOriginErrorV1::WrongIdentity);
        }
        Ok(index)
    }

    fn exact_parent_child_mut(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
    ) -> Result<&mut ExecutionCloneOriginRecordV1, ExecutionCloneOriginErrorV1> {
        let index = self.exact_parent_child_index(parent_pid, child_pid)?;
        Ok(self.records[index].as_mut().unwrap())
    }

    fn exact_mut(
        &mut self,
        parent_pid: u32,
        child_pid: u32,
        lifecycle_slot_index: usize,
        lifecycle_slot_generation: u64,
    ) -> Result<&mut ExecutionCloneOriginRecordV1, ExecutionCloneOriginErrorV1> {
        let record = self.exact_parent_child_mut(parent_pid, child_pid)?;
        if record.lifecycle_slot_index != lifecycle_slot_index
            || record.lifecycle_slot_generation != lifecycle_slot_generation
        {
            return Err(ExecutionCloneOriginErrorV1::WrongIdentity);
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Core = ExecutionCloneOriginCoreV1<4>;

    fn pid(slot: u32, generation: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | slot
    }

    fn capture(parent_slot: u32, child_slot: u32) -> ExecutionCloneCaptureV1 {
        ExecutionCloneCaptureV1 {
            parent_pid: pid(parent_slot, 1),
            child_pid: pid(child_slot, 1),
            parent_context_revision: 5,
            parent_root: 0x6b1b_7000,
            parent_address_space_incarnation: 7,
            parent_address_revision: 3,
        }
    }

    #[test]
    fn exec_or_exit_before_private_vfork_admission_resolves_only_its_parent_once() {
        let mut core = ExecutionCloneOriginCoreV1::<2>::new();
        let first = capture(20, 21);
        let second = capture(30, 31);
        core.capture(first, 0, 1).unwrap();
        core.capture(second, 1, 1).unwrap();
        core.begin_execution(first.parent_pid, first.child_pid, 0, 1)
            .unwrap();
        core.begin_execution(second.parent_pid, second.child_pid, 1, 1)
            .unwrap();
        core.note_early_child_completion(first.child_pid);
        assert_eq!(
            core.admit(second.parent_pid, second.child_pid, 31, true),
            Ok(false)
        );
        assert_eq!(
            core.vfork_parent_of(second.child_pid),
            Some(second.parent_pid)
        );
        assert_eq!(
            core.admit(first.parent_pid, first.child_pid, 21, true),
            Ok(true)
        );
        assert_eq!(core.vfork_parent_of(first.child_pid), None);
        assert_eq!(
            core.take_parent_resume(first.parent_pid),
            Ok(ExecutionCloneParentResumeV1::ChildTid(21))
        );
        assert!(core.take_parent_resume(first.parent_pid).is_err());
        core.release_vfork_parent(second.parent_pid, second.child_pid)
            .unwrap();
        assert_eq!(
            core.take_parent_resume(second.parent_pid),
            Ok(ExecutionCloneParentResumeV1::ChildTid(31))
        );
    }

    #[test]
    fn admitted_clone_resolves_once_with_child_tid_and_frees_the_record() {
        let mut core = Core::new();
        let captured = capture(20, 21);
        core.capture(captured, 2, 9).unwrap();
        assert_eq!(
            core.record(captured.parent_pid).unwrap().phase,
            ExecutionCloneOriginPhaseV1::CapturedClosed
        );
        assert_eq!(
            core.take_parent_resume(captured.parent_pid),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.admit(captured.parent_pid, captured.child_pid, 42, false),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.begin_execution(captured.parent_pid, captured.child_pid, 2, 9),
            Ok(captured)
        );
        assert_eq!(
            core.begin_execution(captured.parent_pid, captured.child_pid, 2, 9),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        core.admit(captured.parent_pid, captured.child_pid, 42, false)
            .unwrap();
        assert_eq!(
            core.fail(captured.parent_pid, captured.child_pid, -11),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.take_parent_resume(captured.parent_pid),
            Ok(ExecutionCloneParentResumeV1::ChildTid(42))
        );
        assert_eq!(core.occupied(), 0);
        assert_eq!(
            core.take_parent_resume(captured.parent_pid),
            Err(ExecutionCloneOriginErrorV1::UnknownCapture)
        );
    }

    #[test]
    fn capture_requires_exact_distinct_identity_and_one_capture_per_parent_slot() {
        let mut core = Core::new();
        let mut zero_revision = capture(20, 21);
        zero_revision.parent_context_revision = 0;
        let mut static_parent = capture(20, 21);
        static_parent.parent_pid = 1;
        let mut same_slot = capture(20, 21);
        same_slot.child_pid = pid(20, 2);
        for invalid in [zero_revision, static_parent, same_slot] {
            assert_eq!(
                core.capture(invalid, 0, 1),
                Err(ExecutionCloneOriginErrorV1::InvalidCapture)
            );
        }
        assert_eq!(
            core.capture(capture(20, 21), 0, 0),
            Err(ExecutionCloneOriginErrorV1::InvalidCapture)
        );
        core.capture(capture(20, 21), 0, 1).unwrap();
        let mut reincarnated_parent = capture(20, 22);
        reincarnated_parent.parent_pid = pid(20, 2);
        for (busy, slot) in [
            (capture(20, 23), 1),
            (reincarnated_parent, 1),
            (capture(30, 21), 1),
            (capture(30, 31), 0),
        ] {
            let generation = if slot == 0 { 1 } else { 4 };
            assert_eq!(
                core.capture(busy, slot, generation),
                Err(ExecutionCloneOriginErrorV1::ParentBusy)
            );
        }
        assert_eq!(
            core.admits_parent(pid(20, 2)),
            Err(ExecutionCloneOriginErrorV1::ParentBusy)
        );
        assert_eq!(core.admits_parent(pid(30, 1)), Ok(()));
        core.capture(capture(30, 31), 1, 1).unwrap();
        core.capture(capture(40, 41), 2, 1).unwrap();
        core.capture(capture(50, 51), 3, 1).unwrap();
        assert_eq!(
            core.admits_parent(pid(60, 1)),
            Err(ExecutionCloneOriginErrorV1::CapacityExhausted)
        );
        assert_eq!(
            core.capture(capture(60, 61), 4, 1),
            Err(ExecutionCloneOriginErrorV1::CapacityExhausted)
        );
        assert_eq!(core.occupied(), 4);
    }

    #[test]
    fn wrong_child_or_lifecycle_slot_is_mutation_zero() {
        let mut core = Core::new();
        let captured = capture(20, 21);
        core.capture(captured, 2, 9).unwrap();
        let before = core.record(captured.parent_pid);
        assert_eq!(
            core.begin_execution(captured.parent_pid, pid(22, 1), 2, 9),
            Err(ExecutionCloneOriginErrorV1::WrongIdentity)
        );
        assert_eq!(
            core.begin_execution(captured.parent_pid, captured.child_pid, 3, 9),
            Err(ExecutionCloneOriginErrorV1::WrongIdentity)
        );
        assert_eq!(
            core.begin_execution(captured.parent_pid, captured.child_pid, 2, 10),
            Err(ExecutionCloneOriginErrorV1::WrongIdentity)
        );
        assert_eq!(
            core.begin_execution(pid(20, 2), captured.child_pid, 2, 9),
            Err(ExecutionCloneOriginErrorV1::UnknownCapture)
        );
        assert_eq!(
            core.fail(captured.parent_pid, pid(22, 1), -11),
            Err(ExecutionCloneOriginErrorV1::WrongIdentity)
        );
        assert_eq!(core.record(captured.parent_pid), before);
    }

    #[test]
    fn reject_or_executor_failure_resumes_parent_with_negative_errno_only() {
        let mut core = Core::new();
        let rejected = capture(20, 21);
        core.capture(rejected, 0, 1).unwrap();
        assert_eq!(
            core.fail(rejected.parent_pid, rejected.child_pid, 0),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        core.fail(rejected.parent_pid, rejected.child_pid, -1)
            .unwrap();
        assert_eq!(
            core.take_parent_resume(rejected.parent_pid),
            Ok(ExecutionCloneParentResumeV1::Errno(-1))
        );

        let failed = capture(30, 31);
        core.capture(failed, 1, 1).unwrap();
        core.begin_execution(failed.parent_pid, failed.child_pid, 1, 1)
            .unwrap();
        core.fail(failed.parent_pid, failed.child_pid, -12).unwrap();
        assert_eq!(
            core.admit(failed.parent_pid, failed.child_pid, 42, false),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.take_parent_resume(failed.parent_pid),
            Ok(ExecutionCloneParentResumeV1::Errno(-12))
        );
        assert_eq!(core.occupied(), 0);
    }

    #[test]
    fn a_vfork_child_finds_its_parent_from_before_it_runs_until_it_completes() {
        let mut core = Core::new();
        let captured = capture(20, 21);
        let (parent, child) = (captured.parent_pid, captured.child_pid);
        core.capture(captured, 0, 1).unwrap();
        // Nothing runs before the creator has the permit.
        assert_eq!(
            core.announce_vfork_child(parent, child),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        core.begin_execution(parent, child, 0, 1).unwrap();
        core.announce_vfork_child(parent, child).unwrap();
        assert_eq!(core.vfork_parent_of(child), Some(parent));
        // Not parked yet: a release has to wait for the admission.
        assert_eq!(core.parked_vfork_parent_of(child), None);
        assert_eq!(core.admit(parent, child, 77, true), Ok(false));
        assert_eq!(core.vfork_parent_of(child), Some(parent));
        assert_eq!(core.parked_vfork_parent_of(child), Some(parent));
        core.release_vfork_parent(parent, child).unwrap();
        assert_eq!(core.vfork_parent_of(child), None);
        core.take_parent_resume(parent).unwrap();

        // A child that completed before the admission has no parent left, and
        // the admission resumes it.
        let early = capture(30, 31);
        core.capture(early, 0, 2).unwrap();
        core.begin_execution(early.parent_pid, early.child_pid, 0, 2)
            .unwrap();
        core.announce_vfork_child(early.parent_pid, early.child_pid)
            .unwrap();
        core.note_early_child_completion(early.child_pid);
        assert_eq!(core.vfork_parent_of(early.child_pid), None);
        assert_eq!(
            core.admit(early.parent_pid, early.child_pid, 31, true),
            Ok(true)
        );
        core.take_parent_resume(early.parent_pid).unwrap();

        // A parent that exited while the child was built is not found.
        let orphan = capture(40, 41);
        core.capture(orphan, 0, 3).unwrap();
        core.begin_execution(orphan.parent_pid, orphan.child_pid, 0, 3)
            .unwrap();
        core.retire_exited_parent(orphan.parent_pid).unwrap();
        core.announce_vfork_child(orphan.parent_pid, orphan.child_pid)
            .unwrap();
        assert_eq!(core.vfork_parent_of(orphan.child_pid), None);
    }

    #[test]
    fn vfork_parent_stays_parked_until_the_exact_child_releases_it() {
        let mut core = Core::new();
        let captured = capture(20, 21);
        core.capture(captured, 0, 1).unwrap();
        core.begin_execution(captured.parent_pid, captured.child_pid, 0, 1)
            .unwrap();
        assert_eq!(core.vfork_parent_of(captured.child_pid), None);
        core.admit(captured.parent_pid, captured.child_pid, 77, true)
            .unwrap();
        assert_eq!(
            core.vfork_parent_of(captured.child_pid),
            Some(captured.parent_pid)
        );
        assert_eq!(core.vfork_parent_of(captured.parent_pid), None);
        assert_eq!(
            core.take_parent_resume(captured.parent_pid),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.fail(captured.parent_pid, captured.child_pid, -4),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.release_vfork_parent(captured.parent_pid, pid(22, 1)),
            Err(ExecutionCloneOriginErrorV1::WrongIdentity)
        );
        core.release_vfork_parent(captured.parent_pid, captured.child_pid)
            .unwrap();
        assert_eq!(
            core.release_vfork_parent(captured.parent_pid, captured.child_pid),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.take_parent_resume(captured.parent_pid),
            Ok(ExecutionCloneParentResumeV1::ChildTid(77))
        );
    }

    #[test]
    fn exited_parent_drops_a_non_executing_capture_without_resume() {
        let mut core = Core::new();
        let captured = capture(20, 21);
        core.capture(captured, 0, 1).unwrap();
        let mut parents = core.parents();
        assert_eq!(parents.next(), Some(captured.parent_pid));
        assert_eq!(parents.next(), None);
        drop(parents);
        let ExecutionCloneParentExitV1::Retired(retired) =
            core.retire_exited_parent(captured.parent_pid).unwrap()
        else {
            panic!("a parked capture retires now");
        };
        assert_eq!(retired.capture, captured);
        assert_eq!(retired.phase, ExecutionCloneOriginPhaseV1::CapturedClosed);
        assert_eq!(core.occupied(), 0);
        core.capture(captured, 0, 2).unwrap();
        core.begin_execution(captured.parent_pid, captured.child_pid, 0, 2)
            .unwrap();
        core.admit(captured.parent_pid, captured.child_pid, 21, true)
            .unwrap();
        assert!(matches!(
            core.retire_exited_parent(captured.parent_pid),
            Ok(ExecutionCloneParentExitV1::Retired(record))
                if record.phase == ExecutionCloneOriginPhaseV1::VforkParked
        ));
    }

    #[test]
    fn parent_exit_during_execution_orphans_until_the_execution_ends() {
        let mut core = Core::new();
        let admitted = capture(20, 21);
        core.capture(admitted, 0, 1).unwrap();
        core.begin_execution(admitted.parent_pid, admitted.child_pid, 0, 1)
            .unwrap();
        assert_eq!(
            core.retire_exited_parent(admitted.parent_pid),
            Ok(ExecutionCloneParentExitV1::Orphaned)
        );
        assert_eq!(
            core.retire_exited_parent(admitted.parent_pid),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        assert_eq!(
            core.take_parent_resume(admitted.parent_pid),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        core.admit(admitted.parent_pid, admitted.child_pid, 42, false)
            .unwrap();
        assert_eq!(core.occupied(), 0);

        let failed = capture(30, 31);
        core.capture(failed, 1, 1).unwrap();
        core.begin_execution(failed.parent_pid, failed.child_pid, 1, 1)
            .unwrap();
        core.retire_exited_parent(failed.parent_pid).unwrap();
        assert_eq!(
            core.fail(failed.parent_pid, failed.child_pid, 0),
            Err(ExecutionCloneOriginErrorV1::ReorderedTransition)
        );
        core.fail(failed.parent_pid, failed.child_pid, -12).unwrap();
        assert_eq!(core.occupied(), 0);
    }
}
