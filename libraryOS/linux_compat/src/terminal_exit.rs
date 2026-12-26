//! Linux-owned policy contract for one-shot thread-group termination.
//!
//! This module deliberately contains no process-release mechanism. It turns a
//! Linux thread-group decision into a bounded exact-generation intent that a
//! later compositor can bind to policy-free Kernel terminal receipts.
//! Malformed group metadata and foreign-caller destruction are rejected before
//! any externally visible mutation.

use abi::proc::{
    PID_RESERVED_SERVICE_BOUND_V1, PID_SLOT_COUNT_V1, is_dynamic_pid_v1, pid_generation_v1,
    pid_layout_is_valid_v1, pid_slot_v1,
};
use core::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const LINUX_TERMINAL_EXIT_CAPACITY: usize = PID_SLOT_COUNT_V1 - PID_RESERVED_SERVICE_BOUND_V1;
const LINUX_TERMINAL_EXIT_SLOT_WORDS: usize = PID_SLOT_COUNT_V1 / u64::BITS as usize;

const fn is_reserved_pid(pid: u32) -> bool {
    pid_slot_v1(pid) < PID_RESERVED_SERVICE_BOUND_V1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExactPidSliceErrorV1 {
    EmptySet,
    CapacityExceeded,
    InvalidPid,
    UnsortedOrDuplicatePid,
    DuplicateSlot,
}

fn validate_exact_pid_slice(pids: &[u32]) -> Result<(), ExactPidSliceErrorV1> {
    if pids.is_empty() {
        return Err(ExactPidSliceErrorV1::EmptySet);
    }
    if pids.len() > LINUX_TERMINAL_EXIT_CAPACITY {
        return Err(ExactPidSliceErrorV1::CapacityExceeded);
    }

    let mut seen_slots = [0u64; LINUX_TERMINAL_EXIT_SLOT_WORDS];
    let mut index = 0;
    while index < pids.len() {
        let pid = pids[index];
        if pid == 0 || !pid_layout_is_valid_v1(pid) || pid_generation_v1(pid) == 0 {
            return Err(ExactPidSliceErrorV1::InvalidPid);
        }
        if index > 0 && pids[index - 1] >= pid {
            return Err(ExactPidSliceErrorV1::UnsortedOrDuplicatePid);
        }
        let slot = pid_slot_v1(pid);
        let word = slot / u64::BITS as usize;
        let mask = 1u64 << (slot % u64::BITS as usize);
        if seen_slots[word] & mask != 0 {
            return Err(ExactPidSliceErrorV1::DuplicateSlot);
        }
        seen_slots[word] |= mask;
        index += 1;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxThreadGroupExitOriginV1 {
    ExitGroup,
    CurrentFault,
    SignalTermination,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxParentExitDispositionV1 {
    LiveDynamic,
    /// Existing Linux personality metadata uses PID 1 when no dynamic Linux
    /// parent owns wait/SIGCHLD state. This is a placeholder, not signal
    /// authority over the reserved OrchestratorOS process.
    InitReaperPlaceholder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxThreadGroupExitIntentErrorV1 {
    InvalidCaller,
    InvalidTarget,
    InvalidLeader,
    InvalidParent,
    InvalidProcessGroup,
    InvalidMembers(ExactPidSliceErrorV1),
    InvalidRootMembers(ExactPidSliceErrorV1),
    ReservedMember,
    TargetNotMember,
    CallerNotMember,
    GroupNotContainedInRoot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxThreadGroupExitIntentInputV1<'a> {
    pub origin: LinuxThreadGroupExitOriginV1,
    pub caller_pid: u32,
    pub target_pid: u32,
    pub tgid: u32,
    pub parent_pid: u32,
    pub process_group: u32,
    pub status: i32,
    pub members: &'a [u32],
    pub root_members: &'a [u32],
}

/// Borrowed Linux policy validated before reversible terminal preparation.
///
/// `status_owner_pid` is always the exact TGID generation. A later static
/// journal must copy the exact slices before releasing source-state custody;
/// this value intentionally remains pointer-sized and never places a maximum
/// PID table on a constrained execution stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxThreadGroupExitIntentV1<'a> {
    origin: LinuxThreadGroupExitOriginV1,
    caller_pid: u32,
    target_pid: u32,
    tgid: u32,
    parent_pid: u32,
    parent_disposition: LinuxParentExitDispositionV1,
    process_group: u32,
    status: i32,
    members: &'a [u32],
    root_members: &'a [u32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxThreadGroupExitDeferredV1 {
    target_pid: u32,
    tgid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxThreadGroupExitAdmissionV1<'a> {
    Ready(LinuxThreadGroupExitIntentV1<'a>),
    DeferredForeignTarget(LinuxThreadGroupExitDeferredV1),
}

/// Policy-free retirement receipt view supplied by the Kernel mechanism.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionRetiringSetViewV1<'a> {
    pub epoch: u32,
    pub members: &'a [u32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxTerminalFrontierIdentityV1 {
    pub epoch: u32,
    pub caller_core: usize,
    pub caller_pid: u32,
    pub transition_nonce: u64,
}

/// Exact one-shot publication key. Explicit fields, rather than a digest, are
/// the deduplication authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxThreadGroupExitPublicationKeyV1 {
    pub epoch: u32,
    pub caller_core: usize,
    pub caller_pid: u32,
    pub transition_nonce: u64,
    pub status_owner_pid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxThreadGroupExitBindErrorV1 {
    InvalidTerminalIdentity,
    CallerMismatch,
    MemberMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundLinuxThreadGroupExitIntentV1<'a> {
    intent: LinuxThreadGroupExitIntentV1<'a>,
    terminal: LinuxTerminalFrontierIdentityV1,
}

impl<'a> LinuxThreadGroupExitIntentV1<'a> {
    pub fn stage(
        input: LinuxThreadGroupExitIntentInputV1<'a>,
    ) -> Result<LinuxThreadGroupExitAdmissionV1<'a>, LinuxThreadGroupExitIntentErrorV1> {
        if !is_dynamic_pid_v1(input.caller_pid) {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidCaller);
        }
        if !is_dynamic_pid_v1(input.target_pid) {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidTarget);
        }
        if !is_dynamic_pid_v1(input.tgid) {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidLeader);
        }
        if input.parent_pid == 0 || input.parent_pid == input.tgid {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidParent);
        }
        let parent_disposition = if input.parent_pid == 1 {
            LinuxParentExitDispositionV1::InitReaperPlaceholder
        } else if is_dynamic_pid_v1(input.parent_pid) {
            LinuxParentExitDispositionV1::LiveDynamic
        } else {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidParent);
        };
        if !is_dynamic_pid_v1(input.process_group) {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidProcessGroup);
        }

        validate_exact_pid_slice(input.members)
            .map_err(LinuxThreadGroupExitIntentErrorV1::InvalidMembers)?;
        validate_exact_pid_slice(input.root_members)
            .map_err(LinuxThreadGroupExitIntentErrorV1::InvalidRootMembers)?;
        if input
            .members
            .iter()
            .chain(input.root_members.iter())
            .copied()
            .any(is_reserved_pid)
        {
            return Err(LinuxThreadGroupExitIntentErrorV1::ReservedMember);
        }
        if input.members.binary_search(&input.target_pid).is_err() {
            return Err(LinuxThreadGroupExitIntentErrorV1::TargetNotMember);
        }
        if input.members.binary_search(&input.tgid).is_err() {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidLeader);
        }
        if input
            .members
            .iter()
            .any(|pid| input.root_members.binary_search(pid).is_err())
        {
            return Err(LinuxThreadGroupExitIntentErrorV1::GroupNotContainedInRoot);
        }

        let caller_is_member = input.members.binary_search(&input.caller_pid).is_ok();
        if !caller_is_member {
            if input.origin == LinuxThreadGroupExitOriginV1::SignalTermination {
                return Ok(LinuxThreadGroupExitAdmissionV1::DeferredForeignTarget(
                    LinuxThreadGroupExitDeferredV1 {
                        target_pid: input.target_pid,
                        tgid: input.tgid,
                    },
                ));
            }
            return Err(LinuxThreadGroupExitIntentErrorV1::CallerNotMember);
        }
        if matches!(
            input.origin,
            LinuxThreadGroupExitOriginV1::ExitGroup | LinuxThreadGroupExitOriginV1::CurrentFault
        ) && input.caller_pid != input.target_pid
        {
            return Err(LinuxThreadGroupExitIntentErrorV1::InvalidTarget);
        }

        Ok(LinuxThreadGroupExitAdmissionV1::Ready(Self {
            origin: input.origin,
            caller_pid: input.caller_pid,
            target_pid: input.target_pid,
            tgid: input.tgid,
            parent_pid: input.parent_pid,
            parent_disposition,
            process_group: input.process_group,
            status: input.status,
            members: input.members,
            root_members: input.root_members,
        }))
    }

    pub const fn origin(&self) -> LinuxThreadGroupExitOriginV1 {
        self.origin
    }

    pub const fn caller_pid(&self) -> u32 {
        self.caller_pid
    }

    pub const fn target_pid(&self) -> u32 {
        self.target_pid
    }

    pub const fn status_owner_pid(&self) -> u32 {
        self.tgid
    }

    pub const fn parent_pid(&self) -> u32 {
        self.parent_pid
    }

    pub const fn parent_disposition(&self) -> LinuxParentExitDispositionV1 {
        self.parent_disposition
    }

    pub const fn process_group(&self) -> u32 {
        self.process_group
    }

    pub const fn status(&self) -> i32 {
        self.status
    }

    pub const fn members(&self) -> &[u32] {
        self.members
    }

    pub const fn root_members(&self) -> &[u32] {
        self.root_members
    }

    pub fn bind_terminal(
        self,
        retiring: ExecutionRetiringSetViewV1<'_>,
        terminal: LinuxTerminalFrontierIdentityV1,
    ) -> Result<BoundLinuxThreadGroupExitIntentV1<'a>, LinuxThreadGroupExitBindErrorV1> {
        if terminal.epoch == 0 || terminal.transition_nonce == 0 {
            return Err(LinuxThreadGroupExitBindErrorV1::InvalidTerminalIdentity);
        }
        if terminal.caller_pid != self.caller_pid
            || self.members.binary_search(&terminal.caller_pid).is_err()
        {
            return Err(LinuxThreadGroupExitBindErrorV1::CallerMismatch);
        }
        if retiring.epoch != terminal.epoch || retiring.members != self.members {
            return Err(LinuxThreadGroupExitBindErrorV1::MemberMismatch);
        }
        Ok(BoundLinuxThreadGroupExitIntentV1 {
            intent: self,
            terminal,
        })
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

