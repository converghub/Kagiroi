//! LinuxCompat-owned sender half of lifecycle endpoint descriptor admission.
//!
//! This module is deliberately private. It keeps the BIND S-token in a
//! non-Copy owner, exports only a token-free descriptor to its bounded sender
//! FSM, and connects one production transport through exact handoff/ACK
//! completion.

use crate::api::errno_translate;
use crate::arch::kagiroi_exo_syscall6;
use crate::clone_offer::{
    LinuxCompatParsedThreadCloneInvalidationV1, LinuxCompatParsedThreadCloneOfferV1,
    LinuxCompatThreadCloneOfferErrorV1, LinuxCompatThreadCloneRejectReasonV1,
    build_thread_clone_invalidation_ack_v1, build_thread_clone_permit_decision_v1,
    build_thread_clone_reject_decision_v1, parse_thread_clone_invalidation_event_v1,
    parse_thread_clone_offer_event_v1, validate_thread_clone_admitted_receipt_v1,
};
use crate::clone_plan::{
    LinuxCloneErrnoV1, LinuxCloneParentFactsV1, LinuxClonePlanErrorV1, plan_linux_clone_v1,
};
use crate::{Error, Result as LinuxCompatResult};
use abi::capability::{PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, ResId, Rights};
use abi::execution_creation::{ExecutionCreationBindingV1, validate_execution_creation_binding_v1};
use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1, EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
    EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1, EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1,
    EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1, EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1,
    EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1, EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
    EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1,
    ExecutionLifecycleAdmittedReceiptV1, ExecutionLifecycleDecisionKindV1,
    ExecutionLifecycleDigestContextV1, ExecutionLifecycleDigestLaneV1,
    ExecutionLifecycleDigestRecordKindV1, ExecutionLifecycleEndpointBindRequestV1,
    ExecutionLifecycleEndpointBindResultV1, ExecutionLifecycleEndpointDecisionV1,
    ExecutionLifecycleEndpointDescriptorV1, ExecutionLifecycleEndpointEventV1,
    ExecutionLifecycleEventKindV1, ExecutionLifecycleInvalidationV1,
    ExecutionLifecycleLastTransitionV1, ExecutionLifecycleMechanismPlanEnvelopeV1,
    ExecutionLifecycleMechanismReceiptV1, ExecutionLifecycleObservedClosedPhaseV1,
    ExecutionLifecycleOfferSubmitV1, ExecutionLifecycleOperationV1,
    ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1, LifecycleEndpointDescriptorHandoffAckV1,
    LifecycleEndpointDescriptorHandoffV1,
};
use abi::execution_lifecycle_clone::ExecutionCloneAddressSpaceModeV1;
#[cfg(test)]
use abi::execution_lifecycle_digest::encode_execution_lifecycle_digest_context_v1;
use abi::execution_lifecycle_digest::{
    decode_execution_lifecycle_admitted_receipt_v1,
    decode_execution_lifecycle_endpoint_descriptor_v1 as canonical_decode_descriptor_v1,
    decode_execution_lifecycle_invalidation_v1,
    decode_lifecycle_endpoint_descriptor_handoff_ack_v1 as canonical_decode_handoff_ack_v1,
    decode_lifecycle_endpoint_descriptor_handoff_v1 as canonical_decode_handoff_v1,
    encode_execution_lifecycle_endpoint_descriptor_v1 as canonical_encode_descriptor_v1,
    encode_execution_lifecycle_invalidation_v1, encode_execution_lifecycle_mechanism_receipt_v1,
    encode_execution_lifecycle_offer_submit_v1,
    encode_lifecycle_endpoint_descriptor_handoff_ack_v1 as canonical_encode_handoff_ack_v1,
    encode_lifecycle_endpoint_descriptor_handoff_v1 as canonical_encode_handoff_v1,
    execution_lifecycle_descriptor_handoff_ack_digest_v1 as canonical_handoff_ack_digest_v1,
    execution_lifecycle_descriptor_handoff_digest_v1 as canonical_handoff_digest_v1,
    execution_lifecycle_endpoint_decision_digest_v1,
    execution_lifecycle_mechanism_plan_envelope_digest_v1,
    execution_lifecycle_policy_envelope_digest_v1,
    validate_execution_lifecycle_endpoint_descriptor_v1 as canonical_validate_descriptor_v1,
    validate_lifecycle_endpoint_descriptor_handoff_ack_v1 as canonical_validate_handoff_ack_v1,
    validate_lifecycle_endpoint_descriptor_handoff_v1 as canonical_validate_handoff_v1,
};
use abi::proc::{exact_pid_identity_is_valid_v1, is_dynamic_pid_v1, pid_slot_v1};
use abi::proof::{Correlation128, Digest256};
use abi::protected_endpoint::PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1;
use abi::protected_endpoint::ProducerIsolatedSpscDirectionV1;
use libos_common::producer_isolated_spsc::{
    LifecycleServiceAdmissionOutboundCompletionV1, LifecycleServiceAdmissionRuntimeV1,
    ProducerIsolatedSpscRuntimeErrorV1, activate_current_lifecycle_service_admission_v1,
};
use spin::MutexGuard;

use super::{
    LinuxCloneKernelOutcomeV1, LinuxCloneKernelResultV1, LinuxExecutionDomainIdentityV1,
    LinuxForkChildAddressSpaceV1, LinuxForkChildCompletionV1, LinuxForkChildLiveOwnedPendingAckV1,
    LinuxForkChildMechanismReceiptV1, LinuxForkChildRegistrationPolicyV1,
    LinuxForkChildRegistrationPreSubmitV1, LinuxInitialLiveOwnedPendingAckV1,
    LinuxInitialProcessMechanismReceiptV1, LinuxInitialProcessRegistrationCommitV1,
    LinuxInitialProcessRegistrationPolicyV1, LinuxLifecyclePlanAckIdentityV1,
    LinuxProcessGroupRecordV1, LinuxProcessLifecycleErrorV1, LinuxProcessLifecycleRegistryInnerV1,
    LinuxProcessLifecycleRegistryV1, LinuxProcessLifecycleStateV1, LinuxProcessLiveIdentityV1,
    LinuxProcessRegistrationSubmittedV1, LinuxThreadCloneCompletionV1, LinuxThreadLiveIdentityV1,
    LinuxThreadLiveOwnedPendingAckV1, LinuxThreadMechanismReceiptV1, LinuxThreadRecordV1,
    LinuxThreadRegistrationPreSubmitV1, LinuxVforkCompositeFenceV1,
};

const LINUX_COMPAT_LIFECYCLE_BIND_FACADE_PRODUCTION_CALLER_COUNT_V1: usize = 1;
const LINUX_COMPAT_DESCRIPTOR_HANDOFF_FACADE_PRODUCTION_CALLER_COUNT_V1: usize = 1;
const LINUX_COMPAT_DESCRIPTOR_HANDOFF_ALTERNATE_TRANSPORT_COUNT_V1: usize = 0;
const LINUX_COMPAT_PROCESS_LIFECYCLE_SERVER_FACADE_PRODUCTION_CALLER_COUNT_V1: usize = 1;
const LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_PRODUCTION_CALLER_COUNT_V1: usize = 1;
const LINUX_COMPAT_PROCESS_LIFECYCLE_ALTERNATE_TRANSPORT_COUNT_V1: usize = 0;
const LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1: usize = 8;

const DESCRIPTOR_SIZE_V1: usize = EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1 as usize;
const HANDOFF_SIZE_V1: usize = EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1 as usize;
const HANDOFF_ACK_SIZE_V1: usize =
    EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1 as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCompatDescriptorHandoffErrorV1 {
    InvalidBindRequest,
    InvalidBindResult,
    InvalidDescriptor,
    InvalidDirectorySelector,
    InvalidHandoff,
    InvalidAck,
    WrongState,
    SequenceExhausted,
    DuplicateOrReplay,
    SameGenerationDifferentBytes,
    StaleGeneration,
    TransportUnavailable,
    KernelRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCompatDescriptorHandoffStateV1 {
    DescriptorLocal,
    RequestSubmitted,
    AckDelivering,
    HandoffComplete,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxCompatDirectorySelectorV1 {
    directory_owner_pid: u32,
    directory_generation: u64,
}

impl LinuxCompatDirectorySelectorV1 {
    fn new(directory_owner_pid: u32, directory_generation: u64) -> Option<Self> {
        (exact_pid_identity_is_valid_v1(directory_owner_pid) && directory_generation != 0)
            .then_some(Self {
                directory_owner_pid,
                directory_generation,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxCompatExecutionLifecycleLaunchCustodyV1 {
    endpoint_role_digest: Digest256,
    directory: LinuxCompatDirectorySelectorV1,
}

impl LinuxCompatExecutionLifecycleLaunchCustodyV1 {
    fn from_verified_transport(transport: &LifecycleServiceAdmissionRuntimeV1) -> Option<Self> {
        Some(Self {
            endpoint_role_digest: (!transport.endpoint_digest().is_zero())
                .then_some(transport.endpoint_digest())?,
            directory: LinuxCompatDirectorySelectorV1::new(
                transport.peer_pid(),
                transport.endpoint_generation(),
            )?,
        })
    }
}

/// The only owner retaining the S-only BIND token on the LinuxCompat side.
/// It has no token accessor and is intentionally non-Copy.
struct LinuxCompatExecutionLifecycleBindingOwnerV1 {
    bind_result: ExecutionLifecycleEndpointBindResultV1,
    descriptor: ExecutionLifecycleEndpointDescriptorV1,
}

impl LinuxCompatExecutionLifecycleBindingOwnerV1 {
    fn descriptor(&self) -> ExecutionLifecycleEndpointDescriptorV1 {
        self.descriptor
    }

    fn acceptance_eligible(&self) -> bool {
        false
    }

    fn release_proof(&self) -> bool {
        false
    }
}

/// Private validator for the one production BIND result.
fn accept_execution_lifecycle_bind_result_v1(
    request: ExecutionLifecycleEndpointBindRequestV1,
    result: ExecutionLifecycleEndpointBindResultV1,
) -> Result<LinuxCompatExecutionLifecycleBindingOwnerV1, LinuxCompatDescriptorHandoffErrorV1> {
    validate_bind_request_v1(&request)?;
    validate_bind_result_v1(&request, &result)?;
    let descriptor = ExecutionLifecycleEndpointDescriptorV1 {
        version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        endpoint_pid: result.endpoint_pid,
        object_kind: result.object_kind,
        reserved1: [0; 2],
        binding_generation: result.binding_generation,
        endpoint_role_digest: request.endpoint_role_digest,
        binding_digest: result.binding_digest,
    };
    validate_descriptor_v1(&descriptor)?;
    Ok(LinuxCompatExecutionLifecycleBindingOwnerV1 {
        bind_result: result,
        descriptor,
    })
}

fn validate_bind_request_v1(
    request: &ExecutionLifecycleEndpointBindRequestV1,
) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
    if request.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || request.size != EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1
        || request.acceptance_eligible != 0
        || request.release_proof != 0
        || request.reserved0 != [0; 2]
        || request.endpoint_role_digest.is_zero()
    {
        return Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindRequest);
    }
    Ok(())
}

fn validate_bind_result_v1(
    request: &ExecutionLifecycleEndpointBindRequestV1,
    result: &ExecutionLifecycleEndpointBindResultV1,
) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
    let resource = ResId::new(result.token.res_id);
    if result.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || result.size != EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1
        || result.acceptance_eligible != 0
        || result.release_proof != 0
        || result.reserved0 != [0; 2]
        || !exact_pid_identity_is_valid_v1(result.endpoint_pid)
        || result.object_kind != PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1
        || result.reserved1 != [0; 2]
        || result.binding_generation == 0
        || resource.ty() != PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        || resource.payload() == 0
        || result.token.rights != Rights::S.bits()
        || result.token.mac == 0
        || request.endpoint_role_digest.is_zero()
        || result.binding_digest.is_zero()
    {
        return Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindResult);
    }
    Ok(())
}

fn validate_descriptor_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
    canonical_validate_descriptor_v1(descriptor)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidDescriptor)
}

#[derive(Clone, Copy)]
struct LinuxCompatDescriptorReplayEntryV1 {
    request: LifecycleEndpointDescriptorHandoffV1,
    ack: Option<LifecycleEndpointDescriptorHandoffAckV1>,
}

#[derive(Clone, Copy)]
struct LinuxCompatDescriptorHandoffTombstoneV1 {
    request: LifecycleEndpointDescriptorHandoffV1,
    ack: Option<LifecycleEndpointDescriptorHandoffAckV1>,
}

struct LinuxCompatDescriptorHandoffSenderV1 {
    state: LinuxCompatDescriptorHandoffStateV1,
    generation: u64,
    retained: Option<LinuxCompatDescriptorReplayEntryV1>,
    tombstone: Option<LinuxCompatDescriptorHandoffTombstoneV1>,
}

impl LinuxCompatDescriptorHandoffSenderV1 {
    const fn new() -> Self {
        Self {
            state: LinuxCompatDescriptorHandoffStateV1::DescriptorLocal,
            generation: 0,
            retained: None,
            tombstone: None,
        }
    }

    fn begin_handoff<'a>(
        &'a mut self,
        binding_owner: &'a LinuxCompatExecutionLifecycleBindingOwnerV1,
        selector: LinuxCompatDirectorySelectorV1,
    ) -> Result<LinuxCompatDescriptorHandoffRequestOwnerV1<'a>, LinuxCompatDescriptorHandoffErrorV1>
    {
        let request = self.begin_handoff_record(binding_owner, selector)?;
        Ok(LinuxCompatDescriptorHandoffRequestOwnerV1 {
            sender: Some(self),
            binding_owner,
            request,
            resolved: false,
        })
    }

    fn begin_handoff_record(
        &mut self,
        binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
        selector: LinuxCompatDirectorySelectorV1,
    ) -> Result<LifecycleEndpointDescriptorHandoffV1, LinuxCompatDescriptorHandoffErrorV1> {
        if self.state != LinuxCompatDescriptorHandoffStateV1::DescriptorLocal {
            return Err(LinuxCompatDescriptorHandoffErrorV1::WrongState);
        }
        let descriptor = binding_owner.descriptor();
        validate_descriptor_v1(&descriptor)?;
        if selector.directory_owner_pid == descriptor.endpoint_pid {
            return Err(LinuxCompatDescriptorHandoffErrorV1::InvalidDirectorySelector);
        }
        let generation = self
            .generation
            .checked_add(1)
            .filter(|next| *next != 0)
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::SequenceExhausted)?;
        let request = build_handoff_v1(descriptor, selector, generation)?;
        self.generation = generation;
        self.state = LinuxCompatDescriptorHandoffStateV1::RequestSubmitted;
        self.retained = Some(LinuxCompatDescriptorReplayEntryV1 { request, ack: None });
        Ok(request)
    }

    fn stage_production_ack(
        &mut self,
        binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
        ack: LifecycleEndpointDescriptorHandoffAckV1,
    ) -> Result<LinuxCompatProductionDescriptorAckClaimV1, LinuxCompatDescriptorHandoffErrorV1>
    {
        if self.state != LinuxCompatDescriptorHandoffStateV1::RequestSubmitted {
            return Err(LinuxCompatDescriptorHandoffErrorV1::WrongState);
        }
        let retained = self
            .retained
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
        validate_handoff_ack_v1(&retained.request, &ack)?;
        if retained.request.descriptor != binding_owner.descriptor() || retained.ack.is_some() {
            return Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration);
        }
        self.retained = Some(LinuxCompatDescriptorReplayEntryV1 {
            request: retained.request,
            ack: Some(ack),
        });
        self.state = LinuxCompatDescriptorHandoffStateV1::AckDelivering;
        Ok(LinuxCompatProductionDescriptorAckClaimV1 {
            request: retained.request,
            ack,
            resolved: false,
        })
    }

    fn restore_staged_production_ack(&mut self, claim: &LinuxCompatProductionDescriptorAckClaimV1) {
        if !claim.resolved
            && self.state == LinuxCompatDescriptorHandoffStateV1::AckDelivering
            && self.retained.is_some_and(|retained| {
                retained.request == claim.request && retained.ack == Some(claim.ack)
            })
        {
            self.state = LinuxCompatDescriptorHandoffStateV1::RequestSubmitted;
        }
    }

    fn complete_staged_production_ack(
        &mut self,
        binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
        claim: LinuxCompatProductionDescriptorAckClaimV1,
    ) -> Result<LinuxCompatDescriptorHandoffCompletionV1, LinuxCompatDescriptorHandoffErrorV1> {
        if self.state != LinuxCompatDescriptorHandoffStateV1::AckDelivering
            || binding_owner.descriptor() != claim.request.descriptor
            || self.retained.is_none_or(|retained| {
                retained.request != claim.request || retained.ack != Some(claim.ack)
            })
        {
            self.state = LinuxCompatDescriptorHandoffStateV1::Retired;
            self.tombstone = Some(LinuxCompatDescriptorHandoffTombstoneV1 {
                request: claim.request,
                ack: Some(claim.ack),
            });
            self.retained = None;
            return Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration);
        }
        self.state = LinuxCompatDescriptorHandoffStateV1::HandoffComplete;
        Ok(LinuxCompatDescriptorHandoffCompletionV1 {
            request: claim.request,
            ack: claim.ack,
        })
    }

    fn reclaim_retained_ack<'a>(
        &'a mut self,
        binding_owner: &'a LinuxCompatExecutionLifecycleBindingOwnerV1,
    ) -> Result<LinuxCompatDescriptorHandoffAckClaimV1<'a>, LinuxCompatDescriptorHandoffErrorV1>
    {
        if self.state != LinuxCompatDescriptorHandoffStateV1::RequestSubmitted {
            return Err(LinuxCompatDescriptorHandoffErrorV1::WrongState);
        }
        let retained = self
            .retained
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
        let ack = retained
            .ack
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
        if retained.request.descriptor != binding_owner.descriptor() {
            return Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration);
        }
        self.state = LinuxCompatDescriptorHandoffStateV1::AckDelivering;
        Ok(LinuxCompatDescriptorHandoffAckClaimV1 {
            sender: Some(self),
            binding_owner,
            request: retained.request,
            ack,
            resolved: false,
        })
    }

    fn classify_replay(
        &self,
        request: &LifecycleEndpointDescriptorHandoffV1,
    ) -> LinuxCompatDescriptorHandoffErrorV1 {
        if let Some(retained) = self.retained {
            if request.handoff_generation == retained.request.handoff_generation
                && request.directory_generation == retained.request.directory_generation
            {
                return if *request == retained.request {
                    LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
                } else {
                    LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes
                };
            }
            if request.handoff_generation < retained.request.handoff_generation {
                return LinuxCompatDescriptorHandoffErrorV1::StaleGeneration;
            }
        }
        if let Some(tombstone) = self.tombstone {
            if request.handoff_generation == tombstone.request.handoff_generation
                && request.directory_generation == tombstone.request.directory_generation
            {
                return if *request == tombstone.request {
                    LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
                } else {
                    LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes
                };
            }
            if request.handoff_generation <= tombstone.request.handoff_generation {
                return LinuxCompatDescriptorHandoffErrorV1::StaleGeneration;
            }
        }
        LinuxCompatDescriptorHandoffErrorV1::StaleGeneration
    }

    fn classify_ack_replay(
        &self,
        ack: &LifecycleEndpointDescriptorHandoffAckV1,
    ) -> LinuxCompatDescriptorHandoffErrorV1 {
        if let Some(retained) = self.retained {
            if ack.handoff_generation == retained.request.handoff_generation
                && ack.directory_generation == retained.request.directory_generation
            {
                return match retained.ack {
                    Some(retained_ack) if *ack == retained_ack => {
                        LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
                    }
                    Some(_) => LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes,
                    None => LinuxCompatDescriptorHandoffErrorV1::InvalidAck,
                };
            }
            if ack.handoff_generation < retained.request.handoff_generation
                || ack.directory_generation < retained.request.directory_generation
            {
                return LinuxCompatDescriptorHandoffErrorV1::StaleGeneration;
            }
        }
        if let Some(tombstone) = self.tombstone {
            if ack.handoff_generation == tombstone.request.handoff_generation
                && ack.directory_generation == tombstone.request.directory_generation
            {
                return match tombstone.ack {
                    Some(retained_ack) if *ack == retained_ack => {
                        LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
                    }
                    Some(_) => LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes,
                    None => LinuxCompatDescriptorHandoffErrorV1::InvalidAck,
                };
            }
            if ack.handoff_generation <= tombstone.request.handoff_generation
                || ack.directory_generation < tombstone.request.directory_generation
            {
                return LinuxCompatDescriptorHandoffErrorV1::StaleGeneration;
            }
        }
        LinuxCompatDescriptorHandoffErrorV1::StaleGeneration
    }

    fn retire_exact_binding(
        &mut self,
        binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    ) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
        if self.state == LinuxCompatDescriptorHandoffStateV1::Retired {
            let tombstone = self
                .tombstone
                .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
            return if tombstone.request.descriptor == binding_owner.descriptor() {
                Ok(())
            } else {
                Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration)
            };
        }
        let retained = self
            .retained
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
        if retained.request.descriptor != binding_owner.descriptor() {
            return Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration);
        }
        self.tombstone = Some(LinuxCompatDescriptorHandoffTombstoneV1 {
            request: retained.request,
            ack: retained.ack,
        });
        self.retained = None;
        self.state = LinuxCompatDescriptorHandoffStateV1::Retired;
        Ok(())
    }

    fn acceptance_eligible(&self) -> bool {
        false
    }

    fn release_proof(&self) -> bool {
        false
    }
}

#[must_use = "request owner must consume one exact ACK or retire the handoff"]
struct LinuxCompatDescriptorHandoffRequestOwnerV1<'a> {
    sender: Option<&'a mut LinuxCompatDescriptorHandoffSenderV1>,
    binding_owner: &'a LinuxCompatExecutionLifecycleBindingOwnerV1,
    request: LifecycleEndpointDescriptorHandoffV1,
    resolved: bool,
}

impl<'a> LinuxCompatDescriptorHandoffRequestOwnerV1<'a> {
    fn request(&self) -> LifecycleEndpointDescriptorHandoffV1 {
        self.request
    }

    fn accept_ack(
        mut self,
        ack: LifecycleEndpointDescriptorHandoffAckV1,
    ) -> Result<
        LinuxCompatDescriptorHandoffAckClaimV1<'a>,
        LinuxCompatDescriptorHandoffAckRejectionV1<'a>,
    > {
        if let Err(error) = validate_handoff_ack_v1(&self.request, &ack) {
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 { error, owner: self });
        }
        let Some(sender) = self.sender.take() else {
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 {
                error: LinuxCompatDescriptorHandoffErrorV1::WrongState,
                owner: self,
            });
        };
        if sender.state != LinuxCompatDescriptorHandoffStateV1::RequestSubmitted {
            self.sender = Some(sender);
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 {
                error: LinuxCompatDescriptorHandoffErrorV1::WrongState,
                owner: self,
            });
        }
        let Some(retained_snapshot) = sender.retained else {
            self.sender = Some(sender);
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 {
                error: LinuxCompatDescriptorHandoffErrorV1::WrongState,
                owner: self,
            });
        };
        if retained_snapshot.request != self.request {
            let error = sender.classify_replay(&self.request);
            self.sender = Some(sender);
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 { error, owner: self });
        }
        if let Some(retained_ack) = retained_snapshot.ack {
            let error = if retained_ack == ack {
                LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
            } else {
                LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes
            };
            self.sender = Some(sender);
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 { error, owner: self });
        }
        let Some(retained) = sender.retained.as_mut() else {
            self.sender = Some(sender);
            return Err(LinuxCompatDescriptorHandoffAckRejectionV1 {
                error: LinuxCompatDescriptorHandoffErrorV1::WrongState,
                owner: self,
            });
        };
        retained.ack = Some(ack);
        sender.state = LinuxCompatDescriptorHandoffStateV1::AckDelivering;
        self.resolved = true;
        Ok(LinuxCompatDescriptorHandoffAckClaimV1 {
            sender: Some(sender),
            binding_owner: self.binding_owner,
            request: self.request,
            ack,
            resolved: false,
        })
    }
}

#[must_use = "rejected ACK must return the exact request owner or retire on Drop"]
struct LinuxCompatDescriptorHandoffAckRejectionV1<'a> {
    error: LinuxCompatDescriptorHandoffErrorV1,
    owner: LinuxCompatDescriptorHandoffRequestOwnerV1<'a>,
}

impl core::fmt::Debug for LinuxCompatDescriptorHandoffAckRejectionV1<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("LinuxCompatDescriptorHandoffAckRejectionV1")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<'a> LinuxCompatDescriptorHandoffAckRejectionV1<'a> {
    fn error(&self) -> LinuxCompatDescriptorHandoffErrorV1 {
        self.error
    }

    fn into_owner(self) -> LinuxCompatDescriptorHandoffRequestOwnerV1<'a> {
        self.owner
    }
}

impl Drop for LinuxCompatDescriptorHandoffRequestOwnerV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            if let Some(sender) = self.sender.as_deref_mut() {
                sender.state = LinuxCompatDescriptorHandoffStateV1::Retired;
                sender.tombstone = Some(LinuxCompatDescriptorHandoffTombstoneV1 {
                    request: self.request,
                    ack: None,
                });
                sender.retained = None;
            }
        }
    }
}

#[must_use = "ACK claim must become one typed completion or restore exact ACK delivery"]
struct LinuxCompatDescriptorHandoffAckClaimV1<'a> {
    sender: Option<&'a mut LinuxCompatDescriptorHandoffSenderV1>,
    binding_owner: &'a LinuxCompatExecutionLifecycleBindingOwnerV1,
    request: LifecycleEndpointDescriptorHandoffV1,
    ack: LifecycleEndpointDescriptorHandoffAckV1,
    resolved: bool,
}

impl LinuxCompatDescriptorHandoffAckClaimV1<'_> {
    fn complete(
        mut self,
    ) -> Result<LinuxCompatDescriptorHandoffCompletionV1, LinuxCompatDescriptorHandoffErrorV1> {
        let sender = self
            .sender
            .take()
            .ok_or(LinuxCompatDescriptorHandoffErrorV1::WrongState)?;
        if sender.state != LinuxCompatDescriptorHandoffStateV1::AckDelivering
            || sender.retained.is_none_or(|retained| {
                retained.request != self.request || retained.ack != Some(self.ack)
            })
            || self.binding_owner.descriptor() != self.request.descriptor
        {
            sender.state = LinuxCompatDescriptorHandoffStateV1::Retired;
            sender.tombstone = Some(LinuxCompatDescriptorHandoffTombstoneV1 {
                request: self.request,
                ack: Some(self.ack),
            });
            sender.retained = None;
            return Err(LinuxCompatDescriptorHandoffErrorV1::StaleGeneration);
        }
        sender.state = LinuxCompatDescriptorHandoffStateV1::HandoffComplete;
        self.resolved = true;
        Ok(LinuxCompatDescriptorHandoffCompletionV1 {
            request: self.request,
            ack: self.ack,
        })
    }
}

impl Drop for LinuxCompatDescriptorHandoffAckClaimV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            if let Some(sender) = self.sender.as_deref_mut() {
                if sender.state == LinuxCompatDescriptorHandoffStateV1::AckDelivering {
                    sender.state = LinuxCompatDescriptorHandoffStateV1::RequestSubmitted;
                }
            }
        }
    }
}

#[must_use = "completion receipt is the final typed handoff event"]
struct LinuxCompatDescriptorHandoffCompletionV1 {
    request: LifecycleEndpointDescriptorHandoffV1,
    ack: LifecycleEndpointDescriptorHandoffAckV1,
}

#[must_use = "staged ACK must complete the exact transport claim or restore sender state"]
struct LinuxCompatProductionDescriptorAckClaimV1 {
    request: LifecycleEndpointDescriptorHandoffV1,
    ack: LifecycleEndpointDescriptorHandoffAckV1,
    resolved: bool,
}

impl LinuxCompatDescriptorHandoffCompletionV1 {
    fn descriptor(&self) -> ExecutionLifecycleEndpointDescriptorV1 {
        self.request.descriptor
    }

    fn ack_digest(&self) -> Digest256 {
        self.ack.ack_digest
    }

    fn acceptance_eligible(&self) -> bool {
        false
    }

