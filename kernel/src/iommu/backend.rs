use crate::iommu::state::IommuMappingIdentityV2;
use abi::iommu::IommuError;
use abi::proof::Digest256;
use core::num::NonZeroU64;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HardwareIommuBackendV1 {
    Virtio,
}

/// Truthful protection mode for the current IOMMU incarnation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum IommuEnforcementModeV1 {
    #[default]
    Disabled,
    HardwareEnforced {
        backend: HardwareIommuBackendV1,
        domain_epoch: NonZeroU64,
    },
}

impl IommuEnforcementModeV1 {
    pub const fn require_hardware_enforced(self) -> Result<NonZeroU64, IommuError> {
        match self {
            Self::HardwareEnforced { domain_epoch, .. } => Ok(domain_epoch),
            Self::Disabled => Err(IommuError::HardwareEnforcementRequired),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IommuCommandOperationV2 {
    Map,
    Unmap,
}

impl IommuCommandOperationV2 {
    const fn digest_tag(self) -> u8 {
        match self {
            Self::Map => 1,
            Self::Unmap => 2,
        }
    }
}

/// Non-reusable identity for one command admitted by one backend incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IommuCommandIdentityV2 {
    pub(crate) backend_incarnation: NonZeroU64,
    pub(crate) sequence: NonZeroU64,
    pub(crate) request_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IommuCommandRequestV2 {
    pub(crate) identity: IommuCommandIdentityV2,
    pub(crate) operation: IommuCommandOperationV2,
    pub(crate) mapping: IommuMappingIdentityV2,
}

impl IommuCommandRequestV2 {
    pub(crate) fn new(
        backend_incarnation: NonZeroU64,
        sequence: NonZeroU64,
        operation: IommuCommandOperationV2,
        mapping: IommuMappingIdentityV2,
    ) -> Self {
        let request_digest =
            command_request_digest_v2(backend_incarnation, sequence, operation, mapping);
        Self {
            identity: IommuCommandIdentityV2 {
                backend_incarnation,
                sequence,
                request_digest,
            },
            operation,
            mapping,
        }
    }

    pub(crate) fn validate_digest(self) -> Result<(), IommuError> {
        let expected = command_request_digest_v2(
            self.identity.backend_incarnation,
            self.identity.sequence,
            self.operation,
            self.mapping,
        );
        if expected == self.identity.request_digest {
            Ok(())
        } else {
            Err(IommuError::RequestDigestMismatch)
        }
    }
}

mod sealed_request {
    pub trait Sealed {}
}

/// Closed set of queue payloads. Correlation is not endpoint/domain authority.
pub(crate) trait IommuQueueRequestV2: sealed_request::Sealed + Copy {
    fn command_identity(self) -> IommuCommandIdentityV2;
    fn validate_command_digest(self) -> Result<(), IommuError>;
    fn probe_buffer_size(self) -> Option<u32> {
        None
    }
}

impl sealed_request::Sealed for IommuCommandRequestV2 {}
impl IommuQueueRequestV2 for IommuCommandRequestV2 {
    fn command_identity(self) -> IommuCommandIdentityV2 {
        self.identity
    }
    fn validate_command_digest(self) -> Result<(), IommuError> {
        self.validate_digest()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct IommuProbeRequestV2 {
    identity: IommuCommandIdentityV2,
    endpoint: u32,
    probe_size: u32,
}

impl IommuProbeRequestV2 {
    pub(in crate::iommu) fn new(
        incarnation: NonZeroU64,
        sequence: NonZeroU64,
        endpoint: u32,
        probe_size: u32,
    ) -> Result<Self, IommuError> {
        if !(8..=2048).contains(&probe_size) || probe_size % 8 != 0 {
            return Err(IommuError::TransportInvalidated);
        }
        let mut request = Self {
            identity: IommuCommandIdentityV2 {
                backend_incarnation: incarnation,
                sequence,
                request_digest: Digest256::from_bytes([0; 32]),
            },
            endpoint,
            probe_size,
        };
        request.identity.request_digest = request.digest();
        Ok(request)
    }
    pub(in crate::iommu) const fn endpoint(self) -> u32 {
        self.endpoint
    }
    fn digest(self) -> Digest256 {
        let mut h = Sha256::new();
        h.update(b"kagiroi.iommu.probe-command.v2");
        h.update(self.identity.backend_incarnation.get().to_le_bytes());
        h.update(self.identity.sequence.get().to_le_bytes());
        h.update(self.endpoint.to_le_bytes());
        h.update(self.probe_size.to_le_bytes());
        Digest256::from_bytes(h.finalize().into())
    }
}
impl sealed_request::Sealed for IommuProbeRequestV2 {}
impl IommuQueueRequestV2 for IommuProbeRequestV2 {
    fn command_identity(self) -> IommuCommandIdentityV2 {
        self.identity
    }
    fn validate_command_digest(self) -> Result<(), IommuError> {
        if self.digest() == self.identity.request_digest {
            Ok(())
        } else {
            Err(IommuError::RequestDigestMismatch)
        }
    }
    fn probe_buffer_size(self) -> Option<u32> {
        Some(self.probe_size)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndpointOperationV2 {
    Attach,
    Detach,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::iommu) struct EndpointRequestV2 {
    identity: IommuCommandIdentityV2,
    operation: EndpointOperationV2,
    domain: crate::iommu::state::IommuDomainIdentityV2,
    endpoint: u32,
    endpoint_generation: NonZeroU64,
    binding_generation: NonZeroU64,
}
impl EndpointRequestV2 {
    pub(in crate::iommu) fn new(
        incarnation: NonZeroU64,
        sequence: NonZeroU64,
        operation: EndpointOperationV2,
        domain: crate::iommu::state::IommuDomainIdentityV2,
        endpoint: u32,
        endpoint_generation: NonZeroU64,
        binding_generation: NonZeroU64,
    ) -> Self {
        let mut request = Self {
            identity: IommuCommandIdentityV2 {
                backend_incarnation: incarnation,
                sequence,
                request_digest: Digest256::zero(),
            },
            operation,
            domain,
            endpoint,
            endpoint_generation,
            binding_generation,
        };
        request.identity.request_digest = request.digest();
        request
    }
    pub(in crate::iommu) fn wire(self) -> [u8; 20] {
        let mut bytes = [0; 20];
        bytes[0] = match self.operation {
            EndpointOperationV2::Attach => 1,
            EndpointOperationV2::Detach => 2,
        };
        bytes[4..8].copy_from_slice(&self.domain.domain_id().to_le_bytes());
        bytes[8..12].copy_from_slice(&self.endpoint.to_le_bytes());
        bytes // Bypass flags and reserved fields are always zero.
    }
    /// Compare correlation only; neither request constructs Binding authority.
    pub(in crate::iommu) fn matches_binding_operation(
        self,
        operation: EndpointOperationV2,
        binding: Self,
    ) -> bool {
        self.operation == operation
            && self.domain == binding.domain
            && self.endpoint == binding.endpoint
            && self.endpoint_generation == binding.endpoint_generation
            && self.binding_generation == binding.binding_generation
    }
    fn digest(self) -> Digest256 {
        let mut h = Sha256::new();
        h.update(b"kagiroi.iommu.endpoint-command.v2");
        h.update(self.identity.backend_incarnation.get().to_le_bytes());
        h.update(self.identity.sequence.get().to_le_bytes());
        h.update(self.wire());
        h.update(self.domain.generation().get().to_le_bytes());
        h.update(self.endpoint_generation.get().to_le_bytes());
        h.update(self.binding_generation.get().to_le_bytes());
        Digest256::from_bytes(h.finalize().into())
    }
}
impl sealed_request::Sealed for EndpointRequestV2 {}
impl IommuQueueRequestV2 for EndpointRequestV2 {
    fn command_identity(self) -> IommuCommandIdentityV2 {
        self.identity
    }
    fn validate_command_digest(self) -> Result<(), IommuError> {
        if self.digest() == self.identity.request_digest {
            Ok(())
        } else {
            Err(IommuError::RequestDigestMismatch)
        }
    }
}

fn command_request_digest_v2(
    backend_incarnation: NonZeroU64,
    sequence: NonZeroU64,
    operation: IommuCommandOperationV2,
    mapping: IommuMappingIdentityV2,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.iommu.command.v2");
    hasher.update(backend_incarnation.get().to_le_bytes());
    hasher.update(sequence.get().to_le_bytes());
    hasher.update([operation.digest_tag()]);
    hasher.update(mapping.domain_id().to_le_bytes());
    hasher.update(mapping.domain().generation().get().to_le_bytes());
    hasher.update(mapping.mapping_generation().get().to_le_bytes());
    hasher.update(mapping.iova().to_le_bytes());
    hasher.update(mapping.pfn().to_le_bytes());
    hasher.update(mapping.page_count().to_le_bytes());
    hasher.update([mapping.perm().bits()]);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Digest256::from_bytes(out)
}

/// Device-effect classification is deliberately separate from activation
/// authority health. A mutation-zero identity violation can invalidate an
/// activation receipt, while a completed device rejection can leave the lane
/// healthy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IommuCommandEffectV2 {
    Committed,
    RejectedNoRequestedEffect(IommuError),
    OutcomeUnknown(IommuError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IommuActivationInvalidationV2 {
    CommandOutcomeUnknown,
    RequestDigestMismatch,
    BackendIncarnationMismatch,
    CommandSequenceMismatch,
    CompletionIdentityMismatch,
    CommandSlotExhausted,
    DeviceDomainAuthorityDiverged,
    DeviceConfigurationDiverged,
    DeviceCapacityLost,
    TransportConfigurationInvalid,
    FaultEventObserved,
    FaultEventQueueInvalid,
}

impl IommuActivationInvalidationV2 {
    pub(crate) const fn as_iommu_error(self) -> IommuError {
        match self {
            Self::RequestDigestMismatch => IommuError::RequestDigestMismatch,
            Self::BackendIncarnationMismatch => IommuError::BackendIncarnationMismatch,
            Self::CommandSequenceMismatch
            | Self::CompletionIdentityMismatch
            | Self::CommandSlotExhausted => IommuError::CommandSequenceMismatch,
            Self::DeviceDomainAuthorityDiverged => IommuError::DomainAuthorityMismatch,
            Self::CommandOutcomeUnknown
            | Self::DeviceConfigurationDiverged
            | Self::DeviceCapacityLost
            | Self::TransportConfigurationInvalid
            | Self::FaultEventObserved
            | Self::FaultEventQueueInvalid => IommuError::TransportInvalidated,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IommuActivationHealthV2 {
    Healthy,
    Invalidated(IommuActivationInvalidationV2),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IommuCommandResultV2 {
    pub(crate) identity: Option<IommuCommandIdentityV2>,
    pub(crate) effect: IommuCommandEffectV2,
    pub(crate) activation_health: IommuActivationHealthV2,
}

impl IommuCommandResultV2 {
    pub(crate) const fn classified(
        identity: IommuCommandIdentityV2,
        effect: IommuCommandEffectV2,
        activation_health: IommuActivationHealthV2,
    ) -> Self {
        Self {
            identity: Some(identity),
            effect,
            activation_health,
        }
    }

    pub(crate) const fn rejected_before_request(error: IommuError) -> Self {
        Self {
            identity: None,
            effect: IommuCommandEffectV2::RejectedNoRequestedEffect(error),
            activation_health: IommuActivationHealthV2::Healthy,
        }
    }

    pub(crate) const fn unknown(
        identity: IommuCommandIdentityV2,
        error: IommuError,
        reason: IommuActivationInvalidationV2,
    ) -> Self {
        Self {
            identity: Some(identity),
            effect: IommuCommandEffectV2::OutcomeUnknown(error),
            activation_health: IommuActivationHealthV2::Invalidated(reason),
        }
    }

    pub(crate) const fn identity_invalidated(
        identity: IommuCommandIdentityV2,
        error: IommuError,
        reason: IommuActivationInvalidationV2,
    ) -> Self {
        Self {
            identity: Some(identity),
            effect: IommuCommandEffectV2::RejectedNoRequestedEffect(error),
            activation_health: IommuActivationHealthV2::Invalidated(reason),
        }
    }

    pub(crate) fn validate_exact_request(
        self,
        request: impl IommuQueueRequestV2,
    ) -> Result<Self, IommuActivationInvalidationV2> {
        request
            .validate_command_digest()
            .map_err(|_| IommuActivationInvalidationV2::RequestDigestMismatch)?;
        let Some(identity) = self.identity else {
            return Err(IommuActivationInvalidationV2::CommandSequenceMismatch);
        };
        if identity.backend_incarnation != request.command_identity().backend_incarnation {
            return Err(IommuActivationInvalidationV2::BackendIncarnationMismatch);
        }
        if identity.sequence != request.command_identity().sequence {
            return Err(IommuActivationInvalidationV2::CommandSequenceMismatch);
        }
        if identity.request_digest != request.command_identity().request_digest {
            return Err(IommuActivationInvalidationV2::RequestDigestMismatch);
        }
        if matches!(self.effect, IommuCommandEffectV2::OutcomeUnknown(_))
            && matches!(self.activation_health, IommuActivationHealthV2::Healthy)
        {
            return Err(IommuActivationInvalidationV2::CommandOutcomeUnknown);
        }
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) const fn committed(identity: IommuCommandIdentityV2) -> Self {
        Self {
            identity: Some(identity),
            effect: IommuCommandEffectV2::Committed,
            activation_health: IommuActivationHealthV2::Healthy,
        }
    }

    #[cfg(test)]
    pub(crate) const fn rejected(identity: IommuCommandIdentityV2, error: IommuError) -> Self {
        Self {
            identity: Some(identity),
            effect: IommuCommandEffectV2::RejectedNoRequestedEffect(error),
            activation_health: IommuActivationHealthV2::Healthy,
        }
    }
}