impl LinuxThreadGroupExitDeferredV1 {
    pub const fn target_pid(&self) -> u32 {
        self.target_pid
    }

    pub const fn tgid(&self) -> u32 {
        self.tgid
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }
}

impl<'a> BoundLinuxThreadGroupExitIntentV1<'a> {
    pub const fn intent(&self) -> &LinuxThreadGroupExitIntentV1<'a> {
        &self.intent
    }

    pub const fn publication_key(&self) -> LinuxThreadGroupExitPublicationKeyV1 {
        LinuxThreadGroupExitPublicationKeyV1 {
            epoch: self.terminal.epoch,
            caller_core: self.terminal.caller_core,
            caller_pid: self.terminal.caller_pid,
            transition_nonce: self.terminal.transition_nonce,
            status_owner_pid: self.intent.tgid,
        }
    }

    /// Starts the sole TGID drain from an exact policy intent already bound
    /// to the policy-free execution-retirement frontier identity.
    #[cfg(test)]
    pub(super) fn begin_group_state_drain(
        self,
        live: LinuxTgidLiveIdentityV1,
    ) -> Result<LinuxTgidPreparingTokenV1, LinuxTgidFenceErrorV1> {
        if live.tgid != self.intent.tgid {
            return Err(LinuxTgidFenceErrorV1::StaleGeneration);
        }
        let publication_key = self.publication_key();
        LINUX_TGID_GENERATION_FENCE_V1.begin_preparing(live, publication_key, self.intent.status)
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

const TGID_FENCE_OWNER_INITIALIZING_V1: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LinuxTgidFenceStateV1 {
    Live = 0,
    Preparing = 1,
    Terminal = 2,
    Aborting = 3,
    Reaping = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxTgidFenceErrorV1 {
    InvalidTgid,
    InvalidEpoch,
    InvalidTransitionNonce,
    SlotInitializing,
    StaleGeneration,
    AlreadyInstalled,
    EpochExhausted,
    AdmissionClosed,
    ActiveOperationOverflow,
    TokenMismatch,
    TerminalFrontierCrossed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxTgidLiveIdentityV1 {
    pub tgid: u32,
    pub epoch: u32,
}

struct LinuxTgidFenceSlotV1 {
    admission: spin::RwLock<()>,
    owner_tgid: AtomicU32,
    epoch: AtomicU32,
    state: AtomicU8,
    active_ops: AtomicU32,
    transition_nonce: AtomicU64,
}

impl LinuxTgidFenceSlotV1 {
    const fn new() -> Self {
        Self {
            admission: spin::RwLock::new(()),
            owner_tgid: AtomicU32::new(0),
            epoch: AtomicU32::new(0),
            state: AtomicU8::new(LinuxTgidFenceStateV1::Live as u8),
            active_ops: AtomicU32::new(0),
            transition_nonce: AtomicU64::new(0),
        }
    }
}

/// LibOS-owned generation fence for Linux thread-group state.
///
/// The fixed PID-indexed slots are mechanism local to the Linux personality.
/// An admitted operation increments `active_ops`, then rechecks exact owner,
/// epoch, and LIVE state before it may touch group state. PREPARING closes new
/// admissions and only advances after the active count reaches zero. Every
/// `state` / `active_ops` handshake operation is SeqCst so ARM observes one
/// admission-linearization order; immutable identity publication remains
/// Acquire/Release.
pub struct LinuxTgidGenerationFenceV1 {
    slots: [LinuxTgidFenceSlotV1; PID_SLOT_COUNT_V1],
}

static LINUX_TGID_GENERATION_FENCE_V1: LinuxTgidGenerationFenceV1 =
    LinuxTgidGenerationFenceV1::new();

pub fn linux_tgid_generation_fence_v1() -> &'static LinuxTgidGenerationFenceV1 {
    &LINUX_TGID_GENERATION_FENCE_V1
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "PREPARING custody must be drained or aborted explicitly"]
pub struct LinuxTgidPreparingTokenV1 {
    slot: usize,
    tgid: u32,
    epoch: u32,
    transition_nonce: u64,
    publication_key: LinuxThreadGroupExitPublicationKeyV1,
    status: i32,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "drained PREPARING custody must be prepared or aborted explicitly"]
pub struct LinuxTgidDrainedPreparingTokenV1 {
    slot: usize,
    tgid: u32,
    epoch: u32,
    transition_nonce: u64,
    publication_key: LinuxThreadGroupExitPublicationKeyV1,
    status: i32,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "drain outcome carries the sole PREPARING or drained custody"]
pub enum LinuxTgidDrainAttemptV1 {
    Drained(LinuxTgidDrainedPreparingTokenV1),
    Pending {
        token: LinuxTgidPreparingTokenV1,
        active_ops: u32,
    },
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "abort failure retains the sole lifecycle token"]
pub struct LinuxTgidAbortFailureV1<T> {
    token: T,
    pub error: LinuxTgidFenceErrorV1,
}

impl<T> LinuxTgidAbortFailureV1<T> {
    pub fn into_token(self) -> T {
        self.token
    }
}

#[derive(Debug, PartialEq, Eq)]
struct LinuxTgidTerminalTokenV1 {
    slot: usize,
    tgid: u32,
    epoch: u32,
    transition_nonce: u64,
    publication_key: LinuxThreadGroupExitPublicationKeyV1,
    status: i32,
}

pub struct LinuxTgidOperationGuardV1<'a> {
    slot: &'a LinuxTgidFenceSlotV1,
}

impl Drop for LinuxTgidOperationGuardV1<'_> {
    fn drop(&mut self) {
        let previous = self.slot.active_ops.fetch_sub(1, Ordering::SeqCst);
        debug_assert!(previous > 0);
    }
}

