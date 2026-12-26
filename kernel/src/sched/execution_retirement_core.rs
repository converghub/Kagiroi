//! Architecture-neutral execution-retirement identity rules.
//!
//! Scheduler policy stays outside this module. This core only publishes exact
//! generation-tagged PID fences and proves that pre-fence execution
//! introductions have drained. It is allocation-free and never treats a
//! timeout, text log, or host observation as acceptance evidence.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const PID_SLOT_MASK: u32 = abi::proc::PID_SLOT_MASK_V1;
/// Compatibility alias; the ABI contract is the single alignment source.
pub const EXECUTION_ROOT_ALIGNMENT: u64 =
    abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1;

pub fn exact_pending_wake_is_current(pending_pid: u32, active_pid: Option<u32>) -> bool {
    pending_pid != 0 && active_pid == Some(pending_pid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionRetirementErrorV1 {
    EmptySet,
    CapacityExceeded,
    InvalidPid,
    UnsortedOrDuplicatePid,
    DuplicateSlot,
    SlotOutOfRange,
    EpochExhausted,
    CounterExhausted,
    CreationPhaseNotCommitted { observed_phase: u8 },
    CreationAdmissionConflict,
    CreationAdmissionMismatch,
    CreationIntroductionsActive { active_count: u32 },
    FenceConflict,
    ActiveRetirementEpoch { epoch: u32 },
    WrongEpoch,
    Replay,
}

/// Values returned by the actual strong CAS, not a later cell snapshot.
/// This is comparison data and never admission or phase-transition custody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreationAdmissionCasObservationV1 {
    pub expected: u64,
    pub desired: u64,
    pub observed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreationAdmissionQuiescenceObservationV1 {
    pub acquisition: CreationAdmissionCasObservationV1,
    pub active_count: u32,
}

/// A single executed decision retains its original CAS/count values. In
/// particular, a restored phase does not erase the rejected count, and a
/// failed restoration is distinct from a failed initial phase acquisition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreationAdmissionTransitionRejectionV1 {
    InvalidPid,
    SlotOutOfRange,
    InitialCompareExchange(CreationAdmissionCasObservationV1),
    IntroductionsActive {
        acquisition: CreationAdmissionCasObservationV1,
        active_count: u32,
        restoration: CreationAdmissionCasObservationV1,
    },
    RestoreCompareExchange {
        acquisition: CreationAdmissionCasObservationV1,
        active_count: u32,
        restoration: CreationAdmissionCasObservationV1,
    },
}

impl CreationAdmissionTransitionRejectionV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Only this outcome has already restored the predecessor phase.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) const fn active_introductions_restored(self) -> bool {
        matches!(self, Self::IntroductionsActive { .. })
    }

    pub const fn error(self) -> ExecutionRetirementErrorV1 {
        match self {
            Self::InvalidPid => ExecutionRetirementErrorV1::InvalidPid,
            Self::SlotOutOfRange => ExecutionRetirementErrorV1::SlotOutOfRange,
            Self::InitialCompareExchange(_) | Self::RestoreCompareExchange { .. } => {
                ExecutionRetirementErrorV1::CreationAdmissionMismatch
            }
            Self::IntroductionsActive { active_count, .. } => {
                ExecutionRetirementErrorV1::CreationIntroductionsActive { active_count }
            }
        }
    }
}

fn compare_exchange_creation_admission_observed(
    cell: &AtomicU64,
    expected: u64,
    desired: u64,
) -> Result<CreationAdmissionCasObservationV1, CreationAdmissionCasObservationV1> {
    let result = cell.compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst);
    let observation = CreationAdmissionCasObservationV1 {
        expected,
        desired,
        observed: match result {
            Ok(word) | Err(word) => word,
        },
    };
    result.map(|_| observation).map_err(|_| observation)
}

/// Allocation-free, exact full-u32 PID set.
///
/// PID ordering is deliberately canonical. Distinct generations occupying the
/// same slot are rejected because one slot fence cannot safely represent both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExactPidSetV1<const CAPACITY: usize> {
    pids: [u32; CAPACITY],
    len: usize,
}

