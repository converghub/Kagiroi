use alloc::vec::Vec;
use core::marker::PhantomData;
use core::mem::{ManuallyDrop, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use sha2::{Digest, Sha256};

use crate::cap::res_table::{
    ClaimError, RES_TABLE, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
    ResCommittedReleaseGuard, ResDependencyPinV1, ResGenerationGuard, ResTableError,
};
use crate::cap::resid::ResId;
use crate::cap::{Capability, Rights, make_mac};
use crate::sched::execution_retirement_core::ExactPidSetV1;

pub const EVENT_TX_RESOURCE_TYPE: u8 = abi::capability::EVENT_TX_RESOURCE_TYPE_V1;

const INDEX_BITS: u32 = 12;
const INDEX_MASK: u32 = (1u32 << INDEX_BITS) - 1;
const SLOT_COUNT: usize = 1usize << INDEX_BITS;

const SLOT_FREE: u32 = 0;
const SLOT_RESERVED: u32 = 1;
const SLOT_ACTIVE: u32 = 2;
#[cfg(any(test, target_arch = "aarch64"))]
const SLOT_SEALED: u32 = 3;
const SLOT_EXHAUSTED: u32 = 4;
const OPERATION_GATE_CLOSED: u32 = 1 << 31;
const ACTIVE_OPERATION_MASK: u32 = !OPERATION_GATE_CLOSED;
const MAX_GENERATION: u32 = u16::MAX as u32;
const PROTECTED_ENDPOINT_EVENTTX_RECEIPT_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.producer_isolated_spsc.eventtx_receipt.v1\0";

fn protected_endpoint_eventtx_receipt_digest_v1(
    event_id: u32,
    generation: u16,
    source_pid: u32,
    owner_pid: u32,
    target_pid: u32,
    rate: u32,
    burst: u32,
    signal_capability: Capability,
    receive_capability: Capability,
    authority: ResAuthoritySnapshotV1,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_EVENTTX_RECEIPT_DIGEST_DOMAIN_V1);
    hasher.update(event_id.to_le_bytes());
    hasher.update(generation.to_le_bytes());
    hasher.update(0u16.to_le_bytes());
    hasher.update(source_pid.to_le_bytes());
    hasher.update(owner_pid.to_le_bytes());
    hasher.update(target_pid.to_le_bytes());
    hasher.update(rate.to_le_bytes());
    hasher.update(burst.to_le_bytes());
    hasher
        .update(abi::protected_endpoint::encode_protected_endpoint_cap_token_v1(signal_capability));
    hasher.update(
        abi::protected_endpoint::encode_protected_endpoint_cap_token_v1(receive_capability),
    );
    hasher.update(authority.meta.owner.to_le_bytes());
    hasher.update(authority.meta.generation.to_le_bytes());
    hasher.update([authority.meta.key_id]);
    hasher.update([0u8]);
    hasher.update(authority.meta.expiry.to_le_bytes());
    hasher.update(authority.incarnation.to_le_bytes());
    hasher.finalize().into()
}

struct Slot {
    phase: AtomicU32,
    active_operations: AtomicU32,
    generation: AtomicU32,
    source_pid: AtomicU32,
    owner_pid: AtomicU32,
    target_pid: AtomicU32,
    rate: AtomicU32,
    burst: AtomicU32,
    tokens: AtomicU32,
    refill_active: AtomicBool,
    last_refill_tick: AtomicU64,
    pending: AtomicBool,
    signals_total: AtomicU64,
    signals_suppressed: AtomicU64,
    signals_coalesced: AtomicU64,
}

impl Slot {
    const fn new() -> Self {
        Self {
            phase: AtomicU32::new(SLOT_FREE),
            active_operations: AtomicU32::new(0),
            generation: AtomicU32::new(0),
            source_pid: AtomicU32::new(0),
            owner_pid: AtomicU32::new(0),
            target_pid: AtomicU32::new(0),
            rate: AtomicU32::new(0),
            burst: AtomicU32::new(0),
            tokens: AtomicU32::new(0),
            refill_active: AtomicBool::new(false),
            last_refill_tick: AtomicU64::new(0),
            pending: AtomicBool::new(false),
            signals_total: AtomicU64::new(0),
            signals_suppressed: AtomicU64::new(0),
            signals_coalesced: AtomicU64::new(0),
        }
    }

    fn reserve_next_generation(&self) -> Option<u16> {
        let current = self.generation.load(Ordering::Acquire);
        if current >= MAX_GENERATION {
            self.phase.store(SLOT_EXHAUSTED, Ordering::Release);
            return None;
        }
        let next = current + 1;
        self.generation.store(next, Ordering::Release);
        Some(next as u16)
    }

    fn clear_payload(&self) {
        self.source_pid.store(0, Ordering::Release);
        self.owner_pid.store(0, Ordering::Release);
        self.target_pid.store(0, Ordering::Release);
        self.rate.store(0, Ordering::Release);
        self.burst.store(0, Ordering::Release);
        self.tokens.store(0, Ordering::Release);
        self.refill_active.store(false, Ordering::Release);
        self.last_refill_tick.store(0, Ordering::Release);
        self.pending.store(false, Ordering::Release);
        self.signals_total.store(0, Ordering::Release);
        self.signals_suppressed.store(0, Ordering::Release);
        self.signals_coalesced.store(0, Ordering::Release);
    }

    fn reusable_phase(&self) -> u32 {
        if self.generation.load(Ordering::Acquire) >= MAX_GENERATION {
            SLOT_EXHAUSTED
        } else {
            SLOT_FREE
        }
    }
}

static SLOTS: [Slot; SLOT_COUNT] = [const { Slot::new() }; SLOT_COUNT];
static NOW_TICK: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventTxError {
    Invalid,
    Busy,
    NotFound,
    Perm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalOutcome {
    Immediate,
    Suppressed,
}

struct EndpointGenerationGuardsV1 {
    _guards: [Option<crate::sched::config::RuntimeGenerationOperationGuardV1>; 3],
}

fn begin_endpoint_generation_guards(
    source_pid: u32,
    owner_pid: u32,
    target_pid: u32,
) -> Option<EndpointGenerationGuardsV1> {
    if source_pid == 0 || owner_pid == 0 || target_pid == 0 {
        return None;
    }
    let mut pids = [source_pid, owner_pid, target_pid];
    pids.sort_unstable();
    let mut guards = core::array::from_fn(|_| None);
    let mut guard_count = 0usize;
    for (index, pid) in pids.into_iter().enumerate() {
        if index != 0 && pids[index - 1] == pid {
            continue;
        }
        guards[guard_count] = Some(crate::sched::config::begin_runtime_generation_operation(
            pid,
        )?);
        guard_count += 1;
    }
    Some(EndpointGenerationGuardsV1 { _guards: guards })
}

fn acquire_slot_operation(slot: &Slot) -> bool {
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

struct EventTxOperationV1 {
    slot: &'static Slot,
    event_id: u32,
    owner_pid: u32,
    target_pid: u32,
    active: bool,
    _endpoint_generations: EndpointGenerationGuardsV1,
}

impl EventTxOperationV1 {
    fn finish(&mut self) {
        if self.active {
            self.slot.active_operations.fetch_sub(1, Ordering::Release);
            self.active = false;
        }
    }
}

impl Drop for EventTxOperationV1 {
    fn drop(&mut self) {
        self.finish();
    }
}

struct RefillWriterV1<'a>(&'a Slot);
impl Drop for RefillWriterV1<'_> {
    fn drop(&mut self) {
        self.0.refill_active.store(false, Ordering::Release);
    }
}
impl<'a> RefillWriterV1<'a> {
    fn try_begin(slot: &'a Slot) -> Option<Self> {
        slot.refill_active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self(slot))
    }
    fn refill(&self, now_tick: u64) {
        let slot = self.0;
        let rate = slot.rate.load(Ordering::Relaxed);
        let burst = slot.burst.load(Ordering::Relaxed);
        let previous = slot.last_refill_tick.load(Ordering::Acquire);
        if now_tick <= previous {
            return;
        }
        let credit = now_tick
            .saturating_sub(previous)
            .saturating_mul(u64::from(rate))
            .min(u64::from(burst)) as u32;
        let _ = slot
            .tokens
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < burst).then(|| current.saturating_add(credit).min(burst))
            });
        // Advancing while the bucket is full discards unused historical
        // credit before the first signal after a delayed publication.
        slot.last_refill_tick.store(now_tick, Ordering::Release);
    }
}

fn signal_slot(slot: &Slot, now_tick: u64) -> SignalOutcome {
    slot.signals_total.fetch_add(1, Ordering::Relaxed);
    if let Some(writer) = RefillWriterV1::try_begin(slot) {
        writer.refill(now_tick);
        loop {
            let current = slot.tokens.load(Ordering::Acquire);
            if current == 0 {
                break;
            }
            if slot
                .tokens
                .compare_exchange(current, current - 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                slot.pending.store(false, Ordering::Release);
                return SignalOutcome::Immediate;
            }
        }
    }
    // Contention is coalesced exactly like an exhausted bucket; never wait
    // for an IRQ-interrupted writer. Pending work survives until catchup.
    slot.signals_suppressed.fetch_add(1, Ordering::Relaxed);
    slot.pending.store(true, Ordering::Release);
    SignalOutcome::Suppressed
}

