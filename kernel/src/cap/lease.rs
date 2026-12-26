use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::cap::res_table::RES_TABLE;
use crate::cap::resid::ResId;
use crate::sched::execution_retirement_core::ExactPidSetV1;

// v0: fixed-size lease table. ID format: (generation:u16 << 16) | (idx:u16)
const LEASE_SLOT_COUNT: usize = 4096;
const RETAIN_REVOKED_TICKS: u64 = 256;
const SLOT_FREE: u32 = 0;
const SLOT_RESERVED: u32 = 1;
const SLOT_ACTIVE: u32 = 2;
#[cfg(target_arch = "aarch64")]
const SLOT_SEALED: u32 = 3;
const SLOT_EXHAUSTED: u32 = 4;
const OPERATION_GATE_CLOSED: u32 = 1 << 31;
const ACTIVE_OPERATION_MASK: u32 = !OPERATION_GATE_CLOSED;
const MAX_GENERATION: u32 = u16::MAX as u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseError {
    NoNotice,
    NotFound,
    Busy,
    Perm,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Active = abi::lease::LEASE_STATE_ACTIVE as isize,
    Revoking = abi::lease::LEASE_STATE_REVOKING as isize,
    Revoked = abi::lease::LEASE_STATE_REVOKED as isize,
}

impl LeaseState {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            x if x == abi::lease::LEASE_STATE_ACTIVE as u32 => Some(Self::Active),
            x if x == abi::lease::LEASE_STATE_REVOKING as u32 => Some(Self::Revoking),
            x if x == abi::lease::LEASE_STATE_REVOKED as u32 => Some(Self::Revoked),
            _ => None,
        }
    }
}

struct LeaseSlot {
    phase: AtomicU32,
    active_operations: AtomicU32,
    generation: AtomicU32,
    state: AtomicU32,
    res_id: AtomicU32,
    cap_rights: AtomicU32,
    cap_mac: AtomicU64,
    cap_publication_epoch: AtomicU64,
    provider_pid: AtomicU32,
    consumer_pid: AtomicU32,
    deadline_tick: AtomicU64,
    revoked_tick: AtomicU64,
    notified: AtomicBool,
}

impl LeaseSlot {
    const fn new() -> Self {
        Self {
            phase: AtomicU32::new(SLOT_FREE),
            active_operations: AtomicU32::new(0),
            generation: AtomicU32::new(0),
            state: AtomicU32::new(abi::lease::LEASE_STATE_ACTIVE as u32),
            res_id: AtomicU32::new(0),
            cap_rights: AtomicU32::new(0),
            cap_mac: AtomicU64::new(0),
            cap_publication_epoch: AtomicU64::new(0),
            provider_pid: AtomicU32::new(0),
            consumer_pid: AtomicU32::new(0),
            deadline_tick: AtomicU64::new(0),
            revoked_tick: AtomicU64::new(0),
            notified: AtomicBool::new(false),
        }
    }

    fn reserve_next_generation(&self) -> Option<u32> {
        let current = self.generation.load(Ordering::Acquire);
        if current >= MAX_GENERATION {
            self.phase.store(SLOT_EXHAUSTED, Ordering::Release);
            return None;
        }
        let next = current + 1;
        self.generation.store(next, Ordering::Release);
        Some(next)
    }

    fn clear_payload(&self) {
        self.state
            .store(abi::lease::LEASE_STATE_ACTIVE as u32, Ordering::Release);
        self.res_id.store(0, Ordering::Release);
        self.cap_rights.store(0, Ordering::Release);
        self.cap_mac.store(0, Ordering::Release);
        self.cap_publication_epoch.store(0, Ordering::Release);
        self.provider_pid.store(0, Ordering::Release);
        self.consumer_pid.store(0, Ordering::Release);
        self.deadline_tick.store(0, Ordering::Release);
        self.revoked_tick.store(0, Ordering::Release);
        self.notified.store(false, Ordering::Release);
    }

    fn reusable_phase(&self) -> u32 {
        if self.generation.load(Ordering::Acquire) >= MAX_GENERATION {
            SLOT_EXHAUSTED
        } else {
            SLOT_FREE
        }
    }
}

static SLOTS: [LeaseSlot; LEASE_SLOT_COUNT] = [const { LeaseSlot::new() }; LEASE_SLOT_COUNT];

