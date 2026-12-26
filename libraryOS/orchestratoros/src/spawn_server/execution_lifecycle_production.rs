//! Production Orchestrator half of `execution_lifecycle.v1`.
//!
//! The Kernel remains policy-free.  This module owns the one verified
//! LifecycleServiceAdmission consumer, installs the LinuxCompat descriptor
//! only after the canonical handoff ACK has been published and consumed, and
//! keeps dynamic Linux spawn success hidden until the admitted receipt has
//! been ACKed.

#![forbid(unsafe_code)]

use abi::execution_creation::{
    EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1, ExecutionCreationBindingV1,
};
use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1, EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1, EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
    EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1, EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1, EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1,
    EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1, EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
    ExecutionLifecycleAdmittedReceiptV1, ExecutionLifecycleCreatorAckKindV1,
    ExecutionLifecycleCreatorAckV1, ExecutionLifecycleCreatorEventV1,
    ExecutionLifecycleDigestContextV1, ExecutionLifecycleDigestLaneV1,
    ExecutionLifecycleDigestRecordKindV1, ExecutionLifecycleEndpointDescriptorV1,
    ExecutionLifecycleEventKindV1, ExecutionLifecycleInvalidationV1,
    ExecutionLifecycleLastTransitionV1, ExecutionLifecycleOfferSubmitV1,
    ExecutionLifecycleOperationV1, ExecutionLifecyclePermitSelectorV1,
    ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1, LifecycleEndpointDescriptorHandoffV1,
};
use abi::execution_lifecycle_digest::{
    build_lifecycle_endpoint_descriptor_handoff_ack_v1,
    decode_execution_lifecycle_admitted_receipt_v1, decode_execution_lifecycle_invalidation_v1,
    decode_execution_lifecycle_permit_selector_v1, decode_lifecycle_endpoint_descriptor_handoff_v1,
    encode_execution_lifecycle_admitted_receipt_v1, encode_execution_lifecycle_creator_ack_v1,
    encode_execution_lifecycle_invalidation_v1, encode_execution_lifecycle_permit_selector_v1,
    encode_lifecycle_endpoint_descriptor_handoff_ack_v1, execution_lifecycle_creator_ack_digest_v1,
    execution_lifecycle_policy_envelope_digest_v1,
};
use abi::proof::Digest256;
use abi::protected_endpoint::{ProducerIsolatedSpscDirectionV1, ProducerIsolatedSpscLocalRoleV1};
use abi::spawn::RuntimeId;
use core::mem::size_of;
use libos_common::producer_isolated_spsc::{
    LifecycleServiceAdmissionOutboundCompletionV1, LifecycleServiceAdmissionRuntimeV1,
    ProducerIsolatedSpscRuntimeErrorV1, activate_current_lifecycle_service_admission_v1,
};
use spin::Mutex;

use super::{
    ExactEphemeralPrivateFileConsumerBindingV1, FreshClaimCustodyTransitionV1,
    SPAWN_REASON_INTERNAL, SPAWN_REASON_NONE, SPAWN_RESP_STATUS_ERROR, SPAWN_RESP_STATUS_OK,
    SpawnAuditInput, SpawnAuditV3Meta, SpawnFlavor, SpawnInitialImageCommittedCustodyV1,
    SpawnInitialImagePreparedCustodyV1, SpawnInitialImageQosReceiptV1, SpawnPlan,
    SpawnResponseDiagnostic, SpawnResponsePacket, abort_prepared_initial_image_fail_closed,
    build_response_packet, claim_rollback_custody_state_fail_stop, log_spawn_audit,
    maybe_apply_qos_for_pid, record_initial_image_unknown_outcome, record_spawn_success_authority,
    record_user_namespaces, rollback_plan_claims, rollback_spawn_success_authority, sched,
};

const ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1: usize = 1;
const ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_CONSTRUCTOR_COUNT_V1: usize = 1;
const ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_CALLER_COUNT_V1: usize = 1;
const ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCT_MESSAGE_CALLER_COUNT_V1: usize = 1;
const ORCHESTRATOR_EXECUTION_LIFECYCLE_CREATOR_DRAIN_BUDGET_V1: usize = 8;
const ENDPOINT_BOUND_INITIAL_IMAGE_ABSOLUTE_DEADLINE_MS_V1: u64 = 30_000;

fn endpoint_bound_initial_image_deadline_expired_v1(now_ms: u64, deadline_ms: u64) -> bool {
    now_ms >= deadline_ms
}
const EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1: usize =
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1 as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExecutionLifecycleProductionErrorV1 {
    DirectoryUnavailable,
    InvalidTransport,
    InvalidHandoff,
    InvalidDirectory,
    SequenceExhausted,
    KernelRejected(i32),
    KernelBridgeRejected(i32),
    ReservedBootstrapEndpointRejected(super::SpawnRequestBindingError),
    EventCapacity,
    DuplicateEvent,
    InvalidEvent,
    WrongIdentity,
    InvalidReceipt,
    PendingCapacity,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EndpointBoundOfferIdentityV1 {
    creation_binding: ExecutionCreationBindingV1,
    descriptor: ExecutionLifecycleEndpointDescriptorV1,
    target_address_space_incarnation: u64,
}

/// A failed start no longer polls for its events, but the Kernel can still
/// publish them: a permit that was on its way, and the invalidation that
/// follows the abort. The invalidation needs the permit's digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AbandonedOfferV1 {
    offer: EndpointBoundOfferIdentityV1,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
}