    fn release_proof(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCompatProcessLifecycleOfferErrorV1 {
    InvalidEvent,
    InvalidOffer,
    InvalidPolicyEnvelope,
    InvalidPolicyPayload,
    InvalidMechanismReceipt,
    InvalidMechanismPlan,
    WrongEndpointBinding,
    UnsupportedOperation,
    AckMismatch,
    InvalidDrainBudget,
    PortFailure,
    Registry(LinuxProcessLifecycleErrorV1),
}

impl From<LinuxProcessLifecycleErrorV1> for LinuxCompatProcessLifecycleOfferErrorV1 {
    fn from(value: LinuxProcessLifecycleErrorV1) -> Self {
        Self::Registry(value)
    }
}

#[derive(Clone, Copy)]
struct LinuxCompatParsedInitialProcessOfferV1 {
    offer: ExecutionLifecycleOfferSubmitV1,
    receipt: ExecutionLifecycleMechanismReceiptV1,
    policy: LinuxInitialProcessRegistrationPolicyV1,
    target_address_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxCompatProcessLifecycleOfferDeliveryIdentityV1 {
    slot_index: u32,
    target_pid: u32,
    endpoint_pid: u32,
    creator_pid: u32,
    slot_generation: u64,
    binding_generation: u64,
    endpoint_delivery_generation: u64,
    event_sequence: u64,
    event_digest: Digest256,
    receipt_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxCompatProcessLifecycleInvalidationIdentityV1 {
    slot_index: u32,
    target_pid: u32,
    endpoint_pid: u32,
    creator_pid: u32,
    slot_generation: u64,
    binding_generation: u64,
    endpoint_delivery_generation: u64,
    event_sequence: u64,
    invalidation_generation: u64,
    audience_mask: u16,
    event_digest: Digest256,
    invalidation_digest: Digest256,
}

impl LinuxCompatProcessLifecycleInvalidationIdentityV1 {
    fn from_exact_copied_fields(
        event: ExecutionLifecycleEndpointEventV1,
        invalidation: ExecutionLifecycleInvalidationV1,
    ) -> Self {
        Self {
            slot_index: event.slot_index,
            target_pid: event.target_pid,
            endpoint_pid: event.endpoint_pid,
            creator_pid: event.creator_pid,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.endpoint_delivery_generation,
            event_sequence: event.event_sequence,
            invalidation_generation: invalidation.invalidation_generation,
            audience_mask: invalidation.audience_mask,
            event_digest: event.event_digest,
            invalidation_digest: invalidation.invalidation_digest,
        }
    }
}

#[must_use = "typed invalidation delivery must become one exact ACK or terminal failure"]
struct LinuxCompatProcessLifecycleInvalidationDeliveryV1 {
    event: ExecutionLifecycleEndpointEventV1,
    invalidation: ExecutionLifecycleInvalidationV1,
    identity: LinuxCompatProcessLifecycleInvalidationIdentityV1,
    resolved: bool,
}

#[must_use = "every dequeued lifecycle event must be consumed by its typed path"]
enum LinuxCompatProcessLifecycleEndpointDeliveryV1 {
    Offer(LinuxCompatProcessLifecycleOfferDeliveryClaimV1),
    Invalidation(LinuxCompatProcessLifecycleInvalidationDeliveryV1),
}

impl LinuxCompatProcessLifecycleOfferDeliveryIdentityV1 {
    fn from_exact_copied_fields(
        event: ExecutionLifecycleEndpointEventV1,
        receipt: ExecutionLifecycleMechanismReceiptV1,
    ) -> Self {
        Self {
            slot_index: event.slot_index,
            target_pid: event.target_pid,
            endpoint_pid: event.endpoint_pid,
            creator_pid: event.creator_pid,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.endpoint_delivery_generation,
            event_sequence: event.event_sequence,
            event_digest: event.event_digest,
            receipt_digest: receipt.receipt_digest,
        }
    }
}

/// Opaque custody projected by the sealed Kernel endpoint port. Copied receipt
/// bytes cannot construct this non-Copy type in production.
struct LinuxCompatKernelMechanismReceiptCustodyV1 {
    receipt: ExecutionLifecycleMechanismReceiptV1,
}

/// One dequeued Kernel delivery. It deliberately exposes no event, receipt, or
/// authority accessor. The sealed test port is the only Slice B mint.
#[must_use = "delivery claim must become a pending plan or an explicit port rejection"]
struct LinuxCompatProcessLifecycleOfferDeliveryClaimV1 {
    event: ExecutionLifecycleEndpointEventV1,
    delivery_identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
    kernel_receipt: LinuxCompatKernelMechanismReceiptCustodyV1,
    offer_digest: Digest256,
    transaction_generation: u64,
    registry_generation: u64,
    topology_sequence: u64,
    resolved: bool,
}

#[must_use = "typed rejection retains exact Kernel delivery custody"]
struct LinuxCompatProcessLifecycleOfferRejectionV1 {
    error: LinuxCompatProcessLifecycleOfferErrorV1,
    claim: LinuxCompatProcessLifecycleOfferDeliveryClaimV1,
}

impl LinuxCompatProcessLifecycleOfferRejectionV1 {
    fn error(&self) -> LinuxCompatProcessLifecycleOfferErrorV1 {
        self.error
    }
}

#[must_use = "pre-mutation rejection may restore; post-Submitted failure must invalidate"]
enum LinuxCompatProcessLifecycleOfferServeFailureV1 {
    PreMutation(LinuxCompatProcessLifecycleOfferRejectionV1),
    PostSubmitted(LinuxCompatProcessLifecycleOfferInvalidationOwnerV1),
}

#[must_use = "terminal owner must be consumed by exact endpoint ACK or typed invalidation"]
struct LinuxCompatProcessLifecycleOfferTerminalOwnerV1 {
    delivery_identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
    offer_digest: Digest256,
    transaction_generation: u64,
    registry_generation: u64,
    topology_sequence: u64,
    resolved: bool,
}

#[must_use = "exact ACK completion must be consumed by the sealed endpoint port"]
struct LinuxCompatProcessLifecycleOfferExactAckCompletionV1 {
    commit: LinuxInitialProcessRegistrationCommitV1,
    terminal: LinuxCompatProcessLifecycleOfferTerminalOwnerV1,
}

#[must_use = "typed invalidation must be consumed by the sealed endpoint port"]
struct LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 {
    error: LinuxCompatProcessLifecycleOfferErrorV1,
    terminal: LinuxCompatProcessLifecycleOfferTerminalOwnerV1,
}

impl LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 {
    fn error(&self) -> LinuxCompatProcessLifecycleOfferErrorV1 {
        self.error
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCompatProcessLifecycleOfferResolutionV1 {
    Restored,
    Invalidated,
    /// The Kernel took the exact Reject: the offer is settled by it alone.
    Rejected,
}

#[must_use = "exact endpoint ACK must consume the pending lifecycle owner"]
struct LinuxCompatInitialProcessPlanV1<'a> {
    pending: LinuxInitialLiveOwnedPendingAckV1<'a>,
    decision: ExecutionLifecycleEndpointDecisionV1,
    expected_ack: LinuxLifecyclePlanAckIdentityV1,
    terminal: LinuxCompatProcessLifecycleOfferTerminalOwnerV1,
}

impl<'a> LinuxCompatInitialProcessPlanV1<'a> {
    fn decision(&self) -> ExecutionLifecycleEndpointDecisionV1 {
        self.decision
    }

    fn into_typed_invalidation(
        self,
        error: LinuxCompatProcessLifecycleOfferErrorV1,
    ) -> LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 {
        let Self {
            pending, terminal, ..
        } = self;
        drop(pending);
        LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 { error, terminal }
    }

    fn acknowledge_exact_endpoint_ack(
        self,
        ack: LinuxCompatProcessLifecycleEndpointAckReceiptV1,
    ) -> Result<
        LinuxCompatProcessLifecycleOfferExactAckCompletionV1,
        LinuxCompatProcessLifecycleOfferInvalidationOwnerV1,
    > {
        let exact = ack.slot_index == self.decision.slot_index
            && ack.target_pid == self.decision.target_pid
            && ack.endpoint_pid == self.decision.endpoint_pid
            && ack.creator_pid == self.decision.creator_pid
            && ack.slot_generation == self.decision.slot_generation
            && ack.binding_generation == self.decision.binding_generation
            && ack.endpoint_delivery_generation == self.decision.endpoint_delivery_generation
            && ack.decision_digest == self.decision.decision_digest
            && ack.mechanism_plan_digest == self.decision.mechanism_plan.envelope_digest;
        if !exact {
            return Err(
                self.into_typed_invalidation(LinuxCompatProcessLifecycleOfferErrorV1::AckMismatch)
            );
        }
        let Self {
            pending,
            expected_ack,
            terminal,
            ..
        } = self;
        match pending.acknowledge_exact_plan(expected_ack) {
            Ok(commit) => {
                Ok(LinuxCompatProcessLifecycleOfferExactAckCompletionV1 { commit, terminal })
            }
            Err(error) => Err(LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 {
                error: error.into(),
                terminal,
            }),
        }
    }
}

#[must_use = "copied ACK bytes are not lifecycle authority"]
struct LinuxCompatProcessLifecycleEndpointAckReceiptV1 {
    slot_index: u32,
    target_pid: u32,
    endpoint_pid: u32,
    creator_pid: u32,
    slot_generation: u64,
    binding_generation: u64,
    endpoint_delivery_generation: u64,
    decision_digest: Digest256,
    mechanism_plan_digest: Digest256,
}

impl LinuxCompatProcessLifecycleOfferDeliveryClaimV1 {
    fn bind_registry_identity(
        &mut self,
        registry_generation: u64,
        topology_sequence: u64,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
        if self.resolved
            || self.registry_generation != 0
            || self.topology_sequence != 0
            || registry_generation == 0
            || topology_sequence == 0
        {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan);
        }
        self.registry_generation = registry_generation;
        self.topology_sequence = topology_sequence;
        Ok(())
    }

    /// The sole transition that derives registry receipt authority. Every
    /// copied event field and the opaque Kernel receipt custody are validated
    /// before the direct non-Copy receipt construction.
    fn commit_pending_after_full_validation<'a>(
        mut self,
        submitted: LinuxProcessRegistrationSubmittedV1<'a>,
        request: super::LinuxInitialProcessMechanismRequestV1,
        parsed_receipt: ExecutionLifecycleMechanismReceiptV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<
        (
            LinuxInitialLiveOwnedPendingAckV1<'a>,
            LinuxCompatProcessLifecycleOfferTerminalOwnerV1,
        ),
        LinuxCompatProcessLifecycleOfferInvalidationOwnerV1,
    > {
        let exact_identity =
            LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
                self.event,
                parsed_receipt,
            );
        let validation_error = (self.resolved
            || self.delivery_identity != exact_identity
            || self.kernel_receipt.receipt != parsed_receipt
            || parsed_receipt.transaction_generation == 0)
            .then_some(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
        let terminal = LinuxCompatProcessLifecycleOfferTerminalOwnerV1 {
            delivery_identity: self.delivery_identity,
            offer_digest: self.offer_digest,
            transaction_generation: self.transaction_generation,
            registry_generation: self.registry_generation,
            topology_sequence: self.topology_sequence,
            resolved: false,
        };
        self.resolved = true;
        if let Some(error) = validation_error {
            return Err(LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 { error, terminal });
        }
        let mechanism_receipt = LinuxInitialProcessMechanismReceiptV1 {
            request,
            mechanism_generation: parsed_receipt.transaction_generation,
        };
        match submitted.commit_pending_ack(mechanism_receipt, expected_ack) {
            Ok(pending) => Ok((pending, terminal)),
            Err(error) => Err(LinuxCompatProcessLifecycleOfferInvalidationOwnerV1 {
                error: error.into(),
                terminal,
            }),
        }
    }
}

/// Private production facade. It validates the complete copied endpoint event
/// before any registry mutation and returns a non-Copy pending owner. Only an
/// exact endpoint ACK receipt can publish `LiveOwned`.
fn serve_one_process_lifecycle_offer_v1<'a>(
    registry: &'a LinuxProcessLifecycleRegistryV1,
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    mut claim: LinuxCompatProcessLifecycleOfferDeliveryClaimV1,
) -> Result<LinuxCompatInitialProcessPlanV1<'a>, LinuxCompatProcessLifecycleOfferServeFailureV1> {
    let event = claim.event;
    let parsed = match parse_initial_process_offer_event_v1(binding_owner, event) {
        Ok(parsed) => parsed,
        Err(error) => {
            return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
                LinuxCompatProcessLifecycleOfferRejectionV1 { error, claim },
            ));
        }
    };
    let exact_delivery_identity =
        LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
            event,
            parsed.receipt,
        );
    if claim.resolved
        || claim.delivery_identity != exact_delivery_identity
        || claim.kernel_receipt.receipt != parsed.receipt
    {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 {
                error: LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt,
                claim,
            },
        ));
    }
    if let Err(error) = registry.reconcile_retired_pristine_initial_generation(parsed.policy) {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 {
                error: error.into(),
                claim,
            },
        ));
    }
    // The Kernel reserved the new leader in a released slot: an exited older
    // thread or process left there is retired before the slot is registered.
    if let Err(error) = registry.reclaim_released_slot_v1(parsed.policy.leader_pid) {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 {
                error: error.into(),
                claim,
            },
        ));
    }
    let prepared = match registry.prepare_initial_process_registration(parsed.policy) {
        Ok(prepared) => prepared,
        Err(error) => {
            if matches!(
                error,
                LinuxProcessLifecycleErrorV1::AlreadyRegistered
                    | LinuxProcessLifecycleErrorV1::RegistrationInFlight
                    | LinuxProcessLifecycleErrorV1::Quarantined
                    | LinuxProcessLifecycleErrorV1::StaleGeneration
            ) {
                if let Some((registry_generation, topology_sequence)) =
                    registry.initial_process_rejection_identity(parsed.policy.leader_pid)
                {
                    if let Err(bind_error) =
                        claim.bind_registry_identity(registry_generation, topology_sequence)
                    {
                        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
                            LinuxCompatProcessLifecycleOfferRejectionV1 {
                                error: bind_error,
                                claim,
                            },
                        ));
                    }
                }
            }
            return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
                LinuxCompatProcessLifecycleOfferRejectionV1 {
                    error: error.into(),
                    claim,
                },
            ));
        }
    };
    let Some(request) = prepared.request else {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 {
                error: LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan,
                claim,
            },
        ));
    };
    let mechanism_plan =
        match build_initial_process_mechanism_plan_v1(&parsed, request, event.event_digest) {
            Ok(plan) => plan,
            Err(error) => {
                return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
                    LinuxCompatProcessLifecycleOfferRejectionV1 { error, claim },
                ));
            }
        };
    let Some(expected_ack) = LinuxLifecyclePlanAckIdentityV1::new(
        request.target_pid,
        request.registration_nonce,
        request.topology_sequence,
        parsed.receipt.transaction_generation,
        mechanism_plan.envelope_digest,
    ) else {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 {
                error: LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan,
                claim,
            },
        ));
    };
    let decision =
        match build_initial_process_endpoint_decision_v1(&parsed, event, request, mechanism_plan) {
            Ok(decision) => decision,
            Err(error) => {
                return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
                    LinuxCompatProcessLifecycleOfferRejectionV1 { error, claim },
                ));
            }
        };
    if let Err(error) =
        claim.bind_registry_identity(request.registration_nonce, request.topology_sequence)
    {
        return Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(
            LinuxCompatProcessLifecycleOfferRejectionV1 { error, claim },
        ));
    }
    let (pending, terminal) = claim
        .commit_pending_after_full_validation(
            prepared.into_submission(),
            request,
            parsed.receipt,
            expected_ack,
        )
        .map_err(LinuxCompatProcessLifecycleOfferServeFailureV1::PostSubmitted)?;
    Ok(LinuxCompatInitialProcessPlanV1 {
        pending,
        decision,
        expected_ack,
        terminal,
    })
}

fn parse_initial_process_offer_event_v1(
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    event: ExecutionLifecycleEndpointEventV1,
) -> Result<LinuxCompatParsedInitialProcessOfferV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if event.operation == ExecutionLifecycleOperationV1::ThreadClone as u16 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::UnsupportedOperation);
    }
    if event.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || event.size != EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1
        || event.event_kind != ExecutionLifecycleEventKindV1::Offer as u16
        || event.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || event.acceptance_eligible != 0
        || event.release_proof != 0
        || event.reserved0 != [0; 6]
        || usize::try_from(event.slot_index)
            .ok()
            .is_none_or(|slot| slot >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1)
        || !is_dynamic_pid_v1(event.target_pid)
        || !exact_pid_identity_is_valid_v1(event.endpoint_pid)
        || !exact_pid_identity_is_valid_v1(event.creator_pid)
        || event.slot_generation == 0
        || event.binding_generation == 0
        || event.endpoint_delivery_generation == 0
        || event.event_sequence == 0
        || event.payload_len != 896
        || event.reserved1 != 0
        || event.event_digest.is_zero()
        || event.reserved2 != [0; 24]
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }

    let offer = decode_offer_v1(&event.body[..704])?;
    let receipt = decode_mechanism_receipt_v1(&event.body[704..])?;
    let descriptor = binding_owner.descriptor();
    validate_descriptor_v1(&descriptor)
        .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::WrongEndpointBinding)?;
    if event.endpoint_pid != descriptor.endpoint_pid
        || event.binding_generation != descriptor.binding_generation
        || offer.endpoint_pid != descriptor.endpoint_pid
        || offer.binding_generation != descriptor.binding_generation
        || offer.endpoint_role_digest != descriptor.endpoint_role_digest
        || receipt.endpoint_binding_digest != descriptor.binding_digest
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::WrongEndpointBinding);
    }
    validate_offer_shape_v1(&offer)?;
    let (policy, target_address_revision) =
        parse_initial_process_policy_v1(&offer.policy_envelope)?;
    if offer.creation_binding.target_pid != policy.leader_pid
        || offer.creation_binding.target_root != policy.execution_domain.root()
        || offer.creation_binding.target_address_revision != target_address_revision
        || offer.creation_binding.endpoint_pid != offer.creation_binding.initiator_pid
        || offer.creation_binding.endpoint_pid != event.creator_pid
        || event.target_pid != policy.leader_pid
        || event.creator_pid != offer.creation_binding.initiator_pid
        || event.target_pid == event.creator_pid
        || event.target_pid == event.endpoint_pid
        || event.creator_pid == event.endpoint_pid
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer);
    }

    let parsed = LinuxCompatParsedInitialProcessOfferV1 {
        offer,
        receipt,
        policy,
        target_address_revision,
    };
    validate_offer_digests_and_receipt_v1(&parsed, event, descriptor.binding_digest)?;
    Ok(parsed)
}

fn validate_offer_shape_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    if offer.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || offer.size != EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1
        || offer.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || offer.policy_schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1
        || offer.acceptance_eligible != 0
        || offer.release_proof != 0
        || offer.reserved0 != [0; 6]
        || offer.operation_sequence == 0
        || offer.correlation_nonce.is_zero()
        || !exact_pid_identity_is_valid_v1(offer.endpoint_pid)
        || offer.reserved1 != 0
        || offer.binding_generation == 0
        || offer.endpoint_role_digest.is_zero()
        || validate_execution_creation_binding_v1(&offer.creation_binding).is_err()
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer);
    }
    Ok(())
}

fn parse_initial_process_policy_v1(
    envelope: &ExecutionLifecyclePolicyEnvelopeV1,
) -> Result<(LinuxInitialProcessRegistrationPolicyV1, u64), LinuxCompatProcessLifecycleOfferErrorV1>
{
    if envelope.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1
        || envelope.schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1
        || envelope.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || envelope.payload_len != EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1
        || envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.payload
            [usize::from(EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1)..]
            .iter()
            .any(|byte| *byte != 0)
        || envelope.envelope_digest.is_zero()
        || envelope.reserved1 != [0; 32]
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope);
    }
    let payload = &envelope.payload[..128];
    let leader_pid = get_u32(payload, 8);
    let parent_pid = get_u32(payload, 12);
    let process_group = get_u32(payload, 16);
    let execution_root = get_u64(payload, 24);
    let execution_incarnation = get_u64(payload, 32);
    let target_address_revision = get_u64(payload, 40);
    let execution_domain =
        LinuxExecutionDomainIdentityV1::new(execution_root, execution_incarnation)
            .ok_or(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyPayload)?;
    if get_u16(payload, 0) != EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1
        || get_u16(payload, 2) != EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1
        || get_u32(payload, 4) != 0
        || !is_dynamic_pid_v1(leader_pid)
        || parent_pid == leader_pid
        || !is_dynamic_pid_v1(process_group)
        || get_u32(payload, 20) != 0
        || target_address_revision == 0
        || payload[48..128].iter().any(|byte| *byte != 0)
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyPayload);
    }
    Ok((
        LinuxInitialProcessRegistrationPolicyV1 {
            leader_pid,
            parent_pid,
            process_group,
            execution_domain,
        },
        target_address_revision,
    ))
}

fn validate_offer_digests_and_receipt_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    event: ExecutionLifecycleEndpointEventV1,
    endpoint_binding_digest: Digest256,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let policy_context = creator_input_context_v1(
        parsed,
        ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope,
        parsed.offer.creation_binding.registration_digest,
        parsed.offer.endpoint_role_digest,
    );
    if execution_lifecycle_policy_envelope_digest_v1(&parsed.offer.policy_envelope, &policy_context)
        != parsed.offer.policy_envelope.envelope_digest
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope);
    }

    let receipt = parsed.receipt;
    if receipt.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || receipt.size != EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1
        || receipt.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || receipt.observed_closed_phase
            != ExecutionLifecycleObservedClosedPhaseV1::PreparedClosed as u16
        || receipt.acceptance_eligible != 0
        || receipt.release_proof != 0
        || receipt.reserved0 != [0; 6]
        || receipt.slot_index != event.slot_index
        || receipt.target_pid != event.target_pid
        || receipt.endpoint_pid != event.endpoint_pid
        || receipt.creator_pid != event.creator_pid
        || receipt.slot_generation != event.slot_generation
        || receipt.binding_generation != event.binding_generation
        || receipt.endpoint_delivery_generation != event.endpoint_delivery_generation
        || receipt.transaction_generation != parsed.offer.creation_binding.transaction_generation
        || receipt.target_root != parsed.policy.execution_domain.root()
        || receipt.target_address_revision != parsed.target_address_revision
        || receipt.offer_digest.is_zero()
        || receipt.endpoint_binding_digest != endpoint_binding_digest
        || receipt.receipt_digest.is_zero()
        || receipt.target_address_space_incarnation != parsed.policy.execution_domain.incarnation()
        || receipt.reserved1 != [0; 8]
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
    }
    if event.body[..704] != encode_execution_lifecycle_offer_submit_v1(&parsed.offer)
        || event.body[704..] != encode_execution_lifecycle_mechanism_receipt_v1(&receipt)
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }
    Ok(())
}

fn build_initial_process_mechanism_plan_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    request: super::LinuxInitialProcessMechanismRequestV1,
    endpoint_event_digest: Digest256,
) -> Result<ExecutionLifecycleMechanismPlanEnvelopeV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if request.target_pid != parsed.policy.leader_pid
        || request.execution_domain != parsed.policy.execution_domain
        || request.registration_nonce == 0
        || request.topology_sequence == 0
        || endpoint_event_digest.is_zero()
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan);
    }
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    put_u16(&mut payload, 0, EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1);
    put_u16(
        &mut payload,
        2,
        EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    );
    put_u32(&mut payload, 4, 0);
    put_u32(&mut payload, 8, request.target_pid);
    put_u16(
        &mut payload,
        12,
        EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1,
    );
    put_u16(&mut payload, 14, 0);
    put_u64(&mut payload, 16, parsed.policy.execution_domain.root());
    put_u64(
        &mut payload,
        24,
        parsed.policy.execution_domain.incarnation(),
    );
    put_u64(&mut payload, 32, parsed.target_address_revision);
    put_u64(&mut payload, 40, request.registration_nonce);
    put_u64(&mut payload, 48, request.topology_sequence);
    put_u64(&mut payload, 56, parsed.receipt.transaction_generation);
    put_u64(&mut payload, 64, parsed.receipt.binding_generation);
    put_digest(&mut payload, 72, parsed.receipt.receipt_digest);
    put_digest(
        &mut payload,
        104,
        parsed.offer.policy_envelope.envelope_digest,
    );
    put_digest(&mut payload, 136, parsed.receipt.offer_digest);

    let mut envelope = ExecutionLifecycleMechanismPlanEnvelopeV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
        schema: EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        payload_len: EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload,
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    };
    let event = event_identity_from_parsed_v1(parsed, endpoint_event_digest);
    let context = endpoint_input_context_v1(
        parsed,
        event,
        ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
        parsed.receipt.offer_digest,
        parsed.receipt.receipt_digest,
    );
    envelope.envelope_digest =
        execution_lifecycle_mechanism_plan_envelope_digest_v1(&envelope, &context);
    validate_mechanism_plan_envelope_v1(&envelope, parsed, request)?;
    Ok(envelope)
}

fn validate_mechanism_plan_envelope_v1(
    envelope: &ExecutionLifecycleMechanismPlanEnvelopeV1,
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    request: super::LinuxInitialProcessMechanismRequestV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let payload = &envelope.payload;
    if envelope.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1
        || envelope.schema != EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_INITIAL_PROCESS_V1
        || envelope.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || envelope.payload_len
            != EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1
        || envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.payload[192..].iter().any(|byte| *byte != 0)
        || envelope.envelope_digest.is_zero()
        || envelope.reserved1 != [0; 32]
        || get_u16(payload, 0) != EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1
        || get_u16(payload, 2) != EXECUTION_LIFECYCLE_INITIAL_PROCESS_MECHANISM_PLAN_PAYLOAD_SIZE_V1
        || get_u32(payload, 4) != 0
        || get_u32(payload, 8) != request.target_pid
        || get_u16(payload, 12) != EXECUTION_LIFECYCLE_RUN_ADMISSION_EXISTING_INITIAL_IMAGE_V1
        || get_u16(payload, 14) != 0
        || get_u64(payload, 16) != parsed.policy.execution_domain.root()
        || get_u64(payload, 24) != parsed.policy.execution_domain.incarnation()
        || get_u64(payload, 32) != parsed.target_address_revision
        || get_u64(payload, 40) != request.registration_nonce
        || get_u64(payload, 48) != request.topology_sequence
        || get_u64(payload, 56) != parsed.receipt.transaction_generation
        || get_u64(payload, 64) != parsed.receipt.binding_generation
        || get_digest(payload, 72) != parsed.receipt.receipt_digest
        || get_digest(payload, 104) != parsed.offer.policy_envelope.envelope_digest
        || get_digest(payload, 136) != parsed.receipt.offer_digest
        || payload[168..192].iter().any(|byte| *byte != 0)
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan);
    }
    Ok(())
}

fn build_initial_process_endpoint_decision_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    event: ExecutionLifecycleEndpointEventV1,
    request: super::LinuxInitialProcessMechanismRequestV1,
    mechanism_plan: ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> Result<ExecutionLifecycleEndpointDecisionV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    let mut decision = ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: ExecutionLifecycleDecisionKindV1::Permit as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        endpoint_pid: event.endpoint_pid,
        creator_pid: event.creator_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        registry_generation: request.registration_nonce,
        topology_sequence: request.topology_sequence,
        decision_reason: ExecutionLifecycleReasonV1::None as u16,
        target_disposition: ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        reserved1: 0,
        offer_digest: parsed.receipt.offer_digest,
        endpoint_event_digest: event.event_digest,
        mechanism_plan_or_invalidation_digest: mechanism_plan.envelope_digest,
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan,
    };
    let context = endpoint_input_context_v1(
        parsed,
        event,
        ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
        event.event_digest,
        mechanism_plan.envelope_digest,
    );
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(&decision, &context);
    if decision.decision_digest.is_zero()
        || decision.mechanism_plan_or_invalidation_digest != decision.mechanism_plan.envelope_digest
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan);
    }
    Ok(decision)
}

fn build_initial_process_reject_decision_v1(
    event: ExecutionLifecycleEndpointEventV1,
    offer_digest: Digest256,
    transaction_generation: u64,
    registry_generation: u64,
    topology_sequence: u64,
    error: LinuxCompatProcessLifecycleOfferErrorV1,
) -> Result<ExecutionLifecycleEndpointDecisionV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    let has_registry = registry_generation != 0 || topology_sequence != 0;
    if event.event_kind != ExecutionLifecycleEventKindV1::Offer as u16
        || event.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || event.event_digest.is_zero()
        || offer_digest.is_zero()
        || (registry_generation == 0) != (topology_sequence == 0)
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }
    let reason = if !has_registry {
        ExecutionLifecycleReasonV1::PayloadInvalid
    } else {
        match error {
            LinuxCompatProcessLifecycleOfferErrorV1::Registry(_) => {
                ExecutionLifecycleReasonV1::RegistryConflict
            }
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt
            | LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan
            | LinuxCompatProcessLifecycleOfferErrorV1::AckMismatch
            | LinuxCompatProcessLifecycleOfferErrorV1::PortFailure => {
                ExecutionLifecycleReasonV1::MechanismRejected
            }
            _ => ExecutionLifecycleReasonV1::PayloadInvalid,
        }
    };
    let mut decision = ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: ExecutionLifecycleDecisionKindV1::Reject as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        endpoint_pid: event.endpoint_pid,
        creator_pid: event.creator_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        registry_generation,
        topology_sequence,
        decision_reason: reason as u16,
        target_disposition: ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        reserved1: 0,
        offer_digest,
        endpoint_event_digest: event.event_digest,
        mechanism_plan_or_invalidation_digest: Digest256::zero(),
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan: empty_mechanism_plan_envelope_v1(),
    };
    let context = ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDecision as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: event.slot_index,
        current_pid: event.endpoint_pid,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest: event.event_digest,
        secondary_outer_digest: Digest256::zero(),
        reserved0: [0; 8],
    };
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(&decision, &context);
    if decision.decision_digest.is_zero() {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan);
    }
    Ok(decision)
}

const fn empty_mechanism_plan_envelope_v1() -> ExecutionLifecycleMechanismPlanEnvelopeV1 {
    ExecutionLifecycleMechanismPlanEnvelopeV1 {
        version: 0,
        size: 0,
        schema: 0,
        operation: 0,
        payload_len: 0,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload: [0; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    }
}

fn creator_input_context_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    record_kind: ExecutionLifecycleDigestRecordKindV1,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Creator as u16,
        record_kind: record_kind as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: u32::MAX,
        current_pid: parsed.offer.creation_binding.initiator_pid,
        target_pid: parsed.offer.creation_binding.target_pid,
        creator_pid: parsed.offer.creation_binding.initiator_pid,
        endpoint_pid: parsed.offer.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: 0,
        binding_generation: parsed.offer.binding_generation,
        endpoint_delivery_generation: 0,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: parsed.offer.creation_binding.transaction_generation,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest,
        secondary_outer_digest,
        reserved0: [0; 8],
    }
}

fn endpoint_input_context_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    event: ExecutionLifecycleEndpointEventV1,
    record_kind: ExecutionLifecycleDigestRecordKindV1,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
        record_kind: record_kind as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: event.slot_index,
        current_pid: event.endpoint_pid,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: parsed.receipt.transaction_generation,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest,
        secondary_outer_digest,
        reserved0: [0; 8],
    }
}

fn event_identity_from_parsed_v1(
    parsed: &LinuxCompatParsedInitialProcessOfferV1,
    event_digest: Digest256,
) -> ExecutionLifecycleEndpointEventV1 {
    ExecutionLifecycleEndpointEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Offer as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: parsed.receipt.slot_index,
        target_pid: parsed.receipt.target_pid,
        endpoint_pid: parsed.receipt.endpoint_pid,
        creator_pid: parsed.receipt.creator_pid,
        slot_generation: parsed.receipt.slot_generation,
        binding_generation: parsed.receipt.binding_generation,
        endpoint_delivery_generation: parsed.receipt.endpoint_delivery_generation,
        event_sequence: 1,
        payload_len: 896,
        reserved1: 0,
        event_digest,
        reserved2: [0; 24],
        body: [0; 896],
    }
}

fn build_handoff_v1(
    descriptor: ExecutionLifecycleEndpointDescriptorV1,
    selector: LinuxCompatDirectorySelectorV1,
    handoff_generation: u64,
) -> Result<LifecycleEndpointDescriptorHandoffV1, LinuxCompatDescriptorHandoffErrorV1> {
    validate_descriptor_v1(&descriptor)?;
    if !exact_pid_identity_is_valid_v1(selector.directory_owner_pid)
        || selector.directory_owner_pid == descriptor.endpoint_pid
        || selector.directory_generation == 0
        || handoff_generation == 0
    {
        return Err(LinuxCompatDescriptorHandoffErrorV1::InvalidDirectorySelector);
    }
    let mut request = LifecycleEndpointDescriptorHandoffV1 {
        version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 2],
        request_sender_pid: descriptor.endpoint_pid,
        directory_owner_pid: selector.directory_owner_pid,
        handoff_generation,
        directory_generation: selector.directory_generation,
        descriptor,
        handoff_digest: Digest256::zero(),
        reserved1: [0; 104],
    };
    request.handoff_digest = compute_handoff_digest_v1(&request);
    validate_handoff_v1(&request)?;
    Ok(request)
}