static ACTIVE_REVOCATIONS: AtomicU32 = AtomicU32::new(0);
static REVOKED_RETAIN: AtomicU32 = AtomicU32::new(0);
static NOW_TICK: AtomicU64 = AtomicU64::new(0);

struct EndpointGenerationGuardsV1 {
    _first: crate::sched::config::RuntimeGenerationOperationGuardV1,
    _second: Option<crate::sched::config::RuntimeGenerationOperationGuardV1>,
}

fn begin_endpoint_generation_guards(
    provider_pid: u32,
    consumer_pid: u32,
) -> Option<EndpointGenerationGuardsV1> {
    let (first_pid, second_pid) = if provider_pid <= consumer_pid {
        (provider_pid, consumer_pid)
    } else {
        (consumer_pid, provider_pid)
    };
    let first = crate::sched::config::begin_runtime_generation_operation(first_pid)?;
    let second = if first_pid == second_pid {
        None
    } else {
        Some(crate::sched::config::begin_runtime_generation_operation(
            second_pid,
        )?)
    };
    Some(EndpointGenerationGuardsV1 {
        _first: first,
        _second: second,
    })
}

fn acquire_slot_operation(slot: &LeaseSlot) -> bool {
    let mut observed = slot.active_operations.load(Ordering::Acquire);
    loop {
        if (observed & OPERATION_GATE_CLOSED) != 0
            || (observed & ACTIVE_OPERATION_MASK) == ACTIVE_OPERATION_MASK
        {
            return false;
        }
        match slot.active_operations.compare_exchange_weak(
            observed,
            observed + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(next) => observed = next,
        }
    }
}

struct LeaseOperationV1 {
    slot: &'static LeaseSlot,
    lease_id: u32,
    provider_pid: u32,
    consumer_pid: u32,
    active: bool,
    _endpoint_generations: EndpointGenerationGuardsV1,
}

impl LeaseOperationV1 {
    fn finish(&mut self) {
        if self.active {
            self.slot.active_operations.fetch_sub(1, Ordering::Release);
            self.active = false;
        }
    }
}

impl Drop for LeaseOperationV1 {
    fn drop(&mut self) {
        self.finish();
    }
}

pub fn now_tick() -> u64 {
    NOW_TICK.load(Ordering::Acquire)
}

pub fn stats_snapshot() -> abi::lease::LeaseStatsV1 {
    use abi::lease::{LeaseStatsV1, STATS_VERSION_V1};

    let mut active = 0u32;
    let mut revoking = 0u32;
    let mut revoked = 0u32;
    for index in 0..SLOTS.len() {
        let Some(operation) = begin_slot_operation(index) else {
            continue;
        };
        match operation.slot.state.load(Ordering::Acquire) {
            x if x == abi::lease::LEASE_STATE_ACTIVE as u32 => active = active.saturating_add(1),
            x if x == abi::lease::LEASE_STATE_REVOKING as u32 => {
                revoking = revoking.saturating_add(1)
            }
            x if x == abi::lease::LEASE_STATE_REVOKED as u32 => revoked = revoked.saturating_add(1),
            _ => {}
        }
    }

    LeaseStatsV1 {
        version: STATS_VERSION_V1,
        reserved0: 0,
        active,
        revoking,
        revoked,
        reserved1: 0,
        now_tick: NOW_TICK.load(Ordering::Acquire),
    }
}

#[inline(always)]
fn decode_lease_id(lease_id: u32) -> Option<(usize, u32)> {
    let idx = (lease_id & 0xFFFF) as usize;
    let generation = (lease_id >> 16) & 0xFFFF;
    if idx >= LEASE_SLOT_COUNT || generation == 0 {
        return None;
    }
    Some((idx, generation))
}

#[inline(always)]
fn begin_lease_operation(lease_id: u32) -> Option<LeaseOperationV1> {
    let (index, generation) = decode_lease_id(lease_id)?;
    let slot = &SLOTS[index];
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE
        || slot.generation.load(Ordering::Acquire) != generation
    {
        return None;
    }
    let provider_pid = slot.provider_pid.load(Ordering::Acquire);
    let consumer_pid = slot.consumer_pid.load(Ordering::Acquire);
    let endpoint_generations = begin_endpoint_generation_guards(provider_pid, consumer_pid)?;
    if !acquire_slot_operation(slot) {
        return None;
    }
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE
        || slot.generation.load(Ordering::Acquire) != generation
        || slot.provider_pid.load(Ordering::Acquire) != provider_pid
        || slot.consumer_pid.load(Ordering::Acquire) != consumer_pid
    {
        slot.active_operations.fetch_sub(1, Ordering::Release);
        return None;
    }
    Some(LeaseOperationV1 {
        slot,
        lease_id,
        provider_pid,
        consumer_pid,
        active: true,
        _endpoint_generations: endpoint_generations,
    })
}