impl LinuxTgidPreparingTokenV1 {
    /// Consumes PREPARING custody and returns it on the typed pending path.
    /// Once Drained is returned, PREPARING plus SeqCst `active_ops == 0`
    /// permanently excludes new Linux group-state operations.
    pub fn try_seal_drained(self) -> Result<LinuxTgidDrainAttemptV1, LinuxTgidFenceErrorV1> {
        LINUX_TGID_GENERATION_FENCE_V1.try_seal_drained(self)
    }

    pub fn abort(self) -> Result<(), LinuxTgidAbortFailureV1<Self>> {
        match LINUX_TGID_GENERATION_FENCE_V1.abort_preparing_identity(
            self.slot,
            self.tgid,
            self.epoch,
            self.transition_nonce,
        ) {
            Ok(()) => Ok(()),
            Err(error) => Err(LinuxTgidAbortFailureV1 { token: self, error }),
        }
    }
}

impl LinuxTgidDrainedPreparingTokenV1 {
    pub(crate) const fn live_identity(&self) -> LinuxTgidLiveIdentityV1 {
        LinuxTgidLiveIdentityV1 {
            tgid: self.tgid,
            epoch: self.epoch,
        }
    }

    pub fn reserve_exit_record(
        self,
    ) -> Result<PreparedLinuxThreadGroupExitV1, LinuxPrepareExitFailureV1> {
        match LINUX_LEADER_EXIT_RECORDS_V1.reserve(&self) {
            Ok(reservation) => Ok(PreparedLinuxThreadGroupExitV1 {
                drained: self,
                reservation,
            }),
            Err(error) => Err(LinuxPrepareExitFailureV1 {
                drained: self,
                error,
            }),
        }
    }

    pub fn abort(self) -> Result<(), LinuxTgidAbortFailureV1<Self>> {
        match LINUX_TGID_GENERATION_FENCE_V1.abort_preparing_identity(
            self.slot,
            self.tgid,
            self.epoch,
            self.transition_nonce,
        ) {
            Ok(()) => Ok(()),
            Err(error) => Err(LinuxTgidAbortFailureV1 { token: self, error }),
        }
    }
}

impl LinuxTgidGenerationFenceV1 {
    const fn new() -> Self {
        Self {
            slots: [const { LinuxTgidFenceSlotV1::new() }; PID_SLOT_COUNT_V1],
        }
    }

