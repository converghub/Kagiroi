use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use abi::errno::{EBUSY, EINVAL, ENOENT, EPERM};
use abi::sched::{
    RESERVATION_STATS_VERSION_V1, RESERVATION_VERSION_V1, SchedReservationStatsV1,
    SchedReservationV1,
};

use crate::cap::resid::ResId;
use crate::cap::{
    Capability, RES_TABLE, Rights, make_mac,
    res_table::{
        ClaimError, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResCommittedReleaseGuard,
        ResGenerationGuard,
    },
};
use crate::proc::{MAX_ENVS, pid_index};
use crate::sched::{arch, perf};

pub const RESERVATION_RESOURCE_TYPE: u8 = 0xB;

const INDEX_BITS: u32 = 8;
const SLOT_COUNT: usize = 1 << INDEX_BITS;
const INDEX_MASK: u32 = (1 << INDEX_BITS) - 1;
const TICKLESS_ENFORCEMENT: bool = cfg!(target_arch = "aarch64");
const SLOT_LIFECYCLE_STATE_MASK: u64 = 0b11;
const SLOT_LIFECYCLE_ACTIVE: u64 = 1;
const SLOT_LIFECYCLE_SEALED: u64 = 2;
const SLOT_LIFECYCLE_COMMIT_ARMED: u64 = 3;
const SLOT_LIFECYCLE_OPERATION_SHIFT: u32 = 2;
const SLOT_LIFECYCLE_OPERATION_MAX: u32 = (1 << 30) - 1;
const SLOT_GENERATION_EXHAUSTED: u32 = u16::MAX as u32;

/// Exact generation-tagged PID and reservation payload bound to each process
/// slot. Low 32 bits hold the full PID and high 32 bits hold `payload + 1`, so
/// zero remains the unbound sentinel. Keeping both identities in one atomic
/// word prevents delayed cleanup for an old PID generation from clearing or
/// observing the replacement generation's reservation.
static PID_RES_BINDING: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Busy,
    Perm,
    NotFound,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunEligibilitySnapshot {
    pub waitset_blocked: bool,
    pub pid_index_valid: bool,
    pub reservation_attached: bool,
    pub reservation_slot_valid: bool,
    pub reservation_core_allowed: bool,
    pub reservation_throttled: bool,
    pub reservation_remaining_ticks: u64,
    pub reservation_next_period_tick: u64,
    pub can_run: bool,
}

struct Slot {
    used: AtomicBool,
    generation: AtomicU32,
    /// High 32 bits are the reservation-slot generation. Low 30 bits are the
    /// active operation count above the two-bit lifecycle state.
    lifecycle: AtomicU64,
    owner_pid: AtomicU32,
    attached_pid: AtomicU32,
    flags: AtomicU32,
    period_ns: AtomicU64,
    budget_ns: AtomicU64,
    deadline_ns: AtomicU64,
    core_mask: AtomicU64,
    period_ticks: AtomicU64,
    budget_ticks: AtomicU64,
    deadline_ticks: AtomicU64,
    remaining_ticks: AtomicU64,
    next_period_tick: AtomicU64,
    throttled: AtomicU32,
    run_ticks: AtomicU64,
    throttle_count: AtomicU64,
    period_count: AtomicU64,
    deadline_miss_count: AtomicU64,
}

impl Slot {
    const fn new() -> Self {
        Self {
            used: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            lifecycle: AtomicU64::new(0),
            owner_pid: AtomicU32::new(0),
            attached_pid: AtomicU32::new(0),
            flags: AtomicU32::new(0),
            period_ns: AtomicU64::new(0),
            budget_ns: AtomicU64::new(0),
            deadline_ns: AtomicU64::new(0),
            core_mask: AtomicU64::new(0),
            period_ticks: AtomicU64::new(0),
            budget_ticks: AtomicU64::new(0),
            deadline_ticks: AtomicU64::new(0),
            remaining_ticks: AtomicU64::new(0),
            next_period_tick: AtomicU64::new(0),
            throttled: AtomicU32::new(0),
            run_ticks: AtomicU64::new(0),
            throttle_count: AtomicU64::new(0),
            period_count: AtomicU64::new(0),
            deadline_miss_count: AtomicU64::new(0),
        }
    }
}

static SLOTS: [Slot; SLOT_COUNT] = [const { Slot::new() }; SLOT_COUNT];

/// Reservation resource IDs expose a 16-bit generation. Once the final value
/// has been issued, the slot is permanently retired instead of wrapping to a
/// capability identity that may still exist in delayed state.
#[inline]
const fn next_slot_generation(current: u32) -> Option<u16> {
    if current >= SLOT_GENERATION_EXHAUSTED {
        return None;
    }
    Some((current + 1) as u16)
}

#[inline]
fn slot_generation_is_exact(slot: &Slot, generation: u16) -> bool {
    slot.generation.load(Ordering::Acquire) == u32::from(generation)
}

#[inline]
fn current_slot_generation(slot: &Slot) -> Option<u16> {
    let generation = slot.generation.load(Ordering::Acquire);
    if generation == 0 || generation > SLOT_GENERATION_EXHAUSTED {
        return None;
    }
    Some(generation as u16)
}

#[inline]
const fn slot_lifecycle_word(generation: u16, state: u64, operations: u32) -> u64 {
    (generation as u64) << 32 | ((operations as u64) << SLOT_LIFECYCLE_OPERATION_SHIFT) | state
}

#[inline]
const fn slot_lifecycle_generation(word: u64) -> u16 {
    (word >> 32) as u16
}

#[inline]
const fn slot_lifecycle_state(word: u64) -> u64 {
    word & SLOT_LIFECYCLE_STATE_MASK
}

#[inline]
const fn slot_lifecycle_operations(word: u64) -> u32 {
    ((word >> SLOT_LIFECYCLE_OPERATION_SHIFT) & (SLOT_LIFECYCLE_OPERATION_MAX as u64)) as u32
}

struct SlotOperationGuard {
    slot: &'static Slot,
    generation: u16,
    active: bool,
}

fn finish_slot_operation(lifecycle: &AtomicU64, generation: u16) -> bool {
    let mut observed = lifecycle.load(Ordering::Acquire);
    loop {
        if slot_lifecycle_generation(observed) != generation {
            return false;
        }
        let operations = slot_lifecycle_operations(observed);
        if operations == 0 {
            return false;
        }
        let next = observed - (1u64 << SLOT_LIFECYCLE_OPERATION_SHIFT);
        match lifecycle.compare_exchange_weak(observed, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(current) => observed = current,
        }
    }
}

impl Drop for SlotOperationGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if finish_slot_operation(&self.slot.lifecycle, self.generation) {
            self.active = false;
        }
    }
}