fn begin_slot_operation(index: usize) -> Option<LeaseOperationV1> {
    let slot = SLOTS.get(index)?;
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE {
        return None;
    }
    let generation = slot.generation.load(Ordering::Acquire);
    if generation == 0 || generation > MAX_GENERATION {
        return None;
    }
    begin_lease_operation((generation << 16) | index as u32)
}

pub(crate) fn create(
    provider_pid: u32,
    consumer_pid: u32,
    res: ResId,
    publication: crate::cap::table::CapTablePublicationIdentityV1,
) -> Result<u32, LeaseError> {
    if provider_pid == 0
        || consumer_pid == 0
        || res.0 == 0
        || publication.owner_pid() != consumer_pid
        || publication.capability().res_id != res.0
        || publication.publication_epoch() == 0
    {
        return Err(LeaseError::Invalid);
    }
    let _endpoint_generations =
        begin_endpoint_generation_guards(provider_pid, consumer_pid).ok_or(LeaseError::Perm)?;

    for (idx, slot) in SLOTS.iter().enumerate() {
        let Ok(_) = slot.phase.compare_exchange(
            SLOT_FREE,
            SLOT_RESERVED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) else {
            continue;
        };

        let Some(generation) = slot.reserve_next_generation() else {
            continue;
        };
        slot.state
            .store(abi::lease::LEASE_STATE_ACTIVE as u32, Ordering::Release);
        slot.res_id.store(res.0, Ordering::Release);
        slot.cap_rights
            .store(publication.capability().rights, Ordering::Release);
        slot.cap_mac
            .store(publication.capability().mac, Ordering::Release);
        slot.cap_publication_epoch
            .store(publication.publication_epoch(), Ordering::Release);
        slot.provider_pid.store(provider_pid, Ordering::Release);
        slot.consumer_pid.store(consumer_pid, Ordering::Release);
        slot.deadline_tick.store(0, Ordering::Release);
        slot.revoked_tick.store(0, Ordering::Release);
        slot.notified.store(false, Ordering::Release);
        slot.active_operations.store(0, Ordering::Release);
        slot.phase.store(SLOT_ACTIVE, Ordering::Release);

        let lease_id = (generation << 16) | (idx as u32);
        return Ok(lease_id);
    }

    Err(LeaseError::Busy)
}

