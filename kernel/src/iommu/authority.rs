//! RES/CapTable-backed IOMMU resource lifecycle. This module multiplexes
//! explicit endpoint/domain authority; it never chooses a service by device kind.
use super::backend::IommuCommandRequestV2;
use super::backend::{
    EndpointOperationV2, IommuActivationHealthV2, IommuCommandEffectV2, IommuCommandResultV2,
};
use super::backend::{EndpointRequestV2, IommuQueueRequestV2};
use super::backend::{IommuCommandIdentityV2, IommuCommandOperationV2};
use super::state::{IommuDomainIdentityV2, IommuMappingIdentityV2};
use crate::cap::res_table::RES_TABLE;
use crate::cap::res_table::{RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResDependencyPinV1};
use crate::cap::resid::ResId;
use crate::cap::table::{
    CapTablePublicationIdentityV1, CapTableResidentPublicationV1,
    IommuBindingDelegationCapControlV2, IommuCapControlV2,
};
use crate::cap::{Capability, make_mac};
use abi::iommu_control as wire;
use alloc::vec::Vec;
use core::{
    num::{NonZeroU32, NonZeroU64},
    sync::atomic::{AtomicU32, Ordering},
};

const MAX_OBJECTS: usize = 256;
const MAX_BINDING_DELEGATIONS: usize = 256;
static NEXT_OBJECT: AtomicU32 = AtomicU32::new(1);
type Pin = ResDependencyPinV1<'static, RES_TABLE_SIZE>;
mod activation;
mod activation_attempts;
mod activation_commit;
mod activation_device;
mod activation_mappings;
mod normal_device;
mod normal_dma;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use activation_device::{
    ActivationArmBorrowV2, ActivationStopBorrowV2, ActivationWindowBorrowV2, DeviceFenceBorrowV2,
    KnownUnarmedDeviceTerminalV2, RetiredActivationDeviceV2,
    audit_denied as activation_device_audit_v2, control as activation_device_control_v2,
    observe as activation_device_observe_v2,
};
mod mapping_receipts;
use mapping_receipts::MappingCommandReceiptsV2;
pub(in crate::iommu) mod diagnostic_probe;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use diagnostic_probe::ClosingProbeBorrowV1;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use diagnostic_probe::FencedProbeBorrowV1;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use diagnostic_probe::ProbeArmBorrowV1;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use diagnostic_probe::{KnownProbeHardwareTerminalV1, RetiredProbeV1};
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use diagnostic_probe::{
    audit_v2 as probe_audit_v2, control_v2 as probe_control_v2, observe_v2 as probe_observe_v2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    Permission,
    Capacity,
    Busy,
    Unavailable,
    HardwareUnknown,
    HardwareRejected,
}

#[derive(Clone, Debug)]
struct EndpointInfo {
    pub endpoint: u32,
    pub vendor: u16,
    pub device_id: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    reserved: heapless::Vec<super::virtio_probe::ReservedRegion, 64>,
}

trait Hardware {
    fn domain_bounds(&self) -> (u32, u32);
    fn activation_retired_fence(
        &mut self,
        _bindings: usize,
    ) -> Result<abi::proof::Digest256, abi::iommu::IommuError> {
        Err(abi::iommu::IommuError::HardwareEnforcementRequired)
    }
    fn normal_single_mapping_fence(
        &mut self,
        _mapping: IommuMappingIdentityV2,
    ) -> Result<(), abi::iommu::IommuError> {
        Err(abi::iommu::IommuError::HardwareEnforcementRequired)
    }
    /// Read-only context from the same retained command lane that will bind.
    fn endpoint_command_context(&self) -> Option<(NonZeroU64, NonZeroU64)>;
    fn bind(
        &mut self,
        operation: EndpointOperationV2,
        domain: IommuDomainIdentityV2,
        endpoint: u32,
        endpoint_generation: NonZeroU64,
        binding_generation: NonZeroU64,
    ) -> IommuCommandResultV2;
    fn open_cpu(&mut self, endpoint: u32, resource: u32, generation: u64) -> Result<(), Error>;
    fn close_cpu(&mut self, endpoint: u32, resource: u32, generation: u64) -> Result<(), Error>;
    fn pci_config(
        &mut self,
        endpoint: u32,
        resource: u32,
        generation: u64,
        offset: u16,
    ) -> Result<u32, Error>;
    fn mapping(
        &mut self,
        operation: IommuCommandOperationV2,
        mapping: IommuMappingIdentityV2,
    ) -> IommuCommandResultV2;
}

/// Actual ATTACH/DETACH ACKs remain with their Binding owner. These are
/// mechanism correlation, not activation authority or positive device-DMA proof.
struct BindingCommandReceiptsV2 {
    attach: EndpointRequestV2,
    detach: Option<EndpointRequestV2>,
}
impl BindingCommandReceiptsV2 {
    fn committed_attach(request: EndpointRequestV2, result: IommuCommandResultV2) -> Option<Self> {
        (request.matches_binding_operation(EndpointOperationV2::Attach, request)
            && result.validate_exact_request(request).is_ok()
            && result.effect == IommuCommandEffectV2::Committed
            && result.activation_health == IommuActivationHealthV2::Healthy)
            .then_some(Self {
                attach: request,
                detach: None,
            })
    }
    fn matches_attached(
        &self,
        domain: IommuDomainIdentityV2,
        endpoint: u32,
        endpoint_generation: NonZeroU64,
        binding_generation: NonZeroU64,
    ) -> bool {
        let identity = self.attach.command_identity();
        self.detach.is_none()
            && identity
                == EndpointRequestV2::new(
                    identity.backend_incarnation,
                    identity.sequence,
                    EndpointOperationV2::Attach,
                    domain,
                    endpoint,
                    endpoint_generation,
                    binding_generation,
                )
                .command_identity()
    }
    fn commit_detach(&mut self, request: EndpointRequestV2, result: IommuCommandResultV2) -> bool {
        let attach = self.attach.command_identity();
        let detach = request.command_identity();
        if self.detach.is_some()
            || !request.matches_binding_operation(EndpointOperationV2::Detach, self.attach)
            || detach.backend_incarnation != attach.backend_incarnation
            || detach.sequence <= attach.sequence
            || result.validate_exact_request(request).is_err()
            || result.effect != IommuCommandEffectV2::Committed
            || result.activation_health != IommuActivationHealthV2::Healthy
        {
            return false;
        }
        self.detach = Some(request);
        true
    }
}

fn classify_hardware_result<R: IommuQueueRequestV2>(
    request: R,
    result: IommuCommandResultV2,
) -> IommuCommandResultV2 {
    // A local preflight rejection has no queue identity and mints no receipt.
    if result.identity.is_none()
        && matches!(
            result.effect,
            IommuCommandEffectV2::RejectedNoRequestedEffect(_)
        )
    {
        return result;
    }
    match result.validate_exact_request(request) {
        Ok(result) => result,
        Err(reason) => IommuCommandResultV2::unknown(
            request.command_identity(),
            reason.as_iommu_error(),
            reason,
        ),
    }
}

struct ResourceOwner {
    cap: Capability,
    authority: ResAuthoritySnapshotV1,
    publication: Option<CapTableResidentPublicationV1>,
    pin: Pin,
}
impl ResourceOwner {
    fn generation(&self) -> NonZeroU64 {
        NonZeroU64::new(self.authority.incarnation).expect("live RES incarnation")
    }
    fn matches(&self, pid: u32, cap: Capability, guard: &IommuCapControlV2) -> bool {
        self.cap == cap
            && self.authority.meta.owner == pid
            && self
                .pin
                .matches_authority_exact(ResId::new(cap.res_id), self.authority)
            && guard.authority_for(cap) == Some(self.authority)
    }
}

impl Drop for ResourceOwner {
    fn drop(&mut self) {
        if self
            .pin
            .matches_authority_exact(ResId::new(self.cap.res_id), self.authority)
        {
            panic!("IOMMU resource owner dropped before exact retirement");
        }
    }
}

/// Only a committed typed resource can construct a hardware-domain identity.
/// The ID comes from the device range counter; generation comes from RES.
pub(crate) struct DomainAuthorityV2 {
    owner: ResourceOwner,
    hardware_id: NonZeroU32,
    bindings: usize,
    used: bool,
    quarantined: bool,
}
impl DomainAuthorityV2 {
    pub(super) fn identity_parts(&self) -> (NonZeroU32, NonZeroU64) {
        (self.hardware_id, self.owner.generation())
    }
    fn identity(&self) -> IommuDomainIdentityV2 {
        IommuDomainIdentityV2::from_authority(self)
    }
}

/// Exact dependency, derived only from the retained Runtime binding. Numeric
/// domain/endpoint labels never construct this owner.
struct MappingBindingDependencyV2 {
    cap: Capability,
    authority: ResAuthoritySnapshotV1,
    pin: Pin,
    endpoint_res: u32,
    domain_res: u32,
    domain: IommuDomainIdentityV2,
    endpoint: u32,
    endpoint_generation: NonZeroU64,
}
impl MappingBindingDependencyV2 {
    fn matches(&self, objects: &[Object]) -> bool {
        self.pin
            .matches_authority_exact(ResId::new(self.cap.res_id), self.authority)
            && objects.iter().any(|object| {
                matches!(object,
                Object::Binding { owner, endpoint_res, domain_res, domain, endpoint,
                    endpoint_generation, commands: Some(commands), attached: true, quarantined: false }
                if owner.cap == self.cap && owner.authority == self.authority
                    && *endpoint_res == self.endpoint_res && *domain_res == self.domain_res
                    && *domain == self.domain && *endpoint == self.endpoint
                    && *endpoint_generation == self.endpoint_generation
                    && commands.matches_attached(*domain, *endpoint, *endpoint_generation, owner.generation()))
            })
    }
}

/// Non-Copy dependency issued only from an authenticated retained Binding.
/// It pins the exact incarnation through normal DMA active/quarantine/teardown.
pub(crate) struct DmaBindingCustodyV2(
    MappingBindingDependencyV2,
    BindingHolderDependencyV2,
    Option<NonZeroU64>,
);

struct BindingHolderDependencyV2 {
    publication: CapTablePublicationIdentityV1,
    namespace: abi::namespace::NamespaceId,
    delegated: Option<DelegatedRootDependencyV2>,
}
struct DelegatedRootDependencyV2 {
    cap: Capability,
    authority: ResAuthoritySnapshotV1,
    pin: Pin,
    address_root: u64,
}
impl BindingHolderDependencyV2 {
    fn borrow_for_command(&self) -> Result<Self, abi::iommu::IommuError> {
        let delegated = self
            .delegated
            .as_ref()
            .map(|root| {
                if !root
                    .pin
                    .matches_authority_exact(ResId::new(root.cap.res_id), root.authority)
                {
                    return Err(abi::iommu::IommuError::NoBinding);
                }
                let pin = RES_TABLE
                    .pin_dependency_authority(ResId::new(root.cap.res_id), root.authority)
                    .map_err(|_| abi::iommu::IommuError::NoBinding)?;
                Ok(DelegatedRootDependencyV2 {
                    cap: root.cap,
                    authority: root.authority,
                    pin,
                    address_root: root.address_root,
                })
            })
            .transpose()?;
        Ok(Self {
            publication: self.publication,
            namespace: self.namespace,
            delegated,
        })
    }

    fn matches(
        &self,
        delegations: &[BindingDelegationV2],
        binding: &MappingBindingDependencyV2,
    ) -> bool {
        match self.delegated.as_ref() {
            None => self.publication.owner_pid() == binding.authority.meta.owner,
            Some(root) => {
                root.pin
                    .matches_authority_exact(ResId::new(root.cap.res_id), root.authority)
                    && delegations.iter().any(|d| {
                        d.binding == binding.cap
                            && d.binding_authority == binding.authority
                            && d.target_pid == self.publication.owner_pid()
                            && d.target_namespace == self.namespace
                            && d.publication.identity() == self.publication
                            && d.target_root == root.cap
                            && d.target_authority == root.authority
                            && d.target_address_root == root.address_root
                            && d.target_pin.matches_authority_exact(
                                ResId::new(d.target_root.res_id),
                                d.target_authority,
                            )
                            && d.binding_pin.matches_authority_exact(
                                ResId::new(d.binding.res_id),
                                d.binding_authority,
                            )
                    })
            }
        }
    }
}
impl DmaBindingCustodyV2 {
    /// Only the Runtime issuer constructs this non-Copy dependency. Its held
    /// publication identity and Root/binding pins authorize the owner exception;
    /// matching a foreign token's shape or MAC alone is insufficient.
    pub(crate) fn authorizes_captured_inputs(
        &self,
        pid: u32,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> bool {
        self.1.publication.owner_pid() == pid
            && caps.dma_inputs_match_holder(pid, self.0.cap, self.1.namespace)
            && caps.authority_for(self.0.cap) == Some(self.0.authority)
            && caps.held_iommu_publication(pid, self.0.cap, self.1.namespace)
                == Some(self.1.publication)
            && self
                .0
                .pin
                .matches_authority_exact(ResId::new(self.0.cap.res_id), self.0.authority)
            && self.1.delegated.as_ref().is_none_or(|root| {
                root.authority.meta.owner == pid
                    && ResId::new(root.cap.res_id).payload() == pid
                    && root
                        .pin
                        .matches_authority_exact(ResId::new(root.cap.res_id), root.authority)
            })
    }
    pub(in crate::iommu) fn domain(&self) -> IommuDomainIdentityV2 {
        self.0.domain
    }
    pub(in crate::iommu) fn refers_to(&self, cap: Capability, incarnation: u64) -> bool {
        self.0.cap == cap && self.0.authority.incarnation == incarnation
    }

    pub(in crate::iommu) fn prepare_unmap_command(
        &self,
        mapping: IommuMappingIdentityV2,
    ) -> Result<DmaBoundUnmapCommandV2, abi::iommu::IommuError> {
        Ok(DmaBoundUnmapCommandV2 {
            mapping,
            binding: self.borrow_for_mapping(mapping)?,
        })
    }
    pub(in crate::iommu) fn borrow_for_mapping(
        &self,
        mapping: IommuMappingIdentityV2,
    ) -> Result<Self, abi::iommu::IommuError> {
        use abi::iommu::IommuError;
        let dependency = &self.0;
        if mapping.domain() != dependency.domain
            || !dependency
                .pin
                .matches_authority_exact(ResId::new(dependency.cap.res_id), dependency.authority)
        {
            return Err(IommuError::DomainAuthorityMismatch);
        }
        let pin = RES_TABLE
            .pin_dependency_authority(ResId::new(dependency.cap.res_id), dependency.authority)
            .map_err(|_| IommuError::NoBinding)?;
        Ok(DmaBindingCustodyV2(
            MappingBindingDependencyV2 {
                cap: dependency.cap,
                authority: dependency.authority,
                pin,
                endpoint_res: dependency.endpoint_res,
                domain_res: dependency.domain_res,
                domain: dependency.domain,
                endpoint: dependency.endpoint,
                endpoint_generation: dependency.endpoint_generation,
            },
            self.1.borrow_for_command()?,
            self.2,
        ))
    }
}

/// A command borrow issued by the retained mapping owner, not a new mapping
/// authority. Its additional exact binding pin spans Runtime entry and ACK.
pub(crate) struct DmaBoundUnmapCommandV2 {
    mapping: IommuMappingIdentityV2,
    binding: DmaBindingCustodyV2,
}
impl core::fmt::Debug for DmaBindingCustodyV2 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let resource = self.0.cap.res_id;
        f.debug_struct("DmaBindingCustodyV2")
            .field("resource", &resource)
            .field("incarnation", &self.0.authority.incarnation)
            .field("domain", &self.0.domain)
            .field("activation_epoch", &self.2)
            .finish()
    }
}
impl PartialEq for DmaBindingCustodyV2 {
    fn eq(&self, other: &Self) -> bool {
        self.0.cap == other.0.cap
            && self.0.authority == other.0.authority
            && self.0.domain == other.0.domain
            && self.0.endpoint_res == other.0.endpoint_res
            && self.0.domain_res == other.0.domain_res
            && self.0.endpoint == other.0.endpoint
            && self.0.endpoint_generation == other.0.endpoint_generation
            && self.1.publication == other.1.publication
            && self.1.namespace == other.1.namespace
            && self.2 == other.2
            && self
                .1
                .delegated
                .as_ref()
                .map(|r| (r.cap, r.authority, r.address_root))
                == other
                    .1
                    .delegated
                    .as_ref()
                    .map(|r| (r.cap, r.authority, r.address_root))
    }
}
impl Eq for DmaBindingCustodyV2 {}