#[inline]
fn begin_slot_operation(slot: &'static Slot, generation: u16) -> Result<SlotOperationGuard, Error> {
    let mut observed = slot.lifecycle.load(Ordering::Acquire);
    loop {
        if slot_lifecycle_generation(observed) != generation {
            return Err(Error::NotFound);
        }
        if slot_lifecycle_state(observed) != SLOT_LIFECYCLE_ACTIVE {
            return Err(Error::Busy);
        }
        let operations = slot_lifecycle_operations(observed);
        if operations == SLOT_LIFECYCLE_OPERATION_MAX {
            return Err(Error::Busy);
        }
        let next = observed + (1u64 << SLOT_LIFECYCLE_OPERATION_SHIFT);
        match slot.lifecycle.compare_exchange_weak(
            observed,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                return Ok(SlotOperationGuard {
                    slot,
                    generation,
                    active: true,
                });
            }
            Err(current) => observed = current,
        }
    }
}

#[inline]
fn seal_slot_generation(slot: &Slot, generation: u16) -> Result<(), Error> {
    let mut observed = slot.lifecycle.load(Ordering::Acquire);
    loop {
        if slot_lifecycle_generation(observed) != generation {
            return Err(Error::NotFound);
        }
        if slot_lifecycle_state(observed) != SLOT_LIFECYCLE_ACTIVE {
            return Err(Error::Busy);
        }
        let next = (observed & !SLOT_LIFECYCLE_STATE_MASK) | SLOT_LIFECYCLE_SEALED;
        match slot.lifecycle.compare_exchange_weak(
            observed,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(()),
            Err(current) => observed = current,
        }
    }
}

#[inline]
fn restore_sealed_slot_active(slot: &Slot, generation: u16) -> bool {
    let mut observed = slot.lifecycle.load(Ordering::Acquire);
    loop {
        if slot_lifecycle_generation(observed) != generation
            || slot_lifecycle_state(observed) != SLOT_LIFECYCLE_SEALED
        {
            return false;
        }
        let next = (observed & !SLOT_LIFECYCLE_STATE_MASK) | SLOT_LIFECYCLE_ACTIVE;
        match slot.lifecycle.compare_exchange_weak(
            observed,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(current) => observed = current,
        }
    }
}

