//! Private producer-isolated SPSC state machine.
//!
//! The core remains hidden behind the verified lifecycle-service-admission
//! facade in the parent module.  Only a Kernel-correlated local projection can
//! construct it in production.

use super::KernelVerifiedLocalProjectionV1;
use abi::proof::Digest256;
use abi::protected_endpoint::{
    LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1,
    PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1, PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1,
    PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1, PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
    PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_SIZE_V1, PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_VERSION_V1,
    ProducerIsolatedSpscCacheOperationV1, ProducerIsolatedSpscCacheRangeV1,
    ProducerIsolatedSpscControlPageHeaderV1, ProducerIsolatedSpscDataPageHeaderV1,
    ProducerIsolatedSpscDirectionV1, ProducerIsolatedSpscLocalRoleV1,
    ProducerIsolatedSpscRuntimeEventKindV1, ProducerIsolatedSpscRuntimeEventV1,
    ProducerIsolatedSpscRuntimeReasonV1, ProducerIsolatedSpscSlotStateV1,
    ProtectedEndpointRegionRoleV1, decode_producer_isolated_spsc_publication_word_v1,
    producer_isolated_spsc_runtime_event_digest_v1,
    validate_producer_isolated_spsc_cache_range_exact_v1,
    validate_producer_isolated_spsc_control_header_snapshot_v1,
    validate_producer_isolated_spsc_data_header_snapshot_v1,
    validate_producer_isolated_spsc_runtime_event_v1,
};
use sha2::{Digest as _, Sha256};

const MAX_PAYLOAD_BYTES_V1: usize = LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1;

pub(super) mod sealed {
    pub(in super::super) trait Sealed {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimePortFailureV1;

/// Fixed, fallible mechanism boundary.  The sole production implementation is
/// private to the parent lifecycle-service-admission facade.
pub(super) trait LocalRuntimePortV1: sealed::Sealed {
    fn observe_data_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, LocalRuntimePortFailureV1>;

    fn observe_data_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, LocalRuntimePortFailureV1>;

    fn observe_control_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, LocalRuntimePortFailureV1>;

    fn observe_control_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, LocalRuntimePortFailureV1>;