pub fn begin_revoke(
    provider_pid: u32,
    lease_id: u32,
    now_tick: u64,
    deadline_ticks: u64,
) -> Result<(), LeaseError> {
    let operation = begin_lease_operation(lease_id).ok_or(LeaseError::NotFound)?;
    if operation.provider_pid != provider_pid {
        return Err(LeaseError::Perm);
    }
    let slot = operation.slot;

    let deadline = now_tick.saturating_add(deadline_ticks.max(1));
    slot.deadline_tick.store(deadline, Ordering::Release);
    slot.notified.store(false, Ordering::Release);
    if operation.consumer_pid != 0 {
        crate::sched::waitset::signal(operation.consumer_pid, abi::waitset::WAITSET_LEASE);
    }

    let state = slot.state.load(Ordering::Acquire);
    match LeaseState::from_raw(state).ok_or(LeaseError::Invalid)? {
        LeaseState::Active => {
            if slot
                .state
                .compare_exchange(
                    abi::lease::LEASE_STATE_ACTIVE as u32,
                    abi::lease::LEASE_STATE_REVOKING as u32,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                ACTIVE_REVOCATIONS.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        }
        LeaseState::Revoking | LeaseState::Revoked => Ok(()),
    }
}

pub fn poll_notice(
    consumer_pid: u32,
    now_tick: u64,
) -> Result<abi::lease::LeaseNoticeV1, LeaseError> {
    if consumer_pid == 0 {
        return Err(LeaseError::Invalid);
    }

    for idx in 0..SLOTS.len() {
        let Some(operation) = begin_slot_operation(idx) else {
            continue;
        };
        let slot = operation.slot;
        if operation.consumer_pid != consumer_pid {
            continue;
        }
        if slot.state.load(Ordering::Acquire) != abi::lease::LEASE_STATE_REVOKING as u32 {
            continue;
        }
        let Ok(_) =
            slot.notified
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        else {
            continue;
        };

        let deadline = slot.deadline_tick.load(Ordering::Acquire);
        let res_id = slot.res_id.load(Ordering::Acquire);

        return Ok(abi::lease::LeaseNoticeV1 {
            version: abi::lease::NOTICE_VERSION_V1,
            state: abi::lease::LEASE_STATE_REVOKING,
            flags: 0,
            lease_id: operation.lease_id,
            res_id,
            provider_pid: operation.provider_pid,
            deadline_tick: deadline.max(now_tick),
        });
    }

    Err(LeaseError::NoNotice)
}

fn teardown_for_lease(
    res: ResId,
    consumer_pid: u32,
    lease_id: u32,
    publication: crate::cap::table::CapTablePublicationIdentityV1,
) -> Result<(), LeaseError> {
    if consumer_pid == 0 || res.0 == 0 {
        return Err(LeaseError::Invalid);
    }
    let owner = RES_TABLE.owner_of(res).unwrap_or(0);
    if owner == u32::MAX {
        return Err(LeaseError::Busy);
    }
    if owner != consumer_pid {
        // Ordinary D leases do not own RES. Revoke only the exact destination
        // publication captured at lease creation. A later publication,
        // including a byte-identical regrant, supersedes this lease and is
        // intentionally retained.
        return match crate::cap::table::reconcile_publication_removal(publication) {
            crate::cap::table::CapTablePublicationRemovalVerdictV1::Removed
            | crate::cap::table::CapTablePublicationRemovalVerdictV1::SupersededOrAbsent => Ok(()),
            crate::cap::table::CapTablePublicationRemovalVerdictV1::Busy => Err(LeaseError::Busy),
        };
    }
    match crate::cap::table::publication_presence(publication) {
        crate::cap::table::CapTablePublicationPresenceVerdictV1::Exact => {}
        crate::cap::table::CapTablePublicationPresenceVerdictV1::SupersededOrAbsent => {
            return Ok(());
        }
        crate::cap::table::CapTablePublicationPresenceVerdictV1::Busy => {
            return Err(LeaseError::Busy);
        }
    }
    match crate::exo::release_owned_resource_publication(res, consumer_pid, publication) {
        Ok(()) => {
            crate::serial_println!(
                "[LEASE] teardown ok lease_id=0x{:08x} res=0x{:08x} owner={}",
                lease_id,
                res.0,
                consumer_pid
            );
            Ok(())
        }
        Err(_err)
            if crate::cap::table::publication_presence(publication)
                == crate::cap::table::CapTablePublicationPresenceVerdictV1::SupersededOrAbsent =>
        {
            Ok(())
        }
        Err(err) => {
            crate::serial_println!(
                "[LEASE][WARN] teardown failed lease_id=0x{:08x} res=0x{:08x} owner={} err={:?}",
                lease_id,
                res.0,
                consumer_pid,
                err
            );
            Err(LeaseError::Busy)
        }
    }
}

fn finalize_revocation(
    operation: &mut LeaseOperationV1,
    res: ResId,
    now_tick: u64,
) -> Result<(), LeaseError> {
    let slot = operation.slot;
    if !begin_exclusive_operation(operation) {
        return Err(LeaseError::Busy);
    }
    let cap = crate::cap::Capability {
        res_id: res.0,
        rights: slot.cap_rights.load(Ordering::Acquire),
        mac: slot.cap_mac.load(Ordering::Acquire),
    };
    let Some(publication) = crate::cap::table::CapTablePublicationIdentityV1::new(
        operation.consumer_pid,
        cap,
        slot.cap_publication_epoch.load(Ordering::Acquire),
    ) else {
        end_exclusive_operation(slot);
        return Err(LeaseError::Invalid);
    };
    if let Err(error) =
        teardown_for_lease(res, operation.consumer_pid, operation.lease_id, publication)
    {
        end_exclusive_operation(slot);
        return Err(error);
    }
    slot.state
        .store(abi::lease::LEASE_STATE_REVOKED as u32, Ordering::Release);
    slot.revoked_tick.store(now_tick, Ordering::Release);
    slot.deadline_tick.store(0, Ordering::Release);

    ACTIVE_REVOCATIONS.fetch_sub(1, Ordering::AcqRel);
    REVOKED_RETAIN.fetch_add(1, Ordering::AcqRel);
    end_exclusive_operation(slot);
    Ok(())
}

fn begin_exclusive_operation(operation: &LeaseOperationV1) -> bool {
    let slot = operation.slot;
    if slot
        .phase
        .compare_exchange(
            SLOT_ACTIVE,
            SLOT_RESERVED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return false;
    }
    let observed = slot
        .active_operations
        .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel);
    if observed == 1 {
        return true;
    }
    slot.phase.store(SLOT_ACTIVE, Ordering::Release);
    slot.active_operations
        .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
    false
}