type InvalidationAckV1 = fn(
    &ExecutionLifecycleCreatorEventV1,
    EndpointBoundOfferIdentityV1,
    Option<ExecutionLifecyclePermitSelectorV1>,
) -> Result<(), ExecutionLifecycleProductionErrorV1>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExecutionLifecycleDirectoryStateV1 {
    AwaitingHandoff,
    BindingBridge,
    BridgeBound,
    PendingAckDelivery {
        handoff: LifecycleEndpointDescriptorHandoffV1,
        ack_bytes: [u8; EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1],
    },
    EntryLive {
        handoff: LifecycleEndpointDescriptorHandoffV1,
    },
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DescriptorTransportContextV1 {
    local_pid: u32,
    peer_pid: u32,
    endpoint_generation: u64,
    endpoint_digest: Digest256,
}

fn descriptor_matches_transport_v1(
    handoff: &LifecycleEndpointDescriptorHandoffV1,
    context: DescriptorTransportContextV1,
) -> bool {
    context.local_pid == libos_common::spawn_policy::ORCHESTRATOROS_PID
        && context.peer_pid != context.local_pid
        && context.endpoint_generation != 0
        && !context.endpoint_digest.is_zero()
        && handoff.directory_owner_pid == context.local_pid
        && handoff.request_sender_pid == context.peer_pid
        && handoff.directory_generation == context.endpoint_generation
        && handoff.descriptor.endpoint_pid == context.peer_pid
        && handoff.descriptor.endpoint_role_digest == context.endpoint_digest
        && abi::execution_lifecycle_digest::validate_lifecycle_endpoint_descriptor_handoff_v1(
            handoff,
        )
        .is_ok()
}

fn bind_linux_compat_peer_v1(peer_pid: u32) -> Result<(), i32> {
    // The existing Kernel control-caller check remains authoritative. The
    // protected transport supplies the exact target; no endpoint self-bind or
    // PID-slot truncation can reach this owner-only production adapter.
    kagiroi_rt::linux_forward::bind(peer_pid).map_err(|status| status.errno)
}

fn directory_state_after_ack_publish_v1(
    handoff: LifecycleEndpointDescriptorHandoffV1,
    ack_bytes: [u8; EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1],
) -> ExecutionLifecycleDirectoryStateV1 {
    ExecutionLifecycleDirectoryStateV1::PendingAckDelivery { handoff, ack_bytes }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DescriptorAckCompletionFactsV1 {
    endpoint_generation: u64,
    direction: ProducerIsolatedSpscDirectionV1,
    slot_sequence: u64,
    direction_generation: u64,
    control_event_sequence: u64,
    payload_matches: bool,
    acceptance_eligible: bool,
    release_proof: bool,
}

impl DescriptorAckCompletionFactsV1 {
    /// Sole production conversion point. Sequence, generation, direction, and
    /// control-event identity have already been matched to the runtime's exact
    /// inflight tuple before the move-only completion can exist.
    fn from_completion(
        completion: &LifecycleServiceAdmissionOutboundCompletionV1,
        expected_payload: &[u8],
    ) -> Self {
        Self {
            endpoint_generation: completion.endpoint_generation(),
            direction: completion.direction(),
            slot_sequence: completion.slot_sequence(),
            direction_generation: completion.direction_generation(),
            control_event_sequence: completion.control_event_sequence(),
            payload_matches: completion.matches_payload(expected_payload),
            acceptance_eligible: completion.acceptance_eligible(),
            release_proof: completion.release_proof(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DescriptorAckDeliveryDecisionV1 {
    Pending,
    EntryLive,
    Quarantine,
}

fn descriptor_ack_delivery_decision_v1(
    expected_endpoint_generation: u64,
    completion: Option<DescriptorAckCompletionFactsV1>,
) -> DescriptorAckDeliveryDecisionV1 {
    let Some(completion) = completion else {
        return DescriptorAckDeliveryDecisionV1::Pending;
    };
    if completion.endpoint_generation == expected_endpoint_generation
        && completion.direction == ProducerIsolatedSpscDirectionV1::Response
        && completion.slot_sequence != 0
        && completion.direction_generation != 0
        && completion.control_event_sequence != 0
        && completion.payload_matches
        && !completion.acceptance_eligible
        && !completion.release_proof
    {
        DescriptorAckDeliveryDecisionV1::EntryLive
    } else {
        DescriptorAckDeliveryDecisionV1::Quarantine
    }
}

#[derive(Clone, Copy, Default)]
struct CreatorPollCountersV1 {
    calls: u64,
    empty: u64,
    first_error: i32,
}
impl CreatorPollCountersV1 {
    fn observe(
        &mut self,
        result: &Result<ExecutionLifecycleCreatorEventV1, ExecutionLifecycleProductionErrorV1>,
    ) {
        self.calls = self.calls.saturating_add(1);
        match result {
            Err(ExecutionLifecycleProductionErrorV1::KernelRejected(code))
                if *code == abi::errno::EAGAIN as i32 =>
            {
                self.empty = self.empty.saturating_add(1);
            }
            Err(error) => self.error(error),
            Ok(_) => {}
        }
    }
    fn error(&mut self, error: &ExecutionLifecycleProductionErrorV1) {
        if self.first_error == 0 {
            self.first_error = match error {
                ExecutionLifecycleProductionErrorV1::KernelRejected(code) if *code > 0 => *code,
                _ => abi::errno::EINVAL as i32,
            };
        }
    }
    fn point(self, event: Option<&ExecutionLifecycleCreatorEventV1>) -> super::gpu_progress::Point {
        super::gpu_progress::Point {
            stage: abi::gpu_progress::CREATOR_POLL,
            transition: abi::gpu_progress::RETURNED,
            ordinal: self.calls.min(u64::from(u32::MAX)) as u32,
            completed: self.empty.min(u64::from(u32::MAX)) as u32,
            status: if self.first_error != 0 {
                -(self.first_error as isize)
            } else {
                event.map_or(0, |e| e.event_kind as isize)
            },
        }
    }
}

struct ExecutionLifecycleProductionClientV1 {
    transport: Option<LifecycleServiceAdmissionRuntimeV1>,
    directory: ExecutionLifecycleDirectoryStateV1,
    creator_events:
        [Option<ExecutionLifecycleCreatorEventV1>; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    /// Starts that gave up while the Kernel still held their lifecycle slot.
    abandoned: [Option<AbandonedOfferV1>; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
    creator_poll: CreatorPollCountersV1,
    operation_sequence: u64,
    last_creator_event_sequence: u64,
    reserved_bootstrap_endpoint_bound: bool,
    home_pages_granted: usize,
    home_offer_published: bool,
    /// The package store read window (`abi::storage::store_pages`): pages
    /// granted so far. Its first two pages ride in the /home offer.
    store_pages_granted: usize,
    /// The published /home offer, until its completion was observed or the
    /// watch stopped (`watch_home_offer`): the bytes and their length.
    home_offer_sent: Option<([u8; abi::storage::store_pages::HOME_OFFER_BYTES], usize)>,
    poisoned: bool,
    /// The last drain used its whole budget without the Kernel's EAGAIN.
    /// The readiness bit for the remaining events was already consumed.
    creator_drain_budget_exhausted: bool,
}

impl ExecutionLifecycleProductionClientV1 {
    const fn new() -> Self {
        Self {
            transport: None,
            directory: ExecutionLifecycleDirectoryStateV1::AwaitingHandoff,
            creator_events: [const { None }; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
            abandoned: [None; EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1],
            creator_poll: CreatorPollCountersV1 {
                calls: 0,
                empty: 0,
                first_error: 0,
            },
            operation_sequence: 0,
            last_creator_event_sequence: 0,
            reserved_bootstrap_endpoint_bound: false,
            home_pages_granted: 0,
            home_offer_published: false,
            store_pages_granted: 0,
            home_offer_sent: None,
            poisoned: false,
            creator_drain_budget_exhausted: false,
        }
    }

    fn activate_transport_if_needed(&mut self) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        if self.poisoned {
            return Err(ExecutionLifecycleProductionErrorV1::Terminal);
        }
        if self.transport.is_some() {
            return Ok(());
        }
        let transport =
            activate_current_lifecycle_service_admission_v1().map_err(map_transport_error_v1)?;
        let expected_pid = libos_common::spawn_policy::ORCHESTRATOROS_PID;
        if transport.local_role() != ProducerIsolatedSpscLocalRoleV1::Consumer
            || transport.local_pid() != expected_pid
            || transport.peer_pid() == expected_pid
            || transport.endpoint_generation() == 0
            || transport.endpoint_digest().is_zero()
        {
            self.poisoned = true;
            return Err(ExecutionLifecycleProductionErrorV1::InvalidTransport);
        }
        self.transport = Some(transport);
        Ok(())
    }

    fn drive_descriptor_handoff(&mut self) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        if self.poisoned {
            return Err(ExecutionLifecycleProductionErrorV1::Terminal);
        }
        match self.directory {
            ExecutionLifecycleDirectoryStateV1::EntryLive { .. } => return Ok(()),
            ExecutionLifecycleDirectoryStateV1::Quarantined => {
                self.poisoned = true;
                return Err(ExecutionLifecycleProductionErrorV1::Terminal);
            }
            ExecutionLifecycleDirectoryStateV1::PendingAckDelivery { handoff, ack_bytes } => {
                return self.drive_pending_descriptor_ack_v1(handoff, ack_bytes);
            }
            ExecutionLifecycleDirectoryStateV1::AwaitingHandoff => {}
            ExecutionLifecycleDirectoryStateV1::BindingBridge
            | ExecutionLifecycleDirectoryStateV1::BridgeBound => {
                // A partially effected or unpublished attempt cannot reenter
                // as a new bind. Preserve uncertainty and withhold the ACK.
                return Err(self.quarantine_directory_v1(
                    ExecutionLifecycleProductionErrorV1::InvalidDirectory,
                ));
            }
        }

        let progress_result = {
            let transport = self
                .transport
                .as_mut()
                .ok_or(ExecutionLifecycleProductionErrorV1::DirectoryUnavailable)?;
            match transport.drive() {
                Ok(progress) => Ok((
                    progress,
                    DescriptorTransportContextV1 {
                        local_pid: transport.local_pid(),
                        peer_pid: transport.peer_pid(),
                        endpoint_generation: transport.endpoint_generation(),
                        endpoint_digest: transport.endpoint_digest(),
                    },
                )),
                Err(error) => Err(error),
            }
        };
        let (mut progress, context) = match progress_result {
            Ok(progress) => progress,
            Err(error) => {
                let mapped = map_transport_error_v1(error);
                return Err(self.quarantine_directory_v1(mapped));
            }
        };
        if progress.take_outbound_completion().is_some() {
            return Err(
                self.quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidDirectory)
            );
        }
        let Some(inbound) = progress.take_inbound() else {
            return Ok(());
        };
        if inbound.payload().len()
            != usize::from(EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1)
        {
            return Err(
                self.quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidHandoff)
            );
        }
        let mut bytes = [0u8; 256];
        bytes.copy_from_slice(inbound.payload());
        let handoff = match decode_lifecycle_endpoint_descriptor_handoff_v1(&bytes) {
            Ok(handoff) => handoff,
            Err(_) => {
                return Err(self
                    .quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidHandoff));
            }
        };
        if !descriptor_matches_transport_v1(&handoff, context) {
            return Err(
                self.quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidDirectory)
            );
        }
        let ack =
            match build_lifecycle_endpoint_descriptor_handoff_ack_v1(&handoff, context.local_pid) {
                Ok(ack) => ack,
                Err(_) => {
                    return Err(self.quarantine_directory_v1(
                        ExecutionLifecycleProductionErrorV1::InvalidHandoff,
                    ));
                }
            };
        let ack_bytes = encode_lifecycle_endpoint_descriptor_handoff_ack_v1(&ack);
        self.bind_directory_bridge_before_ack_v1(&handoff, context, bind_linux_compat_peer_v1)?;
        let publish_result = {
            let transport = self
                .transport
                .as_mut()
                .ok_or(ExecutionLifecycleProductionErrorV1::DirectoryUnavailable)?;
            match transport.try_send(&ack_bytes) {
                Ok(()) => transport.complete_inbound(inbound),
                Err(error) => Err(error),
            }
        };
        if let Err(error) = publish_result {
            // The ACK may already be visible to the peer. Retrying could
            // duplicate it, so ambiguous completion quarantines the entry.
            let mapped = map_transport_error_v1(error);
            return Err(self.quarantine_directory_v1(mapped));
        }
        self.directory = directory_state_after_ack_publish_v1(handoff, ack_bytes);
        Ok(())
    }

    fn bind_directory_bridge_before_ack_v1(
        &mut self,
        handoff: &LifecycleEndpointDescriptorHandoffV1,
        context: DescriptorTransportContextV1,
        bind: impl FnOnce(u32) -> Result<(), i32>,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        if self.poisoned
            || !matches!(
                self.directory,
                ExecutionLifecycleDirectoryStateV1::AwaitingHandoff
            )
            || !descriptor_matches_transport_v1(handoff, context)
        {
            return Err(
                self.quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidDirectory)
            );
        }
        self.directory = ExecutionLifecycleDirectoryStateV1::BindingBridge;
        if let Err(errno) = bind(context.peer_pid) {
            let rejected = ExecutionLifecycleProductionErrorV1::KernelBridgeRejected(errno);
            return Err(self.quarantine_directory_v1(rejected));
        }
        self.directory = ExecutionLifecycleDirectoryStateV1::BridgeBound;
        Ok(())
    }

    fn drive_pending_descriptor_ack_v1(
        &mut self,
        handoff: LifecycleEndpointDescriptorHandoffV1,
        ack_bytes: [u8; EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1],
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        let progress_result = {
            let transport = self
                .transport
                .as_mut()
                .ok_or(ExecutionLifecycleProductionErrorV1::DirectoryUnavailable)?;
            transport.drive()
        };
        let mut progress = match progress_result {
            Ok(progress) => progress,
            Err(error) => {
                let mapped = map_transport_error_v1(error);
                return Err(self.quarantine_directory_v1(mapped));
            }
        };
        if progress.take_inbound().is_some() {
            return Err(
                self.quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidDirectory)
            );
        }
        let completion = progress.take_outbound_completion();
        let facts = completion.as_ref().map(|completion| {
            DescriptorAckCompletionFactsV1::from_completion(completion, &ack_bytes)
        });
        match descriptor_ack_delivery_decision_v1(handoff.directory_generation, facts) {
            DescriptorAckDeliveryDecisionV1::Pending => Ok(()),
            DescriptorAckDeliveryDecisionV1::EntryLive => {
                self.directory = ExecutionLifecycleDirectoryStateV1::EntryLive { handoff };
                Ok(())
            }
            DescriptorAckDeliveryDecisionV1::Quarantine => {
                Err(self
                    .quarantine_directory_v1(ExecutionLifecycleProductionErrorV1::InvalidDirectory))
            }
        }
    }

    /// Only a receiver whose descriptor/ACK completed may receive these RAM
    /// grants. Delivery is optional and independent of application admission.
    /// When every page of the package store read window reaches the same
    /// receiver, the window's first two pages ride in the same message
    /// (`abi::storage::store_pages::offer_with_home`); otherwise the plain
    /// /home offer goes alone. The protected runtime holds one message
    /// until the receiver takes it. Only the instrumented replica profile
    /// can send wait commands after the confirmed offer.
    fn drive_home_page_offer(&mut self) {
        use abi::storage::store_pages::{CHANNEL_PAGES, HOME_OFFER_BYTES, offer_with_home};
        if self.home_offer_published {
            return;
        }
        let Some(descriptor) = self.live_descriptor_v1() else {
            return;
        };
        let Some(caps) = crate::bootinfo_lite::home_page_grants() else {
            return;
        };
        let store = crate::bootinfo_lite::store_page_grants();
        let Some(transport) = self.transport.as_mut() else {
            return;
        };
        let client = transport.peer_pid();
        if client != descriptor.endpoint_pid {
            return;
        }
        while self.home_pages_granted < caps.len() {
            let cap = &caps[self.home_pages_granted];
            if kagiroi_compat_rt::exo_grant_for_domain(
                client,
                cap,
                abi::capability::CapabilityDomain::GENERIC,
            )
            .is_err()
            {
                return;
            }
            self.home_pages_granted += 1;
        }
        let mut head = None;
        if let Some(store) = store
            .as_deref()
            .filter(|store| store.len() == CHANNEL_PAGES)
        {
            while self.store_pages_granted < store.len() {
                if kagiroi_compat_rt::exo_grant_for_domain(
                    client,
                    &store[self.store_pages_granted],
                    abi::capability::CapabilityDomain::GENERIC,
                )
                .is_err()
                {
                    crate::serial::serial_println!(
                        "[ORCH][STORE_WINDOW] grant_failed_at={} acceptance_eligible=false",
                        self.store_pages_granted
                    );
                    break;
                }
                self.store_pages_granted += 1;
            }
            if self.store_pages_granted == store.len() {
                head = Some([store[0], store[1]]);
            }
        }
        let (local, generation) = (transport.local_pid(), transport.endpoint_generation());
        let mut message = [0u8; HOME_OFFER_BYTES];
        let len = if let Some(both) =
            head.and_then(|head| offer_with_home(local, client, generation, &caps, &head))
        {
            message = both;
            both.len()
        } else if let Some(home) =
            abi::storage::persistent_pages::offer(local, client, generation, &caps)
        {
            message[..home.len()].copy_from_slice(&home);
            home.len()
        } else {
            return;
        };
        if transport.try_send(&message[..len]).is_ok() {
            self.home_offer_published = true;
            self.home_offer_sent = Some((message, len));
            crate::serial::serial_println!(
                "[ORCH][HOME_OFFER] published client={} store_window_pages={} acceptance_eligible=false",
                client,
                if len == HOME_OFFER_BYTES {
                    CHANNEL_PAGES
                } else {
                    0
                }
            );
        }
    }

    /// A resident wait exchange may start only after this watch confirms
    /// the exact /home offer was taken. Observe the receiver's
    /// completion once and write it out: the guest's evidence that the
    /// receiver took the /home pages (and the window). Never quarantines; an
    /// error or an unexpected inbound only ends the watch (the inbound stays
    /// untaken, as before this watch).
    fn watch_home_offer(&mut self) {
        let Some((sent, len)) = self.home_offer_sent else {
            return;
        };
        let Some(transport) = self.transport.as_mut() else {
            return;
        };
        let client = transport.peer_pid();
        let mut progress = match transport.drive() {
            Ok(progress) => progress,
            Err(_) => {
                self.home_offer_sent = None;
                crate::serial::serial_println!(
                    "[ORCH][HOME_OFFER] watch_failed client={} acceptance_eligible=false",
                    client
                );
                return;
            }
        };
        if progress.take_inbound().is_some() {
            self.home_offer_sent = None;
            crate::serial::serial_println!(
                "[ORCH][HOME_OFFER] unexpected_inbound client={} acceptance_eligible=false",
                client
            );
            return;
        }
        if let Some(completion) = progress.take_outbound_completion() {
            self.home_offer_sent = None;
            crate::serial::serial_println!(
                "[ORCH][HOME_OFFER] taken={} client={} bytes={} acceptance_eligible=false",
                completion.matches_payload(&sent[..len]),
                client,
                len
            );
        }
    }

    fn live_descriptor_v1(&self) -> Option<ExecutionLifecycleEndpointDescriptorV1> {
        match self.directory {
            ExecutionLifecycleDirectoryStateV1::EntryLive { handoff } => Some(handoff.descriptor),
            _ => None,
        }
    }

    fn native_bootstrap_ready_v1(&self) -> bool {
        !self.poisoned
            && self.reserved_bootstrap_endpoint_bound
            && self.live_descriptor_v1().is_some()
    }

    fn drive_reserved_bootstrap_admission_v1(
        &mut self,
        bind: impl FnOnce(u32) -> Result<(), super::SpawnRequestBindingError>,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        if self.poisoned {
            return Err(ExecutionLifecycleProductionErrorV1::Terminal);
        }
        let holder_pid = match self.directory {
            ExecutionLifecycleDirectoryStateV1::AwaitingHandoff
            | ExecutionLifecycleDirectoryStateV1::PendingAckDelivery { .. } => return Ok(()),
            ExecutionLifecycleDirectoryStateV1::EntryLive { handoff } => {
                handoff.directory_owner_pid
            }
            _ => {
                return Err(self.quarantine_directory_v1(
                    ExecutionLifecycleProductionErrorV1::InvalidDirectory,
                ));
            }
        };
        if self.reserved_bootstrap_endpoint_bound {
            return Ok(());
        }
        // This bit only suppresses repeated bind/rotation. The existing
        // SpawnEndpointAuthority keeps the validated Kernel lease; later
        // reserved creation must obtain its exact Bootstrap admission there.
        // An interrupted effect must not become an unattempted bind on reentry.
        self.poisoned = true;
        match bind(holder_pid) {
            Ok(()) => {
                self.reserved_bootstrap_endpoint_bound = true;
                self.poisoned = false;
                Ok(())
            }
            Err(error) => Err(self.quarantine_directory_v1(
                ExecutionLifecycleProductionErrorV1::ReservedBootstrapEndpointRejected(error),
            )),
        }
    }

    fn quarantine_directory_v1(
        &mut self,
        error: ExecutionLifecycleProductionErrorV1,
    ) -> ExecutionLifecycleProductionErrorV1 {
        self.directory = ExecutionLifecycleDirectoryStateV1::Quarantined;
        self.poisoned = true;
        error
    }

    fn next_operation_sequence(&mut self) -> Result<u64, ExecutionLifecycleProductionErrorV1> {
        let next = self
            .operation_sequence
            .checked_add(1)
            .filter(|value| *value != 0)
            .ok_or(ExecutionLifecycleProductionErrorV1::SequenceExhausted)?;
        self.operation_sequence = next;
        Ok(next)
    }

    fn submit_initial_process_offer(
        &mut self,
        prepared: &SpawnInitialImagePreparedCustodyV1,
        binding: ExecutionCreationBindingV1,
    ) -> Result<EndpointBoundOfferIdentityV1, ExecutionLifecycleProductionErrorV1> {
        if self.poisoned {
            return Err(ExecutionLifecycleProductionErrorV1::Terminal);
        }
        let descriptor = self
            .live_descriptor_v1()
            .ok_or(ExecutionLifecycleProductionErrorV1::DirectoryUnavailable)?;
        if prepared.proc().pid() != binding.target_pid
            || prepared.target_binding() != Some(binding)
            || binding.flags != EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
            || binding.initiator_pid != binding.endpoint_pid
            || binding.initiator_pid != libos_common::spawn_policy::ORCHESTRATOROS_PID
        {
            return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
        }
        let target_address_space_incarnation = prepared
            .target_address_space_incarnation()
            .filter(|value| *value != 0)
            .ok_or(ExecutionLifecycleProductionErrorV1::WrongIdentity)?;
        let operation_sequence = self.next_operation_sequence()?;
        let policy_envelope = build_initial_process_policy_envelope_v1(
            binding,
            descriptor,
            target_address_space_incarnation,
        )?;
        let offer = ExecutionLifecycleOfferSubmitV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            policy_schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            operation_sequence,
            correlation_nonce: binding.registration_nonce,
            endpoint_pid: descriptor.endpoint_pid,
            reserved1: 0,
            binding_generation: descriptor.binding_generation,
            endpoint_role_digest: descriptor.endpoint_role_digest,
            creation_binding: binding,
            policy_envelope,
        };
        abi::execution_lifecycle::validate_execution_lifecycle_offer_submit_v1(&offer)
            .map_err(|_| ExecutionLifecycleProductionErrorV1::WrongIdentity)?;
        syscall_offer_submit_v1(&offer)?;
        Ok(EndpointBoundOfferIdentityV1 {
            creation_binding: binding,
            descriptor,
            target_address_space_incarnation,
        })
    }

    fn enqueue_creator_event(
        &mut self,
        event: ExecutionLifecycleCreatorEventV1,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        self.enqueue_creator_event_with(event, acknowledge_invalidation_event_v1)
    }

    fn enqueue_creator_event_with(
        &mut self,
        event: ExecutionLifecycleCreatorEventV1,
        acknowledge: InvalidationAckV1,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        validate_creator_event_shape_v1(&event)?;
        if self.last_creator_event_sequence != 0
            && self.last_creator_event_sequence.checked_add(1) != Some(event.event_sequence)
        {
            return Err(ExecutionLifecycleProductionErrorV1::InvalidEvent);
        }
        if self.settle_abandoned_event(&event, acknowledge)? {
            self.last_creator_event_sequence = event.event_sequence;
            return Ok(());
        }
        for retained in self.creator_events.iter().flatten() {
            if retained.slot_index == event.slot_index
                && retained.slot_generation == event.slot_generation
            {
                return if *retained == event {
                    Err(ExecutionLifecycleProductionErrorV1::DuplicateEvent)
                } else {
                    Err(ExecutionLifecycleProductionErrorV1::InvalidEvent)
                };
            }
        }
        let slot = self
            .creator_events
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(ExecutionLifecycleProductionErrorV1::EventCapacity)?;
        *slot = Some(event);
        self.last_creator_event_sequence = event.event_sequence;
        Ok(())
    }

    fn drive_creator_events(&mut self) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        self.creator_drain_budget_exhausted = false;
        if self.live_descriptor_v1().is_none() {
            return Ok(());
        }
        for _ in 0..ORCHESTRATOR_EXECUTION_LIFECYCLE_CREATOR_DRAIN_BUDGET_V1 {
            let result = syscall_creator_dequeue_v1();
            self.creator_poll.observe(&result);
            match result {
                Ok(event) => {
                    if let Err(error) = self.enqueue_creator_event(event) {
                        self.creator_poll.error(&error);
                        self.poisoned = true;
                        return Err(error);
                    }
                }
                Err(ExecutionLifecycleProductionErrorV1::KernelRejected(code))
                    if code == abi::errno::EAGAIN as i32 =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        self.creator_drain_budget_exhausted = true;
        Ok(())
    }

    fn holds_creator_event_for(&self, target_pid: u32) -> bool {
        self.creator_events
            .iter()
            .flatten()
            .any(|event| event.target_pid == target_pid)
    }

    /// The client's own need. Until the descriptor entry is live, its SPSC
    /// handoff/ACK peer rings no bit this loop waits on. A drain cut by its
    /// budget has Kernel events whose bit was already consumed. A poisoned
    /// client halts the loop on its next pass.
    fn wake_need_v1(&self) -> super::loop_wake::LoopWakeNeedV1 {
        super::loop_wake::LoopWakeNeedV1::unfinished(
            !self.poisoned
                && (self.live_descriptor_v1().is_none() || self.creator_drain_budget_exhausted),
        )
    }

    fn take_creator_event(&mut self, target_pid: u32) -> Option<ExecutionLifecycleCreatorEventV1> {
        let index = self
            .creator_events
            .iter()
            .position(|entry| entry.is_some_and(|event| event.target_pid == target_pid))?;
        let event = self.creator_events[index].take();
        for cursor in index..self.creator_events.len().saturating_sub(1) {
            self.creator_events[cursor] = self.creator_events[cursor + 1].take();
        }
        self.creator_events[self.creator_events.len() - 1] = None;
        event
    }

    /// Record a start that gave up before its lifecycle slot was settled,
    /// and settle the events already retained for it. A full list keeps the
    /// former behavior for this start: its events stay retained.
    fn abandon_offer(
        &mut self,
        offer: EndpointBoundOfferIdentityV1,
        permit: Option<ExecutionLifecyclePermitSelectorV1>,
        acknowledge: InvalidationAckV1,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        let Some(slot) = self.abandoned.iter_mut().find(|slot| slot.is_none()) else {
            return Ok(());
        };
        *slot = Some(AbandonedOfferV1 { offer, permit });
        let target_pid = offer.creation_binding.target_pid;
        while let Some(event) = self.take_creator_event(target_pid) {
            self.settle_abandoned_event(&event, acknowledge)?;
        }
        Ok(())
    }

    /// `Ok(true)`: the event belonged to an abandoned start and is consumed.
    /// Its permit is only remembered; its invalidation is acknowledged, which
    /// frees the Kernel slot, and ends the record. Nothing else is claimed.
    fn settle_abandoned_event(
        &mut self,
        event: &ExecutionLifecycleCreatorEventV1,
        acknowledge: InvalidationAckV1,
    ) -> Result<bool, ExecutionLifecycleProductionErrorV1> {
        let Some(index) = self.abandoned.iter().position(|entry| {
            entry.is_some_and(|entry| entry.offer.creation_binding.target_pid == event.target_pid)
        }) else {
            return Ok(false);
        };
        let entry = self.abandoned[index].expect("abandoned offer was just found");
        if event.event_kind == ExecutionLifecycleEventKindV1::Permit as u16 {
            let Ok(permit) = decode_permit_event_v1(event, entry.offer) else {
                return Ok(false);
            };
            self.abandoned[index] = Some(AbandonedOfferV1 {
                permit: Some(permit),
                ..entry
            });
            Ok(true)
        } else if event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16 {
            acknowledge(event, entry.offer, entry.permit)?;
            self.abandoned[index] = None;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

fn map_transport_error_v1(
    error: ProducerIsolatedSpscRuntimeErrorV1,
) -> ExecutionLifecycleProductionErrorV1 {
    match error {
        ProducerIsolatedSpscRuntimeErrorV1::FeatureUnavailable
        | ProducerIsolatedSpscRuntimeErrorV1::MissingRecord => {
            ExecutionLifecycleProductionErrorV1::DirectoryUnavailable
        }
        _ => ExecutionLifecycleProductionErrorV1::InvalidTransport,
    }
}

static EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1: Mutex<ExecutionLifecycleProductionClientV1> =
    Mutex::new(ExecutionLifecycleProductionClientV1::new());

pub(super) fn linux_compat_ready_v1() -> Option<(u32, abi::spawn::LinuxCompatReadyV1)> {
    let client = EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock();
    if !client.native_bootstrap_ready_v1() {
        return None;
    }
    let ExecutionLifecycleDirectoryStateV1::EntryLive { handoff } = client.directory else {
        return None;
    };
    let pid = handoff.descriptor.endpoint_pid;
    if kagiroi_rt::linux_forward::bound_pid().ok()? != pid {
        return None;
    }
    Some((
        pid,
        abi::spawn::LinuxCompatReadyV1 {
            binding_generation: handoff.descriptor.binding_generation,
            endpoint_role_digest: handoff.descriptor.endpoint_role_digest,
            handoff_digest: handoff.handoff_digest,
        },
    ))
}

pub(super) fn drive_execution_lifecycle_production_v1()
-> Result<bool, ExecutionLifecycleProductionErrorV1> {
    let _activated_origin_shape = (
        ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1,
        ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_CONSTRUCTOR_COUNT_V1,
        ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCTION_CALLER_COUNT_V1,
        ORCHESTRATOR_EXECUTION_LIFECYCLE_PRODUCT_MESSAGE_CALLER_COUNT_V1,
    );
    let mut client = EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock();
    client.activate_transport_if_needed()?;
    client.drive_descriptor_handoff()?;
    client.watch_home_offer();
    client.drive_home_page_offer();
    client.drive_reserved_bootstrap_admission_v1(|pid| {
        super::bind_spawn_endpoint_authority(pid).map(|_| ())
    })?;
    client.drive_creator_events()?;
    // This is progress, not creation authority. The caller obtains a fresh
    // reserved admission for each request after this mutex has been released.
    Ok(client.native_bootstrap_ready_v1())
}

fn submit_endpoint_bound_offer_v1(
    prepared: &SpawnInitialImagePreparedCustodyV1,
    binding: ExecutionCreationBindingV1,
) -> Result<EndpointBoundOfferIdentityV1, ExecutionLifecycleProductionErrorV1> {
    EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1
        .lock()
        .submit_initial_process_offer(prepared, binding)
}

fn take_creator_event_v1(
    target_pid: u32,
) -> (
    Option<ExecutionLifecycleCreatorEventV1>,
    CreatorPollCountersV1,
) {
    let mut client = EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock();
    let event = client.take_creator_event(target_pid);
    (event, client.creator_poll)
}

/// A start that fails with its lifecycle slot still open hands its later
/// events to the client. Only a refused acknowledgement poisons the client.
fn abandon_endpoint_bound_offer_v1(
    offer: EndpointBoundOfferIdentityV1,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
) {
    let mut client = EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock();
    if client
        .abandon_offer(offer, permit, acknowledge_invalidation_event_v1)
        .is_err()
    {
        client.poisoned = true;
    }
}

fn poison_execution_lifecycle_production_v1() {
    EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock().poisoned = true;
}

fn build_initial_process_policy_envelope_v1(
    binding: ExecutionCreationBindingV1,
    descriptor: ExecutionLifecycleEndpointDescriptorV1,
    target_address_space_incarnation: u64,
) -> Result<ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleProductionErrorV1> {
    if binding.flags != EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
        || target_address_space_incarnation == 0
    {
        return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
    }
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    payload[0..2].copy_from_slice(&EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1.to_le_bytes());
    payload[2..4]
        .copy_from_slice(&EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1.to_le_bytes());
    payload[8..12].copy_from_slice(&binding.target_pid.to_le_bytes());
    payload[12..16].copy_from_slice(&1u32.to_le_bytes());
    payload[16..20].copy_from_slice(&binding.target_pid.to_le_bytes());
    payload[24..32].copy_from_slice(&binding.target_root.to_le_bytes());
    payload[32..40].copy_from_slice(&target_address_space_incarnation.to_le_bytes());
    payload[40..48].copy_from_slice(&binding.target_address_revision.to_le_bytes());
    let mut envelope = ExecutionLifecyclePolicyEnvelopeV1 {
        version: EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
        schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        payload_len: EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload,
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    };
    let context = ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Creator as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: u32::MAX,
        current_pid: binding.initiator_pid,
        target_pid: binding.target_pid,
        creator_pid: binding.initiator_pid,
        endpoint_pid: descriptor.endpoint_pid,
        binding_generation: descriptor.binding_generation,
        transaction_generation: binding.transaction_generation,
        outer_digest: binding.registration_digest,
        secondary_outer_digest: descriptor.endpoint_role_digest,
        ..ExecutionLifecycleDigestContextV1::default()
    };
    envelope.envelope_digest = execution_lifecycle_policy_envelope_digest_v1(&envelope, &context);
    abi::execution_lifecycle::validate_execution_lifecycle_initial_process_policy_envelope_v1(
        &envelope,
    )
    .map_err(|_| ExecutionLifecycleProductionErrorV1::WrongIdentity)?;
    Ok(envelope)
}

fn syscall_offer_submit_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    kagiroi_rt::sys::syscall6(
        abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT,
        offer as *const ExecutionLifecycleOfferSubmitV1 as usize,
        usize::from(EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1),
        0,
        0,
        0,
        0,
    )
    .map(|_| ())
    .map_err(|status| ExecutionLifecycleProductionErrorV1::KernelRejected(status.errno))
}

fn syscall_creator_dequeue_v1()
-> Result<ExecutionLifecycleCreatorEventV1, ExecutionLifecycleProductionErrorV1> {
    let mut event = ExecutionLifecycleCreatorEventV1 {
        version: 0,
        size: 0,
        event_kind: 0,
        operation: 0,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: 0,
        target_pid: 0,
        endpoint_pid: 0,
        creator_pid: 0,
        slot_generation: 0,
        binding_generation: 0,
        creator_delivery_generation: 0,
        event_sequence: 0,
        payload_len: 0,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body: [0; 384],
    };
    kagiroi_rt::sys::syscall6(
        abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE,
        &mut event as *mut ExecutionLifecycleCreatorEventV1 as usize,
        usize::from(EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1),
        0,
        0,
        0,
        0,
    )
    .map_err(|status| ExecutionLifecycleProductionErrorV1::KernelRejected(status.errno))?;
    Ok(event)
}

fn syscall_creator_ack_v1(
    ack: &ExecutionLifecycleCreatorAckV1,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    kagiroi_rt::sys::syscall6(
        abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK,
        ack as *const ExecutionLifecycleCreatorAckV1 as usize,
        usize::from(EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1),
        0,
        0,
        0,
        0,
    )
    .map(|_| ())
    .map_err(|status| ExecutionLifecycleProductionErrorV1::KernelRejected(status.errno))
}

fn validate_creator_event_shape_v1(
    event: &ExecutionLifecycleCreatorEventV1,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    let payload_len = usize::try_from(event.payload_len)
        .map_err(|_| ExecutionLifecycleProductionErrorV1::InvalidEvent)?;
    if event.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || event.size != EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1
        || event.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || event.acceptance_eligible != 0
        || event.release_proof != 0
        || event.reserved0 != [0; 6]
        || event.reserved1 != 0
        || event.reserved2 != [0; 24]
        || event.slot_index as usize >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || !abi::proc::is_dynamic_pid_v1(event.target_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(event.creator_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(event.endpoint_pid)
        || event.target_pid == event.creator_pid
        || event.target_pid == event.endpoint_pid
        || event.creator_pid == event.endpoint_pid
        || event.slot_generation == 0
        || event.binding_generation == 0
        || event.creator_delivery_generation == 0
        || event.event_sequence == 0
        || event.event_digest.is_zero()
        || payload_len > event.body.len()
        || event.body[payload_len..].iter().any(|byte| *byte != 0)
        || !matches!(
            event.event_kind,
            value if value == ExecutionLifecycleEventKindV1::Permit as u16
                || value == ExecutionLifecycleEventKindV1::AdmittedReceipt as u16
                || value == ExecutionLifecycleEventKindV1::Invalidation as u16
        )
    {
        return Err(ExecutionLifecycleProductionErrorV1::InvalidEvent);
    }
    Ok(())
}

fn invalidation_transition_is_valid_v1(transition: u16) -> bool {
    matches!(
        transition,
        value if value == ExecutionLifecycleLastTransitionV1::OfferReserved as u16
            || value == ExecutionLifecycleLastTransitionV1::OfferAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::OfferDelivered as u16
            || value == ExecutionLifecycleLastTransitionV1::PermitAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::PermitDelivered as u16
            || value == ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::AdmittedReceiptDelivered as u16
    )
}

fn invalidation_reason_disposition_is_valid_v1(reason: u16, disposition: u16) -> bool {
    matches!(
        (reason, disposition),
        (
            value,
            disposition_value,
        ) if matches!(
            value,
            value if value == ExecutionLifecycleReasonV1::PolicyRejected as u16
                || value == ExecutionLifecycleReasonV1::EndpointLost as u16
                || value == ExecutionLifecycleReasonV1::CreatorLost as u16
                || value == ExecutionLifecycleReasonV1::RegistryConflict as u16
                || value == ExecutionLifecycleReasonV1::MechanismRejected as u16
                || value == ExecutionLifecycleReasonV1::PayloadInvalid as u16
        ) && disposition_value == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
    ) || matches!(
        (reason, disposition),
        (value, disposition_value)
            if matches!(
                value,
                value if value == ExecutionLifecycleReasonV1::TargetTeardown as u16
                    || value == ExecutionLifecycleReasonV1::TargetAbsent as u16
            ) && disposition_value == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
    ) || (reason == ExecutionLifecycleReasonV1::TargetQuarantined as u16
        && disposition == ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16)
}

fn decode_permit_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    expected: EndpointBoundOfferIdentityV1,
) -> Result<ExecutionLifecyclePermitSelectorV1, ExecutionLifecycleProductionErrorV1> {
    validate_creator_event_shape_v1(event)?;
    if event.event_kind != ExecutionLifecycleEventKindV1::Permit as u16
        || event.payload_len != 128
        || event.target_pid != expected.creation_binding.target_pid
        || event.creator_pid != expected.creation_binding.initiator_pid
        || event.endpoint_pid != expected.descriptor.endpoint_pid
        || event.binding_generation != expected.descriptor.binding_generation
    {
        return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
    }
    let mut bytes = [0u8; 128];
    bytes.copy_from_slice(&event.body[..128]);
    let permit = decode_execution_lifecycle_permit_selector_v1(&bytes);
    abi::execution_lifecycle::validate_execution_lifecycle_permit_selector_v1(&permit)
        .map_err(|_| ExecutionLifecycleProductionErrorV1::InvalidEvent)?;
    if permit.creator_pid != event.creator_pid
        || permit.target_pid != event.target_pid
        || permit.endpoint_pid != event.endpoint_pid
        || u32::from(permit.slot_index) != event.slot_index
        || permit.slot_generation != event.slot_generation
        || permit.binding_generation != event.binding_generation
        || permit.creator_delivery_generation != event.creator_delivery_generation
        || encode_execution_lifecycle_permit_selector_v1(&permit) != bytes
    {
        return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
    }
    Ok(permit)
}

fn decode_permit_event_with_progress_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    expected: EndpointBoundOfferIdentityV1,
    mut observe: impl FnMut(super::gpu_progress::Point),
) -> Result<ExecutionLifecyclePermitSelectorV1, ExecutionLifecycleProductionErrorV1> {
    let result = decode_permit_event_v1(event, expected);
    let status = if result.is_ok() {
        0
    } else if event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16 {
        -abi::errno::EINTR
    } else {
        -abi::errno::EINVAL
    };
    observe(super::gpu_progress::Point::returned(
        abi::gpu_progress::PERMIT,
        u32::from(event.event_kind),
        status,
    ));
    result
}

fn decode_admitted_receipt_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    expected: EndpointBoundOfferIdentityV1,
    permit: ExecutionLifecyclePermitSelectorV1,
) -> Result<ExecutionLifecycleAdmittedReceiptV1, ExecutionLifecycleProductionErrorV1> {
    validate_creator_event_shape_v1(event)?;
    if event.event_kind != ExecutionLifecycleEventKindV1::AdmittedReceipt as u16
        || event.payload_len != u32::from(EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1)
        || event.target_pid != expected.creation_binding.target_pid
        || event.creator_pid != expected.creation_binding.initiator_pid
        || event.endpoint_pid != expected.descriptor.endpoint_pid
        || event.binding_generation != expected.descriptor.binding_generation
    {
        return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
    }
    let mut bytes = [0u8; 256];
    bytes.copy_from_slice(&event.body[..256]);
    let receipt = decode_execution_lifecycle_admitted_receipt_v1(&bytes);
    if receipt.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || receipt.size != EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1
        || receipt.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || receipt.last_complete_transition
            != ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable as u16
        || receipt.acceptance_eligible != 0
        || receipt.release_proof != 0
        || receipt.target_disposition
            != ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16
        || receipt.reason != ExecutionLifecycleReasonV1::None as u16
        || receipt.reserved0 != [0; 2]
        || receipt.permit != permit
        || receipt.target_root != expected.creation_binding.target_root
        || receipt.target_address_revision != expected.creation_binding.target_address_revision
        || receipt.target_address_space_incarnation != expected.target_address_space_incarnation
        || receipt.admitted_mirror_generation == 0
        || receipt.receipt_digest.is_zero()
        || receipt.reserved1 != [0; 48]
        || encode_execution_lifecycle_admitted_receipt_v1(&receipt) != bytes
    {
        return Err(ExecutionLifecycleProductionErrorV1::InvalidReceipt);
    }
    Ok(receipt)
}

fn validate_creator_ack_shape_v1(
    ack: &ExecutionLifecycleCreatorAckV1,
    event: &ExecutionLifecycleCreatorEventV1,
    ack_kind: ExecutionLifecycleCreatorAckKindV1,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    if ack.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || ack.size != EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1
        || ack.ack_kind != ack_kind as u16
        || ack.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || ack.acceptance_eligible != 0
        || ack.release_proof != 0
        || ack.reserved0 != [0; 6]
        || ack.slot_index != event.slot_index
        || ack.target_pid != event.target_pid
        || ack.creator_pid != event.creator_pid
        || ack.endpoint_pid != event.endpoint_pid
        || ack.slot_generation != event.slot_generation
        || ack.binding_generation != event.binding_generation
        || ack.creator_delivery_generation != event.creator_delivery_generation
        || ack.endpoint_delivery_generation == 0
        || ack.creator_event_digest != event.event_digest
        || ack.ack_digest.is_zero()
        || ack.reserved1 != [0; 128]
    {
        return Err(ExecutionLifecycleProductionErrorV1::InvalidEvent);
    }
    Ok(())
}

fn acknowledge_creator_terminal_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    transaction_generation: u64,
    permit_generation: u64,
    endpoint_delivery_generation: u64,
    payload_digest: Digest256,
    ack_kind: ExecutionLifecycleCreatorAckKindV1,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    let mut ack = ExecutionLifecycleCreatorAckV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1,
        ack_kind: ack_kind as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        creator_delivery_generation: event.creator_delivery_generation,
        endpoint_delivery_generation,
        creator_event_digest: event.event_digest,
        ack_digest: Digest256::zero(),
        reserved1: [0; 128],
    };
    let context = ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Creator as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::CreatorAck as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: event.slot_index,
        current_pid: event.creator_pid,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation,
        creator_delivery_generation: event.creator_delivery_generation,
        permit_generation,
        transaction_generation,
        outer_digest: event.event_digest,
        secondary_outer_digest: payload_digest,
        ..ExecutionLifecycleDigestContextV1::default()
    };
    ack.ack_digest = execution_lifecycle_creator_ack_digest_v1(&ack, &context);
    validate_creator_ack_shape_v1(&ack, event, ack_kind)?;
    debug_assert_eq!(
        encode_execution_lifecycle_creator_ack_v1(&ack).len(),
        usize::from(EXECUTION_LIFECYCLE_CREATOR_ACK_SIZE_V1)
    );
    syscall_creator_ack_v1(&ack)
}