/// An address-pin borrow spans this whole mutation. Production supplies the
/// actual Proc-owned pin; host tests use the actual mirror-core pin.
trait DelegationAddressPin {
    fn identity(&self) -> (u32, u64, u64);
    fn current(&self) -> bool;
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl DelegationAddressPin
    for crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1
{
    fn identity(&self) -> (u32, u64, u64) {
        (self.pid(), self.root(), self.address_revision())
    }
    fn current(&self) -> bool {
        self.revalidate()
    }
}
#[cfg(test)]
impl<const N: usize> DelegationAddressPin
    for crate::execution_address_identity_core::ExecutionAddressIdentityPinV1<'_, N>
{
    fn identity(&self) -> (u32, u64, u64) {
        (self.pid(), self.root(), self.incarnation())
    }
    fn current(&self) -> bool {
        self.revalidate()
    }
}

struct BindingDelegationV2 {
    controller_root: Capability,
    binding: Capability,
    binding_authority: ResAuthoritySnapshotV1,
    binding_pin: Pin,
    target_root: Capability,
    target_authority: ResAuthoritySnapshotV1,
    target_pin: Pin,
    target_pid: u32,
    target_namespace: abi::namespace::NamespaceId,
    target_address_root: u64,
    publication: CapTableResidentPublicationV1,
}

enum Object {
    Root(ResourceOwner),
    Endpoint {
        owner: ResourceOwner,
        index: usize,
        cpu_active: bool,
        binding: Option<u32>,
        quarantined: bool,
        #[cfg(all(target_arch = "aarch64", not(test)))]
        projection:
            Option<alloc::sync::Arc<crate::memory::arch::aarch64::EndpointMmioProjectionV1>>,
    },
    Domain(DomainAuthorityV2),
    Binding {
        owner: ResourceOwner,
        endpoint_res: u32,
        domain_res: u32,
        domain: IommuDomainIdentityV2,
        endpoint: u32,
        endpoint_generation: NonZeroU64,
        commands: Option<BindingCommandReceiptsV2>,
        attached: bool,
        quarantined: bool,
    },
    Mapping {
        owner: ResourceOwner,
        binding_res: u32,
        identity: IommuMappingIdentityV2,
        page_pins: Vec<Pin>,
        binding_dependency: Option<MappingBindingDependencyV2>,
        mapped: bool,
        quarantined: bool,
        commands: MappingCommandReceiptsV2,
        activation_tag: Option<activation_mappings::Tag>,
    },
}
impl Object {
    fn owner(&self) -> &ResourceOwner {
        match self {
            Self::Root(o)
            | Self::Endpoint { owner: o, .. }
            | Self::Binding { owner: o, .. }
            | Self::Mapping { owner: o, .. } => o,
            Self::Domain(d) => &d.owner,
        }
    }
    fn owner_mut(&mut self) -> &mut ResourceOwner {
        match self {
            Self::Root(o)
            | Self::Endpoint { owner: o, .. }
            | Self::Binding { owner: o, .. }
            | Self::Mapping { owner: o, .. } => o,
            Self::Domain(d) => &mut d.owner,
        }
    }
    fn kind(&self) -> u32 {
        match self {
            Self::Root(_) => wire::KIND_ROOT,
            Self::Endpoint { .. } => wire::KIND_ENDPOINT,
            Self::Domain(_) => wire::KIND_DOMAIN,
            Self::Binding { .. } => wire::KIND_BINDING,
            Self::Mapping { .. } => wire::KIND_MAPPING,
        }
    }
}

struct ValidatedOwnedMapV2 {
    binding_index: usize,
    domain: IommuDomainIdentityV2,
    endpoint: u32,
    binding_generation: NonZeroU64,
    endpoint_res: u32,
    domain_res: u32,
    endpoint_generation: NonZeroU64,
    binding_authority: ResAuthoritySnapshotV1,
    base_pfn: u64,
    physical: u64,
}
struct Runtime<H: Hardware> {
    hardware: H,
    endpoints: Vec<EndpointInfo>,
    objects: Vec<Object>,
    delegations: Vec<BindingDelegationV2>,
    next_domain: Option<NonZeroU32>,
    domain_end: u32,
    invalidated: bool,
    probe: Option<diagnostic_probe::ProbeReservationV1>,
    next_probe: Option<NonZeroU64>,
    activation: Option<activation::ActivationCandidateV2>,
    next_activation: Option<NonZeroU64>,
    committed: Option<activation_commit::CommittedActivationV2>,
    // Retained one-use epoch tombstone. A fresh activation requires a new boot;
    // stale captured binding epochs never regain admission after retirement.
    retired_activation: Option<abi::iommu_activation::RetirementReceipt>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    closed_probe: Option<diagnostic_probe::ClosedProbeV1>,
}
impl<H: Hardware> Runtime<H> {
    fn binding_delegation(
        &mut self,
        pid: u32,
        request: wire::BindingDelegationRequestV2,
        mut guard: IommuBindingDelegationCapControlV2,
        address: &impl DelegationAddressPin,
    ) -> Result<(), Error> {
        if self.activation.is_some()
            || (request.operation == wire::DELEGATE_BINDING_V2
                && self.committed.as_ref().is_some_and(|c| !c.admission_open()))
        {
            return Err(Error::Busy);
        }
        if !request.canonical() || !guard.request_matches(pid, request) {
            return Err(Error::Permission);
        }
        let (target_pid, target_address_root, revision) = address.identity();
        if target_pid != guard.target_pid()
            || target_address_root == 0
            || revision == 0
            || !address.current()
        {
            return Err(Error::Permission);
        }
        self.root(pid, request.root, guard.controller())?;
        let bi = self.index(pid, request.binding, guard.controller())?;
        let Object::Binding {
            owner,
            attached,
            quarantined,
            domain,
            endpoint,
            endpoint_generation,
            commands,
            ..
        } = &self.objects[bi]
        else {
            return Err(Error::Permission);
        };
        let binding_authority = owner.authority;
        let target_authority = guard.target_authority().ok_or(Error::Permission)?;
        let target_namespace = guard.target_namespace();
        match request.operation {
            wire::DELEGATE_BINDING_V2 => {
                if self
                    .committed
                    .as_ref()
                    .is_some_and(|c| c.epoch_for(request.binding, self).is_none())
                {
                    return Err(Error::Unavailable);
                }
                if self.invalidated
                    || self.probe.is_some()
                    || !attached
                    || *quarantined
                    || !commands.as_ref().is_some_and(|commands| {
                        commands.matches_attached(
                            *domain,
                            *endpoint,
                            *endpoint_generation,
                            owner.generation(),
                        )
                    })
                {
                    return Err(Error::Unavailable);
                }
                if self.delegations.len() >= MAX_BINDING_DELEGATIONS {
                    return Err(Error::Capacity);
                }
                if self
                    .delegations
                    .iter()
                    .any(|d| d.binding == request.binding && d.target_pid == target_pid)
                {
                    return Err(Error::Busy);
                }
                let binding_pin = guard.take_binding_dependency().ok_or(Error::Permission)?;
                let target_pin = guard.take_target_dependency().ok_or(Error::Permission)?;
                let output = guard
                    .reserve_output(binding_authority)
                    .map_err(|_| Error::Capacity)?;
                // Preparation owns bounded capacity and the same CAP guard.
                // No holder/epoch write precedes the final pin checks.
                if !address.current()
                    || !binding_pin.matches_authority_exact(
                        ResId::new(request.binding.res_id),
                        binding_authority,
                    )
                    || !target_pin.matches_authority_exact(
                        ResId::new(request.target_root.res_id),
                        target_authority,
                    )
                {
                    return Err(Error::Permission);
                }
                let publication = output.commit();
                self.delegations.push(BindingDelegationV2 {
                    controller_root: request.root,
                    binding: request.binding,
                    binding_authority,
                    binding_pin,
                    target_root: request.target_root,
                    target_authority,
                    target_pin,
                    target_pid,
                    target_namespace,
                    target_address_root,
                    publication,
                });
                Ok(())
            }
            wire::REVOKE_BINDING_DELEGATION_V2 => {
                let di = self
                    .delegations
                    .iter()
                    .position(|d| {
                        d.controller_root == request.root
                            && d.binding == request.binding
                            && d.binding_authority == binding_authority
                            && d.target_root == request.target_root
                            && d.target_authority == target_authority
                            && d.target_pid == target_pid
                            && d.target_namespace == target_namespace
                            && d.target_address_root != 0
                            && d.binding_pin.matches_authority_exact(
                                ResId::new(d.binding.res_id),
                                d.binding_authority,
                            )
                            && d.target_pin.matches_authority_exact(
                                ResId::new(d.target_root.res_id),
                                d.target_authority,
                            )
                    })
                    .ok_or(Error::Permission)?;
                if crate::iommu::dma::binding_has_mapping_dependency_for_pid(
                    request.binding,
                    binding_authority.incarnation,
                    target_pid,
                ) {
                    return Err(Error::Busy);
                }
                // Address revision/root may have changed since delegation.
                // Exact Root RES/generation and publication epoch still select
                // the old record; revocation cannot remove a newer holder.
                guard
                    .retire_publication_exact(
                        &mut self.delegations[di].publication,
                        binding_authority,
                    )
                    .map_err(|_| Error::Permission)?;
                drop(self.delegations.swap_remove(di));
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }

    fn dma_mapping(
        &mut self,
        binding: &DmaBindingCustodyV2,
        operation: IommuCommandOperationV2,
        mapping: IommuMappingIdentityV2,
    ) -> IommuCommandResultV2 {
        use abi::iommu::{IommuError, PAGE_SIZE};
        if self.invalidated {
            return IommuCommandResultV2::rejected_before_request(IommuError::TransportInvalidated);
        }
        if self.probe.is_some() || self.activation.is_some() {
            return IommuCommandResultV2::rejected_before_request(IommuError::BackendUnavailable);
        }
        if !mapping.is_shared_read()
            && self
                .committed
                .as_ref()
                .is_some_and(|c| c.devices.blocks_domain(mapping.domain()))
        {
            return IommuCommandResultV2::rejected_before_request(
                IommuError::DomainAuthorityMismatch,
            );
        }
        if mapping.domain() != binding.0.domain
            || !binding.0.matches(&self.objects)
            || !binding.1.matches(&self.delegations, &binding.0)
        {
            return IommuCommandResultV2::rejected_before_request(
                IommuError::DomainAuthorityMismatch,
            );
        }
        if operation == IommuCommandOperationV2::Map {
            let Some(first) = mapping.pfn().checked_mul(PAGE_SIZE) else {
                return IommuCommandResultV2::rejected_before_request(IommuError::PfnOutOfRange);
            };
            let Some(last) = mapping
                .page_count()
                .checked_mul(PAGE_SIZE)
                .and_then(|bytes| bytes.checked_sub(1))
                .and_then(|offset| first.checked_add(offset))
            else {
                return IommuCommandResultV2::rejected_before_request(IommuError::Misaligned);
            };
            let endpoint_index = self.objects.iter().find_map(|object| match object {
                Object::Endpoint { owner, index, .. }
                    if owner.cap.res_id == binding.0.endpoint_res =>
                {
                    Some(*index)
                }
                _ => None,
            });
            let Some(endpoint) = endpoint_index.and_then(|i| self.endpoints.get(i)) else {
                return IommuCommandResultV2::rejected_before_request(IommuError::NoBinding);
            };
            if mapping.is_shared_read()
                && !(endpoint.vendor == 0x1af4 && endpoint.device_id == 0x1050)
            {
                return IommuCommandResultV2::rejected_before_request(IommuError::PermEscalation);
            }
            if endpoint
                .reserved
                .iter()
                .any(|range| first <= range.last && range.first <= last)
            {
                return IommuCommandResultV2::rejected_before_request(IommuError::PermEscalation);
            }
        }
        let Some((incarnation, sequence)) = self.hardware.endpoint_command_context() else {
            self.invalidated = true;
            return IommuCommandResultV2::rejected_before_request(IommuError::BackendUnavailable);
        };
        let request = IommuCommandRequestV2::new(incarnation, sequence, operation, mapping);
        if mapping.is_shared_read() {
            if !self
                .committed
                .as_mut()
                .is_some_and(|c| c.devices.prepare_shared_read(binding, operation, mapping))
            {
                return IommuCommandResultV2::rejected_before_request(
                    IommuError::DomainAuthorityMismatch,
                );
            }
        } else if let Some(c) = self.committed.as_mut() {
            c.normal.begin(binding, request);
        }
        let observed = self.hardware.mapping(operation, mapping);
        let result = classify_hardware_result(request, observed);
        if let Some(c) = self.committed.as_mut() {
            if mapping.is_shared_read() {
                c.devices.finish_shared_read(operation, mapping, result);
            } else {
                c.normal.finish(request, result);
            }
        }
        if result.activation_health != IommuActivationHealthV2::Healthy
            || matches!(result.effect, IommuCommandEffectV2::OutcomeUnknown(_))
        {
            self.invalidated = true;
        }
        result
    }

    fn capture_dma_binding(
        &self,
        pid: u32,
        cap: Capability,
        guard: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
        address: Option<&dyn DelegationAddressPin>,
    ) -> Result<DmaBindingCustodyV2, Error> {
        if self.invalidated || self.probe.is_some() {
            return Err(Error::Unavailable);
        }
        let namespace = crate::namespace::binding_or_unbound(pid).pid;
        if !abi::iommu_control::dma_binding_selector_v2_canonical(cap)
            || !guard.dma_inputs_match_holder(pid, cap, namespace)
            || !guard.revalidate_all()
        {
            return Err(Error::Permission);
        }
        let expected = guard.authority_for(cap).ok_or(Error::Permission)?;
        let object = self
            .objects
            .iter()
            .find(|o| {
                let owner = o.owner();
                owner.cap == cap
                    && owner.authority == expected
                    && owner
                        .pin
                        .matches_authority_exact(ResId::new(cap.res_id), expected)
            })
            .ok_or(Error::Permission)?;
        let Object::Binding {
            endpoint_res,
            domain_res,
            domain,
            endpoint,
            endpoint_generation,
            attached: true,
            quarantined: false,
            ..
        } = object
        else {
            return Err(Error::Permission);
        };
        let publication = guard
            .held_iommu_publication(pid, cap, namespace)
            .ok_or(Error::Permission)?;
        let delegated = if expected.meta.owner == pid {
            if object
                .owner()
                .publication
                .as_ref()
                .map(CapTableResidentPublicationV1::identity)
                != Some(publication)
            {
                return Err(Error::Permission);
            }
            None
        } else {
            let address = address.ok_or(Error::Permission)?;
            let (address_pid, address_root, revision) = address.identity();
            if address_pid != pid || address_root == 0 || revision == 0 || !address.current() {
                return Err(Error::Permission);
            }
            let record = self
                .delegations
                .iter()
                .find(|d| {
                    d.binding == cap
                        && d.binding_authority == expected
                        && d.target_pid == pid
                        && d.target_namespace == namespace
                        && d.target_address_root == address_root
                        && d.publication.identity() == publication
                        && d.target_pin.matches_authority_exact(
                            ResId::new(d.target_root.res_id),
                            d.target_authority,
                        )
                        && d.binding_pin.matches_authority_exact(
                            ResId::new(d.binding.res_id),
                            d.binding_authority,
                        )
                })
                .ok_or(Error::Permission)?;
            let pin = RES_TABLE
                .pin_dependency_authority(
                    ResId::new(record.target_root.res_id),
                    record.target_authority,
                )
                .map_err(|_| Error::Permission)?;
            Some(DelegatedRootDependencyV2 {
                cap: record.target_root,
                authority: record.target_authority,
                pin,
                address_root,
            })
        };
        let pin = RES_TABLE
            .pin_dependency_authority(ResId::new(cap.res_id), expected)
            .map_err(|_| Error::Permission)?;
        let dependency = MappingBindingDependencyV2 {
            cap,
            authority: expected,
            pin,
            endpoint_res: *endpoint_res,
            domain_res: *domain_res,
            domain: *domain,
            endpoint: *endpoint,
            endpoint_generation: *endpoint_generation,
        };
        if !dependency.matches(&self.objects) {
            return Err(Error::Permission);
        }
        let custody = DmaBindingCustodyV2(
            dependency,
            BindingHolderDependencyV2 {
                publication,
                namespace,
                delegated,
            },
            self.committed.as_ref().and_then(|c| c.epoch_for(cap, self)),
        );
        if !custody.authorizes_captured_inputs(pid, guard) {
            return Err(Error::Permission);
        }
        Ok(custody)
    }

    fn new(hardware: H, endpoints: Vec<EndpointInfo>) -> Result<Self, Error> {
        let (start, end) = hardware.domain_bounds();
        if start > end || end == 0 || endpoints.len() > 128 {
            return Err(Error::Invalid);
        }
        let mut objects = Vec::new();
        objects
            .try_reserve_exact(MAX_OBJECTS)
            .map_err(|_| Error::Capacity)?;
        let mut delegations = Vec::new();
        delegations
            .try_reserve_exact(MAX_BINDING_DELEGATIONS)
            .map_err(|_| Error::Capacity)?;
        Ok(Self {
            hardware,
            endpoints,
            objects,
            delegations,
            next_domain: NonZeroU32::new(start.max(1)),
            domain_end: end,
            invalidated: false,
            probe: None,
            next_probe: Some(NonZeroU64::MIN),
            activation: None,
            next_activation: Some(NonZeroU64::MIN),
            committed: None,
            retired_activation: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            closed_probe: None,
        })
    }
    fn endpoint_count(&self) -> usize {
        self.endpoints.len()
    }
    fn index(&self, pid: u32, cap: Capability, guard: &IommuCapControlV2) -> Result<usize, Error> {
        self.objects
            .iter()
            .position(|o| o.owner().matches(pid, cap, guard))
            .ok_or(Error::Permission)
    }
    fn root(&self, pid: u32, cap: Capability, guard: &IommuCapControlV2) -> Result<usize, Error> {
        let index = self.index(pid, cap, guard)?;
        matches!(self.objects[index], Object::Root(_))
            .then_some(index)
            .ok_or(Error::Permission)
    }
    /// Shared actual binding/Transport/known-ACK mechanism. Public callers
    /// select mi under their fresh CAP guard; private close uses its retained owner.
    fn unmap_retained_mapping(&mut self, mi: usize) -> Result<IommuMappingIdentityV2, Error> {
        if self.invalidated {
            return Err(Error::Unavailable);
        }
        let identity = match &self.objects[mi] {
            Object::Mapping {
                identity,
                mapped: true,
                quarantined: false,
                commands,
                ..
            } if commands.map_identity(*identity).is_some() => *identity,
            _ => return Err(Error::Busy),
        };
        let binding_current = match &self.objects[mi] {
            Object::Mapping {
                binding_dependency: Some(binding),
                ..
            } => binding.matches(&self.objects),
            _ => false,
        };
        if !binding_current {
            self.invalidated = true;
            if let Object::Mapping { quarantined, .. } = &mut self.objects[mi] {
                *quarantined = true;
            }
            return Err(Error::HardwareUnknown);
        }
        let Some((incarnation, sequence)) = self.hardware.endpoint_command_context() else {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        };
        let request = IommuCommandRequestV2::new(
            incarnation,
            sequence,
            IommuCommandOperationV2::Unmap,
            identity,
        );
        let begun = match &mut self.objects[mi] {
            Object::Mapping { commands, .. } => commands.begin_unmap(request),
            _ => false,
        };
        if !begun {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let observed = self
            .hardware
            .mapping(IommuCommandOperationV2::Unmap, identity);
        let result = classify_hardware_result(request, observed);
        let known = match &mut self.objects[mi] {
            Object::Mapping { commands, .. } => commands.finish_unmap(request, observed),
            _ => false,
        };
        if result.effect != IommuCommandEffectV2::Committed
            || result.activation_health != IommuActivationHealthV2::Healthy
            || !known
        {
            self.invalidated = true;
            if let Object::Mapping { quarantined, .. } = &mut self.objects[mi] {
                *quarantined = true;
            }
            return Err(Error::HardwareUnknown);
        }
        if let Object::Mapping {
            page_pins,
            binding_dependency,
            mapped,
            ..
        } = &mut self.objects[mi]
        {
            *mapped = false;
            page_pins.clear();
            drop(binding_dependency.take());
        }
        Ok(identity)
    }

    fn base_reply(&self) -> wire::Reply {
        let mut r = wire::Reply::empty();
        r.endpoint_count = self.endpoints.len() as u32;
        r.backend_incarnation = 1;
        r
    }
    fn endpoint_reply(&self, index: usize) -> Result<wire::Reply, Error> {
        let e = self.endpoints.get(index).ok_or(Error::Invalid)?;
        let mut r = self.base_reply();
        r.kind = wire::KIND_ENDPOINT;
        r.endpoint = e.endpoint;
        r.vendor_id = e.vendor;
        r.device_id = e.device_id;
        r.bus = e.bus;
        r.device = e.device;
        r.function = e.function;
        Ok(r)
    }
    fn prepare_resource(
        &self,
        pid: u32,
    ) -> Result<
        (
            crate::cap::res_table::ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
            Capability,
            ResAuthoritySnapshotV1,
        ),
        Error,
    > {
        if self.objects.len() == MAX_OBJECTS {
            return Err(Error::Capacity);
        }
        let payload = NEXT_OBJECT
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(1).filter(|n| *n <= ResId::PAYLOAD_MAX)
            })
            .map_err(|_| Error::Capacity)?;
        let res = ResId::try_make(abi::capability::IOMMU_RESOURCE_TYPE_V2, payload)
            .ok_or(Error::Capacity)?;
        let claim = RES_TABLE
            .claim_with_publication_custody(res, pid)
            .map_err(|_| Error::Capacity)?;
        let authority = claim
            .newly_acquired_authority_exact(res, pid)
            .ok_or(Error::Permission)?;
        let cap = Capability {
            res_id: res.0,
            rights: wire::RIGHTS,
            mac: make_mac(res.0, wire::RIGHTS),
        };
        Ok((claim, cap, authority))
    }
    fn create_owner(&self, pid: u32, guard: IommuCapControlV2) -> Result<ResourceOwner, Error> {
        let (claim, cap, authority) = self.prepare_resource(pid)?;
        let output = guard
            .reserve_output(cap, authority)
            .map_err(|_| Error::Capacity)?;
        let (publication, pin) = output.commit(claim);
        Ok(ResourceOwner {
            cap,
            authority,
            publication: Some(publication),
            pin,
        })
    }

    /// The architecture has already validated the exact initial-root caller and
    /// prepared its output lease. RES/CAP inputs precede this runtime lock.
    fn pci_config_read(
        &mut self,
        pid: u32,
        request: wire::Request,
        guard: IommuCapControlV2,
    ) -> Result<wire::PciConfigReadV2, Error> {
        if !request.canonical() || request.operation != wire::READ_PCI_CONFIG {
            return Err(Error::Invalid);
        }
        if self.invalidated {
            return Err(Error::Unavailable);
        }
        self.root(pid, request.root, &guard)?;
        let index = self.index(pid, request.first, &guard)?;
        let (endpoint, generation) = match &self.objects[index] {
            Object::Endpoint {
                owner,
                index,
                cpu_active: true,
                quarantined: false,
                ..
            } => (self.endpoints[*index].endpoint, owner.generation().get()),
            _ => return Err(Error::Permission),
        };
        let value = match self.hardware.pci_config(
            endpoint,
            request.first.res_id,
            generation,
            request.index as u16,
        ) {
            Ok(value) => value,
            Err(error) => {
                if error == Error::HardwareUnknown {
                    self.invalidated = true;
                    if let Object::Endpoint { quarantined, .. } = &mut self.objects[index] {
                        *quarantined = true;
                    }
                }
                return Err(error);
            }
        };
        Ok(wire::PciConfigReadV2 {
            version: wire::VERSION,
            size: core::mem::size_of::<wire::PciConfigReadV2>() as u16,
            flags: 0,
            endpoint,
            endpoint_resource: request.first.res_id,
            endpoint_generation: generation,
            offset: request.index,
            value,
        })
    }

    fn map_owned_pages(
        &mut self,
        pid: u32,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
        guard: IommuCapControlV2,
    ) -> Result<wire::MapRunReplyV2, Error> {
        self.map_owned_pages_permitted(pid, root, binding, pages, guard, None)
    }
    fn validate_owned_pages(
        &self,
        pid: u32,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
        guard: &IommuCapControlV2,
    ) -> Result<ValidatedOwnedMapV2, Error> {
        self.root(pid, root, guard)?;
        let bi = self.index(pid, binding, guard)?;
        let (
            domain,
            endpoint,
            binding_generation,
            endpoint_res,
            domain_res,
            endpoint_generation,
            binding_authority,
        ) = match &self.objects[bi] {
            Object::Binding {
                owner,
                domain,
                endpoint,
                endpoint_res,
                domain_res,
                endpoint_generation,
                attached: true,
                quarantined: false,
                ..
            } => (
                *domain,
                *endpoint,
                owner.generation(),
                *endpoint_res,
                *domain_res,
                *endpoint_generation,
                owner.authority,
            ),
            _ => return Err(Error::Permission),
        };
        if pages.is_empty() || pages.len() > wire::MAX_MAP_RUN_PAGES_V2 {
            return Err(Error::Invalid);
        }
        let page = ResId::new(pages[0].res_id);
        let base_pfn = u64::from(page.payload());
        for (ordinal, cap) in pages.iter().enumerate() {
            let res = ResId::new(cap.res_id);
            if res.ty() != 0
                || base_pfn.checked_add(ordinal as u64) != Some(u64::from(res.payload()))
            {
                return Err(Error::Invalid);
            }
        }
        let physical = base_pfn
            .checked_mul(abi::iommu::PAGE_SIZE)
            .ok_or(Error::Invalid)?;
        let byte_len = (pages.len() as u64)
            .checked_mul(abi::iommu::PAGE_SIZE)
            .ok_or(Error::Invalid)?;
        let last = physical.checked_add(byte_len - 1).ok_or(Error::Invalid)?;
        let endpoint_index = self
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint { owner, index, .. } if owner.cap.res_id == endpoint_res => {
                    Some(*index)
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        if self.endpoints[endpoint_index]
            .reserved
            .iter()
            .any(|r| physical <= r.last && r.first <= last)
        {
            return Err(Error::Permission);
        }
        Ok(ValidatedOwnedMapV2 {
            binding_index: bi,
            domain,
            endpoint,
            binding_generation,
            endpoint_res,
            domain_res,
            endpoint_generation,
            binding_authority,
            base_pfn,
            physical,
        })
    }
    fn map_owned_pages_permitted(
        &mut self,
        pid: u32,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
        mut guard: IommuCapControlV2,
        permit: Option<activation_mappings::Permit>,
    ) -> Result<wire::MapRunReplyV2, Error> {
        if self.invalidated {
            return Err(Error::Unavailable);
        }
        if self.probe.is_some() {
            return Err(Error::Busy);
        }
        match &permit {
            None if self.activation.is_some() || self.committed.is_some() => {
                return Err(Error::Busy);
            }
            Some(p) if !p.current(self, &guard, pid, root, binding) => {
                return Err(Error::Permission);
            }
            _ => {}
        }
        let activation_tag = permit.as_ref().map(|p| p.tag());
        let ValidatedOwnedMapV2 {
            binding_index: bi,
            domain,
            endpoint,
            binding_generation,
            endpoint_res,
            domain_res,
            endpoint_generation,
            binding_authority,
            base_pfn,
            physical,
        } = self.validate_owned_pages(pid, root, binding, pages, &guard)?;
        let page_pins = guard
            .take_owned_page_dependencies(pages)
            .ok_or(Error::Permission)?;
        let binding_pin = guard
            .take_binding_dependency(binding)
            .ok_or(Error::Permission)?;
        let binding_dependency = MappingBindingDependencyV2 {
            cap: binding,
            authority: binding_authority,
            pin: binding_pin,
            endpoint_res,
            domain_res,
            domain,
            endpoint,
            endpoint_generation,
        };
        if !binding_dependency.matches(&self.objects) {
            return Err(Error::Permission);
        }
        let (claim, cap, authority) = self.prepare_resource(pid)?;
        let identity = IommuMappingIdentityV2::new(
            domain,
            NonZeroU64::new(authority.incarnation).ok_or(Error::Invalid)?,
            physical,
            base_pfn,
            pages.len() as u64,
            abi::iommu::IommuPerm::R | abi::iommu::IommuPerm::W | abi::iommu::IommuPerm::DMA,
        );
        let output = guard
            .reserve_output(cap, authority)
            .map_err(|_| Error::Capacity)?;
        let (incarnation, sequence) = self
            .hardware
            .endpoint_command_context()
            .ok_or(Error::Unavailable)?;
        let request = IommuCommandRequestV2::new(
            incarnation,
            sequence,
            IommuCommandOperationV2::Map,
            identity,
        );
        if let Some(tag) = activation_tag {
            self.record_activation_map_attempt(tag, cap, identity, request)?;
        }
        let observed = self
            .hardware
            .mapping(IommuCommandOperationV2::Map, identity);
        let result = classify_hardware_result(request, observed);
        if let Some(tag) = activation_tag {
            self.record_activation_map_result(tag, observed, result);
        }
        if matches!(
            result.effect,
            IommuCommandEffectV2::RejectedNoRequestedEffect(_)
        ) {
            if result.activation_health != IommuActivationHealthV2::Healthy {
                self.invalidated = true;
            }
            return Err(Error::HardwareRejected);
        }
        let (owner, quarantined) = match (result.effect, result.activation_health, result.identity)
        {
            (IommuCommandEffectV2::Committed, IommuActivationHealthV2::Healthy, Some(_)) => {
                let (publication, pin) = output.commit(claim);
                (
                    ResourceOwner {
                        cap,
                        authority,
                        publication: Some(publication),
                        pin,
                    },
                    false,
                )
            }
            (IommuCommandEffectV2::RejectedNoRequestedEffect(_), _, _) => {
                unreachable!()
            }
            _ => {
                self.invalidated = true;
                if let Object::Binding { quarantined, .. } = &mut self.objects[bi] {
                    *quarantined = true;
                }
                (
                    ResourceOwner {
                        cap,
                        authority,
                        publication: None,
                        pin: claim.complete_publication_with_dependency_pin(),
                    },
                    true,
                )
            }
        };
        self.objects.push(Object::Mapping {
            owner,
            binding_res: binding.res_id,
            identity,
            page_pins,
            binding_dependency: Some(binding_dependency),
            mapped: true,
            quarantined,
            commands: MappingCommandReceiptsV2::attempted_map(request, observed),
            activation_tag,
        });
        if quarantined {
            return Err(Error::HardwareUnknown);
        }
        let mut reply = self.base_reply();
        reply.kind = wire::KIND_MAPPING;
        reply.capability = cap;
        reply.endpoint = endpoint;
        reply.hardware_domain = domain.domain_id();
        reply.domain_generation = domain.generation().get();
        reply.binding_generation = binding_generation.get();
        reply.endpoint_generation = endpoint_generation.get();
        reply.backend_incarnation = result
            .identity
            .expect("healthy committed mapping identity")
            .backend_incarnation
            .get();
        Ok(wire::MapRunReplyV2 {
            control: reply,
            iova: identity.iova(),
            page_count: identity.page_count() as u32,
            reserved0: 0,
            mapping_generation: identity.mapping_generation().get(),
        })
    }

    fn execute(
        &mut self,
        pid: u32,
        request: wire::Request,
        mut guard: IommuCapControlV2,
    ) -> Result<wire::Reply, Error> {
        if !request.canonical() {
            return Err(Error::Invalid);
        }
        // A diagnostic reservation freezes the exact retained inventory while
        // CAP/Runtime custody is released for the memory-owned physical scan.
        // No ordinary mapping, detach, release or new resource can race it.
        if (self.probe.is_some() || self.activation.is_some() || self.committed.is_some())
            && request.operation != wire::QUERY_ENDPOINT
        {
            return Err(Error::Busy);
        }
        if request.operation == wire::ACQUIRE_ROOT {
            if let Some(Object::Root(owner)) = self
                .objects
                .iter()
                .find(|o| matches!(o, Object::Root(_)) && o.owner().authority.meta.owner == pid)
            {
                let publication = owner.publication.as_ref().ok_or(Error::Permission)?;
                if !guard.resident_matches(publication, owner.authority) {
                    return Err(Error::Permission);
                }
                let mut reply = self.base_reply();
                reply.kind = wire::KIND_ROOT;
                reply.capability = owner.cap;
                return Ok(reply);
            }
            if self.invalidated {
                return Err(Error::Unavailable);
            }
            let owner = self.create_owner(pid, guard)?;
            let mut reply = self.base_reply();
            reply.kind = wire::KIND_ROOT;
            reply.capability = owner.cap;
            self.objects.push(Object::Root(owner));
            return Ok(reply);
        }
        let root_index = self.root(pid, request.root, &guard)?;
        match request.operation {
            wire::QUERY_ENDPOINT => self.endpoint_reply(request.index as usize),
            wire::OPEN_ENDPOINT => {
                if self.invalidated {
                    return Err(Error::Unavailable);
                }
                let index = request.index as usize;
                let mut reply = self.endpoint_reply(index)?;
                if self
                    .objects
                    .iter()
                    .any(|o| matches!(o, Object::Endpoint { index: i, .. } if *i == index))
                {
                    return Err(Error::Busy);
                }
                let (claim, cap, authority) = self.prepare_resource(pid)?;
                let output = guard
                    .reserve_output(cap, authority)
                    .map_err(|_| Error::Capacity)?;
                if let Err(error) = self.hardware.open_cpu(
                    self.endpoints[index].endpoint,
                    cap.res_id,
                    authority.incarnation,
                ) {
                    if error == Error::HardwareUnknown {
                        self.invalidated = true;
                        self.objects.push(Object::Endpoint {
                            owner: ResourceOwner {
                                cap,
                                authority,
                                publication: None,
                                pin: claim.complete_publication_with_dependency_pin(),
                            },
                            index,
                            cpu_active: true,
                            #[cfg(all(target_arch = "aarch64", not(test)))]
                            projection: None,
                            binding: None,
                            quarantined: true,
                        });
                    }
                    return Err(error);
                }
                let (publication, pin) = output.commit(claim);
                let owner = ResourceOwner {
                    cap,
                    authority,
                    publication: Some(publication),
                    pin,
                };
                reply.capability = owner.cap;
                reply.endpoint_generation = owner.generation().get();
                self.objects.push(Object::Endpoint {
                    owner,
                    index,
                    cpu_active: true,
                    #[cfg(all(target_arch = "aarch64", not(test)))]
                    projection: None,
                    binding: None,
                    quarantined: false,
                });
                Ok(reply)
            }
            wire::CREATE_DOMAIN => {
                if self.invalidated {
                    return Err(Error::Unavailable);
                }
                let id = self
                    .next_domain
                    .filter(|id| id.get() <= self.domain_end)
                    .ok_or(Error::Capacity)?;
                let owner = self.create_owner(pid, guard)?;
                self.next_domain = id.get().checked_add(1).and_then(NonZeroU32::new);
                let mut reply = self.base_reply();
                reply.kind = wire::KIND_DOMAIN;
                reply.capability = owner.cap;
                reply.hardware_domain = id.get();
                reply.domain_generation = owner.generation().get();
                self.objects.push(Object::Domain(DomainAuthorityV2 {
                    owner,
                    hardware_id: id,
                    bindings: 0,
                    used: false,
                    quarantined: false,
                }));
                Ok(reply)
            }
            wire::ATTACH => {
                if self.invalidated {
                    return Err(Error::Unavailable);
                }
                let ei = self.index(pid, request.first, &guard)?;
                let di = self.index(pid, request.second, &guard)?;
                let (endpoint, endpoint_generation) = match &self.objects[ei] {
                    Object::Endpoint {
                        owner,
                        index,
                        cpu_active: true,
                        binding: None,
                        quarantined: false,
                        ..
                    } => (self.endpoints[*index].endpoint, owner.generation()),
                    _ => return Err(Error::Busy),
                };
                let domain = match &self.objects[di] {
                    Object::Domain(d) if !d.quarantined && (!d.used || d.bindings != 0) => {
                        d.identity()
                    }
                    _ => return Err(Error::Busy),
                };
                let (claim, cap, authority) = self.prepare_resource(pid)?;
                let generation = NonZeroU64::new(authority.incarnation).ok_or(Error::Invalid)?;
                let output = guard
                    .reserve_output(cap, authority)
                    .map_err(|_| Error::Capacity)?;
                let (incarnation, sequence) = self
                    .hardware
                    .endpoint_command_context()
                    .ok_or(Error::Unavailable)?;
                let command = EndpointRequestV2::new(
                    incarnation,
                    sequence,
                    EndpointOperationV2::Attach,
                    domain,
                    endpoint,
                    endpoint_generation,
                    generation,
                );
                let result = self.hardware.bind(
                    EndpointOperationV2::Attach,
                    domain,
                    endpoint,
                    endpoint_generation,
                    generation,
                );
                let result = classify_hardware_result(command, result);
                if result.activation_health != IommuActivationHealthV2::Healthy {
                    self.invalidated = true;
                    if let Object::Endpoint { quarantined, .. } = &mut self.objects[ei] {
                        *quarantined = true;
                    }
                    if let Object::Domain(d) = &mut self.objects[di] {
                        d.quarantined = true;
                    }
                }
                let receipt = BindingCommandReceiptsV2::committed_attach(command, result);
                match (result.effect, result.activation_health, receipt) {
                    (
                        IommuCommandEffectV2::Committed,
                        IommuActivationHealthV2::Healthy,
                        Some(receipt),
                    ) => {
                        let (publication, pin) = output.commit(claim);
                        let owner = ResourceOwner {
                            cap,
                            authority,
                            publication: Some(publication),
                            pin,
                        };
                        if let Object::Endpoint { binding, .. } = &mut self.objects[ei] {
                            *binding = Some(cap.res_id);
                        }
                        if let Object::Domain(d) = &mut self.objects[di] {
                            d.bindings += 1;
                            d.used = true;
                        }
                        let mut reply = self.base_reply();
                        reply.kind = wire::KIND_BINDING;
                        reply.capability = cap;
                        reply.endpoint = endpoint;
                        reply.endpoint_generation = endpoint_generation.get();
                        reply.hardware_domain = domain.domain_id();
                        reply.domain_generation = domain.generation().get();
                        reply.binding_generation = generation.get();
                        self.objects.push(Object::Binding {
                            owner,
                            endpoint_res: request.first.res_id,
                            domain_res: request.second.res_id,
                            domain,
                            endpoint,
                            endpoint_generation,
                            commands: Some(receipt),
                            attached: true,
                            quarantined: false,
                        });
                        Ok(reply)
                    }
                    (IommuCommandEffectV2::RejectedNoRequestedEffect(_), _, _) => {
                        Err(Error::HardwareRejected)
                    }
                    _ => {
                        self.invalidated = true;
                        if let Object::Endpoint { quarantined, .. } = &mut self.objects[ei] {
                            *quarantined = true;
                        }
                        if let Object::Domain(d) = &mut self.objects[di] {
                            d.quarantined = true;
                        }
                        // Hidden binding remains unpublished; exact RES and
                        // parent authorities remain retained for reconciliation.
                        let owner = ResourceOwner {
                            cap,
                            authority,
                            publication: None,
                            pin: claim.complete_publication_with_dependency_pin(),
                        };
                        self.objects.push(Object::Binding {
                            owner,
                            endpoint_res: request.first.res_id,
                            domain_res: request.second.res_id,
                            domain,
                            endpoint,
                            endpoint_generation,
                            commands: None,
                            attached: true,
                            quarantined: true,
                        });
                        Err(Error::HardwareUnknown)
                    }
                }
            }
            wire::MAP_PAGE => self
                .map_owned_pages(pid, request.root, request.first, &[request.second], guard)
                .map(|reply| reply.control),
            wire::UNMAP_PAGE => {
                if self.invalidated {
                    return Err(Error::Unavailable);
                }
                let mi = self.index(pid, request.first, &guard)?;
                let identity = self.unmap_retained_mapping(mi)?;
                let mut reply = self.base_reply();
                reply.kind = wire::KIND_MAPPING;
                reply.hardware_domain = identity.domain_id();
                reply.domain_generation = identity.domain().generation().get();
                Ok(reply)
            }
            wire::DETACH => {
                if self.invalidated {
                    return Err(Error::Unavailable);
                }
                let bi = self.index(pid, request.first, &guard)?;
                if self.delegations.iter().any(|d| d.binding == request.first) {
                    return Err(Error::Busy);
                }
                if crate::iommu::dma::binding_has_mapping_dependency(
                    request.first,
                    self.objects[bi].owner().authority.incarnation,
                ) {
                    return Err(Error::Busy);
                }
                if self.objects.iter().any(|o| matches!(o, Object::Mapping { binding_res, mapped: true, .. } if *binding_res == request.first.res_id)) { return Err(Error::Busy); }

                let (
                    domain,
                    endpoint,
                    endpoint_generation,
                    binding_generation,
                    endpoint_res,
                    domain_res,
                    attach,
                ) = match &self.objects[bi] {
                    Object::Binding {
                        owner,
                        domain,
                        endpoint,
                        endpoint_generation,
                        endpoint_res,
                        domain_res,
                        attached: true,
                        quarantined: false,
                        commands: Some(commands),
                    } if commands.matches_attached(
                        *domain,
                        *endpoint,
                        *endpoint_generation,
                        owner.generation(),
                    ) =>
                    {
                        (
                            *domain,
                            *endpoint,
                            *endpoint_generation,
                            owner.generation(),
                            *endpoint_res,
                            *domain_res,
                            commands.attach.command_identity(),
                        )
                    }
                    _ => return Err(Error::Busy),
                };
                let (incarnation, sequence) = self
                    .hardware
                    .endpoint_command_context()
                    .ok_or(Error::Unavailable)?;
                if incarnation != attach.backend_incarnation || sequence <= attach.sequence {
                    self.invalidated = true;
                    if let Object::Binding { quarantined, .. } = &mut self.objects[bi] {
                        *quarantined = true;
                    }
                    return Err(Error::HardwareUnknown);
                }
                let command = EndpointRequestV2::new(
                    incarnation,
                    sequence,
                    EndpointOperationV2::Detach,
                    domain,
                    endpoint,
                    endpoint_generation,
                    binding_generation,
                );
                let result = self.hardware.bind(
                    EndpointOperationV2::Detach,
                    domain,
                    endpoint,
                    endpoint_generation,
                    binding_generation,
                );
                let result = classify_hardware_result(command, result);
                let terminal = match &mut self.objects[bi] {
                    Object::Binding {
                        commands: Some(commands),
                        ..
                    } => commands.commit_detach(command, result),
                    _ => false,
                };
                if !terminal {
                    self.invalidated = true;
                    if let Object::Binding { quarantined, .. } = &mut self.objects[bi] {
                        *quarantined = true;
                    }
                    return Err(Error::HardwareUnknown);
                }
                if let Object::Binding { attached, .. } = &mut self.objects[bi] {
                    *attached = false;
                }
                for object in &mut self.objects {
                    if object.owner().cap.res_id == endpoint_res {
                        if let Object::Endpoint { binding, .. } = object {
                            *binding = None;
                        }
                    }
                    if object.owner().cap.res_id == domain_res {
                        if let Object::Domain(d) = object {
                            d.bindings = d.bindings.checked_sub(1).expect("bound domain count");
                        }
                    }
                }
                let mut reply = self.base_reply();
                reply.kind = wire::KIND_BINDING;
                reply.endpoint = endpoint;
                reply.hardware_domain = domain.domain_id();
                reply.binding_generation = binding_generation.get();
                Ok(reply)
            }
            wire::RELEASE => {
                let index = self.index(pid, request.first, &guard)?;
                #[cfg(all(target_arch = "aarch64", not(test)))]
                if let Object::Endpoint {
                    projection: Some(projection),
                    ..
                } = &self.objects[index]
                {
                    if !projection.known_terminal() {
                        return Err(Error::Busy);
                    }
                }
                let busy = match &self.objects[index] {
                    Object::Root(_) => self
                        .objects
                        .iter()
                        .enumerate()
                        .any(|(i, o)| i != root_index && o.owner().authority.meta.owner == pid),
                    Object::Endpoint {
                        binding,
                        quarantined,
                        ..
                    } => binding.is_some() || *quarantined,
                    Object::Domain(d) => d.bindings != 0 || d.quarantined,
                    Object::Binding {
                        attached,
                        quarantined,
                        commands,
                        ..
                    } => {
                        *attached
                            || *quarantined
                            || !commands
                                .as_ref()
                                .is_some_and(|commands| commands.detach.is_some())
                    }
                    Object::Mapping {
                        identity,
                        commands,
                        mapped,
                        quarantined,
                        ..
                    } => *mapped || *quarantined || commands.retired_identity(*identity).is_none(),
                };
                if busy {
                    return Err(Error::Busy);
                }
                #[cfg(all(target_arch = "aarch64", not(test)))]
                if let Object::Endpoint { projection, .. } = &mut self.objects[index] {
                    drop(projection.take()); // known terminal before actual BAR restore.
                }
                if let Object::Endpoint {
                    owner,
                    index: endpoint_index,
                    cpu_active: true,
                    ..
                } = &self.objects[index]
                {
                    if let Err(error) = self.hardware.close_cpu(
                        self.endpoints[*endpoint_index].endpoint,
                        owner.cap.res_id,
                        owner.generation().get(),
                    ) {
                        // Pre-effect consumer exclusion is reversible. It
                        // leaves the endpoint/publication and lane unchanged.
                        if error == Error::Busy {
                            return Err(error);
                        }
                        self.invalidated = true;
                        if let Object::Endpoint { quarantined, .. } = &mut self.objects[index] {
                            *quarantined = true;
                        }
                        return Err(error);
                    }
                    if let Object::Endpoint { cpu_active, .. } = &mut self.objects[index] {
                        *cpu_active = false;
                    }
                }
                let kind = self.objects[index].kind();
                let owner = self.objects[index].owner_mut();
                guard
                    .retire_exact(
                        owner.publication.as_mut().ok_or(Error::Permission)?,
                        &mut owner.pin,
                    )
                    .map_err(|_| Error::Busy)?;
                drop(self.objects.swap_remove(index));
                let mut reply = self.base_reply();
                reply.kind = kind;
                Ok(reply)
            }
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
mod live {
    use super::*;
    use crate::iommu::arch::aarch64::virtio::{Transport, prepare_runtime};
    use crate::proc::unpublished_generation::{
        UnpublishedGenerationIdentityV1,
        current_execution_generation_record_observation_for_pid_exact,
    };
    static BOOTSTRAP: spin::Once<UnpublishedGenerationIdentityV1> = spin::Once::new();
    pub(super) static RUNTIME: crate::sync::Mutex<Option<Runtime<Transport>>> =
        crate::sync::Mutex::new(None);

    impl Hardware for Transport {
        fn normal_single_mapping_fence(
            &mut self,
            mapping: IommuMappingIdentityV2,
        ) -> Result<(), abi::iommu::IommuError> {
            self.normal_single_mapping_fence(mapping)
        }
        fn activation_retired_fence(
            &mut self,
            bindings: usize,
        ) -> Result<abi::proof::Digest256, abi::iommu::IommuError> {
            self.activation_retired_fence(bindings)
        }

        fn domain_bounds(&self) -> (u32, u32) {
            self.domain_bounds()
        }
        fn endpoint_command_context(&self) -> Option<(NonZeroU64, NonZeroU64)> {
            self.endpoint_command_context()
        }
        fn bind(
            &mut self,
            op: EndpointOperationV2,
            domain: IommuDomainIdentityV2,
            endpoint: u32,
            endpoint_generation: NonZeroU64,
            binding_generation: NonZeroU64,
        ) -> IommuCommandResultV2 {
            self.bind_endpoint(
                op,
                domain,
                endpoint,
                endpoint_generation,
                binding_generation,
            )
        }
        fn open_cpu(&mut self, endpoint: u32, resource: u32, generation: u64) -> Result<(), Error> {
            crate::arch::aarch64::pci::open_endpoint_cpu(endpoint, resource, generation).map_err(
                |e| {
                    if e == crate::arch::aarch64::pci::ControllerError::RestoreUnknown {
                        Error::HardwareUnknown
                    } else {
                        Error::HardwareRejected
                    }
                },
            )
        }
        fn close_cpu(
            &mut self,
            endpoint: u32,
            resource: u32,
            generation: u64,
        ) -> Result<(), Error> {
            crate::arch::aarch64::pci::close_endpoint_cpu(endpoint, resource, generation).map_err(
                |error| match error {
                    crate::arch::aarch64::pci::ControllerError::ConsumerBusy => Error::Busy,
                    _ => Error::HardwareUnknown,
                },
            )
        }
        fn mapping(
            &mut self,
            operation: IommuCommandOperationV2,
            mapping: IommuMappingIdentityV2,
        ) -> IommuCommandResultV2 {
            self.submit_mapping(operation, mapping)
        }
        fn pci_config(
            &mut self,
            endpoint: u32,
            resource: u32,
            generation: u64,
            offset: u16,
        ) -> Result<u32, Error> {
            crate::arch::aarch64::pci::read_endpoint_pci_config_v2(
                endpoint, resource, generation, offset,
            )
            .map_err(|error| {
                if error == crate::arch::aarch64::pci::ControllerError::RestoreUnknown {
                    Error::HardwareUnknown
                } else {
                    Error::HardwareRejected
                }
            })
        }
    }
    pub(crate) fn initialize() -> Result<usize, Error> {
        let (transport, inventory) = prepare_runtime().map_err(|_| Error::Unavailable)?;
        let mut endpoints = Vec::new();
        endpoints
            .try_reserve_exact(inventory.len())
            .map_err(|_| Error::Capacity)?;
        for e in inventory {
            endpoints.push(EndpointInfo {
                endpoint: e.endpoint,
                vendor: e.header.vendor_id,
                device_id: e.header.device_id,
                bus: e.header.bus,
                device: e.header.device,
                function: e.header.function,
                reserved: e.reserved,
            });
        }
        let runtime = Runtime::new(transport, endpoints)?;
        let count = runtime.endpoint_count();
        let mut slot = RUNTIME.lock();
        if slot.is_some() {
            return Err(Error::Busy);
        }
        *slot = Some(runtime);
        Ok(count)
    }
    pub(crate) fn activation_mapping_v2(
        pid: u32,
        request: abi::iommu_activation::MappingRequest,
        pages: &[Capability],
        publish: impl FnOnce(&abi::iommu_activation::MappingReply) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical() || !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        let attempt = super::activation_attempts::start(pid, request, pages)?;
        let mut capture = super::activation_attempts::Capture::default();
        let result = (|| {
            let namespace = crate::namespace::binding_or_unbound(pid).pid;
            let guard = if request.operation == abi::iommu_activation::MAP {
                IommuCapControlV2::capture_owned_run(
                    pid,
                    namespace,
                    request.root,
                    request.binding,
                    pages,
                )
            } else {
                IommuCapControlV2::capture(
                    pid,
                    namespace,
                    &[request.root, request.binding, request.mapping],
                )
            };
            let Some(guard) = guard else {
                capture.root_binding_authenticated =
                    IommuCapControlV2::capture(pid, namespace, &[request.root, request.binding])
                        .is_some();
                if request.operation == abi::iommu_activation::MAP {
                    capture.exact_frame_tokens = IommuCapControlV2::owned_run_tokens_authenticate(
                        pid,
                        namespace,
                        request.root,
                        request.binding,
                        pages,
                    );
                }
                return Err(Error::Permission);
            };
            capture.proposal_authenticated = true;
            let mut runtime = RUNTIME.lock();
            if !caller_is_current(pid) {
                return Err(Error::Permission);
            }
            runtime
                .as_mut()
                .ok_or(Error::Unavailable)?
                .activation_mapping_v2(pid, request, pages, guard, publish)
        })();
        super::activation_attempts::finish(attempt, result, capture)
    }

    pub(crate) fn activation_prepare_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        publish: impl FnOnce(&abi::iommu_activation::Reply) -> bool,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .activation_prepare_v2(pid, request, guard, publish)
    }
    pub(crate) fn normal_dma_audit_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        publish: impl FnOnce(&abi::iommu_activation::NormalDmaAudit) -> bool,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        RUNTIME
            .lock()
            .as_ref()
            .ok_or(Error::Unavailable)?
            .normal_dma_audit(pid, request, &guard, publish)
    }
    pub(crate) fn activation_commit_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        publish: impl FnOnce(&abi::iommu_activation::CommitReceipt) -> bool,
    ) -> Result<(), Error> {
        let result = if !caller_is_current(pid) {
            Err(Error::Permission)
        } else {
            let mut runtime = RUNTIME.lock();
            match runtime.as_mut() {
                Some(runtime) => {
                    runtime.activation_commit_v2(pid, request, &guard, &address, publish)
                }
                None => Err(Error::Unavailable),
            }
        };
        drop(guard);
        drop(address);
        result
    }
    pub(crate) fn activation_retire_committed_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        publish: impl FnOnce(&abi::iommu_activation::RetirementReceipt) -> bool,
    ) -> Result<(), Error> {
        let result = if !caller_is_current(pid) {
            Err(Error::Permission)
        } else {
            let mut runtime = RUNTIME.lock();
            match runtime.as_mut() {
                Some(runtime) => {
                    runtime.activation_retire_committed_v2(pid, request, &guard, &address, publish)
                }
                None => Err(Error::Unavailable),
            }
        };
        drop(guard);
        drop(address);
        result
    }
    pub(crate) fn activation_rejections_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        publish: impl FnOnce(&abi::iommu_activation::RejectionAudit) -> bool,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        RUNTIME
            .lock()
            .as_ref()
            .ok_or(Error::Unavailable)?
            .activation_rejections_v2(pid, request, &guard, publish)
    }
    pub(crate) fn activation_evidence_v2(
        pid: u32,
        request: abi::iommu_activation::Request,
        guard: IommuCapControlV2,
        publish: impl FnOnce(&abi::iommu_activation::Evidence) -> bool,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        RUNTIME
            .lock()
            .as_ref()
            .ok_or(Error::Unavailable)?
            .activation_evidence_v2(pid, request, &guard, publish)
    }
    pub(crate) fn register_bootstrap(
        receipt: &crate::proc::AarchInitialGenerationPairInstalledReceiptV1,
        boot_pid: u32,
    ) -> Result<(), Error> {
        let identities = receipt.identities();
        let identity = identities
            .iter()
            .find(|i| i.full_pid() == boot_pid)
            .copied()
            .ok_or(Error::Permission)?;
        let peer = identities
            .iter()
            .find(|i| i.full_pid() != boot_pid)
            .ok_or(Error::Permission)?;
        if !receipt.revalidate_initial_dispatch_exact(boot_pid, peer.full_pid()) {
            return Err(Error::Permission);
        }
        (*BOOTSTRAP.call_once(|| identity) == identity)
            .then_some(())
            .ok_or(Error::Permission)
    }
    pub(super) fn caller_is_current(pid: u32) -> bool {
        BOOTSTRAP.get().is_some_and(|expected| {
            expected.full_pid() == pid
                && current_execution_generation_record_observation_for_pid_exact(pid)
                    .and_then(|o| o.identity_for_pid_exact(pid))
                    == Some(*expected)
        })
    }
    fn owner_matches_batch(
        owner: &ResourceOwner,
        pid: u32,
        cap: Capability,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> bool {
        owner.cap == cap
            && owner.authority.meta.owner == pid
            && caps.authority_for(cap) == Some(owner.authority)
            && owner
                .pin
                .matches_authority_exact(ResId::new(cap.res_id), owner.authority)
    }

    pub(crate) fn project_mmio_v1(
        pid: u32,
        request: abi::endpoint_mmio::ProjectRequest,
        address: &crate::memory::arch::aarch64::ExactPageTableMutationAuthorityV1,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) || !caps.revalidate_all() {
            return Err(Error::Permission);
        }
        let mut slot = RUNTIME.lock();
        let runtime = slot
            .as_mut()
            .filter(|r| !r.invalidated)
            .ok_or(Error::Unavailable)?;
        if runtime.probe.is_some() {
            return Err(Error::Busy);
        }
        if !runtime.objects.iter().any(|o| {
            matches!(o, Object::Root(owner)
            if owner_matches_batch(owner, pid, request.iommu_root, caps))
        }) {
            return Err(Error::Permission);
        }
        let index = runtime
            .objects
            .iter()
            .position(|o| {
                matches!(o,
            Object::Endpoint { owner, cpu_active: true, quarantined: false, .. }
            if owner_matches_batch(owner, pid, request.endpoint, caps))
            })
            .ok_or(Error::Permission)?;
        let (endpoint, authority) = match &mut runtime.objects[index] {
            Object::Endpoint {
                owner,
                index,
                projection,
                ..
            } => {
                if projection.as_ref().is_some_and(|p| !p.known_terminal()) {
                    return Err(Error::Busy);
                }
                drop(projection.take());
                (runtime.endpoints[*index].endpoint, owner.authority)
            }
            _ => return Err(Error::Permission),
        };
        let range = crate::arch::aarch64::pci::retain_endpoint_bar_pages_v1(
            endpoint,
            request.endpoint.res_id,
            authority,
            request.bar_index as u8,
            request.bar_offset,
            request.byte_len,
        )
        .map_err(|_| Error::Invalid)?;
        let projection = crate::memory::arch::aarch64::project_endpoint_mmio_authorized_v1(
            request.target_va,
            request.permissions,
            range,
            address,
            caps,
        )
        .map_err(|_| Error::Busy)?;
        if let Object::Endpoint {
            projection: output, ..
        } = &mut runtime.objects[index]
        {
            *output = Some(projection);
        } else {
            unreachable!("exact endpoint stays resident under Runtime custody");
        }
        Ok(())
    }