fn end_exclusive_operation(slot: &LeaseSlot) {
    slot.phase.store(SLOT_ACTIVE, Ordering::Release);
    slot.active_operations
        .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
}

pub fn ack(consumer_pid: u32, lease_id: u32, now_tick: u64) -> Result<(), LeaseError> {
    let mut operation = begin_lease_operation(lease_id).ok_or(LeaseError::NotFound)?;
    if operation.consumer_pid != consumer_pid {
        return Err(LeaseError::Perm);
    }
    let slot = operation.slot;
    if slot.state.load(Ordering::Acquire) != abi::lease::LEASE_STATE_REVOKING as u32 {
        // idempotent ack: already revoked is ok
        if slot.state.load(Ordering::Acquire) == abi::lease::LEASE_STATE_REVOKED as u32 {
            return Ok(());
        }
        return Err(LeaseError::Busy);
    }

    let res = ResId::new(slot.res_id.load(Ordering::Acquire));
    finalize_revocation(&mut operation, res, now_tick)
}

pub fn query(lease_id: u32) -> Result<abi::lease::LeaseInfoV1, LeaseError> {
    let operation = begin_lease_operation(lease_id).ok_or(LeaseError::NotFound)?;
    let slot = operation.slot;
    let state = slot.state.load(Ordering::Acquire);
    let res_id = slot.res_id.load(Ordering::Acquire);
    let deadline_tick = slot.deadline_tick.load(Ordering::Acquire);
    let revoked_tick = slot.revoked_tick.load(Ordering::Acquire);

    Ok(abi::lease::LeaseInfoV1 {
        version: abi::lease::INFO_VERSION_V1,
        state: state as u8,
        flags: 0,
        lease_id,
        res_id,
        provider_pid: operation.provider_pid,
        consumer_pid: operation.consumer_pid,
        deadline_tick,
        revoked_tick,
    })
}

fn decrement_state_counter(state: u32) {
    if state == abi::lease::LEASE_STATE_REVOKING as u32 {
        ACTIVE_REVOCATIONS.fetch_sub(1, Ordering::AcqRel);
    } else if state == abi::lease::LEASE_STATE_REVOKED as u32 {
        REVOKED_RETAIN.fetch_sub(1, Ordering::AcqRel);
    }
}

fn retire_operation(mut operation: LeaseOperationV1) -> bool {
    let slot = operation.slot;
    if slot
        .phase
        .compare_exchange(
            SLOT_ACTIVE,
            SLOT_RESERVED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return false;
    }
    let observed = slot
        .active_operations
        .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel);
    if observed != 1 {
        slot.phase.store(SLOT_ACTIVE, Ordering::Release);
        slot.active_operations
            .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
        return false;
    }
    decrement_state_counter(slot.state.load(Ordering::Acquire));
    slot.clear_payload();
    operation.finish();
    slot.active_operations.store(0, Ordering::Release);
    slot.phase.store(slot.reusable_phase(), Ordering::Release);
    true
}

pub fn destroy(lease_id: u32) {
    let Some(operation) = begin_lease_operation(lease_id) else {
        return;
    };
    let _ = retire_operation(operation);
}