fn validate_handoff_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
    canonical_validate_handoff_v1(request)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidHandoff)
}

fn validate_handoff_ack_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> Result<(), LinuxCompatDescriptorHandoffErrorV1> {
    canonical_validate_handoff_ack_v1(request, ack)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidAck)
}

fn compute_handoff_digest_v1(request: &LifecycleEndpointDescriptorHandoffV1) -> Digest256 {
    canonical_handoff_digest_v1(request)
}

fn compute_handoff_ack_digest_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    ack: &LifecycleEndpointDescriptorHandoffAckV1,
) -> Digest256 {
    canonical_handoff_ack_digest_v1(request, ack)
}

fn decode_creation_binding_v1(
    bytes: &[u8],
) -> Result<ExecutionCreationBindingV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if bytes.len() != 104 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer);
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&bytes[56..72]);
    let binding = ExecutionCreationBindingV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        flags: get_u32(bytes, 4),
        transaction_generation: get_u64(bytes, 8),
        target_pid: get_u32(bytes, 16),
        initiator_pid: get_u32(bytes, 20),
        target_root: get_u64(bytes, 24),
        target_address_revision: get_u64(bytes, 32),
        endpoint_pid: get_u32(bytes, 40),
        reserved0: get_u32(bytes, 44),
        endpoint_binding_generation: get_u64(bytes, 48),
        registration_nonce: Correlation128::from_bytes(nonce),
        registration_digest: get_digest(bytes, 72),
    };
    validate_execution_creation_binding_v1(&binding)
        .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer)?;
    Ok(binding)
}

fn decode_policy_envelope_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecyclePolicyEnvelopeV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if bytes.len() != 512 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope);
    }
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    payload.copy_from_slice(&bytes[16..448]);
    let mut reserved1 = [0u8; 32];
    reserved1.copy_from_slice(&bytes[480..512]);
    Ok(ExecutionLifecyclePolicyEnvelopeV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        schema: get_u16(bytes, 4),
        operation: get_u16(bytes, 6),
        payload_len: get_u16(bytes, 8),
        acceptance_eligible: bytes[10],
        release_proof: bytes[11],
        reserved0: [bytes[12], bytes[13], bytes[14], bytes[15]],
        payload,
        envelope_digest: get_digest(bytes, 448),
        reserved1,
    })
}

fn decode_offer_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecycleOfferSubmitV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if bytes.len() != 704 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer);
    }
    let mut correlation = [0u8; 16];
    correlation.copy_from_slice(&bytes[24..40]);
    Ok(ExecutionLifecycleOfferSubmitV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        policy_schema: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        reserved0: [
            bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ],
        operation_sequence: get_u64(bytes, 16),
        correlation_nonce: Correlation128::from_bytes(correlation),
        endpoint_pid: get_u32(bytes, 40),
        reserved1: get_u32(bytes, 44),
        binding_generation: get_u64(bytes, 48),
        endpoint_role_digest: get_digest(bytes, 56),
        creation_binding: decode_creation_binding_v1(&bytes[88..192])?,
        policy_envelope: decode_policy_envelope_v1(&bytes[192..704])?,
    })
}

fn decode_mechanism_receipt_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecycleMechanismReceiptV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if bytes.len() != 192 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
    }
    let mut reserved1 = [0u8; 8];
    reserved1.copy_from_slice(&bytes[184..192]);
    Ok(ExecutionLifecycleMechanismReceiptV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        observed_closed_phase: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        reserved0: [
            bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ],
        slot_index: get_u32(bytes, 16),
        target_pid: get_u32(bytes, 20),
        endpoint_pid: get_u32(bytes, 24),
        creator_pid: get_u32(bytes, 28),
        slot_generation: get_u64(bytes, 32),
        binding_generation: get_u64(bytes, 40),
        endpoint_delivery_generation: get_u64(bytes, 48),
        transaction_generation: get_u64(bytes, 56),
        target_root: get_u64(bytes, 64),
        target_address_revision: get_u64(bytes, 72),
        offer_digest: get_digest(bytes, 80),
        endpoint_binding_digest: get_digest(bytes, 112),
        receipt_digest: get_digest(bytes, 144),
        target_address_space_incarnation: get_u64(bytes, 176),
        reserved1,
    })
}

fn encode_descriptor_v1(descriptor: &ExecutionLifecycleEndpointDescriptorV1) -> [u8; 88] {
    canonical_encode_descriptor_v1(descriptor)
}

fn decode_descriptor_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecycleEndpointDescriptorV1, LinuxCompatDescriptorHandoffErrorV1> {
    if bytes.len() != DESCRIPTOR_SIZE_V1 {
        return Err(LinuxCompatDescriptorHandoffErrorV1::InvalidDescriptor);
    }
    let mut exact = [0u8; DESCRIPTOR_SIZE_V1];
    exact.copy_from_slice(bytes);
    canonical_decode_descriptor_v1(&exact)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidDescriptor)
}

fn encode_handoff_v1(request: &LifecycleEndpointDescriptorHandoffV1) -> [u8; 256] {
    canonical_encode_handoff_v1(request)
}

fn decode_handoff_v1(
    bytes: &[u8; 256],
) -> Result<LifecycleEndpointDescriptorHandoffV1, LinuxCompatDescriptorHandoffErrorV1> {
    canonical_decode_handoff_v1(bytes)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidHandoff)
}

fn encode_handoff_ack_v1(ack: &LifecycleEndpointDescriptorHandoffAckV1) -> [u8; 192] {
    canonical_encode_handoff_ack_v1(ack)
}

fn decode_handoff_ack_v1(
    request: &LifecycleEndpointDescriptorHandoffV1,
    bytes: &[u8; 192],
) -> Result<LifecycleEndpointDescriptorHandoffAckV1, LinuxCompatDescriptorHandoffErrorV1> {
    canonical_decode_handoff_ack_v1(request, bytes)
        .map_err(|_| LinuxCompatDescriptorHandoffErrorV1::InvalidAck)
}

fn put_u16(out: &mut [u8], offset: usize, value: u16) {
    out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_digest(out: &mut [u8], offset: usize, value: Digest256) {
    out[offset..offset + 32].copy_from_slice(value.as_bytes());
}

fn get_u16(input: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([input[offset], input[offset + 1]])
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
    ])
}

fn get_u64(input: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
        input[offset + 4],
        input[offset + 5],
        input[offset + 6],
        input[offset + 7],
    ])
}

fn get_digest(input: &[u8], offset: usize) -> Digest256 {
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&input[offset..offset + 32]);
    Digest256::from_bytes(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCompatInvalidationRegistryActionV1 {
    AlreadyAbsent,
    ClearExact { slot: usize },
    QuarantineExact { slot: usize },
}

/// Registry half of one validated Kernel invalidation.  Construction only
/// reads while retaining the registry lock; dropping this owner is mutation
/// zero.  The only mutating method is the infallible suffix after the exact
/// Kernel ACK syscall succeeds.
#[must_use = "prepared invalidation must commit after exact ACK or drop mutation-free"]
struct LinuxCompatPreparedInvalidationRegistryOwnerV1<'a> {
    inner: Option<MutexGuard<'a, LinuxProcessLifecycleRegistryInnerV1>>,
    action: LinuxCompatInvalidationRegistryActionV1,
    decision: ExecutionLifecycleEndpointDecisionV1,
}

impl LinuxCompatPreparedInvalidationRegistryOwnerV1<'_> {
    fn decision(&self) -> ExecutionLifecycleEndpointDecisionV1 {
        self.decision
    }

    fn commit_infallible(mut self) {
        let Some(inner) = self.inner.as_mut() else {
            linux_compat_invalidation_fail_stop_v1();
        };
        match self.action {
            LinuxCompatInvalidationRegistryActionV1::AlreadyAbsent => {}
            LinuxCompatInvalidationRegistryActionV1::ClearExact { slot } => {
                inner.groups[slot] = LinuxProcessGroupRecordV1::vacant();
                inner.threads[slot] = LinuxThreadRecordV1::vacant();
            }
            LinuxCompatInvalidationRegistryActionV1::QuarantineExact { slot } => {
                inner.groups[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
                inner.threads[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
            }
        }
        drop(self.inner.take());
    }
}

impl Drop for LinuxCompatPreparedInvalidationRegistryOwnerV1<'_> {
    fn drop(&mut self) {
        // The preparation prefix performs no mutation, so unresolved Drop only
        // releases the exact registry snapshot lock.
        drop(self.inner.take());
    }
}

#[cold]
fn linux_compat_invalidation_fail_stop_v1() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

fn prepare_initial_process_invalidation_v1<'a>(
    registry: &'a LinuxProcessLifecycleRegistryV1,
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    delivery: &LinuxCompatProcessLifecycleInvalidationDeliveryV1,
) -> Result<
    LinuxCompatPreparedInvalidationRegistryOwnerV1<'a>,
    LinuxCompatProcessLifecycleOfferErrorV1,
> {
    validate_initial_process_invalidation_event_v1(binding_owner, delivery)?;
    let invalidation = delivery.invalidation;
    let target_domain = LinuxExecutionDomainIdentityV1::new(
        invalidation.target_root,
        invalidation.target_address_space_incarnation,
    )
    .ok_or(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)?;
    let inner = registry.inner.lock();
    let slot = pid_slot_v1(invalidation.target_pid);
    let group = inner.groups[slot];
    let leader = inner.threads[slot];
    // The target was never registered here: the slot is vacant, or still held
    // by the older process because of which this start was refused.
    let never_registered = [
        (group.state, group.leader_pid),
        (leader.state, leader.pid),
        (leader.state, leader.tgid),
    ]
    .iter()
    .all(|(state, pid)| {
        *state == LinuxProcessLifecycleStateV1::Vacant
            || is_dynamic_pid_v1(*pid)
                && abi::proc::pid_generation_v1(*pid)
                    < abi::proc::pid_generation_v1(invalidation.target_pid)
    });
    let target_has_non_vacant_thread = inner.threads.iter().any(|thread| {
        thread.state != LinuxProcessLifecycleStateV1::Vacant
            && thread.tgid == invalidation.target_pid
    });
    let both_present = group.state != LinuxProcessLifecycleStateV1::Vacant
        && leader.state != LinuxProcessLifecycleStateV1::Vacant;
    if !never_registered && !both_present {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
            LinuxProcessLifecycleErrorV1::StaleGeneration,
        ));
    }

    let permit_phase = matches!(
        invalidation.last_complete_transition,
        value if value == ExecutionLifecycleLastTransitionV1::PermitAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::PermitDelivered as u16
    );
    let (registry_generation, topology_sequence, action) = if never_registered {
        if permit_phase || target_has_non_vacant_thread {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::StaleGeneration,
            ));
        }
        (0, 0, LinuxCompatInvalidationRegistryActionV1::AlreadyAbsent)
    } else {
        let exact_identity = group.state == leader.state
            && group.leader_pid == invalidation.target_pid
            && leader.pid == invalidation.target_pid
            && leader.tgid == invalidation.target_pid
            && group.execution_domain == target_domain
            && leader.execution_domain == target_domain
            && group.authority_generation != 0
            && leader.group_authority_generation == group.authority_generation
            && leader.registration_generation == group.authority_generation
            && group.installation_topology_sequence != 0
            && leader.installation_topology_sequence == group.installation_topology_sequence
            && !inner.threads.iter().any(|thread| {
                thread.state != LinuxProcessLifecycleStateV1::Vacant
                    && thread.tgid == invalidation.target_pid
                    && thread.pid != invalidation.target_pid
            });
        if !exact_identity {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::StaleGeneration,
            ));
        }
        if permit_phase
            && (group.mechanism_generation == 0
                || leader.mechanism_generation != group.mechanism_generation
                || group.mechanism_plan_digest.is_zero()
                || leader.mechanism_plan_digest != group.mechanism_plan_digest)
        {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::PlanAckMismatch,
            ));
        }
        let action = if invalidation.target_disposition
            == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
        {
            LinuxCompatInvalidationRegistryActionV1::ClearExact { slot }
        } else {
            LinuxCompatInvalidationRegistryActionV1::QuarantineExact { slot }
        };
        let registry_identity = if permit_phase {
            (
                group.authority_generation,
                group.installation_topology_sequence,
            )
        } else {
            (0, 0)
        };
        (registry_identity.0, registry_identity.1, action)
    };
    let decision = build_initial_process_invalidation_ack_v1(
        delivery.event,
        invalidation,
        registry_generation,
        topology_sequence,
    )?;
    Ok(LinuxCompatPreparedInvalidationRegistryOwnerV1 {
        inner: Some(inner),
        action,
        decision,
    })
}

fn validate_initial_process_invalidation_event_v1(
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    delivery: &LinuxCompatProcessLifecycleInvalidationDeliveryV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let event = delivery.event;
    let invalidation = delivery.invalidation;
    let known_audience = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
        | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
    let offer_phase = matches!(
        invalidation.last_complete_transition,
        value if value == ExecutionLifecycleLastTransitionV1::OfferAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::OfferDelivered as u16
    );
    let permit_phase = matches!(
        invalidation.last_complete_transition,
        value if value == ExecutionLifecycleLastTransitionV1::PermitAvailable as u16
            || value == ExecutionLifecycleLastTransitionV1::PermitDelivered as u16
    );
    let pid_exit_reason_disposition = matches!(
        (invalidation.reason, invalidation.target_disposition),
        (reason, disposition)
            if reason == ExecutionLifecycleReasonV1::TargetTeardown as u16
                && disposition == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
    ) || matches!(
        (invalidation.reason, invalidation.target_disposition),
        (reason, disposition)
            if reason == ExecutionLifecycleReasonV1::CreatorLost as u16
                && disposition == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
    );
    let offer_reject_reason_disposition = invalidation.last_complete_transition
        == ExecutionLifecycleLastTransitionV1::OfferDelivered as u16
        && matches!(
            (invalidation.reason, invalidation.target_disposition),
            (
                reason,
                disposition,
            ) if matches!(
                reason,
                value if value == ExecutionLifecycleReasonV1::PolicyRejected as u16
                    || value == ExecutionLifecycleReasonV1::RegistryConflict as u16
                    || value == ExecutionLifecycleReasonV1::MechanismRejected as u16
                    || value == ExecutionLifecycleReasonV1::PayloadInvalid as u16
            ) && disposition == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
                || reason == ExecutionLifecycleReasonV1::TargetQuarantined as u16
                    && disposition == ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16
                || reason == ExecutionLifecycleReasonV1::TargetAbsent as u16
                    && disposition == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
        );
    let creator_lost_audience_is_exact = invalidation.reason
        != ExecutionLifecycleReasonV1::CreatorLost as u16
        || invalidation.audience_mask == EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
    let offer_reject_audience_is_exact =
        !offer_reject_reason_disposition || invalidation.audience_mask == known_audience;
    let encoded_invalidation = encode_execution_lifecycle_invalidation_v1(&invalidation);
    if delivery.resolved
        || delivery.identity
            != LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                event,
                invalidation,
            )
        || event.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || event.size != EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1
        || event.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || event.operation != ExecutionLifecycleOperationV1::InitialProcess as u16
        || event.acceptance_eligible != 0
        || event.release_proof != 0
        || event.reserved0 != [0; 6]
        || event.reserved1 != 0
        || event.reserved2 != [0; 24]
        || event.payload_len != EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as u32
        || event.slot_index as usize >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || event.endpoint_pid != binding_owner.descriptor().endpoint_pid
        || event.binding_generation != binding_owner.descriptor().binding_generation
        || event.event_sequence == 0
        || event.event_digest.is_zero()
        || event.body[..encoded_invalidation.len()] != encoded_invalidation[..]
        || event.body[encoded_invalidation.len()..]
            .iter()
            .any(|byte| *byte != 0)
        || invalidation.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || invalidation.size != EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1
        || invalidation.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || invalidation.acceptance_eligible != 0
        || invalidation.release_proof != 0
        || invalidation.reserved0 != [0; 64]
        || invalidation.slot_index != event.slot_index
        || invalidation.target_pid != event.target_pid
        || invalidation.creator_pid != event.creator_pid
        || invalidation.endpoint_pid != event.endpoint_pid
        || invalidation.slot_generation != event.slot_generation
        || invalidation.binding_generation != event.binding_generation
        || invalidation.endpoint_delivery_generation != event.endpoint_delivery_generation
        || invalidation.audience_mask == 0
        || invalidation.audience_mask & !known_audience != 0
        || invalidation.audience_mask & EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1 == 0
        || !creator_lost_audience_is_exact
        || !offer_reject_audience_is_exact
        || !pid_exit_reason_disposition && !offer_reject_reason_disposition
        || !offer_phase && !permit_phase
        || offer_phase && !invalidation.permit_digest.is_zero()
        || permit_phase && invalidation.permit_digest.is_zero()
        || !is_dynamic_pid_v1(invalidation.target_pid)
        || !exact_pid_identity_is_valid_v1(invalidation.creator_pid)
        || !exact_pid_identity_is_valid_v1(invalidation.endpoint_pid)
        || invalidation.target_pid == invalidation.creator_pid
        || invalidation.target_pid == invalidation.endpoint_pid
        || invalidation.creator_pid == invalidation.endpoint_pid
        || invalidation.slot_generation == 0
        || invalidation.binding_generation == 0
        || invalidation.endpoint_delivery_generation == 0
        || invalidation.invalidation_generation == 0
        || invalidation.target_address_revision == 0
        || invalidation.offer_digest.is_zero()
        || invalidation.invalidation_digest.is_zero()
        || (invalidation.audience_mask & EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1 != 0
            && invalidation.creator_delivery_generation == 0)
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }
    Ok(())
}

fn build_initial_process_invalidation_ack_v1(
    event: ExecutionLifecycleEndpointEventV1,
    invalidation: ExecutionLifecycleInvalidationV1,
    registry_generation: u64,
    topology_sequence: u64,
) -> Result<ExecutionLifecycleEndpointDecisionV1, LinuxCompatProcessLifecycleOfferErrorV1> {
    if (registry_generation == 0) != (topology_sequence == 0) {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }
    let mut decision = ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: ExecutionLifecycleDecisionKindV1::InvalidationAck as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        endpoint_pid: event.endpoint_pid,
        creator_pid: event.creator_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        registry_generation,
        topology_sequence,
        decision_reason: invalidation.reason,
        target_disposition: invalidation.target_disposition,
        reserved1: 0,
        offer_digest: invalidation.offer_digest,
        endpoint_event_digest: event.event_digest,
        mechanism_plan_or_invalidation_digest: invalidation.invalidation_digest,
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan: empty_mechanism_plan_envelope_v1(),
    };
    let context = ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDecision as u16,
        operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
        slot_index: event.slot_index,
        current_pid: event.endpoint_pid,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: 0,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest: event.event_digest,
        secondary_outer_digest: invalidation.invalidation_digest,
        reserved0: [0; 8],
    };
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(&decision, &context);
    abi::execution_lifecycle::validate_execution_lifecycle_endpoint_decision_v1(&decision)
        .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)?;
    Ok(decision)
}

/// Bounded endpoint custody of admitted vfork composite fences.
const LINUX_COMPAT_VFORK_COMPOSITE_CUSTODY_CAPACITY_V1: usize = 16;

const ADMITTED_RECEIPT_BYTES_V1: usize = EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1 as usize;

enum VforkBlocker {
    Child(LinuxProcessLiveIdentityV1),
    Full(LinuxProcessLiveIdentityV1, LinuxExecutionDomainIdentityV1),
}

/// Endpoint custody of admitted vfork composite fences. Each fence keeps
/// the parent and child TGID operation guards while sharing one root.
/// A completed image swap detaches the exact child into its new domain.
/// On exit without a swap, retire the child after observing its exit. A full table refuses the next vfork before any registry
/// step, and Drop quarantines every retained pair.
struct LinuxCompatVforkCompositeCustodyV1<'a> {
    shared_mode: LinuxForkChildAddressSpaceV1,
    waiting: alloc::vec::Vec<(
        VforkBlocker,
        LinuxCompatProcessLifecycleOfferDeliveryClaimV1,
    )>,
    fences:
        [Option<LinuxVforkCompositeFenceV1<'a>>; LINUX_COMPAT_VFORK_COMPOSITE_CUSTODY_CAPACITY_V1],
}

impl<'a> LinuxCompatVforkCompositeCustodyV1<'a> {
    const fn new() -> Self {
        Self {
            shared_mode: LinuxForkChildAddressSpaceV1::SharedRootVfork,
            waiting: alloc::vec::Vec::new(),
            fences: [const { None }; LINUX_COMPAT_VFORK_COMPOSITE_CUSTODY_CAPACITY_V1],
        }
    }

    /// The resident opts into bounded V2 only after binding its endpoint.
    const fn with_siblings() -> Self {
        let mut custody = Self::new();
        custody.shared_mode = LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2;
        custody
    }

    fn sibling_blocker(
        &self,
        parent: LinuxThreadLiveIdentityV1,
        domain: LinuxExecutionDomainIdentityV1,
    ) -> Option<VforkBlocker> {
        let owner = LinuxProcessLiveIdentityV1 {
            tgid: parent.tgid,
            authority_generation: parent.group_authority_generation,
            fence_epoch: parent.fence_epoch,
        };
        let mut sharing = 0;
        for fence in self.fences.iter().flatten() {
            if fence.parent() != owner || fence.execution_domain != domain {
                continue;
            }
            match fence.sibling_issuer {
                // The original pair contract parks an overlapping sibling.
                None if fence.calling_tid != parent.pid => {
                    return Some(VforkBlocker::Child(fence.child()));
                }
                // The caller can resume before the service receives its
                // child's swap. Wait only for that exact old child.
                Some(issuer) if issuer == parent => {
                    return Some(VforkBlocker::Child(fence.child()));
                }
                Some(_) => sharing += 1,
                None => {}
            }
        }
        (sharing == super::vfork_siblings::MAX_SIBLINGS)
            .then_some(VforkBlocker::Full(owner, domain))
    }

    fn unblock(&self, blocker: &VforkBlocker) -> bool {
        let mut active = self.fences.iter().flatten();
        match *blocker {
            VforkBlocker::Child(child) => !active.any(|f| f.child() == child),
            VforkBlocker::Full(owner, domain) => {
                active
                    .filter(|f| f.parent() == owner && f.execution_domain == domain)
                    .count()
                    < super::vfork_siblings::MAX_SIBLINGS
            }
        }
    }

    // The kernel keeps the delivered slot and its closed child. The endpoint
    // moves its original claim here so independent offers, image commits and
    // exit notifications can all continue through the ordinary resident poll.
    fn park_sibling(
        &mut self,
        port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
        blocker: VforkBlocker,
        claim: LinuxCompatProcessLifecycleOfferDeliveryClaimV1,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
        let id = claim.delivery_identity;
        let slot = port.active_offer_slot();
        if *slot != Some(id) || claim.resolved {
            port.invalidate_thread_clone_offer(id);
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
        }
        *slot = None;
        self.waiting.push((blocker, claim));
        Ok(())
    }

    fn resume_ready(
        &mut self,
        port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
    ) -> Result<
        Option<LinuxCompatProcessLifecycleEndpointDeliveryV1>,
        LinuxCompatProcessLifecycleOfferErrorV1,
    > {
        let Some(i) = self
            .waiting
            .iter()
            .position(|(blocker, _)| self.unblock(blocker))
        else {
            return Ok(None);
        };
        let slot = port.active_offer_slot();
        if slot.is_some() {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        let (_, claim) = self.waiting.remove(i);
        *slot = Some(claim.delivery_identity);
        Ok(Some(LinuxCompatProcessLifecycleEndpointDeliveryV1::Offer(
            claim,
        )))
    }

    fn cancel_invalidated(&mut self, invalidation: &ExecutionLifecycleInvalidationV1) {
        self.waiting.retain(|(_, claim)| {
            let id = claim.delivery_identity;
            !(id.slot_index == invalidation.slot_index
                && id.slot_generation == invalidation.slot_generation
                && id.target_pid == invalidation.target_pid
                && id.creator_pid == invalidation.creator_pid
                && id.endpoint_pid == invalidation.endpoint_pid
                && id.binding_generation == invalidation.binding_generation
                && claim.offer_digest == invalidation.offer_digest)
        });
    }

    fn has_vacancy(&self) -> bool {
        self.fences.iter().any(Option::is_none)
    }

    fn retain(
        &mut self,
        fence: LinuxVforkCompositeFenceV1<'a>,
    ) -> Result<(), LinuxVforkCompositeFenceV1<'a>> {
        match self.fences.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) => {
                *slot = Some(fence);
                Ok(())
            }
            None => Err(fence),
        }
    }

    /// The Kernel swapped the program image of `pid`. A vfork child leaves its
    /// parent's address space; any other process must be a single thread. The
    /// record is refused unless it names the address space the process had.
    fn rebind_after_image_swap(
        &mut self,
        registry: &LinuxProcessLifecycleRegistryV1,
        pid: u32,
        old: LinuxExecutionDomainIdentityV1,
        new: LinuxExecutionDomainIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let child = |fence: &LinuxVforkCompositeFenceV1<'_>| fence.child().tgid() == pid;
        let Some(slot) = self
            .fences
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(child))
        else {
            return registry.rebind_single_leader_after_exec(pid, old, new);
        };
        slot.take_if(|fence| fence.execution_domain == old && new != old)
            .ok_or(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)?
            .release_on_child_exec(new)
    }

    fn release_exited_children_v1(&mut self) {
        self.release_exited_children_with(crate::syscall::observe_exit_status);
    }

    /// Releases each fence whose vfork child the Kernel reports exactly exited
    /// (an exit status, or the exact full PID absent). A live or unknown
    /// answer keeps the fence; a pair that no longer revalidates is
    /// quarantined by the fence's Drop.
    fn release_exited_children_with(
        &mut self,
        observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) {
        let _ = self.release_exited_matching(|_| true, observe);
    }

    fn release_exited_matching(
        &mut self,
        applies: impl Fn(&LinuxVforkCompositeFenceV1<'a>) -> bool,
        mut observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let mut result = Ok(());
        for slot in self.fences.iter_mut() {
            let Some(fence) = slot.as_ref().filter(|f| applies(f)) else {
                continue;
            };
            match observe(fence.child_leader().pid()) {
                Ok(Some(_)) | Err(crate::Error::NotFound) => {}
                _ => continue,
            }
            if let Some(fence) = slot.take() {
                result = result.and(fence.release_and_retire_exited_child());
            }
        }
        result
    }

    #[cfg(feature = "linux-compat-server")]
    fn consume_swap(
        &mut self,
        swap: crate::server::image_build::CompletedImageSwap,
    ) -> LinuxCompatResult<()> {
        let swap = swap.consume();
        let old = LinuxExecutionDomainIdentityV1::new(swap.old_root, swap.old_incarnation)
            .ok_or(Error::InvalidArgument)?;
        let new = LinuxExecutionDomainIdentityV1::new(swap.new_root, swap.new_incarnation)
            .ok_or(Error::InvalidArgument)?;
        self.swapped(swap.pid, old, new, crate::syscall::observe_exit_status)
    }

    /// One completed swap of `pid`. A short program may have run and ended,
    /// and its records been let go for another offer, before its swap is read
    /// here: nothing is left to move, and every other program still needs
    /// this server.
    #[cfg(any(test, feature = "linux-compat-server"))]
    fn swapped(
        &mut self,
        pid: u32,
        old: LinuxExecutionDomainIdentityV1,
        new: LinuxExecutionDomainIdentityV1,
        mut observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) -> crate::Result<()> {
        if old == new || !old.is_valid() || !new.is_valid() {
            return Err(crate::Error::InvalidArgument);
        }
        // A leader may exec immediately after wait, without another
        // clone offer. Its last shared child can have exited without
        // replacing its image. Only the full parent identity and exact
        // outgoing domain authorize this observation. A live or unknown
        // child still prevents the leader from moving.
        self.release_exited_matching(
            |f| f.parent().tgid() == pid && f.execution_domain == old,
            &mut observe,
        )
        .map_err(|_| crate::Error::InvalidArgument)?;
        let moved = self.rebind_after_image_swap(
            super::linux_process_lifecycle_registry_v1(),
            pid,
            old,
            new,
        );
        use super::LinuxProcessLifecycleErrorV1::{NotLiveOwned, StaleGeneration};
        match moved {
            Ok(()) => Ok(()),
            Err(NotLiveOwned | StaleGeneration)
                if matches!(observe(pid), Ok(Some(_)) | Err(crate::Error::NotFound)) =>
            {
                Ok(())
            }
            Err(_) => Err(crate::Error::InvalidArgument),
        }
    }

    #[cfg(test)]
    fn retained(&self) -> usize {
        self.fences.iter().filter(|slot| slot.is_some()).count()
    }
}

/// Kernel verdict for one submitted ThreadClone decision (628).
#[must_use = "a ThreadClone Kernel verdict must resolve the exact registration owner"]
enum LinuxCompatThreadCloneKernelVerdictV1 {
    /// Permit accepted: the Kernel built the child, installed the permit,
    /// committed admission and made the child runnable in the same call, and
    /// wrote the exact admitted receipt to the decision output.
    Admitted(ExecutionLifecycleAdmittedReceiptV1),
    /// Permit refused before installation with this errno; the offer stays
    /// delivered and must be answered by one Reject carrying it.
    Refused(LinuxCloneErrnoV1),
    /// Reject accepted; the Kernel publishes the matching invalidation.
    Accepted,
}

/// A served ThreadClone refusal: one Reject carrying a Linux errno.
#[derive(Clone, Copy)]
struct LinuxCompatThreadCloneRefusalV1 {
    reason: LinuxCompatThreadCloneRejectReasonV1,
    errno: LinuxCloneErrnoV1,
}

const LINUX_COMPAT_THREAD_CLONE_REGISTRY_REFUSAL_V1: LinuxCompatThreadCloneRefusalV1 =
    LinuxCompatThreadCloneRefusalV1 {
        reason: LinuxCompatThreadCloneRejectReasonV1::RegistryConflict,
        errno: LinuxCloneErrnoV1::EAGAIN,
    };

const LINUX_COMPAT_THREAD_CLONE_PLAN_REFUSAL_V1: LinuxCompatThreadCloneRefusalV1 =
    LinuxCompatThreadCloneRefusalV1 {
        reason: LinuxCompatThreadCloneRejectReasonV1::MechanismRejected,
        errno: LinuxCloneErrnoV1::EINVAL,
    };