    pub(super) fn prepare_pristine_absent_reclaim(
        &self,
        absent: &crate::process_lifecycle::RetiredPristineInitialRegistrationV1,
    ) -> Result<PristineAbsentFenceReclaimV1<'_>, LinuxTgidFenceErrorV1> {
        let identity = absent.identity();
        validate_tgid_identity(identity.tgid, identity.epoch)?;
        let slot = &self.slots[pid_slot_v1(identity.tgid)];
        let admission = slot
            .admission
            .try_write()
            .ok_or(LinuxTgidFenceErrorV1::AdmissionClosed)?;
        if slot.owner_tgid.load(Ordering::Acquire) != identity.tgid
            || slot.epoch.load(Ordering::Acquire) != identity.epoch
            || slot.transition_nonce.load(Ordering::Acquire) != 0
        {
            return Err(LinuxTgidFenceErrorV1::StaleGeneration);
        }
        slot.state
            .compare_exchange(
                LinuxTgidFenceStateV1::Live as u8,
                LinuxTgidFenceStateV1::Reaping as u8,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map_err(|_| LinuxTgidFenceErrorV1::AdmissionClosed)?;
        let owner = PristineAbsentFenceReclaimV1 {
            slot,
            identity,
            _admission: admission,
            committed: false,
        };
        if slot.active_ops.load(Ordering::SeqCst) != 0 {
            return Err(LinuxTgidFenceErrorV1::AdmissionClosed);
        }
        Ok(owner)
    }

    pub fn install_live(
        &self,
        tgid: u32,
    ) -> Result<LinuxTgidLiveIdentityV1, LinuxTgidFenceErrorV1> {
        validate_dynamic_tgid(tgid)?;
        let slot = &self.slots[pid_slot_v1(tgid)];
        let _admission = slot
            .admission
            .try_write()
            .ok_or(LinuxTgidFenceErrorV1::AdmissionClosed)?;
        loop {
            let owner = slot.owner_tgid.load(Ordering::Acquire);
            if owner == tgid {
                return Err(LinuxTgidFenceErrorV1::AlreadyInstalled);
            }
            if owner == TGID_FENCE_OWNER_INITIALIZING_V1 {
                return Err(LinuxTgidFenceErrorV1::SlotInitializing);
            }
            if owner != 0 {
                return Err(LinuxTgidFenceErrorV1::StaleGeneration);
            }
            if slot
                .owner_tgid
                .compare_exchange(
                    0,
                    TGID_FENCE_OWNER_INITIALIZING_V1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }
            let Some(epoch) = slot.epoch.load(Ordering::Relaxed).checked_add(1) else {
                slot.owner_tgid.store(0, Ordering::Release);
                return Err(LinuxTgidFenceErrorV1::EpochExhausted);
            };
            slot.epoch.store(epoch, Ordering::Relaxed);
            slot.active_ops.store(0, Ordering::SeqCst);
            slot.transition_nonce.store(0, Ordering::Relaxed);
            slot.state
                .store(LinuxTgidFenceStateV1::Live as u8, Ordering::SeqCst);
            slot.owner_tgid.store(tgid, Ordering::Release);
            return Ok(LinuxTgidLiveIdentityV1 { tgid, epoch });
        }
    }