fn tick_slot(slot: &Slot, now_tick: u64) -> bool {
    let Some(writer) = RefillWriterV1::try_begin(slot) else {
        return false;
    };
    let rate = slot.rate.load(Ordering::Relaxed);
    let burst = slot.burst.load(Ordering::Relaxed);
    if rate == 0 || burst == 0 {
        return false;
    }
    writer.refill(now_tick);
    if !slot.pending.load(Ordering::Acquire) {
        return false;
    }
    loop {
        let current = slot.tokens.load(Ordering::Acquire);
        if current == 0 {
            return false;
        }
        if slot
            .tokens
            .compare_exchange(current, current - 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            continue;
        }
        if slot.pending.swap(false, Ordering::AcqRel) {
            slot.signals_coalesced.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        return false;
    }
}

fn encode_payload(index: usize, generation: u16) -> Option<u32> {
    if index >= SLOT_COUNT || generation == 0 {
        return None;
    }
    Some((u32::from(generation) << INDEX_BITS) | index as u32)
}

fn decode_payload(event_id: u32) -> Option<(usize, u16)> {
    let index = (event_id & INDEX_MASK) as usize;
    let generation = (event_id >> INDEX_BITS) as u16;
    let canonical = encode_payload(index, generation)?;
    (canonical == event_id).then_some((index, generation))
}

fn begin_event_operation(event_id: u32) -> Option<EventTxOperationV1> {
    let (index, generation) = decode_payload(event_id)?;
    let slot = &SLOTS[index];
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE
        || slot.generation.load(Ordering::Acquire) != generation as u32
    {
        return None;
    }
    let owner_pid = slot.owner_pid.load(Ordering::Acquire);
    let target_pid = slot.target_pid.load(Ordering::Acquire);
    let source_pid = slot.source_pid.load(Ordering::Acquire);
    let endpoint_generations = begin_endpoint_generation_guards(source_pid, owner_pid, target_pid)?;
    if !acquire_slot_operation(slot) {
        return None;
    }
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE
        || slot.generation.load(Ordering::Acquire) != generation as u32
        || slot.source_pid.load(Ordering::Acquire) != source_pid
        || slot.owner_pid.load(Ordering::Acquire) != owner_pid
        || slot.target_pid.load(Ordering::Acquire) != target_pid
    {
        slot.active_operations.fetch_sub(1, Ordering::Release);
        return None;
    }
    Some(EventTxOperationV1 {
        slot,
        event_id,
        owner_pid,
        target_pid,
        active: true,
        _endpoint_generations: endpoint_generations,
    })
}

fn begin_slot_operation(slot: &'static Slot) -> Option<EventTxOperationV1> {
    if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE {
        return None;
    }
    let generation = slot.generation.load(Ordering::Acquire);
    if generation == 0 || generation > MAX_GENERATION {
        return None;
    }
    let index = (slot as *const Slot as usize - SLOTS.as_ptr() as usize) / size_of::<Slot>();
    let event_id = encode_payload(index, generation as u16)?;
    begin_event_operation(event_id)
}

fn make_res_id(event_id: u32) -> ResId {
    ResId::make(EVENT_TX_RESOURCE_TYPE, event_id & 0x0FFF_FFFF)
}

/// Linear custody for one EventTx creation prefix.
///
/// While this value exists the EventTx slot remains `SLOT_RESERVED`, its RES
/// owner remains `OWNER_LOCKED`, and both endpoint generations remain pinned.
/// The event therefore cannot be signalled, queried, destroyed, or accepted
/// through a capability until the exact CapSlot publication is committed.
#[must_use = "EventTx creation must be composed with exact Cap publication or rolled back"]
pub(crate) struct EventTxCreationCustodyV1 {
    slot: &'static Slot,
    capability: Capability,
    resource_claim:
        Option<ResClaimPublicationCustodyV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>>,
    _endpoint_generations: EndpointGenerationGuardsV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl EventTxCreationCustodyV1 {
    #[cfg(test)]
    pub(crate) fn event_id(&self) -> u32 {
        crate::cap::resid::ResId::new(self.capability.res_id).payload()
    }

    pub(crate) fn capability(&self) -> Capability {
        self.capability
    }

    pub(crate) fn compose_capability_publication(
        self,
        publication: crate::cap::table::CapTablePublicationCustodyV1,
    ) -> EventTxCreationPublicationCustodyV1 {
        if publication.published_capability() != self.capability {
            event_tx_creation_fail_stop();
        }
        EventTxCreationPublicationCustodyV1 {
            creation: ManuallyDrop::new(self),
            publication: ManuallyDrop::new(publication),
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }

    fn commit_after_capability_publication(mut self) {
        let resource_claim = self
            .resource_claim
            .take()
            .unwrap_or_else(|| event_tx_creation_fail_stop());
        // `SLOT_ACTIVE` is the EventTx visibility frontier.  Keep the exact
        // RES owner locked until the local object is fully visible so group
        // exit can never observe a published owner without its resident
        // EventTx.  Everything after this CAS is an infallible linear suffix.
        if self
            .slot
            .phase
            .compare_exchange(
                SLOT_RESERVED,
                SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            event_tx_creation_fail_stop();
        }
        resource_claim.complete_capability_publication();
        self.terminal = true;
    }

    #[cfg(test)]
    fn commit_without_capability_for_test(self) {
        self.commit_after_capability_publication();
    }

    fn rollback_in_place(&mut self) {
        if self.terminal {
            return;
        }
        if self.slot.phase.load(Ordering::Acquire) != SLOT_RESERVED {
            event_tx_creation_fail_stop();
        }
        self.slot.clear_payload();
        self.resource_claim
            .take()
            .unwrap_or_else(|| event_tx_creation_fail_stop())
            .rollback_capability_publication();
        let reusable_phase = self.slot.reusable_phase();
        if self
            .slot
            .phase
            .compare_exchange(
                SLOT_RESERVED,
                reusable_phase,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            event_tx_creation_fail_stop();
        }
        self.terminal = true;
    }
}

impl Drop for EventTxCreationCustodyV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

/// Composed EventTx + exact CapSlot publication custody.
///
/// Drop order is contractual: while RES is still locked, the exact CapSlot is
/// rolled back first; only then are the EventTx payload and exact RES claim
/// removed. Commit is the sole infallible publication suffix.
#[must_use = "EventTx creation publication must be committed or rolled back"]
pub(crate) struct EventTxCreationPublicationCustodyV1 {
    creation: ManuallyDrop<EventTxCreationCustodyV1>,
    publication: ManuallyDrop<crate::cap::table::CapTablePublicationCustodyV1>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl EventTxCreationPublicationCustodyV1 {
    pub(crate) fn commit_infallible(mut self) {
        let publication = unsafe { ManuallyDrop::take(&mut self.publication) };
        if publication.commit().is_err() {
            event_tx_creation_fail_stop();
        }
        let creation = unsafe { ManuallyDrop::take(&mut self.creation) };
        creation.commit_after_capability_publication();
        self.terminal = true;
    }
}

impl Drop for EventTxCreationPublicationCustodyV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        let publication = unsafe { ManuallyDrop::take(&mut self.publication) };
        let capability_rollback = publication
            .begin_rollback()
            .unwrap_or_else(|_| event_tx_creation_fail_stop());
        let mut creation = unsafe { ManuallyDrop::take(&mut self.creation) };
        creation.rollback_in_place();
        drop(creation);
        capability_rollback.commit();
        self.terminal = true;
    }
}

/// Hidden creation owner for one protected-endpoint EventTx object.
///
/// Unlike the generic creation path, this owner accepts two exact unpublished
/// generation bindings, records the signaller separately from the terminal
/// owner/receiver, and mints only the two non-delegable projections frozen by
/// the protected-endpoint ABI.
#[must_use = "protected EventTx creation must publish both split projections or roll back"]
pub(crate) struct ProtectedEndpointEventTxCreationV1<'bindings> {
    slot: &'static Slot,
    event_id: u32,
    generation: u16,
    source_pid: u32,
    owner_pid: u32,
    target_pid: u32,
    rate: u32,
    burst: u32,
    signal_capability: Capability,
    receive_capability: Capability,
    authority: ResAuthoritySnapshotV1,
    resource_claim: Option<ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>>,
    terminal: bool,
    _generation_bindings: PhantomData<&'bindings ()>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl ProtectedEndpointEventTxCreationV1<'_> {
    pub(crate) fn commit_hidden_infallible(mut self) -> ProtectedEndpointEventTxOwnerV1 {
        let resource_claim = self
            .resource_claim
            .take()
            .unwrap_or_else(|| event_tx_creation_fail_stop());
        if self.slot.generation.load(Ordering::Acquire) != u32::from(self.generation)
            || self.slot.source_pid.load(Ordering::Acquire) != self.source_pid
            || self.slot.owner_pid.load(Ordering::Acquire) != self.owner_pid
            || self.slot.target_pid.load(Ordering::Acquire) != self.target_pid
            || self
                .slot
                .phase
                .compare_exchange(
                    SLOT_RESERVED,
                    SLOT_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            event_tx_creation_fail_stop();
        }
        let dependency_pin = resource_claim.complete_publication_with_dependency_pin();
        self.terminal = true;
        ProtectedEndpointEventTxOwnerV1 {
            slot: self.slot,
            event_id: self.event_id,
            generation: self.generation,
            source_pid: self.source_pid,
            owner_pid: self.owner_pid,
            target_pid: self.target_pid,
            rate: self.rate,
            burst: self.burst,
            signal_capability: self.signal_capability,
            receive_capability: self.receive_capability,
            authority: self.authority,
            dependency_pin: ManuallyDrop::new(dependency_pin),
            phase: ProtectedEndpointEventTxOwnerPhaseV1::Hidden,
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }

    fn rollback_in_place(&mut self) {
        if self.terminal {
            return;
        }
        if self.slot.phase.load(Ordering::Acquire) != SLOT_RESERVED
            || self.slot.generation.load(Ordering::Acquire) != u32::from(self.generation)
            || self.slot.source_pid.load(Ordering::Acquire) != self.source_pid
            || self.slot.owner_pid.load(Ordering::Acquire) != self.owner_pid
            || self.slot.target_pid.load(Ordering::Acquire) != self.target_pid
        {
            event_tx_creation_fail_stop();
        }
        self.slot.clear_payload();
        self.resource_claim
            .take()
            .unwrap_or_else(|| event_tx_creation_fail_stop())
            .rollback_capability_publication();
        if self
            .slot
            .phase
            .compare_exchange(
                SLOT_RESERVED,
                self.slot.reusable_phase(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            event_tx_creation_fail_stop();
        }
        self.terminal = true;
    }

    #[cfg(test)]
    pub(crate) const fn event_id(&self) -> u32 {
        self.event_id
    }

    #[cfg(test)]
    pub(crate) const fn source_pid(&self) -> u32 {
        self.source_pid
    }

    #[cfg(test)]
    pub(crate) const fn owner_pid(&self) -> u32 {
        self.owner_pid
    }

    #[cfg(test)]
    pub(crate) const fn target_pid(&self) -> u32 {
        self.target_pid
    }
}

impl Drop for ProtectedEndpointEventTxCreationV1<'_> {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtectedEndpointEventTxOwnerPhaseV1 {
    Hidden,
    VisibleRetained,
}

/// Retained exact EventTx object plus its sole RES dependency pin.
///
/// Hidden rollback releases the exact EventTx incarnation. Poison Drop keeps
/// the dependency pin intentionally leaked and the slot non-reusable; it
/// never converts retained custody into a PID-only tombstone.
#[must_use = "protected EventTx owner must roll back, remain retained, or enter poison"]
pub(crate) struct ProtectedEndpointEventTxOwnerV1 {
    slot: &'static Slot,
    event_id: u32,
    generation: u16,
    source_pid: u32,
    owner_pid: u32,
    target_pid: u32,
    rate: u32,
    burst: u32,
    signal_capability: Capability,
    receive_capability: Capability,
    authority: ResAuthoritySnapshotV1,
    dependency_pin: ManuallyDrop<ResDependencyPinV1<'static, RES_TABLE_SIZE>>,
    phase: ProtectedEndpointEventTxOwnerPhaseV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl ProtectedEndpointEventTxOwnerV1 {
    pub(crate) const fn event_id(&self) -> u32 {
        self.event_id
    }

    pub(crate) const fn generation(&self) -> u16 {
        self.generation
    }

    pub(crate) const fn source_pid(&self) -> u32 {
        self.source_pid
    }

    pub(crate) const fn target_pid(&self) -> u32 {
        self.target_pid
    }

    pub(crate) const fn signal_capability(&self) -> Capability {
        self.signal_capability
    }

    pub(crate) const fn receive_capability(&self) -> Capability {
        self.receive_capability
    }

    pub(crate) const fn authority(&self) -> ResAuthoritySnapshotV1 {
        self.authority
    }

    pub(crate) fn resident_exact(&self) -> bool {
        self.slot.phase.load(Ordering::Acquire) == SLOT_ACTIVE
            && self.slot.generation.load(Ordering::Acquire) == u32::from(self.generation)
            && self.slot.source_pid.load(Ordering::Acquire) == self.source_pid
            && self.slot.owner_pid.load(Ordering::Acquire) == self.owner_pid
            && self.slot.target_pid.load(Ordering::Acquire) == self.target_pid
            && self.slot.rate.load(Ordering::Acquire) == self.rate
            && self.slot.burst.load(Ordering::Acquire) == self.burst
            && self
                .dependency_pin
                .matches_authority_exact(make_res_id(self.event_id), self.authority)
    }

    pub(crate) fn canonical_receipt_digest_exact(&self) -> Option<[u8; 32]> {
        if !self.resident_exact() {
            return None;
        }
        let digest = protected_endpoint_eventtx_receipt_digest_v1(
            self.event_id,
            self.generation,
            self.source_pid,
            self.owner_pid,
            self.target_pid,
            self.rate,
            self.burst,
            self.signal_capability,
            self.receive_capability,
            self.authority,
        );
        (digest != [0; 32]).then_some(digest)
    }

    pub(crate) fn mark_visible_retained(&mut self) -> Result<(), EventTxError> {
        if self.terminal
            || self.phase != ProtectedEndpointEventTxOwnerPhaseV1::Hidden
            || !self.resident_exact()
        {
            return Err(EventTxError::Perm);
        }
        self.phase = ProtectedEndpointEventTxOwnerPhaseV1::VisibleRetained;
        Ok(())
    }

    fn rollback_hidden_in_place(&mut self) {
        if self.terminal || self.phase != ProtectedEndpointEventTxOwnerPhaseV1::Hidden {
            return;
        }
        if !self.resident_exact()
            || self.slot.active_operations.load(Ordering::Acquire) != 0
            || self
                .slot
                .phase
                .compare_exchange(
                    SLOT_ACTIVE,
                    SLOT_RESERVED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            event_tx_creation_fail_stop();
        }
        let pin = unsafe { ManuallyDrop::take(&mut self.dependency_pin) };
        let mut pin = ManuallyDrop::new(pin);
        if pin
            .release_owned_resource_exact(make_res_id(self.event_id), self.owner_pid)
            .is_err()
        {
            self.slot.phase.store(SLOT_ACTIVE, Ordering::Release);
            event_tx_creation_fail_stop();
        }
        self.slot.clear_payload();
        self.slot
            .phase
            .store(self.slot.reusable_phase(), Ordering::Release);
        self.terminal = true;
    }
}

impl Drop for ProtectedEndpointEventTxOwnerV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        match self.phase {
            ProtectedEndpointEventTxOwnerPhaseV1::Hidden => self.rollback_hidden_in_place(),
            ProtectedEndpointEventTxOwnerPhaseV1::VisibleRetained => {
                self.terminal = true;
                event_tx_creation_fail_stop();
            }
        }
    }
}

/// Prepare one cross-PID EventTx for an unpublished protected endpoint.
///
/// Resource ownership belongs to the receiver/terminal owner. The signaller
/// receives exactly W; the receiver receives exactly R|S. The generic
/// `prepare_create_event` contract and its combined rights remain unchanged.
pub(crate) fn prepare_protected_endpoint_event<'bindings>(
    signaller: &'bindings crate::cap::table::CapTableUnpublishedGenerationBindingV1<'_>,
    receiver: &'bindings crate::cap::table::CapTableUnpublishedGenerationBindingV1<'_>,
    rate: u32,
    burst: u32,
) -> Result<ProtectedEndpointEventTxCreationV1<'bindings>, EventTxError> {
    let source_pid = signaller.owner_pid();
    let owner_pid = receiver.owner_pid();
    if source_pid == 0
        || owner_pid == 0
        || source_pid == owner_pid
        || rate == 0
        || burst == 0
        || !signaller.remains_exact_unpublished_pair_with(receiver)
    {
        return Err(EventTxError::Perm);
    }

    // These move-only CapTable bindings are the construction authority for
    // the still-hidden endpoint.  The composite initial-generation origin
    // acquires scheduler/config custody only after the endpoint and its
    // BootInfo projection have been prepared, so requiring that later claim
    // here would create an impossible dependency cycle.  Runtime EventTx
    // operations continue to require the published generation guards.

    for (index, slot) in SLOTS.iter().enumerate() {
        if slot
            .phase
            .compare_exchange(
                SLOT_FREE,
                SLOT_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            continue;
        }
        let Some(generation) = slot.reserve_next_generation() else {
            continue;
        };
        let event_id = ((generation as u32) << INDEX_BITS) | index as u32;
        let resource = make_res_id(event_id);
        let resource_claim = match RES_TABLE.claim_with_publication_custody(resource, owner_pid) {
            Ok(custody) => custody,
            Err(ClaimError::Conflict(_)) => {
                slot.phase.store(slot.reusable_phase(), Ordering::Release);
                continue;
            }
            Err(ClaimError::TableFull | ClaimError::Fenced) => {
                slot.phase.store(slot.reusable_phase(), Ordering::Release);
                return Err(EventTxError::Busy);
            }
        };
        let Some(authority) = resource_claim.newly_acquired_authority_exact(resource, owner_pid)
        else {
            resource_claim.rollback_capability_publication();
            slot.phase.store(slot.reusable_phase(), Ordering::Release);
            continue;
        };

        slot.source_pid.store(source_pid, Ordering::Release);
        slot.owner_pid.store(owner_pid, Ordering::Release);
        slot.target_pid.store(owner_pid, Ordering::Release);
        slot.rate.store(rate, Ordering::Release);
        slot.burst.store(burst, Ordering::Release);
        slot.last_refill_tick
            .store(crate::sched::arch::tick_count(), Ordering::Release);
        slot.tokens.store(burst, Ordering::Release);
        slot.pending.store(false, Ordering::Release);
        slot.signals_total.store(0, Ordering::Release);
        slot.signals_suppressed.store(0, Ordering::Release);
        slot.signals_coalesced.store(0, Ordering::Release);
        slot.active_operations.store(0, Ordering::Release);

        let signal_rights = abi::protected_endpoint::PROTECTED_ENDPOINT_EVENTTX_SIGNAL_RIGHTS_V1;
        let receive_rights = abi::protected_endpoint::PROTECTED_ENDPOINT_EVENTTX_RECEIVE_RIGHTS_V1;
        let signal_capability = Capability {
            res_id: resource.0,
            rights: signal_rights,
            mac: make_mac(resource.0, signal_rights),
        };
        let receive_capability = Capability {
            res_id: resource.0,
            rights: receive_rights,
            mac: make_mac(resource.0, receive_rights),
        };
        return Ok(ProtectedEndpointEventTxCreationV1 {
            slot,
            event_id,
            generation,
            source_pid,
            owner_pid,
            target_pid: owner_pid,
            rate,
            burst,
            signal_capability,
            receive_capability,
            authority,
            resource_claim: Some(resource_claim),
            terminal: false,
            _generation_bindings: PhantomData,
            _not_send_sync: PhantomData,
        });
    }
    Err(EventTxError::Busy)
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) mod initial_image_pair {
    use super::*;
    use crate::cap::table::CapTableUnpublishedGenerationBindingV1;
    use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
    use abi::initial_image_export::InitialImageExportEventRequestV1;

    const EVENT_COUNT: usize = abi::initial_image_export::INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1;
    const _: [(); 2] = [(); EVENT_COUNT];

    #[derive(Clone, Copy)]
    struct LocalEventIdentityV1 {
        slot: &'static Slot,
        event_id: u32,
        generation: u16,
        owner_pid: u32,
        configuration: InitialImageExportEventRequestV1,
        capability: Capability,
        authority: ResAuthoritySnapshotV1,
    }

    impl LocalEventIdentityV1 {
        fn matches_slot(&self, phase: u32) -> bool {
            decode_payload(self.event_id)
                .is_some_and(|(_, generation)| generation == self.generation)
                && self.slot.phase.load(Ordering::Acquire) == phase
                && self.slot.generation.load(Ordering::Acquire) == u32::from(self.generation)
                && self.slot.source_pid.load(Ordering::Acquire) == self.owner_pid
                && self.slot.owner_pid.load(Ordering::Acquire) == self.owner_pid
                && self.slot.target_pid.load(Ordering::Acquire) == self.owner_pid
                && self.slot.rate.load(Ordering::Acquire) == self.configuration.rate
                && self.slot.burst.load(Ordering::Acquire) == self.configuration.burst
                && self.capability.res_id == make_res_id(self.event_id).0
                && self.capability.rights == (Rights::R | Rights::W | Rights::S).bits()
                && self.authority.meta.owner == self.owner_pid
        }
    }

    struct LocalEventReservationV1 {
        identity: LocalEventIdentityV1,
        claim: Option<ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>>,
    }

    impl LocalEventReservationV1 {
        fn reserved_exact(&self) -> bool {
            self.identity.matches_slot(SLOT_RESERVED)
                && self.identity.slot.active_operations.load(Ordering::Acquire) == 0
                && self.claim.as_ref().is_some_and(|claim| {
                    claim.newly_acquired_authority_exact(
                        make_res_id(self.identity.event_id),
                        self.identity.owner_pid,
                    ) == Some(self.identity.authority)
                })
        }

        fn materialize_hidden_infallible(mut self) -> LocalEventResidentV1 {
            if !self.reserved_exact() {
                event_tx_creation_fail_stop();
            }
            let claim = self
                .claim
                .take()
                .unwrap_or_else(|| event_tx_creation_fail_stop());
            if self
                .identity
                .slot
                .phase
                .compare_exchange(
                    SLOT_RESERVED,
                    SLOT_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                core::mem::forget(claim);
                event_tx_creation_fail_stop();
            }
            let pin = claim.complete_publication_with_dependency_pin();
            LocalEventResidentV1 {
                identity: self.identity,
                pin: ManuallyDrop::new(pin),
            }
        }
    }

    impl Drop for LocalEventReservationV1 {
        fn drop(&mut self) {
            if self.claim.is_none() {
                return;
            }
            if !self.reserved_exact() {
                event_tx_creation_fail_stop();
            }
            self.identity.slot.clear_payload();
            self.claim
                .take()
                .unwrap_or_else(|| event_tx_creation_fail_stop())
                .rollback_capability_publication();
            if self
                .identity
                .slot
                .phase
                .compare_exchange(
                    SLOT_RESERVED,
                    self.identity.slot.reusable_phase(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                event_tx_creation_fail_stop();
            }
        }
    }

    struct LocalEventResidentV1 {
        identity: LocalEventIdentityV1,
        pin: ManuallyDrop<ResDependencyPinV1<'static, RES_TABLE_SIZE>>,
    }

    impl LocalEventResidentV1 {
        fn resident_exact(&self) -> bool {
            self.identity.matches_slot(SLOT_ACTIVE)
                && self.pin.matches_authority_exact(
                    make_res_id(self.identity.event_id),
                    self.identity.authority,
                )
        }

        fn rollback_hidden(mut self) {
            if !self.resident_exact()
                || self.identity.slot.active_operations.load(Ordering::Acquire) != 0
                || self
                    .identity
                    .slot
                    .phase
                    .compare_exchange(
                        SLOT_ACTIVE,
                        SLOT_RESERVED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
            {
                event_tx_creation_fail_stop();
            }
            let pin = unsafe { ManuallyDrop::take(&mut self.pin) };
            let mut pin = ManuallyDrop::new(pin);
            if pin
                .release_owned_resource_exact(
                    make_res_id(self.identity.event_id),
                    self.identity.owner_pid,
                )
                .is_err()
            {
                self.identity
                    .slot
                    .phase
                    .store(SLOT_ACTIVE, Ordering::Release);
                event_tx_creation_fail_stop();
            }
            self.identity.slot.clear_payload();
            self.identity
                .slot
                .phase
                .store(self.identity.slot.reusable_phase(), Ordering::Release);
        }

        fn resident_in_group_exact(
            &self,
            reservation: &crate::cap::res_table::ResGroupExitReservation<'_, RES_TABLE_SIZE>,
            seal: &EventTxGroupTerminalSealV1<1>,
        ) -> bool {
            seal.armed
                && seal.members.as_slice() == [self.identity.owner_pid]
                && seal
                    .slots
                    .iter()
                    .any(|slot| core::ptr::eq(*slot, self.identity.slot))
                && self.identity.matches_slot(SLOT_SEALED)
                && self.identity.slot.active_operations.load(Ordering::Acquire)
                    == OPERATION_GATE_CLOSED
                && self.pin.matches_authority_exact(
                    make_res_id(self.identity.event_id),
                    self.identity.authority,
                )
                && self.pin.sole_release_reservation_matches_exact(reservation)
        }
    }

    /// Both real events remain RESERVED and both RES claims remain locked.
    /// The borrowed initial-image binding is retained until materialization;
    /// the CapTable/BootInfo compositor owns the only capability publication.
    #[must_use = "initial-image local event pair must materialize together or roll back"]
    pub(crate) struct InitialImageLocalEventPairCreationV1<'binding, 'claim> {
        binding: &'binding CapTableUnpublishedGenerationBindingV1<'claim>,
        events: [Option<LocalEventReservationV1>; EVENT_COUNT],
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl InitialImageLocalEventPairCreationV1<'_, '_> {
        pub(crate) fn identity(&self) -> UnpublishedGenerationIdentityV1 {
            self.binding.identity()
        }

        pub(crate) fn projections_exact(
            &self,
        ) -> Option<[(Capability, u16, ResAuthoritySnapshotV1); EVENT_COUNT]> {
            if !initial_binding_is_current(self.binding) {
                return None;
            }
            let [Some(first), Some(second)] = self.events.each_ref().map(Option::as_ref) else {
                return None;
            };
            if !first.reserved_exact()
                || !second.reserved_exact()
                || first.identity.owner_pid != self.binding.owner_pid()
                || second.identity.owner_pid != self.binding.owner_pid()
                || first.identity.event_id == second.identity.event_id
            {
                return None;
            }
            Some([first, second].map(|event| {
                (
                    event.identity.capability,
                    event.identity.generation,
                    event.identity.authority,
                )
            }))
        }

        /// The target CapTable must still be unpublished. The enclosing
        /// initial-image owner retains exact CapSlot reservations and closes
        /// execution admission while these two raw slots become resident.
        pub(crate) fn materialize_hidden_infallible(mut self) -> InitialImageLocalEventPairOwnerV1 {
            if self.projections_exact().is_none() {
                event_tx_creation_fail_stop();
            }
            let identity = self.binding.identity();
            let first = self.events[0]
                .take()
                .unwrap_or_else(|| event_tx_creation_fail_stop())
                .materialize_hidden_infallible();
            let second = self.events[1]
                .take()
                .unwrap_or_else(|| event_tx_creation_fail_stop())
                .materialize_hidden_infallible();
            InitialImageLocalEventPairOwnerV1 {
                identity,
                events: [Some(first), Some(second)],
                phase: LocalPairPhaseV1::Hidden,
                _not_send_sync: PhantomData,
            }
        }
    }

    impl Drop for InitialImageLocalEventPairCreationV1<'_, '_> {
        fn drop(&mut self) {
            for event in self.events.iter_mut().rev() {
                drop(event.take());
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LocalPairPhaseV1 {
        Hidden,
        VisibleRetained,
        PoisonRetained,
        Terminal,
    }

    /// Owns the two actual EventTx slots and RES dependency pins. Poison keeps
    /// both non-reusable; a copyable identity is never retirement authority.
    #[must_use = "local event pair must roll back, remain retained, or retire under the exact seal"]
    pub(crate) struct InitialImageLocalEventPairOwnerV1 {
        identity: UnpublishedGenerationIdentityV1,
        events: [Option<LocalEventResidentV1>; EVENT_COUNT],
        phase: LocalPairPhaseV1,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl InitialImageLocalEventPairOwnerV1 {
        pub(crate) fn resident_exact(&self, expected: UnpublishedGenerationIdentityV1) -> bool {
            self.phase != LocalPairPhaseV1::Terminal
                && self.identity == expected
                && self.events.iter().all(|event| {
                    event.as_ref().is_some_and(|event| {
                        event.identity.owner_pid == expected.full_pid() && event.resident_exact()
                    })
                })
        }

        /// Only an internal owner transition. The existing initial-image
        /// admission CAS remains the execution/publication frontier.
        pub(crate) fn mark_visible_retained(
            &mut self,
            expected: UnpublishedGenerationIdentityV1,
        ) -> Result<(), EventTxError> {
            if self.phase != LocalPairPhaseV1::Hidden || !self.resident_exact(expected) {
                return Err(EventTxError::Perm);
            }
            self.phase = LocalPairPhaseV1::VisibleRetained;
            Ok(())
        }

        pub(crate) fn append_release_dependencies_exact(
            &self,
            expected: UnpublishedGenerationIdentityV1,
            output: &mut Vec<crate::cap::res_table::ResGroupExitDependencyWitnessV1>,
        ) -> bool {
            if self.phase != LocalPairPhaseV1::VisibleRetained || !self.resident_exact(expected) {
                return false;
            }
            let [Some(first), Some(second)] = self.events.each_ref().map(Option::as_ref) else {
                return false;
            };
            let Some(first) = first.pin.sole_release_dependency_exact() else {
                return false;
            };
            let Some(second) = second.pin.sole_release_dependency_exact() else {
                return false;
            };
            if output.try_reserve(EVENT_COUNT).is_err() {
                return false;
            }
            output.extend([first, second]);
            true
        }

        pub(crate) fn resident_in_group_exact(
            &self,
            expected: UnpublishedGenerationIdentityV1,
            reservation: &crate::cap::res_table::ResGroupExitReservation<'_, RES_TABLE_SIZE>,
            seal: &EventTxGroupTerminalSealV1<1>,
        ) -> bool {
            self.phase == LocalPairPhaseV1::VisibleRetained
                && self.identity == expected
                && self.events.iter().all(|event| {
                    event.as_ref().is_some_and(|event| {
                        event.identity.owner_pid == expected.full_pid()
                            && event.resident_in_group_exact(reservation, seal)
                    })
                })
        }

        pub(crate) fn retire_in_group_infallible(
            mut self,
            expected: UnpublishedGenerationIdentityV1,
            reservation: &crate::cap::res_table::ResGroupExitReservation<'_, RES_TABLE_SIZE>,
            seal: &EventTxGroupTerminalSealV1<1>,
        ) {
            if !self.resident_in_group_exact(expected, reservation, seal) {
                self.phase = LocalPairPhaseV1::PoisonRetained;
                event_tx_creation_fail_stop();
            }
            for event in self.events.iter_mut().rev() {
                let mut event = event
                    .take()
                    .unwrap_or_else(|| event_tx_creation_fail_stop());
                let pin = unsafe { ManuallyDrop::take(&mut event.pin) };
                pin.retire_dependency_in_group_infallible(reservation);
            }
            self.phase = LocalPairPhaseV1::Terminal;
            // Existing N=1 group seal owns slot clearing; the RES reservation
            // owns release. This leaf does not mint either authority.
        }
    }

    impl Drop for InitialImageLocalEventPairOwnerV1 {
        fn drop(&mut self) {
            match self.phase {
                LocalPairPhaseV1::Hidden => {
                    for event in self.events.iter_mut().rev() {
                        event
                            .take()
                            .unwrap_or_else(|| event_tx_creation_fail_stop())
                            .rollback_hidden();
                    }
                    self.phase = LocalPairPhaseV1::Terminal;
                }
                LocalPairPhaseV1::VisibleRetained => event_tx_creation_fail_stop(),
                LocalPairPhaseV1::PoisonRetained | LocalPairPhaseV1::Terminal => {}
            }
            // ManuallyDrop pins deliberately remain resident in PoisonRetained.
        }
    }

    fn initial_binding_is_current(binding: &CapTableUnpublishedGenerationBindingV1<'_>) -> bool {
        binding.remains_exact_unpublished()
            // A pair member is not a scalar initial-image construction owner.
            && crate::cap::table::generation_claim_is_exact(binding.owner_pid())
    }

    fn reserve_local_event(
        owner_pid: u32,
        configuration: InitialImageExportEventRequestV1,
    ) -> Result<LocalEventReservationV1, EventTxError> {
        for (index, slot) in SLOTS.iter().enumerate() {
            if slot
                .phase
                .compare_exchange(
                    SLOT_FREE,
                    SLOT_RESERVED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }
            let Some(generation) = slot.reserve_next_generation() else {
                continue;
            };
            let event_id =
                encode_payload(index, generation).unwrap_or_else(|| event_tx_creation_fail_stop());
            let resource = make_res_id(event_id);
            let claim = match RES_TABLE.claim_with_publication_custody(resource, owner_pid) {
                Ok(claim) => claim,
                Err(ClaimError::Conflict(_)) => {
                    slot.phase.store(slot.reusable_phase(), Ordering::Release);
                    continue;
                }
                Err(ClaimError::TableFull | ClaimError::Fenced) => {
                    slot.phase.store(slot.reusable_phase(), Ordering::Release);
                    return Err(EventTxError::Busy);
                }
            };
            let Some(authority) = claim.newly_acquired_authority_exact(resource, owner_pid) else {
                claim.rollback_capability_publication();
                slot.phase.store(slot.reusable_phase(), Ordering::Release);
                continue;
            };
            slot.clear_payload();
            slot.source_pid.store(owner_pid, Ordering::Release);
            slot.owner_pid.store(owner_pid, Ordering::Release);
            slot.target_pid.store(owner_pid, Ordering::Release);
            slot.rate.store(configuration.rate, Ordering::Release);
            slot.burst.store(configuration.burst, Ordering::Release);
            slot.last_refill_tick
                .store(crate::sched::arch::tick_count(), Ordering::Release);
            slot.tokens.store(configuration.burst, Ordering::Release);
            slot.active_operations.store(0, Ordering::Release);
            let rights = (Rights::R | Rights::W | Rights::S).bits();
            return Ok(LocalEventReservationV1 {
                identity: LocalEventIdentityV1 {
                    slot,
                    event_id,
                    generation,
                    owner_pid,
                    configuration,
                    authority,
                    capability: Capability {
                        res_id: resource.0,
                        rights,
                        mac: make_mac(resource.0, rights),
                    },
                },
                claim: Some(claim),
            });
        }
        Err(EventTxError::Busy)
    }

    fn prepare_pair_with<'binding, 'claim>(
        binding: &'binding CapTableUnpublishedGenerationBindingV1<'claim>,
        configuration: [InitialImageExportEventRequestV1; EVENT_COUNT],
        mut reserve: impl FnMut(
            u32,
            InitialImageExportEventRequestV1,
        ) -> Result<LocalEventReservationV1, EventTxError>,
    ) -> Result<InitialImageLocalEventPairCreationV1<'binding, 'claim>, EventTxError> {
        if !initial_binding_is_current(binding) {
            return Err(EventTxError::Perm);
        }
        if configuration
            .iter()
            .any(|event| event.rate == 0 || event.burst == 0)
        {
            return Err(EventTxError::Invalid);
        }
        let mut pair = InitialImageLocalEventPairCreationV1 {
            binding,
            events: [None, None],
            _not_send_sync: PhantomData,
        };
        for (ordinal, configuration) in configuration.into_iter().enumerate() {
            let event = reserve(binding.owner_pid(), configuration)?;
            if event.identity.owner_pid != binding.owner_pid()
                || event.identity.configuration != configuration
                || !event.reserved_exact()
            {
                return Err(EventTxError::Perm);
            }
            pair.events[ordinal] = Some(event);
        }
        if pair.projections_exact().is_none() {
            return Err(EventTxError::Perm);
        }
        Ok(pair)
    }

    pub(crate) fn prepare_initial_image_local_event_pair<'binding, 'claim>(
        binding: &'binding CapTableUnpublishedGenerationBindingV1<'claim>,
        configuration: [InitialImageExportEventRequestV1; EVENT_COUNT],
    ) -> Result<InitialImageLocalEventPairCreationV1<'binding, 'claim>, EventTxError> {
        prepare_pair_with(binding, configuration, reserve_local_event)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn identity(pid: u32) -> UnpublishedGenerationIdentityV1 {
            UnpublishedGenerationIdentityV1::try_new(pid, 0x7310_0000, 71, u64::from(pid)).unwrap()
        }

        fn configuration() -> [InitialImageExportEventRequestV1; EVENT_COUNT] {
            [
                InitialImageExportEventRequestV1 { rate: 2, burst: 4 },
                InitialImageExportEventRequestV1 { rate: 3, burst: 5 },
            ]
        }

        // Isolated actual-slot/RES fault fixture for retained-owner consumers.
        // It does not stand in for the production allocator or a guest grant.
        fn fixture_event(
            table: &'static crate::cap::res_table::ResTable<RES_TABLE_SIZE>,
            slot: &'static Slot,
            index: usize,
            pid: u32,
            configuration: InitialImageExportEventRequestV1,
        ) -> LocalEventReservationV1 {
            assert_eq!(
                slot.phase.compare_exchange(
                    SLOT_FREE,
                    SLOT_RESERVED,
                    Ordering::AcqRel,
                    Ordering::Acquire
                ),
                Ok(SLOT_FREE)
            );
            let generation = slot.reserve_next_generation().unwrap();
            let event_id = encode_payload(index, generation).unwrap();
            let resource = make_res_id(event_id);
            let claim = table.claim_with_publication_custody(resource, pid).unwrap();
            let authority = claim.newly_acquired_authority_exact(resource, pid).unwrap();
            slot.source_pid.store(pid, Ordering::Release);
            slot.owner_pid.store(pid, Ordering::Release);
            slot.target_pid.store(pid, Ordering::Release);
            slot.rate.store(configuration.rate, Ordering::Release);
            slot.burst.store(configuration.burst, Ordering::Release);
            slot.last_refill_tick
                .store(crate::sched::arch::tick_count(), Ordering::Release);
            slot.tokens.store(configuration.burst, Ordering::Release);
            LocalEventReservationV1 {
                identity: LocalEventIdentityV1 {
                    slot,
                    event_id,
                    generation,
                    owner_pid: pid,
                    configuration,
                    authority,
                    capability: Capability {
                        res_id: resource.0,
                        rights: (Rights::R | Rights::W | Rights::S).bits(),
                        mac: 0,
                    },
                },
                claim: Some(claim),
            }
        }

        #[test]
        fn initial_image_local_pair_visible_custody_retains_actual_slots_and_dependency_pins() {
            // Local RES/SLOTS still publish through the actual global CAP table.
            let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
            static TABLE: crate::cap::res_table::ResTable<RES_TABLE_SIZE> =
                crate::cap::res_table::ResTable::new();
            static SLOTS: [Slot; 2] = [const { Slot::new() }; 2];
            const PID: u32 = (0xB314 << 12) | 0xB14;
            let claim =
                crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(PID)
                    .unwrap();
            let binding =
                crate::cap::table::bind_unpublished_generation_claim_exact(&claim, identity(PID))
                    .unwrap();
            let mut ordinal = 0;
            let pair = prepare_pair_with(&binding, configuration(), |pid, cfg| {
                let index = ordinal;
                ordinal += 1;
                Ok(fixture_event(&TABLE, &SLOTS[index], index, pid, cfg))
            })
            .unwrap();
            let projections = pair.projections_exact().unwrap();
            let mut owner = pair.materialize_hidden_infallible();
            assert_eq!(
                owner.mark_visible_retained(identity(PID + 1)),
                Err(EventTxError::Perm)
            );
            owner.mark_visible_retained(identity(PID)).unwrap();
            assert_eq!(
                owner.mark_visible_retained(identity(PID)),
                Err(EventTxError::Perm)
            );
            let mut dependencies = Vec::new();
            assert!(owner.append_release_dependencies_exact(identity(PID), &mut dependencies));
            assert_eq!(dependencies.len(), 2);
            // Same lifetime as the resident runtime bundle: retain the actual
            // owner instead of invoking forbidden visible rollback.
            core::mem::forget(owner);
            for (index, (cap, _, _)) in projections.into_iter().enumerate() {
                assert_eq!(SLOTS[index].phase.load(Ordering::Acquire), SLOT_ACTIVE);
                assert_eq!(SLOTS[index].owner_pid.load(Ordering::Acquire), PID);
                assert_eq!(TABLE.owner_of(ResId::new(cap.res_id)), Some(PID));
            }
            assert!(
                TABLE
                    .begin_group_exit_reservation_for_root_members_with_dependencies(
                        &[PID],
                        &[PID],
                        &[],
                        &[],
                    )
                    .is_err(),
                "actual leaked dependency pins must prevent an unproven release"
            );
            drop(binding);
            drop(claim);
        }

        #[test]
        fn initial_image_local_pair_retires_only_under_exact_single_target_group_custody() {
            // Local RES/SLOTS still publish through the actual global CAP table.
            let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
            static TABLE: crate::cap::res_table::ResTable<RES_TABLE_SIZE> =
                crate::cap::res_table::ResTable::new();
            static SLOTS: [Slot; 2] = [const { Slot::new() }; 2];
            const PID: u32 = (0xB315 << 12) | 0xB15;
            let claim =
                crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(PID)
                    .unwrap();
            let binding =
                crate::cap::table::bind_unpublished_generation_claim_exact(&claim, identity(PID))
                    .unwrap();
            let mut ordinal = 0;
            let pair = prepare_pair_with(&binding, configuration(), |pid, cfg| {
                let index = ordinal;
                ordinal += 1;
                Ok(fixture_event(&TABLE, &SLOTS[index], index, pid, cfg))
            })
            .unwrap();
            let projections = pair.projections_exact().unwrap();
            let mut owner = pair.materialize_hidden_infallible();
            owner.mark_visible_retained(identity(PID)).unwrap();
            let mut dependencies = Vec::new();
            assert!(owner.append_release_dependencies_exact(identity(PID), &mut dependencies));
            let reservation = match TABLE
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[PID],
                    &[PID],
                    &[],
                    &dependencies,
                )
                .unwrap()
            {
                crate::cap::res_table::ResGroupExitReservationBegin::Owner(owner) => owner,
                _ => panic!("fresh N=1 reservation"),
            };
            let seal = EventTxGroupTerminalSealV1::<1> {
                members: ExactPidSetV1::from_sorted(&[PID]).unwrap(),
                slots: alloc::vec![&SLOTS[0], &SLOTS[1]],
                armed: true,
            };
            assert!(!owner.resident_in_group_exact(identity(PID), &reservation, &seal));
            for slot in &SLOTS {
                assert_eq!(
                    slot.phase.compare_exchange(
                        SLOT_ACTIVE,
                        SLOT_SEALED,
                        Ordering::AcqRel,
                        Ordering::Acquire
                    ),
                    Ok(SLOT_ACTIVE)
                );
                slot.active_operations
                    .store(OPERATION_GATE_CLOSED, Ordering::Release);
            }
            assert!(owner.resident_in_group_exact(identity(PID), &reservation, &seal));
            assert!(!owner.resident_in_group_exact(identity(PID + 1), &reservation, &seal));
            SLOTS[1].generation.fetch_add(1, Ordering::AcqRel);
            assert!(!owner.resident_in_group_exact(identity(PID), &reservation, &seal));
            SLOTS[1].generation.fetch_sub(1, Ordering::AcqRel);
            owner.retire_in_group_infallible(identity(PID), &reservation, &seal);
            seal.commit_for_reversible_release();
            reservation.commit_release_for_reversible_release();
            for (index, (cap, _, _)) in projections.into_iter().enumerate() {
                assert_eq!(SLOTS[index].phase.load(Ordering::Acquire), SLOT_FREE);
                assert_eq!(TABLE.owner_of(ResId::new(cap.res_id)), Some(0));
            }
            drop(binding);
            drop(claim);
        }

        #[test]
        fn initial_image_local_pair_rejects_pair_member_binding_before_reservation() {
            // Local RES/SLOTS still publish through the actual global CAP table.
            let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
            let pids = [(0xB316 << 12) | 0xB16, (0xB317 << 12) | 0xB17];
            let identities = [
                identity(pids[0]),
                UnpublishedGenerationIdentityV1::try_new(
                    pids[1],
                    0x7320_0000,
                    72,
                    u64::from(pids[1]),
                )
                .unwrap(),
            ];
            let claim =
                crate::cap::table::claim_unpublished_generation_owner_pair_exact(identities)
                    .unwrap();
            let bindings =
                crate::cap::table::bind_unpublished_generation_claim_pair_exact(&claim, identities)
                    .unwrap();
            for binding in &bindings {
                assert!(binding.remains_exact_unpublished());
                let mut reservations = 0;
                assert!(matches!(
                    prepare_pair_with(binding, configuration(), |_, _| {
                        reservations += 1;
                        Err(EventTxError::Busy)
                    }),
                    Err(EventTxError::Perm)
                ));
                assert_eq!(reservations, 0);
            }
            drop(bindings);
            drop(claim);
        }

        #[test]
        fn initial_image_local_pair_second_failure_rolls_back_first_and_invalid_config_allocates_nothing()
         {
            // Local RES/SLOTS still publish through the actual global CAP table.
            let _global_caps = crate::cap::res_table::lock_shared_res_table_test_fixture();
            const PID: u32 = (0xB313 << 12) | 0xB13;
            crate::cap::init_secret(&[0x51; 32]);
            let claim =
                crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(PID)
                    .unwrap();
            let binding =
                crate::cap::table::bind_unpublished_generation_claim_exact(&claim, identity(PID))
                    .unwrap();
            let mut first = None;
            let mut count = 0;
            let result = prepare_pair_with(&binding, configuration(), |pid, config| {
                count += 1;
                if count == 2 {
                    return Err(EventTxError::Busy);
                }
                let event = reserve_local_event(pid, config)?;
                first = Some(event.identity);
                Ok(event)
            });
            assert!(matches!(&result, Err(EventTxError::Busy)));
            drop(result);
            assert_eq!(count, 2);
            let first = first.unwrap();
            assert_eq!(first.slot.phase.load(Ordering::Acquire), SLOT_FREE);
            assert_eq!(first.slot.owner_pid.load(Ordering::Acquire), 0);
            assert_eq!(RES_TABLE.owner_of(make_res_id(first.event_id)), Some(0));
            assert_eq!(lookup_owner_target(first.event_id), None);
            let mut invalid = configuration();
            invalid[1].burst = 0;
            let mut allocations = 0;
            assert!(matches!(
                prepare_pair_with(&binding, invalid, |_, _| {
                    allocations += 1;
                    Err(EventTxError::Busy)
                }),
                Err(EventTxError::Invalid)
            ));
            assert_eq!(allocations, 0);
            drop(binding);
            drop(claim);
        }
    }
}

#[cold]
#[track_caller]
fn event_tx_creation_fail_stop() -> ! {
    #[cfg(test)]
    panic!("EventTx creation custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::EventStopReason::TxCreation,
        &[],
    );
}

pub(crate) fn prepare_create_event(
    owner_pid: u32,
    rate: u32,
    burst: u32,
    target_pid: u32,
) -> Result<EventTxCreationCustodyV1, EventTxError> {
    if owner_pid == 0 || rate == 0 || burst == 0 {
        return Err(EventTxError::Invalid);
    }
    let target = if target_pid == 0 {
        owner_pid
    } else if target_pid != owner_pid {
        return Err(EventTxError::Perm);
    } else {
        target_pid
    };
    let endpoint_generations =
        begin_endpoint_generation_guards(owner_pid, owner_pid, target).ok_or(EventTxError::Perm)?;

    for (index, slot) in SLOTS.iter().enumerate() {
        if slot
            .phase
            .compare_exchange(
                SLOT_FREE,
                SLOT_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            continue;
        }
        let Some(generation) = slot.reserve_next_generation() else {
            continue;
        };
        let event_id = ((generation as u32) << INDEX_BITS) | index as u32;
        let resource = make_res_id(event_id);
        let resource_claim = match RES_TABLE.claim_with_publication_custody(resource, owner_pid) {
            Ok(custody) => custody,
            Err(ClaimError::Conflict(_)) => {
                slot.phase.store(slot.reusable_phase(), Ordering::Release);
                continue;
            }
            Err(ClaimError::TableFull | ClaimError::Fenced) => {
                slot.phase.store(slot.reusable_phase(), Ordering::Release);
                return Err(EventTxError::Busy);
            }
        };
        if resource_claim
            .newly_acquired_authority_exact(resource, owner_pid)
            .is_none()
        {
            // EventTx identities are allocator-minted.  An idempotent claim
            // proves only that an older object owns this ResId; it must never
            // be rebound to the newly reserved slot.
            resource_claim.rollback_capability_publication();
            slot.phase.store(slot.reusable_phase(), Ordering::Release);
            continue;
        }
        slot.source_pid.store(owner_pid, Ordering::Release);
        slot.owner_pid.store(owner_pid, Ordering::Release);
        slot.target_pid.store(target, Ordering::Release);
        slot.rate.store(rate, Ordering::Release);
        slot.burst.store(burst, Ordering::Release);
        slot.last_refill_tick
            .store(crate::sched::arch::tick_count(), Ordering::Release);
        slot.tokens.store(burst, Ordering::Release);
        slot.pending.store(false, Ordering::Release);
        slot.signals_total.store(0, Ordering::Release);
        slot.signals_suppressed.store(0, Ordering::Release);
        slot.signals_coalesced.store(0, Ordering::Release);
        slot.active_operations.store(0, Ordering::Release);

        // EventTx owns a typed terminal destroy path, so the allocator-minted
        // capability must carry S from first publication. T remains excluded:
        // EventTx delegation policy is explicit and must not be inferred from
        // lifecycle authority.
        let rights = Rights::R | Rights::W | Rights::D | Rights::S;
        let capability = Capability {
            res_id: resource.0,
            rights: rights.bits(),
            mac: make_mac(resource.0, rights.bits()),
        };
        return Ok(EventTxCreationCustodyV1 {
            slot,
            capability,
            resource_claim: Some(resource_claim),
            _endpoint_generations: endpoint_generations,
            terminal: false,
            _not_send_sync: PhantomData,
        });
    }
    Err(EventTxError::Busy)
}

/// Test-only convenience for legacy unit tests that exercise EventTx itself
/// without a process CapTable. Production creation must use
/// `prepare_create_event` and exact CapSlot publication custody.
#[cfg(test)]
pub fn create_event(
    owner_pid: u32,
    rate: u32,
    burst: u32,
    target_pid: u32,
) -> Result<(u32, Capability), EventTxError> {
    let creation = prepare_create_event(owner_pid, rate, burst, target_pid)?;
    let event_id = creation.event_id();
    let capability = creation.capability();
    creation.commit_without_capability_for_test();
    Ok((event_id, capability))
}

fn rollback_destroy_gate(slot: &Slot, operation: &mut EventTxOperationV1) {
    // Drop our admitted operation before reopening the gate. Clearing only the
    // gate bit preserves every operation that was already in flight, and the
    // ACTIVE phase is republished last so new admission cannot observe a
    // partially restored slot.
    operation.finish();
    let observed = slot
        .active_operations
        .fetch_and(ACTIVE_OPERATION_MASK, Ordering::AcqRel);
    if observed & OPERATION_GATE_CLOSED == 0
        || slot
            .phase
            .compare_exchange(
                SLOT_RESERVED,
                SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        event_tx_terminal_fail_stop();
    }
}

fn map_res_release_error(error: ResTableError) -> EventTxError {
    match error {
        ResTableError::Locked
        | ResTableError::DependencyPinned
        | ResTableError::Race
        | ResTableError::GenerationExhausted => EventTxError::Busy,
        ResTableError::NotFound | ResTableError::OwnerMismatch => EventTxError::Perm,
    }
}

fn finish_destroy_after_res_release(
    mut operation: EventTxOperationV1,
    release_result: Result<(), ResTableError>,
) -> Result<(), EventTxError> {
    let slot = operation.slot;
    if let Err(error) = release_result {
        rollback_destroy_gate(slot, &mut operation);
        return Err(map_res_release_error(error));
    }

    // RES ownership is the cross-domain authority. EventTx identity and
    // counters become reusable only after that release has succeeded.
    operation.finish();
    if slot
        .active_operations
        .compare_exchange(
            OPERATION_GATE_CLOSED,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        event_tx_terminal_fail_stop();
    }
    slot.clear_payload();
    let reusable_phase = slot.reusable_phase();
    if slot
        .phase
        .compare_exchange(
            SLOT_RESERVED,
            reusable_phase,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        event_tx_terminal_fail_stop();
    }
    Ok(())
}

pub(crate) fn destroy_event_with_resource_guard(
    event_id: u32,
    owner_pid: u32,
    authority: ResAuthoritySnapshotV1,
    resource_guard: ResGenerationGuard<'static, RES_TABLE_SIZE>,
) -> Result<ResCommittedReleaseGuard<'static, RES_TABLE_SIZE>, EventTxError> {
    if authority.meta.owner != owner_pid
        || !resource_guard.matches_authority_exact(make_res_id(event_id), authority)
    {
        return Err(EventTxError::Perm);
    }
    let mut operation = begin_event_operation(event_id).ok_or(EventTxError::NotFound)?;
    if operation.owner_pid != owner_pid {
        return Err(EventTxError::Perm);
    }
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
        return Err(EventTxError::Busy);
    }
    let observed = slot
        .active_operations
        .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel);
    if observed != 1 {
        rollback_destroy_gate(slot, &mut operation);
        return Err(EventTxError::Busy);
    }

    let release_custody = resource_guard.commit_release_with_custody();
    finish_destroy_after_res_release(operation, Ok(()))?;
    Ok(release_custody)
}

pub fn signal_event(event_id: u32) -> Result<SignalOutcome, EventTxError> {
    let operation = begin_event_operation(event_id).ok_or(EventTxError::NotFound)?;
    let outcome = signal_slot(operation.slot, crate::sched::arch::tick_count());
    if outcome == SignalOutcome::Immediate {
        crate::event::arch::notify_target(operation.target_pid);
    }
    Ok(outcome)
}

pub fn on_tick(now_tick: u64) {
    let now_tick = NOW_TICK.fetch_max(now_tick, Ordering::AcqRel).max(now_tick);
    for slot in SLOTS.iter() {
        let Some(operation) = begin_slot_operation(slot) else {
            continue;
        };
        if tick_slot(operation.slot, now_tick) {
            crate::event::arch::notify_target(operation.target_pid);
        }
    }
}

/// The caller retains exact CAP/RES custody. The operation gate additionally
/// pins the actual EventTx slot while its counters and endpoints are copied.
pub(crate) fn query_stats_authenticated(
    cap: Capability,
    authority: ResAuthoritySnapshotV1,
) -> Option<abi::eventtx::EventTxStatsV1> {
    if ResId::new(cap.res_id).ty() != EVENT_TX_RESOURCE_TYPE
        || cap.rights & Rights::R.bits() == 0
        || !crate::cap::verify_with_authority(&cap, authority)
    {
        return None;
    }
    let operation = begin_event_operation(ResId::new(cap.res_id).payload())?;
    if operation.owner_pid != authority.meta.owner {
        return None;
    }
    Some(stats_for_operation(&operation))
}

fn stats_for_operation(operation: &EventTxOperationV1) -> abi::eventtx::EventTxStatsV1 {
    let slot = operation.slot;
    abi::eventtx::EventTxStatsV1 {
        version: abi::eventtx::STATS_VERSION_V1,
        event_id: operation.event_id,
        owner_pid: operation.owner_pid,
        target_pid: operation.target_pid,
        rate: slot.rate.load(Ordering::Relaxed),
        burst: slot.burst.load(Ordering::Relaxed),
        tokens: slot.tokens.load(Ordering::Relaxed),
        pending: slot.pending.load(Ordering::Relaxed) as u32,
        active_events: 1,
        signals_total: slot.signals_total.load(Ordering::Relaxed),
        signals_suppressed: slot.signals_suppressed.load(Ordering::Relaxed),
        signals_coalesced: slot.signals_coalesced.load(Ordering::Relaxed),
        ..Default::default()
    }
}

pub fn query_stats(event_id: u32) -> abi::eventtx::EventTxStatsV1 {
    use abi::eventtx::{EventTxStatsV1, STATS_VERSION_V1};

    let mut output = EventTxStatsV1 {
        version: STATS_VERSION_V1,
        ..EventTxStatsV1::default()
    };
    if event_id == 0 {
        for slot in SLOTS.iter() {
            let Some(operation) = begin_slot_operation(slot) else {
                continue;
            };
            output.active_events = output.active_events.saturating_add(1);
            output.signals_total = output
                .signals_total
                .saturating_add(operation.slot.signals_total.load(Ordering::Relaxed));
            output.signals_suppressed = output
                .signals_suppressed
                .saturating_add(operation.slot.signals_suppressed.load(Ordering::Relaxed));
            output.signals_coalesced = output
                .signals_coalesced
                .saturating_add(operation.slot.signals_coalesced.load(Ordering::Relaxed));
        }
        return output;
    }

    let Some(operation) = begin_event_operation(event_id) else {
        output.event_id = event_id;
        return output;
    };
    stats_for_operation(&operation)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) enum EventTxTerminalSealErrorV1 {
    ConfigGenerationNotDrained { pid: u32 },
    JournalAllocationFailed,
    SlotChanged,
    ActiveOperationsPending,
}

#[must_use = "EventTx terminal seal must be aborted or committed"]
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86 uses reversible closeout; committed custody is consumed by the AArch64 T3b-1 no-return compositor"
    )
)]
pub(crate) struct EventTxGroupTerminalSealV1<const CAPACITY: usize> {
    members: ExactPidSetV1<CAPACITY>,
    slots: Vec<&'static Slot>,
    armed: bool,
}