pub fn on_tick(now_tick: u64) {
    NOW_TICK.store(now_tick, Ordering::Release);
    if ACTIVE_REVOCATIONS.load(Ordering::Acquire) == 0
        && REVOKED_RETAIN.load(Ordering::Acquire) == 0
    {
        return;
    }

    for idx in 0..SLOTS.len() {
        let Some(mut operation) = begin_slot_operation(idx) else {
            continue;
        };
        let slot = operation.slot;

        match LeaseState::from_raw(slot.state.load(Ordering::Acquire)) {
            Some(LeaseState::Revoking) => {
                let deadline = slot.deadline_tick.load(Ordering::Acquire);
                if deadline != 0 && now_tick >= deadline {
                    let res = ResId::new(slot.res_id.load(Ordering::Acquire));
                    if finalize_revocation(&mut operation, res, now_tick).is_err() {
                        slot.deadline_tick
                            .store(now_tick.saturating_add(8), Ordering::Release);
                    }
                }
            }
            Some(LeaseState::Revoked) => {
                let revoked_tick = slot.revoked_tick.load(Ordering::Acquire);
                if revoked_tick != 0 && now_tick.saturating_sub(revoked_tick) > RETAIN_REVOKED_TICKS
                {
                    let _ = retire_operation(operation);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(target_arch = "aarch64")]
pub(crate) enum LeaseTerminalSealErrorV1 {
    ConfigGenerationNotDrained { pid: u32 },
    JournalAllocationFailed,
    SlotChanged,
    ActiveOperationsPending,
    CounterInvariantLost,
}

#[cfg(target_arch = "aarch64")]
fn slot_endpoint_is_member<const CAPACITY: usize>(
    slot: &LeaseSlot,
    members: &ExactPidSetV1<CAPACITY>,
) -> bool {
    members.contains(slot.provider_pid.load(Ordering::Acquire))
        || members.contains(slot.consumer_pid.load(Ordering::Acquire))
}

#[cfg(target_arch = "aarch64")]
fn seal_terminal_slot_if_member<const CAPACITY: usize>(
    slot: &LeaseSlot,
    members: &ExactPidSetV1<CAPACITY>,
) -> Result<bool, LeaseTerminalSealErrorV1> {
    if !slot_endpoint_is_member(slot, members) {
        return Ok(false);
    }
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE {
        return Err(LeaseTerminalSealErrorV1::SlotChanged);
    }
    let provider_pid = slot.provider_pid.load(Ordering::Acquire);
    let consumer_pid = slot.consumer_pid.load(Ordering::Acquire);
    if slot
        .phase
        .compare_exchange(
            SLOT_ACTIVE,
            SLOT_SEALED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err(LeaseTerminalSealErrorV1::SlotChanged);
    }
    let operations = slot
        .active_operations
        .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel);
    if operations != 0
        || slot.provider_pid.load(Ordering::Acquire) != provider_pid
        || slot.consumer_pid.load(Ordering::Acquire) != consumer_pid
    {
        slot.phase.store(SLOT_ACTIVE, Ordering::Release);
        slot.active_operations
            .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
        return Err(LeaseTerminalSealErrorV1::ActiveOperationsPending);
    }
    Ok(true)
}

#[must_use = "lease terminal seal must be aborted or committed"]
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86 uses reversible closeout; committed custody is consumed by the AArch64 T3b-1 no-return compositor"
    )
)]
pub(crate) struct LeaseGroupTerminalSealV1<const CAPACITY: usize> {
    members: ExactPidSetV1<CAPACITY>,
    slots: Vec<&'static LeaseSlot>,
    active_revocations: u32,
    revoked_retain: u32,
    armed: bool,
}

#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86 uses reversible closeout; committed custody is consumed by the AArch64 T3b-1 no-return compositor"
    )
)]
impl<const CAPACITY: usize> LeaseGroupTerminalSealV1<CAPACITY> {
    pub(crate) fn exact_members(&self) -> &ExactPidSetV1<CAPACITY> {
        &self.members
    }

    fn abort_in_place(&mut self) {
        if !self.armed {
            return;
        }
        rollback_terminal_slots(&self.slots);
        self.armed = false;
    }

    pub(crate) fn abort(mut self) {
        self.abort_in_place();
    }