impl<const CAPACITY: usize> ExactPidSetV1<CAPACITY> {
    pub fn from_sorted(pids: &[u32]) -> Result<Self, ExecutionRetirementErrorV1> {
        if pids.is_empty() {
            return Err(ExecutionRetirementErrorV1::EmptySet);
        }
        if pids.len() > CAPACITY {
            return Err(ExecutionRetirementErrorV1::CapacityExceeded);
        }

        let mut canonical = [0; CAPACITY];
        let mut index = 0;
        while index < pids.len() {
            let pid = pids[index];
            if pid == 0 {
                return Err(ExecutionRetirementErrorV1::InvalidPid);
            }
            if index > 0 && pids[index - 1] >= pid {
                return Err(ExecutionRetirementErrorV1::UnsortedOrDuplicatePid);
            }
            let slot = pid_slot(pid);
            let mut prior = 0;
            while prior < index {
                if pid_slot(pids[prior]) == slot {
                    return Err(ExecutionRetirementErrorV1::DuplicateSlot);
                }
                prior += 1;
            }
            canonical[index] = pid;
            index += 1;
        }
        Ok(Self {
            pids: canonical,
            len: pids.len(),
        })
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub fn as_slice(&self) -> &[u32] {
        &self.pids[..self.len]
    }

    pub fn contains(&self, pid: u32) -> bool {
        self.as_slice().binary_search(&pid).is_ok()
    }
}

pub const fn pid_slot(pid: u32) -> usize {
    (pid & PID_SLOT_MASK) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionSetRetirementPendingV1 {
    pub epoch: u32,
    pub active_slot_count: usize,
    pub active_introduction_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionSetRetirementDrainV1 {
    Ready,
    Pending(ExecutionSetRetirementPendingV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCoreAckErrorV2 {
    InvalidEpoch,
    InvalidTopology,
    InvalidRetiringAddress,
    InvalidObservation,
    WrongSafePointState,
    CoreOutOfRange,
    CoreOffline,
    LedgerBusy,
    WrongEpoch,
    MemberStillExecuting,
    RetiringAddressStillInstalled,
    ConflictingAck,
    CallerNotMember,
    RetiringAddressMismatch,
    RemoteCoresPending,
    Replay,
    SealOutstanding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCoreAckOutcomeV2 {
    Recorded,
    ExactReplay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopologyIdentityV2 {
    pub online_core_mask: u64,
    pub generation: u64,
}

impl TopologyIdentityV2 {
    pub const fn new(online_core_mask: u64, generation: u64) -> Self {
        Self {
            online_core_mask,
            generation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetiringAddressIdentityV2 {
    pub root_phys: u64,
    pub root_generation: u64,
    pub require_detach: bool,
}

impl RetiringAddressIdentityV2 {
    pub const fn new(root_phys: u64, root_generation: u64, require_detach: bool) -> Self {
        Self {
            root_phys,
            root_generation,
            require_detach,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ExecutionSafePointStateV2 {
    El0ReturnBoundary = 1,
    RemoteCoreParked = 2,
    // 3 was the caller parked for a set-wide terminal step; unused.
    Transitioning = 4,
}

impl ExecutionSafePointStateV2 {
    const fn is_remote_quiescent(self) -> bool {
        matches!(self, Self::El0ReturnBoundary | Self::RemoteCoreParked)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionCoreObservationV2 {
    pub epoch: u32,
    pub core: usize,
    pub pid: u32,
    pub root_phys: u64,
    pub root_generation: u64,
    pub safe_point_state: ExecutionSafePointStateV2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionRemoteQuiescencePendingV2 {
    pub epoch: u32,
    pub topology: TopologyIdentityV2,
    pub missing_core_mask: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionRemoteQuiescenceV2 {
    Ready,
    Pending(ExecutionRemoteQuiescencePendingV2),
}

const ACK_SLOT_EMPTY: u32 = 0;
const ACK_SLOT_INSTALLING: u32 = 1;
const ACK_SLOT_COMMITTED: u32 = 2;
const ACK_CONTROL_CLOSED: u64 = 1 << 31;
const ACK_CONTROL_COUNT_MASK: u64 = ACK_CONTROL_CLOSED - 1;
const ACK_SEAL_CLEARING: u64 = 1 << 63;

struct ExecutionCoreAckSlotV2 {
    state: AtomicU32,
    epoch: AtomicU32,
    observed_pid: AtomicU32,
    root_phys: AtomicU64,
    root_generation: AtomicU64,
    safe_point_state: AtomicU32,
}

impl ExecutionCoreAckSlotV2 {
    const fn new() -> Self {
        Self {
            state: AtomicU32::new(ACK_SLOT_EMPTY),
            epoch: AtomicU32::new(0),
            observed_pid: AtomicU32::new(0),
            root_phys: AtomicU64::new(0),
            root_generation: AtomicU64::new(0),
            safe_point_state: AtomicU32::new(0),
        }
    }

    fn clear(&self) {
        self.state.store(ACK_SLOT_INSTALLING, Ordering::SeqCst);
        self.epoch.store(0, Ordering::SeqCst);
        self.observed_pid.store(0, Ordering::SeqCst);
        self.root_phys.store(0, Ordering::SeqCst);
        self.root_generation.store(0, Ordering::SeqCst);
        self.safe_point_state.store(0, Ordering::SeqCst);
        self.state.store(ACK_SLOT_EMPTY, Ordering::SeqCst);
    }
}

/// Bounded per-core ACK ledger for one execution-retirement epoch.
///
/// The ledger owns the exact retiring PID set and topology identity. Callers
/// cannot launder a retiring member through an external boolean, nor can a
/// same-mask topology recreation satisfy a prior generation's observation.
pub struct ExecutionCoreAckLedgerV2<const CORES: usize, const MEMBERS: usize> {
    /// High 32 bits: epoch. Low 31 bits: active operations. Bit 31: closed.
    control: AtomicU64,
    topology_mask: AtomicU64,
    topology_generation: AtomicU64,
    retiring_root_phys: AtomicU64,
    retiring_root_generation: AtomicU64,
    retiring_root_require_detach: AtomicU32,
    ready_seal_state: AtomicU64,
    member_count: AtomicU32,
    members: [AtomicU32; MEMBERS],
    slots: [ExecutionCoreAckSlotV2; CORES],
}

struct ExecutionCoreAckOperationV2<'a, const CORES: usize, const MEMBERS: usize> {
    ledger: &'a ExecutionCoreAckLedgerV2<CORES, MEMBERS>,
    epoch: u32,
}

impl<const CORES: usize, const MEMBERS: usize> Drop
    for ExecutionCoreAckOperationV2<'_, CORES, MEMBERS>
{
    fn drop(&mut self) {
        self.ledger.release_operation(self.epoch);
    }
}

impl<const CORES: usize, const MEMBERS: usize> ExecutionCoreAckLedgerV2<CORES, MEMBERS> {
    pub const fn new() -> Self {
        Self {
            control: AtomicU64::new(0),
            topology_mask: AtomicU64::new(0),
            topology_generation: AtomicU64::new(0),
            retiring_root_phys: AtomicU64::new(0),
            retiring_root_generation: AtomicU64::new(0),
            retiring_root_require_detach: AtomicU32::new(0),
            ready_seal_state: AtomicU64::new(0),
            member_count: AtomicU32::new(0),
            members: [const { AtomicU32::new(0) }; MEMBERS],
            slots: [const { ExecutionCoreAckSlotV2::new() }; CORES],
        }
    }

    pub fn begin<const CAPACITY: usize>(
        &self,
        epoch: u32,
        topology: TopologyIdentityV2,
        retiring_address: RetiringAddressIdentityV2,
        exact_members: &ExactPidSetV1<CAPACITY>,
    ) -> Result<(), ExecutionCoreAckErrorV2> {
        if epoch == 0 {
            return Err(ExecutionCoreAckErrorV2::InvalidEpoch);
        }
        let valid_mask = if CORES == 0 {
            0
        } else if CORES >= 64 {
            u64::MAX
        } else {
            (1u64 << CORES) - 1
        };
        if topology.online_core_mask == 0
            || topology.online_core_mask & !valid_mask != 0
            || topology.generation == 0
        {
            return Err(ExecutionCoreAckErrorV2::InvalidTopology);
        }
        if retiring_address.root_phys == 0
            || retiring_address.root_phys % EXECUTION_ROOT_ALIGNMENT != 0
            || retiring_address.root_generation == 0
        {
            return Err(ExecutionCoreAckErrorV2::InvalidRetiringAddress);
        }
        if exact_members.len() > MEMBERS {
            return Err(ExecutionCoreAckErrorV2::InvalidObservation);
        }
        let installing = (u64::from(epoch) << 32) | ACK_CONTROL_CLOSED;
        self.control
            .compare_exchange(0, installing, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| ExecutionCoreAckErrorV2::LedgerBusy)?;
        for slot in &self.slots {
            slot.clear();
        }
        for member in &self.members {
            member.store(0, Ordering::SeqCst);
        }
        for (index, pid) in exact_members.as_slice().iter().copied().enumerate() {
            self.members[index].store(pid, Ordering::SeqCst);
        }
        self.member_count
            .store(exact_members.len() as u32, Ordering::SeqCst);
        self.topology_mask
            .store(topology.online_core_mask, Ordering::SeqCst);
        self.topology_generation
            .store(topology.generation, Ordering::SeqCst);
        self.retiring_root_phys
            .store(retiring_address.root_phys, Ordering::SeqCst);
        self.retiring_root_generation
            .store(retiring_address.root_generation, Ordering::SeqCst);
        self.retiring_root_require_detach
            .store(u32::from(retiring_address.require_detach), Ordering::SeqCst);
        self.ready_seal_state.store(0, Ordering::SeqCst);
        self.control.store(u64::from(epoch) << 32, Ordering::SeqCst);
        Ok(())
    }

    pub fn record(
        &self,
        observation: ExecutionCoreObservationV2,
    ) -> Result<ExecutionCoreAckOutcomeV2, ExecutionCoreAckErrorV2> {
        let _operation = self.acquire_operation(observation.epoch)?;
        let Some(slot) = self.slots.get(observation.core) else {
            return Err(ExecutionCoreAckErrorV2::CoreOutOfRange);
        };
        let online = self.topology_mask.load(Ordering::SeqCst);
        if observation.core >= 64 || online & (1u64 << observation.core) == 0 {
            return Err(ExecutionCoreAckErrorV2::CoreOffline);
        }
        if !observation.safe_point_state.is_remote_quiescent() {
            return Err(ExecutionCoreAckErrorV2::WrongSafePointState);
        }
        match observation.safe_point_state {
            ExecutionSafePointStateV2::El0ReturnBoundary
                if observation.pid == 0
                    || observation.root_phys == 0
                    || observation.root_phys % EXECUTION_ROOT_ALIGNMENT != 0
                    || observation.root_generation == 0 =>
            {
                return Err(ExecutionCoreAckErrorV2::InvalidObservation);
            }
            ExecutionSafePointStateV2::RemoteCoreParked
                if observation.pid != 0
                    || observation.root_phys == 0
                    || observation.root_phys % EXECUTION_ROOT_ALIGNMENT != 0
                    || observation.root_generation == 0 =>
            {
                return Err(ExecutionCoreAckErrorV2::InvalidObservation);
            }
            _ => {}
        }
        if self.exact_member_contains(observation.pid) {
            return Err(ExecutionCoreAckErrorV2::MemberStillExecuting);
        }
        if observation.root_phys == self.retiring_root_phys.load(Ordering::SeqCst) {
            if self.retiring_root_require_detach.load(Ordering::SeqCst) != 0 {
                return Err(ExecutionCoreAckErrorV2::RetiringAddressStillInstalled);
            }
            if observation.root_generation != self.retiring_root_generation.load(Ordering::SeqCst) {
                return Err(ExecutionCoreAckErrorV2::InvalidObservation);
            }
        }
        match slot.state.compare_exchange(
            ACK_SLOT_EMPTY,
            ACK_SLOT_INSTALLING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                slot.observed_pid.store(observation.pid, Ordering::SeqCst);
                slot.root_phys
                    .store(observation.root_phys, Ordering::SeqCst);
                slot.root_generation
                    .store(observation.root_generation, Ordering::SeqCst);
                slot.safe_point_state
                    .store(observation.safe_point_state as u32, Ordering::SeqCst);
                slot.epoch.store(observation.epoch, Ordering::SeqCst);
                slot.state.store(ACK_SLOT_COMMITTED, Ordering::SeqCst);
                Ok(ExecutionCoreAckOutcomeV2::Recorded)
            }
            Err(ACK_SLOT_COMMITTED)
                if slot.epoch.load(Ordering::SeqCst) == observation.epoch
                    && slot.observed_pid.load(Ordering::SeqCst) == observation.pid
                    && slot.root_phys.load(Ordering::SeqCst) == observation.root_phys
                    && slot.root_generation.load(Ordering::SeqCst)
                        == observation.root_generation
                    && slot.safe_point_state.load(Ordering::SeqCst)
                        == observation.safe_point_state as u32 =>
            {
                Ok(ExecutionCoreAckOutcomeV2::ExactReplay)
            }
            Err(_) => Err(ExecutionCoreAckErrorV2::ConflictingAck),
        }
    }

    pub fn status(
        &self,
        epoch: u32,
        current_topology: TopologyIdentityV2,
        caller_core: usize,
    ) -> Result<ExecutionRemoteQuiescenceV2, ExecutionCoreAckErrorV2> {
        let _operation = self.acquire_operation(epoch)?;
        let topology = self.topology_identity();
        if current_topology != topology {
            return Err(ExecutionCoreAckErrorV2::InvalidTopology);
        }
        let online = topology.online_core_mask;
        if caller_core >= CORES || caller_core >= 64 || online & (1u64 << caller_core) == 0 {
            return Err(ExecutionCoreAckErrorV2::CoreOffline);
        }
        let required = online & !(1u64 << caller_core);
        let mut missing = 0u64;
        let mut core = 0usize;
        while core < CORES && core < 64 {
            let bit = 1u64 << core;
            if required & bit != 0 {
                let slot = &self.slots[core];
                if slot.state.load(Ordering::SeqCst) != ACK_SLOT_COMMITTED
                    || slot.epoch.load(Ordering::SeqCst) != epoch
                {
                    missing |= bit;
                }
            }
            core += 1;
        }
        if missing == 0 {
            Ok(ExecutionRemoteQuiescenceV2::Ready)
        } else {
            Ok(ExecutionRemoteQuiescenceV2::Pending(
                ExecutionRemoteQuiescencePendingV2 {
                    epoch,
                    topology,
                    missing_core_mask: missing,
                },
            ))
        }
    }

    pub fn clear(&self, epoch: u32) -> Result<(), ExecutionCoreAckErrorV2> {
        if epoch == 0 {
            return Err(ExecutionCoreAckErrorV2::InvalidEpoch);
        }
        let initial = self.control.load(Ordering::SeqCst);
        if (initial >> 32) as u32 != epoch {
            return Err(ExecutionCoreAckErrorV2::WrongEpoch);
        }
        self.ready_seal_state
            .compare_exchange(0, ACK_SEAL_CLEARING, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| ExecutionCoreAckErrorV2::SealOutstanding)?;
        loop {
            let current = self.control.load(Ordering::SeqCst);
            if (current >> 32) as u32 != epoch {
                let _ = self.ready_seal_state.compare_exchange(
                    ACK_SEAL_CLEARING,
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
                return Err(ExecutionCoreAckErrorV2::WrongEpoch);
            }
            let closed = current | ACK_CONTROL_CLOSED;
            if current == closed
                || self
                    .control
                    .compare_exchange(current, closed, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                if closed & ACK_CONTROL_COUNT_MASK == 0 {
                    self.finalize_closed_epoch(epoch);
                }
                return Ok(());
            }
        }
    }

    fn acquire_operation(
        &self,
        epoch: u32,
    ) -> Result<ExecutionCoreAckOperationV2<'_, CORES, MEMBERS>, ExecutionCoreAckErrorV2> {
        if epoch == 0 {
            return Err(ExecutionCoreAckErrorV2::InvalidEpoch);
        }
        loop {
            let current = self.control.load(Ordering::SeqCst);
            if (current >> 32) as u32 != epoch || current & ACK_CONTROL_CLOSED != 0 {
                return Err(ExecutionCoreAckErrorV2::WrongEpoch);
            }
            if current & ACK_CONTROL_COUNT_MASK == ACK_CONTROL_COUNT_MASK {
                return Err(ExecutionCoreAckErrorV2::LedgerBusy);
            }
            if self
                .control
                .compare_exchange(current, current + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Ok(ExecutionCoreAckOperationV2 {
                    ledger: self,
                    epoch,
                });
            }
        }
    }

    fn release_operation(&self, epoch: u32) {
        let previous = self.control.fetch_sub(1, Ordering::SeqCst);
        debug_assert_eq!((previous >> 32) as u32, epoch);
        debug_assert_ne!(previous & ACK_CONTROL_COUNT_MASK, 0);
        if previous & ACK_CONTROL_CLOSED != 0 && previous & ACK_CONTROL_COUNT_MASK == 1 {
            self.finalize_closed_epoch(epoch);
        }
    }

    fn finalize_closed_epoch(&self, epoch: u32) {
        let closed = (u64::from(epoch) << 32) | ACK_CONTROL_CLOSED;
        if self.control.load(Ordering::SeqCst) != closed {
            return;
        }
        self.topology_mask.store(0, Ordering::SeqCst);
        self.topology_generation.store(0, Ordering::SeqCst);
        self.retiring_root_phys.store(0, Ordering::SeqCst);
        self.retiring_root_generation.store(0, Ordering::SeqCst);
        self.retiring_root_require_detach.store(0, Ordering::SeqCst);
        self.ready_seal_state.store(0, Ordering::SeqCst);
        self.member_count.store(0, Ordering::SeqCst);
        for member in &self.members {
            member.store(0, Ordering::SeqCst);
        }
        for slot in &self.slots {
            slot.clear();
        }
        let _ = self
            .control
            .compare_exchange(closed, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn topology_identity(&self) -> TopologyIdentityV2 {
        TopologyIdentityV2 {
            online_core_mask: self.topology_mask.load(Ordering::SeqCst),
            generation: self.topology_generation.load(Ordering::SeqCst),
        }
    }

    fn exact_member_contains(&self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let count = self.member_count.load(Ordering::SeqCst) as usize;
        self.members[..count]
            .binary_search_by_key(&pid, |member| member.load(Ordering::SeqCst))
            .is_ok()
    }

    /// Observation only: whether `pid` is an exact member of the open
    /// `epoch`. The counted operation keeps clear from finalizing during the
    /// read; the result grants no dispatch, ACK or retirement authority.
    pub fn member_of_open_epoch(&self, epoch: u32, pid: u32) -> bool {
        self.acquire_operation(epoch)
            .is_ok_and(|_operation| self.exact_member_contains(pid))
    }
}

impl<const CORES: usize, const MEMBERS: usize> Default
    for ExecutionCoreAckLedgerV2<CORES, MEMBERS>
{
    fn default() -> Self {
        Self::new()
    }
}

/// Slot-local execution-introduction state. `fence_pid` preserves the exact
/// retiring identity for validation and evidence, while any non-zero
/// `fence_epoch` closes the entire slot to new introductions. ProcTable must
/// not reuse a slot until this reservation is cleared.
struct ExecutionSlotRetirementV1 {
    fence_pid: AtomicU32,
    fence_epoch: AtomicU32,
    active_introductions: AtomicU32,
    creation_admission: AtomicU64,
}

impl ExecutionSlotRetirementV1 {
    const fn new() -> Self {
        Self {
            fence_pid: AtomicU32::new(0),
            fence_epoch: AtomicU32::new(0),
            active_introductions: AtomicU32::new(0),
            creation_admission: AtomicU64::new(0),
        }
    }
}

const CREATION_ADMISSION_PID_MASK: u64 = u32::MAX as u64;

const fn creation_admission_word(pid: u32, phase: u8) -> u64 {
    (pid as u64) | ((phase as u64) << 32)
}

const fn creation_admission_pid(word: u64) -> u32 {
    (word & CREATION_ADMISSION_PID_MASK) as u32
}

const fn creation_admission_phase(word: u64) -> u8 {
    ((word >> 32) & u8::MAX as u64) as u8
}

/// Architecture-neutral coordinator. `SLOTS` must cover every PID slot the
/// adapter can pass to [`begin_introduction`](Self::begin_introduction).
pub struct ExecutionSetRetirementV1<const SLOTS: usize> {
    last_epoch: AtomicU32,
    active_epoch: AtomicU32,
    slots: [ExecutionSlotRetirementV1; SLOTS],
}

impl<const SLOTS: usize> ExecutionSetRetirementV1<SLOTS> {
    pub const fn new() -> Self {
        Self {
            last_epoch: AtomicU32::new(0),
            active_epoch: AtomicU32::new(0),
            slots: [const { ExecutionSlotRetirementV1::new() }; SLOTS],
        }
    }

    /// Enters an operation that may introduce `pid` into an execution path.
    ///
    /// The counter is incremented before the slot fence is rechecked. These
    /// operations use `SeqCst` because the fence and counter are separate
    /// atomics: an admitted introduction must be totally ordered before the
    /// reservation drain, or observe the published fence and fail closed.
    pub fn begin_introduction(
        &self,
        pid: u32,
    ) -> Result<ExecutionIntroductionGuardV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        if pid == 0 {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot_index = pid_slot(pid);
        let slot = self
            .slots
            .get(slot_index)
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;

        if slot.fence_epoch.load(Ordering::SeqCst) != 0 {
            return Err(ExecutionRetirementErrorV1::FenceConflict);
        }
        slot.active_introductions
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                current.checked_add(1)
            })
            .map_err(|_| ExecutionRetirementErrorV1::CounterExhausted)?;

        if slot.fence_epoch.load(Ordering::SeqCst) != 0 {
            slot.active_introductions.fetch_sub(1, Ordering::SeqCst);
            return Err(ExecutionRetirementErrorV1::FenceConflict);
        }

        Ok(ExecutionIntroductionGuardV1 {
            coordinator: self,
            slot_index,
            pid,
            active: true,
        })
    }

    /// Enters one execution publication by counting the reader before its
    /// single exact full-PID/phase observation. A concurrent close therefore
    /// either observes this counter or is observed here as a closed phase;
    /// no phase-word revision or policy interpretation is required.
    pub fn begin_introduction_for_creation_phase(
        &self,
        pid: u32,
        admitted_phase: u8,
    ) -> Result<ExecutionIntroductionGuardV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        self.begin_counted_creation_operation(pid, admitted_phase, None)
    }

    /// Mutation shares retirement custody, but cannot be passed to an
    /// execution-publication API as an introduction guard. The production
    /// adapter owns the meanings of these two distinct admitted phases.
    pub fn begin_mutation_for_creation_phases(
        &self,
        pid: u32,
        committed_phase: u8,
        pending_phase: u8,
    ) -> Result<ExecutionMutationGuardV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        if pending_phase == 0 || pending_phase == committed_phase {
            return Err(ExecutionRetirementErrorV1::CreationAdmissionConflict);
        }
        self.begin_counted_creation_operation(pid, committed_phase, Some(pending_phase))
            .map(|introduction| ExecutionMutationGuardV1 {
                _introduction: introduction,
            })
    }

    fn begin_counted_creation_operation(
        &self,
        pid: u32,
        admitted_phase: u8,
        alternate_phase: Option<u8>,
    ) -> Result<ExecutionIntroductionGuardV1<'_, SLOTS>, ExecutionRetirementErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) || admitted_phase == 0 {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;
        let introduction = self.begin_introduction(pid)?;
        let observed = slot.creation_admission.load(Ordering::SeqCst);
        let rejection = if creation_admission_pid(observed) != pid {
            Some(ExecutionRetirementErrorV1::InvalidPid)
        } else {
            let observed_phase = creation_admission_phase(observed);
            (observed_phase != admitted_phase && Some(observed_phase) != alternate_phase)
                .then_some(ExecutionRetirementErrorV1::CreationPhaseNotCommitted { observed_phase })
        };
        if let Some(error) = rejection {
            drop(introduction);
            return Err(error);
        }
        Ok(introduction)
    }

    /// Claims one invisible exact PID identity in a caller-selected closed
    /// phase. Proc/runtime publication must complete before that phase can be
    /// changed to an admitting value.
    pub fn reserve_creation_admission(
        &self,
        pid: u32,
        reserved_phase: u8,
    ) -> Result<(), ExecutionRetirementErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) || reserved_phase == 0 {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;
        slot.creation_admission
            .compare_exchange(
                0,
                creation_admission_word(pid, reserved_phase),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map(|_| ())
            .map_err(|_| ExecutionRetirementErrorV1::CreationAdmissionConflict)
    }

    /// Changes one exact full-PID opaque phase. Callers own lifecycle ordering
    /// and must keep admitting transitions after all fallible publication.
    pub fn transition_creation_admission(
        &self,
        pid: u32,
        expected_phase: u8,
        next_phase: u8,
    ) -> Result<(), ExecutionRetirementErrorV1> {
        self.transition_creation_admission_observed(pid, expected_phase, next_phase)
            .map(|_| ())
            .map_err(CreationAdmissionTransitionRejectionV1::error)
    }

    pub fn transition_creation_admission_observed(
        &self,
        pid: u32,
        expected_phase: u8,
        next_phase: u8,
    ) -> Result<CreationAdmissionCasObservationV1, CreationAdmissionTransitionRejectionV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) || expected_phase == 0 || next_phase == 0
        {
            return Err(CreationAdmissionTransitionRejectionV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(CreationAdmissionTransitionRejectionV1::SlotOutOfRange)?;
        compare_exchange_creation_admission_observed(
            &slot.creation_admission,
            creation_admission_word(pid, expected_phase),
            creation_admission_word(pid, next_phase),
        )
        .map_err(CreationAdmissionTransitionRejectionV1::InitialCompareExchange)
    }

    /// Closes an admitting phase and proves that no already-admitted
    /// introduction remains. A late increment necessarily observes the new
    /// phase in its after-snapshot and rolls itself back. Existing admitted
    /// guards make this transition fail closed and restore the exact phase.
    pub fn transition_creation_admission_if_quiescent(
        &self,
        pid: u32,
        expected_phase: u8,
        next_phase: u8,
    ) -> Result<(), ExecutionRetirementErrorV1> {
        self.transition_creation_admission_if_quiescent_observed(pid, expected_phase, next_phase)
            .map(|_| ())
            .map_err(CreationAdmissionTransitionRejectionV1::error)
    }

    pub fn transition_creation_admission_if_quiescent_observed(
        &self,
        pid: u32,
        expected_phase: u8,
        next_phase: u8,
    ) -> Result<CreationAdmissionQuiescenceObservationV1, CreationAdmissionTransitionRejectionV1>
    {
        let acquisition =
            self.transition_creation_admission_observed(pid, expected_phase, next_phase)?;
        // The successful CAS already validated this immutable slot index.
        // Read the same count cell as active_introduction_count, once, at
        // the original quiescent decision point; never re-read for diagnosis.
        let slot = &self.slots[pid_slot(pid)];
        let active_count = slot.active_introductions.load(Ordering::SeqCst);
        if active_count == 0 {
            return Ok(CreationAdmissionQuiescenceObservationV1 {
                acquisition,
                active_count,
            });
        }
        match compare_exchange_creation_admission_observed(
            &slot.creation_admission,
            acquisition.desired,
            acquisition.expected,
        ) {
            Ok(restoration) => Err(
                CreationAdmissionTransitionRejectionV1::IntroductionsActive {
                    acquisition,
                    active_count,
                    restoration,
                },
            ),
            Err(restoration) => Err(
                CreationAdmissionTransitionRejectionV1::RestoreCompareExchange {
                    acquisition,
                    active_count,
                    restoration,
                },
            ),
        }
    }

    /// Clears one exact closed identity while its retirement fence/drain is
    /// still retained. PID-slot reuse must claim a fresh full-PID word.
    pub fn clear_creation_admission(
        &self,
        pid: u32,
        expected_phase: u8,
    ) -> Result<(), ExecutionRetirementErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) || expected_phase == 0 {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;
        slot.creation_admission
            .compare_exchange(
                creation_admission_word(pid, expected_phase),
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map(|_| ())
            .map_err(|_| ExecutionRetirementErrorV1::CreationAdmissionMismatch)
    }

    pub fn creation_admission_snapshot(
        &self,
        pid: u32,
    ) -> Result<(u32, u8), ExecutionRetirementErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;
        let word = slot.creation_admission.load(Ordering::SeqCst);
        Ok((creation_admission_pid(word), creation_admission_phase(word)))
    }

    /// Borrow the existing scalar only for an exact expected reservation.
    /// Production uses this through its non-Copy closed-admission owner;
    /// observing this cell is not execution-introduction authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn creation_admission_observation_cell_exact(
        &self,
        pid: u32,
        phase: u8,
    ) -> Option<&AtomicU64> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return None;
        }
        let cell = &self.slots.get(pid_slot(pid))?.creation_admission;
        (cell.load(Ordering::SeqCst) == creation_admission_word(pid, phase)).then_some(cell)
    }

    pub fn retains_epoch(&self, epoch: u32) -> bool {
        epoch != 0 && self.active_epoch.load(Ordering::Acquire) == epoch
    }

    /// A terminal operation can still own this slot after its ProcTable entry
    /// is removed. Its generation may be reused only after that owner reopens
    /// the slot. The caller checks while retaining the registration table lock.
    pub fn slot_available_for_registration(&self, index: usize) -> bool {
        self.slots
            .get(index)
            .is_some_and(|slot| slot.fence_epoch.load(Ordering::Acquire) == 0)
    }

    pub fn reserve<'a, const CAPACITY: usize>(
        &'a self,
        members: ExactPidSetV1<CAPACITY>,
    ) -> Result<ExecutionSetRetirementReservationV1<'a, SLOTS, CAPACITY>, ExecutionRetirementErrorV1>
    {
        for &pid in members.as_slice() {
            if pid_slot(pid) >= SLOTS {
                return Err(ExecutionRetirementErrorV1::SlotOutOfRange);
            }
        }
        let epoch = self.allocate_epoch()?;
        if let Err(active) =
            self.active_epoch
                .compare_exchange(0, epoch, Ordering::AcqRel, Ordering::Acquire)
        {
            return Err(ExecutionRetirementErrorV1::ActiveRetirementEpoch { epoch: active });
        }
        let mut published = 0;
        while published < members.len() {
            let pid = members.as_slice()[published];
            let slot = &self.slots[pid_slot(pid)];
            if slot
                .fence_epoch
                .compare_exchange(0, epoch, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                self.clear_published(&members, epoch, published);
                let _ = self.active_epoch.compare_exchange(
                    epoch,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                return Err(ExecutionRetirementErrorV1::FenceConflict);
            }
            slot.fence_pid.store(pid, Ordering::SeqCst);
            published += 1;
        }

        Ok(ExecutionSetRetirementReservationV1 {
            coordinator: self,
            members,
            epoch,
            active: true,
        })
    }

    fn allocate_epoch(&self) -> Result<u32, ExecutionRetirementErrorV1> {
        self.last_epoch
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |last| {
                last.checked_add(1).filter(|next| *next != 0)
            })
            .map(|last| last + 1)
            .map_err(|_| ExecutionRetirementErrorV1::EpochExhausted)
    }

    fn clear_published<const CAPACITY: usize>(
        &self,
        members: &ExactPidSetV1<CAPACITY>,
        epoch: u32,
        count: usize,
    ) {
        let mut index = 0;
        while index < count {
            let pid = members.as_slice()[index];
            let slot = &self.slots[pid_slot(pid)];
            if slot.fence_epoch.load(Ordering::SeqCst) == epoch
                && slot.fence_pid.load(Ordering::SeqCst) == pid
            {
                slot.fence_pid.store(0, Ordering::SeqCst);
                let _ =
                    slot.fence_epoch
                        .compare_exchange(epoch, 0, Ordering::SeqCst, Ordering::SeqCst);
            }
            index += 1;
        }
    }

    #[cfg(test)]
    fn force_last_epoch(&self, epoch: u32) {
        self.last_epoch.store(epoch, Ordering::Release);
    }

    #[cfg(test)]
    fn force_active_counter(&self, slot: usize, count: u32) {
        self.slots[slot]
            .active_introductions
            .store(count, Ordering::Release);
    }

    /// Observes the slot-local introduction count for a caller that already
    /// owns the exact full-generation process identity. The coordinator does
    /// not interpret process lifecycle state or PID generations; production
    /// callers must compose this observation with their ProcTable authority.
    #[cfg(test)]
    pub fn active_introduction_count(&self, pid: u32) -> Result<u32, ExecutionRetirementErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(ExecutionRetirementErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(pid_slot(pid))
            .ok_or(ExecutionRetirementErrorV1::SlotOutOfRange)?;
        Ok(slot.active_introductions.load(Ordering::SeqCst))
    }
}

impl<const SLOTS: usize> Default for ExecutionSetRetirementV1<SLOTS> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ExecutionIntroductionGuardV1<'a, const SLOTS: usize> {
    coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
    slot_index: usize,
    pid: u32,
    active: bool,
}

/// Counts an exact mutation against retirement without conferring execution
/// publication custody. There is deliberately no conversion or raw-guard API.
#[must_use = "mutation custody must cover the complete resource mutation"]
pub struct ExecutionMutationGuardV1<'a, const SLOTS: usize> {
    _introduction: ExecutionIntroductionGuardV1<'a, SLOTS>,
}

impl<const SLOTS: usize> ExecutionIntroductionGuardV1<'_, SLOTS> {
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Explicit release for terminal publication paths. A failed decrement
    /// returns the exact owner so callers can fail-stop without a silent Drop.
    pub fn release_exact(mut self) -> Result<(), Self> {
        if !self.active {
            return Err(self);
        }
        if self.coordinator.slots[self.slot_index]
            .active_introductions
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                current.checked_sub(1)
            })
            .is_err()
        {
            return Err(self);
        }
        self.active = false;
        Ok(())
    }
}

impl<const SLOTS: usize> Drop for ExecutionIntroductionGuardV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.coordinator.slots[self.slot_index]
                .active_introductions
                .fetch_sub(1, Ordering::SeqCst);
            self.active = false;
        }
    }
}