#[inline]
fn arm_sealed_slot_generation(slot: &Slot, generation: u16) -> bool {
    slot.lifecycle
        .compare_exchange(
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_SEALED, 0),
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

#[inline]
fn restore_armed_slot_active(slot: &Slot, generation: u16) -> bool {
    slot.lifecycle
        .compare_exchange(
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0),
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_ACTIVE, 0),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

#[cold]
#[track_caller]
fn reservation_state_fail_stop() -> ! {
    #[cfg(test)]
    panic!("scheduler reservation lifecycle invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::ReservationState,
        &[],
    );
}

#[derive(Clone, Copy)]
struct ReservationTerminalEntryV1 {
    slot: &'static Slot,
    binding: &'static AtomicU64,
    generation: u16,
    pid: u32,
    payload: u32,
}

/// Normal exact release remains before the no-return frontier, so it may
/// revalidate the armed owner and release its journal on the current executor.
/// Terminal commit deliberately does not call this validation-bearing helper.
fn complete_exact_release_pre_terminal_infallible(entry: ReservationTerminalEntryV1) {
    let Some(expected_binding) = encode_pid_res_binding(entry.pid, entry.payload) else {
        reservation_state_fail_stop();
    };
    if entry.binding.load(Ordering::Acquire) != expected_binding
        || entry.slot.attached_pid.load(Ordering::Acquire) != entry.pid
        || entry.slot.lifecycle.load(Ordering::Acquire)
            != slot_lifecycle_word(entry.generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0)
        || !slot_generation_is_exact(entry.slot, entry.generation)
    {
        reservation_state_fail_stop();
    }
    entry.binding.store(0, Ordering::Release);
    entry.slot.attached_pid.store(0, Ordering::Release);
    entry.slot.lifecycle.store(
        slot_lifecycle_word(entry.generation, SLOT_LIFECYCLE_ACTIVE, 0),
        Ordering::Release,
    );
}

/// Reversible ownership of every scheduler reservation attached to one exact
/// exiting PID set. `SEALED` rejects new attach/update/read/account operations
/// while operations admitted before the seal drain naturally.
#[must_use = "dropping a reservation group-exit seal restores every slot to ACTIVE"]
pub struct SchedReservationGroupExitTerminalSealV1<const CAPACITY: usize> {
    entries: Vec<ReservationTerminalEntryV1>,
    terminal: bool,
    _capacity: core::marker::PhantomData<[(); CAPACITY]>,
}

impl<const CAPACITY: usize> SchedReservationGroupExitTerminalSealV1<CAPACITY> {
    /// Report whether every operation admitted before SEALED has released its
    /// generation-bound guard. This is observation only and changes no state.
    pub fn operations_drained(&self) -> bool {
        self.entries.iter().all(|entry| {
            entry.slot.lifecycle.load(Ordering::Acquire)
                == slot_lifecycle_word(entry.generation, SLOT_LIFECYCLE_SEALED, 0)
        })
    }

    fn abort_in_place(&mut self) {
        if self.terminal {
            return;
        }
        for entry in self.entries.iter().rev() {
            if !restore_sealed_slot_active(entry.slot, entry.generation) {
                reservation_state_fail_stop();
            }
        }
        self.terminal = true;
    }

    fn rollback_armed_prefix_to_sealed(&self, armed: usize) {
        for rollback in self.entries[..armed].iter().rev() {
            if rollback
                .slot
                .lifecycle
                .compare_exchange(
                    slot_lifecycle_word(rollback.generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0),
                    slot_lifecycle_word(rollback.generation, SLOT_LIFECYCLE_SEALED, 0),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                reservation_state_fail_stop();
            }
        }
    }

    /// Restore all preserved bindings and reservation values to `ACTIVE`.
    pub fn abort(mut self) {
        self.abort_in_place();
    }

    /// Close the reversible phase only after every pre-seal operation drained.
    /// Failure returns the exact SEALED owner; no binding or reservation value
    /// has changed and the caller may retry or abort.
    pub fn arm_terminal_commit(
        mut self,
    ) -> Result<
        SchedReservationGroupExitTerminalArmedV1<CAPACITY>,
        (Error, SchedReservationGroupExitTerminalSealV1<CAPACITY>),
    > {
        for entry in &self.entries {
            let Some(expected_binding) = encode_pid_res_binding(entry.pid, entry.payload) else {
                return Err((Error::Invalid, self));
            };
            if entry.slot.lifecycle.load(Ordering::Acquire)
                != slot_lifecycle_word(entry.generation, SLOT_LIFECYCLE_SEALED, 0)
                || entry.binding.load(Ordering::Acquire) != expected_binding
                || entry.slot.attached_pid.load(Ordering::Acquire) != entry.pid
            {
                return Err((Error::Busy, self));
            }
        }

        let mut armed = 0;
        while armed < self.entries.len() {
            let entry = self.entries[armed];
            if !arm_sealed_slot_generation(entry.slot, entry.generation) {
                self.rollback_armed_prefix_to_sealed(armed);
                return Err((Error::Busy, self));
            }
            armed += 1;
        }

        let entries = core::mem::take(&mut self.entries);
        self.terminal = true;
        Ok(SchedReservationGroupExitTerminalArmedV1 {
            entries,
            terminal: false,
            _capacity: core::marker::PhantomData,
        })
    }
}

impl<const CAPACITY: usize> Drop for SchedReservationGroupExitTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

/// Allocation-free, lookup-free owner of the post-frontier scheduler
/// reservation detach suffix.
#[must_use = "dropping an armed reservation terminal restores ACTIVE"]
pub struct SchedReservationGroupExitTerminalArmedV1<const CAPACITY: usize> {
    entries: Vec<ReservationTerminalEntryV1>,
    terminal: bool,
    _capacity: core::marker::PhantomData<[(); CAPACITY]>,
}

impl<const CAPACITY: usize> SchedReservationGroupExitTerminalArmedV1<CAPACITY> {
    fn abort_in_place(&mut self) {
        if self.terminal {
            return;
        }
        for entry in self.entries.iter().rev() {
            if !restore_armed_slot_active(entry.slot, entry.generation) {
                reservation_state_fail_stop();
            }
        }
        self.terminal = true;
    }

    /// Return to the exact pre-frontier ACTIVE state without changing any
    /// binding or reservation value.
    pub fn abort(mut self) {
        self.abort_in_place();
    }

    /// Complete a normal exact release before any no-return execution frontier.
    /// The journal is deliberately released by ordinary Drop on the current
    /// executor because this path remains reversible at the composition level.
    pub fn complete_pre_terminal_infallible(mut self) {
        for entry in self.entries.iter().copied() {
            complete_exact_release_pre_terminal_infallible(entry);
        }
        self.terminal = true;
    }
}

impl<const CAPACITY: usize> Drop for SchedReservationGroupExitTerminalArmedV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

/// Seal the scheduler-reservation bindings for one exact group-exit member
/// list. Missing bindings are valid no-ops; malformed or concurrently changing
/// bindings fail closed and roll back every seal already acquired.
pub fn prepare_group_exit_terminal<const CAPACITY: usize>(
    members: &[u32],
) -> Result<SchedReservationGroupExitTerminalSealV1<CAPACITY>, Error> {
    if members.len() > CAPACITY {
        return Err(Error::Invalid);
    }
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(members.len())
        .map_err(|_| Error::Busy)?;
    let mut seal = SchedReservationGroupExitTerminalSealV1 {
        entries,
        terminal: false,
        _capacity: core::marker::PhantomData,
    };
    for (member_index, pid) in members.iter().copied().enumerate() {
        if pid == 0
            || (member_index > 0 && members[member_index - 1] >= pid)
            || members[..member_index]
                .iter()
                .copied()
                .any(|prior| pid_index(prior) == pid_index(pid))
        {
            return Err(Error::Invalid);
        }
        let Some(binding) = PID_RES_BINDING.get(pid_index(pid)) else {
            return Err(Error::Invalid);
        };
        let payload = match exact_pid_reservation_binding(binding, pid) {
            ExactPidReservationBindingV1::Unbound => continue,
            ExactPidReservationBindingV1::Bound(payload) => payload,
            ExactPidReservationBindingV1::Invalid => return Err(Error::Busy),
        };
        let res = ResId::make(RESERVATION_RESOURCE_TYPE, payload);
        let slot = slot_by_res_id(res)?;
        let (_, generation) = decode_payload(payload).ok_or(Error::NotFound)?;
        if seal
            .entries
            .iter()
            .any(|entry| core::ptr::eq(entry.slot, slot))
        {
            return Err(Error::Busy);
        }
        seal_slot_generation(slot, generation)?;
        seal.entries.push(ReservationTerminalEntryV1 {
            slot,
            binding,
            generation,
            pid,
            payload,
        });

        if reservation_payload_for_exact_pid(binding, pid) != Some(payload)
            || slot.attached_pid.load(Ordering::Acquire) != pid
            || !slot.used.load(Ordering::Acquire)
            || !slot_generation_is_exact(slot, generation)
        {
            return Err(Error::Busy);
        }
    }
    Ok(seal)
}

fn encode_payload(idx: usize, generation: u16) -> u32 {
    ((generation as u32) << INDEX_BITS) | (idx as u32)
}

fn decode_payload(payload: u32) -> Option<(usize, u16)> {
    let idx = (payload & INDEX_MASK) as usize;
    let generation = (payload >> INDEX_BITS) as u16;
    if idx >= SLOT_COUNT || generation == 0 {
        return None;
    }
    Some((idx, generation))
}

#[inline]
fn encode_pid_res_binding(pid: u32, payload: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    let stored_payload = payload.checked_add(1)?;
    Some((u64::from(stored_payload) << 32) | u64::from(pid))
}

#[inline]
fn decode_pid_res_binding(binding: u64) -> Option<(u32, u32)> {
    let pid = binding as u32;
    let stored_payload = (binding >> 32) as u32;
    if pid == 0 || stored_payload == 0 {
        return None;
    }
    Some((pid, stored_payload - 1))
}

#[inline]
fn reservation_payload_for_exact_pid(binding: &AtomicU64, pid: u32) -> Option<u32> {
    let (bound_pid, payload) = decode_pid_res_binding(binding.load(Ordering::Acquire))?;
    (bound_pid == pid).then_some(payload)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExactPidReservationBindingV1 {
    Unbound,
    Bound(u32),
    Invalid,
}

#[inline]
fn exact_pid_reservation_binding(binding: &AtomicU64, pid: u32) -> ExactPidReservationBindingV1 {
    let encoded = binding.load(Ordering::Acquire);
    if encoded == 0 {
        return ExactPidReservationBindingV1::Unbound;
    }
    match decode_pid_res_binding(encoded) {
        Some((bound_pid, payload)) if bound_pid == pid => {
            ExactPidReservationBindingV1::Bound(payload)
        }
        _ => ExactPidReservationBindingV1::Invalid,
    }
}

#[inline]
#[cfg(test)]
fn clear_reservation_binding_exact(binding: &AtomicU64, pid: u32, payload: u32) -> bool {
    let Some(expected) = encode_pid_res_binding(pid, payload) else {
        return false;
    };
    binding
        .compare_exchange(expected, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[inline]
fn attached_slot_for_exact_pid(pid: u32) -> Option<AttachedSlotOperation> {
    let idx = pid_index(pid);
    let binding = PID_RES_BINDING.get(idx)?;
    let payload = reservation_payload_for_exact_pid(binding, pid)?;
    let res = ResId::make(RESERVATION_RESOURCE_TYPE, payload);
    let (slot, operation) = slot_operation_by_res_id(res).ok()?;
    if reservation_payload_for_exact_pid(binding, pid) != Some(payload)
        || slot.attached_pid.load(Ordering::Acquire) != pid
    {
        return None;
    }
    Some(AttachedSlotOperation {
        slot,
        _operation: operation,
    })
}

/// The CPUs the exact reservation permits, independent of a temporary
/// exhausted budget or registered wait. Only an unbound slot is unlimited.
pub(super) fn cpu_mask(pid: u32) -> u64 {
    let Some(binding) = PID_RES_BINDING.get(pid_index(pid)) else {
        return 0;
    };
    match exact_pid_reservation_binding(binding, pid) {
        ExactPidReservationBindingV1::Unbound => u64::MAX,
        ExactPidReservationBindingV1::Invalid => 0,
        ExactPidReservationBindingV1::Bound(_) => attached_slot_for_exact_pid(pid)
            .map_or(0, |bound| bound.slot.core_mask.load(Ordering::Acquire)),
    }
}

struct AttachedSlotOperation {
    slot: &'static Slot,
    _operation: SlotOperationGuard,
}

fn slot_by_res_id(res: ResId) -> Result<&'static Slot, Error> {
    if res.ty() != RESERVATION_RESOURCE_TYPE {
        return Err(Error::Invalid);
    }
    let (idx, generation) = decode_payload(res.payload()).ok_or(Error::NotFound)?;
    let slot = &SLOTS[idx];
    if !slot.used.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    if !slot_generation_is_exact(slot, generation) {
        return Err(Error::NotFound);
    }
    Ok(slot)
}

fn slot_operation_by_res_id(res: ResId) -> Result<(&'static Slot, SlotOperationGuard), Error> {
    let slot = slot_by_res_id(res)?;
    let (_, generation) = decode_payload(res.payload()).ok_or(Error::NotFound)?;
    let operation = begin_slot_operation(slot, generation)?;
    if !slot.used.load(Ordering::Acquire) || !slot_generation_is_exact(slot, generation) {
        return Err(Error::NotFound);
    }
    Ok((slot, operation))
}

fn ns_to_ticks(ns: u64) -> Option<u64> {
    if ns == 0 {
        return None;
    }
    let hz = arch::tick_hz();
    if hz == 0 {
        return None;
    }
    let ticks = ((ns as u128) * (hz as u128)).div_ceil(1_000_000_000u128);
    Some(core::cmp::max(1, ticks as u64))
}

fn sanitize_core_mask(mask: u64) -> Option<u64> {
    if mask == 0 {
        return None;
    }
    let max_bits = arch::max_core().min(64) as u32;
    let valid_mask = if max_bits >= 64 {
        u64::MAX
    } else {
        (1u64 << max_bits) - 1
    };
    let online = arch::online_cpu_bitmap();
    let masked = mask & valid_mask;
    let masked = if online != 0 { masked & online } else { masked };
    if masked == 0 { None } else { Some(masked) }
}

fn apply_spec(slot: &Slot, spec: &SchedReservationV1, now_tick: u64) -> Result<(), Error> {
    if spec.version != RESERVATION_VERSION_V1 {
        return Err(Error::Invalid);
    }
    if spec.period_ns == 0 || spec.budget_ns == 0 {
        return Err(Error::Invalid);
    }
    let core_mask = sanitize_core_mask(spec.core_mask).ok_or(Error::Invalid)?;

    let period_ticks = ns_to_ticks(spec.period_ns).ok_or(Error::Invalid)?;
    let mut budget_ticks = ns_to_ticks(spec.budget_ns).ok_or(Error::Invalid)?;
    let deadline_ns = if spec.deadline_ns == 0 {
        spec.period_ns
    } else {
        spec.deadline_ns
    };
    let mut deadline_ticks = ns_to_ticks(deadline_ns).ok_or(Error::Invalid)?;

    if budget_ticks > period_ticks {
        budget_ticks = period_ticks;
    }
    if deadline_ticks > period_ticks {
        deadline_ticks = period_ticks;
    }

    slot.flags.store(spec.flags, Ordering::Release);
    slot.period_ns.store(spec.period_ns, Ordering::Release);
    slot.budget_ns.store(spec.budget_ns, Ordering::Release);
    slot.deadline_ns.store(deadline_ns, Ordering::Release);
    slot.core_mask.store(core_mask, Ordering::Release);
    slot.period_ticks.store(period_ticks, Ordering::Release);
    slot.budget_ticks.store(budget_ticks, Ordering::Release);
    slot.deadline_ticks.store(deadline_ticks, Ordering::Release);
    slot.remaining_ticks.store(budget_ticks, Ordering::Release);
    slot.next_period_tick
        .store(now_tick.saturating_add(period_ticks), Ordering::Release);
    slot.throttled.store(0, Ordering::Release);
    Ok(())
}

/// Start a fresh accounting epoch only after one exact idle reservation has
/// been attached to a new PID. Policy remains in the owner libOS: the Kernel
/// reuses the already-validated period/budget/core-mask mechanism and resets
/// no fields while another PID still owns the attachment.
fn reset_accounting_for_new_attachment(slot: &Slot, now_tick: u64) {
    let period_ticks = slot.period_ticks.load(Ordering::Acquire);
    let budget_ticks = slot.budget_ticks.load(Ordering::Acquire);
    if period_ticks == 0 || budget_ticks == 0 {
        reservation_state_fail_stop();
    }
    slot.remaining_ticks.store(budget_ticks, Ordering::Release);
    slot.next_period_tick
        .store(now_tick.saturating_add(period_ticks), Ordering::Release);
    slot.throttled.store(0, Ordering::Release);
    slot.run_ticks.store(0, Ordering::Release);
    slot.throttle_count.store(0, Ordering::Release);
    slot.period_count.store(0, Ordering::Release);
    slot.deadline_miss_count.store(0, Ordering::Release);
}

pub fn create(owner_pid: u32, spec: &SchedReservationV1) -> Result<Capability, Error> {
    let now = arch::tick_count();
    for (idx, slot) in SLOTS.iter().enumerate() {
        if next_slot_generation(slot.generation.load(Ordering::Acquire)).is_none() {
            continue;
        }
        if slot
            .used
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            continue;
        }
        let Some(generation) = next_slot_generation(slot.generation.load(Ordering::Acquire)) else {
            // Generation exhaustion is permanent. Leave the maximum generation
            // in place and return the slot to its non-allocatable unused state.
            slot.used.store(false, Ordering::Release);
            continue;
        };
        slot.generation.store(generation as u32, Ordering::Release);
        // The slot is visible to the allocator but rejects every operation
        // until capability claim and field initialization are complete.
        slot.lifecycle.store(
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0),
            Ordering::Release,
        );

        let res = ResId::make(RESERVATION_RESOURCE_TYPE, encode_payload(idx, generation));
        match RES_TABLE.claim(res, owner_pid) {
            Ok(()) => {}
            Err(ClaimError::Conflict(_)) => {
                slot.lifecycle.store(0, Ordering::Release);
                slot.used.store(false, Ordering::Release);
                continue;
            }
            Err(ClaimError::TableFull | ClaimError::Fenced) => {
                slot.lifecycle.store(0, Ordering::Release);
                slot.used.store(false, Ordering::Release);
                return Err(Error::Busy);
            }
        }

        slot.owner_pid.store(owner_pid, Ordering::Release);
        slot.attached_pid.store(0, Ordering::Release);
        slot.run_ticks.store(0, Ordering::Release);
        slot.throttle_count.store(0, Ordering::Release);
        slot.period_count.store(0, Ordering::Release);
        slot.deadline_miss_count.store(0, Ordering::Release);
        if apply_spec(slot, spec, now).is_err() {
            let _ = RES_TABLE.release(res, owner_pid);
            slot.lifecycle.store(0, Ordering::Release);
            slot.used.store(false, Ordering::Release);
            return Err(Error::Invalid);
        }
        slot.lifecycle.store(
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_ACTIVE, 0),
            Ordering::Release,
        );

        let rights = Rights::R | Rights::W | Rights::D;
        let cap = Capability {
            res_id: res.0,
            rights: rights.bits(),
            mac: make_mac(res.0, rights.bits()),
        };
        return Ok(cap);
    }
    Err(Error::Busy)
}