fn decode_invalidation_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    expected: EndpointBoundOfferIdentityV1,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
) -> Result<ExecutionLifecycleInvalidationV1, ExecutionLifecycleProductionErrorV1> {
    validate_creator_event_shape_v1(event)?;
    if event.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || event.payload_len != u32::from(EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1)
        || event.target_pid != expected.creation_binding.target_pid
        || event.creator_pid != expected.creation_binding.initiator_pid
        || event.endpoint_pid != expected.descriptor.endpoint_pid
        || event.binding_generation != expected.descriptor.binding_generation
    {
        return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
    }
    let mut bytes = [0u8; 256];
    bytes.copy_from_slice(&event.body[..256]);
    let invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
    let expected_permit_digest = permit.map_or(Digest256::zero(), |permit| permit.permit_digest);
    let expected_offer_digest = permit.map(|permit| permit.offer_digest);
    if invalidation.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || invalidation.size != EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1
        || invalidation.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || !invalidation_transition_is_valid_v1(invalidation.last_complete_transition)
        || invalidation.acceptance_eligible != 0
        || invalidation.release_proof != 0
        || !invalidation_reason_disposition_is_valid_v1(
            invalidation.reason,
            invalidation.target_disposition,
        )
        || invalidation.audience_mask & EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1 == 0
        || invalidation.audience_mask
            & !(EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1)
            != 0
        || invalidation.target_pid != event.target_pid
        || invalidation.creator_pid != event.creator_pid
        || invalidation.endpoint_pid != event.endpoint_pid
        || invalidation.slot_index != event.slot_index
        || invalidation.slot_generation != event.slot_generation
        || invalidation.binding_generation != event.binding_generation
        || invalidation.creator_delivery_generation != event.creator_delivery_generation
        || invalidation.endpoint_delivery_generation == 0
        || invalidation.invalidation_generation == 0
        || invalidation.target_root != expected.creation_binding.target_root
        || invalidation.target_address_revision != expected.creation_binding.target_address_revision
        || invalidation.target_address_space_incarnation
            != expected.target_address_space_incarnation
        || invalidation.offer_digest.is_zero()
        || expected_offer_digest.is_some_and(|digest| invalidation.offer_digest != digest)
        || invalidation.permit_digest != expected_permit_digest
        || invalidation.invalidation_digest.is_zero()
        || invalidation.reserved0 != [0; 64]
        || encode_execution_lifecycle_invalidation_v1(&invalidation) != bytes
    {
        return Err(ExecutionLifecycleProductionErrorV1::InvalidEvent);
    }
    Ok(invalidation)
}