pub struct ExecutionSetRetirementReservationV1<'a, const SLOTS: usize, const CAPACITY: usize> {
    coordinator: &'a ExecutionSetRetirementV1<SLOTS>,
    members: ExactPidSetV1<CAPACITY>,
    epoch: u32,
    active: bool,
}

impl<const SLOTS: usize, const CAPACITY: usize>
    ExecutionSetRetirementReservationV1<'_, SLOTS, CAPACITY>
{
    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn drain_status(
        &self,
        expected_epoch: u32,
    ) -> Result<ExecutionSetRetirementDrainV1, ExecutionRetirementErrorV1> {
        self.validate_active_epoch(expected_epoch)?;
        let mut active_slot_count = 0usize;
        let mut active_introduction_count = 0u64;
        for &pid in self.members.as_slice() {
            let count = self.coordinator.slots[pid_slot(pid)]
                .active_introductions
                .load(Ordering::SeqCst);
            if count != 0 {
                active_slot_count += 1;
                active_introduction_count += u64::from(count);
            }
        }
        if active_slot_count == 0 {
            Ok(ExecutionSetRetirementDrainV1::Ready)
        } else {
            Ok(ExecutionSetRetirementDrainV1::Pending(
                ExecutionSetRetirementPendingV1 {
                    epoch: self.epoch,
                    active_slot_count,
                    active_introduction_count,
                },
            ))
        }
    }

    pub fn abort(&mut self, expected_epoch: u32) -> Result<(), ExecutionRetirementErrorV1> {
        self.validate_active_epoch(expected_epoch)?;
        self.clear();
        Ok(())
    }

    fn validate_active_epoch(&self, expected_epoch: u32) -> Result<(), ExecutionRetirementErrorV1> {
        if !self.active {
            return Err(ExecutionRetirementErrorV1::Replay);
        }
        if expected_epoch == 0 || expected_epoch != self.epoch {
            return Err(ExecutionRetirementErrorV1::WrongEpoch);
        }
        if self.coordinator.active_epoch.load(Ordering::Acquire) != self.epoch {
            return Err(ExecutionRetirementErrorV1::WrongEpoch);
        }
        for &pid in self.members.as_slice() {
            let slot = &self.coordinator.slots[pid_slot(pid)];
            if slot.fence_epoch.load(Ordering::Acquire) != self.epoch
                || slot.fence_pid.load(Ordering::Acquire) != pid
            {
                return Err(ExecutionRetirementErrorV1::WrongEpoch);
            }
        }
        Ok(())
    }

    fn clear(&mut self) {
        if self.active {
            self.coordinator
                .clear_published(&self.members, self.epoch, self.members.len());
            let _ = self.coordinator.active_epoch.compare_exchange(
                self.epoch,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            self.active = false;
        }
    }
}

impl<const SLOTS: usize, const CAPACITY: usize> Drop
    for ExecutionSetRetirementReservationV1<'_, SLOTS, CAPACITY>
{
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_observer_is_the_actual_exact_phase_cell() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let target = pid(2, 6);
        let closed = u8::MAX;
        let committed = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        assert!(
            coordinator
                .creation_admission_observation_cell_exact(target, closed)
                .is_none()
        );
        coordinator
            .reserve_creation_admission(target, closed)
            .unwrap();
        let cell = coordinator
            .creation_admission_observation_cell_exact(target, closed)
            .unwrap();
        assert!(core::ptr::eq(
            cell,
            &coordinator.slots[6].creation_admission
        ));
        assert!(
            coordinator
                .creation_admission_observation_cell_exact(pid(3, 6), closed)
                .is_none()
        );
        assert!(
            coordinator
                .creation_admission_observation_cell_exact(target, committed)
                .is_none()
        );
        coordinator
            .transition_creation_admission(target, closed, committed)
            .unwrap();
        assert_eq!(
            cell.load(Ordering::Acquire),
            creation_admission_word(target, committed)
        );
        assert!(
            coordinator
                .creation_admission_observation_cell_exact(target, closed)
                .is_none()
        );
        coordinator
            .clear_creation_admission(target, committed)
            .unwrap();
        assert_eq!(cell.load(Ordering::Acquire), 0);
        assert!(
            coordinator
                .creation_admission_observation_cell_exact(target, committed)
                .is_none()
        );
    }

    const fn pid(generation: u32, slot: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | slot
    }

    const fn retiring(require_detach: bool) -> RetiringAddressIdentityV2 {
        RetiringAddressIdentityV2::new(0x1000, 7, require_detach)
    }

    #[test]
    fn deferred_wake_never_rebinds_to_a_new_pid_generation() {
        let stale = pid(3, 17);
        let current = pid(4, 17);
        assert!(exact_pending_wake_is_current(stale, Some(stale)));
        assert!(!exact_pending_wake_is_current(stale, Some(current)));
        assert!(!exact_pending_wake_is_current(stale, None));
        assert!(!exact_pending_wake_is_current(0, Some(current)));
    }

    #[test]
    fn exact_set_rejects_noncanonical_and_duplicate_slot_members() {
        assert_eq!(
            ExactPidSetV1::<4>::from_sorted(&[pid(2, 2), pid(1, 1)]),
            Err(ExecutionRetirementErrorV1::UnsortedOrDuplicatePid)
        );
        assert_eq!(
            ExactPidSetV1::<4>::from_sorted(&[pid(1, 1), pid(1, 1)]),
            Err(ExecutionRetirementErrorV1::UnsortedOrDuplicatePid)
        );
        assert_eq!(
            ExactPidSetV1::<4>::from_sorted(&[pid(1, 1), pid(2, 1)]),
            Err(ExecutionRetirementErrorV1::DuplicateSlot)
        );
        assert_eq!(
            ExactPidSetV1::<1>::from_sorted(&[pid(1, 1), pid(1, 2)]),
            Err(ExecutionRetirementErrorV1::CapacityExceeded)
        );
    }

    #[test]
    fn creation_admission_recycle_rejects_stale_generation_and_reserved_alias() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let committed = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        let closed = u8::MAX;
        let stale = pid(2, 6);
        let current = pid(3, 6);
        coordinator
            .reserve_creation_admission(stale, committed)
            .unwrap();
        coordinator
            .transition_creation_admission_if_quiescent(stale, committed, closed)
            .unwrap();
        coordinator.clear_creation_admission(stale, closed).unwrap();
        coordinator
            .reserve_creation_admission(current, committed)
            .unwrap();
        assert_eq!(
            coordinator
                .begin_introduction_for_creation_phase(stale, committed)
                .err(),
            Some(ExecutionRetirementErrorV1::InvalidPid)
        );
        assert!(
            coordinator
                .begin_introduction_for_creation_phase(current, committed)
                .is_ok()
        );

        let reserved = 1;
        let reserved_alias = pid(1, 1);
        coordinator
            .reserve_creation_admission(reserved, committed)
            .unwrap();
        assert!(
            coordinator
                .begin_introduction_for_creation_phase(reserved, committed)
                .is_ok()
        );
        assert_eq!(
            coordinator
                .begin_introduction_for_creation_phase(reserved_alias, committed)
                .err(),
            Some(ExecutionRetirementErrorV1::InvalidPid)
        );
    }

    #[test]
    fn creation_admission_public_operations_reject_noncanonical_pid_aliases() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let committed = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        let creating = abi::proc::ENV_CREATION_PHASE_CREATING;
        let dynamic = pid(2, 6);
        let upper_bit_alias =
            dynamic | (1 << (abi::proc::PID_INDEX_BITS_V1 + abi::proc::PID_GENERATION_BITS_V1));
        let reserved_generation_alias = pid(1, 1);

        for alias in [upper_bit_alias, reserved_generation_alias] {
            assert_eq!(
                coordinator.reserve_creation_admission(alias, committed),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert_eq!(
                coordinator.transition_creation_admission(alias, committed, creating),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert_eq!(
                coordinator.transition_creation_admission_if_quiescent(alias, committed, creating,),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert_eq!(
                coordinator.clear_creation_admission(alias, committed),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert_eq!(
                coordinator.creation_admission_snapshot(alias),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert_eq!(
                coordinator.active_introduction_count(alias),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            );
            assert!(matches!(
                coordinator.begin_introduction_for_creation_phase(alias, committed),
                Err(ExecutionRetirementErrorV1::InvalidPid)
            ));
        }
    }

    #[test]
    fn open_epoch_membership_is_exact_and_ends_with_clear() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 2>::new();
        let topology = TopologyIdentityV2::new(0b0111, 11);
        assert!(!ledger.member_of_open_epoch(7, pid(2, 2)));
        ledger
            .begin(
                7,
                topology,
                retiring(true),
                &ExactPidSetV1::<2>::from_sorted(&[pid(2, 2), pid(2, 3)]).unwrap(),
            )
            .unwrap();
        assert!(ledger.member_of_open_epoch(7, pid(2, 2)));
        assert!(ledger.member_of_open_epoch(7, pid(2, 3)));
        // Another generation of the same slot, another PID, zero and a
        // foreign epoch are never members.
        assert!(!ledger.member_of_open_epoch(7, pid(3, 2)));
        assert!(!ledger.member_of_open_epoch(7, pid(9, 4)));
        assert!(!ledger.member_of_open_epoch(7, 0));
        assert!(!ledger.member_of_open_epoch(8, pid(2, 2)));
        assert!(!ledger.member_of_open_epoch(0, pid(2, 2)));
        ledger.clear(7).unwrap();
        assert!(!ledger.member_of_open_epoch(7, pid(2, 2)));
    }

    #[test]
    fn remote_quiescence_requires_every_online_noncaller_ack() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 2>::new();
        let topology = TopologyIdentityV2::new(0b0111, 11);
        ledger
            .begin(
                7,
                topology,
                retiring(true),
                &ExactPidSetV1::<2>::from_sorted(&[pid(2, 2), pid(2, 3)]).unwrap(),
            )
            .unwrap();
        assert_eq!(
            ledger.status(7, topology, 0),
            Ok(ExecutionRemoteQuiescenceV2::Pending(
                ExecutionRemoteQuiescencePendingV2 {
                    epoch: 7,
                    topology,
                    missing_core_mask: 0b0110,
                }
            ))
        );
        let core_one = ExecutionCoreObservationV2 {
            epoch: 7,
            core: 1,
            pid: pid(9, 4),
            root_phys: 0x4000,
            root_generation: 5,
            safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
        };
        assert_eq!(
            ledger.record(core_one),
            Ok(ExecutionCoreAckOutcomeV2::Recorded)
        );
        assert_eq!(
            ledger.record(core_one),
            Ok(ExecutionCoreAckOutcomeV2::ExactReplay)
        );
        assert_eq!(
            ledger.status(7, topology, 0),
            Ok(ExecutionRemoteQuiescenceV2::Pending(
                ExecutionRemoteQuiescencePendingV2 {
                    epoch: 7,
                    topology,
                    missing_core_mask: 0b0100,
                }
            ))
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 2,
                pid: 0,
                root_phys: 0x8000,
                root_generation: 1,
                safe_point_state: ExecutionSafePointStateV2::RemoteCoreParked,
            }),
            Ok(ExecutionCoreAckOutcomeV2::Recorded)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 2,
                pid: 0,
                root_phys: 0x8000,
                root_generation: 1,
                safe_point_state: ExecutionSafePointStateV2::RemoteCoreParked,
            }),
            Ok(ExecutionCoreAckOutcomeV2::ExactReplay)
        );
        assert_eq!(
            ledger.status(7, topology, 0),
            Ok(ExecutionRemoteQuiescenceV2::Ready)
        );
    }

    #[test]
    fn remote_quiescence_rejects_member_laundering_and_wrong_safe_state() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 2>::new();
        let topology = TopologyIdentityV2::new(0b0011, 3);
        let member = pid(2, 2);
        ledger
            .begin(
                7,
                topology,
                retiring(true),
                &ExactPidSetV1::<1>::from_sorted(&[member]).unwrap(),
            )
            .unwrap();
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: member,
                root_phys: 0xdead_0000,
                root_generation: 99,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Err(ExecutionCoreAckErrorV2::MemberStillExecuting)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: 0,
                root_phys: 0,
                root_generation: 0,
                safe_point_state: ExecutionSafePointStateV2::Transitioning,
            }),
            Err(ExecutionCoreAckErrorV2::WrongSafePointState)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: pid(9, 3),
                root_phys: 0,
                root_generation: 0,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Err(ExecutionCoreAckErrorV2::InvalidObservation)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: pid(9, 3),
                root_phys: 0x4001,
                root_generation: 1,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Err(ExecutionCoreAckErrorV2::InvalidObservation)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: 0,
                root_phys: 0,
                root_generation: 0,
                safe_point_state: ExecutionSafePointStateV2::RemoteCoreParked,
            }),
            Err(ExecutionCoreAckErrorV2::InvalidObservation)
        );
    }

    #[test]
    fn retiring_address_identity_is_validated_and_detach_policy_is_internal() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 1>::new();
        let topology = TopologyIdentityV2::new(0b0011, 5);
        let members = ExactPidSetV1::<1>::from_sorted(&[pid(2, 2)]).unwrap();
        assert_eq!(
            ledger.begin(
                7,
                topology,
                RetiringAddressIdentityV2::new(0, 1, true),
                &members,
            ),
            Err(ExecutionCoreAckErrorV2::InvalidRetiringAddress)
        );
        assert_eq!(
            ledger.begin(
                7,
                topology,
                RetiringAddressIdentityV2::new(0x1001, 1, true),
                &members,
            ),
            Err(ExecutionCoreAckErrorV2::InvalidRetiringAddress)
        );
        assert_eq!(
            ledger.begin(
                7,
                topology,
                RetiringAddressIdentityV2::new(0x1000, 0, true),
                &members,
            ),
            Err(ExecutionCoreAckErrorV2::InvalidRetiringAddress)
        );

        ledger.begin(7, topology, retiring(true), &members).unwrap();
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: pid(9, 3),
                root_phys: 0x1000,
                root_generation: 7,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Err(ExecutionCoreAckErrorV2::RetiringAddressStillInstalled)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 7,
                core: 1,
                pid: 0,
                root_phys: 0x1000,
                root_generation: 7,
                safe_point_state: ExecutionSafePointStateV2::RemoteCoreParked,
            }),
            Err(ExecutionCoreAckErrorV2::RetiringAddressStillInstalled)
        );
        ledger.clear(7).unwrap();

        ledger
            .begin(8, topology, retiring(false), &members)
            .unwrap();
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 8,
                core: 1,
                pid: pid(9, 3),
                root_phys: 0x1000,
                root_generation: 8,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Err(ExecutionCoreAckErrorV2::InvalidObservation)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                epoch: 8,
                core: 1,
                pid: pid(9, 3),
                root_phys: 0x1000,
                root_generation: 7,
                safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
            }),
            Ok(ExecutionCoreAckOutcomeV2::Recorded)
        );
    }

    #[test]
    fn duplicate_ack_requires_the_full_observed_identity() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 1>::new();
        let topology = TopologyIdentityV2::new(0b0011, 4);
        ledger
            .begin(
                7,
                topology,
                retiring(true),
                &ExactPidSetV1::<1>::from_sorted(&[pid(2, 2)]).unwrap(),
            )
            .unwrap();
        let observation = ExecutionCoreObservationV2 {
            epoch: 7,
            core: 1,
            pid: pid(9, 3),
            root_phys: 0x8000,
            root_generation: 12,
            safe_point_state: ExecutionSafePointStateV2::El0ReturnBoundary,
        };
        assert_eq!(
            ledger.record(observation),
            Ok(ExecutionCoreAckOutcomeV2::Recorded)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                root_generation: 13,
                ..observation
            }),
            Err(ExecutionCoreAckErrorV2::ConflictingAck)
        );
        assert_eq!(
            ledger.record(ExecutionCoreObservationV2 {
                root_phys: 0x9000,
                ..observation
            }),
            Err(ExecutionCoreAckErrorV2::ConflictingAck)
        );
    }

    #[test]
    fn same_mask_topology_aba_is_rejected_by_generation() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 1>::new();
        let old_topology = TopologyIdentityV2::new(0b0011, 8);
        let new_topology = TopologyIdentityV2::new(0b0011, 9);
        let members = ExactPidSetV1::<1>::from_sorted(&[pid(2, 2)]).unwrap();
        ledger
            .begin(7, old_topology, retiring(true), &members)
            .unwrap();
        assert_eq!(
            ledger.status(7, new_topology, 0),
            Err(ExecutionCoreAckErrorV2::InvalidTopology)
        );
        ledger.clear(7).unwrap();
        ledger
            .begin(8, new_topology, retiring(true), &members)
            .unwrap();
        assert_eq!(
            ledger.status(8, old_topology, 0),
            Err(ExecutionCoreAckErrorV2::InvalidTopology)
        );
    }

    #[test]
    fn remote_quiescence_ledger_lifecycle_is_epoch_bound() {
        let ledger = ExecutionCoreAckLedgerV2::<4, 1>::new();
        let topology = TopologyIdentityV2::new(0b0001, 1);
        let members = ExactPidSetV1::<1>::from_sorted(&[pid(2, 2)]).unwrap();
        assert_eq!(
            ledger.begin(0, topology, retiring(true), &members),
            Err(ExecutionCoreAckErrorV2::InvalidEpoch)
        );
        assert_eq!(
            ledger.begin(7, TopologyIdentityV2::new(0, 1), retiring(true), &members,),
            Err(ExecutionCoreAckErrorV2::InvalidTopology)
        );
        assert_eq!(
            ledger.begin(
                7,
                TopologyIdentityV2::new(0b0001, 0),
                retiring(true),
                &members,
            ),
            Err(ExecutionCoreAckErrorV2::InvalidTopology)
        );
        ledger.begin(7, topology, retiring(true), &members).unwrap();
        assert_eq!(
            ledger.begin(8, topology, retiring(true), &members),
            Err(ExecutionCoreAckErrorV2::LedgerBusy)
        );
        assert_eq!(ledger.clear(8), Err(ExecutionCoreAckErrorV2::WrongEpoch));
        ledger.clear(7).unwrap();
        assert_eq!(
            ledger.status(7, topology, 0),
            Err(ExecutionCoreAckErrorV2::WrongEpoch)
        );
        ledger.begin(8, topology, retiring(true), &members).unwrap();
        let operation = ledger.acquire_operation(8).unwrap();
        ledger.clear(8).unwrap();
        assert_eq!(
            ledger.begin(9, topology, retiring(true), &members),
            Err(ExecutionCoreAckErrorV2::LedgerBusy)
        );
        drop(operation);
        ledger.begin(9, topology, retiring(true), &members).unwrap();
    }

    #[test]
    fn last_thread_drains_existing_introductions_before_retiring_creation_admission() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let target = pid(1, 6);
        let phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        coordinator
            .reserve_creation_admission(target, phase)
            .unwrap();
        let peer = coordinator
            .begin_introduction_for_creation_phase(target, phase)
            .unwrap();
        assert_eq!(
            coordinator.transition_creation_admission_if_quiescent(target, phase, u8::MAX),
            Err(ExecutionRetirementErrorV1::CreationIntroductionsActive { active_count: 1 })
        );
        let fence = coordinator
            .reserve(ExactPidSetV1::<1>::from_sorted(&[target]).unwrap())
            .unwrap();
        assert!(matches!(
            fence.drain_status(fence.epoch()),
            Ok(ExecutionSetRetirementDrainV1::Pending(_))
        ));
        assert_eq!(
            coordinator.begin_introduction(target).err(),
            Some(ExecutionRetirementErrorV1::FenceConflict)
        );
        drop(peer);
        assert_eq!(
            fence.drain_status(fence.epoch()),
            Ok(ExecutionSetRetirementDrainV1::Ready)
        );
        coordinator
            .transition_creation_admission_if_quiescent(target, phase, u8::MAX)
            .unwrap();
    }

    #[test]
    fn global_epoch_excludes_even_disjoint_simultaneous_reservations() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let first = coordinator
            .reserve(ExactPidSetV1::<1>::from_sorted(&[pid(1, 1)]).unwrap())
            .unwrap();
        assert!(coordinator.retains_epoch(first.epoch()));
        assert!(!coordinator.retains_epoch(0));
        assert!(matches!(
            coordinator.reserve(ExactPidSetV1::<1>::from_sorted(&[pid(1, 7)]).unwrap()),
            Err(ExecutionRetirementErrorV1::ActiveRetirementEpoch { epoch }) if epoch == first.epoch()
        ));
        drop(first);
        assert!(
            coordinator
                .reserve(ExactPidSetV1::<1>::from_sorted(&[pid(1, 7)]).unwrap())
                .is_ok()
        );
    }

    #[test]
    fn published_slot_fence_denies_same_and_different_generations_until_abort() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        let stale = pid(3, 2);
        let current = pid(4, 2);
        let mut reservation = coordinator
            .reserve(ExactPidSetV1::<1>::from_sorted(&[stale]).unwrap())
            .unwrap();
        assert_eq!(
            coordinator.begin_introduction(stale).err(),
            Some(ExecutionRetirementErrorV1::FenceConflict)
        );
        assert_eq!(
            coordinator.begin_introduction(current).err(),
            Some(ExecutionRetirementErrorV1::FenceConflict)
        );
        assert_eq!(
            reservation.drain_status(reservation.epoch()),
            Ok(ExecutionSetRetirementDrainV1::Ready)
        );
        reservation.abort(reservation.epoch()).unwrap();
        assert!(coordinator.begin_introduction(stale).is_ok());
        assert!(coordinator.begin_introduction(current).is_ok());
    }

    #[test]
    fn epoch_and_counter_exhaustion_fail_closed() {
        let coordinator = ExecutionSetRetirementV1::<8>::new();
        coordinator.force_last_epoch(u32::MAX);
        assert!(matches!(
            coordinator.reserve(ExactPidSetV1::<1>::from_sorted(&[pid(1, 1)]).unwrap()),
            Err(ExecutionRetirementErrorV1::EpochExhausted)
        ));

        let coordinator = ExecutionSetRetirementV1::<8>::new();
        coordinator.force_active_counter(2, u32::MAX);
        assert!(matches!(
            coordinator.begin_introduction(pid(1, 2)),
            Err(ExecutionRetirementErrorV1::CounterExhausted)
        ));
    }
}