pub fn update(owner_pid: u32, cap: &Capability, spec: &SchedReservationV1) -> Result<(), Error> {
    let res = ResId::new(cap.res_id);
    let (slot, _operation) = slot_operation_by_res_id(res)?;
    if slot.owner_pid.load(Ordering::Acquire) != owner_pid {
        return Err(Error::Perm);
    }
    let _placement = super::config::guard_reservation(|| {
        (slot.attached_pid.load(Ordering::Acquire), spec.core_mask)
    })
    .ok_or(Error::Busy)?;
    let now = arch::tick_count();
    apply_spec(slot, spec, now)
}

pub fn attach(owner_pid: u32, cap: &Capability, pid: u32) -> Result<(), Error> {
    if pid == 0 {
        return Err(Error::Invalid);
    }
    let _resource_mutation = crate::sched::execution_retirement::begin_resource_mutation(pid)
        .map_err(|error| {
            use crate::sched::execution_retirement_core::ExecutionRetirementErrorV1;
            match error {
                ExecutionRetirementErrorV1::InvalidPid
                | ExecutionRetirementErrorV1::SlotOutOfRange => Error::Invalid,
                _ => Error::Busy,
            }
        })?;
    if crate::proc::PROC_TABLE.lock().get_opt(pid).is_none() {
        return Err(Error::NotFound);
    }

    let res = ResId::new(cap.res_id);
    let (slot, _operation) = slot_operation_by_res_id(res)?;
    if slot.owner_pid.load(Ordering::Acquire) != owner_pid {
        return Err(Error::Perm);
    }

    let idx = pid_index(pid);
    if idx >= PID_RES_BINDING.len() {
        return Err(Error::Invalid);
    }
    let _placement =
        super::config::guard_reservation(|| (pid, slot.core_mask.load(Ordering::Acquire)))
            .ok_or(Error::Busy)?;
    let Some(expected_binding) = encode_pid_res_binding(pid, res.payload()) else {
        return Err(Error::Invalid);
    };
    let claimed_slot =
        match slot
            .attached_pid
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(attached) if attached == pid => false,
            Err(_) => return Err(Error::Busy),
        };
    let binding = &PID_RES_BINDING[idx];
    match binding.compare_exchange(0, expected_binding, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {}
        Err(observed) if observed == expected_binding => {}
        Err(_) => {
            if claimed_slot
                && slot
                    .attached_pid
                    .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                reservation_state_fail_stop();
            }
            return Err(Error::Busy);
        }
    }
    if claimed_slot {
        // Both the reservation slot and the exact generation-bound PID
        // binding are now committed. Reset only at this point: doing so before
        // either CAS would let a failed/busy attach mutate another child's
        // live budget.
        reset_accounting_for_new_attachment(slot, crate::sched::arch::tick_count());
    }
    Ok(())
}