    pub(crate) fn unproject_mmio_v1(
        pid: u32,
        request: abi::endpoint_mmio::UnprojectRequest,
        address: &crate::memory::arch::aarch64::ExactPageTableMutationAuthorityV1,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
        observation: &mut abi::endpoint_mmio_failure::Record,
    ) -> Result<(), Error> {
        use abi::endpoint_mmio_failure::Site;
        observation.site = Site::IommuCaller;
        if !caller_is_current(pid) || !caps.revalidate_all() {
            return Err(Error::Permission);
        }
        observation.site = Site::IommuRuntime;
        let mut slot = RUNTIME.lock();
        let runtime = slot
            .as_mut()
            .filter(|r| !r.invalidated)
            .ok_or(Error::Unavailable)?;
        observation.site = Site::IommuProbe;
        if runtime.probe.is_some() {
            return Err(Error::Busy);
        }
        observation.site = Site::IommuRoot;
        if !runtime.objects.iter().any(|o| {
            matches!(o, Object::Root(owner)
            if owner_matches_batch(owner, pid, request.iommu_root, caps))
        }) {
            return Err(Error::Permission);
        }
        observation.site = Site::IommuProjection;
        let projection = runtime
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint {
                    owner,
                    projection: Some(p),
                    ..
                } if owner_matches_batch(owner, pid, request.endpoint, caps)
                    && p.identity().generation == request.generation =>
                {
                    Some(p)
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        crate::memory::arch::aarch64::unproject_endpoint_mmio_authorized_v1(
            projection,
            address,
            caps,
            observation,
        )
        .map_err(|_| Error::Busy)
    }

    pub(crate) fn query_mmio_target_v1(
        pid: u32,
        request: abi::endpoint_mmio::QueryTargetRequest,
        address: &crate::memory::arch::aarch64::EndpointMmioPairMutationBorrowV1<'_>,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> Result<abi::endpoint_mmio::Descriptor, Error> {
        if !request.canonical()
            || !caller_is_current(pid)
            || !address.revalidate()
            || !caps.revalidate_all()
            || ResId::new(request.target_root.res_id).ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || ResId::new(request.target_root.res_id).payload() != address.pid()
            || !caps
                .authority_for(request.target_root)
                .is_some_and(|a| a.meta.owner == address.pid())
        {
            return Err(Error::Permission);
        }
        let slot = RUNTIME.lock();
        let runtime = slot
            .as_ref()
            .filter(|r| !r.invalidated)
            .ok_or(Error::Unavailable)?;
        if runtime.probe.is_some() {
            return Err(Error::Busy);
        }
        if !runtime.objects.iter().any(|o| {
            matches!(o, Object::Root(owner)
                if owner_matches_batch(owner, pid, request.iommu_root, caps))
        }) {
            return Err(Error::Permission);
        }
        runtime
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint {
                    owner,
                    index,
                    projection: Some(p),
                    cpu_active: true,
                    quarantined: false,
                    ..
                } if owner_matches_batch(owner, pid, request.endpoint, caps) => p
                    .complete_descriptor_for_target(
                        address.target(),
                        request.endpoint.res_id,
                        runtime.endpoints[*index].endpoint,
                        request.virtual_start,
                    ),
                _ => None,
            })
            .ok_or(Error::Permission)
    }