#[must_use = "a ThreadClone preparation failure must reject or close the delivery"]
enum LinuxCompatThreadClonePrepareFailureV1 {
    /// Linux policy or registry refusal; no registry custody is retained.
    WaitForSibling(VforkBlocker),
    Refused(LinuxCompatThreadCloneRefusalV1),
    /// The Kernel-filled payload is not mechanically valid: never a Linux
    /// verdict, so the delivery closes without a decision.
    Malformed(LinuxCompatProcessLifecycleOfferErrorV1),
}

/// One ThreadClone registration before submission, per address-space shape.
#[must_use = "dropping a prepared clone registration rolls it back exactly"]
enum LinuxCompatThreadClonePreparedV1<'a> {
    Thread(LinuxThreadRegistrationPreSubmitV1<'a>),
    ForkChild(LinuxForkChildRegistrationPreSubmitV1<'a>),
}

impl<'a> LinuxCompatThreadClonePreparedV1<'a> {
    fn registry_identity(&self) -> Option<(u64, u64)> {
        match self {
            Self::Thread(prepared) => prepared
                .request
                .map(|request| (request.registration_nonce, request.topology_sequence)),
            Self::ForkChild(prepared) => prepared
                .request
                .map(|request| (request.registration_nonce, request.topology_sequence)),
        }
    }

    /// The sole transition that mints the non-Copy clone mechanism receipts.
    /// Its caller has validated the delivery claim's exact identity and opaque
    /// Kernel receipt custody; the receipt binds the exact Kernel slot
    /// generation because a ThreadClone has no creation transaction.
    fn commit_pending_after_custody(
        self,
        mechanism_generation: u64,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxCompatThreadClonePendingV1<'a>, LinuxProcessLifecycleErrorV1> {
        match self {
            Self::Thread(prepared) => {
                let submitted = prepared.into_submission();
                let receipt = LinuxThreadMechanismReceiptV1 {
                    request: submitted.request(),
                    mechanism_generation,
                };
                submitted
                    .commit_pending_ack(receipt, plan_ack)
                    .map(LinuxCompatThreadClonePendingV1::Thread)
            }
            Self::ForkChild(prepared) => {
                let submitted = prepared.into_fork_child_submission();
                let receipt = LinuxForkChildMechanismReceiptV1 {
                    request: submitted.request(),
                    mechanism_generation,
                };
                submitted
                    .commit_pending_ack(receipt, plan_ack)
                    .map(LinuxCompatThreadClonePendingV1::ForkChild)
            }
        }
    }
}

/// One ThreadClone registration pending its plan ACK. Drop quarantines it.
#[must_use = "a pending clone registration must be admitted or retired exactly"]
enum LinuxCompatThreadClonePendingV1<'a> {
    Thread(LinuxThreadLiveOwnedPendingAckV1<'a>),
    ForkChild(LinuxForkChildLiveOwnedPendingAckV1<'a>),
}

impl<'a> LinuxCompatThreadClonePendingV1<'a> {
    /// Retires the exact pending registration only after the Kernel refused
    /// its permit and accepted the endpoint's Reject.
    fn retire_after_rejected_permit(self) -> Result<(), LinuxProcessLifecycleErrorV1> {
        match self {
            Self::Thread(pending) => pending.retire_refused_plan(),
            Self::ForkChild(pending) => pending.retire_refused_plan(),
        }
    }

    /// The exact admitted receipt is the plan ACK and the Kernel result at
    /// once: publish the registration, bind the child's actual execution
    /// identity, and release the group guard, or retain the vfork composite
    /// fence until the child's exact exec or exit.
    fn admit_exact_receipt(
        self,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
        child_domain: LinuxExecutionDomainIdentityV1,
        vfork_custody: &mut LinuxCompatVforkCompositeCustodyV1<'a>,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
        let result = LinuxCloneKernelResultV1 {
            plan_ack,
            outcome: LinuxCloneKernelOutcomeV1::Admitted { child_domain },
        };
        let stale = LinuxCompatProcessLifecycleOfferErrorV1::Registry(
            LinuxProcessLifecycleErrorV1::StaleGeneration,
        );
        match self {
            Self::Thread(pending) => match pending
                .acknowledge_exact_plan(plan_ack)?
                .complete_kernel_result(result)?
            {
                LinuxThreadCloneCompletionV1::Admitted(_) => Ok(()),
                LinuxThreadCloneCompletionV1::Retired
                | LinuxThreadCloneCompletionV1::Quarantined => Err(stale),
            },
            Self::ForkChild(pending) => match pending
                .acknowledge_exact_plan(plan_ack)?
                .complete_kernel_result(result)?
            {
                LinuxForkChildCompletionV1::CopyOnWriteAdmitted { .. } => Ok(()),
                LinuxForkChildCompletionV1::SharedRootAdmitted(fence) => {
                    vfork_custody.retain(fence).map_err(|unretained| {
                        drop(unretained);
                        LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                            LinuxProcessLifecycleErrorV1::SharedExecutionDomain,
                        )
                    })
                }
                LinuxForkChildCompletionV1::Retired | LinuxForkChildCompletionV1::Quarantined => {
                    Err(stale)
                }
            },
        }
    }
}

fn thread_clone_offer_error_v1(
    error: LinuxCompatThreadCloneOfferErrorV1,
) -> LinuxCompatProcessLifecycleOfferErrorV1 {
    match error {
        LinuxCompatThreadCloneOfferErrorV1::InvalidEvent => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent
        }
        LinuxCompatThreadCloneOfferErrorV1::WrongEndpointBinding => {
            LinuxCompatProcessLifecycleOfferErrorV1::WrongEndpointBinding
        }
        LinuxCompatThreadCloneOfferErrorV1::InvalidOffer => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer
        }
        LinuxCompatThreadCloneOfferErrorV1::InvalidPolicyEnvelope => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope
        }
        LinuxCompatThreadCloneOfferErrorV1::InvalidPolicyPayload => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyPayload
        }
        LinuxCompatThreadCloneOfferErrorV1::InvalidMechanismReceipt => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt
        }
        LinuxCompatThreadCloneOfferErrorV1::InvalidMechanismPlan => {
            LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismPlan
        }
    }
}

/// Policy and registration half of one parsed ThreadClone offer: registry
/// parent facts, the Linux clone plan, the exact thread or child-group
/// registration, and its Permit decision. A refusal returns before any
/// retained registry mutation (a dropped pre-submit owner rolls back exactly).
fn prepare_thread_clone_registration_v1<'a>(
    registry: &'a LinuxProcessLifecycleRegistryV1,
    vfork_custody: &LinuxCompatVforkCompositeCustodyV1<'a>,
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
) -> Result<
    (
        LinuxCompatThreadClonePreparedV1<'a>,
        ExecutionLifecycleEndpointDecisionV1,
        LinuxLifecyclePlanAckIdentityV1,
    ),
    LinuxCompatThreadClonePrepareFailureV1,
> {
    let registry_refusal = LINUX_COMPAT_THREAD_CLONE_REGISTRY_REFUSAL_V1;
    let plan_refusal = LINUX_COMPAT_THREAD_CLONE_PLAN_REFUSAL_V1;
    registry
        .adopt_orphans_in_recycled_slot_with(
            parsed.child_pid(),
            crate::syscall::observe_exit_status,
        )
        .map_err(|_| LinuxCompatThreadClonePrepareFailureV1::Refused(registry_refusal))?;
    let Ok(facts) = registry.clone_parent_facts(parsed.parent_pid()) else {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    };
    let (parent, parent_group_parent, parent_domain) = facts;
    let policy = match plan_linux_clone_v1(
        parsed.policy_payload(),
        LinuxCloneParentFactsV1 {
            parent_tgid: parent.tgid,
            parent_group_parent,
        },
    ) {
        Ok(policy) => policy,
        Err(LinuxClonePlanErrorV1::Errno(errno)) => {
            return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
                LinuxCompatThreadCloneRefusalV1 {
                    reason: LinuxCompatThreadCloneRejectReasonV1::PolicyRejected,
                    errno,
                },
            ));
        }
        Err(LinuxClonePlanErrorV1::InvalidParentFacts) => {
            return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
                registry_refusal,
            ));
        }
        Err(LinuxClonePlanErrorV1::MalformedPayload(_)) => {
            return Err(LinuxCompatThreadClonePrepareFailureV1::Malformed(
                LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyPayload,
            ));
        }
    };
    let mode = policy.address_space_mode();
    // Even a private fork out of a just-replaced vfork image needs
    // the correct current parent. Its own root still arrives on admission.
    let captured = parsed.policy_payload();
    if LinuxExecutionDomainIdentityV1::new(
        captured.parent_root,
        captured.parent_address_space_incarnation,
    ) != Some(parent_domain)
    {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    }
    if mode == ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup && !vfork_custody.has_vacancy() {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    }
    // The Kernel reserved the child in a released slot: an exited older
    // thread or process left there is retired before the slot is registered
    // again, whatever kind of execution the clone creates.
    if registry
        .reclaim_released_slot_v1(parsed.child_pid())
        .is_err()
    {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    }
    let prepared = if mode == ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup {
        registry
            .begin_thread_registration(parent, parsed.child_pid(), policy.clear_child_tid_addr())
            .map(LinuxCompatThreadClonePreparedV1::Thread)
    } else {
        registry
            .begin_fork_child_registration(LinuxForkChildRegistrationPolicyV1 {
                parent,
                child_pid: parsed.child_pid(),
                clear_child_tid: policy.clear_child_tid_addr(),
                address_space: if mode == ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup {
                    vfork_custody.shared_mode
                } else {
                    LinuxForkChildAddressSpaceV1::CopyOnWrite
                },
            })
            .map(LinuxCompatThreadClonePreparedV1::ForkChild)
    };
    let prepared = prepared.map_err(|error| {
        if error == LinuxProcessLifecycleErrorV1::SharedExecutionDomain
            && mode == ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup
            && let Some(blocker) = vfork_custody.sibling_blocker(parent, parent_domain)
        {
            return LinuxCompatThreadClonePrepareFailureV1::WaitForSibling(blocker);
        }
        LinuxCompatThreadClonePrepareFailureV1::Refused(registry_refusal)
    })?;
    // The registration now holds the parent group's operation guard (and a
    // thread's Installing child blocks reparenting): the facts the plan was
    // built from must still be exact before the plan is published.
    if registry.clone_parent_facts(parsed.parent_pid()) != Ok(facts) {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    }
    let Some((registry_generation, topology_sequence)) = prepared.registry_identity() else {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            registry_refusal,
        ));
    };
    let Ok(plan) = policy
        .to_mechanism_plan_payload(parsed.plan_correlation(registry_generation, topology_sequence))
    else {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            plan_refusal,
        ));
    };
    let Ok(decision) = build_thread_clone_permit_decision_v1(parsed, &plan) else {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            plan_refusal,
        ));
    };
    let Some(plan_ack) = LinuxLifecyclePlanAckIdentityV1::new(
        parsed.child_pid(),
        registry_generation,
        topology_sequence,
        parsed.mechanism_generation(),
        decision.mechanism_plan.envelope_digest,
    ) else {
        return Err(LinuxCompatThreadClonePrepareFailureV1::Refused(
            plan_refusal,
        ));
    };
    Ok((prepared, decision, plan_ack))
}

/// Publishes the single Reject for one ThreadClone offer.
fn reject_thread_clone_offer_v1(
    port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
    identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
    refusal: LinuxCompatThreadCloneRefusalV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let decision = build_thread_clone_reject_decision_v1(parsed, refusal.reason, refusal.errno);
    match port.submit_thread_clone_decision(decision)? {
        LinuxCompatThreadCloneKernelVerdictV1::Accepted => Ok(()),
        LinuxCompatThreadCloneKernelVerdictV1::Admitted(_)
        | LinuxCompatThreadCloneKernelVerdictV1::Refused(_) => {
            port.invalidate_thread_clone_offer(identity);
            Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
        }
    }
}

/// Private ThreadClone serve facade (A4.2, section 7.2): the single
/// production origin of the clone planner, the ThreadClone codec and the
/// clone registry owners. It validates the complete copied offer and its
/// Kernel receipt custody before any registry step, answers with exactly one
/// Permit or Reject, and applies the Kernel verdict: an admitted receipt binds
/// the child's actual execution identity; a refused Permit is rejected with
/// the Kernel errno and only then retires the pending registration. Every
/// unknown outcome quarantines through the pending owner's Drop.
fn serve_one_thread_clone_offer_v1<'a>(
    port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
    registry: &'a LinuxProcessLifecycleRegistryV1,
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    vfork_custody: &mut LinuxCompatVforkCompositeCustodyV1<'a>,
    claim: LinuxCompatProcessLifecycleOfferDeliveryClaimV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let identity = claim.delivery_identity;
    // Exited vfork children release their fences before this offer is planned.
    vfork_custody.release_exited_children_v1();
    let parsed = match parse_thread_clone_offer_event_v1(&binding_owner.descriptor(), &claim.event)
    {
        Ok(parsed) => parsed,
        Err(error) => {
            port.invalidate_thread_clone_offer(identity);
            return Err(thread_clone_offer_error_v1(error));
        }
    };
    let receipt = *parsed.mechanism_receipt();
    if claim.resolved
        || identity
            != LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
                claim.event,
                receipt,
            )
        || claim.kernel_receipt.receipt != receipt
    {
        port.invalidate_thread_clone_offer(identity);
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
    }
    // A new image can run and issue this clone between the normal poll
    // of completed swaps and the dequeue above. The kernel publishes
    // the old/new record before entering that image. Only those records
    // may rebind the registry. The captured root is a comparison, never
    // authority. Stop on equality, an empty inbox or one full FIFO.
    let captured = parsed.policy_payload();
    let expected = LinuxExecutionDomainIdentityV1::new(
        captured.parent_root,
        captured.parent_address_space_incarnation,
    );
    if vfork_custody.shared_mode == LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2
        && let Some(expected) = expected
    {
        for _ in 0..abi::image_replacement::SWAPPED_CAPACITY_V2 {
            let Ok((_, _, domain)) = registry.clone_parent_facts(parsed.parent_pid()) else {
                break;
            };
            if domain == expected {
                break;
            }
            match port.consume_preceding_swap(vfork_custody) {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    port.invalidate_thread_clone_offer(identity);
                    return Err(error);
                }
            }
        }
    }
    let (prepared, decision, plan_ack) =
        match prepare_thread_clone_registration_v1(registry, vfork_custody, &parsed) {
            Ok(prepared) => prepared,
            Err(LinuxCompatThreadClonePrepareFailureV1::WaitForSibling(blocker)) => {
                if vfork_custody.waiting.len() >= LINUX_COMPAT_VFORK_COMPOSITE_CUSTODY_CAPACITY_V1
                    || vfork_custody.waiting.try_reserve(1).is_err()
                {
                    return reject_thread_clone_offer_v1(
                        port,
                        identity,
                        &parsed,
                        LINUX_COMPAT_THREAD_CLONE_REGISTRY_REFUSAL_V1,
                    );
                }
                return vfork_custody.park_sibling(port, blocker, claim);
            }
            Err(LinuxCompatThreadClonePrepareFailureV1::Refused(refusal)) => {
                return reject_thread_clone_offer_v1(port, identity, &parsed, refusal);
            }
            Err(LinuxCompatThreadClonePrepareFailureV1::Malformed(error)) => {
                port.invalidate_thread_clone_offer(identity);
                return Err(error);
            }
        };
    let pending =
        match prepared.commit_pending_after_custody(parsed.mechanism_generation(), plan_ack) {
            Ok(pending) => pending,
            Err(error) => {
                // The Submitted owner quarantined its exact registration; the
                // parked parent still receives one registry-conflict Reject.
                reject_thread_clone_offer_v1(
                    port,
                    identity,
                    &parsed,
                    LINUX_COMPAT_THREAD_CLONE_REGISTRY_REFUSAL_V1,
                )?;
                return Err(error.into());
            }
        };
    match port.submit_thread_clone_decision(decision)? {
        LinuxCompatThreadCloneKernelVerdictV1::Admitted(admitted) => {
            let child_domain = validate_thread_clone_admitted_receipt_v1(&decision, &admitted)
                .ok()
                .and_then(|child| {
                    LinuxExecutionDomainIdentityV1::new(
                        child.child_root,
                        child.child_address_space_incarnation,
                    )
                });
            let Some(child_domain) = child_domain else {
                // The child is runnable but its receipt cannot bind the
                // registration: quarantine it and close the endpoint.
                drop(pending);
                port.invalidate_thread_clone_offer(identity);
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
            };
            pending.admit_exact_receipt(plan_ack, child_domain, vfork_custody)
        }
        LinuxCompatThreadCloneKernelVerdictV1::Refused(errno) => {
            reject_thread_clone_offer_v1(
                port,
                identity,
                &parsed,
                LinuxCompatThreadCloneRefusalV1 {
                    reason: LinuxCompatThreadCloneRejectReasonV1::MechanismRejected,
                    errno,
                },
            )?;
            pending.retire_after_rejected_permit().map_err(Into::into)
        }
        LinuxCompatThreadCloneKernelVerdictV1::Accepted => {
            drop(pending);
            port.invalidate_thread_clone_offer(identity);
            Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
        }
    }
}

/// LinuxCompat resolves every ThreadClone offer inside one serve and retains
/// no clone registration across endpoint events. A ThreadClone invalidation
/// (always before any permit) therefore finds the reserved child absent or
/// already quarantined, whether it names a closed or an unknown outcome; any
/// other custody of that exact child is stale and fails closed without ACK.
fn validate_thread_clone_invalidation_registry_v1(
    registry: &LinuxProcessLifecycleRegistryV1,
    parsed: &LinuxCompatParsedThreadCloneInvalidationV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let child_pid = parsed.child_pid();
    let inner = registry.inner.lock();
    let slot = pid_slot_v1(child_pid);
    let group = inner.groups[slot];
    let thread = inner.threads[slot];
    let retains_custody = |state: LinuxProcessLifecycleStateV1| {
        state != LinuxProcessLifecycleStateV1::Vacant
            && state != LinuxProcessLifecycleStateV1::Quarantined
    };
    if (group.leader_pid == child_pid && retains_custody(group.state))
        || (thread.pid == child_pid && retains_custody(thread.state))
        || inner.threads.iter().any(|member| {
            member.state != LinuxProcessLifecycleStateV1::Vacant
                && member.tgid == child_pid
                && member.pid != child_pid
        })
    {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
            LinuxProcessLifecycleErrorV1::StaleGeneration,
        ));
    }
    Ok(())
}

/// Private ThreadClone invalidation path: full validation of the copied
/// event, the registry custody check above, then the exact InvalidationAck.
fn serve_one_thread_clone_invalidation_v1(
    port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
    registry: &LinuxProcessLifecycleRegistryV1,
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    delivery: LinuxCompatProcessLifecycleInvalidationDeliveryV1,
) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
    let parsed = match parse_thread_clone_invalidation_event_v1(
        &binding_owner.descriptor(),
        &delivery.event,
    ) {
        Ok(parsed) => parsed,
        Err(error) => {
            port.invalidate_invalidation_delivery(delivery);
            return Err(thread_clone_offer_error_v1(error));
        }
    };
    if delivery.resolved
        || *parsed.invalidation() != delivery.invalidation
        || delivery.identity
            != LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                delivery.event,
                delivery.invalidation,
            )
    {
        port.invalidate_invalidation_delivery(delivery);
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
    }
    let decision = match build_thread_clone_invalidation_ack_v1(&parsed) {
        Ok(decision) => decision,
        Err(error) => {
            port.invalidate_invalidation_delivery(delivery);
            return Err(thread_clone_offer_error_v1(error));
        }
    };
    if let Err(error) = validate_thread_clone_invalidation_registry_v1(registry, &parsed) {
        port.invalidate_invalidation_delivery(delivery);
        return Err(error);
    }
    if let Err(error) = port.submit_exact_invalidation_ack(&delivery, decision) {
        port.invalidate_invalidation_delivery(delivery);
        return Err(error);
    }
    Ok(())
}

pub(crate) struct LinuxCompatExecutionLifecycleProductionV1 {
    binding_owner: LinuxCompatExecutionLifecycleBindingOwnerV1,
    descriptor_sender: LinuxCompatDescriptorHandoffSenderV1,
    descriptor_request_consumed: bool,
    home_offer_consumed: bool,
    descriptor_ack_claim: Option<LinuxCompatProductionDescriptorAckClaimV1>,
    descriptor_completion: Option<LinuxCompatDescriptorHandoffCompletionV1>,
    transport: LifecycleServiceAdmissionRuntimeV1,
    endpoint_port: LinuxCompatKernelExecutionLifecycleEndpointPortV1,
    vfork_custody: LinuxCompatVforkCompositeCustodyV1<'static>,
}

impl LinuxCompatExecutionLifecycleProductionV1 {
    pub(crate) fn activate(server_pid: u32) -> LinuxCompatResult<Self> {
        let mut transport = activate_current_lifecycle_service_admission_v1()
            .map_err(map_spsc_error_to_linux_compat_v1)?;
        if transport.local_role()
            != abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1::Producer
            || transport.local_pid() != server_pid
        {
            return Err(Error::InvalidArgument);
        }
        let launch =
            LinuxCompatExecutionLifecycleLaunchCustodyV1::from_verified_transport(&transport)
                .ok_or(Error::InvalidArgument)?;
        let request = ExecutionLifecycleEndpointBindRequestV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_role_digest: launch.endpoint_role_digest,
        };
        let binding_owner = bind_execution_lifecycle_endpoint_production_v1(request)
            .map_err(|error| map_descriptor_error_to_linux_compat_v1(error))?;
        if binding_owner.descriptor().endpoint_pid != server_pid {
            return Err(Error::InvalidArgument);
        }
        let mut descriptor_sender = LinuxCompatDescriptorHandoffSenderV1::new();
        let handoff = descriptor_sender
            .begin_handoff_record(&binding_owner, launch.directory)
            .map_err(map_descriptor_error_to_linux_compat_v1)?;
        transport
            .try_send(&encode_handoff_v1(&handoff))
            .map_err(map_spsc_error_to_linux_compat_v1)?;
        let endpoint_port =
            LinuxCompatKernelExecutionLifecycleEndpointPortV1::new(binding_owner.descriptor());
        Ok(Self {
            binding_owner,
            descriptor_sender,
            descriptor_request_consumed: false,
            home_offer_consumed: false,
            descriptor_ack_claim: None,
            descriptor_completion: None,
            transport,
            endpoint_port,
            vfork_custody: LinuxCompatVforkCompositeCustodyV1::with_siblings(),
        })
    }

    /// exec in the libOS (DESIGN-EXEC-1210 4 節): the Kernel's record of a
    /// completed swap of `pid` (652 TAKE_SWAPPED, which the resident takes
    /// on the same poll, before the lifecycle offers that may follow it)
    /// moves the lifecycle into the new domain: a vfork child's
    /// fence is released into its new domain, else the single leader is
    /// rebound. `old` and `new` are the root and incarnation before and
    /// after the swap.
    #[cfg(feature = "linux-compat-server")]
    pub(crate) fn consume_image_swapped(
        &mut self,
        swap: crate::server::image_build::CompletedImageSwap,
    ) -> LinuxCompatResult<()> {
        if !self.descriptor_handoff_complete() {
            return Err(Error::InvalidArgument);
        }
        self.vfork_custody.consume_swap(swap)
    }

    pub(crate) fn descriptor_handoff_complete(&self) -> bool {
        !self.endpoint_port.terminal_failure
            && self
                .descriptor_completion
                .as_ref()
                .is_some_and(|completion| {
                    completion.descriptor() == self.binding_owner.descriptor()
                })
    }

    pub(crate) fn serve_once(&mut self) -> LinuxCompatResult<usize> {
        let mut progress = 0usize;
        if self.descriptor_completion.is_none() {
            let mut observation = self
                .transport
                .drive()
                .map_err(map_spsc_error_to_linux_compat_v1)?;
            if let Some(completion) = observation.take_outbound_completion() {
                if self.descriptor_request_consumed
                    || !self.descriptor_request_completion_matches_v1(&completion)
                {
                    self.endpoint_port.terminal_failure = true;
                    return Err(Error::InvalidArgument);
                }
                self.descriptor_request_consumed = true;
                progress = progress.saturating_add(1);
            }
            if let Some(inbound) = observation.take_inbound() {
                if self.descriptor_ack_claim.is_some() {
                    self.endpoint_port.terminal_failure = true;
                    return Err(Error::InvalidArgument);
                }
                let ack_bytes: &[u8; HANDOFF_ACK_SIZE_V1] = inbound
                    .payload()
                    .try_into()
                    .map_err(|_| Error::InvalidArgument)?;
                let ack = decode_handoff_ack_v1(
                    self.descriptor_sender
                        .retained
                        .as_ref()
                        .map(|retained| &retained.request)
                        .ok_or(Error::InvalidArgument)?,
                    ack_bytes,
                )
                .map_err(map_descriptor_error_to_linux_compat_v1)?;
                let claim = self
                    .descriptor_sender
                    .stage_production_ack(&self.binding_owner, ack)
                    .map_err(map_descriptor_error_to_linux_compat_v1)?;
                if let Err(error) = self.transport.complete_inbound(inbound) {
                    self.descriptor_sender.restore_staged_production_ack(&claim);
                    return Err(map_spsc_error_to_linux_compat_v1(error));
                }
                self.descriptor_ack_claim = Some(claim);
                progress = progress.saturating_add(1);
            }
            if self.descriptor_request_consumed {
                if let Some(claim) = self.descriptor_ack_claim.take() {
                    let completion = self
                        .descriptor_sender
                        .complete_staged_production_ack(&self.binding_owner, claim)
                        .map_err(map_descriptor_error_to_linux_compat_v1)?;
                    self.descriptor_completion = Some(completion);
                    progress = progress.saturating_add(1);
                }
            }
            if self.descriptor_completion.is_none() {
                return if progress == 0 {
                    Err(Error::WouldBlock)
                } else {
                    Ok(progress)
                };
            }
        }
        if self
            .descriptor_completion
            .as_ref()
            .is_none_or(|completion| completion.descriptor() != self.binding_owner.descriptor())
        {
            return Err(Error::InvalidArgument);
        }
        // The directory may create the two shared pages after the initial
        // descriptor exchange. Accept its generation-bound offer only once.
        // The offer may carry the package store read window's first two
        // pages beside them (`abi::storage::store_pages::offer_with_home`).
        if !self.home_offer_consumed {
            let mut observed = self
                .transport
                .drive()
                .map_err(map_spsc_error_to_linux_compat_v1)?;
            if let Some(inbound) = observed.take_inbound() {
                let (owner, client, generation) = (
                    self.transport.peer_pid(),
                    self.transport.local_pid(),
                    self.transport.endpoint_generation(),
                );
                let (caps, window) = match abi::storage::persistent_pages::offered_caps(
                    inbound.payload(),
                    owner,
                    client,
                    generation,
                ) {
                    Some(caps) => (caps, None),
                    None => abi::storage::store_pages::offered_with_home(
                        inbound.payload(),
                        owner,
                        client,
                        generation,
                    )
                    .map(|(caps, window)| (caps, Some(window)))
                    .ok_or(Error::PermissionDenied)?,
                };
                crate::workspace_client::receive_home_pages(caps)?;
                // The window is optional: /home does not depend on it.
                if let Some(window) = window {
                    let _ = crate::workspace_client::receive_store_pages(window, generation);
                }
                self.transport
                    .complete_inbound(inbound)
                    .map_err(map_spsc_error_to_linux_compat_v1)?;
                self.home_offer_consumed = true;
                progress = progress.saturating_add(1);
            }
        }
        let completed = drain_process_lifecycle_endpoint_nonblocking_v1(
            &mut self.endpoint_port,
            super::linux_process_lifecycle_registry_v1(),
            &self.binding_owner,
            &mut self.vfork_custody,
            LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1,
        )
        .map_err(map_offer_error_to_linux_compat_v1)?;
        if self.endpoint_port.terminal_failure {
            return Err(Error::IOError);
        }
        Ok(progress.saturating_add(completed))
    }

    fn descriptor_request_completion_matches_v1(
        &self,
        completion: &LifecycleServiceAdmissionOutboundCompletionV1,
    ) -> bool {
        let Some(retained) = self.descriptor_sender.retained.as_ref() else {
            return false;
        };
        completion.endpoint_generation() == self.transport.endpoint_generation()
            && completion.direction() == ProducerIsolatedSpscDirectionV1::Request
            && completion.slot_sequence() != 0
            && completion.direction_generation() != 0
            && completion.control_event_sequence() != 0
            && completion.matches_payload(&encode_handoff_v1(&retained.request))
            && !completion.acceptance_eligible()
            && !completion.release_proof()
    }

    pub(crate) fn take_transport_event(
        &mut self,
    ) -> Option<abi::protected_endpoint::ProducerIsolatedSpscRuntimeEventV1> {
        self.transport.take_runtime_event()
    }
}

fn bind_execution_lifecycle_endpoint_production_v1(
    request: ExecutionLifecycleEndpointBindRequestV1,
) -> Result<LinuxCompatExecutionLifecycleBindingOwnerV1, LinuxCompatDescriptorHandoffErrorV1> {
    let mut result = ExecutionLifecycleEndpointBindResultV1::default();
    let ret = unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_BIND,
            &request as *const ExecutionLifecycleEndpointBindRequestV1 as usize,
            usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1),
            &mut result as *mut ExecutionLifecycleEndpointBindResultV1 as usize,
            usize::from(EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1),
            0,
            0,
        )
    };
    errno_translate(ret).map_err(|_| LinuxCompatDescriptorHandoffErrorV1::KernelRejected)?;
    accept_execution_lifecycle_bind_result_v1(request, result)
}

const fn empty_endpoint_event_v1() -> ExecutionLifecycleEndpointEventV1 {
    ExecutionLifecycleEndpointEventV1 {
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
        endpoint_delivery_generation: 0,
        event_sequence: 0,
        payload_len: 0,
        reserved1: 0,
        event_digest: Digest256::zero(),
        reserved2: [0; 24],
        body: [0; 896],
    }
}

struct LinuxCompatKernelExecutionLifecycleEndpointPortV1 {
    descriptor: ExecutionLifecycleEndpointDescriptorV1,
    outstanding_identity: Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1>,
    last_submitted_identity: Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1>,
    outstanding_invalidation_identity: Option<LinuxCompatProcessLifecycleInvalidationIdentityV1>,
    last_submitted_invalidation_identity: Option<LinuxCompatProcessLifecycleInvalidationIdentityV1>,
    terminal_failure: bool,
}

impl LinuxCompatKernelExecutionLifecycleEndpointPortV1 {
    fn new(descriptor: ExecutionLifecycleEndpointDescriptorV1) -> Self {
        Self {
            descriptor,
            outstanding_identity: None,
            last_submitted_identity: None,
            outstanding_invalidation_identity: None,
            last_submitted_invalidation_identity: None,
            terminal_failure: false,
        }
    }