fn acknowledge_invalidation_event_v1(
    event: &ExecutionLifecycleCreatorEventV1,
    expected: EndpointBoundOfferIdentityV1,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
) -> Result<(), ExecutionLifecycleProductionErrorV1> {
    let invalidation = decode_invalidation_event_v1(event, expected, permit)?;
    acknowledge_creator_terminal_event_v1(
        event,
        expected.creation_binding.transaction_generation,
        0,
        invalidation.endpoint_delivery_generation,
        invalidation.invalidation_digest,
        ExecutionLifecycleCreatorAckKindV1::Invalidation,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingEndpointBoundPhaseV1 {
    AwaitPermit,
    AwaitCommit,
    CommitInFlight,
    AwaitReceiverPreparation,
    ReceiverPreparationInFlight,
    AwaitGpuPreparation,
    GpuPreparationInFlight,
    AwaitAdmittedReceipt,
    PublicationUnknown,
    Terminal,
}

impl PendingEndpointBoundPhaseV1 {
    fn enter_once(&mut self, ready: Self, in_flight: Self) -> bool {
        if *self != ready
            || !matches!(
                (ready, in_flight),
                (Self::AwaitCommit, Self::CommitInFlight)
                    | (
                        Self::AwaitReceiverPreparation,
                        Self::ReceiverPreparationInFlight
                    )
                    | (Self::AwaitGpuPreparation, Self::GpuPreparationInFlight)
            )
        {
            return false;
        }
        *self = in_flight;
        true
    }
}

#[must_use = "endpoint-bound spawn custody must reach admitted ACK or fail closed"]
struct PendingEndpointBoundInitialImageV1 {
    seq: u64,
    runtime: RuntimeId,
    flavor: SpawnFlavor,
    audit_meta: Option<SpawnAuditV3Meta>,
    offer: EndpointBoundOfferIdentityV1,
    prepared: Option<SpawnInitialImagePreparedCustodyV1>,
    committed: Option<SpawnInitialImageCommittedCustodyV1>,
    staged_task: Option<sched::StagedTask>,
    qos_receipt: Option<SpawnInitialImageQosReceiptV1>,
    published_stage: Option<sched::StagedTaskPublishedReceiptV1>,
    activation_outcome: Option<kagiroi_rt::initial_image_activation::OutcomeV1>,
    plan: Option<SpawnPlan>,
    permit: Option<ExecutionLifecyclePermitSelectorV1>,
    exact_consumer_binding: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
    mmio_probe: Option<super::endpoint_mmio_probe::Admission>,
    proc_ipc: Option<super::proc_ipc_parent::Admission>,
    prepared_proc_ipc: Option<super::proc_ipc_parent::PreparedLaunch>,
    gpu_probe: Option<super::gpu_endpoint::Admission>,
    gio_load: Option<super::gio_probe::Loaded>,
    gpu_preparation: Option<super::gpu_endpoint::Preparation>,
    gpu_poll_last_ms: Option<u64>,
    deadline_ms: u64,
    /// The Kernel slot of this start has had its last creator event
    /// acknowledged. Until then a failure hands later events to the client.
    lifecycle_settled: bool,
    phase: PendingEndpointBoundPhaseV1,
}

impl PendingEndpointBoundInitialImageV1 {
    fn begin(
        seq: u64,
        runtime: RuntimeId,
        flavor: SpawnFlavor,
        audit_meta: Option<SpawnAuditV3Meta>,
        prepared: SpawnInitialImagePreparedCustodyV1,
        staged_task: sched::StagedTask,
        plan: SpawnPlan,
        binding: ExecutionCreationBindingV1,
        exact_consumer_binding: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
        mmio_probe: Option<super::endpoint_mmio_probe::Admission>,
        proc_ipc: Option<super::proc_ipc_parent::Admission>,
        gpu_probe: Option<super::gpu_endpoint::Admission>,
        gio_load: Option<super::gio_probe::Loaded>,
        large_browser_image: bool,
    ) -> Result<Self, PendingEndpointBoundBeginErrorV1> {
        let offer = match submit_endpoint_bound_offer_v1(&prepared, binding) {
            Ok(offer) => offer,
            Err(error) => {
                return Err(PendingEndpointBoundBeginErrorV1 {
                    error,
                    prepared,
                    staged_task,
                    plan,
                });
            }
        };
        Ok(Self {
            seq,
            runtime,
            flavor,
            audit_meta,
            offer,
            prepared: Some(prepared),
            committed: None,
            staged_task: Some(staged_task),
            qos_receipt: None,
            published_stage: None,
            activation_outcome: None,
            plan: Some(plan),
            permit: None,
            exact_consumer_binding,
            mmio_probe,
            proc_ipc,
            prepared_proc_ipc: None,
            gpu_probe,
            gio_load,
            gpu_preparation: None,
            gpu_poll_last_ms: None,
            deadline_ms: super::authority_now_ms().saturating_add(if large_browser_image {
                120_000
            } else {
                ENDPOINT_BOUND_INITIAL_IMAGE_ABSOLUTE_DEADLINE_MS_V1
            }),
            lifecycle_settled: false,
            phase: PendingEndpointBoundPhaseV1::AwaitPermit,
        })
    }

    fn poll(
        &mut self,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Option<SpawnResponsePacket> {
        if !matches!(
            self.phase,
            PendingEndpointBoundPhaseV1::Terminal | PendingEndpointBoundPhaseV1::PublicationUnknown
        ) && endpoint_bound_initial_image_deadline_expired_v1(
            super::authority_now_ms(),
            self.deadline_ms,
        ) {
            crate::serial::serial_println!(
                "[ORCH][SPAWN] deadline seq={} phase={:?} deadline_ms={} now_ms={}",
                self.seq,
                self.phase,
                self.deadline_ms,
                super::authority_now_ms()
            );
            return Some(self.fail_closed("endpoint_bound_absolute_deadline"));
        }
        match self.phase {
            PendingEndpointBoundPhaseV1::AwaitPermit => self.poll_permit(progress),
            PendingEndpointBoundPhaseV1::AwaitCommit => self.poll_commit(progress),
            PendingEndpointBoundPhaseV1::AwaitReceiverPreparation => {
                self.poll_receiver_preparation(progress)
            }
            PendingEndpointBoundPhaseV1::AwaitGpuPreparation => self.poll_gpu_preparation(progress),
            PendingEndpointBoundPhaseV1::AwaitAdmittedReceipt => self.poll_admitted_receipt(),
            PendingEndpointBoundPhaseV1::CommitInFlight
            | PendingEndpointBoundPhaseV1::ReceiverPreparationInFlight
            | PendingEndpointBoundPhaseV1::GpuPreparationInFlight => {
                Some(self.fail_closed("endpoint_bound_operation_reentry_unknown"))
            }
            PendingEndpointBoundPhaseV1::Terminal
            | PendingEndpointBoundPhaseV1::PublicationUnknown => None,
        }
    }

    /// Read-only need after a pass (see `pending_phase_wake_need_v1`).
    fn wake_need_v1(
        &self,
        client: &ExecutionLifecycleProductionClientV1,
    ) -> super::loop_wake::LoopWakeNeedV1 {
        pending_phase_wake_need_v1(
            self.phase,
            client.holds_creator_event_for(self.offer.creation_binding.target_pid),
            self.deadline_ms,
            self.gpu_probe.as_ref().map(|_| self.gpu_poll_last_ms),
        )
    }

    fn poll_permit(
        &mut self,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Option<SpawnResponsePacket> {
        if let Some(gpu) = self.gpu_probe.as_mut() {
            gpu.observe_permit_wait(self.offer.creation_binding.target_pid, progress);
        }
        let (event, counters) = take_creator_event_v1(self.offer.creation_binding.target_pid);
        if let Some(gpu) = self.gpu_probe.as_ref() {
            let now = super::authority_now_ms();
            if event.is_some()
                || self
                    .gpu_poll_last_ms
                    .is_none_or(|last| now.saturating_sub(last) >= 250)
            {
                self.gpu_poll_last_ms = Some(now);
                super::gpu_progress::emit(
                    gpu.progress_identity(self.offer.creation_binding.target_pid),
                    counters.point(event.as_ref()),
                    progress,
                );
            }
        }
        let event = event?;
        let gpu_identity = self
            .gpu_probe
            .as_ref()
            .map(|gpu| gpu.progress_identity(self.offer.creation_binding.target_pid));
        let decoded = decode_permit_event_with_progress_v1(&event, self.offer, |point| {
            if let Some(id) = gpu_identity {
                super::gpu_progress::emit(id, point, progress);
            }
        });
        if event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16 {
            if acknowledge_invalidation_event_v1(&event, self.offer, None).is_err() {
                poison_execution_lifecycle_production_v1();
                return Some(self.fail_closed("invalid_lifecycle_invalidation_ack"));
            }
            self.lifecycle_settled = true;
            return Some(self.fail_closed("lifecycle_invalidation_before_permit"));
        }
        let permit = match decoded {
            Ok(permit) => permit,
            Err(_) => {
                poison_execution_lifecycle_production_v1();
                return Some(self.fail_closed("invalid_lifecycle_permit"));
            }
        };
        self.permit = Some(permit);
        self.phase = PendingEndpointBoundPhaseV1::AwaitCommit;
        None
    }

    fn poll_commit(
        &mut self,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Option<SpawnResponsePacket> {
        if !self.phase.enter_once(
            PendingEndpointBoundPhaseV1::AwaitCommit,
            PendingEndpointBoundPhaseV1::CommitInFlight,
        ) {
            return Some(self.fail_closed("endpoint_bound_commit_reentry_unknown"));
        }
        let permit = self
            .permit
            .expect("validated permit retained before commit");
        let gpu_identity = self
            .gpu_probe
            .as_ref()
            .map(|gpu| gpu.progress_identity(self.offer.creation_binding.target_pid));
        let prepared = self
            .prepared
            .take()
            .expect("ready commit owns prepared target");
        let plan = self.plan.as_ref().expect("await-permit spawn plan");
        let stage_identity = self
            .staged_task
            .as_ref()
            .expect("await-permit staged task")
            .identity();
        if let Some(id) = gpu_identity {
            super::gpu_progress::emit(
                id,
                super::gpu_progress::Point::enter(abi::gpu_progress::COMMIT, 0),
                progress,
            );
        }
        let committed = match prepared.commit_exact(&plan.plan, stage_identity, Some(permit)) {
            Ok(committed) => committed,
            Err(_) => {
                record_initial_image_unknown_outcome(
                    self.seq,
                    self.offer.creation_binding.target_pid,
                    "endpoint_bound_composite_commit",
                    self.flavor,
                );
                return Some(self.fail_closed("endpoint_bound_composite_commit"));
            }
        };
        if let Some(id) = gpu_identity {
            super::gpu_progress::emit(
                id,
                super::gpu_progress::Point::returned(abi::gpu_progress::COMMIT, 0, 0),
                progress,
            );
        }
        self.committed = Some(committed);
        self.phase = PendingEndpointBoundPhaseV1::AwaitReceiverPreparation;
        None
    }

    fn poll_receiver_preparation(
        &mut self,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Option<SpawnResponsePacket> {
        if !self.phase.enter_once(
            PendingEndpointBoundPhaseV1::AwaitReceiverPreparation,
            PendingEndpointBoundPhaseV1::ReceiverPreparationInFlight,
        ) {
            return Some(self.fail_closed("endpoint_bound_receiver_reentry_unknown"));
        }
        let committed = self
            .committed
            .take()
            .expect("ready receiver owns committed target");
        if let Some(admission) = self.mmio_probe.take() {
            if admission
                .project_before_publish(self.seq, committed.proc())
                .is_err()
            {
                self.committed = Some(committed);
                return Some(self.fail_closed("endpoint_bound_mmio_project"));
            }
        }
        if let Some(admission) = self.proc_ipc.take() {
            match admission.prepare_before_publish(self.seq, committed.proc()) {
                Ok(prepared) => self.prepared_proc_ipc = Some(prepared),
                Err(_) => {
                    self.committed = Some(committed);
                    return Some(self.fail_closed("endpoint_bound_proc_ipc_prepare"));
                }
            }
        }
        if let Some(pages) = self
            .audit_meta
            .as_mut()
            .and_then(|meta| meta.wayland_channel.take())
        {
            if super::wayland_channel::Admission::new(pages)
                .map_before_publish(self.seq, committed.proc())
                .is_err()
            {
                self.committed = Some(committed);
                return Some(self.fail_closed("endpoint_bound_wayland_channel_map"));
            }
        }
        if let Some(admission) = self.gpu_probe.take() {
            let preparation = admission.begin_before_publish(self.seq, committed.proc(), progress);
            self.committed = Some(committed);
            match preparation {
                Ok(preparation) => {
                    self.gpu_preparation = Some(preparation);
                    self.phase = PendingEndpointBoundPhaseV1::AwaitGpuPreparation;
                    return None;
                }
                Err(_) => return Some(self.fail_closed("endpoint_bound_gpu_prepare_begin")),
            }
        }
        self.finish_receiver_preparation(committed)
    }

    fn poll_gpu_preparation(
        &mut self,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Option<SpawnResponsePacket> {
        if !self.phase.enter_once(
            PendingEndpointBoundPhaseV1::AwaitGpuPreparation,
            PendingEndpointBoundPhaseV1::GpuPreparationInFlight,
        ) {
            return Some(self.fail_closed("endpoint_bound_gpu_prepare_reentry_unknown"));
        }
        let result = self
            .gpu_preparation
            .as_mut()
            .expect("GPU prefix owner")
            .poll(
                self.committed
                    .as_ref()
                    .expect("committed GPU target")
                    .proc(),
                progress,
            );
        match result {
            Ok(false) => {
                self.phase = PendingEndpointBoundPhaseV1::AwaitGpuPreparation;
                None
            }
            Ok(true) => {
                self.gpu_preparation.take();
                let committed = self.committed.take().expect("prepared GPU target");
                self.finish_receiver_preparation(committed)
            }
            Err(_) => Some(self.fail_closed("endpoint_bound_gpu_prepare")),
        }
    }

    fn finish_receiver_preparation(
        &mut self,
        committed: SpawnInitialImageCommittedCustodyV1,
    ) -> Option<SpawnResponsePacket> {
        let qos_receipt = match maybe_apply_qos_for_pid(self.flavor, committed.proc().pid()) {
            Ok(receipt) => receipt,
            Err(_) => {
                self.committed = Some(committed);
                return Some(self.fail_closed("endpoint_bound_qos"));
            }
        };
        self.committed = Some(committed);
        self.qos_receipt = Some(qos_receipt);
        self.phase = PendingEndpointBoundPhaseV1::AwaitAdmittedReceipt;
        None
    }

    fn poll_admitted_receipt(&mut self) -> Option<SpawnResponsePacket> {
        let event = take_creator_event_v1(self.offer.creation_binding.target_pid).0?;
        if event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16 {
            if acknowledge_invalidation_event_v1(&event, self.offer, self.permit).is_err() {
                poison_execution_lifecycle_production_v1();
                return Some(self.fail_closed("invalid_lifecycle_invalidation_ack"));
            }
            self.lifecycle_settled = true;
            return Some(self.fail_closed("lifecycle_invalidation_after_permit"));
        }
        let permit = self.permit.expect("await-admitted permit");
        let receipt = match decode_admitted_receipt_event_v1(&event, self.offer, permit) {
            Ok(receipt) => receipt,
            Err(_) => {
                poison_execution_lifecycle_production_v1();
                return Some(self.fail_closed("invalid_admitted_receipt"));
            }
        };
        if acknowledge_creator_terminal_event_v1(
            &event,
            self.offer.creation_binding.transaction_generation,
            permit.permit_generation,
            permit.endpoint_delivery_generation,
            receipt.receipt_digest,
            ExecutionLifecycleCreatorAckKindV1::AdmittedReceipt,
        )
        .is_err()
        {
            poison_execution_lifecycle_production_v1();
            return Some(self.fail_closed("admitted_receipt_ack"));
        }
        self.lifecycle_settled = true;
        Some(self.publish_after_admitted_ack(receipt))
    }

    fn publish_after_admitted_ack(
        &mut self,
        admitted: ExecutionLifecycleAdmittedReceiptV1,
    ) -> SpawnResponsePacket {
        let pid = self.offer.creation_binding.target_pid;
        let plan = self.plan.as_mut().expect("admitted spawn plan");
        if record_spawn_success_authority(self.flavor, pid, plan.plan.namespace_config()).is_err() {
            return self.fail_closed("authority_commit_after_admitted_ack");
        }
        let scheduler_receipt = match self
            .staged_task
            .take()
            .expect("admitted staged task")
            .publish_exact()
        {
            Ok(receipt) => receipt,
            Err(_) => {
                let _ = rollback_spawn_success_authority(self.flavor, pid);
                return self.fail_closed("scheduler_publish_after_admitted_ack");
            }
        };
        let mut committed = self.committed.take().expect("admitted committed owner");
        let qos_receipt = self.qos_receipt.take().expect("admitted qos receipt");
        // Actual ACK is already consumed; real QoS and staged publication are
        // retained here. No hint/periodic handoff substitutes for activation.
        let activation = abi::initial_image_activation::RequestV1 {
            version: abi::initial_image_activation::VERSION,
            bytes: abi::initial_image_activation::REQUEST_BYTES as u16,
            reserved0: 0,
            root: *committed.proc().root_authority(),
            target_pid: pid,
            reserved1: 0,
            transaction_generation: self.offer.creation_binding.transaction_generation,
            mirror_generation: admitted.admitted_mirror_generation,
            target_root: admitted.target_root,
            address_space_incarnation: admitted.target_address_space_incarnation,
            address_revision: admitted.target_address_revision,
        };
        let activation_outcome = if committed
            .publication_inputs_match(&scheduler_receipt, &qos_receipt)
            && committed.proc().pid() == pid
            && activation.valid()
        {
            kagiroi_rt::initial_image_activation::activate_once(&activation)
        } else {
            kagiroi_rt::initial_image_activation::OutcomeV1::InvalidRequest
        };
        let activated = matches!(activation_outcome,
            kagiroi_rt::initial_image_activation::OutcomeV1::Attempted {
                raw_result, receipt: Some(receipt),
            } if raw_result == abi::initial_image_activation::RECEIPT_BYTES as i64
                && receipt.status == 1 && receipt.matches_request(&activation));
        let active_error = if activated {
            committed
                .publish_endpoint_active_retained(&scheduler_receipt, &qos_receipt)
                .err()
        } else {
            None
        };
        let active = activated && active_error.is_none();
        if !active {
            self.committed = Some(committed);
            self.qos_receipt = Some(qos_receipt);
            self.published_stage = Some(scheduler_receipt);
            self.activation_outcome = Some(activation_outcome);
            if let Some(owner) = self.committed.as_mut() {
                let _ = owner.cleanup.request_quarantine_retained();
            }
            self.phase = PendingEndpointBoundPhaseV1::PublicationUnknown;
            // This return has no audit line and its observation reaches only
            // the requester: keep which activation step refused the start.
            crate::serial::serial_println!(
                "[ORCH][SPAWN] seq={} endpoint-bound start failed stage=initial_activation pid={} outcome={:?} active_error={:?} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                self.seq,
                pid,
                activation_outcome,
                active_error
            );
            // No namespace/fresh-claim/exact-consumer rollback until the exact
            // cleanup ledger proves target termination and policy closure.
            let mut packet = build_response_packet(
                self.seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
            packet.diagnostic = Some(alloc::boxed::Box::new(
                SpawnResponseDiagnostic::InitialActivationFailure(activation_failure_draft_v1(
                    self.seq,
                    &activation,
                    activation_outcome,
                    active_error,
                )),
            ));
            return packet;
        }
        if let Some(binding) = self.exact_consumer_binding.take() {
            binding.disarm_after_active_publication();
        }
        let proc_cap = committed.proc().clone();
        if let Some(prepared) = self.prepared_proc_ipc.take() {
            prepared.confirm();
        }
        // Active ledger publication disarmed the cleanup reservation.
        drop(committed);
        record_user_namespaces(self.flavor, &plan.plan);
        if plan.terminalize_fresh_claim_owners_on_success()
            != FreshClaimCustodyTransitionV1::Consumed
        {
            claim_rollback_custody_state_fail_stop();
        }
        log_spawn_audit(SpawnAuditInput {
            seq: self.seq,
            runtime: self.runtime,
            resp_status: SPAWN_RESP_STATUS_OK,
            resp_reason: SPAWN_REASON_NONE,
            resp_caps: plan.cap_count,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor: self.flavor,
            v3_meta: self.audit_meta,
        });
        let mut packet = build_response_packet(
            self.seq,
            SPAWN_RESP_STATUS_OK,
            SPAWN_REASON_NONE,
            proc_cap.pid(),
            plan.cap_count,
        );
        if let Some(load) = self.gio_load.take() {
            packet.diagnostic = load
                .draft(
                    self.seq,
                    proc_cap.pid(),
                    self.offer.creation_binding.transaction_generation,
                    &admitted,
                )
                .map(|v| alloc::boxed::Box::new(SpawnResponseDiagnostic::GioIdentity(v)));
        }
        self.phase = PendingEndpointBoundPhaseV1::Terminal;
        packet
    }

    fn fail_closed(&mut self, stage: &'static str) -> SpawnResponsePacket {
        // The stage is the only thing that tells one failed start from
        // another: the response carries a generic internal error.
        crate::serial::serial_println!(
            "[ORCH][SPAWN] seq={} endpoint-bound start failed stage={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            self.seq,
            stage
        );
        // Nobody polls for this start again. Its permit may still be on the
        // way and the abort below is answered with an invalidation: without
        // an owner those stay retained, and a second one for the same slot
        // stops every later start.
        if !core::mem::replace(&mut self.lifecycle_settled, true) {
            abandon_endpoint_bound_offer_v1(self.offer, self.permit);
        }
        // The child of this start never ran. What the process IPC parent
        // holds for it, its claim on the page or the launch it had already
        // prepared, is given up with it, so that the next request is served.
        self.proc_ipc.take();
        if let Some(prepared) = self.prepared_proc_ipc.take() {
            prepared.cancel();
        }
        self.gpu_preparation.take();
        if let Some(prepared) = self.prepared.take() {
            abort_prepared_initial_image_fail_closed(self.seq, prepared, stage, self.flavor);
        }
        self.committed.take();
        self.qos_receipt.take();
        self.staged_task.take();
        self.exact_consumer_binding.take();
        if let Some(mut plan) = self.plan.take() {
            rollback_plan_claims(self.seq, stage, &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq: self.seq,
                runtime: self.runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: plan.budget.mem_bytes,
                budget_cpu_weight: plan.budget.cpu_weight,
                flavor: self.flavor,
                v3_meta: self.audit_meta,
            });
        }
        self.phase = PendingEndpointBoundPhaseV1::Terminal;
        build_response_packet(
            self.seq,
            SPAWN_RESP_STATUS_ERROR,
            SPAWN_REASON_INTERNAL,
            0,
            0,
        )
    }
}

fn activation_failure_draft_v1(
    seq: u64,
    request: &abi::initial_image_activation::RequestV1,
    outcome: kagiroi_rt::initial_image_activation::OutcomeV1,
    active_error: Option<libos_common::Error>,
) -> abi::initial_image_activation::FailureObservationV1 {
    use abi::initial_image_activation::{
        FAILURE_RAW_UNATTEMPTED, FailureObservationV1, FailureOutcomeV1 as Kind,
        FailurePhaseV1 as Phase,
    };
    use kagiroi_rt::initial_image_activation::OutcomeV1;
    let (outcome, raw_result, receipt) = match outcome {
        OutcomeV1::InvalidRequest => (Kind::InvalidRequest, FAILURE_RAW_UNATTEMPTED, None),
        OutcomeV1::UnsupportedAbi => (Kind::UnsupportedAbi, FAILURE_RAW_UNATTEMPTED, None),
        OutcomeV1::MetadataUnavailable { raw_result } => {
            (Kind::MetadataUnavailable, raw_result, None)
        }
        OutcomeV1::Attempted {
            raw_result,
            receipt,
        } => (
            if receipt.is_some() {
                Kind::AttemptedWithReceipt
            } else {
                Kind::AttemptedWithoutReceipt
            },
            raw_result,
            receipt,
        ),
    };
    FailureObservationV1 {
        outcome,
        request_seq: seq,
        request_trace: 0, // not wire-valid until the real pending owner binds it
        target_pid: request.target_pid,
        phase: if active_error.is_some() {
            Phase::ActiveLedgerRejected
        } else {
            Phase::ActivationIncomplete
        },
        transaction_generation: request.transaction_generation,
        mirror_generation: request.mirror_generation,
        raw_result,
        active_error_kind: match active_error {
            None => 0,
            Some(libos_common::Error::InvalidArgument) => 1,
            Some(libos_common::Error::PermissionDenied) => 2,
            Some(libos_common::Error::NotFound) => 3,
            Some(libos_common::Error::WouldBlock) => 4,
            Some(libos_common::Error::IOError) => 5,
        },
        receipt,
    }
}

pub(super) struct PendingEndpointBoundBeginErrorV1 {
    pub(super) error: ExecutionLifecycleProductionErrorV1,
    pub(super) prepared: SpawnInitialImagePreparedCustodyV1,
    pub(super) staged_task: sched::StagedTask,
    pub(super) plan: SpawnPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingEndpointBoundHandleV1 {
    slot_index: u16,
    generation: core::num::NonZeroU64,
    request_sequence: u64,
}

impl PendingEndpointBoundHandleV1 {
    pub(super) const fn request_sequence(self) -> u64 {
        self.request_sequence
    }
}

struct PendingEndpointBoundSlotV1 {
    generation: u64,
    pending: Option<PendingEndpointBoundInitialImageV1>,
}

impl PendingEndpointBoundSlotV1 {
    const fn new() -> Self {
        Self {
            generation: 0,
            pending: None,
        }
    }
}

struct PendingEndpointBoundManagerV1 {
    slots: [PendingEndpointBoundSlotV1; super::MAX_PENDING_RESPONSES_TOTAL],
}

impl PendingEndpointBoundManagerV1 {
    const fn new() -> Self {
        Self {
            slots: [const { PendingEndpointBoundSlotV1::new() };
                super::MAX_PENDING_RESPONSES_TOTAL],
        }
    }

    fn begin(
        &mut self,
        seq: u64,
        runtime: RuntimeId,
        flavor: SpawnFlavor,
        audit_meta: Option<SpawnAuditV3Meta>,
        prepared: SpawnInitialImagePreparedCustodyV1,
        staged_task: sched::StagedTask,
        plan: SpawnPlan,
        binding: ExecutionCreationBindingV1,
        exact_consumer_binding: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
        mmio_probe: Option<super::endpoint_mmio_probe::Admission>,
        proc_ipc: Option<super::proc_ipc_parent::Admission>,
        gpu_probe: Option<super::gpu_endpoint::Admission>,
        gio_load: Option<super::gio_probe::Loaded>,
        large_browser_image: bool,
    ) -> Result<PendingEndpointBoundHandleV1, PendingEndpointBoundBeginErrorV1> {
        let Some((slot_index, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.pending.is_none())
        else {
            return Err(PendingEndpointBoundBeginErrorV1 {
                error: ExecutionLifecycleProductionErrorV1::PendingCapacity,
                prepared,
                staged_task,
                plan,
            });
        };
        let Some(generation) = slot.generation.checked_add(1).filter(|value| *value != 0) else {
            return Err(PendingEndpointBoundBeginErrorV1 {
                error: ExecutionLifecycleProductionErrorV1::SequenceExhausted,
                prepared,
                staged_task,
                plan,
            });
        };
        let pending = PendingEndpointBoundInitialImageV1::begin(
            seq,
            runtime,
            flavor,
            audit_meta,
            prepared,
            staged_task,
            plan,
            binding,
            exact_consumer_binding,
            mmio_probe,
            proc_ipc,
            gpu_probe,
            gio_load,
            large_browser_image,
        )?;
        slot.generation = generation;
        slot.pending = Some(pending);
        Ok(PendingEndpointBoundHandleV1 {
            slot_index: u16::try_from(slot_index)
                .expect("pending endpoint-bound capacity must fit u16"),
            generation: core::num::NonZeroU64::new(generation).expect("checked nonzero generation"),
            request_sequence: seq,
        })
    }

    fn poll(
        &mut self,
        handle: PendingEndpointBoundHandleV1,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) -> Result<Option<SpawnResponsePacket>, ExecutionLifecycleProductionErrorV1> {
        let slot = self
            .slots
            .get_mut(usize::from(handle.slot_index))
            .ok_or(ExecutionLifecycleProductionErrorV1::WrongIdentity)?;
        if slot.generation != handle.generation.get() {
            return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
        }
        let pending = slot
            .pending
            .as_mut()
            .ok_or(ExecutionLifecycleProductionErrorV1::Terminal)?;
        if pending.seq != handle.request_sequence {
            return Err(ExecutionLifecycleProductionErrorV1::WrongIdentity);
        }
        let Some(packet) = pending.poll(progress) else {
            return Ok(None);
        };
        if pending.phase != PendingEndpointBoundPhaseV1::PublicationUnknown {
            let _terminal = slot
                .pending
                .take()
                .expect("completed pending endpoint-bound owner exists");
        }
        Ok(Some(packet))
    }

    fn take_one_known_closed_publication(&mut self) -> Option<PendingEndpointBoundInitialImageV1> {
        for slot in &mut self.slots {
            let Some(pending) = slot.pending.as_mut() else {
                continue;
            };
            let exact = pending
                .committed
                .as_ref()
                .zip(pending.published_stage.as_ref())
                .zip(pending.qos_receipt.as_ref())
                .is_some_and(|((owner, stage), qos)| owner.publication_inputs_match(stage, qos))
                && pending.activation_outcome.is_some();
            if pending.phase == PendingEndpointBoundPhaseV1::PublicationUnknown
                && exact
                && pending
                    .committed
                    .as_mut()
                    .is_some_and(|owner| owner.cleanup.disarm_after_exact_cleanup())
            {
                return slot.pending.take();
            }
        }
        None
    }
}

pub(super) fn release_one_known_closed_publication_v1() {
    let closed = PENDING_ENDPOINT_BOUND_MANAGER_V1
        .lock()
        .take_one_known_closed_publication();
    if let Some(mut closed) = closed {
        if let Some(prepared) = closed.prepared_proc_ipc.take() {
            prepared.release_after_cleanup();
        }
        closed.activation_outcome.take();
        closed.published_stage.take();
        let pid = closed.offer.creation_binding.target_pid;
        let _ = rollback_spawn_success_authority(closed.flavor, pid);
        if let Some(mut plan) = closed.plan.take() {
            rollback_plan_claims(closed.seq, "known_closed_initial_activation", &mut plan);
        }
        // committed.cleanup is already disarmed with an exact completed epoch.
    }
}

static PENDING_ENDPOINT_BOUND_MANAGER_V1: Mutex<PendingEndpointBoundManagerV1> =
    Mutex::new(PendingEndpointBoundManagerV1::new());

pub(super) fn begin_deferred_endpoint_bound_packet_v1(
    seq: u64,
    runtime: RuntimeId,
    flavor: SpawnFlavor,
    audit_meta: Option<SpawnAuditV3Meta>,
    prepared: SpawnInitialImagePreparedCustodyV1,
    staged_task: sched::StagedTask,
    plan: SpawnPlan,
    binding: ExecutionCreationBindingV1,
    exact_consumer_binding: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
    mmio_probe: Option<super::endpoint_mmio_probe::Admission>,
    proc_ipc: Option<super::proc_ipc_parent::Admission>,
    gpu_probe: Option<super::gpu_endpoint::Admission>,
    gio_load: Option<super::gio_probe::Loaded>,
    large_browser_image: bool,
) -> Result<SpawnResponsePacket, PendingEndpointBoundBeginErrorV1> {
    let handle = PENDING_ENDPOINT_BOUND_MANAGER_V1.lock().begin(
        seq,
        runtime,
        flavor,
        audit_meta,
        prepared,
        staged_task,
        plan,
        binding,
        exact_consumer_binding,
        mmio_probe,
        proc_ipc,
        gpu_probe,
        gio_load,
        large_browser_image,
    )?;
    Ok(SpawnResponsePacket {
        payload: [0; size_of::<abi::spawn::SpawnResponseV2>()],
        owner_flags: abi::spawn::SPAWN_RING_OWNER_UNKNOWN,
        deferred_endpoint_bound: Some(handle),
        diagnostic: None,
    })
}

/// Permit and admitted receipt arrive only as Kernel-published creator
/// events, whose readiness bit wakes the loop; an event already drained into
/// the client is consumed by the next pass. Every other open phase advances
/// in the next poll without any event. The absolute deadline stays a real
/// deadline, and a GPU probe keeps its bounded 250 ms permit-wait observation.
fn pending_phase_wake_need_v1(
    phase: PendingEndpointBoundPhaseV1,
    creator_event_held: bool,
    deadline_ms: u64,
    gpu_permit_poll_last_ms: Option<Option<u64>>,
) -> super::loop_wake::LoopWakeNeedV1 {
    use super::loop_wake::LoopWakeNeedV1 as Need;
    match phase {
        PendingEndpointBoundPhaseV1::AwaitPermit
        | PendingEndpointBoundPhaseV1::AwaitAdmittedReceipt => {
            if creator_event_held {
                return Need::NextTick;
            }
            match (phase, gpu_permit_poll_last_ms) {
                (PendingEndpointBoundPhaseV1::AwaitPermit, Some(last)) => Need::At(deadline_ms)
                    .earliest(Need::At(last.map_or(0, |last| last.saturating_add(250)))),
                _ => Need::At(deadline_ms),
            }
        }
        PendingEndpointBoundPhaseV1::Terminal | PendingEndpointBoundPhaseV1::PublicationUnknown => {
            Need::EventOnly
        }
        PendingEndpointBoundPhaseV1::AwaitCommit
        | PendingEndpointBoundPhaseV1::CommitInFlight
        | PendingEndpointBoundPhaseV1::AwaitReceiverPreparation
        | PendingEndpointBoundPhaseV1::ReceiverPreparationInFlight
        | PendingEndpointBoundPhaseV1::AwaitGpuPreparation
        | PendingEndpointBoundPhaseV1::GpuPreparationInFlight => Need::NextTick,
    }
}

/// True while a program is between its offer and its receipt. A finished or
/// invalidated transaction, which only waits to be cleaned up, does not count.
pub(super) fn creation_in_progress_v1() -> bool {
    PENDING_ENDPOINT_BOUND_MANAGER_V1
        .lock()
        .slots
        .iter()
        .filter_map(|slot| slot.pending.as_ref())
        .any(|pending| {
            !matches!(
                pending.phase,
                PendingEndpointBoundPhaseV1::Terminal
                    | PendingEndpointBoundPhaseV1::PublicationUnknown
            )
        })
}

/// Read-only wake need of the lifecycle client and every endpoint-bound
/// transaction after one pass. Locks in the same order `poll` takes them.
pub(super) fn lifecycle_wake_need_v1() -> super::loop_wake::LoopWakeNeedV1 {
    let pending = PENDING_ENDPOINT_BOUND_MANAGER_V1.lock();
    let client = EXECUTION_LIFECYCLE_PRODUCTION_CLIENT_V1.lock();
    lifecycle_wake_need_from_v1(&client, &pending)
}

fn lifecycle_wake_need_from_v1(
    client: &ExecutionLifecycleProductionClientV1,
    pending: &PendingEndpointBoundManagerV1,
) -> super::loop_wake::LoopWakeNeedV1 {
    pending
        .slots
        .iter()
        .filter_map(|slot| slot.pending.as_ref())
        .fold(client.wake_need_v1(), |need, entry| {
            need.earliest(entry.wake_need_v1(client))
        })
}

pub(super) fn poll_deferred_endpoint_bound_packet_v1(
    handle: PendingEndpointBoundHandleV1,
    progress: &mut super::gpu_progress::Publisher<'_>,
) -> Result<Option<SpawnResponsePacket>, ExecutionLifecycleProductionErrorV1> {
    PENDING_ENDPOINT_BOUND_MANAGER_V1
        .lock()
        .poll(handle, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_binding_v1() -> ExecutionCreationBindingV1 {
        ExecutionCreationBindingV1 {
            version: abi::execution_creation::EXECUTION_CREATION_ABI_VERSION_V1,
            size: abi::execution_creation::EXECUTION_CREATION_BINDING_SIZE_V1,
            flags: EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            transaction_generation: 7,
            target_pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 9,
            initiator_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target_root: 0x4000,
            target_address_revision: 11,
            endpoint_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            endpoint_binding_generation: 13,
            registration_nonce: abi::proof::Correlation128::from_bytes([0x31; 16]),
            registration_digest: Digest256::from_bytes([0x41; 32]),
            ..ExecutionCreationBindingV1::default()
        }
    }

    fn test_descriptor_v1() -> ExecutionLifecycleEndpointDescriptorV1 {
        ExecutionLifecycleEndpointDescriptorV1 {
            version: 1,
            size: 88,
            endpoint_pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 10,
            object_kind:
                abi::protected_endpoint::PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
            binding_generation: 17,
            endpoint_role_digest: Digest256::from_bytes([0x51; 32]),
            binding_digest: Digest256::from_bytes([0x61; 32]),
            ..ExecutionLifecycleEndpointDescriptorV1::default()
        }
    }

    fn test_handoff_v1() -> LifecycleEndpointDescriptorHandoffV1 {
        let mut handoff = LifecycleEndpointDescriptorHandoffV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            request_sender_pid: test_descriptor_v1().endpoint_pid,
            directory_owner_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            handoff_generation: 23,
            directory_generation: 29,
            descriptor: test_descriptor_v1(),
            handoff_digest: Digest256::from_bytes([0x6B; 32]),
            reserved1: [0; 104],
        };
        handoff.handoff_digest =
            abi::execution_lifecycle_digest::execution_lifecycle_descriptor_handoff_digest_v1(
                &handoff,
            );
        handoff
    }

    fn test_transport_context_v1() -> DescriptorTransportContextV1 {
        DescriptorTransportContextV1 {
            local_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            peer_pid: test_descriptor_v1().endpoint_pid,
            endpoint_generation: 29,
            endpoint_digest: test_descriptor_v1().endpoint_role_digest,
        }
    }

    fn test_reserved_bootstrap_lease_v1(holder: u32) -> abi::proc::SpawnEndpointLeaseV1 {
        abi::proc::SpawnEndpointLeaseV1 {
            version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
            size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
            endpoint_pid: holder,
            generation: 7,
            token: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(
                    abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                    holder,
                )
                .0,
                rights: abi::capability::Rights::S.bits(),
                mac: 0xA4_1000_0007, // Test-only mechanism response, never live authority.
            },
        }
    }

    #[test]
    fn native_bootstrap_readiness_requires_live_bound_unpoisoned_client() {
        let mut client = ExecutionLifecycleProductionClientV1::new();
        assert!(!client.native_bootstrap_ready_v1());
        client.reserved_bootstrap_endpoint_bound = true;
        assert!(!client.native_bootstrap_ready_v1());
        client.directory = ExecutionLifecycleDirectoryStateV1::EntryLive {
            handoff: test_handoff_v1(),
        };
        assert!(client.native_bootstrap_ready_v1());
        client.poisoned = true;
        assert!(!client.native_bootstrap_ready_v1());
        client.poisoned = false;
        client.reserved_bootstrap_endpoint_bound = false;
        assert!(!client.native_bootstrap_ready_v1());
    }

    #[test]
    fn reserved_bootstrap_admission_waits_for_consumed_descriptor_ack() {
        let handoff = test_handoff_v1();
        for directory in [
            ExecutionLifecycleDirectoryStateV1::AwaitingHandoff,
            directory_state_after_ack_publish_v1(
                handoff,
                [0; EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1],
            ),
        ] {
            let mut client = ExecutionLifecycleProductionClientV1::new();
            client.directory = directory;
            for _ in 0..3 {
                client
                    .drive_reserved_bootstrap_admission_v1(|_| {
                        panic!("publication without exact consumption cannot bind")
                    })
                    .unwrap();
            }
            assert!(!client.reserved_bootstrap_endpoint_bound);
        }
        for directory in [
            ExecutionLifecycleDirectoryStateV1::BindingBridge,
            ExecutionLifecycleDirectoryStateV1::BridgeBound,
            ExecutionLifecycleDirectoryStateV1::Quarantined,
        ] {
            let mut client = ExecutionLifecycleProductionClientV1::new();
            client.directory = directory;
            assert!(
                client
                    .drive_reserved_bootstrap_admission_v1(|_| panic!("uncertain bridge"))
                    .is_err()
            );
            assert!(client.poisoned);
        }
    }

    #[test]
    fn reserved_bootstrap_admission_binds_existing_owner_once_after_entry_live() {
        use crate::spawn_server::{SpawnEndpointAuthority, bind_spawn_endpoint_authority_in};
        let handoff = test_handoff_v1();
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.directory = ExecutionLifecycleDirectoryStateV1::EntryLive { handoff };
        let mut calls = 0;
        for _ in 0..4 {
            client
                .drive_reserved_bootstrap_admission_v1(|holder| {
                    assert_eq!(holder, libos_common::spawn_policy::ORCHESTRATOROS_PID);
                    assert_ne!(holder, handoff.descriptor.endpoint_pid);
                    calls += 1;
                    bind_spawn_endpoint_authority_in(&authority, holder, |out| {
                        *out = test_reserved_bootstrap_lease_v1(holder);
                        0
                    })
                    .map(|_| ())
                })
                .unwrap();
        }
        assert_eq!(calls, 1, "owner-loop ticks must not rotate the lease");
        let owner = authority.lock();
        let admission = owner
            .bootstrap_initial_image_admission(
                handoff.directory_owner_pid,
                libos_common::spawn_policy::DISPLAYOS_PID,
            )
            .expect("existing reserved Bootstrap chain retains its meaning");
        assert_eq!(admission.endpoint_lease, owner.lease().unwrap());
        assert_eq!(
            admission.expected_reserved_pid,
            libos_common::spawn_policy::DISPLAYOS_PID
        );
        assert!(client.reserved_bootstrap_endpoint_bound);
        assert!(!client.poisoned);
        drop(owner);
        client.directory = ExecutionLifecycleDirectoryStateV1::Quarantined;
        assert!(
            client
                .drive_reserved_bootstrap_admission_v1(|_| panic!("invalidated directory"))
                .is_err()
        );
    }

    #[test]
    fn reserved_bootstrap_admission_rejects_failed_or_malformed_bind_without_retry() {
        use crate::spawn_server::{
            SpawnEndpointAuthority, SpawnRequestBindingError, bind_spawn_endpoint_authority_in,
        };
        for (status, malformed) in [(-1, false), (1, false), (0, true)] {
            let handoff = test_handoff_v1();
            let authority = Mutex::new(SpawnEndpointAuthority::new());
            let mut client = ExecutionLifecycleProductionClientV1::new();
            client.directory = ExecutionLifecycleDirectoryStateV1::EntryLive { handoff };
            let result = client.drive_reserved_bootstrap_admission_v1(|holder| {
                bind_spawn_endpoint_authority_in(&authority, holder, |out| {
                    *out = test_reserved_bootstrap_lease_v1(holder);
                    if malformed {
                        out.endpoint_pid = handoff.descriptor.endpoint_pid;
                    }
                    status
                })
                .map(|_| ())
            });
            assert!(matches!(
                result,
                Err(ExecutionLifecycleProductionErrorV1::ReservedBootstrapEndpointRejected(_))
            ));
            assert!(matches!(
                authority.lock().lease(),
                Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
            ));
            assert!(client.live_descriptor_v1().is_none());
            assert!(!client.reserved_bootstrap_endpoint_bound);
            assert!(
                client
                    .drive_reserved_bootstrap_admission_v1(|_| panic!("retry forbidden"))
                    .is_err()
            );
        }
    }

    #[test]
    fn reserved_bootstrap_admission_unwind_keeps_both_owners_unavailable() {
        use crate::spawn_server::{
            SpawnEndpointAuthority, SpawnRequestBindingError, bind_spawn_endpoint_authority_in,
        };
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.directory = ExecutionLifecycleDirectoryStateV1::EntryLive {
            handoff: test_handoff_v1(),
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = client.drive_reserved_bootstrap_admission_v1(|holder| {
                bind_spawn_endpoint_authority_in(&authority, holder, |_| {
                    panic!("unknown bind effect")
                })
                .map(|_| ())
            });
        }));
        assert!(result.is_err());
        assert!(client.poisoned);
        assert!(!client.reserved_bootstrap_endpoint_bound);
        assert!(matches!(
            authority.lock().lease(),
            Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
        ));
        assert!(
            client
                .drive_reserved_bootstrap_admission_v1(|_| panic!("retry forbidden"))
                .is_err()
        );
    }

    #[test]
    fn bridge_owner_effects_require_exact_transport_context_even_with_rehashed_handoff() {
        let handoff = test_handoff_v1();
        let context = test_transport_context_v1();
        assert!(descriptor_matches_transport_v1(&handoff, context));
        let mut forged = [handoff; 5];
        forged[0].directory_owner_pid = 2;
        forged[1].request_sender_pid += 1;
        forged[1].descriptor.endpoint_pid += 1;
        forged[2].directory_generation += 1;
        forged[3].descriptor.endpoint_role_digest = Digest256::from_bytes([0xEE; 32]);
        forged[4].descriptor.endpoint_pid += 1;
        for mut invalid in forged {
            invalid.handoff_digest =
                abi::execution_lifecycle_digest::execution_lifecycle_descriptor_handoff_digest_v1(
                    &invalid,
                );
            let mut client = ExecutionLifecycleProductionClientV1::new();
            let mut effects = 0;
            assert!(
                client
                    .bind_directory_bridge_before_ack_v1(&invalid, context, |_| {
                        effects += 1;
                        Ok(())
                    })
                    .is_err()
            );
            assert_eq!(effects, 0);
            assert!(client.poisoned);
            assert!(client.live_descriptor_v1().is_none());
        }
    }

    #[test]
    fn bridge_owner_bind_failure_quarantines_without_retry_or_ack() {
        let mut client = ExecutionLifecycleProductionClientV1::new();
        let mut attempted_pid = None;
        let errno = abi::errno::EPERM as i32;
        let result = client.bind_directory_bridge_before_ack_v1(
            &test_handoff_v1(),
            test_transport_context_v1(),
            |pid| {
                attempted_pid = Some(pid);
                Err(errno)
            },
        );
        assert_eq!(attempted_pid, Some(test_descriptor_v1().endpoint_pid));
        assert_eq!(
            result,
            Err(ExecutionLifecycleProductionErrorV1::KernelBridgeRejected(
                errno
            ))
        );
        assert!(matches!(
            client.directory,
            ExecutionLifecycleDirectoryStateV1::Quarantined
        ));
        assert!(client.live_descriptor_v1().is_none());
        assert!(
            client
                .bind_directory_bridge_before_ack_v1(
                    &test_handoff_v1(),
                    test_transport_context_v1(),
                    |_| panic!("retry forbidden"),
                )
                .is_err()
        );
    }

    #[test]
    fn bridge_owner_success_still_requires_ack_publication_and_exact_consumption() {
        let mut client = ExecutionLifecycleProductionClientV1::new();
        let mut bound_pid = None;
        client
            .bind_directory_bridge_before_ack_v1(
                &test_handoff_v1(),
                test_transport_context_v1(),
                |pid| {
                    bound_pid = Some(pid);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(bound_pid, Some(test_descriptor_v1().endpoint_pid));
        assert!(matches!(
            client.directory,
            ExecutionLifecycleDirectoryStateV1::BridgeBound
        ));
        assert_eq!(client.live_descriptor_v1(), None);
    }

    #[test]
    fn bridge_owner_unpublished_effect_state_cannot_reenter_the_driver() {
        for state in [
            ExecutionLifecycleDirectoryStateV1::BindingBridge,
            ExecutionLifecycleDirectoryStateV1::BridgeBound,
        ] {
            let mut client = ExecutionLifecycleProductionClientV1::new();
            client.directory = state;
            assert!(client.drive_descriptor_handoff().is_err());
            assert!(client.poisoned);
            assert!(client.live_descriptor_v1().is_none());
        }
    }

    fn exact_descriptor_ack_facts_v1() -> DescriptorAckCompletionFactsV1 {
        DescriptorAckCompletionFactsV1 {
            endpoint_generation: 29,
            direction: ProducerIsolatedSpscDirectionV1::Response,
            slot_sequence: 1,
            direction_generation: 1,
            control_event_sequence: 1,
            payload_matches: true,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    fn test_creator_event_v1(
        event_sequence: u64,
        slot_index: u32,
    ) -> ExecutionLifecycleCreatorEventV1 {
        ExecutionLifecycleCreatorEventV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_CREATOR_EVENT_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Permit as u16,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index,
            target_pid: test_binding_v1().target_pid,
            endpoint_pid: test_descriptor_v1().endpoint_pid,
            creator_pid: test_binding_v1().initiator_pid,
            slot_generation: u64::from(slot_index) + 1,
            binding_generation: test_descriptor_v1().binding_generation,
            creator_delivery_generation: u64::from(slot_index) + 11,
            event_sequence,
            payload_len: 0,
            reserved1: 0,
            event_digest: Digest256::from_bytes([0x71; 32]),
            reserved2: [0; 24],
            body: [0; 384],
        }
    }

    #[test]
    fn post_permit_ready_steps_consume_each_attempt_once_and_reject_reentry() {
        use PendingEndpointBoundPhaseV1 as P;
        let mut phase = P::AwaitCommit;
        assert!(phase.enter_once(P::AwaitCommit, P::CommitInFlight));
        assert!(!phase.enter_once(P::AwaitCommit, P::CommitInFlight));
        assert!(!phase.enter_once(P::AwaitReceiverPreparation, P::ReceiverPreparationInFlight));
        // Only the production successful commit path can set this ready state.
        phase = P::AwaitReceiverPreparation;
        assert!(phase.enter_once(P::AwaitReceiverPreparation, P::ReceiverPreparationInFlight));
        assert!(!phase.enter_once(P::AwaitReceiverPreparation, P::ReceiverPreparationInFlight));
        for mut phase in [P::AwaitPermit, P::AwaitAdmittedReceipt, P::Terminal] {
            let before = phase;
            assert!(!phase.enter_once(P::AwaitCommit, P::CommitInFlight));
            assert_eq!(phase, before);
        }
        let mut phase = P::AwaitCommit;
        assert!(!phase.enter_once(P::AwaitCommit, P::AwaitAdmittedReceipt));
        assert_eq!(phase, P::AwaitCommit);
    }

    #[test]
    fn creator_poll_observation_is_cumulative_and_first_error_is_sticky() {
        let mut counters = CreatorPollCountersV1::default();
        counters.observe(&Err(ExecutionLifecycleProductionErrorV1::KernelRejected(
            abi::errno::EAGAIN as i32,
        )));
        let event = test_creator_event_v1(1, 3);
        counters.observe(&Ok(event));
        let point = counters.point(Some(&event));
        assert_eq!((point.ordinal, point.completed, point.status), (2, 1, 2));
        counters.observe(&Err(ExecutionLifecycleProductionErrorV1::KernelRejected(
            abi::errno::EPERM as i32,
        )));
        counters.error(&ExecutionLifecycleProductionErrorV1::InvalidEvent);
        assert_eq!(counters.point(None).status, -abi::errno::EPERM);
        counters.calls = u64::MAX;
        counters.empty = u64::MAX;
        counters.observe(&Err(ExecutionLifecycleProductionErrorV1::KernelRejected(
            abi::errno::EAGAIN as i32,
        )));
        let capped = counters.point(None);
        assert_eq!((capped.ordinal, capped.completed), (u32::MAX, u32::MAX));
    }

    #[test]
    fn gpu_permit_progress_zero_requires_validated_permit_not_creator_dequeue() {
        let expected = EndpointBoundOfferIdentityV1 {
            creation_binding: test_binding_v1(),
            descriptor: test_descriptor_v1(),
            target_address_space_incarnation: 17,
        };
        let mut exact = test_creator_event_v1(1, 3);
        let permit = ExecutionLifecyclePermitSelectorV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            slot_index: exact.slot_index as u16,
            creator_pid: exact.creator_pid,
            target_pid: exact.target_pid,
            endpoint_pid: exact.endpoint_pid,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            slot_generation: exact.slot_generation,
            binding_generation: exact.binding_generation,
            endpoint_delivery_generation: 1,
            permit_generation: 2,
            creator_delivery_generation: exact.creator_delivery_generation,
            offer_digest: Digest256::from_bytes([0x81; 32]),
            permit_digest: Digest256::from_bytes([0x82; 32]),
        };
        exact.payload_len = 128;
        exact.body[..128].copy_from_slice(&encode_execution_lifecycle_permit_selector_v1(&permit));
        for mutation in 0..5 {
            let mut event = exact;
            match mutation {
                0 => {}
                1 => event.event_kind = ExecutionLifecycleEventKindV1::Invalidation as u16,
                2 => event.target_pid += 1,
                3 => event.body[0] = 0,
                _ => event.event_kind = ExecutionLifecycleEventKindV1::AdmittedReceipt as u16,
            }
            let mut points = alloc::vec::Vec::new();
            let result = decode_permit_event_with_progress_v1(&event, expected, |p| points.push(p));
            assert_eq!(points.len(), 1);
            assert_eq!(result.is_ok(), mutation == 0);
            assert_eq!(points[0].stage, abi::gpu_progress::PERMIT);
            assert_eq!(points[0].transition, abi::gpu_progress::RETURNED);
            assert_eq!(points[0].ordinal, u32::from(event.event_kind));
            assert_eq!(
                points[0].status,
                match mutation {
                    0 => 0,
                    1 => -abi::errno::EINTR,
                    _ => -abi::errno::EINVAL,
                }
            );
            if mutation == 0 {
                assert_eq!(result.unwrap(), permit);
            }
        }
    }

    #[test]
    fn policy_payload_uses_linux_init_placeholder_and_never_target_pid() {
        let binding = test_binding_v1();
        let descriptor = test_descriptor_v1();
        let envelope =
            build_initial_process_policy_envelope_v1(binding, descriptor, 19).expect("envelope");
        assert_eq!(
            u32::from_le_bytes(envelope.payload[12..16].try_into().expect("parent bytes")),
            1
        );
        assert_ne!(
            u32::from_le_bytes(envelope.payload[12..16].try_into().expect("parent bytes")),
            binding.target_pid
        );
    }

    #[test]
    fn descriptor_ack_copy_alone_stays_pending_and_exact_consumption_is_required() {
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.directory = directory_state_after_ack_publish_v1(
            test_handoff_v1(),
            [0xA5; EXECUTION_LIFECYCLE_DESCRIPTOR_HANDOFF_ACK_BYTES_V1],
        );
        assert!(matches!(
            client.directory,
            ExecutionLifecycleDirectoryStateV1::PendingAckDelivery { .. }
        ));
        assert_eq!(client.live_descriptor_v1(), None);
        assert_eq!(
            descriptor_ack_delivery_decision_v1(29, None),
            DescriptorAckDeliveryDecisionV1::Pending
        );
        assert_eq!(
            descriptor_ack_delivery_decision_v1(29, Some(exact_descriptor_ack_facts_v1())),
            DescriptorAckDeliveryDecisionV1::EntryLive
        );
    }

    #[test]
    fn descriptor_ack_completion_identity_drift_quarantines() {
        let exact = exact_descriptor_ack_facts_v1();
        let invalid = [
            DescriptorAckCompletionFactsV1 {
                endpoint_generation: 30,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                direction: ProducerIsolatedSpscDirectionV1::Request,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                slot_sequence: 0,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                direction_generation: 0,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                control_event_sequence: 0,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                payload_matches: false,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                acceptance_eligible: true,
                ..exact
            },
            DescriptorAckCompletionFactsV1 {
                release_proof: true,
                ..exact
            },
        ];
        for completion in invalid {
            assert_eq!(
                descriptor_ack_delivery_decision_v1(29, Some(completion)),
                DescriptorAckDeliveryDecisionV1::Quarantine
            );
        }
    }

    #[test]
    fn idle_lifecycle_client_waits_only_for_events() {
        use super::super::loop_wake::LoopWakeNeedV1 as Need;
        let pending = PendingEndpointBoundManagerV1::new();
        let mut client = ExecutionLifecycleProductionClientV1::new();
        // Before EntryLive the SPSC handoff peer rings no bit of this loop.
        assert_eq!(
            lifecycle_wake_need_from_v1(&client, &pending),
            Need::NextTick
        );
        client.directory = ExecutionLifecycleDirectoryStateV1::EntryLive {
            handoff: test_handoff_v1(),
        };
        assert_eq!(
            lifecycle_wake_need_from_v1(&client, &pending),
            Need::EventOnly
        );
        client.creator_drain_budget_exhausted = true;
        assert_eq!(
            lifecycle_wake_need_from_v1(&client, &pending),
            Need::NextTick
        );
        client.creator_drain_budget_exhausted = false;
        client.poisoned = true;
        assert_eq!(
            lifecycle_wake_need_from_v1(&client, &pending),
            Need::EventOnly
        );
        client.poisoned = false;
        let target = test_binding_v1().target_pid;
        assert!(!client.holds_creator_event_for(target));
        client
            .enqueue_creator_event(test_creator_event_v1(7, 0))
            .expect("first creator event");
        assert!(client.holds_creator_event_for(target));
        assert!(!client.holds_creator_event_for(target + 1));
    }

    #[test]
    fn endpoint_bound_phases_wake_on_creator_events_or_real_deadlines() {
        use super::super::loop_wake::LoopWakeNeedV1 as Need;
        use PendingEndpointBoundPhaseV1 as P;
        for phase in [P::AwaitPermit, P::AwaitAdmittedReceipt] {
            assert_eq!(
                pending_phase_wake_need_v1(phase, false, 30_000, None),
                Need::At(30_000)
            );
            assert_eq!(
                pending_phase_wake_need_v1(phase, true, 30_000, None),
                Need::NextTick
            );
        }
        assert_eq!(
            pending_phase_wake_need_v1(P::AwaitPermit, false, 30_000, Some(Some(1_000))),
            Need::At(1_250)
        );
        assert_eq!(
            pending_phase_wake_need_v1(P::AwaitPermit, false, 30_000, Some(None)),
            Need::At(0)
        );
        assert_eq!(
            pending_phase_wake_need_v1(P::AwaitAdmittedReceipt, false, 30_000, Some(Some(1_000))),
            Need::At(30_000)
        );
        for phase in [
            P::AwaitCommit,
            P::CommitInFlight,
            P::AwaitReceiverPreparation,
            P::ReceiverPreparationInFlight,
            P::AwaitGpuPreparation,
            P::GpuPreparationInFlight,
        ] {
            assert_eq!(
                pending_phase_wake_need_v1(phase, false, 30_000, None),
                Need::NextTick
            );
        }
        for phase in [P::Terminal, P::PublicationUnknown] {
            assert_eq!(
                pending_phase_wake_need_v1(phase, true, 30_000, None),
                Need::EventOnly
            );
        }
    }

    fn test_abandoned_offer_v1() -> EndpointBoundOfferIdentityV1 {
        EndpointBoundOfferIdentityV1 {
            creation_binding: test_binding_v1(),
            descriptor: test_descriptor_v1(),
            target_address_space_incarnation: 17,
        }
    }

    fn test_permit_event_v1(
        event_sequence: u64,
        slot_index: u32,
    ) -> (
        ExecutionLifecycleCreatorEventV1,
        ExecutionLifecyclePermitSelectorV1,
    ) {
        let mut event = test_creator_event_v1(event_sequence, slot_index);
        let permit = ExecutionLifecyclePermitSelectorV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            slot_index: event.slot_index as u16,
            creator_pid: event.creator_pid,
            target_pid: event.target_pid,
            endpoint_pid: event.endpoint_pid,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: 1,
            permit_generation: 2,
            creator_delivery_generation: event.creator_delivery_generation,
            offer_digest: Digest256::from_bytes([0x81; 32]),
            permit_digest: Digest256::from_bytes([0x82; 32]),
        };
        event.payload_len = 128;
        event.body[..128].copy_from_slice(&encode_execution_lifecycle_permit_selector_v1(&permit));
        (event, permit)
    }

    fn test_invalidation_event_v1(
        event_sequence: u64,
        slot_index: u32,
    ) -> ExecutionLifecycleCreatorEventV1 {
        let mut event = test_creator_event_v1(event_sequence, slot_index);
        event.event_kind = ExecutionLifecycleEventKindV1::Invalidation as u16;
        event
    }

    fn acknowledged_v1(
        _event: &ExecutionLifecycleCreatorEventV1,
        _offer: EndpointBoundOfferIdentityV1,
        _permit: Option<ExecutionLifecyclePermitSelectorV1>,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        Ok(())
    }

    fn acknowledged_with_permit_v1(
        _event: &ExecutionLifecycleCreatorEventV1,
        _offer: EndpointBoundOfferIdentityV1,
        permit: Option<ExecutionLifecyclePermitSelectorV1>,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        permit
            .map(|_| ())
            .ok_or(ExecutionLifecycleProductionErrorV1::InvalidEvent)
    }

    fn refused_ack_v1(
        _event: &ExecutionLifecycleCreatorEventV1,
        _offer: EndpointBoundOfferIdentityV1,
        _permit: Option<ExecutionLifecyclePermitSelectorV1>,
    ) -> Result<(), ExecutionLifecycleProductionErrorV1> {
        Err(ExecutionLifecycleProductionErrorV1::KernelRejected(1))
    }

    #[test]
    fn a_start_that_gave_up_does_not_leave_its_later_events_retained() {
        // Without an owner, the late permit stayed in the mailbox and the
        // invalidation for the same slot was then an invalid duplicate.
        let offer = test_abandoned_offer_v1();
        let target = offer.creation_binding.target_pid;
        let mut retained = ExecutionLifecycleProductionClientV1::new();
        let (permit_event, _) = test_permit_event_v1(7, 3);
        retained.enqueue_creator_event(permit_event).unwrap();
        assert_eq!(
            retained.enqueue_creator_event(test_invalidation_event_v1(8, 3)),
            Err(ExecutionLifecycleProductionErrorV1::InvalidEvent)
        );

        // The permit arrives after the start gave up, then the invalidation.
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.abandon_offer(offer, None, acknowledged_v1).unwrap();
        let (permit_event, permit) = test_permit_event_v1(7, 3);
        client
            .enqueue_creator_event_with(permit_event, refused_ack_v1)
            .expect("a permit is remembered, never acknowledged");
        assert!(!client.holds_creator_event_for(target));
        assert_eq!(
            client.abandoned[0],
            Some(AbandonedOfferV1 {
                offer,
                permit: Some(permit)
            })
        );
        client
            .enqueue_creator_event_with(
                test_invalidation_event_v1(8, 3),
                acknowledged_with_permit_v1,
            )
            .expect("the invalidation is acknowledged with the remembered permit");
        assert!(!client.holds_creator_event_for(target));
        assert!(client.abandoned.iter().all(Option::is_none));
        assert_eq!(client.last_creator_event_sequence, 8);

        // The permit was already retained when the start gave up.
        let mut client = ExecutionLifecycleProductionClientV1::new();
        let (permit_event, permit) = test_permit_event_v1(7, 3);
        client.enqueue_creator_event(permit_event).unwrap();
        client.abandon_offer(offer, None, refused_ack_v1).unwrap();
        assert!(!client.holds_creator_event_for(target));
        assert_eq!(
            client.abandoned[0].and_then(|entry| entry.permit),
            Some(permit)
        );
        client
            .enqueue_creator_event_with(
                test_invalidation_event_v1(8, 3),
                acknowledged_with_permit_v1,
            )
            .unwrap();
        assert!(client.abandoned.iter().all(Option::is_none));
    }

    #[test]
    fn only_a_refused_acknowledgement_fails_an_abandoned_start_closed() {
        let offer = test_abandoned_offer_v1();
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.abandon_offer(offer, None, acknowledged_v1).unwrap();
        assert_eq!(
            client.enqueue_creator_event_with(test_invalidation_event_v1(7, 3), refused_ack_v1),
            Err(ExecutionLifecycleProductionErrorV1::KernelRejected(1))
        );
        assert!(client.abandoned[0].is_some());

        // Events of other starts, and kinds an abandoned start cannot settle,
        // are retained as before.
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client.abandon_offer(offer, None, acknowledged_v1).unwrap();
        let mut other = test_creator_event_v1(7, 4);
        other.target_pid += 2;
        client
            .enqueue_creator_event_with(other, refused_ack_v1)
            .unwrap();
        assert!(client.holds_creator_event_for(other.target_pid));
        let mut receipt = test_creator_event_v1(8, 3);
        receipt.event_kind = ExecutionLifecycleEventKindV1::AdmittedReceipt as u16;
        client
            .enqueue_creator_event_with(receipt, refused_ack_v1)
            .unwrap();
        assert!(client.holds_creator_event_for(offer.creation_binding.target_pid));
    }

    #[test]
    fn creator_event_sequence_gap_is_rejected() {
        let mut client = ExecutionLifecycleProductionClientV1::new();
        client
            .enqueue_creator_event(test_creator_event_v1(7, 0))
            .expect("first observation establishes the exact sequence");
        assert_eq!(
            client.enqueue_creator_event(test_creator_event_v1(9, 1)),
            Err(ExecutionLifecycleProductionErrorV1::InvalidEvent)
        );
        client
            .enqueue_creator_event(test_creator_event_v1(8, 1))
            .expect("the exact successor remains admissible");
    }

    #[test]
    fn invalidation_reason_and_disposition_pairs_are_closed() {
        assert!(invalidation_reason_disposition_is_valid_v1(
            ExecutionLifecycleReasonV1::EndpointLost as u16,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        ));
        assert!(invalidation_reason_disposition_is_valid_v1(
            ExecutionLifecycleReasonV1::TargetAbsent as u16,
            ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16,
        ));
        assert!(invalidation_reason_disposition_is_valid_v1(
            ExecutionLifecycleReasonV1::TargetQuarantined as u16,
            ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16,
        ));
        assert!(!invalidation_reason_disposition_is_valid_v1(
            ExecutionLifecycleReasonV1::WrongDigest as u16,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        ));
        assert!(!invalidation_reason_disposition_is_valid_v1(
            ExecutionLifecycleReasonV1::TargetAbsent as u16,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        ));
    }

    #[test]
    fn invalidation_rejects_unknown_audience_and_wrong_same_run_identity() {
        let binding = test_binding_v1();
        let descriptor = test_descriptor_v1();
        let expected = EndpointBoundOfferIdentityV1 {
            creation_binding: binding,
            descriptor,
            target_address_space_incarnation: 19,
        };
        let mut invalidation = ExecutionLifecycleInvalidationV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            last_complete_transition: ExecutionLifecycleLastTransitionV1::OfferAvailable as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
            reason: ExecutionLifecycleReasonV1::EndpointLost as u16,
            audience_mask: EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            slot_index: 3,
            target_pid: binding.target_pid,
            creator_pid: binding.initiator_pid,
            endpoint_pid: descriptor.endpoint_pid,
            slot_generation: 5,
            binding_generation: descriptor.binding_generation,
            endpoint_delivery_generation: 7,
            creator_delivery_generation: 9,
            invalidation_generation: 11,
            target_root: binding.target_root,
            target_address_revision: binding.target_address_revision,
            offer_digest: Digest256::from_bytes([0x81; 32]),
            permit_digest: Digest256::zero(),
            invalidation_digest: Digest256::from_bytes([0x91; 32]),
            target_address_space_incarnation: 19,
            reserved0: [0; 64],
        };
        let mut event = test_creator_event_v1(13, invalidation.slot_index);
        event.event_kind = ExecutionLifecycleEventKindV1::Invalidation as u16;
        event.slot_generation = invalidation.slot_generation;
        event.creator_delivery_generation = invalidation.creator_delivery_generation;
        event.payload_len = u32::from(EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1);
        event.body[..256]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        assert_eq!(
            decode_invalidation_event_v1(&event, expected, None),
            Ok(invalidation)
        );

        invalidation.audience_mask |= 1 << 15;
        event.body[..256]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        assert_eq!(
            decode_invalidation_event_v1(&event, expected, None),
            Err(ExecutionLifecycleProductionErrorV1::InvalidEvent)
        );

        invalidation.audience_mask = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        invalidation.target_address_space_incarnation = 20;
        event.body[..256]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        assert_eq!(
            decode_invalidation_event_v1(&event, expected, None),
            Err(ExecutionLifecycleProductionErrorV1::InvalidEvent)
        );
    }

    #[test]
    fn deferred_packet_handle_remains_compact_and_generation_tagged() {
        assert!(size_of::<PendingEndpointBoundHandleV1>() <= 3 * size_of::<u64>());
        assert!(
            size_of::<SpawnResponsePacket>()
                <= size_of::<abi::spawn::SpawnResponseV2>() + 5 * size_of::<u64>()
        );
        static TEST_MANAGER: Mutex<PendingEndpointBoundManagerV1> =
            Mutex::new(PendingEndpointBoundManagerV1::new());
        let mut manager = TEST_MANAGER.lock();
        manager.slots[0].generation = 7;
        assert!(matches!(
            manager.poll(
                PendingEndpointBoundHandleV1 {
                    slot_index: 0,
                    generation: core::num::NonZeroU64::new(6).unwrap(),
                    request_sequence: 9,
                },
                &mut |_| super::super::gpu_progress::Publication::Published(
                    super::super::gpu_progress::Notification::NotRequested
                )
            ),
            Err(ExecutionLifecycleProductionErrorV1::WrongIdentity)
        ));
        manager.slots[0].generation = 0;
    }

    #[test]
    fn endpoint_bound_deadline_is_absolute_and_bounded() {
        let started = 41u64;
        let deadline = started.saturating_add(ENDPOINT_BOUND_INITIAL_IMAGE_ABSOLUTE_DEADLINE_MS_V1);
        assert!(started < deadline);
        assert!(deadline - started <= 30_000);
        assert!(!endpoint_bound_initial_image_deadline_expired_v1(
            deadline - 1,
            deadline,
        ));
        assert!(endpoint_bound_initial_image_deadline_expired_v1(
            deadline, deadline,
        ));
    }
}