    pub(crate) fn query_mmio_self_v1(
        pid: u32,
        generation: u64,
    ) -> Result<abi::endpoint_mmio::Descriptor, Error> {
        query_mmio_self_selected_v1(
            pid,
            crate::memory::endpoint_mmio_core::SelfQuerySelectorV1::Generation(generation),
        )
    }

    pub(crate) fn query_mmio_self_window_v1(
        pid: u32,
        virtual_start: u64,
    ) -> Result<abi::endpoint_mmio::Descriptor, Error> {
        if !abi::endpoint_mmio::canonical_self_window_selector(virtual_start) {
            return Err(Error::Invalid);
        }
        query_mmio_self_selected_v1(
            pid,
            crate::memory::endpoint_mmio_core::SelfQuerySelectorV1::Window(virtual_start),
        )
    }

    fn query_mmio_self_selected_v1(
        pid: u32,
        selector: crate::memory::endpoint_mmio_core::SelfQuerySelectorV1,
    ) -> Result<abi::endpoint_mmio::Descriptor, Error> {
        let proc =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(Error::Permission)?;
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                .ok_or(Error::Permission)?;
        // This read-only API observes the current receiver's own already
        // authorized projection. Controller ownership remains mandatory for
        // every mutation and foreign query, not for this local observation.
        let target = crate::memory::endpoint_mmio_core::EndpointMmioTargetV1::current_observation(
            crate::proc::current_pid(),
            pid,
            proc.root,
            proc.address_revision,
            root,
            incarnation,
        )
        .ok_or(Error::Permission)?;
        let slot = RUNTIME.lock();
        let runtime = slot
            .as_ref()
            .filter(|r| !r.invalidated)
            .ok_or(Error::Unavailable)?;
        let descriptor = runtime
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint {
                    index,
                    projection: Some(p),
                    ..
                } if !p.known_terminal()
                    && p.identity().target == target
                    && selector.matches(p.identity()) =>
                {
                    p.complete_descriptor_for_target(
                        p.identity().target,
                        p.identity().endpoint_resource,
                        runtime.endpoints[*index].endpoint,
                        p.identity().virtual_start,
                    )
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        Ok(descriptor)
    }
    pub(crate) fn read_pci_config_v2(
        pid: u32,
        request: wire::Request,
    ) -> Result<wire::PciConfigReadV2, Error> {
        if !request.canonical() || request.operation != wire::READ_PCI_CONFIG {
            return Err(Error::Invalid);
        }
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        let ns = crate::namespace::binding_or_unbound(pid).pid;
        let guard = IommuCapControlV2::capture(pid, ns, &[request.root, request.first])
            .ok_or(Error::Permission)?;
        let mut slot = RUNTIME.lock();
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        slot.as_mut()
            .ok_or(Error::Unavailable)?
            .pci_config_read(pid, request, guard)
    }

    pub(crate) fn control(pid: u32, request: wire::Request) -> Result<wire::Reply, Error> {
        if !request.canonical() {
            return Err(Error::Invalid);
        }
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        let ns = crate::namespace::binding_or_unbound(pid).pid;
        let inputs: Vec<_> = [request.root, request.first, request.second]
            .into_iter()
            .filter(|c| *c != Capability::default())
            .collect();
        let guard = IommuCapControlV2::capture(pid, ns, &inputs).ok_or(Error::Permission)?;
        let mut runtime = RUNTIME.lock();
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        runtime
            .as_mut()
            .ok_or(Error::Unavailable)?
            .execute(pid, request, guard)
    }

    pub(crate) fn binding_delegation_v2(
        pid: u32,
        request: wire::BindingDelegationRequestV2,
        guard: IommuBindingDelegationCapControlV2,
        address: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) -> Result<(), Error> {
        if !caller_is_current(pid) || !guard.request_matches(pid, request) {
            return Err(Error::Permission);
        }
        let mut slot = RUNTIME.lock();
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        slot.as_mut()
            .ok_or(Error::Unavailable)?
            .binding_delegation(pid, request, guard, address)
    }

    pub(crate) fn map_owned_run(
        pid: u32,
        request: wire::MapRunRequestV2,
        pages: &[Capability],
    ) -> Result<wire::MapRunReplyV2, Error> {
        if !request.canonical() || request.page_count as usize != pages.len() {
            return Err(Error::Invalid);
        }
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        let ns = crate::namespace::binding_or_unbound(pid).pid;
        let guard =
            IommuCapControlV2::capture_owned_run(pid, ns, request.root, request.binding, pages)
                .ok_or(Error::Permission)?;
        let mut runtime = RUNTIME.lock();
        if !caller_is_current(pid) {
            return Err(Error::Permission);
        }
        runtime.as_mut().ok_or(Error::Unavailable)?.map_owned_pages(
            pid,
            request.root,
            request.binding,
            pages,
            guard,
        )
    }

    pub(crate) fn capture_dma_binding_v2(
        pid: u32,
        binding: Capability,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
        address: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) -> Result<DmaBindingCustodyV2, Error> {
        RUNTIME
            .lock()
            .as_ref()
            .ok_or(Error::Unavailable)?
            .capture_dma_binding(pid, binding, caps, Some(address))
    }

    pub(crate) fn binding_enforcement_mode_v2(
        binding: &DmaBindingCustodyV2,
    ) -> crate::iommu::backend::IommuEnforcementModeV1 {
        RUNTIME.lock().as_ref().map_or(
            crate::iommu::backend::IommuEnforcementModeV1::Disabled,
            |r| r.binding_enforcement_mode(binding),
        )
    }
    pub(crate) fn dma_map_v2(
        binding: &DmaBindingCustodyV2,
        mapping: IommuMappingIdentityV2,
    ) -> IommuCommandResultV2 {
        let mut runtime = RUNTIME.lock();
        let Some(runtime) = runtime.as_mut() else {
            return IommuCommandResultV2::rejected_before_request(
                abi::iommu::IommuError::BackendUnavailable,
            );
        };
        if let Err(error) = runtime
            .binding_enforcement_mode(binding)
            .require_hardware_enforced()
        {
            return IommuCommandResultV2::rejected_before_request(error);
        }
        runtime.dma_mapping(binding, IommuCommandOperationV2::Map, mapping)
    }

    pub(crate) fn dma_unmap_v2(command: &DmaBoundUnmapCommandV2) -> IommuCommandResultV2 {
        let mut runtime = RUNTIME.lock();
        let Some(runtime) = runtime.as_mut() else {
            return IommuCommandResultV2::rejected_before_request(
                abi::iommu::IommuError::BackendUnavailable,
            );
        };
        runtime.dma_mapping(
            &command.binding,
            IommuCommandOperationV2::Unmap,
            command.mapping,
        )
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use live::{
    activation_commit_v2, activation_evidence_v2, activation_mapping_v2, activation_prepare_v2,
    activation_rejections_v2, activation_retire_committed_v2, binding_delegation_v2,
    binding_enforcement_mode_v2, capture_dma_binding_v2, control, dma_map_v2, dma_unmap_v2,
    initialize, map_owned_run, normal_dma_audit_v2, project_mmio_v1, query_mmio_self_v1,
    query_mmio_self_window_v1, query_mmio_target_v1, read_pci_config_v2, register_bootstrap,
    unproject_mmio_v1,
};
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(in crate::iommu) use normal_dma::published as normal_dma_published;
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use normal_dma::retired as normal_dma_retired;

#[cfg(not(all(target_arch = "aarch64", not(test))))]
pub(crate) fn capture_dma_binding_v2(
    _pid: u32,
    _binding: Capability,
    _caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<DmaBindingCustodyV2, Error> {
    // This architecture has no retained authenticated binding runtime yet.
    Err(Error::Unavailable)
}

#[cfg(not(all(target_arch = "aarch64", not(test))))]
pub(crate) fn dma_map_v2(
    _binding: &DmaBindingCustodyV2,
    _mapping: IommuMappingIdentityV2,
) -> IommuCommandResultV2 {
    IommuCommandResultV2::rejected_before_request(
        abi::iommu::IommuError::HardwareEnforcementRequired,
    )
}

#[cfg(not(all(target_arch = "aarch64", not(test))))]
pub(crate) fn dma_unmap_v2(_command: &DmaBoundUnmapCommandV2) -> IommuCommandResultV2 {
    IommuCommandResultV2::rejected_before_request(abi::iommu::IommuError::BackendUnavailable)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use abi::namespace::NamespaceId;

    fn endpoint_request(operation: EndpointOperationV2, sequence: u64) -> EndpointRequestV2 {
        EndpointRequestV2::new(
            NonZeroU64::MIN,
            NonZeroU64::new(sequence).unwrap(),
            operation,
            IommuDomainIdentityV2::for_test(7, 13),
            24,
            NonZeroU64::new(17).unwrap(),
            NonZeroU64::new(19).unwrap(),
        )
    }

    #[test]
    fn exact_binding_ack_is_retained_through_one_detach() {
        let attach = endpoint_request(EndpointOperationV2::Attach, 3);
        let mut receipts = BindingCommandReceiptsV2::committed_attach(
            attach,
            IommuCommandResultV2::committed(attach.command_identity()),
        )
        .unwrap();
        assert!(receipts.matches_attached(
            IommuDomainIdentityV2::for_test(7, 13),
            24,
            NonZeroU64::new(17).unwrap(),
            NonZeroU64::new(19).unwrap()
        ));
        let detach = endpoint_request(EndpointOperationV2::Detach, 9);
        assert!(receipts.commit_detach(
            detach,
            IommuCommandResultV2::committed(detach.command_identity())
        ));
        assert_eq!(
            receipts.attach.command_identity(),
            attach.command_identity()
        );
        assert_eq!(
            receipts.detach.unwrap().command_identity(),
            detach.command_identity()
        );
        assert!(!receipts.commit_detach(
            detach,
            IommuCommandResultV2::committed(detach.command_identity())
        ));
        assert!(!receipts.matches_attached(
            IommuDomainIdentityV2::for_test(7, 13),
            24,
            NonZeroU64::new(17).unwrap(),
            NonZeroU64::new(19).unwrap()
        ));
    }

    #[test]
    fn mismatched_endpoint_ack_becomes_unknown_and_cannot_mint_a_receipt() {
        let request = endpoint_request(EndpointOperationV2::Attach, 3);
        for mutation in 0..4 {
            let mut result = IommuCommandResultV2::committed(request.command_identity());
            match mutation {
                0 => result.identity = None,
                1 => {
                    result.identity.as_mut().unwrap().backend_incarnation =
                        NonZeroU64::new(2).unwrap()
                }
                2 => result.identity.as_mut().unwrap().sequence = NonZeroU64::new(4).unwrap(),
                _ => {
                    result.identity.as_mut().unwrap().request_digest = abi::proof::Digest256::zero()
                }
            }
            assert!(BindingCommandReceiptsV2::committed_attach(request, result).is_none());
            let classified = classify_hardware_result(request, result);
            assert!(matches!(
                classified.effect,
                IommuCommandEffectV2::OutcomeUnknown(_)
            ));
            assert!(matches!(
                classified.activation_health,
                IommuActivationHealthV2::Invalidated(_)
            ));
        }
        let rejected =
            IommuCommandResultV2::rejected_before_request(abi::iommu::IommuError::JournalFull);
        assert_eq!(classify_hardware_result(request, rejected), rejected);
        assert!(BindingCommandReceiptsV2::committed_attach(request, rejected).is_none());
    }

    #[test]
    fn uncertain_detach_keeps_the_attach_receipt_and_no_retirement_terminal() {
        let attach = endpoint_request(EndpointOperationV2::Attach, 3);
        let detach = endpoint_request(EndpointOperationV2::Detach, 9);
        for mutation in 0..5 {
            let mut receipts = BindingCommandReceiptsV2::committed_attach(
                attach,
                IommuCommandResultV2::committed(attach.command_identity()),
            )
            .unwrap();
            let mut result = IommuCommandResultV2::committed(detach.command_identity());
            match mutation {
                0 => result.identity = None,
                1 => {
                    result.identity.as_mut().unwrap().backend_incarnation =
                        NonZeroU64::new(2).unwrap()
                }
                2 => result.identity.as_mut().unwrap().sequence = NonZeroU64::new(10).unwrap(),
                3 => {
                    result.identity.as_mut().unwrap().request_digest = abi::proof::Digest256::zero()
                }
                _ => {
                    result = IommuCommandResultV2::rejected_before_request(
                        abi::iommu::IommuError::JournalFull,
                    )
                }
            }
            assert!(!receipts.commit_detach(detach, classify_hardware_result(detach, result)));
            assert_eq!(
                receipts.attach.command_identity(),
                attach.command_identity()
            );
            assert!(receipts.detach.is_none());
        }
    }

    #[test]
    fn wrong_binding_generation_domain_operation_or_incarnation_cannot_retire_receipt() {
        let attach = endpoint_request(EndpointOperationV2::Attach, 3);
        let mut receipts = BindingCommandReceiptsV2::committed_attach(
            attach,
            IommuCommandResultV2::committed(attach.command_identity()),
        )
        .unwrap();
        let request = |inc, seq, op, domain, ep, eg, bg| {
            EndpointRequestV2::new(
                NonZeroU64::new(inc).unwrap(),
                NonZeroU64::new(seq).unwrap(),
                op,
                domain,
                ep,
                NonZeroU64::new(eg).unwrap(),
                NonZeroU64::new(bg).unwrap(),
            )
        };
        let domain = IommuDomainIdentityV2::for_test(7, 13);
        for command in [
            request(1, 9, EndpointOperationV2::Attach, domain, 24, 17, 19),
            request(2, 9, EndpointOperationV2::Detach, domain, 24, 17, 19),
            request(1, 3, EndpointOperationV2::Detach, domain, 24, 17, 19),
            request(
                1,
                9,
                EndpointOperationV2::Detach,
                IommuDomainIdentityV2::for_test(7, 14),
                24,
                17,
                19,
            ),
            request(1, 9, EndpointOperationV2::Detach, domain, 25, 17, 19),
            request(1, 9, EndpointOperationV2::Detach, domain, 24, 18, 19),
            request(1, 9, EndpointOperationV2::Detach, domain, 24, 17, 20),
        ] {
            assert!(!receipts.commit_detach(
                command,
                IommuCommandResultV2::committed(command.command_identity())
            ));
            assert!(receipts.detach.is_none());
        }
        let detach = endpoint_request(EndpointOperationV2::Detach, 9);
        assert!(
            BindingCommandReceiptsV2::committed_attach(
                detach,
                IommuCommandResultV2::committed(detach.command_identity())
            )
            .is_none()
        );
    }

    #[derive(Default)]
    struct Device {
        calls: Vec<(EndpointOperationV2, u32, u32)>,
        mapping_calls: Vec<(IommuCommandOperationV2, IommuMappingIdentityV2)>,
        unknown_next: bool,
        missing_identity: bool,
        ack_mutation: u8,
        close_busy: bool,
        close_effects: usize,
        config_reads: usize,
        config_unknown: bool,
    }

    impl Hardware for Device {
        fn endpoint_command_context(&self) -> Option<(NonZeroU64, NonZeroU64)> {
            Some((
                NonZeroU64::MIN,
                NonZeroU64::new((self.calls.len() + self.mapping_calls.len() + 1) as u64)?,
            ))
        }
        fn pci_config(&mut self, _: u32, _: u32, _: u64, _: u16) -> Result<u32, Error> {
            self.config_reads += 1;
            if self.config_unknown {
                return Err(Error::HardwareUnknown);
            }
            Ok(0xa5a5a5a5)
        }
        fn domain_bounds(&self) -> (u32, u32) {
            (7, 100)
        }
        fn bind(
            &mut self,
            op: EndpointOperationV2,
            domain: IommuDomainIdentityV2,
            ep: u32,
            eg: NonZeroU64,
            bg: NonZeroU64,
        ) -> IommuCommandResultV2 {
            self.calls.push((op, domain.domain_id(), ep));
            let request = EndpointRequestV2::new(
                NonZeroU64::MIN,
                NonZeroU64::new((self.calls.len() + self.mapping_calls.len()) as u64).unwrap(),
                op,
                domain,
                ep,
                eg,
                bg,
            );
            if self.missing_identity {
                self.missing_identity = false;
                IommuCommandResultV2 {
                    identity: None,
                    effect: IommuCommandEffectV2::Committed,
                    activation_health: IommuActivationHealthV2::Healthy,
                }
            } else if self.unknown_next {
                self.unknown_next = false;
                IommuCommandResultV2::unknown(
                    request.command_identity(),
                    abi::iommu::IommuError::TransportInvalidated,
                    crate::iommu::backend::IommuActivationInvalidationV2::CommandOutcomeUnknown,
                )
            } else {
                let mut result = IommuCommandResultV2::committed(request.command_identity());
                if self.ack_mutation != 0 {
                    let identity = result.identity.as_mut().unwrap();
                    match self.ack_mutation {
                        1 => identity.backend_incarnation = NonZeroU64::new(2).unwrap(),
                        2 => {
                            identity.sequence =
                                NonZeroU64::new(identity.sequence.get() + 1).unwrap()
                        }
                        3 => identity.request_digest = abi::proof::Digest256::zero(),
                        _ => unreachable!("finite ACK mutation corpus"),
                    }
                    self.ack_mutation = 0;
                }
                result
            }
        }
        fn open_cpu(
            &mut self,
            _endpoint: u32,
            _resource: u32,
            _generation: u64,
        ) -> Result<(), Error> {
            Ok(())
        }
        fn close_cpu(
            &mut self,
            _endpoint: u32,
            _resource: u32,
            _generation: u64,
        ) -> Result<(), Error> {
            if self.close_busy {
                return Err(Error::Busy);
            }
            self.close_effects += 1;
            Ok(())
        }
        fn mapping(
            &mut self,
            operation: IommuCommandOperationV2,
            mapping: IommuMappingIdentityV2,
        ) -> IommuCommandResultV2 {
            self.mapping_calls.push((operation, mapping));
            let request = super::super::backend::IommuCommandRequestV2::new(
                NonZeroU64::MIN,
                NonZeroU64::new((self.calls.len() + self.mapping_calls.len()) as u64).unwrap(),
                operation,
                mapping,
            );
            if self.missing_identity {
                self.missing_identity = false;
                IommuCommandResultV2 {
                    identity: None,
                    effect: IommuCommandEffectV2::Committed,
                    activation_health: IommuActivationHealthV2::Healthy,
                }
            } else if self.unknown_next {
                self.unknown_next = false;
                IommuCommandResultV2::unknown(
                    request.identity,
                    abi::iommu::IommuError::TransportInvalidated,
                    super::super::backend::IommuActivationInvalidationV2::CommandOutcomeUnknown,
                )
            } else {
                let mut result = IommuCommandResultV2::committed(request.identity);
                if self.ack_mutation != 0 {
                    let identity = result.identity.as_mut().unwrap();
                    match self.ack_mutation {
                        1 => identity.backend_incarnation = NonZeroU64::new(2).unwrap(),
                        2 => {
                            identity.sequence =
                                NonZeroU64::new(identity.sequence.get() + 1).unwrap()
                        }
                        3 => identity.request_digest = abi::proof::Digest256::zero(),
                        _ => unreachable!("finite mapping ACK corpus"),
                    }
                    self.ack_mutation = 0;
                }
                result
            }
        }
    }

    fn runtime() -> Runtime<Device> {
        Runtime::new(
            Device::default(),
            alloc::vec![EndpointInfo {
                endpoint: 24,
                vendor: 0x1af4,
                device_id: 0x1052,
                bus: 0,
                device: 3,
                function: 0,
                reserved: heapless::Vec::new()
            }],
        )
        .unwrap()
    }

    fn step(
        r: &mut Runtime<Device>,
        pid: u32,
        ns: NamespaceId,
        request: wire::Request,
    ) -> Result<wire::Reply, Error> {
        let caps: Vec<_> = [request.root, request.first, request.second]
            .into_iter()
            .filter(|c| *c != Capability::default())
            .collect();
        let guard = IommuCapControlV2::capture(pid, ns, &caps).ok_or(Error::Permission)?;
        r.execute(pid, request, guard)
    }

    fn config_step(
        runtime: &mut Runtime<Device>,
        pid: u32,
        ns: NamespaceId,
        request: wire::Request,
    ) -> Result<wire::PciConfigReadV2, Error> {
        let guard = IommuCapControlV2::capture(pid, ns, &[request.root, request.first])
            .ok_or(Error::Permission)?;
        runtime.pci_config_read(pid, request, guard)
    }

    fn call(op: u32, root: Capability, first: Capability, second: Capability) -> wire::Request {
        let mut r = wire::Request::new(op);
        r.root = root;
        r.first = first;
        r.second = second;
        r
    }

    fn delegation_guard(
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: wire::BindingDelegationRequestV2,
    ) -> Option<IommuBindingDelegationCapControlV2> {
        use crate::cap::table::{
            ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1,
        };
        let target_pid = ResId::new(request.target_root.res_id).payload();
        let requests = [
            ExactCapabilityMutationRequestV1::scoped(
                target_pid,
                request.target_root,
                crate::cap::Rights::M.bits(),
                target_namespace,
                abi::capability::CapabilityDomain::PID,
            ),
            ExactCapabilityMutationRequestV1::scoped(
                pid,
                request.root,
                wire::RIGHTS,
                namespace,
                abi::capability::CapabilityDomain::PID,
            ),
            ExactCapabilityMutationRequestV1::scoped(
                pid,
                request.binding,
                wire::RIGHTS,
                namespace,
                abi::capability::CapabilityDomain::PID,
            ),
        ];
        IommuBindingDelegationCapControlV2::from_captured(
            ExactCapabilityMutationAuthorityV1::capture(&requests)?,
            pid,
            namespace,
            target_namespace,
            request,
        )
    }

    pub(crate) fn binding_holder_lifecycle<const N: usize>(
        pid: u32,
        namespace: NamespaceId,
        target_pid: u32,
        target_namespace: NamespaceId,
        target_root: Capability,
        address: &crate::execution_address_identity_core::ExecutionAddressIdentityPinV1<'_, N>,
        pages: &[Capability],
        mut replace_publication: impl FnMut(bool, Capability),
    ) {
        use crate::cap::res_table::ResTableError;
        use crate::cap::table::{
            ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1,
        };
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(
            &mut r,
            pid,
            namespace,
            wire::Request::new(wire::ACQUIRE_ROOT),
        )
        .unwrap()
        .capability;
        let endpoint = step(
            &mut r,
            pid,
            namespace,
            call(wire::OPEN_ENDPOINT, root, zero, zero),
        )
        .unwrap()
        .capability;
        let domain = step(
            &mut r,
            pid,
            namespace,
            call(wire::CREATE_DOMAIN, root, zero, zero),
        )
        .unwrap()
        .capability;
        let binding = step(
            &mut r,
            pid,
            namespace,
            call(wire::ATTACH, root, endpoint, domain),
        )
        .unwrap()
        .capability;
        let request = wire::BindingDelegationRequestV2::new(
            wire::DELEGATE_BINDING_V2,
            root,
            binding,
            target_root,
        );
        let before = r.hardware.calls.len();
        let mut forged = request;
        forged.target_root.mac ^= 1;
        assert!(delegation_guard(pid, namespace, target_namespace, forged).is_none());
        assert!(delegation_guard(pid, namespace, NamespaceId::new(0xD673), request).is_none());
        for invalid in [
            wire::BindingDelegationRequestV2 {
                root: domain,
                ..request
            },
            wire::BindingDelegationRequestV2 {
                binding: endpoint,
                ..request
            },
        ] {
            let guard = delegation_guard(pid, namespace, target_namespace, invalid).unwrap();
            assert_eq!(
                r.binding_delegation(pid, invalid, guard, address),
                Err(Error::Permission)
            );
        }
        let other =
            crate::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::<1>::new();
        assert!(other.publish(0, target_pid + 1, 0x5000, 1));
        let wrong_address = other.pin_exact(0, target_pid + 1, 0x5000, 1).unwrap();
        let guard = delegation_guard(pid, namespace, target_namespace, request).unwrap();
        assert_eq!(
            r.binding_delegation(pid, request, guard, &wrong_address),
            Err(Error::Permission)
        );
        assert!(r.delegations.is_empty());

        let guard = delegation_guard(pid, namespace, target_namespace, request).unwrap();
        r.binding_delegation(pid, request, guard, address).unwrap();
        assert_eq!(r.delegations.len(), 1);
        assert_eq!(
            r.hardware.calls.len(),
            before,
            "holder publication has no device effect"
        );
        assert_eq!(RES_TABLE.owner_of(ResId::new(binding.res_id)), Some(pid));
        assert_eq!(
            RES_TABLE.release(ResId::new(target_root.res_id), target_pid),
            Err(ResTableError::DependencyPinned)
        );
        let target_operand = ExactCapabilityMutationRequestV1::scoped(
            target_pid,
            binding,
            wire::RIGHTS,
            target_namespace,
            abi::capability::CapabilityDomain::PID,
        );
        let held = ExactCapabilityMutationAuthorityV1::capture(&[target_operand]).unwrap();
        assert_eq!(held.resource_owner_for(binding), Some(pid));
        assert!(matches!(
            r.capture_dma_binding(target_pid, binding, &held, None),
            Err(Error::Permission)
        ));
        let changed_root =
            crate::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::<1>::new();
        assert!(changed_root.publish(0, target_pid, 0x8000, 2));
        let changed_pin = changed_root.pin_exact(0, target_pid, 0x8000, 2).unwrap();
        assert!(matches!(
            r.capture_dma_binding(target_pid, binding, &held, Some(&changed_pin)),
            Err(Error::Permission)
        ));
        let actual_holder = r
            .capture_dma_binding(target_pid, binding, &held, Some(address))
            .unwrap();
        assert!(actual_holder.authorizes_captured_inputs(target_pid, &held));
        drop(actual_holder);
        drop(held);
        assert_eq!(
            crate::iommu::dma::prepare_bound_inputs_for_test(
                target_pid,
                &pages[1..],
                binding,
                |_, _, _| { panic!("foreign RAM must reject before Runtime holder capture") }
            )
            .err(),
            Some(crate::iommu::dma::DmaError::NotOwned)
        );
        let registration = crate::iommu::dma::prepare_bound_inputs_for_test(
            target_pid,
            &pages[..1],
            binding,
            |owner, cap, inputs| {
                r.capture_dma_binding(owner, cap, inputs, Some(address))
                    .map_err(|_| crate::iommu::dma::DmaError::InvalidPageCapability)
            },
        )
        .unwrap();
        let dma_cap = registration.capability();
        let publication = registration.reserve_capability_publication().unwrap();
        let error = publication.commit_exact_mapping().unwrap_err();
        assert_eq!(
            error,
            crate::iommu::dma::DmaMappingCommitErrorV1::RejectedNoRequestedEffect(
                abi::iommu::IommuError::HardwareEnforcementRequired
            )
        );
        assert_eq!(RES_TABLE.owner_of(ResId::new(dma_cap.res_id)), Some(0));
        assert!(
            IommuCapControlV2::capture(target_pid, target_namespace, &[binding]).is_none(),
            "holder cannot gain controller operations"
        );
        let guard = delegation_guard(pid, namespace, target_namespace, request).unwrap();
        assert_eq!(
            r.binding_delegation(pid, request, guard, address),
            Err(Error::Busy)
        );
        assert_eq!(
            step(
                &mut r,
                pid,
                namespace,
                call(wire::DETACH, root, binding, zero)
            )
            .err(),
            Some(Error::Busy)
        );
        assert_eq!(r.hardware.calls.len(), before);

        let revoke = wire::BindingDelegationRequestV2 {
            operation: wire::REVOKE_BINDING_DELEGATION_V2,
            ..request
        };
        replace_publication(true, binding);
        let held = ExactCapabilityMutationAuthorityV1::capture(&[target_operand]).unwrap();
        assert!(matches!(
            r.capture_dma_binding(target_pid, binding, &held, Some(address)),
            Err(Error::Permission)
        ));
        drop(held);
        let guard = delegation_guard(pid, namespace, target_namespace, revoke).unwrap();
        assert_eq!(
            r.binding_delegation(pid, revoke, guard, address),
            Err(Error::Permission)
        );
        assert_eq!(r.delegations.len(), 1);
        replace_publication(false, binding);

        let held = ExactCapabilityMutationAuthorityV1::capture(&[target_operand]).unwrap();
        let retained = r
            .capture_dma_binding(target_pid, binding, &held, Some(address))
            .unwrap();
        drop(held);
        // A modeled active target row retains the actual delegated Root/binding
        // dependency; no real hardware activation or MAP receipt is inferred.
        crate::iommu::dma::tests::with_pinned_binding_mapping(target_pid, retained, |command| {
            assert_eq!(
                RES_TABLE.release(ResId::new(target_root.res_id), target_pid),
                Err(ResTableError::DependencyPinned)
            );
            let map = command.mapping;
            let before = r.hardware.mapping_calls.len();
            assert_eq!(
                r.dma_mapping(&command.binding, IommuCommandOperationV2::Map, map)
                    .effect,
                IommuCommandEffectV2::Committed
            );
            assert_eq!(
                r.dma_mapping(&command.binding, IommuCommandOperationV2::Unmap, map)
                    .effect,
                IommuCommandEffectV2::Committed
            );
            assert_eq!(
                &r.hardware.mapping_calls[before..],
                &[
                    (IommuCommandOperationV2::Map, map),
                    (IommuCommandOperationV2::Unmap, map)
                ]
            );
            let guard = delegation_guard(pid, namespace, target_namespace, revoke).unwrap();
            assert_eq!(
                r.binding_delegation(pid, revoke, guard, address),
                Err(Error::Busy)
            );
            assert_eq!(r.delegations.len(), 1);
        });
        let guard = delegation_guard(pid, namespace, target_namespace, revoke).unwrap();
        r.binding_delegation(pid, revoke, guard, address).unwrap();
        assert!(r.delegations.is_empty());
        assert!(ExactCapabilityMutationAuthorityV1::capture(&[target_operand]).is_none());
        let guard = delegation_guard(pid, namespace, target_namespace, revoke).unwrap();
        assert_eq!(
            r.binding_delegation(pid, revoke, guard, address),
            Err(Error::Permission)
        );
        assert_eq!(r.hardware.calls.len(), before);
        step(
            &mut r,
            pid,
            namespace,
            call(wire::DETACH, root, binding, zero),
        )
        .unwrap();
        for cap in [binding, domain, endpoint, root] {
            step(&mut r, pid, namespace, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        assert!(r.objects.is_empty());
    }
    pub(crate) fn activation_preparation_retains_real_binding_custody_and_never_enables_dma(
        pid: u32,
        ns: NamespaceId,
        target_pid: u32,
        target_ns: NamespaceId,
    ) {
        use abi::iommu_activation as a;
        let mut r = runtime();
        r.endpoints.push(EndpointInfo {
            endpoint: 32,
            vendor: 0x1af4,
            device_id: 0x1052,
            bus: 0,
            device: 4,
            function: 0,
            reserved: heapless::Vec::new(),
        });
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let mut endpoints = Vec::new();
        let mut domains = Vec::new();
        let mut bindings = Vec::new();
        for index in 0..2 {
            let mut open = call(wire::OPEN_ENDPOINT, root, zero, zero);
            open.index = index;
            let endpoint = step(&mut r, pid, ns, open).unwrap().capability;
            let domain = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero))
                .unwrap()
                .capability;
            let binding = step(&mut r, pid, ns, call(wire::ATTACH, root, endpoint, domain))
                .unwrap()
                .capability;
            endpoints.push(endpoint);
            domains.push(domain);
            bindings.push(binding);
        }
        fn invoke(
            r: &mut Runtime<Device>,
            pid: u32,
            ns: NamespaceId,
            req: a::Request,
            publish: impl FnOnce(&a::Reply) -> bool,
        ) -> Result<(), Error> {
            let guard =
                IommuCapControlV2::capture_activation(pid, ns, &req).ok_or(Error::Permission)?;
            r.activation_prepare_v2(pid, req, guard, publish)
        }
        assert!(r.hardware.activation_retired_fence(2).is_err());
        let commands_before = r.hardware.calls.len();
        fn sole(r: &Runtime<Device>, cap: Capability) -> bool {
            r.objects
                .iter()
                .find(|o| o.owner().cap == cap)
                .unwrap()
                .owner()
                .pin
                .sole_release_dependency_exact()
                .is_some()
        }
        assert!(sole(&r, root));
        assert!(bindings.iter().all(|cap| sole(&r, *cap)));
        let partial = a::Request::prepare(root, &bindings[..1]).unwrap();
        assert_eq!(
            invoke(&mut r, pid, ns, partial, |_| panic!(
                "partial coverage published"
            )),
            Err(Error::Invalid)
        );
        let mut foreign = root;
        foreign.mac ^= 1;
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::prepare(foreign, &bindings).unwrap(),
                |_| false
            ),
            Err(Error::Permission)
        );
        let request = a::Request::prepare(root, &bindings).unwrap();
        let mut observed = None;
        invoke(&mut r, pid, ns, request, |reply| {
            observed = Some(*reply);
            true
        })
        .unwrap();
        let first = observed.unwrap();
        assert_eq!(
            (first.phase, first.endpoint_count, first.binding_count),
            (a::PREPARED, 2, 2)
        );
        assert_ne!(first.inventory_digest, [0; 32]);
        assert_ne!(first.expected_binding_digest, [0; 32]);
        assert_eq!(r.hardware.calls.len(), commands_before);
        assert!(r.hardware.mapping_calls.is_empty());
        assert!(!sole(&r, root));
        assert!(bindings.iter().all(|cap| !sole(&r, *cap)));
        activation_commit::exercise_pinned_epoch_fixture(&mut r, pid, ns, root, bindings[0]);
        // Execute the real Runtime/CAP/RES path with a modeled hardware lane.
        let page = ResId::make(0, 0x70000 + (pid & 0xfff));
        let rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D)
            .bits();
        RES_TABLE.claim(page, pid).unwrap();
        let page_cap = Capability {
            res_id: page.0,
            rights,
            mac: make_mac(page.0, rights),
        };
        crate::cap::table::insert(
            pid,
            page_cap,
            ns,
            abi::capability::CapabilityDomain::GENERIC,
        )
        .unwrap();
        fn mapping_invoke(
            r: &mut Runtime<Device>,
            pid: u32,
            ns: NamespaceId,
            req: a::MappingRequest,
            pages: &[Capability],
            publish: impl FnOnce(&a::MappingReply) -> bool,
        ) -> Result<(), Error> {
            let guard = if req.operation == a::MAP {
                IommuCapControlV2::capture_owned_run(pid, ns, req.root, req.binding, pages)
            } else {
                IommuCapControlV2::capture(pid, ns, &[req.root, req.binding, req.mapping])
            }
            .ok_or(Error::Permission)?;
            r.activation_mapping_v2(pid, req, pages, guard, publish)
        }
        let map_request = a::MappingRequest::map(
            root,
            first.nonce,
            bindings[0],
            &page_cap as *const _ as u64,
            1,
        );
        assert_eq!(
            mapping_invoke(
                &mut r,
                pid,
                ns,
                a::MappingRequest {
                    nonce: first.nonce + 1,
                    ..map_request
                },
                &[page_cap],
                |_| panic!("foreign nonce output")
            ),
            Err(Error::Permission)
        );
        assert!(matches!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::MAP_PAGE, root, bindings[0], page_cap)
            ),
            Err(Error::Busy)
        ));
        assert!(r.hardware.mapping_calls.is_empty());
        let mut mapped = None;
        mapping_invoke(&mut r, pid, ns, map_request, &[page_cap], |reply| {
            mapped = Some(*reply);
            true
        })
        .unwrap();
        let mapped = mapped.unwrap();
        assert_eq!(mapped.operation, a::MAP);
        assert_eq!(mapped.nonce, first.nonce);
        let mapping_rights = mapped.mapping.rights;
        assert_eq!(mapping_rights, wire::RIGHTS);
        // Real CAP/RES reservation and exclusion; N=2 scan/BME are not modeled as live proof.
        let guard_res = ResId::make(0, page.payload() + 0x1000);
        let target_res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target_pid);
        RES_TABLE.claim(guard_res, pid).unwrap();
        RES_TABLE.claim(target_res, target_pid).unwrap();
        let guard_cap = Capability {
            res_id: guard_res.0,
            rights,
            mac: make_mac(guard_res.0, rights),
        };
        let tr = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
        let target_cap = Capability {
            res_id: target_res.0,
            rights: tr,
            mac: make_mac(target_res.0, tr),
        };
        crate::cap::table::insert(
            pid,
            guard_cap,
            ns,
            abi::capability::CapabilityDomain::GENERIC,
        )
        .unwrap();
        crate::cap::table::insert(
            target_pid,
            target_cap,
            target_ns,
            abi::capability::CapabilityDomain::PID,
        )
        .unwrap();
        let device = a::DeviceRequest {
            version: a::VERSION,
            size: 112,
            operation: a::DEVICE_PREPARE,
            root,
            nonce: first.nonce,
            binding: bindings[0],
            endpoint: endpoints[0],
            mapping: mapped.mapping,
            guard: guard_cap,
            target_root: target_cap,
        };
        for wrong in [
            a::DeviceRequest {
                nonce: first.nonce + 1,
                ..device
            },
            a::DeviceRequest {
                endpoint: endpoints[1],
                ..device
            },
            a::DeviceRequest {
                guard: page_cap,
                ..device
            },
        ] {
            let caps = IommuCapControlV2::capture_device(pid, ns, target_ns, &wrong).unwrap();
            assert!(
                r.reserve_device(pid, wrong, &caps, NonZeroU64::new(1).unwrap())
                    .is_err()
            );
        }
        let before = r.hardware.mapping_calls.len();
        let capture = {
            let caps = IommuCapControlV2::capture_device(pid, ns, target_ns, &device).unwrap();
            r.reserve_device(pid, device, &caps, NonZeroU64::new(1).unwrap())
                .unwrap()
        };
        assert!(RES_TABLE.release(guard_res, pid).is_err());
        assert!(RES_TABLE.release(target_res, target_pid).is_err());
        let observe = a::DeviceRequest {
            operation: a::DEVICE_OBSERVE,
            ..device
        };
        {
            let caps = IommuCapControlV2::capture_device(pid, ns, target_ns, &observe).unwrap();
            let d = r.device_observe(pid, observe, &caps).unwrap();
            assert_eq!(d.phase, a::DEVICE_PREPARING);
            assert_eq!(d.frame_count, 2);
            assert_eq!(d.mapping_generation, mapped.mapping_generation);
        }
        assert_eq!(
            mapping_invoke(
                &mut r,
                pid,
                ns,
                a::MappingRequest::terminal(
                    a::UNMAP,
                    root,
                    first.nonce,
                    bindings[0],
                    mapped.mapping
                ),
                &[],
                |_| false
            ),
            Err(Error::Busy)
        );
        assert_eq!(r.hardware.mapping_calls.len(), before);
        r.cancel_before_fence(capture).unwrap();
        {
            let caps = IommuCapControlV2::capture_device(pid, ns, target_ns, &device).unwrap();
            assert!(
                r.reserve_device(pid, device, &caps, NonZeroU64::new(1).unwrap())
                    .is_err()
            );
            assert_eq!(
                r.device_observe(pid, observe, &caps).unwrap().phase,
                a::DEVICE_CANCELLED
            );
        }
        crate::cap::table::remove(pid, guard_res);
        crate::cap::table::remove(target_pid, target_res);
        RES_TABLE.release(guard_res, pid).unwrap();
        RES_TABLE.release(target_res, target_pid).unwrap();
        assert!(RES_TABLE.release(page, pid).is_err());
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::abort(root, first.nonce),
                |_| false
            ),
            Err(Error::Busy)
        );
        assert!(matches!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::UNMAP_PAGE, root, mapped.mapping, zero)
            ),
            Err(Error::Busy)
        ));
        let retire =
            a::MappingRequest::terminal(a::RETIRE, root, first.nonce, bindings[0], mapped.mapping);
        assert_eq!(
            mapping_invoke(&mut r, pid, ns, retire, &[], |_| false),
            Err(Error::Busy)
        );
        let unmap =
            a::MappingRequest::terminal(a::UNMAP, root, first.nonce, bindings[0], mapped.mapping);
        assert_eq!(
            mapping_invoke(
                &mut r,
                pid,
                ns,
                a::MappingRequest {
                    binding: bindings[1],
                    ..unmap
                },
                &[],
                |_| false
            ),
            Err(Error::Permission)
        );
        let mut unmapped = None;
        mapping_invoke(&mut r, pid, ns, unmap, &[], |reply| {
            unmapped = Some(*reply);
            true
        })
        .unwrap();
        let unmapped = unmapped.unwrap();
        assert!(unmapped.command_sequence > mapped.command_sequence);
        assert_eq!(
            mapping_invoke(&mut r, pid, ns, unmap, &[], |_| false),
            Err(Error::Busy)
        );
        assert_eq!(r.hardware.mapping_calls.len(), 2);
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::abort(root, first.nonce),
                |_| false
            ),
            Err(Error::Busy)
        );
        mapping_invoke(&mut r, pid, ns, retire, &[], |reply| {
            reply.operation == a::RETIRE
        })
        .unwrap();
        assert!(
            r.activation.as_ref().unwrap().mappings[0]
                .terminal()
                .is_some()
        );
        assert_eq!(
            mapping_invoke(&mut r, pid, ns, retire, &[], |_| false),
            Err(Error::Permission)
        );
        crate::cap::table::remove(pid, page);
        RES_TABLE.release(page, pid).unwrap();
        assert_eq!(
            invoke(&mut r, pid, ns, request, |_| false),
            Err(Error::Busy)
        );
        assert!(matches!(
            step(&mut r, pid, ns, call(wire::DETACH, root, bindings[0], zero)),
            Err(Error::Busy)
        ));
        assert!(matches!(
            step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero)),
            Err(Error::Busy)
        ));
        assert!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::QUERY_ENDPOINT, root, zero, zero)
            )
            .is_ok()
        );
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::abort(root, first.nonce + 1),
                |_| false
            ),
            Err(Error::Permission)
        );
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::abort(root, first.nonce),
                |_| false
            ),
            Err(Error::Invalid)
        );
        assert!(r.activation.is_some());
        invoke(
            &mut r,
            pid,
            ns,
            a::Request::abort(root, first.nonce),
            |reply| reply.phase == a::ABORTED,
        )
        .unwrap();
        assert!(r.activation.is_none());
        assert!(sole(&r, root));
        assert!(bindings.iter().all(|cap| sole(&r, *cap)));
        assert_eq!(
            invoke(
                &mut r,
                pid,
                ns,
                a::Request::abort(root, first.nonce),
                |_| false
            ),
            Err(Error::Invalid)
        );
        let mut failed_nonce = 0;
        assert_eq!(
            invoke(&mut r, pid, ns, request, |reply| {
                failed_nonce = reply.nonce;
                false
            }),
            Err(Error::Invalid)
        );
        assert!(r.activation.is_none());
        assert!(failed_nonce > first.nonce);
        assert!(sole(&r, root));
        assert!(bindings.iter().all(|cap| sole(&r, *cap)));
        let reverse = a::Request::prepare(root, &[bindings[1], bindings[0]]).unwrap();
        invoke(&mut r, pid, ns, reverse, |reply| {
            assert!(reply.nonce > failed_nonce);
            assert_eq!(reply.expected_binding_digest, first.expected_binding_digest);
            observed = Some(*reply);
            true
        })
        .unwrap();
        invoke(
            &mut r,
            pid,
            ns,
            a::Request::abort(root, observed.unwrap().nonce),
            |_| true,
        )
        .unwrap();
        r.next_activation = None;
        assert_eq!(
            invoke(&mut r, pid, ns, request, |_| false),
            Err(Error::Capacity)
        );
        assert_eq!(r.hardware.calls.len(), commands_before);
        assert_eq!(r.hardware.mapping_calls.len(), 2);
        assert_eq!(
            crate::iommu::enforcement_mode(),
            crate::iommu::backend::IommuEnforcementModeV1::Disabled
        );
        for binding in bindings {
            step(&mut r, pid, ns, call(wire::DETACH, root, binding, zero)).unwrap();
            step(&mut r, pid, ns, call(wire::RELEASE, root, binding, zero)).unwrap();
        }
        for cap in domains.into_iter().chain(endpoints) {
            step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        step(&mut r, pid, ns, call(wire::RELEASE, root, root, zero)).unwrap();
        assert!(r.objects.is_empty());
    }

    pub(crate) fn real_res_and_cap_lifecycle_enforces_kinds_ownership_and_exact_detach(
        pid: u32,
        ns: NamespaceId,
    ) {
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let endpoint = step(&mut r, pid, ns, call(wire::OPEN_ENDPOINT, root, zero, zero))
            .unwrap()
            .capability;
        let query = call(wire::READ_PCI_CONFIG, root, endpoint, zero);
        let observed = config_step(&mut r, pid, ns, query).unwrap();
        assert!(observed.canonical());
        let endpoint_resource = endpoint.res_id;
        assert_eq!(observed.endpoint_resource, endpoint_resource);
        assert_eq!(observed.offset, query.index);
        assert_eq!(observed.value, 0xa5a5a5a5);
        assert_eq!(r.hardware.config_reads, 1);
        let mut forged = query;
        forged.first.mac ^= 1;
        assert!(matches!(
            config_step(&mut r, pid, ns, forged),
            Err(Error::Permission)
        ));
        assert!(matches!(
            config_step(
                &mut r,
                pid,
                ns,
                call(wire::READ_PCI_CONFIG, root, root, zero)
            ),
            Err(Error::Permission)
        ));
        assert_eq!(
            r.hardware.config_reads, 1,
            "wrong token/kind must reject before config observation"
        );
        let d1 = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero)).unwrap();
        let d2 = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero)).unwrap();
        assert_eq!((d1.hardware_domain, d2.hardware_domain), (7, 8));
        assert_ne!(d1.hardware_domain, pid);
        let resource = ResId::new(root.res_id);
        assert_eq!(
            RES_TABLE
                .authority_snapshot_of(resource)
                .unwrap()
                .meta
                .owner,
            pid
        );
        assert!(crate::cap::table::lookup(pid, resource).is_none());
        assert!(
            crate::cap::table::reserve_hidden_publication(
                pid,
                root,
                ns,
                abi::capability::CapabilityDomain::PID,
                true
            )
            .is_err()
        );
        let mut wrong = root;
        wrong.mac ^= 1;
        assert_eq!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::QUERY_ENDPOINT, wrong, zero, zero)
            )
            .err(),
            Some(Error::Permission)
        );
        assert_eq!(
            step(
                &mut r,
                pid + 1,
                ns,
                call(wire::QUERY_ENDPOINT, root, zero, zero)
            )
            .err(),
            Some(Error::Permission)
        );
        assert_eq!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::ATTACH, root, d1.capability, endpoint)
            )
            .err(),
            Some(Error::Busy)
        );
        assert!(r.hardware.calls.is_empty());
        let attach = call(wire::ATTACH, root, endpoint, d1.capability);
        let binding = step(&mut r, pid, ns, attach).unwrap().capability;
        let attach_ack = r
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Binding {
                    owner,
                    commands: Some(commands),
                    ..
                } if owner.cap == binding => Some(commands.attach.command_identity()),
                _ => None,
            })
            .unwrap();
        assert_eq!(attach_ack.sequence.get(), 1);
        assert_eq!(r.hardware.calls, [(EndpointOperationV2::Attach, 7, 24)]);
        {
            use crate::cap::table::{
                ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1,
            };
            let request = |cap| {
                ExactCapabilityMutationRequestV1::scoped(
                    pid,
                    cap,
                    wire::RIGHTS,
                    ns,
                    abi::capability::CapabilityDomain::PID,
                )
            };
            let wrong_kind = ExactCapabilityMutationAuthorityV1::capture(&[request(root)]).unwrap();
            assert_eq!(
                r.capture_dma_binding(pid, root, &wrong_kind, None).err(),
                Some(Error::Permission)
            );
            drop(wrong_kind);
            let mut forged = binding;
            forged.mac ^= 1;
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[request(forged)]).is_none());
            let guard = ExactCapabilityMutationAuthorityV1::capture(&[request(binding)]).unwrap();
            assert_eq!(
                r.capture_dma_binding(pid + 1, binding, &guard, None).err(),
                Some(Error::Permission)
            );
            let retained = r.capture_dma_binding(pid, binding, &guard, None).unwrap();
            assert_eq!(retained.domain().domain_id(), d1.hardware_domain);
            assert_ne!(retained.domain().domain_id(), pid);
            let incarnation = guard.authority_for(binding).unwrap().incarnation;
            drop(guard);
            crate::iommu::dma::tests::with_pinned_binding_mapping(pid, retained, |command| {
                // Actual RES/binding ownership and an owned RAM mapping supply
                // the command borrow. The backend here remains modeled.
                let map = command.mapping;
                let before_maps = r.hardware.mapping_calls.len();
                assert!(matches!(
                    dma_map_v2(&command.binding, map).effect,
                    IommuCommandEffectV2::RejectedNoRequestedEffect(
                        abi::iommu::IommuError::HardwareEnforcementRequired
                    )
                ));
                assert_eq!(r.hardware.mapping_calls.len(), before_maps);
                let foreign = IommuMappingIdentityV2::new(
                    IommuDomainIdentityV2::for_test(0xBADD, 1),
                    map.mapping_generation(),
                    map.iova(),
                    map.pfn(),
                    map.page_count(),
                    map.perm(),
                );
                assert!(matches!(
                    r.dma_mapping(&command.binding, IommuCommandOperationV2::Map, foreign)
                        .effect,
                    IommuCommandEffectV2::RejectedNoRequestedEffect(
                        abi::iommu::IommuError::DomainAuthorityMismatch
                    )
                ));
                assert_eq!(r.hardware.mapping_calls.len(), before_maps);
                let result = r.dma_mapping(&command.binding, IommuCommandOperationV2::Map, map);
                assert_eq!(result.effect, IommuCommandEffectV2::Committed);
                let result = r.dma_mapping(&command.binding, IommuCommandOperationV2::Unmap, map);
                assert_eq!(result.effect, IommuCommandEffectV2::Committed);
                assert_eq!(
                    &r.hardware.mapping_calls[before_maps..],
                    &[
                        (IommuCommandOperationV2::Map, map),
                        (IommuCommandOperationV2::Unmap, map)
                    ]
                );
                assert!(crate::iommu::dma::binding_has_mapping_dependency(
                    binding,
                    incarnation
                ));
                assert!(!crate::iommu::dma::binding_has_mapping_dependency(
                    binding,
                    incarnation + 1
                ));
                let before = r.hardware.calls.len();
                assert_eq!(
                    step(&mut r, pid, ns, call(wire::DETACH, root, binding, zero)).err(),
                    Some(Error::Busy)
                );
                assert_eq!(r.hardware.calls.len(), before);
            });
            assert!(!crate::iommu::dma::binding_has_mapping_dependency(
                binding,
                incarnation
            ));
        }
        assert_eq!(step(&mut r, pid, ns, attach).err(), Some(Error::Busy));
        for cap in [root, endpoint, d1.capability, binding] {
            assert_eq!(
                step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).err(),
                Some(Error::Busy)
            );
        }
        step(&mut r, pid, ns, call(wire::DETACH, root, binding, zero)).unwrap();
        {
            use crate::cap::table::{
                ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1,
            };
            let guard = ExactCapabilityMutationAuthorityV1::capture(&[
                ExactCapabilityMutationRequestV1::scoped(
                    pid,
                    binding,
                    wire::RIGHTS,
                    ns,
                    abi::capability::CapabilityDomain::PID,
                ),
            ])
            .unwrap();
            assert_eq!(
                r.capture_dma_binding(pid, binding, &guard, None).err(),
                Some(Error::Permission)
            );
        }
        assert_eq!(
            step(&mut r, pid, ns, call(wire::DETACH, root, binding, zero)).err(),
            Some(Error::Busy)
        );
        assert_eq!(
            step(&mut r, pid, ns, attach).err(),
            Some(Error::Busy),
            "last detach retires the hardware domain generation"
        );
        assert_eq!(r.hardware.calls.len(), 2);
        let detach_ack = r
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Binding {
                    owner,
                    commands: Some(commands),
                    attached: false,
                    ..
                } if owner.cap == binding => {
                    commands.detach.map(IommuQueueRequestV2::command_identity)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            attach_ack.backend_incarnation,
            detach_ack.backend_incarnation
        );
        assert!(detach_ack.sequence > attach_ack.sequence);
        assert_ne!(attach_ack.request_digest, detach_ack.request_digest);
        for cap in [binding, d1.capability, d2.capability, endpoint, root] {
            step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
            assert_eq!(RES_TABLE.owner_of(ResId::new(cap.res_id)), Some(0));
            assert!(
                RES_TABLE
                    .authority_snapshot_of(ResId::new(cap.res_id))
                    .is_none()
            );
        }
        assert!(r.objects.is_empty());
        assert_eq!(
            step(
                &mut r,
                pid,
                ns,
                call(wire::QUERY_ENDPOINT, root, zero, zero)
            )
            .err(),
            Some(Error::Permission)
        );
    }

    pub(crate) fn cpu_consumer_busy_preserves_endpoint_authority_and_lane(
        pid: u32,
        ns: NamespaceId,
    ) {
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let endpoint = step(&mut r, pid, ns, call(wire::OPEN_ENDPOINT, root, zero, zero))
            .unwrap()
            .capability;
        let original = RES_TABLE.authority_snapshot_of(ResId::new(endpoint.res_id));
        r.hardware.close_busy = true;
        assert_eq!(
            step(&mut r, pid, ns, call(wire::RELEASE, root, endpoint, zero)).err(),
            Some(Error::Busy)
        );
        assert_eq!(r.hardware.close_effects, 0);
        assert!(!r.invalidated);
        assert!(matches!(
            r.objects.iter().find(|o| o.owner().cap == endpoint),
            Some(Object::Endpoint {
                cpu_active: true,
                quarantined: false,
                ..
            })
        ));
        assert_eq!(
            RES_TABLE.authority_snapshot_of(ResId::new(endpoint.res_id)),
            original
        );
        step(
            &mut r,
            pid,
            ns,
            call(wire::QUERY_ENDPOINT, root, zero, zero),
        )
        .unwrap();
        r.hardware.close_busy = false;
        step(&mut r, pid, ns, call(wire::RELEASE, root, endpoint, zero)).unwrap();
        assert_eq!(r.hardware.close_effects, 1);
        step(&mut r, pid, ns, call(wire::RELEASE, root, root, zero)).unwrap();
        assert!(r.objects.is_empty());
    }

    pub(crate) fn unknown_pci_read_quarantines_and_blocks_read_and_attach(
        pid: u32,
        ns: NamespaceId,
    ) {
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let endpoint = step(&mut r, pid, ns, call(wire::OPEN_ENDPOINT, root, zero, zero))
            .unwrap()
            .capability;
        let domain = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero))
            .unwrap()
            .capability;
        let before = RES_TABLE.authority_snapshot_of(ResId::new(endpoint.res_id));
        let mut read = call(wire::READ_PCI_CONFIG, root, endpoint, zero);
        read.index = 64;
        r.hardware.config_unknown = true;
        assert_eq!(
            config_step(&mut r, pid, ns, read).err(),
            Some(Error::HardwareUnknown)
        );
        assert!(r.invalidated);
        assert_eq!(
            config_step(&mut r, pid, ns, read).err(),
            Some(Error::Unavailable)
        );
        assert_eq!(
            step(&mut r, pid, ns, call(wire::ATTACH, root, endpoint, domain)).err(),
            Some(Error::Unavailable)
        );
        assert_eq!(r.hardware.config_reads, 1);
        assert!(r.hardware.calls.is_empty());
        assert_eq!(
            RES_TABLE.authority_snapshot_of(ResId::new(endpoint.res_id)),
            before
        );
        assert!(r.objects.iter().any(|object| matches!(
            object,
            Object::Endpoint {
                quarantined: true,
                ..
            }
        )));
        // Fixture oracle only: this Fake touched no hardware. This is not a
        // production reconciliation or permission to reissue an unknown read.
        r.invalidated = false;
        if let Some(Object::Endpoint { quarantined, .. }) = r
            .objects
            .iter_mut()
            .find(|object| matches!(object, Object::Endpoint { .. }))
        {
            *quarantined = false;
        }
        for cap in [domain, endpoint, root] {
            step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        assert!(r.objects.is_empty());
    }

    pub(crate) fn unknown_attach_keeps_real_resource_pins_and_never_publishes_binding(
        pid: u32,
        ns: NamespaceId,
        missing: bool,
    ) {
        failed_attach_custody(pid, ns, missing, 0);
        if !missing {
            for mutation in 1..=3 {
                failed_attach_custody(pid, ns, false, mutation);
            }
        }
    }

    fn failed_attach_custody(pid: u32, ns: NamespaceId, missing: bool, mutation: u8) {
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let endpoint = step(&mut r, pid, ns, call(wire::OPEN_ENDPOINT, root, zero, zero))
            .unwrap()
            .capability;
        let domain = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero))
            .unwrap()
            .capability;
        r.hardware.unknown_next = !missing && mutation == 0;
        r.hardware.missing_identity = missing;
        r.hardware.ack_mutation = mutation;
        let attach = call(wire::ATTACH, root, endpoint, domain);
        assert_eq!(
            step(&mut r, pid, ns, attach).err(),
            Some(Error::HardwareUnknown)
        );
        assert_eq!(
            step(&mut r, pid, ns, attach).err(),
            Some(Error::Unavailable)
        );
        assert_eq!(r.hardware.calls.len(), 1, "no replay");
        let hidden = r
            .objects
            .iter()
            .find(|o| {
                matches!(
                    o,
                    Object::Binding {
                        quarantined: true,
                        ..
                    }
                )
            })
            .unwrap();
        let o = hidden.owner();
        assert!(o.publication.is_none());
        assert!(
            o.pin
                .matches_authority_exact(ResId::new(o.cap.res_id), o.authority)
        );
        assert_eq!(
            RES_TABLE
                .authority_snapshot_of(ResId::new(o.cap.res_id))
                .unwrap()
                .meta
                .owner,
            pid
        );
        for cap in [root, endpoint, domain] {
            assert_eq!(
                step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).err(),
                Some(Error::Busy)
            );
        }
        // Test-device oracle: the injected timeout performed no hardware
        // effect. This is fixture cleanup only, not a production reconcile API.
        assert_eq!(r.hardware.calls, [(EndpointOperationV2::Attach, 7, 24)]);
        let index = r
            .objects
            .iter()
            .position(|o| matches!(o, Object::Binding { .. }))
            .unwrap();
        let owner = r.objects[index].owner_mut();
        owner
            .pin
            .release_owned_resource_exact(ResId::new(owner.cap.res_id), pid)
            .unwrap();
        drop(r.objects.swap_remove(index));
        for object in &mut r.objects {
            match object {
                Object::Endpoint { quarantined, .. } => *quarantined = false,
                Object::Domain(d) => d.quarantined = false,
                _ => {}
            }
        }
        for cap in [domain, endpoint, root] {
            step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        assert!(r.objects.is_empty());
    }
    pub(crate) fn bound_owned_page_mapping_lifetime(pid: u32, ns: NamespaceId, unknown: bool) {
        let mut r = runtime();
        let zero = Capability::default();
        let root = step(&mut r, pid, ns, wire::Request::new(wire::ACQUIRE_ROOT))
            .unwrap()
            .capability;
        let endpoint = step(&mut r, pid, ns, call(wire::OPEN_ENDPOINT, root, zero, zero))
            .unwrap()
            .capability;
        let domain = step(&mut r, pid, ns, call(wire::CREATE_DOMAIN, root, zero, zero))
            .unwrap()
            .capability;
        let binding = step(&mut r, pid, ns, call(wire::ATTACH, root, endpoint, domain))
            .unwrap()
            .capability;
        let page = ResId::make(0, 0x0aee_0011);
        RES_TABLE.claim(page, pid).unwrap();
        let rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D
            | crate::cap::Rights::S)
            .bits();
        let cap = Capability {
            res_id: page.0,
            rights,
            mac: make_mac(page.0, rights),
        };
        crate::cap::table::insert(pid, cap, ns, abi::capability::CapabilityDomain::GENERIC)
            .unwrap();
        let mut forged = cap;
        forged.mac ^= 1;
        assert_eq!(
            step(&mut r, pid, ns, call(wire::MAP_PAGE, root, binding, forged)).err(),
            Some(Error::Permission)
        );
        assert_eq!(
            step(&mut r, pid, ns, call(wire::MAP_PAGE, root, domain, cap)).err(),
            Some(Error::Permission)
        );
        assert!(r.hardware.mapping_calls.is_empty());
        r.hardware.unknown_next = unknown;
        let map = step(&mut r, pid, ns, call(wire::MAP_PAGE, root, binding, cap));
        if unknown {
            assert_eq!(map.err(), Some(Error::HardwareUnknown));
            assert!(r.invalidated);
            assert!(RES_TABLE.release(page, pid).is_err());
            assert_eq!(
                step(&mut r, pid, ns, call(wire::MAP_PAGE, root, binding, cap)).err(),
                Some(Error::Unavailable)
            );
            assert_eq!(r.hardware.mapping_calls.len(), 1, "no replay");
            let index = r
                .objects
                .iter()
                .position(|o| matches!(o, Object::Mapping { .. }))
                .unwrap();
            let owner = r.objects[index].owner_mut();
            assert!(owner.publication.is_none());
            // Mock oracle says unknown command had no device effect. This only
            // retires host-fixture custody; production never adopts that oracle.
            owner
                .pin
                .release_owned_resource_exact(ResId::new(owner.cap.res_id), pid)
                .unwrap();
            drop(r.objects.swap_remove(index));
            r.invalidated = false;
            if let Object::Binding { quarantined, .. } = r
                .objects
                .iter_mut()
                .find(|o| matches!(o, Object::Binding { .. }))
                .unwrap()
            {
                *quarantined = false;
            }
        } else {
            let mapping = map.unwrap().capability;
            assert!(
                RES_TABLE.release(page, pid).is_err(),
                "mapped backing cannot be reused"
            );
            for request in [
                call(wire::DETACH, root, binding, zero),
                call(wire::RELEASE, root, mapping, zero),
            ] {
                assert_eq!(step(&mut r, pid, ns, request).err(), Some(Error::Busy));
            }
            step(&mut r, pid, ns, call(wire::UNMAP_PAGE, root, mapping, zero)).unwrap();
            assert_eq!(
                step(&mut r, pid, ns, call(wire::UNMAP_PAGE, root, mapping, zero)).err(),
                Some(Error::Busy)
            );
            assert_eq!(r.hardware.mapping_calls.len(), 2);
            assert_eq!(
                r.hardware.mapping_calls[0].1, r.hardware.mapping_calls[1].1,
                "unmap consumes exactly the issued map identity"
            );
            step(&mut r, pid, ns, call(wire::RELEASE, root, mapping, zero)).unwrap();
        }
        step(&mut r, pid, ns, call(wire::DETACH, root, binding, zero)).unwrap();
        for cap in [binding, domain, endpoint, root] {
            step(&mut r, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        crate::cap::table::remove(pid, page);
        assert!(!crate::cap::table::contains_exact(pid, cap));
        RES_TABLE.release(page, pid).unwrap();
        assert!(r.objects.is_empty());
    }

    fn run_step(
        runtime: &mut Runtime<Device>,
        pid: u32,
        ns: NamespaceId,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
    ) -> Result<wire::MapRunReplyV2, Error> {
        let guard = IommuCapControlV2::capture_owned_run(pid, ns, root, binding, pages)
            .ok_or(Error::Permission)?;
        runtime.map_owned_pages(pid, root, binding, pages, guard)
    }

    pub(crate) fn owned_run_mapping_lifetime(
        pid: u32,
        ns: NamespaceId,
        count: usize,
        unknown_stage: u8,
    ) {
        owned_run_mapping_case(pid, ns, count, unknown_stage, 0);
        if count == 2 && unknown_stage == 0 {
            for stage in [1, 2] {
                for mutation in 1..=4 {
                    owned_run_mapping_case(pid, ns, count, stage, mutation);
                }
            }
        }
    }

    fn owned_run_mapping_case(
        pid: u32,
        ns: NamespaceId,
        count: usize,
        unknown_stage: u8,
        mutation: u8,
    ) {
        let mut runtime = runtime();
        let zero = Capability::default();
        let root = step(
            &mut runtime,
            pid,
            ns,
            wire::Request::new(wire::ACQUIRE_ROOT),
        )
        .unwrap()
        .capability;
        let endpoint = step(
            &mut runtime,
            pid,
            ns,
            call(wire::OPEN_ENDPOINT, root, zero, zero),
        )
        .unwrap()
        .capability;
        let domain = step(
            &mut runtime,
            pid,
            ns,
            call(wire::CREATE_DOMAIN, root, zero, zero),
        )
        .unwrap()
        .capability;
        let binding = step(
            &mut runtime,
            pid,
            ns,
            call(wire::ATTACH, root, endpoint, domain),
        )
        .unwrap()
        .capability;
        let rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D
            | crate::cap::Rights::S)
            .bits();
        let pages: Vec<_> = (0..count)
            .map(|ordinal| {
                let resource = ResId::make(0, 0x0aed_0000 + ordinal as u32);
                RES_TABLE.claim(resource, pid).unwrap();
                let cap = Capability {
                    res_id: resource.0,
                    rights,
                    mac: make_mac(resource.0, rights),
                };
                crate::cap::table::insert(pid, cap, ns, abi::capability::CapabilityDomain::GENERIC)
                    .unwrap();
                cap
            })
            .collect();
        if count == 2 {
            assert!(
                IommuCapControlV2::capture(pid, ns, &[root, binding, pages[0], pages[1]]).is_none(),
                "generic three-input limit remains unchanged"
            );
            assert!(IommuCapControlV2::capture_owned_run(pid, ns, root, binding, &[]).is_none());
            let oversize = alloc::vec![pages[0]; wire::MAX_MAP_RUN_PAGES_V2 + 1];
            assert!(
                IommuCapControlV2::capture_owned_run(pid, ns, root, binding, &oversize).is_none()
            );
            let mut forged_binding = binding;
            forged_binding.mac ^= 1;
            assert_eq!(
                run_step(&mut runtime, pid, ns, root, forged_binding, &pages).err(),
                Some(Error::Permission)
            );
            assert_eq!(
                run_step(&mut runtime, pid, ns, root, domain, &pages).err(),
                Some(Error::Permission)
            );
            let mut forged_pages = pages.clone();
            forged_pages[1].mac ^= 1;
            assert_eq!(
                run_step(&mut runtime, pid, ns, root, binding, &forged_pages).err(),
                Some(Error::Permission)
            );
            for malformed in [[pages[0], pages[0]], [pages[1], pages[0]]] {
                assert_eq!(
                    run_step(&mut runtime, pid, ns, root, binding, &malformed).err(),
                    Some(Error::Invalid)
                );
            }
            let foreign = ResId::make(0, ResId::new(pages[1].res_id).payload() + 1);
            RES_TABLE.claim(foreign, pid + 1).unwrap();
            let foreign_cap = Capability {
                res_id: foreign.0,
                rights,
                mac: make_mac(foreign.0, rights),
            };
            crate::cap::table::insert(
                pid,
                foreign_cap,
                ns,
                abi::capability::CapabilityDomain::GENERIC,
            )
            .unwrap();
            assert_eq!(
                run_step(
                    &mut runtime,
                    pid,
                    ns,
                    root,
                    binding,
                    &[pages[1], foreign_cap]
                )
                .err(),
                Some(Error::Permission),
                "a resident authentic cap does not turn foreign RAM into caller-owned backing"
            );
            crate::cap::table::remove(pid, foreign);
            RES_TABLE.release(foreign, pid + 1).unwrap();
            let last = u64::from(ResId::new(pages[1].res_id).payload()) * abi::iommu::PAGE_SIZE;
            runtime.endpoints[0]
                .reserved
                .push(super::super::virtio_probe::ReservedRegion {
                    subtype: 0,
                    first: last + 17,
                    last: last + 31,
                })
                .unwrap();
            assert_eq!(
                run_step(&mut runtime, pid, ns, root, binding, &pages).err(),
                Some(Error::Permission),
                "a reserved overlap confined to the second page rejects the entire run"
            );
            runtime.endpoints[0].reserved.clear();
            assert!(
                runtime.hardware.mapping_calls.is_empty(),
                "negative corpus is mutation zero"
            );
        }
        runtime.hardware.unknown_next = unknown_stage == 1 && mutation == 0;
        if unknown_stage == 1 && mutation != 0 {
            runtime.hardware.ack_mutation = if mutation == 4 { 0 } else { mutation };
            runtime.hardware.missing_identity = mutation == 4;
        }
        let result = run_step(&mut runtime, pid, ns, root, binding, &pages);
        assert_eq!(
            runtime.hardware.mapping_calls.len(),
            1,
            "one MAP for the complete run"
        );
        let exact = runtime.hardware.mapping_calls[0].1;
        assert_eq!(exact.page_count(), count as u64);
        assert_eq!(
            exact.pfn(),
            u64::from(ResId::new(pages[0].res_id).payload())
        );
        assert_eq!(exact.iova(), exact.pfn() * abi::iommu::PAGE_SIZE);
        for page in &pages {
            assert!(
                RES_TABLE.release(ResId::new(page.res_id), pid).is_err(),
                "every backing pin is retained"
            );
        }
        if unknown_stage == 1 {
            assert_eq!(result.err(), Some(Error::HardwareUnknown));
        } else {
            let reply = result.unwrap();
            assert!(reply.canonical());
            assert_eq!(reply.iova, exact.iova());
            assert_eq!(reply.page_count as u64, exact.page_count());
            assert_eq!(reply.mapping_generation, exact.mapping_generation().get());
            let mapping = reply.control.capability;
            assert_eq!(
                ResId::new(mapping.res_id).ty(),
                abi::capability::IOMMU_RESOURCE_TYPE_V2
            );
            let mapping_rights = mapping.rights;
            assert_eq!(
                mapping_rights,
                wire::RIGHTS,
                "no normal DMA capability is published"
            );
            if count == 2 && unknown_stage == 0 {
                diagnostic_probe::resource_reservation_tests(
                    &mut runtime,
                    pid,
                    ns,
                    root,
                    binding,
                    mapping,
                    &pages,
                );
            }
            assert_eq!(
                step(
                    &mut runtime,
                    pid,
                    ns,
                    call(wire::DETACH, root, binding, zero)
                )
                .err(),
                Some(Error::Busy)
            );
            assert_eq!(
                step(
                    &mut runtime,
                    pid,
                    ns,
                    call(wire::RELEASE, root, mapping, zero)
                )
                .err(),
                Some(Error::Busy)
            );
            runtime.hardware.unknown_next = unknown_stage == 2 && mutation == 0;
            if unknown_stage == 2 && mutation != 0 {
                runtime.hardware.ack_mutation = if mutation == 4 { 0 } else { mutation };
                runtime.hardware.missing_identity = mutation == 4;
            }
            let unmap = step(
                &mut runtime,
                pid,
                ns,
                call(wire::UNMAP_PAGE, root, mapping, zero),
            );
            assert_eq!(runtime.hardware.mapping_calls.len(), 2);
            assert_eq!(
                runtime.hardware.mapping_calls[1].1, exact,
                "UNMAP consumes the entire exact run"
            );
            if unknown_stage == 2 {
                assert_eq!(unmap.err(), Some(Error::HardwareUnknown));
                for page in &pages {
                    assert!(RES_TABLE.release(ResId::new(page.res_id), pid).is_err());
                }
                assert_eq!(
                    step(
                        &mut runtime,
                        pid,
                        ns,
                        call(wire::UNMAP_PAGE, root, mapping, zero)
                    )
                    .err(),
                    Some(Error::Unavailable)
                );
                assert_eq!(
                    runtime.hardware.mapping_calls.len(),
                    2,
                    "unknown UNMAP cannot be replayed"
                );
            } else {
                unmap.unwrap();
                assert_eq!(
                    step(
                        &mut runtime,
                        pid,
                        ns,
                        call(wire::UNMAP_PAGE, root, mapping, zero)
                    )
                    .err(),
                    Some(Error::Busy)
                );
                step(
                    &mut runtime,
                    pid,
                    ns,
                    call(wire::RELEASE, root, mapping, zero),
                )
                .unwrap();
            }
        }
        if unknown_stage != 0 {
            assert!(runtime.invalidated);
            assert_eq!(
                run_step(&mut runtime, pid, ns, root, binding, &pages).err(),
                Some(Error::Unavailable)
            );
            assert_eq!(
                runtime.hardware.mapping_calls.len(),
                usize::from(unknown_stage)
            );
            assert_eq!(
                step(
                    &mut runtime,
                    pid,
                    ns,
                    call(wire::DETACH, root, binding, zero)
                )
                .err(),
                Some(Error::Unavailable)
            );
            let index = runtime
                .objects
                .iter()
                .position(|o| matches!(o, Object::Mapping { .. }))
                .unwrap();
            if let Object::Mapping {
                owner,
                page_pins,
                binding_dependency,
                quarantined,
                ..
            } = &mut runtime.objects[index]
            {
                assert!(*quarantined);
                assert_eq!(page_pins.len(), count);
                assert!(binding_dependency.is_some());
                assert_eq!(owner.publication.is_none(), unknown_stage == 1);
                // Fake device's reconciliation oracle is fixture-only. No
                // production cleanup adopts this answer or resets invalidation.
                page_pins.clear();
                drop(binding_dependency.take());
            }
            if runtime.objects[index].owner().publication.is_some() {
                // Fixture-only exact CAP/RES teardown after the fake device
                // oracle. Never forge a production UNMAP receipt or make the
                // ordinary RELEASE path accept an unknown hardware outcome.
                let cap = runtime.objects[index].owner().cap;
                assert_eq!(
                    step(&mut runtime, pid, ns, call(wire::RELEASE, root, cap, zero)).err(),
                    Some(Error::Busy)
                );
                let mut guard = IommuCapControlV2::capture(pid, ns, &[root, cap]).unwrap();
                let owner = runtime.objects[index].owner_mut();
                guard
                    .retire_exact(owner.publication.as_mut().unwrap(), &mut owner.pin)
                    .unwrap();
                drop(guard);
                drop(runtime.objects.swap_remove(index));
            } else {
                let owner = runtime.objects[index].owner_mut();
                owner
                    .pin
                    .release_owned_resource_exact(ResId::new(owner.cap.res_id), pid)
                    .unwrap();
                drop(runtime.objects.swap_remove(index));
            }
            runtime.invalidated = false;
            for o in &mut runtime.objects {
                if let Object::Binding { quarantined, .. } = o {
                    *quarantined = false;
                }
            }
        }
        step(
            &mut runtime,
            pid,
            ns,
            call(wire::DETACH, root, binding, zero),
        )
        .unwrap();
        assert_eq!(
            run_step(&mut runtime, pid, ns, root, binding, &pages).err(),
            Some(Error::Permission),
            "a detached binding cannot mint a fresh run"
        );
        for cap in [binding, domain, endpoint, root] {
            step(&mut runtime, pid, ns, call(wire::RELEASE, root, cap, zero)).unwrap();
        }
        for page in pages {
            crate::cap::table::remove(pid, ResId::new(page.res_id));
            RES_TABLE.release(ResId::new(page.res_id), pid).unwrap();
        }
        assert!(runtime.objects.is_empty());
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use normal_device::{
    StartBorrow as NormalDeviceStartBorrowV1, StopBorrow as NormalDeviceStopBorrowV1,
    control as normal_device_control_v1,
};