    pub fn admit_operation(
        &self,
        tgid: u32,
        epoch: u32,
    ) -> Result<LinuxTgidOperationGuardV1<'_>, LinuxTgidFenceErrorV1> {
        validate_tgid_identity(tgid, epoch)?;
        let slot = &self.slots[pid_slot_v1(tgid)];
        let _admission = slot
            .admission
            .try_read()
            .ok_or(LinuxTgidFenceErrorV1::AdmissionClosed)?;
        if slot.owner_tgid.load(Ordering::Acquire) != tgid
            || slot.epoch.load(Ordering::Acquire) != epoch
        {
            return Err(LinuxTgidFenceErrorV1::StaleGeneration);
        }
        if slot.state.load(Ordering::SeqCst) != LinuxTgidFenceStateV1::Live as u8 {
            return Err(LinuxTgidFenceErrorV1::AdmissionClosed);
        }
        slot.active_ops
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |active| {
                active.checked_add(1)
            })
            .map_err(|_| LinuxTgidFenceErrorV1::ActiveOperationOverflow)?;
        if slot.owner_tgid.load(Ordering::Acquire) != tgid
            || slot.epoch.load(Ordering::Acquire) != epoch
            || slot.state.load(Ordering::SeqCst) != LinuxTgidFenceStateV1::Live as u8
        {
            slot.active_ops.fetch_sub(1, Ordering::SeqCst);
            return Err(LinuxTgidFenceErrorV1::AdmissionClosed);
        }
        Ok(LinuxTgidOperationGuardV1 { slot })
    }

    #[cfg(test)]
    fn begin_preparing(
        &self,
        live: LinuxTgidLiveIdentityV1,
        publication_key: LinuxThreadGroupExitPublicationKeyV1,
        status: i32,
    ) -> Result<LinuxTgidPreparingTokenV1, LinuxTgidFenceErrorV1> {
        let tgid = live.tgid;
        let epoch = live.epoch;
        let transition_nonce = publication_key.transition_nonce;
        validate_tgid_identity(tgid, epoch)?;
        if transition_nonce == 0 {
            return Err(LinuxTgidFenceErrorV1::InvalidTransitionNonce);
        }
        if publication_key.status_owner_pid != tgid {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        let slot_index = pid_slot_v1(tgid);
        let slot = &self.slots[slot_index];
        if slot.owner_tgid.load(Ordering::Acquire) != tgid
            || slot.epoch.load(Ordering::Acquire) != epoch
        {
            return Err(LinuxTgidFenceErrorV1::StaleGeneration);
        }
        slot.state
            .compare_exchange(
                LinuxTgidFenceStateV1::Live as u8,
                LinuxTgidFenceStateV1::Preparing as u8,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map_err(|state| {
                if state == LinuxTgidFenceStateV1::Terminal as u8 {
                    LinuxTgidFenceErrorV1::TerminalFrontierCrossed
                } else {
                    LinuxTgidFenceErrorV1::AdmissionClosed
                }
            })?;
        slot.transition_nonce
            .store(transition_nonce, Ordering::Release);
        Ok(LinuxTgidPreparingTokenV1 {
            slot: slot_index,
            tgid,
            epoch,
            transition_nonce,
            publication_key,
            status,
        })
    }

    fn try_seal_drained(
        &self,
        token: LinuxTgidPreparingTokenV1,
    ) -> Result<LinuxTgidDrainAttemptV1, LinuxTgidFenceErrorV1> {
        let slot = self.validate_preparing_token(&token)?;
        if slot.state.load(Ordering::SeqCst) != LinuxTgidFenceStateV1::Preparing as u8 {
            return Err(LinuxTgidFenceErrorV1::AdmissionClosed);
        }
        let active = slot.active_ops.load(Ordering::SeqCst);
        if active == 0 {
            Ok(LinuxTgidDrainAttemptV1::Drained(
                LinuxTgidDrainedPreparingTokenV1 {
                    slot: token.slot,
                    tgid: token.tgid,
                    epoch: token.epoch,
                    transition_nonce: token.transition_nonce,
                    publication_key: token.publication_key,
                    status: token.status,
                },
            ))
        } else {
            Ok(LinuxTgidDrainAttemptV1::Pending {
                token,
                active_ops: active,
            })
        }
    }

    fn abort_preparing_identity(
        &self,
        token_slot: usize,
        token_tgid: u32,
        token_epoch: u32,
        transition_nonce: u64,
    ) -> Result<(), LinuxTgidFenceErrorV1> {
        let slot = self.validate_preparing_identity(
            token_slot,
            token_tgid,
            token_epoch,
            transition_nonce,
        )?;
        slot.state
            .compare_exchange(
                LinuxTgidFenceStateV1::Preparing as u8,
                LinuxTgidFenceStateV1::Aborting as u8,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map_err(|state| {
                if state == LinuxTgidFenceStateV1::Terminal as u8 {
                    LinuxTgidFenceErrorV1::TerminalFrontierCrossed
                } else {
                    LinuxTgidFenceErrorV1::AdmissionClosed
                }
            })?;
        slot.transition_nonce.store(0, Ordering::Release);
        slot.state
            .store(LinuxTgidFenceStateV1::Live as u8, Ordering::SeqCst);
        Ok(())
    }

    fn cross_terminal_frontier(
        &self,
        token: &LinuxTgidDrainedPreparingTokenV1,
    ) -> Result<LinuxTgidTerminalTokenV1, LinuxTgidFenceErrorV1> {
        let slot = self.validate_drained_token(token)?;
        slot.state
            .compare_exchange(
                LinuxTgidFenceStateV1::Preparing as u8,
                LinuxTgidFenceStateV1::Terminal as u8,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map_err(|_| LinuxTgidFenceErrorV1::AdmissionClosed)?;
        Ok(LinuxTgidTerminalTokenV1 {
            slot: token.slot,
            tgid: token.tgid,
            epoch: token.epoch,
            transition_nonce: token.transition_nonce,
            publication_key: token.publication_key,
            status: token.status,
        })
    }

    fn validate_preparing_token(
        &self,
        token: &LinuxTgidPreparingTokenV1,
    ) -> Result<&LinuxTgidFenceSlotV1, LinuxTgidFenceErrorV1> {
        self.validate_preparing_identity(
            token.slot,
            token.tgid,
            token.epoch,
            token.transition_nonce,
        )
    }

    fn validate_preparing_identity(
        &self,
        token_slot: usize,
        token_tgid: u32,
        token_epoch: u32,
        transition_nonce: u64,
    ) -> Result<&LinuxTgidFenceSlotV1, LinuxTgidFenceErrorV1> {
        if token_slot >= PID_SLOT_COUNT_V1 || token_slot != pid_slot_v1(token_tgid) {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        let slot = &self.slots[token_slot];
        if slot.owner_tgid.load(Ordering::Acquire) != token_tgid
            || slot.epoch.load(Ordering::Acquire) != token_epoch
            || slot.transition_nonce.load(Ordering::Acquire) != transition_nonce
        {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        Ok(slot)
    }

    fn validate_drained_token(
        &self,
        token: &LinuxTgidDrainedPreparingTokenV1,
    ) -> Result<&LinuxTgidFenceSlotV1, LinuxTgidFenceErrorV1> {
        let slot = self.validate_preparing_identity(
            token.slot,
            token.tgid,
            token.epoch,
            token.transition_nonce,
        )?;
        if slot.state.load(Ordering::SeqCst) != LinuxTgidFenceStateV1::Preparing as u8
            || slot.active_ops.load(Ordering::SeqCst) != 0
        {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        Ok(slot)
    }

    fn validate_terminal_token(
        &self,
        token: &LinuxTgidTerminalTokenV1,
    ) -> Result<&LinuxTgidFenceSlotV1, LinuxTgidFenceErrorV1> {
        if token.slot >= PID_SLOT_COUNT_V1 || token.slot != pid_slot_v1(token.tgid) {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        let slot = &self.slots[token.slot];
        if slot.owner_tgid.load(Ordering::Acquire) != token.tgid
            || slot.epoch.load(Ordering::Acquire) != token.epoch
            || slot.transition_nonce.load(Ordering::Acquire) != token.transition_nonce
            || slot.state.load(Ordering::SeqCst) != LinuxTgidFenceStateV1::Terminal as u8
        {
            return Err(LinuxTgidFenceErrorV1::TokenMismatch);
        }
        Ok(slot)
    }
}

/// Holds admission exclusion across the registry clear and owner release.
#[must_use]
pub(super) struct PristineAbsentFenceReclaimV1<'a> {
    slot: &'a LinuxTgidFenceSlotV1,
    identity: LinuxTgidLiveIdentityV1,
    _admission: spin::RwLockWriteGuard<'a, ()>,
    committed: bool,
}
impl PristineAbsentFenceReclaimV1<'_> {
    pub(super) fn commit_infallible(mut self) {
        debug_assert_eq!(
            self.slot.owner_tgid.load(Ordering::Acquire),
            self.identity.tgid
        );
        debug_assert_eq!(self.slot.active_ops.load(Ordering::SeqCst), 0);
        // Preserve the epoch counter. The next install advances it before LIVE.
        self.slot.owner_tgid.store(0, Ordering::Release);
        self.committed = true;
    }
}
impl Drop for PristineAbsentFenceReclaimV1<'_> {
    fn drop(&mut self) {
        if !self.committed {
            // The exclusive admission guard still excludes generation changes.
            self.slot
                .state
                .store(LinuxTgidFenceStateV1::Live as u8, Ordering::SeqCst);
        }
    }
}

fn validate_tgid_identity(tgid: u32, epoch: u32) -> Result<(), LinuxTgidFenceErrorV1> {
    validate_dynamic_tgid(tgid)?;
    if epoch == 0 {
        return Err(LinuxTgidFenceErrorV1::InvalidEpoch);
    }
    Ok(())
}

fn validate_dynamic_tgid(tgid: u32) -> Result<(), LinuxTgidFenceErrorV1> {
    if !is_dynamic_pid_v1(tgid) {
        return Err(LinuxTgidFenceErrorV1::InvalidTgid);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LinuxLeaderExitRecordStateV1 {
    Empty = 0,
    Reserved = 1,
    Committed = 2,
    Aborting = 3,
    Reaping = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxLeaderExitRecordErrorV1 {
    InvalidLeader,
    InvalidPublicationKey,
    StaleGeneration,
    SlotNotEmpty,
    DuplicateCommit,
    TokenMismatch,
    FenceTokenMismatch,
    InconsistentState,
    PublicationSequenceExhausted,
}

struct LinuxLeaderExitRecordSlotV1 {
    state: AtomicU8,
    publication_seq: AtomicU64,
    leader_pid: AtomicU32,
    fence_epoch: AtomicU32,
    epoch: AtomicU32,
    caller_core: AtomicUsize,
    caller_pid: AtomicU32,
    transition_nonce: AtomicU64,
    status: AtomicI32,
}

impl LinuxLeaderExitRecordSlotV1 {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(LinuxLeaderExitRecordStateV1::Empty as u8),
            publication_seq: AtomicU64::new(0),
            leader_pid: AtomicU32::new(0),
            fence_epoch: AtomicU32::new(0),
            epoch: AtomicU32::new(0),
            caller_core: AtomicUsize::new(0),
            caller_pid: AtomicU32::new(0),
            transition_nonce: AtomicU64::new(0),
            status: AtomicI32::new(0),
        }
    }
}

/// Fixed leader-PID-indexed exit records. RESERVED records are intentionally
/// invisible until the composite Terminal owner commits them. The monotonic
/// per-slot `publication_seq` is never cleared, so a Copy publication key is
/// not sufficient read or reap authority after PID-slot reuse.
pub struct LinuxLeaderExitRecordsV1 {
    slots: [LinuxLeaderExitRecordSlotV1; PID_SLOT_COUNT_V1],
}

static LINUX_LEADER_EXIT_RECORDS_V1: LinuxLeaderExitRecordsV1 = LinuxLeaderExitRecordsV1::new();

#[derive(Debug, PartialEq, Eq)]
pub struct LinuxLeaderExitReservationV1 {
    slot: usize,
    publication_seq: u64,
    fence_epoch: u32,
    key: LinuxThreadGroupExitPublicationKeyV1,
    status: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxLeaderExitRecordV1 {
    pub key: LinuxThreadGroupExitPublicationKeyV1,
    pub publication_seq: u64,
    pub status: i32,
}

impl LinuxLeaderExitRecordV1 {
    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "prepare failure retains drained TGID custody"]
pub struct LinuxPrepareExitFailureV1 {
    drained: LinuxTgidDrainedPreparingTokenV1,
    pub error: LinuxLeaderExitRecordErrorV1,
}

impl LinuxPrepareExitFailureV1 {
    pub fn into_drained(self) -> LinuxTgidDrainedPreparingTokenV1 {
        self.drained
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "prepared exit custody must be aborted or cross the terminal frontier explicitly"]
pub struct PreparedLinuxThreadGroupExitV1 {
    drained: LinuxTgidDrainedPreparingTokenV1,
    reservation: LinuxLeaderExitReservationV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxPreparedExitErrorV1 {
    Fence(LinuxTgidFenceErrorV1),
    Record(LinuxLeaderExitRecordErrorV1),
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "abort residual carries the remaining lifecycle custody"]
pub enum LinuxPreparedAbortResidualV1 {
    Prepared(PreparedLinuxThreadGroupExitV1),
    Drained(LinuxTgidDrainedPreparingTokenV1),
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "abort failure retains a recoverable lifecycle owner"]
pub struct LinuxPreparedAbortFailureV1 {
    residual: LinuxPreparedAbortResidualV1,
    pub error: LinuxPreparedExitErrorV1,
}

impl LinuxPreparedAbortFailureV1 {
    pub fn into_residual(self) -> LinuxPreparedAbortResidualV1 {
        self.residual
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "frontier failure retains prepared exit custody"]
pub struct LinuxPreparedFrontierFailureV1 {
    prepared: PreparedLinuxThreadGroupExitV1,
    pub error: LinuxPreparedExitErrorV1,
}

impl LinuxPreparedFrontierFailureV1 {
    pub fn into_prepared(self) -> PreparedLinuxThreadGroupExitV1 {
        self.prepared
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "terminal exit custody must commit its reserved record explicitly"]
pub struct TerminalLinuxThreadGroupExitV1 {
    terminal: LinuxTgidTerminalTokenV1,
    reservation: LinuxLeaderExitReservationV1,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "commit failure retains terminal exit custody"]
pub struct LinuxTerminalCommitFailureV1 {
    terminal: TerminalLinuxThreadGroupExitV1,
    pub error: LinuxLeaderExitRecordErrorV1,
}

impl LinuxTerminalCommitFailureV1 {
    pub fn into_terminal(self) -> TerminalLinuxThreadGroupExitV1 {
        self.terminal
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "committed zombie custody must be handed to an authorized wait/reap owner"]
pub struct CommittedZombieLinuxThreadGroupExitV1 {
    terminal: LinuxTgidTerminalTokenV1,
    identity: LinuxLeaderExitRecordIdentityV1,
}

#[derive(Debug, PartialEq, Eq)]
struct LinuxLeaderExitRecordIdentityV1 {
    key: LinuxThreadGroupExitPublicationKeyV1,
    publication_seq: u64,
}

impl PreparedLinuxThreadGroupExitV1 {
    pub fn abort(self) -> Result<(), LinuxPreparedAbortFailureV1> {
        let Self {
            drained,
            reservation,
        } = self;
        if let Err(error) = LINUX_LEADER_EXIT_RECORDS_V1.abort_reservation(&reservation) {
            return Err(LinuxPreparedAbortFailureV1 {
                residual: LinuxPreparedAbortResidualV1::Prepared(Self {
                    drained,
                    reservation,
                }),
                error: LinuxPreparedExitErrorV1::Record(error),
            });
        }
        match drained.abort() {
            Ok(()) => Ok(()),
            Err(failure) => {
                let error = failure.error;
                Err(LinuxPreparedAbortFailureV1 {
                    residual: LinuxPreparedAbortResidualV1::Drained(failure.into_token()),
                    error: LinuxPreparedExitErrorV1::Fence(error),
                })
            }
        }
    }

    pub fn cross_terminal_frontier(
        self,
    ) -> Result<TerminalLinuxThreadGroupExitV1, LinuxPreparedFrontierFailureV1> {
        match LINUX_TGID_GENERATION_FENCE_V1.cross_terminal_frontier(&self.drained) {
            Ok(terminal) => Ok(TerminalLinuxThreadGroupExitV1 {
                terminal,
                reservation: self.reservation,
            }),
            Err(error) => Err(LinuxPreparedFrontierFailureV1 {
                prepared: self,
                error: LinuxPreparedExitErrorV1::Fence(error),
            }),
        }
    }
}

impl TerminalLinuxThreadGroupExitV1 {
    pub fn commit(
        self,
    ) -> Result<CommittedZombieLinuxThreadGroupExitV1, LinuxTerminalCommitFailureV1> {
        match LINUX_LEADER_EXIT_RECORDS_V1.commit(&self.reservation, &self.terminal) {
            Ok(identity) => Ok(CommittedZombieLinuxThreadGroupExitV1 {
                terminal: self.terminal,
                identity,
            }),
            Err(error) => Err(LinuxTerminalCommitFailureV1 {
                terminal: self,
                error,
            }),
        }
    }
}

impl CommittedZombieLinuxThreadGroupExitV1 {
    /// Reads only the exact committed identity owned by this non-Copy witness.
    /// There is deliberately no production reap/recycle API until Linux
    /// parent/wait authority and its rollback contract are implemented.
    pub fn read_record(&self) -> Result<LinuxLeaderExitRecordV1, LinuxLeaderExitRecordErrorV1> {
        LINUX_LEADER_EXIT_RECORDS_V1.read_committed(&self.identity)
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

impl LinuxLeaderExitRecordsV1 {
    const fn new() -> Self {
        Self {
            slots: [const { LinuxLeaderExitRecordSlotV1::new() }; PID_SLOT_COUNT_V1],
        }
    }

    fn reserve(
        &self,
        drained: &LinuxTgidDrainedPreparingTokenV1,
    ) -> Result<LinuxLeaderExitReservationV1, LinuxLeaderExitRecordErrorV1> {
        let key = drained.publication_key;
        let status = drained.status;
        validate_publication_key(key)?;
        LINUX_TGID_GENERATION_FENCE_V1
            .validate_drained_token(drained)
            .map_err(|_| LinuxLeaderExitRecordErrorV1::FenceTokenMismatch)?;
        if key.status_owner_pid != drained.tgid || key.transition_nonce != drained.transition_nonce
        {
            return Err(LinuxLeaderExitRecordErrorV1::FenceTokenMismatch);
        }
        let slot_index = pid_slot_v1(key.status_owner_pid);
        let slot = &self.slots[slot_index];
        slot.state
            .compare_exchange(
                LinuxLeaderExitRecordStateV1::Empty as u8,
                LinuxLeaderExitRecordStateV1::Reserved as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|state| {
                if state == LinuxLeaderExitRecordStateV1::Committed as u8
                    && slot.leader_pid.load(Ordering::Acquire) == key.status_owner_pid
                {
                    LinuxLeaderExitRecordErrorV1::DuplicateCommit
                } else {
                    LinuxLeaderExitRecordErrorV1::SlotNotEmpty
                }
            })?;
        let Some(publication_seq) = slot.publication_seq.load(Ordering::Relaxed).checked_add(1)
        else {
            slot.state
                .compare_exchange(
                    LinuxLeaderExitRecordStateV1::Reserved as u8,
                    LinuxLeaderExitRecordStateV1::Aborting as u8,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .map_err(|_| LinuxLeaderExitRecordErrorV1::InconsistentState)?;
            clear_exit_record_fields(slot);
            slot.state
                .store(LinuxLeaderExitRecordStateV1::Empty as u8, Ordering::Release);
            return Err(LinuxLeaderExitRecordErrorV1::PublicationSequenceExhausted);
        };
        slot.publication_seq
            .store(publication_seq, Ordering::Relaxed);
        slot.leader_pid
            .store(key.status_owner_pid, Ordering::Relaxed);
        slot.fence_epoch.store(drained.epoch, Ordering::Relaxed);
        slot.epoch.store(key.epoch, Ordering::Relaxed);
        slot.caller_core.store(key.caller_core, Ordering::Relaxed);
        slot.caller_pid.store(key.caller_pid, Ordering::Relaxed);
        slot.transition_nonce
            .store(key.transition_nonce, Ordering::Relaxed);
        slot.status.store(status, Ordering::Relaxed);
        Ok(LinuxLeaderExitReservationV1 {
            slot: slot_index,
            publication_seq,
            fence_epoch: drained.epoch,
            key,
            status,
        })
    }

    fn commit(
        &self,
        reservation: &LinuxLeaderExitReservationV1,
        terminal: &LinuxTgidTerminalTokenV1,
    ) -> Result<LinuxLeaderExitRecordIdentityV1, LinuxLeaderExitRecordErrorV1> {
        LINUX_TGID_GENERATION_FENCE_V1
            .validate_terminal_token(terminal)
            .map_err(|_| LinuxLeaderExitRecordErrorV1::FenceTokenMismatch)?;
        if reservation.key != terminal.publication_key
            || reservation.status != terminal.status
            || reservation.key.status_owner_pid != terminal.tgid
            || reservation.fence_epoch != terminal.epoch
            || reservation.key.transition_nonce != terminal.transition_nonce
        {
            return Err(LinuxLeaderExitRecordErrorV1::FenceTokenMismatch);
        }
        let slot = self.validate_reservation(reservation)?;
        slot.state
            .compare_exchange(
                LinuxLeaderExitRecordStateV1::Reserved as u8,
                LinuxLeaderExitRecordStateV1::Committed as u8,
                Ordering::Release,
                Ordering::Acquire,
            )
            .map_err(|state| {
                if state == LinuxLeaderExitRecordStateV1::Committed as u8 {
                    LinuxLeaderExitRecordErrorV1::DuplicateCommit
                } else {
                    LinuxLeaderExitRecordErrorV1::TokenMismatch
                }
            })?;
        Ok(LinuxLeaderExitRecordIdentityV1 {
            key: reservation.key,
            publication_seq: reservation.publication_seq,
        })
    }

    fn abort_reservation(
        &self,
        reservation: &LinuxLeaderExitReservationV1,
    ) -> Result<(), LinuxLeaderExitRecordErrorV1> {
        let slot = self.validate_reservation(reservation)?;
        slot.state
            .compare_exchange(
                LinuxLeaderExitRecordStateV1::Reserved as u8,
                LinuxLeaderExitRecordStateV1::Aborting as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| LinuxLeaderExitRecordErrorV1::TokenMismatch)?;
        clear_exit_record_fields(slot);
        slot.state
            .store(LinuxLeaderExitRecordStateV1::Empty as u8, Ordering::Release);
        Ok(())
    }

    fn read_committed(
        &self,
        identity: &LinuxLeaderExitRecordIdentityV1,
    ) -> Result<LinuxLeaderExitRecordV1, LinuxLeaderExitRecordErrorV1> {
        let leader_pid = identity.key.status_owner_pid;
        let slot = &self.slots[pid_slot_v1(leader_pid)];
        let state = slot.state.load(Ordering::Acquire);
        if state != LinuxLeaderExitRecordStateV1::Committed as u8 {
            return Err(LinuxLeaderExitRecordErrorV1::InconsistentState);
        }
        let publication_seq = slot.publication_seq.load(Ordering::Acquire);
        if publication_seq != identity.publication_seq {
            return Err(LinuxLeaderExitRecordErrorV1::StaleGeneration);
        }
        let owner = slot.leader_pid.load(Ordering::Acquire);
        if owner != leader_pid
            || slot.epoch.load(Ordering::Acquire) != identity.key.epoch
            || slot.caller_core.load(Ordering::Acquire) != identity.key.caller_core
            || slot.caller_pid.load(Ordering::Acquire) != identity.key.caller_pid
            || slot.transition_nonce.load(Ordering::Acquire) != identity.key.transition_nonce
        {
            return Err(LinuxLeaderExitRecordErrorV1::StaleGeneration);
        }
        let record = LinuxLeaderExitRecordV1 {
            key: identity.key,
            publication_seq,
            status: slot.status.load(Ordering::Relaxed),
        };
        if slot.state.load(Ordering::Acquire) != LinuxLeaderExitRecordStateV1::Committed as u8
            || slot.leader_pid.load(Ordering::Acquire) != leader_pid
            || slot.publication_seq.load(Ordering::Acquire) != identity.publication_seq
            || slot.epoch.load(Ordering::Acquire) != identity.key.epoch
            || slot.caller_core.load(Ordering::Acquire) != identity.key.caller_core
            || slot.caller_pid.load(Ordering::Acquire) != identity.key.caller_pid
            || slot.transition_nonce.load(Ordering::Acquire) != identity.key.transition_nonce
        {
            return Err(LinuxLeaderExitRecordErrorV1::InconsistentState);
        }
        Ok(record)
    }

    fn validate_reservation(
        &self,
        reservation: &LinuxLeaderExitReservationV1,
    ) -> Result<&LinuxLeaderExitRecordSlotV1, LinuxLeaderExitRecordErrorV1> {
        if reservation.slot >= PID_SLOT_COUNT_V1
            || reservation.slot != pid_slot_v1(reservation.key.status_owner_pid)
        {
            return Err(LinuxLeaderExitRecordErrorV1::TokenMismatch);
        }
        let slot = &self.slots[reservation.slot];
        if slot.publication_seq.load(Ordering::Acquire) != reservation.publication_seq
            || slot.leader_pid.load(Ordering::Acquire) != reservation.key.status_owner_pid
            || slot.fence_epoch.load(Ordering::Acquire) != reservation.fence_epoch
            || slot.epoch.load(Ordering::Acquire) != reservation.key.epoch
            || slot.caller_core.load(Ordering::Acquire) != reservation.key.caller_core
            || slot.caller_pid.load(Ordering::Acquire) != reservation.key.caller_pid
            || slot.transition_nonce.load(Ordering::Acquire) != reservation.key.transition_nonce
            || slot.status.load(Ordering::Acquire) != reservation.status
        {
            return Err(LinuxLeaderExitRecordErrorV1::TokenMismatch);
        }
        Ok(slot)
    }
}

fn clear_exit_record_fields(slot: &LinuxLeaderExitRecordSlotV1) {
    slot.leader_pid.store(0, Ordering::Relaxed);
    slot.fence_epoch.store(0, Ordering::Relaxed);
    slot.epoch.store(0, Ordering::Relaxed);
    slot.caller_core.store(0, Ordering::Relaxed);
    slot.caller_pid.store(0, Ordering::Relaxed);
    slot.transition_nonce.store(0, Ordering::Relaxed);
    slot.status.store(0, Ordering::Relaxed);
}

fn validate_publication_key(
    key: LinuxThreadGroupExitPublicationKeyV1,
) -> Result<(), LinuxLeaderExitRecordErrorV1> {
    if !is_dynamic_pid_v1(key.status_owner_pid) {
        return Err(LinuxLeaderExitRecordErrorV1::InvalidLeader);
    }
    if key.epoch == 0 || key.transition_nonce == 0 || !is_dynamic_pid_v1(key.caller_pid) {
        return Err(LinuxLeaderExitRecordErrorV1::InvalidPublicationKey);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::LINUX_TGID_GENERATION_FENCE_V1 as TGID_FENCE;
    use super::*;

    const fn pid(index: u32, generation: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | index
    }

    #[test]
    fn fence_epoch_exhaustion_fails_closed_without_owner_publication() {
        let tgid = pid(106, 1);
        let slot = &TGID_FENCE.slots[pid_slot_v1(tgid)];
        slot.epoch.store(u32::MAX, Ordering::Relaxed);
        assert_eq!(
            TGID_FENCE.install_live(tgid),
            Err(LinuxTgidFenceErrorV1::EpochExhausted)
        );
        assert_eq!(slot.owner_tgid.load(Ordering::Acquire), 0);
        assert_eq!(slot.epoch.load(Ordering::Relaxed), u32::MAX);
    }
}