    fn submit_decision_wire(
        &mut self,
        decision: &ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
        let ret = self.submit_decision_wire_raw(decision, None);
        errno_translate(ret).map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)?;
        Ok(())
    }

    /// The single endpoint-decision syscall block (628). Only a ThreadClone
    /// Permit passes the exact admitted-receipt output; every other decision
    /// passes a zero output pointer and length. Returns the raw result so a
    /// refused ThreadClone Permit keeps its exact Kernel errno.
    fn submit_decision_wire_raw(
        &mut self,
        decision: &ExecutionLifecycleEndpointDecisionV1,
        output: Option<&mut [u8; ADMITTED_RECEIPT_BYTES_V1]>,
    ) -> isize {
        let (output_address, output_len) = match output {
            Some(output) => (
                output as *mut [u8; ADMITTED_RECEIPT_BYTES_V1] as usize,
                usize::from(EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1),
            ),
            None => (0, 0),
        };
        unsafe {
            kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK,
                decision as *const ExecutionLifecycleEndpointDecisionV1 as usize,
                usize::from(EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1),
                output_address,
                output_len,
                0,
                0,
            )
        }
    }

    fn rejection_event(
        terminal: &LinuxCompatProcessLifecycleOfferTerminalOwnerV1,
    ) -> ExecutionLifecycleEndpointEventV1 {
        ExecutionLifecycleEndpointEventV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Offer as u16,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index: terminal.delivery_identity.slot_index,
            target_pid: terminal.delivery_identity.target_pid,
            endpoint_pid: terminal.delivery_identity.endpoint_pid,
            creator_pid: terminal.delivery_identity.creator_pid,
            slot_generation: terminal.delivery_identity.slot_generation,
            binding_generation: terminal.delivery_identity.binding_generation,
            endpoint_delivery_generation: terminal.delivery_identity.endpoint_delivery_generation,
            event_sequence: terminal.delivery_identity.event_sequence,
            payload_len: 896,
            reserved1: 0,
            event_digest: terminal.delivery_identity.event_digest,
            reserved2: [0; 24],
            body: [0; 896],
        }
    }
}

impl lifecycle_endpoint_port_sealed_v1::Sealed
    for LinuxCompatKernelExecutionLifecycleEndpointPortV1
{
}