#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86 uses reversible closeout; committed custody is consumed by the AArch64 T3b-1 no-return compositor"
    )
)]
impl<const CAPACITY: usize> EventTxGroupTerminalSealV1<CAPACITY> {
    pub(crate) fn exact_members(&self) -> &ExactPidSetV1<CAPACITY> {
        &self.members
    }

    fn abort_in_place(&mut self) {
        if !self.armed {
            return;
        }
        for slot in self.slots.iter().rev().copied() {
            slot.phase.store(SLOT_ACTIVE, Ordering::Release);
            slot.active_operations
                .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
        }
        self.armed = false;
    }

    pub(crate) fn abort(mut self) {
        self.abort_in_place();
    }

    /// Clear the sealed slots while the caller still owns a reversible
    /// executor. Heap journal storage is released before returning; the
    /// no-return compositor must use `commit_infallible` instead.
    pub(crate) fn commit_for_reversible_release(mut self) {
        for slot in self.slots.iter().copied() {
            slot.clear_payload();
            slot.active_operations.store(0, Ordering::Release);
            slot.phase.store(slot.reusable_phase(), Ordering::Release);
        }
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for EventTxGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: ExactPidSetV1<CAPACITY>,
) -> Result<EventTxGroupTerminalSealV1<CAPACITY>, EventTxTerminalSealErrorV1> {
    for pid in members.as_slice().iter().copied() {
        if !crate::sched::config::runtime_generation_terminal_is_drained(pid) {
            return Err(EventTxTerminalSealErrorV1::ConfigGenerationNotDrained { pid });
        }
    }
    let mut sealed_slots = Vec::new();
    sealed_slots
        .try_reserve(SLOT_COUNT)
        .map_err(|_| EventTxTerminalSealErrorV1::JournalAllocationFailed)?;
    for slot in SLOTS.iter() {
        if slot.phase.load(Ordering::Acquire) != SLOT_ACTIVE {
            continue;
        }
        let source_pid = slot.source_pid.load(Ordering::Acquire);
        let owner_pid = slot.owner_pid.load(Ordering::Acquire);
        let target_pid = slot.target_pid.load(Ordering::Acquire);
        if !members.contains(source_pid)
            && !members.contains(owner_pid)
            && !members.contains(target_pid)
        {
            continue;
        }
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
            rollback_terminal_slots(&sealed_slots);
            return Err(EventTxTerminalSealErrorV1::SlotChanged);
        }
        let operations = slot
            .active_operations
            .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel);
        if operations != 0
            || slot.source_pid.load(Ordering::Acquire) != source_pid
            || slot.owner_pid.load(Ordering::Acquire) != owner_pid
            || slot.target_pid.load(Ordering::Acquire) != target_pid
        {
            slot.phase.store(SLOT_ACTIVE, Ordering::Release);
            slot.active_operations
                .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
            rollback_terminal_slots(&sealed_slots);
            return Err(EventTxTerminalSealErrorV1::ActiveOperationsPending);
        }
        sealed_slots.push(slot);
    }
    Ok(EventTxGroupTerminalSealV1 {
        members,
        slots: sealed_slots,
        armed: true,
    })
}