    fn read_payload(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        output: &mut [u8],
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_data_reserved(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_data_ready(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
        payload: &[u8],
        payload_digest: Digest256,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_data_empty(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_control_consuming(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_control_ack(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
        ack_sequence: u64,
        ack_direction_generation: u64,
        event_sequence: u64,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_data_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn release_control_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        reason: ProducerIsolatedSpscRuntimeReasonV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn cache(
        &mut self,
        range: ProducerIsolatedSpscCacheRangeV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn signal(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;

    fn wait(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<u8, LocalRuntimePortFailureV1>;

    fn event_slots_available(&mut self, needed: u8) -> Result<bool, LocalRuntimePortFailureV1>;

    fn emit_event(
        &mut self,
        event: ProducerIsolatedSpscRuntimeEventV1,
    ) -> Result<(), LocalRuntimePortFailureV1>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LocalRuntimeErrorV1 {
    #[cfg(any(test, target_os = "none", target_os = "unknown"))]
    AdmissionRejected,
    Full,
    Incomplete,
    PayloadTooLarge,
    Invalidated(ProducerIsolatedSpscRuntimeReasonV1),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeOutboundCompletionV1 {
    endpoint_generation: u64,
    direction: ProducerIsolatedSpscDirectionV1,
    slot_sequence: u64,
    direction_generation: u64,
    control_event_sequence: u64,
    payload_digest: Digest256,
}

impl LocalRuntimeOutboundCompletionV1 {
    pub(super) const fn endpoint_generation(&self) -> u64 {
        self.endpoint_generation
    }

    pub(super) const fn direction(&self) -> ProducerIsolatedSpscDirectionV1 {
        self.direction
    }

    pub(super) const fn slot_sequence(&self) -> u64 {
        self.slot_sequence
    }

    pub(super) const fn direction_generation(&self) -> u64 {
        self.direction_generation
    }

    pub(super) const fn control_event_sequence(&self) -> u64 {
        self.control_event_sequence
    }

    pub(super) const fn payload_digest(&self) -> Digest256 {
        self.payload_digest
    }

    pub(super) fn matches_payload(&self, payload: &[u8]) -> bool {
        self.payload_digest == payload_digest(payload)
    }
}

impl Drop for LocalRuntimeOutboundCompletionV1 {
    fn drop(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalRuntimeInboundIdentityV1 {
    endpoint_generation: u64,
    direction: ProducerIsolatedSpscDirectionV1,
    slot_sequence: u64,
    direction_generation: u64,
    consuming_event_sequence: u64,
    control_event_sequence: u64,
    payload_digest: Digest256,
}

/// Move-only custody minted by the exact `Ready -> Consuming` transition.
///
/// The core retains only the expected identity.  This claim is emitted once,
/// inside the observation that committed `SlotConsuming`, and cannot be
/// reconstructed from retained in-flight state by a later drive.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeInboundClaimV1 {
    identity: LocalRuntimeInboundIdentityV1,
}

impl Drop for LocalRuntimeInboundClaimV1 {
    fn drop(&mut self) {}
}

/// One move-only inbound claim plus the exact payload it authenticates.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeInboundV1 {
    claim: LocalRuntimeInboundClaimV1,
    payload: [u8; MAX_PAYLOAD_BYTES_V1],
    payload_len: usize,
}

impl LocalRuntimeInboundV1 {
    pub(super) fn payload(&self) -> &[u8] {
        &self.payload[..self.payload_len]
    }

    #[cfg(test)]
    pub(super) const fn identity_for_test(&self) -> LocalRuntimeInboundIdentityForTestV1 {
        LocalRuntimeInboundIdentityForTestV1 {
            endpoint_generation: self.claim.identity.endpoint_generation,
            direction: self.claim.identity.direction,
            slot_sequence: self.claim.identity.slot_sequence,
            direction_generation: self.claim.identity.direction_generation,
            consuming_event_sequence: self.claim.identity.consuming_event_sequence,
            control_event_sequence: self.claim.identity.control_event_sequence,
            payload_digest: self.claim.identity.payload_digest,
        }
    }

    #[cfg(test)]
    pub(super) fn replace_identity_for_test(
        &mut self,
        identity: LocalRuntimeInboundIdentityForTestV1,
    ) {
        self.claim.identity = LocalRuntimeInboundIdentityV1 {
            endpoint_generation: identity.endpoint_generation,
            direction: identity.direction,
            slot_sequence: identity.slot_sequence,
            direction_generation: identity.direction_generation,
            consuming_event_sequence: identity.consuming_event_sequence,
            control_event_sequence: identity.control_event_sequence,
            payload_digest: identity.payload_digest,
        };
    }

    #[cfg(test)]
    pub(super) fn corrupt_payload_for_test(&mut self) {
        if self.payload_len != 0 {
            self.payload[0] ^= 1;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeObservationV1 {
    pub(super) progress: u8,
    inbound: Option<LocalRuntimeInboundV1>,
    outbound_completion: Option<LocalRuntimeOutboundCompletionV1>,
}

impl LocalRuntimeObservationV1 {
    #[cfg(test)]
    pub(super) fn inbound_payload(&self) -> Option<&[u8]> {
        self.inbound.as_ref().map(LocalRuntimeInboundV1::payload)
    }

    pub(super) fn take_inbound(&mut self) -> Option<LocalRuntimeInboundV1> {
        self.inbound.take()
    }

    #[cfg(test)]
    pub(super) fn outbound_completion(&self) -> Option<&LocalRuntimeOutboundCompletionV1> {
        self.outbound_completion.as_ref()
    }

    pub(super) fn take_outbound_completion(&mut self) -> Option<LocalRuntimeOutboundCompletionV1> {
        self.outbound_completion.take()
    }
}

#[derive(Clone, Copy)]
struct PreparedEventV1 {
    event: ProducerIsolatedSpscRuntimeEventV1,
    next_sequence: u64,
}

/// One local endpoint parser. The retained verification witness is owned and
/// non-copyable; directions are derived from its exact local role.
pub(super) struct LocalRuntimeCoreV1 {
    witness: KernelVerifiedLocalProjectionV1,
    role: ProducerIsolatedSpscLocalRoleV1,
    next_outbound_sequence: u64,
    next_outbound_generation: u64,
    expected_inbound_sequence: u64,
    expected_inbound_generation: u64,
    expected_outbound_control_event_sequence: u64,
    next_inbound_control_event_sequence: u64,
    outbound_inflight: Option<(u64, u64)>,
    outbound_payload_digest: Option<Digest256>,
    last_outbound_ack: Option<(u64, u64, u64)>,
    inbound_inflight: Option<LocalRuntimeInboundIdentityV1>,
    /// Exact sequence, generation and payload digest of the last inbound slot
    /// whose ACK this endpoint published.  The sole writer keeps that slot
    /// `Ready` until it observes the ACK.
    last_inbound_ack: Option<(u64, u64, Digest256)>,
    inbound_payload: [u8; MAX_PAYLOAD_BYTES_V1],
    inbound_payload_len: usize,
    next_runtime_event_sequence: u64,
    terminal_reason: Option<ProducerIsolatedSpscRuntimeReasonV1>,
}

impl LocalRuntimeCoreV1 {
    #[cfg(any(test, target_os = "none", target_os = "unknown"))]
    pub(super) fn new_verified(
        witness: KernelVerifiedLocalProjectionV1,
    ) -> Result<Self, LocalRuntimeErrorV1> {
        let role = match witness.request().grant.local_role {
            value if value == ProducerIsolatedSpscLocalRoleV1::Producer as u16 => {
                ProducerIsolatedSpscLocalRoleV1::Producer
            }
            value if value == ProducerIsolatedSpscLocalRoleV1::Consumer as u16 => {
                ProducerIsolatedSpscLocalRoleV1::Consumer
            }
            _ => return Err(LocalRuntimeErrorV1::AdmissionRejected),
        };
        if witness.verification_digest().is_zero() {
            return Err(LocalRuntimeErrorV1::AdmissionRejected);
        }
        Ok(Self {
            witness,
            role,
            next_outbound_sequence: 1,
            next_outbound_generation: 1,
            expected_inbound_sequence: 1,
            expected_inbound_generation: 1,
            expected_outbound_control_event_sequence: 1,
            next_inbound_control_event_sequence: 1,
            outbound_inflight: None,
            outbound_payload_digest: None,
            last_outbound_ack: None,
            inbound_inflight: None,
            last_inbound_ack: None,
            inbound_payload: [0; MAX_PAYLOAD_BYTES_V1],
            inbound_payload_len: 0,
            next_runtime_event_sequence: 1,
            terminal_reason: None,
        })
    }

    #[cfg(test)]
    pub(super) fn new_for_test(
        witness: KernelVerifiedLocalProjectionV1,
    ) -> Result<Self, LocalRuntimeErrorV1> {
        Self::new_verified(witness)
    }

    #[cfg(any(test, target_os = "none", target_os = "unknown"))]
    pub(super) fn emit_local_ready<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
    ) -> Result<(), LocalRuntimeErrorV1> {
        self.ensure_active()?;
        let direction = self.outbound_direction();
        let prepared = self.prepare_events(
            port,
            &[EventSpecV1 {
                direction,
                kind: ProducerIsolatedSpscRuntimeEventKindV1::LocalParserReady,
                state_before: ProducerIsolatedSpscSlotStateV1::Empty,
                state_after: ProducerIsolatedSpscSlotStateV1::Empty,
                reason: ProducerIsolatedSpscRuntimeReasonV1::None,
                slot_sequence: 1,
                direction_generation: 1,
                payload: &[],
            }],
        )?;
        self.commit_prepared_events(port, &prepared)
    }

    pub(super) fn reserve_outbound<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
    ) -> Result<(), LocalRuntimeErrorV1> {
        self.ensure_active()?;
        let direction = self.outbound_direction();
        let snapshot = match port.observe_data_relaxed(direction) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
                );
            }
        };
        let state = match self.validate_data_snapshot(&snapshot, direction) {
            Ok(state) => state,
            Err(reason) => return self.invalidate(port, direction, reason),
        };
        if state != ProducerIsolatedSpscSlotStateV1::Empty || self.outbound_inflight.is_some() {
            return Err(LocalRuntimeErrorV1::Full);
        }
        if self.outbound_payload_digest.is_some() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        let sequence = self.next_outbound_sequence;
        let generation = self.next_outbound_generation;
        if !usable_sequence(sequence) || !usable_sequence(generation) {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        }
        let prepared = self.prepare_events(
            port,
            &[EventSpecV1 {
                direction,
                kind: ProducerIsolatedSpscRuntimeEventKindV1::SlotReserved,
                state_before: ProducerIsolatedSpscSlotStateV1::Empty,
                state_after: ProducerIsolatedSpscSlotStateV1::Reserved,
                reason: ProducerIsolatedSpscRuntimeReasonV1::None,
                slot_sequence: sequence,
                direction_generation: generation,
                payload: &[],
            }],
        )?;
        if port
            .release_data_reserved(direction, self.endpoint_generation(), sequence, generation)
            .is_err()
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        self.outbound_inflight = Some((sequence, generation));
        self.commit_prepared_events(port, &prepared)
    }

    pub(super) fn publish_outbound<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        payload: &[u8],
    ) -> Result<(), LocalRuntimeErrorV1> {
        self.ensure_active()?;
        let direction = self.outbound_direction();
        let snapshot = match port.observe_data_relaxed(direction) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
                );
            }
        };
        let state = match self.validate_data_snapshot(&snapshot, direction) {
            Ok(state) => state,
            Err(reason) => return self.invalidate(port, direction, reason),
        };
        if state != ProducerIsolatedSpscSlotStateV1::Reserved || payload.is_empty() {
            return Err(LocalRuntimeErrorV1::Incomplete);
        }
        if payload.len() > payload_max(direction) {
            return Err(LocalRuntimeErrorV1::PayloadTooLarge);
        }
        let Some((sequence, generation)) = self.outbound_inflight else {
            return Err(LocalRuntimeErrorV1::Incomplete);
        };
        if snapshot.tail_sequence != sequence || snapshot.direction_generation != generation {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        let prepared = self.prepare_events(
            port,
            &[EventSpecV1 {
                direction,
                kind: ProducerIsolatedSpscRuntimeEventKindV1::SlotReady,
                state_before: ProducerIsolatedSpscSlotStateV1::Reserved,
                state_after: ProducerIsolatedSpscSlotStateV1::Ready,
                reason: ProducerIsolatedSpscRuntimeReasonV1::None,
                slot_sequence: sequence,
                direction_generation: generation,
                payload,
            }],
        )?;
        let digest = payload_digest(payload);
        if port
            .release_data_ready(
                direction,
                self.endpoint_generation(),
                sequence,
                generation,
                payload,
                digest,
            )
            .is_err()
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        self.cache_exact(
            port,
            direction,
            data_role(direction),
            ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
            0,
            u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1) + payload.len() as u64,
        )?;
        if port.signal(direction).is_err() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::EventTxSignalFailed,
            );
        }
        self.commit_prepared_events(port, &prepared)?;
        self.outbound_payload_digest = Some(digest);
        Ok(())
    }

    pub(super) fn wait_and_observe<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
    ) -> Result<LocalRuntimeObservationV1, LocalRuntimeErrorV1> {
        self.ensure_active()?;
        let wake_direction = self.inbound_direction();
        let delivered = match port.wait(wake_direction) {
            Ok(delivered) => delivered,
            Err(_) => {
                return self.invalidate(
                    port,
                    wake_direction,
                    ProducerIsolatedSpscRuntimeReasonV1::EventTxWaitFailed,
                );
            }
        };
        if delivered == 0 {
            return Ok(LocalRuntimeObservationV1 {
                progress: 0,
                inbound: None,
                outbound_completion: None,
            });
        }
        let mut progress = 0;
        let outbound_completion = self.process_outbound_ack(port)?;
        if outbound_completion.is_some() {
            progress += 1;
        }
        let inbound = self.process_inbound_ready(port)?;
        if inbound.is_some() {
            progress += 1;
        }
        Ok(LocalRuntimeObservationV1 {
            progress,
            inbound,
            outbound_completion,
        })
    }

    pub(super) fn complete_inbound<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        inbound: LocalRuntimeInboundV1,
    ) -> Result<(), LocalRuntimeErrorV1> {
        self.ensure_active()?;
        let direction = self.inbound_direction();
        let LocalRuntimeInboundV1 {
            claim,
            payload,
            payload_len,
        } = inbound;
        let claimed = claim.identity;
        let Some(expected) = self.inbound_inflight else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        };
        let Some(claimed_payload) = payload.get(..payload_len) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        };
        let retained_payload = &self.inbound_payload[..self.inbound_payload_len];
        if claimed != expected
            || claimed.endpoint_generation != self.endpoint_generation()
            || claimed.direction != direction
            || claimed.slot_sequence != self.expected_inbound_sequence
            || claimed.direction_generation != self.expected_inbound_generation
            || claimed.control_event_sequence != self.next_inbound_control_event_sequence
            || claimed_payload != retained_payload
            || payload_digest(claimed_payload) != claimed.payload_digest
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        let sequence = claimed.slot_sequence;
        let generation = claimed.direction_generation;
        let snapshot = match port.observe_control_relaxed(direction) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
                );
            }
        };
        let state = match self.validate_control_snapshot(&snapshot, direction) {
            Ok(state) => state,
            Err(reason) => return self.invalidate(port, direction, reason),
        };
        let previous_sequence = sequence - 1;
        let previous_generation = generation - 1;
        if state != ProducerIsolatedSpscSlotStateV1::Consuming
            || snapshot.head_sequence != sequence
            || snapshot.ack_sequence != previous_sequence
            || snapshot.ack_direction_generation != previous_generation
            || snapshot.event_sequence.checked_add(1) != Some(claimed.control_event_sequence)
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        let Some(next_sequence) = checked_next(sequence) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let Some(next_generation) = checked_next(generation) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let control_event_sequence = claimed.control_event_sequence;
        let Some(next_control_event_sequence) = checked_next(control_event_sequence) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let complete = self.role == ProducerIsolatedSpscLocalRoleV1::Producer
            && direction == ProducerIsolatedSpscDirectionV1::Response;
        let inbound_payload = self.inbound_payload;
        let inbound_payload_len = self.inbound_payload_len;
        let consumed = EventSpecV1 {
            direction,
            kind: ProducerIsolatedSpscRuntimeEventKindV1::SlotConsumed,
            state_before: ProducerIsolatedSpscSlotStateV1::Consuming,
            state_after: ProducerIsolatedSpscSlotStateV1::Empty,
            reason: ProducerIsolatedSpscRuntimeReasonV1::None,
            slot_sequence: sequence,
            direction_generation: generation,
            payload: &inbound_payload[..inbound_payload_len],
        };
        let complete_spec = EventSpecV1 {
            direction,
            kind: ProducerIsolatedSpscRuntimeEventKindV1::Complete,
            state_before: ProducerIsolatedSpscSlotStateV1::Empty,
            state_after: ProducerIsolatedSpscSlotStateV1::Empty,
            reason: ProducerIsolatedSpscRuntimeReasonV1::None,
            slot_sequence: sequence,
            direction_generation: generation,
            payload: &[],
        };
        let prepared = if complete {
            self.prepare_events(port, &[consumed, complete_spec])?
        } else {
            self.prepare_events(port, &[consumed])?
        };
        if port
            .release_control_ack(
                direction,
                sequence,
                sequence,
                generation,
                control_event_sequence,
            )
            .is_err()
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        if let Err(error) = self.commit_prepared_events(port, &prepared) {
            return Err(error);
        }
        self.cache_exact(
            port,
            direction,
            control_role(direction),
            ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
            0,
            u64::from(PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1),
        )?;
        if port.signal(opposite_direction(direction)).is_err() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::EventTxSignalFailed,
            );
        }
        self.inbound_inflight = None;
        self.last_inbound_ack = Some((sequence, generation, claimed.payload_digest));
        self.inbound_payload = [0; MAX_PAYLOAD_BYTES_V1];
        self.inbound_payload_len = 0;
        self.expected_inbound_sequence = next_sequence;
        self.expected_inbound_generation = next_generation;
        self.next_inbound_control_event_sequence = next_control_event_sequence;
        Ok(())
    }

    pub(super) fn invalidate<P: LocalRuntimePortV1, T>(
        &mut self,
        port: &mut P,
        direction: ProducerIsolatedSpscDirectionV1,
        reason: ProducerIsolatedSpscRuntimeReasonV1,
    ) -> Result<T, LocalRuntimeErrorV1> {
        if let Some(existing) = self.terminal_reason {
            return Err(LocalRuntimeErrorV1::Invalidated(existing));
        }
        self.terminal_reason = Some(reason);
        let outbound = self.outbound_direction();
        let inbound = self.inbound_direction();
        let before = if direction == outbound {
            port.observe_data_relaxed(outbound)
                .ok()
                .and_then(|snapshot| decode_state(&snapshot.publication, outbound).ok())
        } else {
            port.observe_control_relaxed(inbound)
                .ok()
                .and_then(|snapshot| decode_state(&snapshot.publication, inbound).ok())
        }
        .unwrap_or(ProducerIsolatedSpscSlotStateV1::Invalidating);
        let (slot_sequence, direction_generation) = if direction == outbound {
            self.outbound_inflight
                .unwrap_or((self.next_outbound_sequence, self.next_outbound_generation))
        } else {
            self.inbound_inflight.map_or(
                (
                    self.expected_inbound_sequence,
                    self.expected_inbound_generation,
                ),
                |identity| (identity.slot_sequence, identity.direction_generation),
            )
        };
        let _ = port.release_control_invalidated(inbound, reason);
        let _ = port.release_data_invalidated(outbound);
        if let Ok(prepared) = self.prepare_events_while_terminal(
            port,
            &[EventSpecV1 {
                direction,
                kind: ProducerIsolatedSpscRuntimeEventKindV1::Invalidated,
                state_before: before,
                state_after: ProducerIsolatedSpscSlotStateV1::Invalidated,
                reason,
                slot_sequence,
                direction_generation,
                payload: &[],
            }],
        ) {
            let _ = self.commit_prepared_events_while_terminal(port, &prepared);
        }
        Err(LocalRuntimeErrorV1::Invalidated(reason))
    }

    fn process_outbound_ack<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
    ) -> Result<Option<LocalRuntimeOutboundCompletionV1>, LocalRuntimeErrorV1> {
        let direction = self.outbound_direction();
        self.cache_exact(
            port,
            direction,
            control_role(direction),
            ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
            0,
            u64::from(PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1),
        )?;
        let snapshot = match port.observe_control_acquire(direction) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
                );
            }
        };
        let state = match self.validate_control_snapshot(&snapshot, direction) {
            Ok(state) => state,
            Err(reason) => return self.invalidate(port, direction, reason),
        };
        if matches!(
            state,
            ProducerIsolatedSpscSlotStateV1::Invalidating
                | ProducerIsolatedSpscSlotStateV1::Invalidated
        ) {
            let reason = ProducerIsolatedSpscRuntimeReasonV1::from_raw(snapshot.runtime_reason)
                .filter(|reason| *reason != ProducerIsolatedSpscRuntimeReasonV1::None)
                .unwrap_or(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost);
            return self.invalidate(port, direction, reason);
        }
        if snapshot.ack_sequence == 0 {
            let first_round = self.last_outbound_ack.is_none()
                && self.expected_outbound_control_event_sequence == 1;
            let exact_initial = first_round
                && self.outbound_inflight.is_none()
                && snapshot.head_sequence == 0
                && snapshot.ack_direction_generation == 0
                && snapshot.event_sequence == 0
                && state == ProducerIsolatedSpscSlotStateV1::Empty;
            let exact_consuming = first_round
                && self.outbound_inflight.is_some_and(|expected| {
                    snapshot.head_sequence == expected.0
                        && snapshot.ack_direction_generation == 0
                        && snapshot.event_sequence.checked_add(1)
                            == Some(self.expected_outbound_control_event_sequence)
                        && state == ProducerIsolatedSpscSlotStateV1::Consuming
                });
            let exact_unobserved = first_round
                && self.outbound_inflight.is_some()
                && snapshot.head_sequence == 0
                && snapshot.ack_direction_generation == 0
                && snapshot.event_sequence.checked_add(1)
                    == Some(self.expected_outbound_control_event_sequence)
                && state == ProducerIsolatedSpscSlotStateV1::Empty;
            if exact_initial || exact_consuming || exact_unobserved {
                return Ok(None);
            }
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
            );
        }
        let retained_ack = (
            snapshot.ack_sequence,
            snapshot.ack_direction_generation,
            snapshot.event_sequence,
        );
        let exact_retained_tuple = self.last_outbound_ack == Some(retained_ack);
        let exact_retained_empty = exact_retained_tuple
            && state == ProducerIsolatedSpscSlotStateV1::Empty
            && snapshot.head_sequence == snapshot.ack_sequence;
        let exact_retained_consuming = exact_retained_tuple
            && state == ProducerIsolatedSpscSlotStateV1::Consuming
            && self.outbound_inflight.is_some_and(|current| {
                snapshot.head_sequence == current.0
                    && checked_next(retained_ack.0) == Some(current.0)
                    && checked_next(retained_ack.1) == Some(current.1)
                    && checked_next(retained_ack.2)
                        == Some(self.expected_outbound_control_event_sequence)
            });
        if exact_retained_empty || exact_retained_consuming {
            return Ok(None);
        }
        let Some(expected) = self.outbound_inflight else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
            );
        };
        if snapshot.head_sequence != expected.0 || snapshot.ack_sequence != expected.0 {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
            );
        }
        if snapshot.ack_direction_generation != expected.1 {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
            );
        }
        if snapshot.event_sequence != self.expected_outbound_control_event_sequence
            || state != ProducerIsolatedSpscSlotStateV1::Empty
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        let Some(next_sequence) = checked_next(expected.0) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let Some(next_generation) = checked_next(expected.1) else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let Some(next_control_event) = checked_next(self.expected_outbound_control_event_sequence)
        else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
            );
        };
        let Some(payload_digest) = self.outbound_payload_digest else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        };
        if port.release_data_empty(direction).is_err() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        self.outbound_inflight = None;
        self.outbound_payload_digest = None;
        self.last_outbound_ack = Some((
            snapshot.ack_sequence,
            snapshot.ack_direction_generation,
            snapshot.event_sequence,
        ));
        self.next_outbound_sequence = next_sequence;
        self.next_outbound_generation = next_generation;
        self.expected_outbound_control_event_sequence = next_control_event;
        Ok(Some(LocalRuntimeOutboundCompletionV1 {
            endpoint_generation: self.endpoint_generation(),
            direction,
            slot_sequence: snapshot.ack_sequence,
            direction_generation: snapshot.ack_direction_generation,
            control_event_sequence: snapshot.event_sequence,
            payload_digest,
        }))
    }

    fn process_inbound_ready<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
    ) -> Result<Option<LocalRuntimeInboundV1>, LocalRuntimeErrorV1> {
        if self.inbound_inflight.is_some() {
            return Ok(None);
        }
        let direction = self.inbound_direction();
        self.cache_exact(
            port,
            direction,
            data_role(direction),
            ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
            0,
            u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1),
        )?;
        let snapshot = match port.observe_data_acquire(direction) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
                );
            }
        };
        let state = match self.validate_data_snapshot(&snapshot, direction) {
            Ok(state) => state,
            Err(reason) => return self.invalidate(port, direction, reason),
        };
        if state == ProducerIsolatedSpscSlotStateV1::Empty {
            let Some(previous_sequence) =
                retained_or_initial_sequence(self.expected_inbound_sequence)
            else {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
                );
            };
            let Some(previous_generation) =
                retained_or_initial_sequence(self.expected_inbound_generation)
            else {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
                );
            };
            if snapshot.tail_sequence != previous_sequence {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
                );
            }
            if snapshot.direction_generation != previous_generation {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
                );
            }
            return Ok(None);
        }
        if state == ProducerIsolatedSpscSlotStateV1::Reserved {
            if snapshot.tail_sequence != self.expected_inbound_sequence {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
                );
            }
            if snapshot.direction_generation != self.expected_inbound_generation {
                return self.invalidate(
                    port,
                    direction,
                    ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
                );
            }
            return Ok(None);
        }
        if state != ProducerIsolatedSpscSlotStateV1::Ready {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
            );
        }
        if snapshot.tail_sequence != self.expected_inbound_sequence {
            // The local ACK of the previous slot is published, but its sole
            // writer has not observed it yet and still shows that slot as
            // Ready.  A wake is only a notification (for example the peer's ACK
            // of the local outbound slot), so the exact ACKed identity is no
            // progress; it is never claimed again.
            if self.last_inbound_ack
                == Some((
                    snapshot.tail_sequence,
                    snapshot.direction_generation,
                    snapshot.payload_digest,
                ))
            {
                return Ok(None);
            }
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
            );
        }
        if snapshot.direction_generation != self.expected_inbound_generation {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
            );
        }
        let payload_len = snapshot.payload_len as usize;
        if payload_len == 0 || payload_len > payload_max(direction) {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        self.cache_exact(
            port,
            direction,
            data_role(direction),
            ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
            u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1),
            payload_len as u64,
        )?;
        let mut payload = [0; MAX_PAYLOAD_BYTES_V1];
        if port
            .read_payload(direction, &mut payload[..payload_len])
            .is_err()
            || payload_digest(&payload[..payload_len]) != snapshot.payload_digest
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        let sequence = self.expected_inbound_sequence;
        let generation = self.expected_inbound_generation;
        let prepared = self.prepare_events(
            port,
            &[EventSpecV1 {
                direction,
                kind: ProducerIsolatedSpscRuntimeEventKindV1::SlotConsuming,
                state_before: ProducerIsolatedSpscSlotStateV1::Ready,
                state_after: ProducerIsolatedSpscSlotStateV1::Consuming,
                reason: ProducerIsolatedSpscRuntimeReasonV1::None,
                slot_sequence: sequence,
                direction_generation: generation,
                payload: &payload[..payload_len],
            }],
        )?;
        let Some(consuming_event_sequence) = prepared[0].map(|entry| entry.event.event_sequence)
        else {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        };
        if port.release_control_consuming(direction, sequence).is_err() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        self.commit_prepared_events(port, &prepared)?;
        let identity = LocalRuntimeInboundIdentityV1 {
            endpoint_generation: self.endpoint_generation(),
            direction,
            slot_sequence: sequence,
            direction_generation: generation,
            consuming_event_sequence,
            control_event_sequence: self.next_inbound_control_event_sequence,
            payload_digest: snapshot.payload_digest,
        };
        self.inbound_inflight = Some(identity);
        self.inbound_payload = payload;
        self.inbound_payload_len = payload_len;
        Ok(Some(LocalRuntimeInboundV1 {
            claim: LocalRuntimeInboundClaimV1 { identity },
            payload,
            payload_len,
        }))
    }

    fn cache_exact<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        direction: ProducerIsolatedSpscDirectionV1,
        region_role: ProtectedEndpointRegionRoleV1,
        operation: ProducerIsolatedSpscCacheOperationV1,
        offset: u64,
        len: u64,
    ) -> Result<(), LocalRuntimeErrorV1> {
        let range = ProducerIsolatedSpscCacheRangeV1 {
            version: PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1,
            operation: operation as u16,
            region_role: region_role as u16,
            flags: 0,
            reserved0: 0,
            offset,
            len,
        };
        if validate_producer_isolated_spsc_cache_range_exact_v1(
            &range,
            operation,
            region_role,
            offset,
            len,
            LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
        )
        .is_err()
        {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
            );
        }
        if port.cache(range).is_err() {
            return self.invalidate(
                port,
                direction,
                ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
            );
        }
        Ok(())
    }

    fn validate_data_snapshot(
        &self,
        snapshot: &ProducerIsolatedSpscDataPageHeaderV1,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscSlotStateV1, ProducerIsolatedSpscRuntimeReasonV1> {
        if validate_producer_isolated_spsc_data_header_snapshot_v1(
            snapshot,
            LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
        )
        .is_err()
        {
            return Err(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost);
        }
        let state = decode_state(&snapshot.publication, direction)?;
        if snapshot.endpoint_generation != self.endpoint_generation() {
            return Err(ProducerIsolatedSpscRuntimeReasonV1::EndpointGenerationMismatch);
        }
        Ok(state)
    }

    fn validate_control_snapshot(
        &self,
        snapshot: &ProducerIsolatedSpscControlPageHeaderV1,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscSlotStateV1, ProducerIsolatedSpscRuntimeReasonV1> {
        if validate_producer_isolated_spsc_control_header_snapshot_v1(snapshot).is_err() {
            return Err(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost);
        }
        let state = decode_state(&snapshot.publication, direction)?;
        if snapshot.endpoint_generation != self.endpoint_generation() {
            return Err(ProducerIsolatedSpscRuntimeReasonV1::EndpointGenerationMismatch);
        }
        Ok(state)
    }

    fn prepare_events<'a, P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        specs: &[EventSpecV1<'a>],
    ) -> Result<[Option<PreparedEventV1>; 2], LocalRuntimeErrorV1> {
        let direction = specs
            .first()
            .map_or(self.outbound_direction(), |spec| spec.direction);
        match self.prepare_events_while_terminal(port, specs) {
            Ok(events) => Ok(events),
            Err(reason) => self.invalidate(port, direction, reason),
        }
    }

    fn prepare_events_while_terminal<'a, P: LocalRuntimePortV1>(
        &self,
        port: &mut P,
        specs: &[EventSpecV1<'a>],
    ) -> Result<[Option<PreparedEventV1>; 2], ProducerIsolatedSpscRuntimeReasonV1> {
        if specs.is_empty() || specs.len() > 2 {
            return Err(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost);
        }
        let needed = specs.len() as u8;
        match port.event_slots_available(needed) {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                return Err(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost);
            }
        }
        let mut output = [None, None];
        let mut sequence = self.next_runtime_event_sequence;
        for (index, spec) in specs.iter().enumerate() {
            if !usable_sequence(sequence) {
                return Err(ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted);
            }
            let Some(next_sequence) = checked_next(sequence) else {
                return Err(ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted);
            };
            let event = self.build_event(spec, sequence)?;
            output[index] = Some(PreparedEventV1 {
                event,
                next_sequence,
            });
            sequence = next_sequence;
        }
        Ok(output)
    }

    fn commit_prepared_events<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        events: &[Option<PreparedEventV1>; 2],
    ) -> Result<(), LocalRuntimeErrorV1> {
        if self
            .commit_prepared_events_while_terminal(port, events)
            .is_err()
        {
            return self.invalidate(
                port,
                self.outbound_direction(),
                ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
            );
        }
        Ok(())
    }

    fn commit_prepared_events_while_terminal<P: LocalRuntimePortV1>(
        &mut self,
        port: &mut P,
        events: &[Option<PreparedEventV1>; 2],
    ) -> Result<(), LocalRuntimePortFailureV1> {
        for prepared in events.iter().flatten() {
            port.emit_event(prepared.event)?;
            self.next_runtime_event_sequence = prepared.next_sequence;
        }
        Ok(())
    }

    fn build_event(
        &self,
        spec: &EventSpecV1<'_>,
        event_sequence: u64,
    ) -> Result<ProducerIsolatedSpscRuntimeEventV1, ProducerIsolatedSpscRuntimeReasonV1> {
        let request = self.witness.request();
        let mut event = ProducerIsolatedSpscRuntimeEventV1 {
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_RUNTIME_EVENT_SIZE_V1,
            kind: spec.kind as u16,
            direction: spec.direction as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            runtime_reason: spec.reason as u16,
            local_role: self.role as u16,
            state_before: spec.state_before as u8,
            state_after: spec.state_after as u8,
            local_pid: request.local_pid,
            peer_pid: request.grant.peer_pid,
            endpoint_generation: request.grant.endpoint_generation,
            direction_generation: spec.direction_generation,
            slot_sequence: spec.slot_sequence,
            event_sequence,
            payload_len: spec.payload.len() as u32,
            reserved0: 0,
            endpoint_digest: request.grant.endpoint_digest,
            local_projection_digest: request.grant.local_projection_digest,
            payload_digest: if spec.payload.is_empty() {
                Digest256::zero()
            } else {
                payload_digest(spec.payload)
            },
            verification_digest: self.witness.verification_digest(),
            event_digest: Digest256::zero(),
            reserved1: [0; 32],
        };
        event.event_digest = producer_isolated_spsc_runtime_event_digest_v1(&event);
        validate_producer_isolated_spsc_runtime_event_v1(&event)
            .map_err(|_| ProducerIsolatedSpscRuntimeReasonV1::ResourceLost)?;
        Ok(event)
    }

    fn ensure_active(&self) -> Result<(), LocalRuntimeErrorV1> {
        match self.terminal_reason {
            Some(reason) => Err(LocalRuntimeErrorV1::Invalidated(reason)),
            None => Ok(()),
        }
    }

    fn endpoint_generation(&self) -> u64 {
        self.witness.request().grant.endpoint_generation
    }

    fn outbound_direction(&self) -> ProducerIsolatedSpscDirectionV1 {
        match self.role {
            ProducerIsolatedSpscLocalRoleV1::Producer => ProducerIsolatedSpscDirectionV1::Request,
            ProducerIsolatedSpscLocalRoleV1::Consumer => ProducerIsolatedSpscDirectionV1::Response,
            ProducerIsolatedSpscLocalRoleV1::Invalid => ProducerIsolatedSpscDirectionV1::Invalid,
        }
    }

    fn inbound_direction(&self) -> ProducerIsolatedSpscDirectionV1 {
        opposite_direction(self.outbound_direction())
    }

    #[cfg(test)]
    pub(super) fn state_for_test(&self) -> LocalRuntimeStateForTestV1 {
        LocalRuntimeStateForTestV1 {
            role: self.role,
            next_outbound_sequence: self.next_outbound_sequence,
            next_outbound_generation: self.next_outbound_generation,
            expected_inbound_sequence: self.expected_inbound_sequence,
            expected_inbound_generation: self.expected_inbound_generation,
            outbound_inflight: self.outbound_inflight,
            outbound_payload_digest: self.outbound_payload_digest,
            last_outbound_ack: self.last_outbound_ack,
            inbound_inflight: self
                .inbound_inflight
                .map(|identity| (identity.slot_sequence, identity.direction_generation)),
            next_runtime_event_sequence: self.next_runtime_event_sequence,
            terminal_reason: self.terminal_reason,
        }
    }

    #[cfg(test)]
    pub(super) fn set_sequences_for_test(
        &mut self,
        outbound_sequence: u64,
        outbound_generation: u64,
        inbound_sequence: u64,
        inbound_generation: u64,
    ) {
        self.next_outbound_sequence = outbound_sequence;
        self.next_outbound_generation = outbound_generation;
        self.expected_inbound_sequence = inbound_sequence;
        self.expected_inbound_generation = inbound_generation;
        self.expected_outbound_control_event_sequence = outbound_sequence;
        self.next_inbound_control_event_sequence = inbound_sequence;
    }

    #[cfg(test)]
    pub(super) fn set_next_runtime_event_sequence_for_test(&mut self, sequence: u64) {
        self.next_runtime_event_sequence = sequence;
    }
}