pub fn stats(owner_pid: u32, cap: &Capability) -> Result<SchedReservationStatsV1, Error> {
    let res = ResId::new(cap.res_id);
    let (slot, _operation) = slot_operation_by_res_id(res)?;
    if slot.owner_pid.load(Ordering::Acquire) != owner_pid {
        return Err(Error::Perm);
    }

    let stats = SchedReservationStatsV1 {
        version: RESERVATION_STATS_VERSION_V1,
        flags: slot.flags.load(Ordering::Acquire),
        period_ns: slot.period_ns.load(Ordering::Acquire),
        budget_ns: slot.budget_ns.load(Ordering::Acquire),
        deadline_ns: slot.deadline_ns.load(Ordering::Acquire),
        core_mask: slot.core_mask.load(Ordering::Acquire),
        run_ns: ticks_to_ns(slot.run_ticks.load(Ordering::Acquire)),
        throttle_count: slot.throttle_count.load(Ordering::Acquire),
        period_count: slot.period_count.load(Ordering::Acquire),
        deadline_miss_count: slot.deadline_miss_count.load(Ordering::Acquire),
    };
    Ok(stats)
}

fn ticks_to_ns(ticks: u64) -> u64 {
    let hz = arch::tick_hz();
    if hz == 0 {
        return 0;
    }
    ticks.saturating_mul(1_000_000_000u64 / hz)
}

fn refresh_slot(slot: &Slot, now_tick: u64) {
    let period = slot.period_ticks.load(Ordering::Acquire);
    if period == 0 {
        return;
    }
    let next = slot.next_period_tick.load(Ordering::Acquire);
    if next == 0 || now_tick < next {
        return;
    }
    let mut periods = 1u64;
    if now_tick > next {
        periods = (now_tick - next) / period + 1;
    }
    let new_next = next.saturating_add(period.saturating_mul(periods));
    slot.next_period_tick.store(new_next, Ordering::Release);
    let budget = slot.budget_ticks.load(Ordering::Acquire);
    slot.remaining_ticks.store(budget, Ordering::Release);
    slot.throttled.store(0, Ordering::Release);
    slot.period_count.fetch_add(periods, Ordering::Relaxed);
}