#[cfg(any(test, target_arch = "aarch64"))]
fn rollback_terminal_slots(slots: &[&Slot]) {
    for slot in slots.iter().rev().copied() {
        slot.phase.store(SLOT_ACTIVE, Ordering::Release);
        slot.active_operations
            .fetch_and(ACTIVE_OPERATION_MASK, Ordering::Release);
    }
}

#[cold]
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "only committed AArch64 terminal custody can reach this fail-stop"
    )
)]
#[track_caller]
fn event_tx_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("EventTx terminal journal custody lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::EventStopReason::TxTerminal,
        &[],
    );
}

pub(crate) fn selftest_quiet(
    owner_pid: u32,
) -> Result<(abi::eventtx::EventTxStatsV1, SignalOutcome), EventTxError> {
    use abi::eventtx::{EventTxStatsV1, STATS_VERSION_V1};

    // Boot invokes this before scheduler/config publishes any PID generation.
    // Keep the sanity check local: it validates only the deterministic token
    // bucket mechanism and never publishes into SLOTS or RES_TABLE.
    let slot = Slot::new();
    slot.owner_pid.store(owner_pid, Ordering::Release);
    slot.target_pid.store(owner_pid, Ordering::Release);
    slot.rate.store(1, Ordering::Release);
    slot.burst.store(2, Ordering::Release);
    slot.tokens.store(2, Ordering::Release);
    let _ = signal_slot(&slot, 0);
    let _ = signal_slot(&slot, 0);
    let third = signal_slot(&slot, 0);
    let _ = tick_slot(&slot, 1);
    let stats = EventTxStatsV1 {
        version: STATS_VERSION_V1,
        owner_pid,
        target_pid: owner_pid,
        rate: 1,
        burst: 2,
        tokens: slot.tokens.load(Ordering::Relaxed),
        pending: slot.pending.load(Ordering::Relaxed) as u32,
        active_events: 1,
        signals_total: slot.signals_total.load(Ordering::Relaxed),
        signals_suppressed: slot.signals_suppressed.load(Ordering::Relaxed),
        signals_coalesced: slot.signals_coalesced.load(Ordering::Relaxed),
        ..EventTxStatsV1::default()
    };
    Ok((stats, third))
}