    /// Returning compatibility path. The logical clear is identical to the
    /// terminal suffix, but journal storage may be released on this executor.
    pub(crate) fn commit_for_reversible_release(mut self) {
        commit_terminal_slots(&self.slots, self.active_revocations, self.revoked_retain);
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for LeaseGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

fn commit_terminal_slots(slots: &[&LeaseSlot], active_revocations: u32, revoked_retain: u32) {
    for slot in slots.iter().copied() {
        slot.clear_payload();
        slot.active_operations.store(0, Ordering::Release);
        let phase = if slot.generation.load(Ordering::Acquire) >= MAX_GENERATION {
            SLOT_EXHAUSTED
        } else {
            SLOT_FREE
        };
        slot.phase.store(phase, Ordering::Release);
    }
    ACTIVE_REVOCATIONS.fetch_sub(active_revocations, Ordering::AcqRel);
    REVOKED_RETAIN.fetch_sub(revoked_retain, Ordering::AcqRel);
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: ExactPidSetV1<CAPACITY>,
) -> Result<LeaseGroupTerminalSealV1<CAPACITY>, LeaseTerminalSealErrorV1> {
    for pid in members.as_slice().iter().copied() {
        if !crate::sched::config::runtime_generation_terminal_is_drained(pid) {
            return Err(LeaseTerminalSealErrorV1::ConfigGenerationNotDrained { pid });
        }
    }
    let mut slots = Vec::new();
    slots
        .try_reserve(LEASE_SLOT_COUNT)
        .map_err(|_| LeaseTerminalSealErrorV1::JournalAllocationFailed)?;
    let mut active_revocations = 0u32;
    let mut revoked_retain = 0u32;
    for slot in SLOTS.iter() {
        match seal_terminal_slot_if_member(slot, &members) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(error) => {
                rollback_terminal_slots(&slots);
                return Err(error);
            }
        }
        match LeaseState::from_raw(slot.state.load(Ordering::Acquire)) {
            Some(LeaseState::Revoking) => active_revocations = active_revocations.saturating_add(1),
            Some(LeaseState::Revoked) => revoked_retain = revoked_retain.saturating_add(1),
            _ => {}
        }
        slots.push(slot);
    }
    if ACTIVE_REVOCATIONS.load(Ordering::Acquire) < active_revocations
        || REVOKED_RETAIN.load(Ordering::Acquire) < revoked_retain
    {
        rollback_terminal_slots(&slots);
        return Err(LeaseTerminalSealErrorV1::CounterInvariantLost);
    }
    Ok(LeaseGroupTerminalSealV1 {
        members,
        slots,
        active_revocations,
        revoked_retain,
        armed: true,
    })
}

fn rollback_terminal_slots(slots: &[&LeaseSlot]) {
    for slot in slots.iter().rev().copied() {
        slot.phase.store(SLOT_ACTIVE, Ordering::Release);
        slot.active_operations
            .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
    }
}

/// Boot-time sanity check over one local slot; no production publication.
pub fn selftest_quiet(now_tick: u64) -> Result<(), LeaseError> {
    let provider = crate::storage::DISPLAYOS_PID;
    let consumer = crate::storage::STORAGEOS_PID;
    let res = ResId::make(0xA, 0x123);
    let slot = LeaseSlot::new();
    slot.generation.store(1, Ordering::Release);
    slot.provider_pid.store(provider, Ordering::Release);
    slot.consumer_pid.store(consumer, Ordering::Release);
    slot.res_id.store(res.0, Ordering::Release);
    slot.deadline_tick
        .store(now_tick.saturating_add(3), Ordering::Release);
    if slot
        .state
        .compare_exchange(
            abi::lease::LEASE_STATE_ACTIVE as u32,
            abi::lease::LEASE_STATE_REVOKING as u32,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err(LeaseError::Invalid);
    }
    if slot.notified.swap(true, Ordering::AcqRel)
        || slot.provider_pid.load(Ordering::Acquire) != provider
        || slot.consumer_pid.load(Ordering::Acquire) != consumer
        || slot.res_id.load(Ordering::Acquire) != res.0
    {
        return Err(LeaseError::Invalid);
    }
    slot.state
        .store(abi::lease::LEASE_STATE_REVOKED as u32, Ordering::Release);
    slot.revoked_tick.store(now_tick, Ordering::Release);
    if slot.state.load(Ordering::Acquire) != abi::lease::LEASE_STATE_REVOKED as u32 {
        return Err(LeaseError::Invalid);
    }
    Ok(())
}