fn refresh_periods(now_tick: u64) {
    for slot in SLOTS.iter() {
        if !slot.used.load(Ordering::Acquire) {
            continue;
        }
        let Some(generation) = current_slot_generation(slot) else {
            continue;
        };
        let Ok(_operation) = begin_slot_operation(slot, generation) else {
            continue;
        };
        if !slot.used.load(Ordering::Acquire) || !slot_generation_is_exact(slot, generation) {
            continue;
        }
        refresh_slot(slot, now_tick);
    }
}

pub fn next_period_deadline(pid: u32, now_tick: u64) -> Option<u64> {
    let attached = attached_slot_for_exact_pid(pid)?;
    let slot = attached.slot;
    // Only a PID that the budget keeps off the core has a period to wait for.
    let refused = || {
        budget_refuses_dispatch(
            slot.flags.load(Ordering::Acquire),
            slot.throttled.load(Ordering::Acquire) != 0,
        )
    };
    if !refused() {
        return None;
    }
    refresh_slot(slot, now_tick);
    if !refused() {
        return None;
    }
    let next = slot.next_period_tick.load(Ordering::Acquire);
    if next == 0 || next <= now_tick {
        None
    } else {
        Some(next)
    }
}

pub fn on_tick(core_id: usize, now_tick: u64, current_pid: Option<u32>) {
    if core_id == 0 {
        refresh_periods(now_tick);
    }
    if TICKLESS_ENFORCEMENT {
        return;
    }

    let Some(pid) = current_pid else {
        return;
    };
    if crate::sched::waitset::is_blocked(pid) {
        return;
    }
    let Some(attached) = attached_slot_for_exact_pid(pid) else {
        return;
    };
    let slot = attached.slot;
    let remaining = slot.remaining_ticks.load(Ordering::Acquire);
    if remaining == 0 {
        return;
    }
    let next = remaining.saturating_sub(1);
    slot.remaining_ticks.store(next, Ordering::Release);
    slot.run_ticks.fetch_add(1, Ordering::Relaxed);
    perf::record_reservation_run_ticks(1);
    if next == 0 {
        slot.throttled.store(1, Ordering::Release);
        slot.throttle_count.fetch_add(1, Ordering::Relaxed);
        perf::record_reservation_throttle();
    }
}

pub fn account_run_ticks(pid: u32, core_id: usize, delta_ticks: u64) {
    if delta_ticks == 0 {
        return;
    }
    let Some(attached) = attached_slot_for_exact_pid(pid) else {
        return;
    };
    let slot = attached.slot;
    let now_tick = crate::sched::arch::tick_count();
    refresh_slot(slot, now_tick);
    let core_mask = slot.core_mask.load(Ordering::Acquire);
    if (core_mask & (1u64 << core_id)) == 0 {
        return;
    }
    let remaining = slot.remaining_ticks.load(Ordering::Acquire);
    if remaining == 0 {
        return;
    }
    let consumed = core::cmp::min(remaining, delta_ticks);
    let next = remaining.saturating_sub(consumed);
    slot.remaining_ticks.store(next, Ordering::Release);
    slot.run_ticks.fetch_add(consumed, Ordering::Relaxed);
    perf::record_reservation_run_ticks(consumed);
    if next == 0 {
        slot.throttled.store(1, Ordering::Release);
        slot.throttle_count.fetch_add(1, Ordering::Relaxed);
        perf::record_reservation_throttle();
    }
}

pub fn run_eligibility_snapshot(pid: u32, core_id: usize) -> RunEligibilitySnapshot {
    if crate::sched::waitset::is_blocked(pid) {
        return RunEligibilitySnapshot {
            waitset_blocked: true,
            ..RunEligibilitySnapshot::default()
        };
    }
    reservation_resource_eligibility_snapshot(pid, core_id)
}

// Resource eligibility is shared; no caller-controlled flag can bypass the
// ordinary dispatch path's blocked rejection above.
fn reservation_resource_eligibility_snapshot(pid: u32, core_id: usize) -> RunEligibilitySnapshot {
    let idx = pid_index(pid);
    if idx >= PID_RES_BINDING.len() {
        return RunEligibilitySnapshot {
            pid_index_valid: false,
            ..RunEligibilitySnapshot::default()
        };
    }
    let payload = match exact_pid_reservation_binding(&PID_RES_BINDING[idx], pid) {
        ExactPidReservationBindingV1::Unbound => {
            return RunEligibilitySnapshot {
                pid_index_valid: true,
                reservation_attached: false,
                reservation_slot_valid: true,
                reservation_core_allowed: true,
                can_run: true,
                ..RunEligibilitySnapshot::default()
            };
        }
        ExactPidReservationBindingV1::Bound(payload) => payload,
        ExactPidReservationBindingV1::Invalid => {
            return RunEligibilitySnapshot {
                pid_index_valid: true,
                reservation_attached: true,
                reservation_slot_valid: false,
                reservation_core_allowed: false,
                can_run: false,
                ..RunEligibilitySnapshot::default()
            };
        }
    };
    let res = ResId::make(RESERVATION_RESOURCE_TYPE, payload);
    let (slot, _operation) = match slot_operation_by_res_id(res) {
        Ok(active) => active,
        Err(Error::Busy) => {
            return RunEligibilitySnapshot {
                pid_index_valid: true,
                reservation_attached: true,
                reservation_slot_valid: true,
                reservation_core_allowed: false,
                can_run: false,
                ..RunEligibilitySnapshot::default()
            };
        }
        Err(_) => {
            return RunEligibilitySnapshot {
                pid_index_valid: true,
                reservation_attached: true,
                reservation_slot_valid: false,
                reservation_core_allowed: false,
                can_run: false,
                ..RunEligibilitySnapshot::default()
            };
        }
    };
    if reservation_payload_for_exact_pid(&PID_RES_BINDING[idx], pid) != Some(payload)
        || slot.attached_pid.load(Ordering::Acquire) != pid
    {
        return RunEligibilitySnapshot {
            pid_index_valid: true,
            reservation_attached: true,
            reservation_slot_valid: false,
            reservation_core_allowed: false,
            can_run: false,
            ..RunEligibilitySnapshot::default()
        };
    }
    let now_tick = crate::sched::arch::tick_count();
    refresh_slot(slot, now_tick);
    let core_mask = slot.core_mask.load(Ordering::Acquire);
    let core_allowed = core_id < 64 && (core_mask & (1u64 << core_id)) != 0;
    let throttled = slot.throttled.load(Ordering::Acquire) != 0;
    let refused = budget_refuses_dispatch(slot.flags.load(Ordering::Acquire), throttled);
    RunEligibilitySnapshot {
        waitset_blocked: false,
        pid_index_valid: true,
        reservation_attached: true,
        reservation_slot_valid: true,
        reservation_core_allowed: core_allowed,
        reservation_throttled: throttled,
        reservation_remaining_ticks: slot.remaining_ticks.load(Ordering::Acquire),
        reservation_next_period_tick: slot.next_period_tick.load(Ordering::Acquire),
        can_run: core_allowed && !refused,
    }
}