struct EventSpecV1<'a> {
    direction: ProducerIsolatedSpscDirectionV1,
    kind: ProducerIsolatedSpscRuntimeEventKindV1,
    state_before: ProducerIsolatedSpscSlotStateV1,
    state_after: ProducerIsolatedSpscSlotStateV1,
    reason: ProducerIsolatedSpscRuntimeReasonV1,
    slot_sequence: u64,
    direction_generation: u64,
    payload: &'a [u8],
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeInboundIdentityForTestV1 {
    pub(super) endpoint_generation: u64,
    pub(super) direction: ProducerIsolatedSpscDirectionV1,
    pub(super) slot_sequence: u64,
    pub(super) direction_generation: u64,
    pub(super) consuming_event_sequence: u64,
    pub(super) control_event_sequence: u64,
    pub(super) payload_digest: Digest256,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalRuntimeStateForTestV1 {
    pub(super) role: ProducerIsolatedSpscLocalRoleV1,
    pub(super) next_outbound_sequence: u64,
    pub(super) next_outbound_generation: u64,
    pub(super) expected_inbound_sequence: u64,
    pub(super) expected_inbound_generation: u64,
    pub(super) outbound_inflight: Option<(u64, u64)>,
    pub(super) outbound_payload_digest: Option<Digest256>,
    pub(super) last_outbound_ack: Option<(u64, u64, u64)>,
    pub(super) inbound_inflight: Option<(u64, u64)>,
    pub(super) next_runtime_event_sequence: u64,
    pub(super) terminal_reason: Option<ProducerIsolatedSpscRuntimeReasonV1>,
}

fn decode_state(
    publication: &u64,
    expected_direction: ProducerIsolatedSpscDirectionV1,
) -> Result<ProducerIsolatedSpscSlotStateV1, ProducerIsolatedSpscRuntimeReasonV1> {
    match decode_producer_isolated_spsc_publication_word_v1(*publication) {
        Some((direction, state)) if direction == expected_direction => Ok(state),
        _ => Err(ProducerIsolatedSpscRuntimeReasonV1::ResourceLost),
    }
}

fn opposite_direction(
    direction: ProducerIsolatedSpscDirectionV1,
) -> ProducerIsolatedSpscDirectionV1 {
    match direction {
        ProducerIsolatedSpscDirectionV1::Request => ProducerIsolatedSpscDirectionV1::Response,
        ProducerIsolatedSpscDirectionV1::Response => ProducerIsolatedSpscDirectionV1::Request,
        ProducerIsolatedSpscDirectionV1::Invalid => ProducerIsolatedSpscDirectionV1::Invalid,
    }
}

fn data_role(direction: ProducerIsolatedSpscDirectionV1) -> ProtectedEndpointRegionRoleV1 {
    match direction {
        ProducerIsolatedSpscDirectionV1::Request => ProtectedEndpointRegionRoleV1::RequestData,
        ProducerIsolatedSpscDirectionV1::Response => ProtectedEndpointRegionRoleV1::ResponseData,
        ProducerIsolatedSpscDirectionV1::Invalid => ProtectedEndpointRegionRoleV1::Invalid,
    }
}

fn control_role(direction: ProducerIsolatedSpscDirectionV1) -> ProtectedEndpointRegionRoleV1 {
    match direction {
        ProducerIsolatedSpscDirectionV1::Request => ProtectedEndpointRegionRoleV1::RequestControl,
        ProducerIsolatedSpscDirectionV1::Response => ProtectedEndpointRegionRoleV1::ResponseControl,
        ProducerIsolatedSpscDirectionV1::Invalid => ProtectedEndpointRegionRoleV1::Invalid,
    }
}

fn payload_max(direction: ProducerIsolatedSpscDirectionV1) -> usize {
    match direction {
        ProducerIsolatedSpscDirectionV1::Request => {
            LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1
        }
        ProducerIsolatedSpscDirectionV1::Response => {
            LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1
        }
        ProducerIsolatedSpscDirectionV1::Invalid => 0,
    }
}

fn payload_digest(payload: &[u8]) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    Digest256::from_bytes(hasher.finalize().into())
}

fn usable_sequence(value: u64) -> bool {
    value != 0 && value != u64::MAX
}

fn retained_or_initial_sequence(current: u64) -> Option<u64> {
    if current == 1 {
        Some(1)
    } else {
        current
            .checked_sub(1)
            .filter(|value| usable_sequence(*value))
    }
}

fn checked_next(value: u64) -> Option<u64> {
    value
        .checked_add(1)
        .filter(|next| *next != 0 && *next != u64::MAX)
}