#[cfg(test)]
pub fn destroy_event(event_id: u32, owner_pid: u32) -> Result<(), EventTxError> {
    let res = make_res_id(event_id);
    let authority = match RES_TABLE.authority_snapshot_of(res) {
        Some(authority) => authority,
        None if RES_TABLE.owner_of(res) == Some(u32::MAX) => return Err(EventTxError::Busy),
        None => return Err(EventTxError::NotFound),
    };
    if authority.meta.owner != owner_pid {
        return Err(EventTxError::Perm);
    }
    let guard = RES_TABLE
        .reserve_authority(res, authority)
        .map_err(map_res_release_error)?;
    destroy_event_with_resource_guard(event_id, owner_pid, authority, guard).map(drop)
}

#[cfg(test)]
pub fn lookup_owner_target(event_id: u32) -> Option<(u32, u32)> {
    let operation = begin_event_operation(event_id)?;
    Some((operation.owner_pid, operation.target_pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(rate: u32, burst: u32, born: u64) -> Slot {
        let slot = Slot::new();
        slot.rate.store(rate, Ordering::Release);
        slot.burst.store(burst, Ordering::Release);
        slot.tokens.store(burst, Ordering::Release);
        slot.last_refill_tick.store(born, Ordering::Release);
        slot
    }

    #[test]
    fn old_ticks_add_no_credit_and_missed_irqs_refill_only_elapsed_global_time() {
        let slot = bucket(2, 10, 50_000);
        for _ in 0..10 {
            assert_eq!(signal_slot(&slot, 50000), SignalOutcome::Immediate);
        }
        assert!(!tick_slot(&slot, 50_003));
        assert_eq!(slot.tokens.load(Ordering::Acquire), 6);
        for _ in 0..6 {
            assert_eq!(signal_slot(&slot, 50003), SignalOutcome::Immediate);
        }
        assert!(!tick_slot(&slot, 50_002));
        assert!(!tick_slot(&slot, 50_003));
        assert_eq!(slot.tokens.load(Ordering::Acquire), 0);
        assert_eq!(slot.last_refill_tick.load(Ordering::Acquire), 50_003);
        assert!(!tick_slot(&slot, u64::MAX));
        assert_eq!(slot.tokens.load(Ordering::Acquire), 10);
    }

    #[test]
    fn busy_irq_refill_writer_preserves_pending_and_catches_up_without_waiting() {
        let slot = bucket(1, 2, 100);
        assert_eq!(signal_slot(&slot, 100), SignalOutcome::Immediate);
        assert_eq!(signal_slot(&slot, 100), SignalOutcome::Immediate);
        assert_eq!(signal_slot(&slot, 100), SignalOutcome::Suppressed);
        slot.refill_active.store(true, Ordering::Release);
        assert!(!tick_slot(&slot, 102));
        assert_eq!(slot.last_refill_tick.load(Ordering::Acquire), 100);
        assert!(slot.pending.load(Ordering::Acquire));
        slot.refill_active.store(false, Ordering::Release);
        assert!(tick_slot(&slot, 102));
        assert_eq!(slot.tokens.load(Ordering::Acquire), 1);
        assert!(!slot.pending.load(Ordering::Acquire));
    }

    #[test]
    fn first_signal_after_delayed_publication_discards_unused_old_credit() {
        let slot = bucket(1, 4, 100);
        for _ in 0..4 {
            assert_eq!(signal_slot(&slot, 10000), SignalOutcome::Immediate);
        }
        assert_eq!(slot.last_refill_tick.load(Ordering::Acquire), 10000);
        assert_eq!(signal_slot(&slot, 10000), SignalOutcome::Suppressed);
        assert!(!tick_slot(&slot, 10000));
        assert_eq!(slot.tokens.load(Ordering::Acquire), 0);
    }

    pub(super) fn activate_test_endpoint(pid: u32) {
        crate::cap::init_secret(&[0x51; 32]);
        assert!(crate::sched::config::claim_generation(pid));
        assert!(crate::sched::config::publish_generation(pid));
    }

    pub(super) fn release_test_endpoint(pid: u32) {
        assert_eq!(
            crate::sched::config::release_generation(pid),
            crate::sched::config::GenerationReleaseOutcomeV1::Released
        );
    }

    #[test]
    fn sealed_slot_rejects_operation_admission() {
        let slot = Slot::new();
        slot.phase.store(SLOT_SEALED, Ordering::Release);
        slot.active_operations
            .store(OPERATION_GATE_CLOSED, Ordering::Release);
        assert!(!acquire_slot_operation(&slot));
    }

    #[test]
    fn terminal_abort_restores_active_slot() {
        let slot = Slot::new();
        slot.phase.store(SLOT_SEALED, Ordering::Release);
        slot.active_operations
            .store(OPERATION_GATE_CLOSED, Ordering::Release);
        rollback_terminal_slots(&[&slot]);
        assert_eq!(slot.phase.load(Ordering::Acquire), SLOT_ACTIVE);
        assert_eq!(slot.active_operations.load(Ordering::Acquire), 0);
    }

    #[test]
    fn generation_exhaustion_permanently_retires_slot() {
        let slot = Slot::new();
        slot.phase.store(SLOT_RESERVED, Ordering::Release);
        slot.generation.store(MAX_GENERATION, Ordering::Release);
        assert_eq!(slot.reserve_next_generation(), None);
        assert_eq!(slot.phase.load(Ordering::Acquire), SLOT_EXHAUSTED);
    }

    #[test]
    fn creation_prefix_is_not_active_and_drop_rolls_back_exact_res_before_reuse() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB210 << 12) | 0xE10;
        activate_test_endpoint(OWNER_PID);

        let creation = prepare_create_event(OWNER_PID, 2, 4, OWNER_PID).expect("prepare EventTx");
        let event_id = creation.event_id();
        let minted_rights = Rights::from_bits_retain(creation.capability().rights);
        assert_eq!(minted_rights, Rights::R | Rights::W | Rights::D | Rights::S);
        assert!(!minted_rights.contains(Rights::T));
        let resource = make_res_id(event_id);
        let (index, generation) = decode_payload(event_id).expect("decode prepared EventTx");
        let slot = &SLOTS[index];
        assert_eq!(slot.phase.load(Ordering::Acquire), SLOT_RESERVED);
        assert_eq!(RES_TABLE.owner_of(resource), Some(u32::MAX));
        assert_eq!(lookup_owner_target(event_id), None);
        assert_eq!(signal_event(event_id), Err(EventTxError::NotFound));
        assert_eq!(query_stats(event_id).active_events, 0);

        drop(creation);
        assert_eq!(RES_TABLE.owner_of(resource), Some(0));
        assert_eq!(slot.owner_pid.load(Ordering::Acquire), 0);
        assert_eq!(slot.target_pid.load(Ordering::Acquire), 0);
        assert_eq!(slot.phase.load(Ordering::Acquire), SLOT_FREE);

        let replacement =
            prepare_create_event(OWNER_PID, 2, 4, OWNER_PID).expect("prepare replacement EventTx");
        let replacement_id = replacement.event_id();
        let (replacement_index, replacement_generation) =
            decode_payload(replacement_id).expect("decode replacement EventTx");
        if replacement_index == index {
            assert!(replacement_generation > generation);
        }
        assert_ne!(replacement_id, event_id);
        assert_eq!(signal_event(event_id), Err(EventTxError::NotFound));
        drop(replacement);
        release_test_endpoint(OWNER_PID);
    }

    #[test]
    fn destroy_waits_for_a_running_operation_and_the_old_id_stays_dead() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB211 << 12) | 0xE11;
        activate_test_endpoint(OWNER_PID);
        let (event_id, _) = create_event(OWNER_PID, 1, 2, OWNER_PID).expect("create event");
        let operation = begin_event_operation(event_id).expect("use a live event");
        assert_eq!(destroy_event(event_id, OWNER_PID), Err(EventTxError::Busy));
        assert_eq!(
            crate::sched::config::release_generation(OWNER_PID),
            crate::sched::config::GenerationReleaseOutcomeV1::Pending {
                active_operations: 1
            }
        );
        drop(operation);
        destroy_event(event_id, OWNER_PID).expect("destroy after the operation ends");
        assert!(begin_event_operation(event_id).is_none());
        release_test_endpoint(OWNER_PID);
    }

    #[test]
    fn destroy_refuses_a_guard_that_locks_another_event() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB217 << 12) | 0xE17;
        activate_test_endpoint(OWNER_PID);
        let [victim, locked] = [(); 2].map(|()| {
            create_event(OWNER_PID, 1, 2, OWNER_PID)
                .expect("create event")
                .0
        });
        let authority_of = |event| {
            RES_TABLE
                .authority_snapshot_of(make_res_id(event))
                .expect("event authority")
        };
        let guard = RES_TABLE
            .reserve_authority(make_res_id(locked), authority_of(locked))
            .expect("lock the other event");
        assert!(matches!(
            destroy_event_with_resource_guard(victim, OWNER_PID, authority_of(victim), guard),
            Err(EventTxError::Perm)
        ));
        assert_eq!(signal_event(victim), Ok(SignalOutcome::Immediate));
        for event in [victim, locked] {
            destroy_event(event, OWNER_PID).expect("both events are still whole");
        }
        release_test_endpoint(OWNER_PID);
    }

    #[test]
    fn destroy_res_lock_restores_slot_and_preserves_identity_and_counters() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB212 << 12) | 0xE12;
        activate_test_endpoint(OWNER_PID);
        let (event_id, _) = create_event(OWNER_PID, 1, 2, OWNER_PID).expect("create event");
        assert_eq!(signal_event(event_id), Ok(SignalOutcome::Immediate));
        let before = query_stats(event_id);
        let resource = make_res_id(event_id);
        let meta = RES_TABLE.meta_of(resource).expect("EventTx RES metadata");
        let res_pin = RES_TABLE
            .reserve_generation(resource, OWNER_PID, meta.generation)
            .expect("lock exact RES generation");

        assert_eq!(destroy_event(event_id, OWNER_PID), Err(EventTxError::Busy));
        assert_eq!(query_stats(event_id), before);
        let (index, _) = decode_payload(event_id).expect("decode event identity");
        assert_eq!(SLOTS[index].phase.load(Ordering::Acquire), SLOT_ACTIVE);
        assert_eq!(SLOTS[index].active_operations.load(Ordering::Acquire), 0);

        drop(res_pin);
        destroy_event(event_id, OWNER_PID).expect("destroy after RES pin drop");
        release_test_endpoint(OWNER_PID);
    }

    #[test]
    fn destroy_res_owner_mismatch_is_perm_and_preserves_event_payload() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB213 << 12) | 0xE13;
        const OTHER_PID: u32 = (0xB214 << 12) | 0xE14;
        activate_test_endpoint(OWNER_PID);
        let (event_id, _) = create_event(OWNER_PID, 2, 3, OWNER_PID).expect("create event");
        let resource = make_res_id(event_id);
        let before = query_stats(event_id);
        RES_TABLE
            .transfer(resource, OWNER_PID, OTHER_PID)
            .expect("inject RES owner mismatch");

        assert_eq!(destroy_event(event_id, OWNER_PID), Err(EventTxError::Perm));
        assert_eq!(query_stats(event_id), before);
        assert_eq!(RES_TABLE.owner_of(resource), Some(OTHER_PID));

        RES_TABLE
            .transfer(resource, OTHER_PID, OWNER_PID)
            .expect("restore EventTx RES owner");
        destroy_event(event_id, OWNER_PID).expect("destroy after owner restore");
        release_test_endpoint(OWNER_PID);
    }

    #[test]
    fn every_res_release_error_restores_gate_and_preserves_payload_and_generation() {
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        const OWNER_PID: u32 = (0xB216 << 12) | 0xE16;
        activate_test_endpoint(OWNER_PID);
        let (event_id, _) = create_event(OWNER_PID, 5, 7, OWNER_PID).expect("create event");
        assert_eq!(signal_event(event_id), Ok(SignalOutcome::Immediate));
        let resource = make_res_id(event_id);
        let before_stats = query_stats(event_id);
        let before_meta = RES_TABLE.meta_of(resource).expect("EventTx RES metadata");
        let (index, _) = decode_payload(event_id).expect("decode event identity");
        let slot = &SLOTS[index];

        for (release_error, expected_error) in [
            (ResTableError::Locked, EventTxError::Busy),
            (ResTableError::DependencyPinned, EventTxError::Busy),
            (ResTableError::Race, EventTxError::Busy),
            (ResTableError::GenerationExhausted, EventTxError::Busy),
            (ResTableError::NotFound, EventTxError::Perm),
            (ResTableError::OwnerMismatch, EventTxError::Perm),
        ] {
            let operation = begin_event_operation(event_id).expect("begin destroy operation");
            assert_eq!(
                slot.phase.compare_exchange(
                    SLOT_ACTIVE,
                    SLOT_RESERVED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ),
                Ok(SLOT_ACTIVE)
            );
            assert_eq!(
                slot.active_operations
                    .fetch_or(OPERATION_GATE_CLOSED, Ordering::AcqRel),
                1
            );
            assert_eq!(
                finish_destroy_after_res_release(operation, Err(release_error)),
                Err(expected_error)
            );
            assert_eq!(slot.phase.load(Ordering::Acquire), SLOT_ACTIVE);
            assert_eq!(slot.active_operations.load(Ordering::Acquire), 0);
            assert_eq!(query_stats(event_id), before_stats);
            assert_eq!(RES_TABLE.meta_of(resource), Some(before_meta));
            assert_eq!(RES_TABLE.owner_of(resource), Some(OWNER_PID));
        }

        destroy_event(event_id, OWNER_PID).expect("destroy after injected failures");
        release_test_endpoint(OWNER_PID);
    }
}