/// Whether an exhausted budget keeps its PID off the core until the next
/// period. A best-effort reservation states the share its owner asks for:
/// running past it is counted and reported, and never refused. Only a
/// reservation without that flag is a ceiling.
///
/// The owner sets the flag for work that others wait on. Refusing it leaves
/// the waiter blocked for the rest of the period while the core runs something
/// else or nothing: a service allowed 1 ms in 20 ms answered each request one
/// period late.
const fn budget_refuses_dispatch(flags: u32, throttled: bool) -> bool {
    throttled && abi::sched::reservation_budget_is_ceiling(flags)
}

#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisteredWaitResourceEligibilityV1 {
    Eligible,
    Ineligible,
    ReadyToConsume,
}

/// Read-only Empty/WFI eligibility for the caller's exact live registration.
/// A blocked registration is not a dispatch permit or invented readiness.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn registered_wait_resource_eligibility(
    registration: &crate::sched::waitset::WaitsetDispatchRegistrationV1,
    current_pid: u32,
    core_id: usize,
) -> Result<RegisteredWaitResourceEligibilityV1, crate::sched::waitset::WaitsetAccessErrorV1> {
    crate::sched::waitset::with_registered_wait_resource_query(
        registration,
        current_pid,
        |pid, readiness| {
            if readiness == crate::sched::waitset::RegisteredWaitReadinessV1::MatchingReady {
                return RegisteredWaitResourceEligibilityV1::ReadyToConsume;
            }
            if core_id < arch::max_core()
                && reservation_resource_eligibility_snapshot(pid, core_id).can_run
            {
                RegisteredWaitResourceEligibilityV1::Eligible
            } else {
                RegisteredWaitResourceEligibilityV1::Ineligible
            }
        },
    )
}

pub fn can_run(pid: u32, core_id: usize) -> bool {
    run_eligibility_snapshot(pid, core_id).can_run
}

pub(crate) fn destroy_with_resource_guard(
    res: ResId,
    owner_pid: u32,
    authority: ResAuthoritySnapshotV1,
    resource_guard: ResGenerationGuard<'static, RES_TABLE_SIZE>,
) -> Result<ResCommittedReleaseGuard<'static, RES_TABLE_SIZE>, Error> {
    if !resource_guard.matches_authority_exact(res, authority) {
        return Err(Error::Perm);
    }
    let slot = slot_by_res_id(res)?;
    if slot.owner_pid.load(Ordering::Acquire) != owner_pid {
        return Err(Error::Perm);
    }
    let (_, generation) = decode_payload(res.payload()).ok_or(Error::NotFound)?;
    seal_slot_generation(slot, generation)?;
    while slot.lifecycle.load(Ordering::Acquire)
        != slot_lifecycle_word(generation, SLOT_LIFECYCLE_SEALED, 0)
    {
        core::hint::spin_loop();
    }
    if slot.owner_pid.load(Ordering::Acquire) != owner_pid {
        if !restore_sealed_slot_active(slot, generation) {
            reservation_state_fail_stop();
        }
        return Err(Error::Perm);
    }
    let attached = slot.attached_pid.load(Ordering::Acquire);
    let attached_binding = if attached == 0 {
        None
    } else {
        let Some(binding) = PID_RES_BINDING.get(pid_index(attached)) else {
            if !restore_sealed_slot_active(slot, generation) {
                reservation_state_fail_stop();
            }
            return Err(Error::Busy);
        };
        if reservation_payload_for_exact_pid(binding, attached) != Some(res.payload()) {
            if !restore_sealed_slot_active(slot, generation) {
                reservation_state_fail_stop();
            }
            return Err(Error::Busy);
        }
        Some(binding)
    };
    if !arm_sealed_slot_generation(slot, generation) {
        if !restore_sealed_slot_active(slot, generation) {
            reservation_state_fail_stop();
        }
        return Err(Error::Busy);
    }
    let release_custody = resource_guard.commit_release_with_custody();
    if let Some(binding) = attached_binding {
        binding.store(0, Ordering::Release);
    }
    slot.attached_pid.store(0, Ordering::Release);
    slot.owner_pid.store(0, Ordering::Release);
    slot.flags.store(0, Ordering::Release);
    slot.period_ns.store(0, Ordering::Release);
    slot.budget_ns.store(0, Ordering::Release);
    slot.deadline_ns.store(0, Ordering::Release);
    slot.core_mask.store(0, Ordering::Release);
    slot.period_ticks.store(0, Ordering::Release);
    slot.budget_ticks.store(0, Ordering::Release);
    slot.deadline_ticks.store(0, Ordering::Release);
    slot.remaining_ticks.store(0, Ordering::Release);
    slot.next_period_tick.store(0, Ordering::Release);
    slot.throttled.store(0, Ordering::Release);
    slot.run_ticks.store(0, Ordering::Release);
    slot.throttle_count.store(0, Ordering::Release);
    slot.period_count.store(0, Ordering::Release);
    slot.deadline_miss_count.store(0, Ordering::Release);
    slot.lifecycle.store(0, Ordering::Release);
    slot.used.store(false, Ordering::Release);
    Ok(release_custody)
}