impl LinuxCompatProcessLifecycleEndpointPortV1
    for LinuxCompatKernelExecutionLifecycleEndpointPortV1
{
    fn consume_preceding_swap(
        &mut self,
        custody: &mut LinuxCompatVforkCompositeCustodyV1<'_>,
    ) -> Result<bool, LinuxCompatProcessLifecycleOfferErrorV1> {
        #[cfg(feature = "linux-compat-server")]
        {
            if self.terminal_failure || self.outstanding_identity.is_none() {
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
            }
            let swap = crate::server::image_build::take_swapped()
                .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)?;
            let Some(swap) = swap else {
                return Ok(false);
            };
            custody
                .consume_swap(swap)
                .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)?;
            Ok(true)
        }
        #[cfg(not(feature = "linux-compat-server"))]
        {
            let _ = custody;
            Ok(false)
        }
    }

    fn active_offer_slot(
        &mut self,
    ) -> &mut Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1> {
        &mut self.outstanding_identity
    }
    fn try_dequeue_event_nonblocking(
        &mut self,
    ) -> Result<
        Option<LinuxCompatProcessLifecycleEndpointDeliveryV1>,
        LinuxCompatProcessLifecycleOfferErrorV1,
    > {
        if self.terminal_failure
            || self.outstanding_identity.is_some()
            || self.last_submitted_identity.is_some()
            || self.outstanding_invalidation_identity.is_some()
        {
            self.terminal_failure = true;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        let mut event = empty_endpoint_event_v1();
        let ret = unsafe {
            kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE,
                &mut event as *mut ExecutionLifecycleEndpointEventV1 as usize,
                usize::from(EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1),
                0,
                0,
                0,
                0,
            )
        };
        match errno_translate(ret) {
            Ok(_) => {}
            Err(Error::WouldBlock) => return Ok(None),
            Err(_) => return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure),
        }
        if event.endpoint_pid != self.descriptor.endpoint_pid
            || event.binding_generation != self.descriptor.binding_generation
        {
            self.terminal_failure = true;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
        }
        match event.event_kind {
            value if value == ExecutionLifecycleEventKindV1::Offer as u16 => {
                let receipt = match decode_mechanism_receipt_v1(&event.body[704..]) {
                    Ok(receipt) => receipt,
                    Err(error) => {
                        self.terminal_failure = true;
                        return Err(error);
                    }
                };
                let identity =
                    LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
                        event, receipt,
                    );
                self.outstanding_identity = Some(identity);
                Ok(Some(LinuxCompatProcessLifecycleEndpointDeliveryV1::Offer(
                    LinuxCompatProcessLifecycleOfferDeliveryClaimV1 {
                        event,
                        delivery_identity: identity,
                        kernel_receipt: LinuxCompatKernelMechanismReceiptCustodyV1 { receipt },
                        offer_digest: receipt.offer_digest,
                        transaction_generation: receipt.transaction_generation,
                        registry_generation: 0,
                        topology_sequence: 0,
                        resolved: false,
                    },
                )))
            }
            value if value == ExecutionLifecycleEventKindV1::Invalidation as u16 => {
                let mut bytes = [0u8; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize];
                bytes.copy_from_slice(
                    &event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize],
                );
                let invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
                let identity =
                    LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                        event,
                        invalidation,
                    );
                if self.last_submitted_invalidation_identity == Some(identity) {
                    self.terminal_failure = true;
                    return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent);
                }
                self.outstanding_invalidation_identity = Some(identity);
                Ok(Some(
                    LinuxCompatProcessLifecycleEndpointDeliveryV1::Invalidation(
                        LinuxCompatProcessLifecycleInvalidationDeliveryV1 {
                            event,
                            invalidation,
                            identity,
                            resolved: false,
                        },
                    ),
                ))
            }
            _ => {
                self.terminal_failure = true;
                Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
            }
        }
    }

    fn submit_exact_decision(
        &mut self,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<
        LinuxCompatProcessLifecycleEndpointAckReceiptV1,
        LinuxCompatProcessLifecycleOfferErrorV1,
    > {
        if decision.decision_kind != ExecutionLifecycleDecisionKindV1::Permit as u16 {
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        let outstanding = self
            .outstanding_identity
            .ok_or(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)?;
        if decision.slot_index != outstanding.slot_index
            || decision.target_pid != outstanding.target_pid
            || decision.endpoint_pid != outstanding.endpoint_pid
            || decision.creator_pid != outstanding.creator_pid
            || decision.slot_generation != outstanding.slot_generation
            || decision.binding_generation != outstanding.binding_generation
            || decision.endpoint_delivery_generation != outstanding.endpoint_delivery_generation
        {
            self.terminal_failure = true;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        self.submit_decision_wire(&decision)?;
        self.last_submitted_identity = self.outstanding_identity.take();
        Ok(LinuxCompatProcessLifecycleEndpointAckReceiptV1 {
            slot_index: decision.slot_index,
            target_pid: decision.target_pid,
            endpoint_pid: decision.endpoint_pid,
            creator_pid: decision.creator_pid,
            slot_generation: decision.slot_generation,
            binding_generation: decision.binding_generation,
            endpoint_delivery_generation: decision.endpoint_delivery_generation,
            decision_digest: decision.decision_digest,
            mechanism_plan_digest: decision.mechanism_plan.envelope_digest,
        })
    }

    fn restore_or_invalidate_rejection(
        &mut self,
        rejection: LinuxCompatProcessLifecycleOfferRejectionV1,
    ) -> LinuxCompatProcessLifecycleOfferResolutionV1 {
        let claim = rejection.claim;
        let exact = self.outstanding_identity == Some(claim.delivery_identity) && !claim.resolved;
        let decision = build_initial_process_reject_decision_v1(
            claim.event,
            claim.offer_digest,
            claim.transaction_generation,
            claim.registry_generation,
            claim.topology_sequence,
            rejection.error,
        );
        if !exact
            || match decision.as_ref() {
                Ok(decision) => self.submit_decision_wire(decision).is_err(),
                Err(_) => true,
            }
        {
            self.terminal_failure = true;
        }
        self.outstanding_identity = None;
        if self.terminal_failure {
            LinuxCompatProcessLifecycleOfferResolutionV1::Invalidated
        } else {
            LinuxCompatProcessLifecycleOfferResolutionV1::Rejected
        }
    }

    fn invalidate_terminal_owner(
        &mut self,
        invalidation: LinuxCompatProcessLifecycleOfferInvalidationOwnerV1,
    ) -> LinuxCompatProcessLifecycleOfferResolutionV1 {
        let terminal = invalidation.terminal;
        let exact = (self.outstanding_identity == Some(terminal.delivery_identity)
            || self.last_submitted_identity == Some(terminal.delivery_identity))
            && !terminal.resolved;
        let event = Self::rejection_event(&terminal);
        let decision = build_initial_process_reject_decision_v1(
            event,
            terminal.offer_digest,
            terminal.transaction_generation,
            terminal.registry_generation,
            terminal.topology_sequence,
            invalidation.error,
        );
        if !exact
            || match decision.as_ref() {
                Ok(decision) => self.submit_decision_wire(decision).is_err(),
                Err(_) => true,
            }
        {
            self.terminal_failure = true;
        }
        self.outstanding_identity = None;
        self.last_submitted_identity = None;
        LinuxCompatProcessLifecycleOfferResolutionV1::Invalidated
    }

    fn finalize_exact_ack(
        &mut self,
        completion: LinuxCompatProcessLifecycleOfferExactAckCompletionV1,
    ) {
        let exact = self.last_submitted_identity == Some(completion.terminal.delivery_identity)
            && !completion.terminal.resolved;
        let _commit = completion.commit;
        if !exact {
            self.terminal_failure = true;
        }
        self.outstanding_identity = None;
        self.last_submitted_identity = None;
    }

    fn submit_exact_invalidation_ack(
        &mut self,
        delivery: &LinuxCompatProcessLifecycleInvalidationDeliveryV1,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
        let outstanding = self
            .outstanding_invalidation_identity
            .ok_or(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)?;
        if delivery.resolved
            || delivery.identity != outstanding
            || decision.decision_kind != ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
            || decision.slot_index != outstanding.slot_index
            || decision.target_pid != outstanding.target_pid
            || decision.endpoint_pid != outstanding.endpoint_pid
            || decision.creator_pid != outstanding.creator_pid
            || decision.slot_generation != outstanding.slot_generation
            || decision.binding_generation != outstanding.binding_generation
            || decision.endpoint_delivery_generation != outstanding.endpoint_delivery_generation
            || decision.endpoint_event_digest != outstanding.event_digest
            || decision.mechanism_plan_or_invalidation_digest != outstanding.invalidation_digest
        {
            self.terminal_failure = true;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        if let Err(error) = self.submit_decision_wire(&decision) {
            self.terminal_failure = true;
            return Err(error);
        }
        self.last_submitted_invalidation_identity = self.outstanding_invalidation_identity.take();
        Ok(())
    }

    fn invalidate_invalidation_delivery(
        &mut self,
        delivery: LinuxCompatProcessLifecycleInvalidationDeliveryV1,
    ) {
        if delivery.resolved || self.outstanding_invalidation_identity != Some(delivery.identity) {
            self.terminal_failure = true;
        }
        self.outstanding_invalidation_identity = None;
        self.terminal_failure = true;
    }

    fn submit_thread_clone_decision(
        &mut self,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<LinuxCompatThreadCloneKernelVerdictV1, LinuxCompatProcessLifecycleOfferErrorV1>
    {
        let Some(outstanding) = self.outstanding_identity else {
            self.terminal_failure = true;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        };
        if self.terminal_failure
            || decision.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
            || decision.slot_index != outstanding.slot_index
            || decision.target_pid != outstanding.target_pid
            || decision.endpoint_pid != outstanding.endpoint_pid
            || decision.creator_pid != outstanding.creator_pid
            || decision.slot_generation != outstanding.slot_generation
            || decision.binding_generation != outstanding.binding_generation
            || decision.endpoint_delivery_generation != outstanding.endpoint_delivery_generation
            || decision.endpoint_event_digest != outstanding.event_digest
        {
            self.terminal_failure = true;
            self.outstanding_identity = None;
            return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
        }
        if decision.decision_kind == ExecutionLifecycleDecisionKindV1::Permit as u16 {
            let mut output = [0u8; ADMITTED_RECEIPT_BYTES_V1];
            let ret = self.submit_decision_wire_raw(&decision, Some(&mut output));
            if ret == 0 {
                // The Kernel admitted the child and cleared the slot.
                self.outstanding_identity = None;
                return Ok(LinuxCompatThreadCloneKernelVerdictV1::Admitted(
                    decode_execution_lifecycle_admitted_receipt_v1(&output),
                ));
            }
            if let Some(errno) = ret.checked_neg().and_then(LinuxCloneErrnoV1::new) {
                // Refused before installation: the offer stays outstanding
                // for its one Reject.
                return Ok(LinuxCompatThreadCloneKernelVerdictV1::Refused(errno));
            }
        } else if decision.decision_kind == ExecutionLifecycleDecisionKindV1::Reject as u16
            && self.submit_decision_wire_raw(&decision, None) == 0
        {
            self.outstanding_identity = None;
            return Ok(LinuxCompatThreadCloneKernelVerdictV1::Accepted);
        }
        self.terminal_failure = true;
        self.outstanding_identity = None;
        Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
    }

    fn invalidate_thread_clone_offer(
        &mut self,
        identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
    ) {
        // A ThreadClone delivery whose bytes or Kernel outcome cannot be
        // trusted publishes no decision; the endpoint closes fail-stop.
        if self.outstanding_identity == Some(identity) {
            self.outstanding_identity = None;
        }
        self.terminal_failure = true;
    }
}

fn map_descriptor_error_to_linux_compat_v1(error: LinuxCompatDescriptorHandoffErrorV1) -> Error {
    match error {
        LinuxCompatDescriptorHandoffErrorV1::TransportUnavailable => Error::WouldBlock,
        LinuxCompatDescriptorHandoffErrorV1::KernelRejected => Error::IOError,
        _ => Error::InvalidArgument,
    }
}

fn map_offer_error_to_linux_compat_v1(error: LinuxCompatProcessLifecycleOfferErrorV1) -> Error {
    match error {
        LinuxCompatProcessLifecycleOfferErrorV1::PortFailure => Error::IOError,
        _ => Error::InvalidArgument,
    }
}

fn map_spsc_error_to_linux_compat_v1(error: ProducerIsolatedSpscRuntimeErrorV1) -> Error {
    match error {
        ProducerIsolatedSpscRuntimeErrorV1::RuntimeFull => Error::WouldBlock,
        ProducerIsolatedSpscRuntimeErrorV1::FeatureUnavailable
        | ProducerIsolatedSpscRuntimeErrorV1::VerificationUnavailable
        | ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable => Error::IOError,
        _ => Error::InvalidArgument,
    }
}

mod lifecycle_endpoint_port_sealed_v1 {
    pub(super) trait Sealed {}
}

trait LinuxCompatProcessLifecycleEndpointPortV1: lifecycle_endpoint_port_sealed_v1::Sealed {
    /// After taking a clone offer, apply one already committed image record.
    /// Only the resident owns a live swap inbox.
    fn consume_preceding_swap(
        &mut self,
        custody: &mut LinuxCompatVforkCompositeCustodyV1<'_>,
    ) -> Result<bool, LinuxCompatProcessLifecycleOfferErrorV1>;
    fn active_offer_slot(
        &mut self,
    ) -> &mut Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1>;
    fn try_dequeue_event_nonblocking(
        &mut self,
    ) -> Result<
        Option<LinuxCompatProcessLifecycleEndpointDeliveryV1>,
        LinuxCompatProcessLifecycleOfferErrorV1,
    >;

    fn submit_exact_decision(
        &mut self,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<
        LinuxCompatProcessLifecycleEndpointAckReceiptV1,
        LinuxCompatProcessLifecycleOfferErrorV1,
    >;

    fn restore_or_invalidate_rejection(
        &mut self,
        rejection: LinuxCompatProcessLifecycleOfferRejectionV1,
    ) -> LinuxCompatProcessLifecycleOfferResolutionV1;

    fn invalidate_terminal_owner(
        &mut self,
        invalidation: LinuxCompatProcessLifecycleOfferInvalidationOwnerV1,
    ) -> LinuxCompatProcessLifecycleOfferResolutionV1;

    fn finalize_exact_ack(
        &mut self,
        completion: LinuxCompatProcessLifecycleOfferExactAckCompletionV1,
    );

    fn submit_exact_invalidation_ack(
        &mut self,
        delivery: &LinuxCompatProcessLifecycleInvalidationDeliveryV1,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1>;

    fn invalidate_invalidation_delivery(
        &mut self,
        delivery: LinuxCompatProcessLifecycleInvalidationDeliveryV1,
    );

    /// Submits one ThreadClone decision (628) for the outstanding offer. A
    /// Permit carries the admitted-receipt output and returns `Admitted` or
    /// `Refused(errno)`; a Reject returns `Accepted`.
    fn submit_thread_clone_decision(
        &mut self,
        decision: ExecutionLifecycleEndpointDecisionV1,
    ) -> Result<LinuxCompatThreadCloneKernelVerdictV1, LinuxCompatProcessLifecycleOfferErrorV1>;

    /// Closes a ThreadClone delivery without any decision.
    fn invalidate_thread_clone_offer(
        &mut self,
        identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
    );
}

fn drain_process_lifecycle_endpoint_nonblocking_v1(
    port: &mut impl LinuxCompatProcessLifecycleEndpointPortV1,
    registry: &'static LinuxProcessLifecycleRegistryV1,
    binding_owner: &LinuxCompatExecutionLifecycleBindingOwnerV1,
    vfork_custody: &mut LinuxCompatVforkCompositeCustodyV1<'static>,
    budget: usize,
) -> Result<usize, LinuxCompatProcessLifecycleOfferErrorV1> {
    if budget == 0 || budget > LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1 {
        return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidDrainBudget);
    }
    let mut completed = 0;
    if !vfork_custody.waiting.is_empty() {
        vfork_custody.release_exited_children_v1();
    }
    for turn in 0..budget {
        // Poll the kernel first each round, including invalidations. Give one
        // ready sibling a turn even if independent offers keep the queue full.
        let reserved_turn = turn > 0 && turn + 1 == budget;
        let resumed = if reserved_turn {
            vfork_custody.resume_ready(port)?
        } else {
            None
        };
        let delivery = if let Some(delivery) = resumed {
            delivery
        } else if let Some(delivery) = port.try_dequeue_event_nonblocking()? {
            delivery
        } else if let Some(delivery) = vfork_custody.resume_ready(port)? {
            delivery
        } else {
            break;
        };
        let claim = match delivery {
            LinuxCompatProcessLifecycleEndpointDeliveryV1::Offer(claim) => claim,
            LinuxCompatProcessLifecycleEndpointDeliveryV1::Invalidation(delivery) => {
                if delivery.event.operation == ExecutionLifecycleOperationV1::ThreadClone as u16 {
                    let invalidation = delivery.invalidation;
                    serve_one_thread_clone_invalidation_v1(
                        port,
                        registry,
                        binding_owner,
                        delivery,
                    )?;
                    vfork_custody.cancel_invalidated(&invalidation);
                    completed += 1;
                    continue;
                }
                let prepared = match prepare_initial_process_invalidation_v1(
                    registry,
                    binding_owner,
                    &delivery,
                ) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        port.invalidate_invalidation_delivery(delivery);
                        return Err(error);
                    }
                };
                let decision = prepared.decision();
                if let Err(error) = port.submit_exact_invalidation_ack(&delivery, decision) {
                    port.invalidate_invalidation_delivery(delivery);
                    return Err(error);
                }
                prepared.commit_infallible();
                completed += 1;
                continue;
            }
        };
        if claim.event.operation == ExecutionLifecycleOperationV1::ThreadClone as u16 {
            serve_one_thread_clone_offer_v1(port, registry, binding_owner, vfork_custody, claim)?;
            completed += 1;
            continue;
        }
        // The new process may be in the slot of a parent whose vfork child
        // exited without an exec (a program that was not found): the pair is
        // let go first, or its guards refuse the slot.
        vfork_custody.release_exited_children_v1();
        let plan = match serve_one_process_lifecycle_offer_v1(registry, binding_owner, claim) {
            Ok(plan) => plan,
            Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PreMutation(rejection)) => {
                let error = rejection.error();
                let resolution = port.restore_or_invalidate_rejection(rejection);
                // The registry does not admit this one start and holds nothing
                // of it. The Kernel has the answer, and its invalidation comes
                // next: every other program still needs this server.
                if resolution == LinuxCompatProcessLifecycleOfferResolutionV1::Rejected
                    && matches!(error, LinuxCompatProcessLifecycleOfferErrorV1::Registry(_))
                {
                    completed += 1;
                    continue;
                }
                return Err(error);
            }
            Err(LinuxCompatProcessLifecycleOfferServeFailureV1::PostSubmitted(invalidation)) => {
                let error = invalidation.error();
                let _resolution = port.invalidate_terminal_owner(invalidation);
                return Err(error);
            }
        };
        let decision = plan.decision();
        let ack = match port.submit_exact_decision(decision) {
            Ok(ack) => ack,
            Err(error) => {
                let invalidation = plan.into_typed_invalidation(error);
                let _resolution = port.invalidate_terminal_owner(invalidation);
                return Err(error);
            }
        };
        match plan.acknowledge_exact_endpoint_ack(ack) {
            Ok(completion) => {
                port.finalize_exact_ack(completion);
            }
            Err(invalidation) => {
                let error = invalidation.error();
                let _resolution = port.invalidate_terminal_owner(invalidation);
                return Err(error);
            }
        }
        completed += 1;
    }
    Ok(completed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::capability::CapToken;
    use abi::execution_creation::{
        EXECUTION_CREATION_ABI_VERSION_V1, EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
        EXECUTION_CREATION_BINDING_SIZE_V1,
    };
    use abi::proc::PID_INDEX_BITS_V1;

    const ENDPOINT_PID: u32 = (1 << PID_INDEX_BITS_V1) | 700;
    const DIRECTORY_PID: u32 = (1 << PID_INDEX_BITS_V1) | 701;

    fn lifecycle_test_guard() -> std::sync::MutexGuard<'static, ()> {
        super::super::tests::TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn bind_request() -> ExecutionLifecycleEndpointBindRequestV1 {
        ExecutionLifecycleEndpointBindRequestV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_BIND_REQUEST_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_role_digest: Digest256::from_bytes([0x31; 32]),
        }
    }

    fn bind_result() -> ExecutionLifecycleEndpointBindResultV1 {
        ExecutionLifecycleEndpointBindResultV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_BIND_RESULT_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_pid: ENDPOINT_PID,
            object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
            reserved1: [0; 2],
            binding_generation: 41,
            token: CapToken {
                res_id: ResId::try_make(PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 0x123)
                    .expect("protected endpoint resource")
                    .0,
                rights: Rights::S.bits(),
                mac: 0x0102_0304_0506_0708,
            },
            binding_digest: Digest256::from_bytes([0x42; 32]),
        }
    }

    fn binding_owner() -> LinuxCompatExecutionLifecycleBindingOwnerV1 {
        accept_execution_lifecycle_bind_result_v1(bind_request(), bind_result())
            .expect("exact BIND result")
    }

    fn selector() -> LinuxCompatDirectorySelectorV1 {
        LinuxCompatDirectorySelectorV1::new(DIRECTORY_PID, 17).expect("directory selector")
    }

    fn ack_for(
        request: &LifecycleEndpointDescriptorHandoffV1,
    ) -> LifecycleEndpointDescriptorHandoffAckV1 {
        let mut ack = LifecycleEndpointDescriptorHandoffAckV1 {
            version: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_DESCRIPTOR_HANDOFF_ACK_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            request_sender_pid: request.request_sender_pid,
            directory_owner_pid: request.directory_owner_pid,
            handoff_generation: request.handoff_generation,
            directory_generation: request.directory_generation,
            handoff_digest: request.handoff_digest,
            binding_digest: request.descriptor.binding_digest,
            ack_digest: Digest256::zero(),
            reserved1: [0; 64],
        };
        ack.ack_digest = compute_handoff_ack_digest_v1(request, &ack);
        ack
    }

    fn full_pid(index: u32) -> u32 {
        (1 << PID_INDEX_BITS_V1) | index
    }

    fn initial_offer_event(target_index: u32) -> ExecutionLifecycleEndpointEventV1 {
        initial_offer_event_of(full_pid(target_index), target_index)
    }

    fn initial_offer_event_of(
        target_pid: u32,
        target_index: u32,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let creator_pid = full_pid(target_index + 100);
        let execution_root = 0x0000_0000_0400_0000 + u64::from(target_index) * 0x1000;
        let execution_incarnation = 0x1000 + u64::from(target_index);
        let target_address_revision = 0x2000 + u64::from(target_index);
        let transaction_generation = 0x3000 + u64::from(target_index);
        let mut policy_payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
        put_u16(
            &mut policy_payload,
            0,
            EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
        );
        put_u16(
            &mut policy_payload,
            2,
            EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
        );
        put_u32(&mut policy_payload, 8, target_pid);
        put_u32(
            &mut policy_payload,
            12,
            super::super::INIT_REAPER_PLACEHOLDER_PID_V1,
        );
        put_u32(&mut policy_payload, 16, target_pid);
        put_u64(&mut policy_payload, 24, execution_root);
        put_u64(&mut policy_payload, 32, execution_incarnation);
        put_u64(&mut policy_payload, 40, target_address_revision);
        let policy_envelope = ExecutionLifecyclePolicyEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            payload_len: EXECUTION_LIFECYCLE_INITIAL_PROCESS_POLICY_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: policy_payload,
            envelope_digest: Digest256::zero(),
            reserved1: [0; 32],
        };
        let creation_binding = ExecutionCreationBindingV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_BINDING_SIZE_V1,
            flags: EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            transaction_generation,
            target_pid,
            initiator_pid: creator_pid,
            target_root: execution_root,
            target_address_revision,
            endpoint_pid: creator_pid,
            reserved0: 0,
            endpoint_binding_generation: 41,
            registration_nonce: Correlation128::from_bytes([0x50; 16]),
            registration_digest: Digest256::from_bytes([0x51; 32]),
        };
        let mut offer = ExecutionLifecycleOfferSubmitV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            policy_schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_INITIAL_PROCESS_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            operation_sequence: 0x4000 + u64::from(target_index),
            correlation_nonce: Correlation128::from_bytes([0x52; 16]),
            endpoint_pid: ENDPOINT_PID,
            reserved1: 0,
            binding_generation: 41,
            endpoint_role_digest: Digest256::from_bytes([0x31; 32]),
            creation_binding,
            policy_envelope,
        };
        let policy = LinuxInitialProcessRegistrationPolicyV1 {
            leader_pid: target_pid,
            parent_pid: super::super::INIT_REAPER_PLACEHOLDER_PID_V1,
            process_group: target_pid,
            execution_domain: LinuxExecutionDomainIdentityV1::new(
                execution_root,
                execution_incarnation,
            )
            .expect("valid execution domain"),
        };
        let mut receipt = ExecutionLifecycleMechanismReceiptV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            observed_closed_phase: ExecutionLifecycleObservedClosedPhaseV1::PreparedClosed as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index: target_index % EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 as u32,
            target_pid,
            endpoint_pid: ENDPOINT_PID,
            creator_pid,
            slot_generation: 0x5000 + u64::from(target_index),
            binding_generation: 41,
            endpoint_delivery_generation: 0x6000 + u64::from(target_index),
            transaction_generation,
            target_root: execution_root,
            target_address_revision,
            offer_digest: Digest256::zero(),
            endpoint_binding_digest: Digest256::from_bytes([0x42; 32]),
            receipt_digest: Digest256::zero(),
            target_address_space_incarnation: execution_incarnation,
            reserved1: [0; 8],
        };
        let mut parsed = LinuxCompatParsedInitialProcessOfferV1 {
            offer,
            receipt,
            policy,
            target_address_revision,
        };
        let policy_context = creator_input_context_v1(
            &parsed,
            ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope,
            creation_binding.registration_digest,
            offer.endpoint_role_digest,
        );
        offer.policy_envelope.envelope_digest =
            execution_lifecycle_policy_envelope_digest_v1(&offer.policy_envelope, &policy_context);
        parsed.offer = offer;
        receipt.offer_digest = Digest256::from_bytes([0x61; 32]);
        receipt.receipt_digest = Digest256::from_bytes([0x62; 32]);
        parsed.receipt = receipt;
        let mut event = event_identity_from_parsed_v1(&parsed, Digest256::from_bytes([0x63; 32]));
        event.event_sequence = 0x7000 + u64::from(target_index);
        event.body[..704].copy_from_slice(&encode_execution_lifecycle_offer_submit_v1(&offer));
        event.body[704..]
            .copy_from_slice(&encode_execution_lifecycle_mechanism_receipt_v1(&receipt));
        event
    }

    fn initial_invalidation_event(
        offer_event: ExecutionLifecycleEndpointEventV1,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let receipt =
            decode_mechanism_receipt_v1(&offer_event.body[704..]).expect("exact mechanism receipt");
        let invalidation = ExecutionLifecycleInvalidationV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            last_complete_transition: ExecutionLifecycleLastTransitionV1::PermitDelivered as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16,
            reason: ExecutionLifecycleReasonV1::TargetTeardown as u16,
            audience_mask: EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            slot_index: offer_event.slot_index,
            target_pid: offer_event.target_pid,
            creator_pid: offer_event.creator_pid,
            endpoint_pid: offer_event.endpoint_pid,
            slot_generation: offer_event.slot_generation,
            binding_generation: offer_event.binding_generation,
            endpoint_delivery_generation: offer_event.endpoint_delivery_generation + 1,
            creator_delivery_generation: offer_event.endpoint_delivery_generation + 2,
            invalidation_generation: offer_event.slot_generation + 1,
            target_root: receipt.target_root,
            target_address_revision: receipt.target_address_revision,
            offer_digest: receipt.offer_digest,
            permit_digest: Digest256::from_bytes([0x81; 32]),
            invalidation_digest: Digest256::from_bytes([0x82; 32]),
            target_address_space_incarnation: receipt.target_address_space_incarnation,
            reserved0: [0; 64],
        };
        let encoded = encode_execution_lifecycle_invalidation_v1(&invalidation);
        let mut body = [0u8; 896];
        body[..encoded.len()].copy_from_slice(&encoded);
        ExecutionLifecycleEndpointEventV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            operation: ExecutionLifecycleOperationV1::InitialProcess as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index: invalidation.slot_index,
            target_pid: invalidation.target_pid,
            endpoint_pid: invalidation.endpoint_pid,
            creator_pid: invalidation.creator_pid,
            slot_generation: invalidation.slot_generation,
            binding_generation: invalidation.binding_generation,
            endpoint_delivery_generation: invalidation.endpoint_delivery_generation,
            event_sequence: offer_event.event_sequence + 1,
            payload_len: u32::from(EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1),
            reserved1: 0,
            event_digest: Digest256::from_bytes([0x83; 32]),
            reserved2: [0; 24],
            body,
        }
    }

    fn initial_reject_invalidation_event(
        offer_event: ExecutionLifecycleEndpointEventV1,
        reason: ExecutionLifecycleReasonV1,
        target_disposition: ExecutionLifecycleTargetDispositionV1,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let mut event = initial_invalidation_event(offer_event);
        let mut bytes = [0u8; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize];
        bytes.copy_from_slice(&event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]);
        let mut invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
        invalidation.last_complete_transition =
            ExecutionLifecycleLastTransitionV1::OfferDelivered as u16;
        invalidation.reason = reason as u16;
        invalidation.target_disposition = target_disposition as u16;
        invalidation.audience_mask = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        invalidation.permit_digest = Digest256::zero();
        event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        event
    }

    fn invalidation_delivery_from_event(
        event: ExecutionLifecycleEndpointEventV1,
    ) -> LinuxCompatProcessLifecycleInvalidationDeliveryV1 {
        let mut bytes = [0u8; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize];
        bytes.copy_from_slice(&event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]);
        let invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
        LinuxCompatProcessLifecycleInvalidationDeliveryV1 {
            event,
            invalidation,
            identity: LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                event,
                invalidation,
            ),
            resolved: false,
        }
    }

    fn rewrite_invalidation_delivery_for_test(
        delivery: &mut LinuxCompatProcessLifecycleInvalidationDeliveryV1,
    ) {
        delivery.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize].copy_from_slice(
            &encode_execution_lifecycle_invalidation_v1(&delivery.invalidation),
        );
        delivery.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                delivery.event,
                delivery.invalidation,
            );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ExactLifecycleEndpointPortStateV1 {
        Empty,
        Queued,
        Claimed,
        Restored,
        Submitted,
        Committed,
        Invalidated,
    }

    struct ExactLifecycleEndpointPortV1 {
        swaps: std::collections::VecDeque<(
            u32,
            LinuxExecutionDomainIdentityV1,
            LinuxExecutionDomainIdentityV1,
        )>,
        event: Option<ExecutionLifecycleEndpointEventV1>,
        outstanding_identity: Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1>,
        last_submitted_identity: Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1>,
        outstanding_invalidation_identity:
            Option<LinuxCompatProcessLifecycleInvalidationIdentityV1>,
        last_submitted_invalidation_identity:
            Option<LinuxCompatProcessLifecycleInvalidationIdentityV1>,
        delivery_state: ExactLifecycleEndpointPortStateV1,
        force_dequeue_decode_failure: bool,
        corrupt_claim_receipt: bool,
        last_terminal_identity_exact: Option<bool>,
        decision_count: usize,
        fail_submit: bool,
        corrupt_ack: bool,
        last_decision: Option<ExecutionLifecycleEndpointDecisionV1>,
        clone_permit_behavior: ExactThreadClonePermitBehaviorV1,
        fail_clone_reject: bool,
        clone_decisions: std::vec::Vec<ExecutionLifecycleEndpointDecisionV1>,
        /// A Reject reaches the Kernel, whose invalidation is the next event.
        kernel_takes_reject: bool,
    }

    /// How the sealed test Kernel answers a ThreadClone Permit (628).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ExactThreadClonePermitBehaviorV1 {
        /// Admit the child and write an admitted receipt naming this root.
        Admit { root: u64, incarnation: u64 },
        /// Refuse before installing the permit with this positive errno.
        Refuse(isize),
    }

    fn thread_clone_admitted_receipt(
        decision: &ExecutionLifecycleEndpointDecisionV1,
        root: u64,
        incarnation: u64,
    ) -> ExecutionLifecycleAdmittedReceiptV1 {
        ExecutionLifecycleAdmittedReceiptV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            last_complete_transition: ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable
                as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16,
            reason: ExecutionLifecycleReasonV1::None as u16,
            reserved0: [0; 2],
            permit: abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1 {
                version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
                size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                slot_index: u16::try_from(decision.slot_index).expect("mailbox slot"),
                creator_pid: decision.creator_pid,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: [0; 2],
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                permit_generation: 1,
                creator_delivery_generation: 2,
                offer_digest: decision.offer_digest,
                permit_digest: Digest256::from_bytes([0x91; 32]),
            },
            target_root: root,
            target_address_revision: 0x51,
            admitted_mirror_generation: 1,
            receipt_digest: Digest256::from_bytes([0x92; 32]),
            target_address_space_incarnation: incarnation,
            reserved1: [0; 48],
        }
    }

    impl lifecycle_endpoint_port_sealed_v1::Sealed for ExactLifecycleEndpointPortV1 {}

    impl LinuxCompatProcessLifecycleEndpointPortV1 for ExactLifecycleEndpointPortV1 {
        fn consume_preceding_swap(
            &mut self,
            custody: &mut LinuxCompatVforkCompositeCustodyV1<'_>,
        ) -> Result<bool, LinuxCompatProcessLifecycleOfferErrorV1> {
            assert!(self.outstanding_identity.is_some());
            let Some((pid, old, new)) = self.swaps.pop_front() else {
                return Ok(false);
            };
            custody
                .swapped(pid, old, new, |_| Ok(None))
                .map_err(|_| LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)?;
            Ok(true)
        }

        fn active_offer_slot(
            &mut self,
        ) -> &mut Option<LinuxCompatProcessLifecycleOfferDeliveryIdentityV1> {
            &mut self.outstanding_identity
        }
        fn try_dequeue_event_nonblocking(
            &mut self,
        ) -> Result<
            Option<LinuxCompatProcessLifecycleEndpointDeliveryV1>,
            LinuxCompatProcessLifecycleOfferErrorV1,
        > {
            let Some(event) = self.event.take() else {
                return Ok(None);
            };
            if event.event_kind == ExecutionLifecycleEventKindV1::Invalidation as u16 {
                let mut bytes = [0u8; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize];
                bytes.copy_from_slice(
                    &event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize],
                );
                let invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
                let identity =
                    LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                        event,
                        invalidation,
                    );
                self.outstanding_invalidation_identity = Some(identity);
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Claimed;
                return Ok(Some(
                    LinuxCompatProcessLifecycleEndpointDeliveryV1::Invalidation(
                        LinuxCompatProcessLifecycleInvalidationDeliveryV1 {
                            event,
                            invalidation,
                            identity,
                            resolved: false,
                        },
                    ),
                ));
            }
            if self.force_dequeue_decode_failure {
                self.outstanding_identity = None;
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt);
            }
            let exact_receipt = match decode_mechanism_receipt_v1(&event.body[704..]) {
                Ok(receipt) => receipt,
                Err(error) => {
                    self.outstanding_identity = None;
                    self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
                    return Err(error);
                }
            };
            let delivery_identity =
                LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
                    event,
                    exact_receipt,
                );
            let mut receipt = exact_receipt;
            if self.corrupt_claim_receipt {
                receipt.transaction_generation ^= 1;
            }
            self.outstanding_identity = Some(delivery_identity);
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Claimed;
            Ok(Some(LinuxCompatProcessLifecycleEndpointDeliveryV1::Offer(
                LinuxCompatProcessLifecycleOfferDeliveryClaimV1 {
                    event,
                    delivery_identity,
                    kernel_receipt: LinuxCompatKernelMechanismReceiptCustodyV1 { receipt },
                    offer_digest: exact_receipt.offer_digest,
                    transaction_generation: exact_receipt.transaction_generation,
                    registry_generation: 0,
                    topology_sequence: 0,
                    resolved: false,
                },
            )))
        }

        fn submit_exact_decision(
            &mut self,
            decision: ExecutionLifecycleEndpointDecisionV1,
        ) -> Result<
            LinuxCompatProcessLifecycleEndpointAckReceiptV1,
            LinuxCompatProcessLifecycleOfferErrorV1,
        > {
            self.decision_count += 1;
            self.last_decision = Some(decision);
            if self.fail_submit {
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
            }
            self.last_submitted_identity = self.outstanding_identity.take();
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Submitted;
            let decision_digest = if self.corrupt_ack {
                Digest256::from_bytes([0xa5; 32])
            } else {
                decision.decision_digest
            };
            Ok(LinuxCompatProcessLifecycleEndpointAckReceiptV1 {
                slot_index: decision.slot_index,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                creator_pid: decision.creator_pid,
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                decision_digest,
                mechanism_plan_digest: decision.mechanism_plan.envelope_digest,
            })
        }

        fn restore_or_invalidate_rejection(
            &mut self,
            rejection: LinuxCompatProcessLifecycleOfferRejectionV1,
        ) -> LinuxCompatProcessLifecycleOfferResolutionV1 {
            let claim = rejection.claim;
            if self.kernel_takes_reject {
                let decision = build_initial_process_reject_decision_v1(
                    claim.event,
                    claim.offer_digest,
                    claim.transaction_generation,
                    claim.registry_generation,
                    claim.topology_sequence,
                    rejection.error,
                )
                .expect("a refusal has a decision");
                abi::execution_lifecycle::validate_execution_lifecycle_endpoint_decision_v1(
                    &decision,
                )
                .expect("the Kernel's own check of a decision");
                self.decision_count += 1;
                self.last_decision = Some(decision);
                self.event = Some(initial_reject_invalidation_event(
                    claim.event,
                    ExecutionLifecycleReasonV1::PayloadInvalid,
                    ExecutionLifecycleTargetDispositionV1::ClosedPresent,
                ));
                self.outstanding_identity = None;
                return LinuxCompatProcessLifecycleOfferResolutionV1::Rejected;
            }
            let exact_receipt = decode_mechanism_receipt_v1(&claim.event.body[704..]);
            let exact = exact_receipt.is_ok_and(|receipt| {
                self.outstanding_identity == Some(claim.delivery_identity)
                    && claim.delivery_identity
                        == LinuxCompatProcessLifecycleOfferDeliveryIdentityV1::from_exact_copied_fields(
                            claim.event,
                            receipt,
                        )
                    && claim.kernel_receipt.receipt == receipt
                    && !claim.resolved
            });
            self.outstanding_identity = None;
            if exact {
                self.event = Some(claim.event);
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Restored;
                LinuxCompatProcessLifecycleOfferResolutionV1::Restored
            } else {
                self.event = None;
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
                LinuxCompatProcessLifecycleOfferResolutionV1::Invalidated
            }
        }

        fn invalidate_terminal_owner(
            &mut self,
            invalidation: LinuxCompatProcessLifecycleOfferInvalidationOwnerV1,
        ) -> LinuxCompatProcessLifecycleOfferResolutionV1 {
            let exact = (self.outstanding_identity
                == Some(invalidation.terminal.delivery_identity)
                || self.last_submitted_identity == Some(invalidation.terminal.delivery_identity))
                && !invalidation.terminal.resolved;
            self.last_terminal_identity_exact = Some(exact);
            self.event = None;
            self.outstanding_identity = None;
            self.last_submitted_identity = None;
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
            LinuxCompatProcessLifecycleOfferResolutionV1::Invalidated
        }

        fn finalize_exact_ack(
            &mut self,
            completion: LinuxCompatProcessLifecycleOfferExactAckCompletionV1,
        ) {
            let exact = self.last_submitted_identity == Some(completion.terminal.delivery_identity)
                && !completion.terminal.resolved;
            let _commit = completion.commit;
            assert!(
                exact,
                "test endpoint must finalize only the exact submitted delivery identity"
            );
            self.last_terminal_identity_exact = Some(exact);
            self.outstanding_identity = None;
            self.last_submitted_identity = None;
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Committed;
        }

        fn submit_exact_invalidation_ack(
            &mut self,
            delivery: &LinuxCompatProcessLifecycleInvalidationDeliveryV1,
            decision: ExecutionLifecycleEndpointDecisionV1,
        ) -> Result<(), LinuxCompatProcessLifecycleOfferErrorV1> {
            self.decision_count += 1;
            self.last_decision = Some(decision);
            let exact = !delivery.resolved
                && self.outstanding_invalidation_identity == Some(delivery.identity)
                && decision.decision_kind
                    == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
                && decision.slot_index == delivery.identity.slot_index
                && decision.target_pid == delivery.identity.target_pid
                && decision.endpoint_pid == delivery.identity.endpoint_pid
                && decision.creator_pid == delivery.identity.creator_pid
                && decision.slot_generation == delivery.identity.slot_generation
                && decision.binding_generation == delivery.identity.binding_generation
                && decision.endpoint_delivery_generation
                    == delivery.identity.endpoint_delivery_generation
                && decision.endpoint_event_digest == delivery.identity.event_digest
                && decision.mechanism_plan_or_invalidation_digest
                    == delivery.identity.invalidation_digest;
            if self.fail_submit || !exact {
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
            }
            self.last_submitted_invalidation_identity =
                self.outstanding_invalidation_identity.take();
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Committed;
            Ok(())
        }

        fn invalidate_invalidation_delivery(
            &mut self,
            delivery: LinuxCompatProcessLifecycleInvalidationDeliveryV1,
        ) {
            self.last_terminal_identity_exact = Some(
                !delivery.resolved
                    && self.outstanding_invalidation_identity == Some(delivery.identity),
            );
            self.event = None;
            self.outstanding_invalidation_identity = None;
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
        }

        fn submit_thread_clone_decision(
            &mut self,
            decision: ExecutionLifecycleEndpointDecisionV1,
        ) -> Result<LinuxCompatThreadCloneKernelVerdictV1, LinuxCompatProcessLifecycleOfferErrorV1>
        {
            self.decision_count += 1;
            self.last_decision = Some(decision);
            self.clone_decisions.push(decision);
            let exact = self.outstanding_identity.is_some_and(|outstanding| {
                decision.operation == ExecutionLifecycleOperationV1::ThreadClone as u16
                    && decision.slot_index == outstanding.slot_index
                    && decision.target_pid == outstanding.target_pid
                    && decision.endpoint_pid == outstanding.endpoint_pid
                    && decision.creator_pid == outstanding.creator_pid
                    && decision.slot_generation == outstanding.slot_generation
                    && decision.binding_generation == outstanding.binding_generation
                    && decision.endpoint_delivery_generation
                        == outstanding.endpoint_delivery_generation
                    && decision.endpoint_event_digest == outstanding.event_digest
            });
            // The test Kernel applies the same ABI wire validator as 628.
            let wire = abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&decision);
            if !exact || wire.is_err() {
                self.outstanding_identity = None;
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
            }
            if decision.decision_kind == ExecutionLifecycleDecisionKindV1::Permit as u16 {
                return match self.clone_permit_behavior {
                    ExactThreadClonePermitBehaviorV1::Admit { root, incarnation } => {
                        self.outstanding_identity = None;
                        self.delivery_state = ExactLifecycleEndpointPortStateV1::Committed;
                        Ok(LinuxCompatThreadCloneKernelVerdictV1::Admitted(
                            thread_clone_admitted_receipt(&decision, root, incarnation),
                        ))
                    }
                    ExactThreadClonePermitBehaviorV1::Refuse(errno) => {
                        Ok(LinuxCompatThreadCloneKernelVerdictV1::Refused(
                            LinuxCloneErrnoV1::new(errno).expect("test errno"),
                        ))
                    }
                };
            }
            self.outstanding_identity = None;
            if decision.decision_kind != ExecutionLifecycleDecisionKindV1::Reject as u16
                || self.fail_clone_reject
            {
                self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
                return Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure);
            }
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Committed;
            Ok(LinuxCompatThreadCloneKernelVerdictV1::Accepted)
        }

        fn invalidate_thread_clone_offer(
            &mut self,
            identity: LinuxCompatProcessLifecycleOfferDeliveryIdentityV1,
        ) {
            self.last_terminal_identity_exact = Some(self.outstanding_identity == Some(identity));
            self.event = None;
            self.outstanding_identity = None;
            self.delivery_state = ExactLifecycleEndpointPortStateV1::Invalidated;
        }
    }

    fn exact_lifecycle_port(
        event: ExecutionLifecycleEndpointEventV1,
    ) -> ExactLifecycleEndpointPortV1 {
        ExactLifecycleEndpointPortV1 {
            swaps: Default::default(),
            event: Some(event),
            outstanding_identity: None,
            last_submitted_identity: None,
            outstanding_invalidation_identity: None,
            last_submitted_invalidation_identity: None,
            delivery_state: ExactLifecycleEndpointPortStateV1::Queued,
            force_dequeue_decode_failure: false,
            corrupt_claim_receipt: false,
            last_terminal_identity_exact: None,
            decision_count: 0,
            fail_submit: false,
            corrupt_ack: false,
            last_decision: None,
            clone_permit_behavior: ExactThreadClonePermitBehaviorV1::Refuse(abi::errno::EAGAIN),
            fail_clone_reject: false,
            clone_decisions: std::vec::Vec::new(),
            kernel_takes_reject: false,
        }
    }

    #[test]
    fn full_offer_drain_builds_exact_plan_and_commits_only_after_ack() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_offer_event(710);
        let target_pid = event.target_pid;
        let mut port = exact_lifecycle_port(event);

        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1,
            ),
            Ok(1)
        );
        assert_eq!(port.decision_count, 1);
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Committed
        );
        assert!(port.outstanding_identity.is_none());
        assert!(port.last_submitted_identity.is_none());
        assert_eq!(port.last_terminal_identity_exact, Some(true));
        let decision = port.last_decision.expect("exact decision");
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::Permit as u16
        );
        assert_eq!(
            decision.mechanism_plan_or_invalidation_digest,
            decision.mechanism_plan.envelope_digest
        );
        assert_eq!(get_u32(&decision.mechanism_plan.payload, 8), target_pid);
        assert_ne!(get_u64(&decision.mechanism_plan.payload, 40), 0);
        assert_ne!(get_u64(&decision.mechanism_plan.payload, 48), 0);
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::LiveOwned
        );
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1,
            ),
            Ok(0)
        );
    }

    fn drain_all(port: &mut ExactLifecycleEndpointPortV1) -> Result<usize, String> {
        drain_process_lifecycle_endpoint_nonblocking_v1(
            port,
            super::super::linux_process_lifecycle_registry_v1(),
            &binding_owner(),
            &mut LinuxCompatVforkCompositeCustodyV1::new(),
            LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1,
        )
        .map_err(|error| std::format!("{error:?}"))
    }

    /// A program was stopped while what it had started kept running, and the
    /// next program was given its slot. The server ended there, and with it
    /// every start after it (2026-12-24).
    #[test]
    fn a_program_starts_in_the_slot_of_one_that_ended_before_its_children() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let mut first = exact_lifecycle_port(initial_offer_event(920));
        assert_eq!(drain_all(&mut first), Ok(1));
        let former = full_pid(920);
        let mut second = exact_lifecycle_port(initial_offer_event(922));
        assert_eq!(drain_all(&mut second), Ok(1));
        let child = full_pid(922);
        {
            let mut inner = registry.inner.lock();
            inner.groups[pid_slot_v1(child)].parent_pid = former;
            inner.groups[pid_slot_v1(child)].process_group = former;
        }
        let next = former + (1 << PID_INDEX_BITS_V1);

        // Whether the former program ended is not known: this start alone is
        // refused, and the server goes on.
        let mut port = exact_lifecycle_port(initial_offer_event_of(next, 924));
        port.kernel_takes_reject = true;
        assert_eq!(drain_all(&mut port), Ok(2));
        assert_eq!(
            port.last_decision.expect("the last answer").decision_kind,
            ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        );
        assert_eq!(
            registry.group_record(former).expect("slot").leader_pid,
            former
        );

        let _exited = crate::syscall::exited_for_test(&[former]);
        let mut port = exact_lifecycle_port(initial_offer_event_of(next, 926));
        assert_eq!(drain_all(&mut port), Ok(1));
        assert_eq!(
            port.last_decision.expect("exact decision").decision_kind,
            ExecutionLifecycleDecisionKindV1::Permit as u16
        );
        assert_eq!(registry.group_record(next).expect("slot").leader_pid, next);
        let kept = registry.group_record(child).expect("slot");
        assert_eq!((kept.leader_pid, kept.process_group), (child, former));
        assert_eq!(kept.state, LinuxProcessLifecycleStateV1::LiveOwned);
    }

    #[test]
    fn typed_invalidation_ack_commits_exact_target_absence_only_after_kernel_ack() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let offer_event = initial_offer_event(720);
        let target_pid = offer_event.target_pid;
        let mut offer_port = exact_lifecycle_port(offer_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut offer_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );
        assert_eq!(
            registry.inner.lock().groups[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );

        let invalidation_event = initial_invalidation_event(offer_event);
        let mut invalidation_port = exact_lifecycle_port(invalidation_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut invalidation_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1,
            ),
            Ok(1)
        );
        let decision = invalidation_port
            .last_decision
            .expect("exact invalidation ACK");
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        );
        assert_ne!(decision.registry_generation, 0);
        assert_ne!(decision.topology_sequence, 0);
        let inner = registry.inner.lock();
        assert_eq!(
            inner.groups[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            inner.threads[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn endpoint_reject_invalidation_is_acked_pre_permit_and_preserves_absent_registry() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let offer_event = initial_offer_event(729);
        let target_pid = offer_event.target_pid;
        let reject_event = initial_reject_invalidation_event(
            offer_event,
            ExecutionLifecycleReasonV1::PayloadInvalid,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
        );
        let before = {
            let inner = registry.inner.lock();
            (
                inner.groups[pid_slot_v1(target_pid)],
                inner.threads[pid_slot_v1(target_pid)],
            )
        };
        assert_eq!(before.0.state, LinuxProcessLifecycleStateV1::Vacant);
        assert_eq!(before.1.state, LinuxProcessLifecycleStateV1::Vacant);

        let mut port = exact_lifecycle_port(reject_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );
        let decision = port.last_decision.expect("exact reject invalidation ACK");
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        );
        assert_eq!(
            (decision.registry_generation, decision.topology_sequence),
            (0, 0)
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Committed
        );
        let inner = registry.inner.lock();
        assert_eq!(inner.groups[pid_slot_v1(target_pid)], before.0);
        assert_eq!(inner.threads[pid_slot_v1(target_pid)], before.1);
    }

    #[test]
    fn endpoint_reject_reason_is_offer_delivered_only_with_exact_pair_and_audience() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let offer_event = initial_offer_event(730);
        for (reason, disposition) in [
            (
                ExecutionLifecycleReasonV1::PolicyRejected,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            ),
            (
                ExecutionLifecycleReasonV1::RegistryConflict,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            ),
            (
                ExecutionLifecycleReasonV1::MechanismRejected,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            ),
            (
                ExecutionLifecycleReasonV1::PayloadInvalid,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            ),
            (
                ExecutionLifecycleReasonV1::TargetQuarantined,
                ExecutionLifecycleTargetDispositionV1::OutcomeUnknown,
            ),
            (
                ExecutionLifecycleReasonV1::TargetAbsent,
                ExecutionLifecycleTargetDispositionV1::TargetAbsent,
            ),
        ] {
            let delivery = invalidation_delivery_from_event(initial_reject_invalidation_event(
                offer_event,
                reason,
                disposition,
            ));
            assert_eq!(
                validate_initial_process_invalidation_event_v1(&owner, &delivery),
                Ok(())
            );
        }

        let base_event = initial_reject_invalidation_event(
            offer_event,
            ExecutionLifecycleReasonV1::PayloadInvalid,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
        );
        let mut wrong_phase = invalidation_delivery_from_event(base_event);
        wrong_phase.invalidation.last_complete_transition =
            ExecutionLifecycleLastTransitionV1::PermitDelivered as u16;
        wrong_phase.invalidation.permit_digest = Digest256::from_bytes([0x91; 32]);
        rewrite_invalidation_delivery_for_test(&mut wrong_phase);
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_phase),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );

        let mut wrong_pair = invalidation_delivery_from_event(base_event);
        wrong_pair.invalidation.target_disposition =
            ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16;
        rewrite_invalidation_delivery_for_test(&mut wrong_pair);
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_pair),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );

        let mut wrong_audience = invalidation_delivery_from_event(base_event);
        wrong_audience.invalidation.audience_mask =
            EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
        rewrite_invalidation_delivery_for_test(&mut wrong_audience);
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_audience),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );
    }

    #[test]
    fn invalidation_ack_submit_failure_preserves_prepared_registry_and_invalidates_port() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let offer_event = initial_offer_event(727);
        let target_pid = offer_event.target_pid;
        let mut offer_port = exact_lifecycle_port(offer_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut offer_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );
        let before = {
            let inner = registry.inner.lock();
            (
                inner.groups[pid_slot_v1(target_pid)],
                inner.threads[pid_slot_v1(target_pid)],
            )
        };

        let invalidation_event = initial_invalidation_event(offer_event);
        let mut invalidation_port = exact_lifecycle_port(invalidation_event);
        invalidation_port.fail_submit = true;
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut invalidation_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1,
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
        );

        assert_eq!(invalidation_port.decision_count, 1);
        let decision = invalidation_port
            .last_decision
            .expect("prepared invalidation ACK");
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        );
        assert_eq!(decision.registry_generation, before.0.authority_generation);
        assert_eq!(
            decision.topology_sequence,
            before.0.installation_topology_sequence
        );
        assert_eq!(
            invalidation_port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert!(invalidation_port.event.is_none());
        assert!(
            invalidation_port
                .outstanding_invalidation_identity
                .is_none()
        );
        assert!(
            invalidation_port
                .last_submitted_invalidation_identity
                .is_none()
        );
        assert_eq!(invalidation_port.last_terminal_identity_exact, Some(true));
        let inner = registry.inner.lock();
        assert_eq!(inner.groups[pid_slot_v1(target_pid)], before.0);
        assert_eq!(inner.threads[pid_slot_v1(target_pid)], before.1);
    }

    #[test]
    fn creator_loss_invalidation_quarantines_the_exact_live_target() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let offer_event = initial_offer_event(726);
        let target_pid = offer_event.target_pid;
        let mut offer_port = exact_lifecycle_port(offer_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut offer_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );

        let mut delivery =
            invalidation_delivery_from_event(initial_invalidation_event(offer_event));
        delivery.invalidation.reason = ExecutionLifecycleReasonV1::CreatorLost as u16;
        delivery.invalidation.target_disposition =
            ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16;
        delivery.invalidation.audience_mask = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
        delivery.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize].copy_from_slice(
            &encode_execution_lifecycle_invalidation_v1(&delivery.invalidation),
        );
        delivery.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                delivery.event,
                delivery.invalidation,
            );
        let mut port = exact_lifecycle_port(delivery.event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );
        let inner = registry.inner.lock();
        assert_eq!(
            inner.groups[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            inner.threads[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn invalidation_prepare_drop_is_registry_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let offer_event = initial_offer_event(721);
        let target_pid = offer_event.target_pid;
        let mut offer_port = exact_lifecycle_port(offer_event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut offer_port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(1)
        );
        let delivery = invalidation_delivery_from_event(initial_invalidation_event(offer_event));
        let before = {
            let inner = registry.inner.lock();
            (
                inner.groups[pid_slot_v1(target_pid)],
                inner.threads[pid_slot_v1(target_pid)],
            )
        };
        let prepared = prepare_initial_process_invalidation_v1(registry, &owner, &delivery)
            .expect("mutation-free prepare");
        drop(prepared);
        let inner = registry.inner.lock();
        assert_eq!(inner.groups[pid_slot_v1(target_pid)], before.0);
        assert_eq!(inner.threads[pid_slot_v1(target_pid)], before.1);
    }

    #[test]
    fn permit_phase_invalidation_requires_the_exact_registry_target() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_invalidation_event(initial_offer_event(725));
        let target_pid = event.target_pid;
        let delivery = invalidation_delivery_from_event(event);
        assert_eq!(
            prepare_initial_process_invalidation_v1(registry, &owner, &delivery).err(),
            Some(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::StaleGeneration
            ))
        );
        let inner = registry.inner.lock();
        assert_eq!(
            inner.groups[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            inner.threads[pid_slot_v1(target_pid)].state,
            LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn absent_target_with_orphan_thread_is_rejected_without_registry_mutation() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_invalidation_event(initial_offer_event(728));
        let target_pid = event.target_pid;
        let orphan_pid = full_pid(929);
        let orphan_slot = pid_slot_v1(orphan_pid);
        let mut delivery = invalidation_delivery_from_event(event);
        delivery.invalidation.last_complete_transition =
            ExecutionLifecycleLastTransitionV1::OfferDelivered as u16;
        delivery.invalidation.permit_digest = Digest256::zero();
        delivery.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize].copy_from_slice(
            &encode_execution_lifecycle_invalidation_v1(&delivery.invalidation),
        );
        delivery.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                delivery.event,
                delivery.invalidation,
            );

        let before = {
            let mut inner = registry.inner.lock();
            inner.threads[orphan_slot] = LinuxThreadRecordV1 {
                state: LinuxProcessLifecycleStateV1::LiveOwned,
                pid: orphan_pid,
                tgid: target_pid,
                execution_domain: LinuxExecutionDomainIdentityV1::new(
                    delivery.invalidation.target_root,
                    delivery.invalidation.target_address_space_incarnation,
                )
                .expect("valid orphan execution domain"),
                group_authority_generation: 1,
                fence_epoch: 1,
                registration_generation: 1,
                mutation_sequence: 1,
                installation_topology_sequence: 1,
                clear_child_tid: 0,
                mechanism_generation: 1,
                mechanism_plan_digest: Digest256::from_bytes([0x91; 32]),
            };
            (
                inner.groups[pid_slot_v1(target_pid)],
                inner.threads[pid_slot_v1(target_pid)],
                inner.threads[orphan_slot],
            )
        };

        assert_eq!(
            prepare_initial_process_invalidation_v1(registry, &owner, &delivery).err(),
            Some(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::StaleGeneration
            ))
        );
        let inner = registry.inner.lock();
        assert_eq!(inner.groups[pid_slot_v1(target_pid)], before.0);
        assert_eq!(inner.threads[pid_slot_v1(target_pid)], before.1);
        assert_eq!(inner.threads[orphan_slot], before.2);
    }

    #[test]
    fn invalidation_rejects_a_delivery_identity_from_another_event() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let event = initial_invalidation_event(initial_offer_event(722));
        let mut delivery = invalidation_delivery_from_event(event);
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &delivery),
            Ok(())
        );
        delivery.identity.event_sequence ^= 1;
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &delivery),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );
    }

    #[test]
    fn invalidation_rejects_wrong_phase_generation_digest_and_audience() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let event = initial_invalidation_event(initial_offer_event(722));

        let mut wrong_phase = invalidation_delivery_from_event(event);
        wrong_phase.invalidation.last_complete_transition = 0;
        wrong_phase.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(
                &wrong_phase.invalidation,
            ));
        wrong_phase.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                wrong_phase.event,
                wrong_phase.invalidation,
            );
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_phase),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );

        let mut wrong_generation = invalidation_delivery_from_event(event);
        wrong_generation.invalidation.binding_generation ^= 1;
        wrong_generation.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(
                &wrong_generation.invalidation,
            ));
        wrong_generation.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                wrong_generation.event,
                wrong_generation.invalidation,
            );
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_generation),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );

        let mut wrong_digest = invalidation_delivery_from_event(event);
        wrong_digest.invalidation.invalidation_digest = Digest256::zero();
        wrong_digest.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(
                &wrong_digest.invalidation,
            ));
        wrong_digest.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                wrong_digest.event,
                wrong_digest.invalidation,
            );
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_digest),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );

        let mut wrong_audience = invalidation_delivery_from_event(event);
        wrong_audience.invalidation.audience_mask =
            EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        wrong_audience.event.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(
                &wrong_audience.invalidation,
            ));
        wrong_audience.identity =
            LinuxCompatProcessLifecycleInvalidationIdentityV1::from_exact_copied_fields(
                wrong_audience.event,
                wrong_audience.invalidation,
            );
        assert_eq!(
            validate_initial_process_invalidation_event_v1(&owner, &wrong_audience),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );
    }

    #[test]
    fn malformed_full_envelope_is_mutation_zero_before_registry_prepare() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let mut event = initial_offer_event(711);
        let target_pid = event.target_pid;
        event.body[192 + 480] = 1;
        let mut port = exact_lifecycle_port(event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope)
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Restored
        );
        assert_eq!(port.event, Some(event));
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn initial_process_parser_rejects_thread_clone_and_drain_routes_it_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let mut event = initial_offer_event(712);
        let target_pid = event.target_pid;
        event.operation = ExecutionLifecycleOperationV1::ThreadClone as u16;
        // The InitialProcess parser never decodes a ThreadClone event.
        assert!(matches!(
            parse_initial_process_offer_event_v1(&owner, event),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::UnsupportedOperation)
        ));
        // The drain routes it to the ThreadClone parser, which refuses the
        // InitialProcess-shaped body (creation binding present) without any
        // decision or registry step.
        let mut port = exact_lifecycle_port(event);
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1,
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer)
        );
        assert_eq!(port.decision_count, 0);
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert_eq!(port.last_terminal_identity_exact, Some(true));
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );
    }

    // ---- A4.2 ThreadClone serve path (section 7.2) ----

    const CLONE_THREAD_FLAGS: u64 = 0x3d0f00;
    const CLONE_SIGCHLD: u64 = 17;
    const CLONE_VM: u64 = 0x100;
    const CLONE_VFORK: u64 = 0x4000;
    const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;
    const CLONE_CHILD_SETTID: u64 = 0x0100_0000;
    const CLONE_STACK: u64 = 0x3687_4a440;
    const CLONE_TID_SLOT: u64 = 0x3687_4ac50;
    const CLONE_TLS: u64 = 0x3687_4b2c0;

    #[derive(Clone, Copy)]
    struct CloneTestParentV1 {
        pid: u32,
        root: u64,
        incarnation: u64,
    }

    impl CloneTestParentV1 {
        fn domain(&self) -> LinuxExecutionDomainIdentityV1 {
            LinuxExecutionDomainIdentityV1::new(self.root, self.incarnation)
                .expect("parent execution identity")
        }
    }

    fn drain_once(
        port: &mut ExactLifecycleEndpointPortV1,
        custody: &mut LinuxCompatVforkCompositeCustodyV1<'static>,
    ) -> Result<usize, LinuxCompatProcessLifecycleOfferErrorV1> {
        drain_process_lifecycle_endpoint_nonblocking_v1(
            port,
            super::super::linux_process_lifecycle_registry_v1(),
            &binding_owner(),
            custody,
            1,
        )
    }

    /// One LiveOwned Linux process registered through the exact
    /// InitialProcess endpoint path; it is the clone parent.
    fn live_clone_parent(index: u32) -> CloneTestParentV1 {
        let mut port = exact_lifecycle_port(initial_offer_event(index));
        assert_eq!(
            drain_once(&mut port, &mut LinuxCompatVforkCompositeCustodyV1::new()),
            Ok(1)
        );
        CloneTestParentV1 {
            pid: full_pid(index),
            root: 0x0000_0000_0400_0000 + u64::from(index) * 0x1000,
            incarnation: 0x1000 + u64::from(index),
        }
    }

    fn thread_clone_offer(
        parent: CloneTestParentV1,
        child_index: u32,
        raw_flags: u64,
        stack: u64,
        parent_tid_addr: u64,
        tls: u64,
        child_tid_addr: u64,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let policy = abi::execution_lifecycle_clone::ExecutionLifecycleThreadClonePolicyPayloadV1 {
            version: abi::execution_lifecycle_clone::EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: abi::execution_lifecycle_clone::EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            syscall_nr: abi::execution_lifecycle_clone::LINUX_CLONE_SYSCALL_NR_V1,
            parent_pid: parent.pid,
            child_pid: full_pid(child_index),
            raw_flags,
            stack,
            parent_tid_addr,
            child_tid_addr,
            tls,
            parent_root: parent.root,
            parent_address_space_incarnation: parent.incarnation,
            parent_address_revision: 0x2000 + u64::from(child_index),
            parent_trap_generation: 9,
            ..Default::default()
        };
        crate::clone_offer::thread_clone_offer_event_for_test_v1(
            &binding_owner().descriptor(),
            policy,
            child_index % EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1 as u32,
            0x5100 + u64::from(child_index),
            0x6100 + u64::from(child_index),
            0x7100 + u64::from(child_index),
            (child_index % 0x60) as u8 + 0x20,
        )
    }

    fn thread_clone_invalidation_event(
        offer_event: ExecutionLifecycleEndpointEventV1,
        last_complete_transition: ExecutionLifecycleLastTransitionV1,
        reason: ExecutionLifecycleReasonV1,
        target_disposition: ExecutionLifecycleTargetDispositionV1,
        audience_mask: u16,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let receipt =
            decode_mechanism_receipt_v1(&offer_event.body[704..]).expect("exact clone receipt");
        let invalidation = ExecutionLifecycleInvalidationV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            last_complete_transition: last_complete_transition as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: target_disposition as u16,
            reason: reason as u16,
            audience_mask,
            slot_index: offer_event.slot_index,
            target_pid: offer_event.target_pid,
            creator_pid: offer_event.creator_pid,
            endpoint_pid: offer_event.endpoint_pid,
            slot_generation: offer_event.slot_generation,
            binding_generation: offer_event.binding_generation,
            endpoint_delivery_generation: offer_event.endpoint_delivery_generation + 1,
            creator_delivery_generation: offer_event.endpoint_delivery_generation + 2,
            invalidation_generation: 1,
            target_root: receipt.target_root,
            target_address_revision: receipt.target_address_revision,
            offer_digest: receipt.offer_digest,
            permit_digest: Digest256::zero(),
            invalidation_digest: Digest256::from_bytes([0xc2; 32]),
            target_address_space_incarnation: receipt.target_address_space_incarnation,
            reserved0: [0; 64],
        };
        let encoded = encode_execution_lifecycle_invalidation_v1(&invalidation);
        let mut body = [0u8; 896];
        body[..encoded.len()].copy_from_slice(&encoded);
        ExecutionLifecycleEndpointEventV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index: invalidation.slot_index,
            target_pid: invalidation.target_pid,
            endpoint_pid: invalidation.endpoint_pid,
            creator_pid: invalidation.creator_pid,
            slot_generation: invalidation.slot_generation,
            binding_generation: invalidation.binding_generation,
            endpoint_delivery_generation: invalidation.endpoint_delivery_generation,
            event_sequence: offer_event.event_sequence + 1,
            payload_len: u32::from(EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1),
            reserved1: 0,
            event_digest: Digest256::from_bytes([0xc3; 32]),
            reserved2: [0; 24],
            body,
        }
    }

    fn permit_plan(
        decision: &ExecutionLifecycleEndpointDecisionV1,
    ) -> abi::execution_lifecycle_clone::ExecutionCloneMechanismPlanPayloadV1 {
        match abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(decision) {
            Ok(abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::Permit(plan)) => plan,
            other => panic!("expected an exact ThreadClone Permit: {other:?}"),
        }
    }

    fn assert_reject(
        decision: &ExecutionLifecycleEndpointDecisionV1,
        reason: ExecutionLifecycleReasonV1,
        errno: isize,
    ) {
        assert_eq!(
            abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(decision),
            Ok(abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::Reject {
                errno: -(errno as i32)
            })
        );
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::Reject as u16
        );
        assert_eq!(decision.decision_reason, reason as u16);
        assert_eq!(
            (decision.registry_generation, decision.topology_sequence),
            (0, 0)
        );
    }

    fn registry_slots(
        pids: &[u32],
    ) -> std::vec::Vec<(LinuxProcessGroupRecordV1, LinuxThreadRecordV1)> {
        let inner = super::super::linux_process_lifecycle_registry_v1()
            .inner
            .lock();
        pids.iter()
            .map(|pid| {
                (
                    inner.groups[pid_slot_v1(*pid)],
                    inner.threads[pid_slot_v1(*pid)],
                )
            })
            .collect()
    }

    fn live_process(pid: u32) -> super::super::LinuxProcessLiveIdentityV1 {
        super::super::linux_process_lifecycle_registry_v1()
            .resolve_live_process_for_thread(pid)
            .expect("live process")
    }

    #[test]
    fn thread_clone_offer_is_planned_permitted_and_admitted_on_the_shared_root() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(740);
        let child_pid = full_pid(741);
        let event = thread_clone_offer(
            parent,
            741,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        );
        let mut port = exact_lifecycle_port(event);
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));

        assert_eq!(port.clone_decisions.len(), 1);
        let permit = port.clone_decisions[0];
        let plan = permit_plan(&permit);
        assert_eq!(
            plan.address_space_mode,
            ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup as u16
        );
        assert_eq!(plan.child_pid, child_pid);
        assert_eq!(plan.parent_pid, parent.pid);
        assert_eq!(plan.linux_group_id, parent.pid);
        assert_eq!(
            plan.linux_parent_group_id,
            super::super::INIT_REAPER_PLACEHOLDER_PID_V1
        );
        // Until A5 the Linux TID is the child's full PID.
        assert_eq!(
            (plan.parent_tid_addr, plan.parent_tid_value),
            (CLONE_TID_SLOT, child_pid)
        );
        assert_eq!(plan.clear_child_tid_addr, CLONE_TID_SLOT);
        assert_ne!(
            plan.resource_operation_mask
                & abi::execution_lifecycle_clone::EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1,
            0
        );
        assert_eq!(
            (permit.registry_generation, permit.topology_sequence),
            (plan.registry_generation, plan.topology_sequence)
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Committed
        );
        assert!(port.outstanding_identity.is_none());

        let child = registry.inner.lock().threads[pid_slot_v1(child_pid)];
        assert_eq!(child.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(child.pid, child_pid);
        assert_eq!(child.tgid, parent.pid);
        assert_eq!(child.execution_domain, parent.domain());
        assert_eq!(child.clear_child_tid, CLONE_TID_SLOT);
        assert_eq!(child.registration_generation, plan.registry_generation);
        assert_eq!(child.mechanism_generation, event.slot_generation);
        assert_eq!(
            child.mechanism_plan_digest,
            permit.mechanism_plan.envelope_digest
        );
        // The exact admitted receipt released the parent group's guard.
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7401);
        assert_eq!(custody.retained(), 0);
    }

    #[test]
    fn fork_offer_binds_the_admitted_child_root_and_releases_the_parent_guard() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(743);
        let child_pid = full_pid(744);
        let child_root = 0x0000_0000_0900_0000 + 744 * 0x1000;
        let child_incarnation = 0x9744;
        let event = thread_clone_offer(
            parent,
            744,
            CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID | CLONE_SIGCHLD,
            0,
            0,
            0,
            CLONE_TID_SLOT,
        );
        let mut port = exact_lifecycle_port(event);
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: child_root,
            incarnation: child_incarnation,
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));

        let plan = permit_plan(&port.clone_decisions[0]);
        assert_eq!(port.clone_decisions.len(), 1);
        assert_eq!(
            plan.address_space_mode,
            ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup as u16
        );
        assert_eq!(plan.linux_group_id, child_pid);
        assert_eq!(plan.linux_parent_group_id, parent.pid);
        assert_eq!(
            (plan.child_tid_addr, plan.child_tid_value),
            (CLONE_TID_SLOT, child_pid)
        );
        assert_eq!(plan.exit_signal, 17);

        let admitted = LinuxExecutionDomainIdentityV1::new(child_root, child_incarnation)
            .expect("admitted child root");
        let (group, leader) = registry_slots(&[child_pid])[0];
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(group.leader_pid, child_pid);
        assert_eq!(group.parent_pid, parent.pid);
        assert_eq!(group.execution_domain, admitted);
        assert_ne!(group.fence_epoch, 0);
        assert_eq!(leader.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(leader.tgid, child_pid);
        assert_eq!(leader.execution_domain, admitted);
        assert_eq!(leader.clear_child_tid, CLONE_TID_SLOT);
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7431);
        super::super::tests::assert_drains(registry, live_process(child_pid), 0x7441);
        assert_eq!(custody.retained(), 0);
    }

    #[test]
    fn vfork_offer_admits_on_the_parent_root_and_holds_the_composite_fence() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(746);
        let child_pid = full_pid(747);
        let event = thread_clone_offer(
            parent,
            747,
            CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
            CLONE_STACK,
            0,
            0,
            0,
        );
        let mut port = exact_lifecycle_port(event);
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));

        let plan = permit_plan(&port.clone_decisions[0]);
        assert_eq!(
            plan.address_space_mode,
            ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup as u16
        );
        assert_eq!(
            plan.parent_disposition,
            abi::execution_lifecycle_clone::ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit
                as u16
        );
        assert_eq!(plan.linux_group_id, child_pid);
        let (group, leader) = registry_slots(&[child_pid])[0];
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(group.execution_domain, parent.domain());
        assert_eq!(leader.execution_domain, parent.domain());
        // The composite fence holds both TGID guards while the root is shared.
        assert_eq!(custody.retained(), 1);
        super::super::tests::assert_drain_pending(registry, live_process(parent.pid), 0x7461, 1);
        super::super::tests::assert_drain_pending(registry, live_process(child_pid), 0x7471, 1);

        // This pair and nothing wider: a second vfork of the same parent is a
        // registry-conflict Reject (EAGAIN) with no registry mutation.
        let second_child = full_pid(748);
        let before = registry_slots(&[parent.pid, child_pid, second_child]);
        let mut second = exact_lifecycle_port(thread_clone_offer(
            parent,
            748,
            CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
            CLONE_STACK,
            0,
            0,
            0,
        ));
        second.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        assert_eq!(drain_once(&mut second, &mut custody), Ok(1));
        assert_eq!(second.clone_decisions.len(), 1);
        assert_reject(
            &second.clone_decisions[0],
            ExecutionLifecycleReasonV1::RegistryConflict,
            abi::errno::EAGAIN,
        );
        assert_eq!(
            registry_slots(&[parent.pid, child_pid, second_child]),
            before
        );
        assert_eq!(custody.retained(), 1);
    }

    #[test]
    fn shared_v2_offers_release_only_the_matching_child_and_domain() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(970);
        let sibling = CloneTestParentV1 {
            pid: full_pid(971),
            ..parent
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::with_siblings();
        let mut admit = |event| {
            let mut port = exact_lifecycle_port(event);
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
            assert_eq!(port.clone_decisions.len(), 1);
            permit_plan(&port.clone_decisions[0]).child_pid
        };
        assert_eq!(
            admit(thread_clone_offer(
                parent,
                971,
                CLONE_THREAD_FLAGS,
                CLONE_STACK,
                CLONE_TID_SLOT,
                CLONE_TLS,
                CLONE_TID_SLOT
            )),
            full_pid(971)
        );
        let flags = CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD;
        let first = admit(thread_clone_offer(parent, 972, flags, CLONE_STACK, 0, 0, 0));
        let second = admit(thread_clone_offer(
            sibling,
            973,
            flags,
            CLONE_STACK,
            0,
            0,
            0,
        ));
        assert_eq!([first, second], [full_pid(972), full_pid(973)]);
        assert!(custody.waiting.is_empty());
        assert_eq!(custody.retained(), 2);
        let old = parent.domain();
        let new =
            LinuxExecutionDomainIdentityV1::new(parent.root + 0x900000, parent.incarnation + 5001)
                .unwrap();
        let stale =
            LinuxExecutionDomainIdentityV1::new(parent.root, parent.incarnation + 1).unwrap();
        assert!(
            custody
                .rebind_after_image_swap(registry, second, stale, new)
                .is_err()
        );
        assert_eq!(custody.retained(), 2);
        custody
            .rebind_after_image_swap(registry, second, old, new)
            .unwrap();
        assert_eq!(custody.retained(), 1);
        assert!(
            custody
                .rebind_after_image_swap(registry, second, old, new)
                .is_err()
        );
        assert_eq!(custody.retained(), 1);
        custody.release_exited_children_with(|pid| {
            assert_eq!(pid, first);
            Ok(Some(0))
        });
        assert_eq!(custody.retained(), 0);
        let records = registry_slots(&[first, second, parent.pid]);
        assert_eq!(records[0].0.state, LinuxProcessLifecycleStateV1::Vacant);
        assert_eq!(records[1].0.execution_domain, new);
        assert_eq!(records[2].0.execution_domain, old);
        assert!(records[1].0.sibling_issuer.is_none());
    }

    #[test]
    fn a_parent_can_replace_itself_after_reaping_a_shared_child_without_an_intervening_offer() {
        let _lock = lifecycle_test_guard();
        for (slot, answer) in [(1000, Ok(Some(36))), (1002, Err(crate::Error::NotFound))] {
            let parent = live_clone_parent(slot);
            let child = full_pid(slot + 1);
            let mut custody = LinuxCompatVforkCompositeCustodyV1::with_siblings();
            let mut offer = exact_lifecycle_port(thread_clone_offer(
                parent,
                slot + 1,
                CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
                CLONE_STACK,
                0,
                0,
                0,
            ));
            offer.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            assert_eq!(drain_once(&mut offer, &mut custody), Ok(1));
            assert_eq!(custody.retained(), 1);
            let old = parent.domain();
            let new = LinuxExecutionDomainIdentityV1::new(
                parent.root + 0x1800000,
                parent.incarnation + 8100,
            )
            .unwrap();
            let before = registry_slots(&[parent.pid, child]);
            // A foreign domain cannot trigger the child observation. Nor
            // can a missing observation prove the end of a shared child.
            for result in [Ok(None), Err(crate::Error::PermissionDenied)] {
                assert!(
                    custody
                        .swapped(parent.pid, old, new, |p| {
                            assert_eq!(p, child);
                            result
                        })
                        .is_err()
                );
                assert_eq!(registry_slots(&[parent.pid, child]), before);
                assert_eq!(custody.retained(), 1);
            }
            let stale =
                LinuxExecutionDomainIdentityV1::new(parent.root, parent.incarnation + 1).unwrap();
            assert!(
                custody
                    .swapped(parent.pid, stale, new, |_| panic!("wrong parent image"))
                    .is_err()
            );
            assert_eq!(custody.retained(), 1);
            assert_eq!(
                custody.swapped(parent.pid, old, new, |p| {
                    assert_eq!(p, child);
                    answer
                }),
                Ok(())
            );
            assert_eq!(custody.retained(), 0);
            let slots = registry_slots(&[parent.pid, child]);
            assert_eq!(slots[0].0.execution_domain, new);
            assert_eq!(slots[0].1.execution_domain, new);
            assert_eq!(slots[1].0.state, LinuxProcessLifecycleStateV1::Vacant);
            assert_eq!(slots[1].1.state, LinuxProcessLifecycleStateV1::Vacant);
        }
    }

    #[test]
    fn a_clone_immediately_after_exec_consumes_preceding_swaps_before_planning() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        for (base, flags) in [
            (980, CLONE_SIGCHLD),
            (984, CLONE_THREAD_FLAGS),
            (988, CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD),
        ] {
            let original = live_clone_parent(base);
            let mut custody = LinuxCompatVforkCompositeCustodyV1::with_siblings();
            let mut child = exact_lifecycle_port(thread_clone_offer(
                original,
                base + 1,
                CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
                CLONE_STACK,
                0,
                0,
                0,
            ));
            child.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: original.root,
                incarnation: original.incarnation,
            };
            assert_eq!(drain_once(&mut child, &mut custody), Ok(1));
            assert_eq!(custody.retained(), 1);
            let caller = CloneTestParentV1 {
                pid: full_pid(base + 1),
                root: original.root + 0x900000,
                incarnation: original.incarnation + 555,
            };
            let middle = LinuxExecutionDomainIdentityV1::new(
                original.root + 0x600000,
                original.incarnation + 500,
            )
            .unwrap();
            let thread = flags == CLONE_THREAD_FLAGS;
            let tid = if thread { CLONE_TID_SLOT } else { 0 };
            let tls = if thread { CLONE_TLS } else { 0 };
            let stack = if flags == CLONE_SIGCHLD {
                0
            } else {
                CLONE_STACK
            };
            let mut port = exact_lifecycle_port(thread_clone_offer(
                caller,
                base + 2,
                flags,
                stack,
                tid,
                tls,
                tid,
            ));
            port.swaps.extend([
                (caller.pid, original.domain(), middle),
                (caller.pid, middle, caller.domain()),
                // Later unrelated work stays for the resident poll.
                (original.pid, original.domain(), middle),
            ]);
            let private = flags == CLONE_SIGCHLD;
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: if private {
                    caller.root + 0x300000
                } else {
                    caller.root
                },
                incarnation: if private {
                    caller.incarnation + 777
                } else {
                    caller.incarnation
                },
            };
            assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
            assert_eq!(port.swaps.len(), 1);
            assert_eq!(port.clone_decisions.len(), 1);
            assert_eq!(
                permit_plan(&port.clone_decisions[0]).child_pid,
                full_pid(base + 2)
            );
            assert_eq!(
                registry.clone_parent_facts(original.pid).unwrap().2,
                original.domain()
            );
            assert_eq!(
                registry.clone_parent_facts(caller.pid).unwrap().2,
                caller.domain()
            );
            assert_eq!(custody.retained(), usize::from(!private && !thread));
            custody.release_exited_children_with(|_| Ok(Some(0)));
        }
    }

    #[test]
    fn a_captured_root_cannot_replace_a_missing_or_wrong_swap_receipt() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(996);
        let mut custody = LinuxCompatVforkCompositeCustodyV1::with_siblings();
        let stale = CloneTestParentV1 {
            incarnation: parent.incarnation + 1,
            ..parent
        };
        let event = thread_clone_offer(stale, 997, CLONE_SIGCHLD, 0, 0, 0, 0);
        let before = registry_slots(&[parent.pid, full_pid(997)]);
        let mut port = exact_lifecycle_port(event);
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert_reject(
            &port.clone_decisions[0],
            ExecutionLifecycleReasonV1::RegistryConflict,
            abi::errno::EAGAIN,
        );
        assert_eq!(registry_slots(&[parent.pid, full_pid(997)]), before);
        assert!(custody.waiting.is_empty());
        let mut port = exact_lifecycle_port(event);
        port.swaps
            .push_back((parent.pid, stale.domain(), parent.domain()));
        assert_eq!(
            drain_once(&mut port, &mut custody),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)
        );
        assert!(port.clone_decisions.is_empty());
        assert_eq!(registry_slots(&[parent.pid, full_pid(997)]), before);
    }

    #[test]
    fn overlapping_sibling_spawn_waits_for_exact_vfork_and_reuses_its_original_delivery() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(910);
        let sibling = CloneTestParentV1 {
            pid: full_pid(911),
            ..parent
        };
        let admit = |event| {
            let mut port = exact_lifecycle_port(event);
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            port
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        let mut thread = admit(thread_clone_offer(
            parent,
            911,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        ));
        assert_eq!(drain_once(&mut thread, &mut custody), Ok(1));
        let flags = CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD;
        let mut port = admit(thread_clone_offer(parent, 912, flags, CLONE_STACK, 0, 0, 0));
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        let event = thread_clone_offer(sibling, 913, flags, CLONE_STACK, 0, 0, 0);
        port.event = Some(event);
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert_eq!(port.clone_decisions.len(), 1);
        assert!(port.outstanding_identity.is_none());
        assert_eq!(custody.waiting.len(), 1);
        assert_eq!(custody.retained(), 1);
        // An unrelated slot invalidation cannot clear this exact delivery.
        let mut different = decode_execution_lifecycle_invalidation_v1(
            &[0; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize],
        );
        different.slot_index = event.slot_index;
        different.slot_generation = event.slot_generation.wrapping_add(1);
        custody.cancel_invalidated(&different);
        assert_eq!(custody.waiting.len(), 1);
        assert_eq!(drain_once(&mut port, &mut custody), Ok(0));
        let fence = custody.fences.iter_mut().find_map(Option::take).unwrap();
        fence
            .release_on_child_exec(
                LinuxExecutionDomainIdentityV1::new(
                    parent.root + 0x900000,
                    parent.incarnation + 5000,
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert_eq!(port.clone_decisions.len(), 2);
        let decision = &port.clone_decisions[1];
        assert_eq!(decision.slot_generation, event.slot_generation);
        assert_eq!(
            decision.endpoint_delivery_generation,
            event.endpoint_delivery_generation
        );
        assert_eq!(permit_plan(decision).child_pid, full_pid(913));
        assert_eq!(custody.retained(), 1);
        assert!(custody.waiting.is_empty());

        // A new offer from the other caller now waits on 913. The kernel can
        // invalidate this original delivery without registering or waking 914.
        let cancelled = thread_clone_offer(parent, 914, flags, CLONE_STACK, 0, 0, 0);
        port.event = Some(cancelled);
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert_eq!(custody.waiting.len(), 1);
        port.event = Some(thread_clone_invalidation_event(
            cancelled,
            ExecutionLifecycleLastTransitionV1::OfferDelivered,
            ExecutionLifecycleReasonV1::MechanismRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
        ));
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert!(custody.waiting.is_empty());
        assert_eq!(custody.retained(), 1);
        assert_eq!(port.clone_decisions.len(), 2);
        assert_eq!(
            registry_slots(&[full_pid(914)])[0].0.state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(drain_once(&mut port, &mut custody), Ok(0));
    }

    #[test]
    fn a_clone_that_shares_memory_must_name_the_parents_current_address_space() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(930);
        let child_pid = full_pid(931);
        let before = registry_slots(&[parent.pid, child_pid]);
        let old_root = CloneTestParentV1 {
            root: parent.root + 0x1000,
            ..parent
        };
        let old_incarnation = CloneTestParentV1 {
            incarnation: parent.incarnation + 1,
            ..parent
        };
        for captured in [old_root, old_incarnation] {
            for flags in [CLONE_THREAD_FLAGS, CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD] {
                let mut port = exact_lifecycle_port(thread_clone_offer(
                    captured,
                    931,
                    flags,
                    CLONE_STACK,
                    CLONE_TID_SLOT,
                    CLONE_TLS,
                    CLONE_TID_SLOT,
                ));
                let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
                assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
                assert_reject(
                    &port.clone_decisions[0],
                    ExecutionLifecycleReasonV1::RegistryConflict,
                    abi::errno::EAGAIN,
                );
                assert_eq!(registry_slots(&[parent.pid, child_pid]), before);
            }
        }
    }

    #[test]
    fn an_image_swap_moves_only_the_process_that_had_the_old_address_space() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(932);
        let child_pid = full_pid(933);
        let mut port = exact_lifecycle_port(thread_clone_offer(
            parent,
            933,
            CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
            CLONE_STACK,
            0,
            0,
            0,
        ));
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));

        let domain = |offset: u64| {
            LinuxExecutionDomainIdentityV1::new(
                parent.root + 0x0090_0000 + offset,
                parent.incarnation + 5000 + offset,
            )
            .unwrap()
        };
        let old = parent.domain();
        for (claimed, new) in [(domain(0x1000), domain(0)), (old, old)] {
            assert!(
                custody
                    .rebind_after_image_swap(registry, child_pid, claimed, new)
                    .is_err()
            );
            assert_eq!(custody.retained(), 1);
        }
        assert_eq!(
            custody.rebind_after_image_swap(registry, child_pid, old, domain(0)),
            Ok(())
        );
        assert_eq!(custody.retained(), 0);
        let after = registry_slots(&[parent.pid, child_pid]);
        assert_eq!(after[0].0.execution_domain, old);
        assert_eq!(after[1].0.execution_domain, domain(0));
        // The parent now has its address space alone, so it may swap too.
        assert!(
            custody
                .rebind_after_image_swap(registry, parent.pid, domain(0x1000), domain(0x2000))
                .is_err()
        );
        assert_eq!(
            custody.rebind_after_image_swap(registry, parent.pid, old, domain(0x2000)),
            Ok(())
        );
    }

    #[test]
    fn exited_vfork_child_releases_its_fence_and_lets_the_parent_vfork_again() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(880);
        let child_pid = full_pid(881);
        let vfork_offer = |slot| {
            let mut port = exact_lifecycle_port(thread_clone_offer(
                parent,
                slot,
                CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
                CLONE_STACK,
                0,
                0,
                0,
            ));
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            port
        };
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        let mut first = vfork_offer(881);
        assert_eq!(drain_once(&mut first, &mut custody), Ok(1));
        assert_eq!(custody.retained(), 1);

        // A live or unknown answer keeps the fence and the child's records.
        for answer in [Ok(None), Err(crate::Error::PermissionDenied)] {
            custody.release_exited_children_with(|_| answer);
            assert_eq!(custody.retained(), 1);
        }
        assert_eq!(
            registry_slots(&[child_pid])[0].0.state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );

        // The exact exit releases the fence and retires the child.
        custody.release_exited_children_with(|pid| {
            assert_eq!(pid, child_pid);
            Err(crate::Error::NotFound)
        });
        assert_eq!(custody.retained(), 0);
        let (group, leader) = registry_slots(&[child_pid])[0];
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::Vacant);
        assert_eq!(leader.state, LinuxProcessLifecycleStateV1::Vacant);
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7481);

        // The swap of a program this short is read after its end. The same
        // record of a process that did not end is not one.
        let domain = |n| LinuxExecutionDomainIdentityV1::new(parent.root + n, 1 + n).unwrap();
        let (old, new) = (domain(0x900000), domain(0xa00000));
        for (before, after, answer) in [
            (old, new, Ok(Some(0))),
            (new, domain(0xb00000), Err(crate::Error::NotFound)),
        ] {
            assert_eq!(
                custody.swapped(child_pid, before, after, |pid| {
                    assert_eq!(pid, child_pid);
                    answer
                }),
                Ok(())
            );
        }
        for answer in [Ok(None), Err(crate::Error::PermissionDenied)] {
            assert_eq!(
                custody.swapped(child_pid, old, new, |_| answer),
                Err(crate::Error::InvalidArgument)
            );
        }
        assert_eq!(
            custody.swapped(child_pid, old, old, |_| panic!("invalid swap")),
            Err(crate::Error::InvalidArgument)
        );

        // The parent shares its root again with its next vfork child.
        let mut second = vfork_offer(882);
        assert_eq!(drain_once(&mut second, &mut custody), Ok(1));
        assert!(permit_plan(&second.clone_decisions[0]).child_pid == full_pid(882));
        assert_eq!(custody.retained(), 1);

        // A delayed record for the same slot, from a different generation,
        // cannot take this child's fence. A wrong old root cannot take it either.
        let later = (2 << PID_INDEX_BITS_V1) | 882;
        assert_eq!(
            custody.swapped(later, old, new, |pid| {
                assert_eq!(pid, later);
                Err(crate::Error::NotFound)
            }),
            Ok(())
        );
        assert_eq!(
            custody.swapped(full_pid(882), old, new, |_| panic!("wrong old root")),
            Err(crate::Error::InvalidArgument)
        );
        assert_eq!(custody.retained(), 1);
        let shared = LinuxExecutionDomainIdentityV1::new(parent.root, parent.incarnation).unwrap();
        assert_eq!(
            custody.swapped(full_pid(882), shared, new, |_| panic!("live vfork child")),
            Ok(())
        );
        assert_eq!(custody.retained(), 0);
    }

    /// `subprocess.run(["/no/such"])`, then the end of that program: the next
    /// one the Kernel starts gets its PID slot.
    #[test]
    fn a_process_starts_in_the_slot_of_a_parent_whose_vfork_child_never_ran_a_program() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(884);
        let child_pid = full_pid(885);
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        let mut vfork = exact_lifecycle_port(thread_clone_offer(
            parent,
            885,
            CLONE_VM | CLONE_VFORK | CLONE_SIGCHLD,
            CLONE_STACK,
            0,
            0,
            0,
        ));
        vfork.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        assert_eq!(drain_once(&mut vfork, &mut custody), Ok(1));
        assert_eq!(custody.retained(), 1);

        let exited = crate::syscall::exited_for_test(&[child_pid, parent.pid]);
        let next = (2 << PID_INDEX_BITS_V1) | 884;
        let mut port = exact_lifecycle_port(initial_offer_event_of(next, 1884));
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        drop(exited);
        assert_eq!(custody.retained(), 0);
        let slots = registry_slots(&[next, child_pid]);
        assert_eq!(slots[0].0.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(slots[0].0.leader_pid, next);
        assert_eq!(slots[1].0.state, LinuxProcessLifecycleStateV1::Vacant);
    }

    #[test]
    fn refused_permit_is_rejected_with_the_kernel_errno_and_retires_the_registration() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(750);
        let child_pid = full_pid(751);
        let event = thread_clone_offer(
            parent,
            751,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        );
        let mut port = exact_lifecycle_port(event);
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Refuse(abi::errno::ENOMEM);
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));

        // One Permit, then one Reject of the same offer carrying -ENOMEM.
        assert_eq!(port.clone_decisions.len(), 2);
        let permit = port.clone_decisions[0];
        let reject = port.clone_decisions[1];
        permit_plan(&permit);
        assert_reject(
            &reject,
            ExecutionLifecycleReasonV1::MechanismRejected,
            abi::errno::ENOMEM,
        );
        assert_eq!(reject.offer_digest, permit.offer_digest);
        assert_eq!(reject.endpoint_event_digest, permit.endpoint_event_digest);
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Committed
        );
        let (_, child) = registry_slots(&[child_pid])[0];
        assert_eq!(child.state, LinuxProcessLifecycleStateV1::Vacant);
        let (parent_group, parent_thread) = registry_slots(&[parent.pid])[0];
        assert_eq!(parent_group.state, LinuxProcessLifecycleStateV1::LiveOwned);
        assert_eq!(parent_thread.state, LinuxProcessLifecycleStateV1::LiveOwned);
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7501);

        // The Kernel's invalidation for that Reject is acknowledged exactly
        // with no registry effect.
        let before = registry_slots(&[parent.pid, child_pid]);
        let mut invalidation = exact_lifecycle_port(thread_clone_invalidation_event(
            event,
            ExecutionLifecycleLastTransitionV1::OfferDelivered,
            ExecutionLifecycleReasonV1::MechanismRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
                | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
        ));
        assert_eq!(drain_once(&mut invalidation, &mut custody), Ok(1));
        assert_eq!(
            invalidation.last_decision.expect("ACK").decision_kind,
            ExecutionLifecycleDecisionKindV1::InvalidationAck as u16
        );
        assert_eq!(registry_slots(&[parent.pid, child_pid]), before);

        // A refused new-group Permit retires the whole child pair.
        let fork_child = full_pid(752);
        let mut fork =
            exact_lifecycle_port(thread_clone_offer(parent, 752, CLONE_SIGCHLD, 0, 0, 0, 0));
        fork.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Refuse(abi::errno::EAGAIN);
        assert_eq!(drain_once(&mut fork, &mut custody), Ok(1));
        assert_eq!(fork.clone_decisions.len(), 2);
        assert_reject(
            &fork.clone_decisions[1],
            ExecutionLifecycleReasonV1::MechanismRejected,
            abi::errno::EAGAIN,
        );
        let (fork_group, fork_leader) = registry_slots(&[fork_child])[0];
        assert_eq!(fork_group.state, LinuxProcessLifecycleStateV1::Vacant);
        assert_eq!(fork_leader.state, LinuxProcessLifecycleStateV1::Vacant);
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7521);
    }

    #[test]
    fn failed_reject_after_refused_permit_quarantines_the_pending_registration() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(754);
        let fork_child = full_pid(755);
        let mut port =
            exact_lifecycle_port(thread_clone_offer(parent, 755, CLONE_SIGCHLD, 0, 0, 0, 0));
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Refuse(abi::errno::ENOMEM);
        port.fail_clone_reject = true;
        assert_eq!(
            drain_once(&mut port, &mut LinuxCompatVforkCompositeCustodyV1::new()),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
        );
        assert_eq!(port.clone_decisions.len(), 2);
        let (group, leader) = registry_slots(&[fork_child])[0];
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::Quarantined);
        assert_eq!(leader.state, LinuxProcessLifecycleStateV1::Quarantined);
    }

    #[test]
    fn policy_rejected_clone_is_one_reject_with_the_linux_errno_and_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(757);
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        for (child_index, raw_flags) in [
            // CLONE_PIDFD is outside the supported set.
            (758, CLONE_THREAD_FLAGS | 0x1000),
            // A thread without CLONE_FILES is refused before the Kernel.
            (759, CLONE_THREAD_FLAGS & !0x400),
        ] {
            let child_pid = full_pid(child_index);
            let before = registry_slots(&[parent.pid, child_pid]);
            let mut port = exact_lifecycle_port(thread_clone_offer(
                parent,
                child_index,
                raw_flags,
                CLONE_STACK,
                CLONE_TID_SLOT,
                CLONE_TLS,
                CLONE_TID_SLOT,
            ));
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
            assert_eq!(port.clone_decisions.len(), 1);
            assert_reject(
                &port.clone_decisions[0],
                ExecutionLifecycleReasonV1::PolicyRejected,
                abi::errno::EINVAL,
            );
            assert_eq!(
                port.delivery_state,
                ExactLifecycleEndpointPortStateV1::Committed
            );
            assert_eq!(registry_slots(&[parent.pid, child_pid]), before);
        }
        // An unregistered parent is a registry-conflict Reject (EAGAIN).
        let orphan = CloneTestParentV1 {
            pid: full_pid(760),
            root: 0x0000_0000_0a00_0000,
            incarnation: 0xa760,
        };
        let mut port =
            exact_lifecycle_port(thread_clone_offer(orphan, 761, CLONE_SIGCHLD, 0, 0, 0, 0));
        assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
        assert_reject(
            &port.clone_decisions[0],
            ExecutionLifecycleReasonV1::RegistryConflict,
            abi::errno::EAGAIN,
        );
        assert_eq!(
            registry_slots(&[full_pid(761)])[0].0.state,
            LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn thread_clone_invalidations_are_acknowledged_exactly() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(763);
        let offer = thread_clone_offer(
            parent,
            764,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        );
        let both = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        for (last, reason, disposition, audience, outcome) in [
            (
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::PolicyRejected,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
                both,
                crate::clone_offer::LinuxCompatThreadCloneInvalidationOutcomeV1::Closed,
            ),
            (
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::TargetQuarantined,
                ExecutionLifecycleTargetDispositionV1::OutcomeUnknown,
                both,
                crate::clone_offer::LinuxCompatThreadCloneInvalidationOutcomeV1::OutcomeUnknown,
            ),
            (
                ExecutionLifecycleLastTransitionV1::OfferAvailable,
                ExecutionLifecycleReasonV1::CreatorLost,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
                EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
                crate::clone_offer::LinuxCompatThreadCloneInvalidationOutcomeV1::Closed,
            ),
        ] {
            let event = thread_clone_invalidation_event(offer, last, reason, disposition, audience);
            let parsed =
                parse_thread_clone_invalidation_event_v1(&binding_owner().descriptor(), &event)
                    .expect("exact ThreadClone invalidation");
            assert_eq!(parsed.outcome(), outcome);
            let before = registry_slots(&[parent.pid, offer.target_pid]);
            let mut port = exact_lifecycle_port(event);
            assert_eq!(drain_once(&mut port, &mut custody), Ok(1));
            let ack = port.last_decision.expect("exact InvalidationAck");
            assert_eq!(
                abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&ack),
                Ok(abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1::InvalidationAck)
            );
            assert_eq!(
                ack.operation,
                ExecutionLifecycleOperationV1::ThreadClone as u16
            );
            assert_eq!((ack.registry_generation, ack.topology_sequence), (0, 0));
            assert_eq!(ack.decision_reason, reason as u16);
            assert_eq!(ack.target_disposition, disposition as u16);
            assert_eq!(ack.endpoint_event_digest, event.event_digest);
            assert_eq!(
                ack.mechanism_plan_or_invalidation_digest,
                Digest256::from_bytes([0xc2; 32])
            );
            assert_eq!(
                ack.endpoint_delivery_generation,
                event.endpoint_delivery_generation
            );
            // The digest is the Kernel's expected endpoint ACK digest: the
            // endpoint input profile with no transaction generation.
            let context = ExecutionLifecycleDigestContextV1 {
                abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
                lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
                record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDecision as u16,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                slot_index: event.slot_index,
                current_pid: event.endpoint_pid,
                target_pid: event.target_pid,
                creator_pid: event.creator_pid,
                endpoint_pid: event.endpoint_pid,
                resource_id: 0,
                current_root: 0,
                current_address_revision: 0,
                current_address_space_incarnation: 0,
                slot_generation: event.slot_generation,
                binding_generation: event.binding_generation,
                endpoint_delivery_generation: event.endpoint_delivery_generation,
                creator_delivery_generation: 0,
                permit_generation: 0,
                transaction_generation: 0,
                resource_authority_generation: 0,
                resource_incarnation: 0,
                outer_digest: event.event_digest,
                secondary_outer_digest: Digest256::from_bytes([0xc2; 32]),
                reserved0: [0; 8],
            };
            assert_eq!(
                execution_lifecycle_endpoint_decision_digest_v1(&ack, &context),
                ack.decision_digest
            );
            assert_eq!(
                port.delivery_state,
                ExactLifecycleEndpointPortStateV1::Committed
            );
            assert_eq!(registry_slots(&[parent.pid, offer.target_pid]), before);
        }

        // A ThreadClone slot never rests in a permit phase: such an
        // invalidation is malformed and closes without ACK.
        let mut permit_phase = thread_clone_invalidation_event(
            offer,
            ExecutionLifecycleLastTransitionV1::PermitDelivered,
            ExecutionLifecycleReasonV1::TargetTeardown,
            ExecutionLifecycleTargetDispositionV1::TargetAbsent,
            both,
        );
        let mut bytes = [0u8; EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize];
        bytes.copy_from_slice(
            &permit_phase.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize],
        );
        let mut invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
        invalidation.permit_digest = Digest256::from_bytes([0xc4; 32]);
        permit_phase.body[..EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize]
            .copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        let mut port = exact_lifecycle_port(permit_phase);
        assert_eq!(
            drain_once(&mut port, &mut custody),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent)
        );
        assert_eq!(port.decision_count, 0);
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );

        // An invalidation naming a child the registry still owns is stale
        // custody: no ACK and no registry mutation.
        let admitted_child = full_pid(765);
        let mut admit = exact_lifecycle_port(thread_clone_offer(
            parent,
            765,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        ));
        admit.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: parent.root,
            incarnation: parent.incarnation,
        };
        let admitted_offer = admit.event.expect("queued offer");
        assert_eq!(drain_once(&mut admit, &mut custody), Ok(1));
        let before = registry_slots(&[parent.pid, admitted_child]);
        let mut stale = exact_lifecycle_port(thread_clone_invalidation_event(
            admitted_offer,
            ExecutionLifecycleLastTransitionV1::OfferDelivered,
            ExecutionLifecycleReasonV1::PolicyRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            both,
        ));
        assert_eq!(
            drain_once(&mut stale, &mut custody),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                LinuxProcessLifecycleErrorV1::StaleGeneration
            ))
        );
        assert_eq!(stale.decision_count, 0);
        assert_eq!(registry_slots(&[parent.pid, admitted_child]), before);
        assert_eq!(
            registry.inner.lock().threads[pid_slot_v1(admitted_child)].state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
    }

    #[test]
    fn malformed_thread_clone_offer_is_closed_without_decision_and_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let parent = live_clone_parent(767);
        let child_pid = full_pid(768);
        type Mutation = fn(&mut ExecutionLifecycleEndpointEventV1);
        let cases: [(Mutation, LinuxCompatProcessLifecycleOfferErrorV1); 5] = [
            (
                // One opaque policy byte no longer matches its digest.
                |event| event.body[192 + 16 + 24] ^= 1,
                LinuxCompatProcessLifecycleOfferErrorV1::InvalidPolicyEnvelope,
            ),
            (
                // A Kernel-built clone offer carries no creation binding.
                |event| event.body[88] = 1,
                LinuxCompatProcessLifecycleOfferErrorV1::InvalidOffer,
            ),
            (
                // The receipt names a phase other than the captured parent.
                |event| event.body[704 + 6] ^= 1,
                LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt,
            ),
            (
                |event| event.payload_len = 895,
                LinuxCompatProcessLifecycleOfferErrorV1::InvalidEvent,
            ),
            (
                |event| event.binding_generation += 1,
                LinuxCompatProcessLifecycleOfferErrorV1::WrongEndpointBinding,
            ),
        ];
        let mut custody = LinuxCompatVforkCompositeCustodyV1::new();
        for (index, (mutate, expected)) in cases.into_iter().enumerate() {
            let mut event = thread_clone_offer(
                parent,
                768,
                CLONE_THREAD_FLAGS,
                CLONE_STACK,
                CLONE_TID_SLOT,
                CLONE_TLS,
                CLONE_TID_SLOT,
            );
            mutate(&mut event);
            let before = registry_slots(&[parent.pid, child_pid]);
            let mut port = exact_lifecycle_port(event);
            port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
                root: parent.root,
                incarnation: parent.incarnation,
            };
            assert_eq!(
                drain_once(&mut port, &mut custody),
                Err(expected),
                "case {index}"
            );
            assert_eq!(port.decision_count, 0, "case {index}");
            assert_eq!(
                port.delivery_state,
                ExactLifecycleEndpointPortStateV1::Invalidated,
                "case {index}"
            );
            assert_eq!(
                registry_slots(&[parent.pid, child_pid]),
                before,
                "case {index}"
            );
        }
        // Copied bytes that disagree with the opaque Kernel delivery custody
        // never reach the registry either.
        let before = registry_slots(&[parent.pid, child_pid]);
        let mut port = exact_lifecycle_port(thread_clone_offer(
            parent,
            768,
            CLONE_THREAD_FLAGS,
            CLONE_STACK,
            CLONE_TID_SLOT,
            CLONE_TLS,
            CLONE_TID_SLOT,
        ));
        port.corrupt_claim_receipt = true;
        assert_eq!(
            drain_once(&mut port, &mut custody),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)
        );
        assert_eq!(port.decision_count, 0);
        assert_eq!(registry_slots(&[parent.pid, child_pid]), before);
    }

    #[test]
    fn admitted_receipt_that_cannot_bind_the_child_quarantines_it_fail_closed() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let parent = live_clone_parent(770);
        let child_pid = full_pid(771);
        let mut port =
            exact_lifecycle_port(thread_clone_offer(parent, 771, CLONE_SIGCHLD, 0, 0, 0, 0));
        // An unaligned root is not an execution identity.
        port.clone_permit_behavior = ExactThreadClonePermitBehaviorV1::Admit {
            root: 0x0000_0000_0b00_0123,
            incarnation: 0xb771,
        };
        assert_eq!(
            drain_once(&mut port, &mut LinuxCompatVforkCompositeCustodyV1::new()),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)
        );
        assert_eq!(port.clone_decisions.len(), 1);
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        let (group, leader) = registry_slots(&[child_pid])[0];
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::Quarantined);
        assert_eq!(leader.state, LinuxProcessLifecycleStateV1::Quarantined);
        // The parent stays live and its guard was released by the Drop.
        super::super::tests::assert_drains(registry, live_process(parent.pid), 0x7701);
    }

    #[test]
    fn copied_offer_bytes_cannot_mint_registry_authority_and_bad_custody_is_invalidated() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_offer_event(716);
        let target_pid = event.target_pid;
        let copied_event = event;
        let copied_receipt =
            decode_mechanism_receipt_v1(&copied_event.body[704..]).expect("copied receipt");
        assert!(parse_initial_process_offer_event_v1(&owner, copied_event).is_ok());
        assert_ne!(copied_receipt.receipt_digest, Digest256::zero());
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );

        let mut port = exact_lifecycle_port(event);
        port.corrupt_claim_receipt = true;
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert!(port.event.is_none());
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn dequeue_copy_failure_closes_to_typed_invalidation_before_claim_mint() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_offer_event(717);
        let target_pid = event.target_pid;
        let mut port = exact_lifecycle_port(event);
        port.force_dequeue_decode_failure = true;
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidMechanismReceipt)
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert!(port.event.is_none());
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn post_submitted_commit_failure_is_terminal_and_never_restores_offer() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let event = initial_offer_event(718);
        let target_pid = event.target_pid;
        let mut port = exact_lifecycle_port(event);
        let delivery = port
            .try_dequeue_event_nonblocking()
            .expect("dequeue")
            .expect("delivery");
        let LinuxCompatProcessLifecycleEndpointDeliveryV1::Offer(claim) = delivery else {
            panic!("expected offer delivery");
        };
        let parsed = parse_initial_process_offer_event_v1(&owner, event).expect("parsed offer");
        let prepared = registry
            .prepare_initial_process_registration(parsed.policy)
            .expect("prepare");
        let request = prepared.request.expect("request");
        let mechanism_plan =
            build_initial_process_mechanism_plan_v1(&parsed, request, event.event_digest)
                .expect("mechanism plan");
        let bad_but_shaped_ack = LinuxLifecyclePlanAckIdentityV1::new(
            request.target_pid,
            request.registration_nonce,
            request.topology_sequence + 1,
            parsed.receipt.transaction_generation,
            mechanism_plan.envelope_digest,
        )
        .expect("shaped mismatched ACK");
        let invalidation = match claim.commit_pending_after_full_validation(
            prepared.into_submission(),
            request,
            parsed.receipt,
            bad_but_shaped_ack,
        ) {
            Ok(_) => panic!("post-Submitted plan mismatch must not become pending"),
            Err(invalidation) => invalidation,
        };
        assert_eq!(
            invalidation.error(),
            LinuxCompatProcessLifecycleOfferErrorV1::Registry(
                super::super::LinuxProcessLifecycleErrorV1::PlanAckMismatch
            )
        );
        assert_eq!(
            port.invalidate_terminal_owner(invalidation),
            LinuxCompatProcessLifecycleOfferResolutionV1::Invalidated
        );
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.inner.lock().threads[abi::proc::pid_slot_v1(target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert!(port.event.is_none());
        assert!(port.outstanding_identity.is_none());
        assert!(port.last_submitted_identity.is_none());
        assert_eq!(port.last_terminal_identity_exact, Some(true));
    }

    #[test]
    fn endpoint_ack_failure_or_mismatch_quarantines_exact_pending_owner() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();

        let failed_registry = super::super::linux_process_lifecycle_registry_v1();
        let failed_event = initial_offer_event(713);
        let failed_target = failed_event.target_pid;
        let mut failed_port = exact_lifecycle_port(failed_event);
        failed_port.fail_submit = true;
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut failed_port,
                failed_registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1,
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::PortFailure)
        );
        assert_eq!(
            failed_registry.inner.lock().groups[abi::proc::pid_slot_v1(failed_target)].state,
            super::super::LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            failed_port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert_eq!(failed_port.last_terminal_identity_exact, Some(true));

        let mismatch_registry = super::super::linux_process_lifecycle_registry_v1();
        let mismatch_event = initial_offer_event(714);
        let mismatch_target = mismatch_event.target_pid;
        let mut mismatch_port = exact_lifecycle_port(mismatch_event);
        mismatch_port.corrupt_ack = true;
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut mismatch_port,
                mismatch_registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1,
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::AckMismatch)
        );
        assert_eq!(
            mismatch_registry.inner.lock().groups[abi::proc::pid_slot_v1(mismatch_target)].state,
            super::super::LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            mismatch_port.delivery_state,
            ExactLifecycleEndpointPortStateV1::Invalidated
        );
        assert_eq!(mismatch_port.last_terminal_identity_exact, Some(true));
    }

    #[test]
    fn producer_input_digest_contexts_zero_current_execution_and_resource_fields() {
        let _lock = lifecycle_test_guard();
        let event = initial_offer_event(715);
        let offer = decode_offer_v1(&event.body[..704]).expect("offer");
        let receipt = decode_mechanism_receipt_v1(&event.body[704..]).expect("receipt");
        let (policy, target_address_revision) =
            parse_initial_process_policy_v1(&offer.policy_envelope).expect("policy");
        let parsed = LinuxCompatParsedInitialProcessOfferV1 {
            offer,
            receipt,
            policy,
            target_address_revision,
        };
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let prepared = registry
            .prepare_initial_process_registration(policy)
            .expect("prepare");
        let request = prepared.request.expect("request");
        let plan = build_initial_process_mechanism_plan_v1(&parsed, request, event.event_digest)
            .expect("plan");
        let contexts = [
            creator_input_context_v1(
                &parsed,
                ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope,
                offer.creation_binding.registration_digest,
                offer.endpoint_role_digest,
            ),
            endpoint_input_context_v1(
                &parsed,
                event,
                ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
                receipt.offer_digest,
                receipt.receipt_digest,
            ),
            endpoint_input_context_v1(
                &parsed,
                event,
                ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
                event.event_digest,
                plan.envelope_digest,
            ),
        ];
        for context in contexts {
            let bytes = encode_execution_lifecycle_digest_context_v1(&context);
            assert_eq!(&bytes[28..32], &[0; 4]);
            assert_eq!(&bytes[32..56], &[0; 24]);
            assert_eq!(&bytes[104..120], &[0; 16]);
        }
        drop(prepared);
        assert_eq!(
            registry.inner.lock().groups[abi::proc::pid_slot_v1(event.target_pid)].state,
            super::super::LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            LINUX_COMPAT_PROCESS_LIFECYCLE_SERVER_FACADE_PRODUCTION_CALLER_COUNT_V1,
            1
        );
        assert_eq!(
            LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_PRODUCTION_CALLER_COUNT_V1,
            1
        );
        assert_eq!(
            LINUX_COMPAT_PROCESS_LIFECYCLE_ALTERNATE_TRANSPORT_COUNT_V1,
            0
        );
    }

    #[test]
    fn nonblocking_drain_has_fixed_budget_and_eagain_stop() {
        let _lock = lifecycle_test_guard();
        let registry = super::super::linux_process_lifecycle_registry_v1();
        let owner = binding_owner();
        let mut port = ExactLifecycleEndpointPortV1 {
            swaps: Default::default(),
            event: None,
            outstanding_identity: None,
            last_submitted_identity: None,
            outstanding_invalidation_identity: None,
            last_submitted_invalidation_identity: None,
            delivery_state: ExactLifecycleEndpointPortStateV1::Empty,
            force_dequeue_decode_failure: false,
            corrupt_claim_receipt: false,
            last_terminal_identity_exact: None,
            decision_count: 0,
            fail_submit: false,
            corrupt_ack: false,
            last_decision: None,
            clone_permit_behavior: ExactThreadClonePermitBehaviorV1::Refuse(abi::errno::EAGAIN),
            fail_clone_reject: false,
            clone_decisions: std::vec::Vec::new(),
            kernel_takes_reject: false,
        };
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                1
            ),
            Ok(0)
        );
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                0
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidDrainBudget)
        );
        assert_eq!(
            drain_process_lifecycle_endpoint_nonblocking_v1(
                &mut port,
                registry,
                &owner,
                &mut LinuxCompatVforkCompositeCustodyV1::new(),
                LINUX_COMPAT_PROCESS_LIFECYCLE_DRAIN_BUDGET_V1 + 1,
            ),
            Err(LinuxCompatProcessLifecycleOfferErrorV1::InvalidDrainBudget)
        );
    }

    #[test]
    fn reserved_service_endpoint_and_directory_identities_are_canonical() {
        let _lock = lifecycle_test_guard();
        let mut result = bind_result();
        result.endpoint_pid = 2;
        let owner = accept_execution_lifecycle_bind_result_v1(bind_request(), result)
            .expect("reserved service endpoint");
        let selector =
            LinuxCompatDirectorySelectorV1::new(3, 17).expect("reserved service directory owner");
        let mut sender = LinuxCompatDescriptorHandoffSenderV1::new();
        let request_owner = sender
            .begin_handoff(&owner, selector)
            .expect("reserved service handoff");
        let request = request_owner.request();
        assert_eq!(request.request_sender_pid, 2);
        assert_eq!(request.directory_owner_pid, 3);
        let ack = ack_for(&request);
        let _completion = request_owner
            .accept_ack(ack)
            .expect("exact ACK")
            .complete()
            .expect("completion");

        let mut zero = bind_result();
        zero.endpoint_pid = 0;
        assert!(matches!(
            accept_execution_lifecycle_bind_result_v1(bind_request(), zero),
            Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindResult)
        ));
        let stale_reserved_generation = 1 << PID_INDEX_BITS_V1;
        let mut stale = bind_result();
        stale.endpoint_pid = stale_reserved_generation;
        assert!(matches!(
            accept_execution_lifecycle_bind_result_v1(bind_request(), stale),
            Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindResult)
        ));
        assert!(LinuxCompatDirectorySelectorV1::new(0, 17).is_none());
        assert!(LinuxCompatDirectorySelectorV1::new(stale_reserved_generation, 17).is_none());
    }

    #[test]
    fn malformed_bind_and_reserved_bytes_fail_before_owner_creation() {
        let _lock = lifecycle_test_guard();
        let mut request = bind_request();
        request.acceptance_eligible = 1;
        assert!(matches!(
            accept_execution_lifecycle_bind_result_v1(request, bind_result()),
            Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindRequest)
        ));

        let mut result = bind_result();
        result.token.rights = Rights::R.bits();
        assert!(matches!(
            accept_execution_lifecycle_bind_result_v1(bind_request(), result),
            Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindResult)
        ));

        let mut result = bind_result();
        result.reserved1[0] = 1;
        assert!(matches!(
            accept_execution_lifecycle_bind_result_v1(bind_request(), result),
            Err(LinuxCompatDescriptorHandoffErrorV1::InvalidBindResult)
        ));
    }

    #[test]
    fn dropped_request_retires_and_tombstone_rejects_replay() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let mut sender = LinuxCompatDescriptorHandoffSenderV1::new();
        let request_owner = sender
            .begin_handoff(&owner, selector())
            .expect("begin handoff");
        let request = request_owner.request();
        drop(request_owner);
        assert_eq!(sender.state, LinuxCompatDescriptorHandoffStateV1::Retired);
        assert_eq!(
            sender.classify_replay(&request),
            LinuxCompatDescriptorHandoffErrorV1::DuplicateOrReplay
        );
        let tombstone = sender.tombstone.expect("tombstone");
        assert!(tombstone.ack.is_none());
    }

    #[test]
    fn same_generation_different_bytes_and_older_generation_are_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let mut sender = LinuxCompatDescriptorHandoffSenderV1::new();
        let request_owner = sender
            .begin_handoff(&owner, selector())
            .expect("begin handoff");
        let request = request_owner.request();
        drop(request_owner);
        let state_before = sender.state;
        let mut different = request;
        different.reserved1[0] = 1;
        assert_eq!(
            sender.classify_replay(&different),
            LinuxCompatDescriptorHandoffErrorV1::SameGenerationDifferentBytes
        );
        let mut older = request;
        older.handoff_generation = 0;
        assert_eq!(
            sender.classify_replay(&older),
            LinuxCompatDescriptorHandoffErrorV1::StaleGeneration
        );
        assert_eq!(sender.state, state_before);
    }

    #[test]
    fn generation_exhaustion_is_mutation_zero() {
        let _lock = lifecycle_test_guard();
        let owner = binding_owner();
        let mut sender = LinuxCompatDescriptorHandoffSenderV1::new();
        sender.generation = u64::MAX;
        assert!(matches!(
            sender.begin_handoff(&owner, selector()),
            Err(LinuxCompatDescriptorHandoffErrorV1::SequenceExhausted)
        ));
        assert_eq!(
            sender.state,
            LinuxCompatDescriptorHandoffStateV1::DescriptorLocal
        );
        assert!(sender.retained.is_none());
    }
}