pub fn errno_from(err: Error) -> isize {
    match err {
        Error::Invalid => -EINVAL,
        Error::Busy => -EBUSY,
        Error::Perm => -EPERM,
        Error::NotFound => -ENOENT,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ExactPidReservationBindingV1, SLOT_GENERATION_EXHAUSTED, SLOT_LIFECYCLE_ACTIVE,
        SLOT_LIFECYCLE_COMMIT_ARMED, SLOT_LIFECYCLE_SEALED, Slot, arm_sealed_slot_generation,
        budget_refuses_dispatch, clear_reservation_binding_exact, encode_pid_res_binding,
        exact_pid_reservation_binding, finish_slot_operation, next_slot_generation,
        reservation_payload_for_exact_pid, reset_accounting_for_new_attachment,
        restore_armed_slot_active, restore_sealed_slot_active, seal_slot_generation,
        slot_generation_is_exact, slot_lifecycle_word,
    };
    use core::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn delayed_old_generation_release_cannot_clear_replacement_binding() {
        let old_pid = 0x0001_0011;
        let new_pid = 0x0002_0011;
        let old_payload = 0x0001_0021;
        let new_payload = 0x0002_0021;
        let binding = AtomicU64::new(encode_pid_res_binding(old_pid, old_payload).unwrap());

        assert!(clear_reservation_binding_exact(
            &binding,
            old_pid,
            old_payload
        ));
        binding.store(
            encode_pid_res_binding(new_pid, new_payload).unwrap(),
            Ordering::Release,
        );

        assert!(!clear_reservation_binding_exact(
            &binding,
            old_pid,
            old_payload
        ));
        assert_eq!(
            reservation_payload_for_exact_pid(&binding, new_pid),
            Some(new_payload)
        );
    }

    #[test]
    fn only_zero_binding_is_an_unbound_generation() {
        let current_pid = 0x0004_0017;
        let stale_pid = 0x0003_0017;
        let payload = 0x0005_0031;
        let binding = AtomicU64::new(0);

        assert_eq!(
            exact_pid_reservation_binding(&binding, current_pid),
            ExactPidReservationBindingV1::Unbound
        );
        binding.store(
            encode_pid_res_binding(stale_pid, payload).unwrap(),
            Ordering::Release,
        );
        assert_eq!(
            exact_pid_reservation_binding(&binding, current_pid),
            ExactPidReservationBindingV1::Invalid
        );
        binding.store(
            encode_pid_res_binding(current_pid, payload).unwrap(),
            Ordering::Release,
        );
        assert_eq!(
            exact_pid_reservation_binding(&binding, current_pid),
            ExactPidReservationBindingV1::Bound(payload)
        );
        binding.store(current_pid as u64, Ordering::Release);
        assert_eq!(
            exact_pid_reservation_binding(&binding, current_pid),
            ExactPidReservationBindingV1::Invalid
        );
    }

    #[test]
    fn sealed_slot_arms_only_after_active_operations_drain() {
        let generation = 7;
        let slot = Slot::new();
        slot.lifecycle.store(
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_ACTIVE, 1),
            Ordering::Release,
        );

        assert!(seal_slot_generation(&slot, generation).is_ok());
        assert_eq!(
            slot.lifecycle.load(Ordering::Acquire),
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_SEALED, 1)
        );
        assert!(!arm_sealed_slot_generation(&slot, generation));
        assert!(finish_slot_operation(&slot.lifecycle, generation));
        assert!(arm_sealed_slot_generation(&slot, generation));
        assert_eq!(
            slot.lifecycle.load(Ordering::Acquire),
            slot_lifecycle_word(generation, SLOT_LIFECYCLE_COMMIT_ARMED, 0)
        );
        assert!(restore_armed_slot_active(&slot, generation));
    }

    #[test]
    fn sealed_abort_preserves_values_and_stale_drop_cannot_touch_reuse() {
        let old_generation = 8;
        let new_generation = 9;
        let slot = Slot::new();
        slot.owner_pid.store(41, Ordering::Release);
        slot.attached_pid.store(42, Ordering::Release);
        slot.lifecycle.store(
            slot_lifecycle_word(old_generation, SLOT_LIFECYCLE_ACTIVE, 0),
            Ordering::Release,
        );

        assert!(seal_slot_generation(&slot, old_generation).is_ok());
        assert!(restore_sealed_slot_active(&slot, old_generation));
        assert_eq!(slot.owner_pid.load(Ordering::Acquire), 41);
        assert_eq!(slot.attached_pid.load(Ordering::Acquire), 42);

        slot.lifecycle.store(
            slot_lifecycle_word(new_generation, SLOT_LIFECYCLE_ACTIVE, 1),
            Ordering::Release,
        );
        assert!(!finish_slot_operation(&slot.lifecycle, old_generation));
        assert_eq!(
            slot.lifecycle.load(Ordering::Acquire),
            slot_lifecycle_word(new_generation, SLOT_LIFECYCLE_ACTIVE, 1)
        );
    }

    #[test]
    fn max_generation_is_issued_once_then_slot_is_permanently_exhausted() {
        assert_eq!(
            next_slot_generation(SLOT_GENERATION_EXHAUSTED - 1),
            Some(u16::MAX)
        );
        assert_eq!(next_slot_generation(SLOT_GENERATION_EXHAUSTED), None);
        assert_eq!(next_slot_generation(SLOT_GENERATION_EXHAUSTED), None);
        assert_eq!(next_slot_generation(SLOT_GENERATION_EXHAUSTED + 1), None);

        let slot = Slot::new();
        slot.generation
            .store(SLOT_GENERATION_EXHAUSTED, Ordering::Release);
        assert!(slot_generation_is_exact(&slot, u16::MAX));
        assert!(!slot_generation_is_exact(&slot, 1));
    }

    #[test]
    fn an_exhausted_budget_is_a_ceiling_only_without_the_best_effort_flag() {
        use abi::sched::{
            SCHED_RES_FLAG_ALLOW_BURST, SCHED_RES_FLAG_BEST_EFFORT, SCHED_RES_FLAG_HARD_RT,
        };
        for flags in [0, SCHED_RES_FLAG_HARD_RT, SCHED_RES_FLAG_ALLOW_BURST] {
            assert!(budget_refuses_dispatch(flags, true));
            assert!(!budget_refuses_dispatch(flags, false));
        }
        for flags in [
            SCHED_RES_FLAG_BEST_EFFORT,
            SCHED_RES_FLAG_BEST_EFFORT | SCHED_RES_FLAG_ALLOW_BURST,
        ] {
            assert!(!budget_refuses_dispatch(flags, true));
            assert!(!budget_refuses_dispatch(flags, false));
        }
    }

    #[test]
    fn a_new_attachment_gets_a_fresh_budget_epoch_without_changing_profile() {
        let slot = Slot::new();
        slot.period_ticks.store(20, Ordering::Release);
        slot.budget_ticks.store(7, Ordering::Release);
        slot.period_ns.store(20_000, Ordering::Release);
        slot.budget_ns.store(7_000, Ordering::Release);
        slot.core_mask.store(0x3, Ordering::Release);
        slot.remaining_ticks.store(0, Ordering::Release);
        slot.next_period_tick.store(999, Ordering::Release);
        slot.throttled.store(1, Ordering::Release);
        slot.run_ticks.store(19, Ordering::Release);
        slot.throttle_count.store(3, Ordering::Release);
        slot.period_count.store(4, Ordering::Release);
        slot.deadline_miss_count.store(5, Ordering::Release);

        reset_accounting_for_new_attachment(&slot, 100);

        assert_eq!(slot.remaining_ticks.load(Ordering::Acquire), 7);
        assert_eq!(slot.next_period_tick.load(Ordering::Acquire), 120);
        assert_eq!(slot.throttled.load(Ordering::Acquire), 0);
        assert_eq!(slot.run_ticks.load(Ordering::Acquire), 0);
        assert_eq!(slot.throttle_count.load(Ordering::Acquire), 0);
        assert_eq!(slot.period_count.load(Ordering::Acquire), 0);
        assert_eq!(slot.deadline_miss_count.load(Ordering::Acquire), 0);
        assert_eq!(slot.period_ns.load(Ordering::Acquire), 20_000);
        assert_eq!(slot.budget_ns.load(Ordering::Acquire), 7_000);
        assert_eq!(slot.core_mask.load(Ordering::Acquire), 0x3);
    }
}
