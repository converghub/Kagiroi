extern crate alloc;

#[cfg(not(test))]
use crate::cap;
use crate::cap::Capability;
use crate::mem::PagePerm;
use abi::namespace::NamespaceConfig;
#[cfg(not(target_arch = "wasm32"))]
use abi::pgfault;
use abi::signal::SignalV1;
use abi::spawn::{
    EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SPAWN_MSG_KIND_REQUEST,
    SPAWN_MSG_KIND_RESPONSE, SPAWN_RESP_STATUS_OK, SPAWN_RESP_STATUS_TIMEOUT,
    SPAWN_RING_OWNER_IOOS, SPAWN_RING_OWNER_UNKNOWN, SandboxServiceKind, SpawnResponseV2,
};
use alloc::vec::Vec;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use core::arch::{asm, naked_asm};
use core::sync::atomic::Ordering;
use libos_common::eventtx;
#[cfg(test)]
use libos_common::fs;
use libos_common::namespace_plan::NamespaceProvisioningPlan;
use libos_common::process::{Process, ProcessId, ProcessManager};
use libos_common::spawn_request::SpawnRequestBuilder;
#[cfg(target_arch = "aarch64")]
use libos_common::spawn_transport::SPAWN_RING_HEADER_BYTES;
use libos_common::spawn_transport::{
    SPAWN_RING_ENTRY_COUNT, SPAWN_RING_ENTRY_STRIDE, SPAWN_RING_PAGE_SIZE, SpawnRing,
    SpawnRingError, publish_doorbell_cap, select_spawn_ring_caps_from_bootinfo, spawn_request_base,
    spawn_response_base, spawn_ring_header_ready, try_load_doorbell_cap,
};
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor, DoorbellGovernorConfig};
use libos_common::{Error, Result};
use libos_common::{bootinfo::BootInfo, bootinfo::bootinfo_base};
use libos_common::{cap::Perm, spawn_policy};
#[cfg(not(target_arch = "wasm32"))]
use libos_common::{cap::Rights, resid::ResId};
use sha2::{Digest as _, Sha256};
use spin::Mutex;

use crate::cow;

#[cfg(all(
    any(
        target_os = "linux",
        target_os = "none",
        target_os = "windows",
        all(target_arch = "wasm32", target_os = "unknown")
    ),
    not(test)
))]
use kagiroi_compat_rt as host;

#[cfg(all(target_os = "macos", not(test)))]
#[allow(dead_code)]
mod host {
    use libos_common::cap::Perm;
    use libos_common::{Error, Result, cap::Capability};
    pub fn exo_map_page(
        _root: &Capability,
        _page: &Capability,
        _vaddr: usize,
        _perm: Perm,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_set_entry(_root: &Capability, _entry: usize, _stack: usize) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn waitpid(_pid: u32, _nohang: bool) -> Result<Option<i32>> {
        Err(Error::IOError)
    }
    pub fn exo_kill(_pid: u32) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_abort_env(
        _authority: &abi::proc::EnvAbortCapabilityV1,
        _receipt: &mut abi::proc::EnvAbortReceiptV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_abort_env_reconcile(
        _authority: &abi::proc::EnvAbortCapabilityV1,
        _receipt: &mut abi::proc::EnvAbortReceiptV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_initial_image_quarantine(
        _authority: &abi::proc::EnvAbortCapabilityV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_create_bootstrap_initial_image(
        _admission: &abi::proc::BootstrapInitialImageAdmissionV1,
        _ns: Option<&abi::namespace::NamespaceConfig>,
        _bootinfo: &[u8],
        _initial_export: Option<&abi::initial_image_export::InitialImageExportRequestV1>,
    ) -> Result<abi::proc::BootstrapInitialImageDeliveryV1> {
        Err(Error::IOError)
    }
    pub fn exo_create_env_v3_with_inputs(
        _request: &abi::proc::EnvCreateRequestV3,
        _ns: Option<&abi::namespace::NamespaceConfig>,
        _bootinfo: &[u8],
    ) -> Result<abi::proc::EnvCreateResultV3> {
        Err(Error::IOError)
    }
    pub fn exo_initial_image_prepared(
        _root: &Capability,
        _observe: impl FnOnce(isize),
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_commit_initial_image_v2(
        _request: &abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_commit_local_initial_image(
        _request: &abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_namespace_query(_pid: u32) -> Result<abi::namespace::NamespaceConfig> {
        Err(Error::IOError)
    }
}

// テスト時は常にエラーを返すスタブ host 実装
#[cfg(test)]
#[allow(dead_code)]
mod host {
    use core::cell::Cell;
    use libos_common::cap::Perm;
    use libos_common::{Error, Result, cap::Capability};

    std::thread_local! {
        static QUARANTINE_CALLS: Cell<usize> = const { Cell::new(0) };
        static LAST_QUARANTINED_PID: Cell<u32> = const { Cell::new(0) };
        static FAIL_QUARANTINE: Cell<bool> = const { Cell::new(false) };
    }

    pub fn reset_quarantine_observation() {
        QUARANTINE_CALLS.with(|calls| calls.set(0));
        LAST_QUARANTINED_PID.with(|pid| pid.set(0));
        FAIL_QUARANTINE.with(|fail| fail.set(false));
    }

    pub fn set_quarantine_failure(fail: bool) {
        FAIL_QUARANTINE.with(|configured| configured.set(fail));
    }

    pub fn quarantine_observation() -> (usize, u32) {
        (
            QUARANTINE_CALLS.with(Cell::get),
            LAST_QUARANTINED_PID.with(Cell::get),
        )
    }
    pub fn exo_map_page(
        _root: &Capability,
        _page: &Capability,
        _vaddr: usize,
        _perm: Perm,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_set_entry(_root: &Capability, _entry: usize, _stack: usize) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_grant_for_domain(
        _pid: u32,
        _cap: &Capability,
        _domain: abi::capability::CapabilityDomain,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_cap_query(
        _pid: u32,
        _buf: &mut [abi::capability::CapabilityInfoV1],
    ) -> Result<usize> {
        Err(Error::IOError)
    }
    pub fn waitpid(_pid: u32, _nohang: bool) -> Result<Option<i32>> {
        Err(Error::IOError)
    }
    pub fn exo_kill(_pid: u32) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_abort_env(
        _authority: &abi::proc::EnvAbortCapabilityV1,
        _receipt: &mut abi::proc::EnvAbortReceiptV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_abort_env_reconcile(
        _authority: &abi::proc::EnvAbortCapabilityV1,
        _receipt: &mut abi::proc::EnvAbortReceiptV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_initial_image_quarantine(authority: &abi::proc::EnvAbortCapabilityV1) -> Result<()> {
        QUARANTINE_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
        LAST_QUARANTINED_PID.with(|pid| pid.set(authority.target_pid));
        if FAIL_QUARANTINE.with(Cell::get) {
            Err(Error::IOError)
        } else {
            Ok(())
        }
    }
    pub fn exo_create_bootstrap_initial_image(
        _admission: &abi::proc::BootstrapInitialImageAdmissionV1,
        _ns: Option<&abi::namespace::NamespaceConfig>,
        _bootinfo: &[u8],
        _initial_export: Option<&abi::initial_image_export::InitialImageExportRequestV1>,
    ) -> Result<abi::proc::BootstrapInitialImageDeliveryV1> {
        Err(Error::IOError)
    }
    pub fn exo_commit_initial_image_v2(
        _request: &abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_commit_local_initial_image(
        _request: &abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1,
    ) -> Result<()> {
        Err(Error::IOError)
    }
    pub fn exo_namespace_query(_pid: u32) -> Result<abi::namespace::NamespaceConfig> {
        Err(Error::IOError)
    }
}

/// プロセス環境を表す Capability
#[derive(Clone)]
pub struct ProcCap {
    pid: u32,
    root_pt_cap: Capability,
}

/// Borrowed, revalidatable binding between one full-generation PID and its
/// exact Kernel-minted page-table root authority.
///
/// The value cannot be constructed outside IOOS. Keeping the immutable
/// `ProcCap` borrow live prevents safe field mutation between validation and a
/// mapping syscall; callers must still revalidate immediately before the
/// effect because a capability generation may be retired asynchronously.
#[must_use = "exact process mapping target must guard the mapping effect"]
pub struct ExactProcMappingTargetV1<'a> {
    proc_cap: &'a ProcCap,
    expected_pid: u32,
}

fn proc_root_authority_is_exact_v1(pid: u32, root: &Capability) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(pid)
        && root.res_id == abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0
        && root.rights == abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
        && root.mac != 0
}

impl ProcCap {
    #[cfg(any(test, target_arch = "aarch64"))]
    fn from_validated_kernel_result(pid: u32, root_pt_cap: Capability) -> Result<Self> {
        if !proc_root_authority_is_exact_v1(pid, &root_pt_cap) {
            return Err(Error::PermissionDenied);
        }
        Ok(Self { pid, root_pt_cap })
    }

    /// Full-generation process identity minted by the validated Kernel create
    /// result. No mutable field access is exposed.
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Read-only root authority. Mapping paths that cross a second identity
    /// boundary should prefer [`Self::bind_exact_mapping_target`] and revalidate
    /// immediately before the effect.
    pub const fn root_authority(&self) -> &Capability {
        &self.root_pt_cap
    }

    pub fn bind_exact_mapping_target(
        &self,
        expected_pid: u32,
    ) -> Result<ExactProcMappingTargetV1<'_>> {
        let target = ExactProcMappingTargetV1 {
            proc_cap: self,
            expected_pid,
        };
        target.revalidate_exact()?;
        Ok(target)
    }
}

impl ExactProcMappingTargetV1<'_> {
    pub fn pid(&self) -> u32 {
        self.expected_pid
    }

    pub fn root_authority(&self) -> &Capability {
        self.proc_cap.root_authority()
    }

    pub fn revalidate_exact(&self) -> Result<()> {
        if self.proc_cap.pid() != self.expected_pid
            || !proc_root_authority_is_exact_v1(self.expected_pid, self.proc_cap.root_authority())
        {
            return Err(Error::PermissionDenied);
        }
        Ok(())
    }
}

const INITIAL_IMAGE_REGISTRATION_BOOTINFO_BOUND_DOMAIN_V2: &[u8] =
    b"kagiroi.initial_image.registration.admission_bound.bootinfo.v2\0";
const INITIAL_IMAGE_ORIGINAL_PAYLOAD_DOMAIN_V1: &[u8] =
    b"kagiroi.initial_image.original_payload.v1\0";

const fn initial_image_namespace_is_valid_v1(namespace: NamespaceConfig) -> bool {
    namespace.version == abi::namespace::VERSION_V1 && namespace.has_valid_reserved()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialImageRegistrationErrorV1 {
    BindingGrantCustodyUnavailable,
    InvalidAdmissionClass,
    InvalidInitiator,
    InvalidEndpoint,
    InvalidEndpointGeneration,
    InvalidRequestSequence,
    InvalidOriginalSpawnAbiVersion,
    MissingOriginalPayload,
    InvalidResolvedImageKind,
    MissingResolvedImageDigest,
    InvalidNamespace,
}

/// Borrowed product facts consumed together with the exact final plan and
/// tracked cleanup factory by [`create_initial_image_with_plan_tracked`].
///
/// This is intentionally not a Kernel request and exposes no callback or raw
/// request accessor. IOOS constructs and submits `EnvCreateRequestV3` inside
/// one call, so callers cannot detach request A and pair it with plan B.
pub struct InitialImageRegistrationInputV1<'a> {
    pub admission_class: u32,
    pub initiator_pid: u32,
    pub endpoint_lease: abi::proc::SpawnEndpointLeaseV1,
    pub request_sequence: u64,
    pub trace_id: abi::proof::TraceId128,
    pub original_spawn_abi_version: u16,
    pub original_validated_payload: &'a [u8],
    pub resolved_image_kind: ImageKind,
    pub resolved_image_digest: abi::proof::Digest256,
}

fn update_initial_image_len_prefixed_v1(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn initial_image_original_payload_digest_v1(bytes: &[u8]) -> abi::proof::Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(INITIAL_IMAGE_ORIGINAL_PAYLOAD_DOMAIN_V1);
    update_initial_image_len_prefixed_v1(&mut hasher, bytes);
    abi::proof::Digest256::from_bytes(hasher.finalize().into())
}

/// Owned, immutable libOS input. Recipient selection is policy data and is
/// checked against the same provisioning plan submitted with creation.
pub struct InitialImageBootInfoV1 {
    bytes: Vec<u8>,
    reserved_pid: Option<u32>,
    initial_export: Option<abi::initial_image_export::InitialImageExportRequestV1>,
}

impl InitialImageBootInfoV1 {
    pub fn dynamic(bytes: Vec<u8>) -> Result<Self> {
        Self::new(bytes, None)
    }

    pub fn reserved(bytes: Vec<u8>, pid: u32) -> Result<Self> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || abi::proc::pid_generation_v1(pid) != 0
            || abi::proc::pid_slot_v1(pid) >= abi::proc::PID_RESERVED_SERVICE_BOUND_V1
        {
            return Err(Error::InvalidArgument);
        }
        Self::new(bytes, Some(pid))
    }

    /// The creator retains the immutable request with its base BootInfo.
    /// Only a reserved initial image can request Kernel-generated export grants.
    pub fn reserved_with_initial_export(
        bytes: Vec<u8>,
        pid: u32,
        request: abi::initial_image_export::InitialImageExportRequestV1,
    ) -> Result<Self> {
        let mut input = Self::reserved(bytes, pid)?;
        abi::initial_image_export::validate_initial_image_export_request_v1(&request)
            .map_err(|_| Error::InvalidArgument)?;
        if !abi::proc::validate_initial_image_base_bootinfo_v2(&input.bytes, true) {
            return Err(Error::InvalidArgument);
        }
        input.initial_export = Some(request);
        Ok(input)
    }

    fn new(bytes: Vec<u8>, reserved_pid: Option<u32>) -> Result<Self> {
        if !abi::proc::validate_initial_image_base_bootinfo_v2(&bytes, false) {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            bytes,
            reserved_pid,
            initial_export: None,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The reserved recipient this input was built for; `None` for a dynamic
    /// image. Observation only: creation still checks it against the plan.
    pub fn reserved_pid(&self) -> Option<u32> {
        self.reserved_pid
    }

    pub fn initial_export(
        &self,
    ) -> Option<&abi::initial_image_export::InitialImageExportRequestV1> {
        self.initial_export.as_ref()
    }

    fn validate_dynamic_plan(&self, plan: &NamespaceProvisioningPlan) -> Result<()> {
        if self.reserved_pid.is_some() || self.initial_export.is_some() {
            return Err(Error::PermissionDenied);
        }
        self.validate_plan(plan)
    }

    fn validate_plan(&self, plan: &NamespaceProvisioningPlan) -> Result<()> {
        if self.reserved_pid != plan.bootstrap_reserved_target_pid() {
            return Err(Error::PermissionDenied);
        }
        // Generic/dynamic creation has no dedicated lifetime preparation port.
        // Only bootstrap tracked creation may use its retained factory below.
        if !plan.iommu_bindings().is_empty() {
            return Err(Error::PermissionDenied);
        }
        Ok(())
    }

    fn validate_prepared_bootstrap_plan<Factory: InitialImageCreateCustodyFactoryV1>(
        &self,
        plan: &NamespaceProvisioningPlan,
        factory: &Factory,
    ) -> Result<()> {
        if self.reserved_pid.is_none() || self.reserved_pid != plan.bootstrap_reserved_target_pid()
        {
            return Err(Error::PermissionDenied);
        }
        factory.validate_prepared_bootstrap_binding_cleanup(plan)
    }

    fn digest(&self) -> abi::proof::Digest256 {
        abi::bootinfo::bootinfo_content_digest_v1(&self.bytes)
    }
}

/// Private one-shot request construction. The only production caller submits
/// the returned request in the same IOOS function before it can escape.
fn build_initial_image_create_request_v3(
    input: &InitialImageRegistrationInputV1<'_>,
    exact_plan: &NamespaceProvisioningPlan,
    bootinfo_digest: abi::proof::Digest256,
) -> core::result::Result<abi::proc::EnvCreateRequestV3, InitialImageRegistrationErrorV1> {
    if !exact_plan.iommu_bindings().is_empty() {
        return Err(InitialImageRegistrationErrorV1::BindingGrantCustodyUnavailable);
    }
    if !abi::execution_creation::execution_creation_admission_class_is_exact_v1(
        input.admission_class,
    ) {
        return Err(InitialImageRegistrationErrorV1::InvalidAdmissionClass);
    }
    if !abi::proc::exact_pid_identity_is_valid_v1(input.initiator_pid) {
        return Err(InitialImageRegistrationErrorV1::InvalidInitiator);
    }
    if input.endpoint_lease.generation == 0 {
        return Err(InitialImageRegistrationErrorV1::InvalidEndpointGeneration);
    }
    if abi::proc::validate_spawn_endpoint_lease_v1(&input.endpoint_lease, input.initiator_pid)
        .is_err()
    {
        return Err(InitialImageRegistrationErrorV1::InvalidEndpoint);
    }
    if input.request_sequence == 0 {
        return Err(InitialImageRegistrationErrorV1::InvalidRequestSequence);
    }
    if !matches!(input.original_spawn_abi_version, 1 | 2 | 3) {
        return Err(InitialImageRegistrationErrorV1::InvalidOriginalSpawnAbiVersion);
    }
    if input.original_validated_payload.is_empty() {
        return Err(InitialImageRegistrationErrorV1::MissingOriginalPayload);
    }
    if !matches!(
        input.resolved_image_kind,
        ImageKind::KEX | ImageKind::ELF | ImageKind::PE
    ) {
        return Err(InitialImageRegistrationErrorV1::InvalidResolvedImageKind);
    }
    if input.resolved_image_digest.is_zero() {
        return Err(InitialImageRegistrationErrorV1::MissingResolvedImageDigest);
    }
    let namespace = exact_plan.namespace_config();
    if !initial_image_namespace_is_valid_v1(namespace) {
        return Err(InitialImageRegistrationErrorV1::InvalidNamespace);
    }

    let registration_nonce = abi::proof::Correlation128::from_u128(
        (u128::from(input.endpoint_lease.generation) << 64) | u128::from(input.request_sequence),
    );
    let original_payload_digest =
        initial_image_original_payload_digest_v1(input.original_validated_payload);
    let plan_digest =
        libos_common::initial_image_registration::initial_image_plan_digest_v1(exact_plan);
    let mut hasher = Sha256::new();
    hasher.update(INITIAL_IMAGE_REGISTRATION_BOOTINFO_BOUND_DOMAIN_V2);
    hasher.update(input.admission_class.to_le_bytes());
    hasher.update(input.initiator_pid.to_le_bytes());
    hasher.update(input.endpoint_lease.endpoint_pid.to_le_bytes());
    hasher.update(input.endpoint_lease.generation.to_le_bytes());
    hasher.update(input.endpoint_lease.token.res_id.to_le_bytes());
    hasher.update(input.endpoint_lease.token.rights.to_le_bytes());
    hasher.update(input.endpoint_lease.token.mac.to_le_bytes());
    hasher.update(registration_nonce.0);
    hasher.update(input.request_sequence.to_le_bytes());
    hasher.update(input.trace_id.0);
    hasher.update(input.original_spawn_abi_version.to_le_bytes());
    hasher.update(original_payload_digest.as_bytes());
    hasher.update(input.resolved_image_kind.0.to_le_bytes());
    hasher.update(input.resolved_image_digest.as_bytes());
    hasher.update(namespace.version.to_le_bytes());
    hasher.update(namespace.reserved0.to_le_bytes());
    hasher.update(namespace.fs.raw().to_le_bytes());
    hasher.update(namespace.net.raw().to_le_bytes());
    hasher.update(namespace.pid.raw().to_le_bytes());
    hasher.update(plan_digest.as_bytes());
    hasher.update(bootinfo_digest.as_bytes());

    Ok(abi::proc::EnvCreateRequestV3 {
        version: abi::proc::ENV_CREATE_REQUEST_VERSION_V3,
        size: abi::proc::ENV_CREATE_REQUEST_SIZE_V3,
        flags: input.admission_class,
        initiator_pid: input.initiator_pid,
        reserved0: 0,
        endpoint_lease: input.endpoint_lease,
        registration_nonce,
        registration_digest: abi::proof::Digest256::from_bytes(hasher.finalize().into()),
        reserved1: 0,
    })
}

impl core::fmt::Debug for ProcCap {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ProcCap")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

/// Non-authoritative result of the allocation-free libOS policy-first commit
/// sequence.
///
/// `policy_custody` is supplied by the caller's libOS policy state machine. It
/// remains linear caller custody across policy publication and Kernel commit:
/// any error or unwind before success returns it to that owner's Drop path. It
/// carries no Kernel authority by itself; `proc_cap` is the committed
/// mechanism handle.
pub struct InitialImagePolicyCommitReceiptV1<PolicyCustody> {
    pub proc_cap: ProcCap,
    pub policy_custody: PolicyCustody,
    bootstrap_publication: Option<BootstrapInitialImageKernelPublicationV1>,
}

/// Linear observation of a successful atomic Bootstrap commit. Only the
/// validated request's strict-zero Kernel return constructs this witness.
/// It is not guest origin, liveness, or release evidence.
#[must_use = "Bootstrap publication must resolve the matching local custody"]
pub struct BootstrapInitialImageKernelPublicationV1 {
    target_pid: u32,
    delivery_epoch: u64,
}

impl BootstrapInitialImageKernelPublicationV1 {
    pub fn matches_exact(&self, target_pid: u32, delivery_epoch: u64) -> bool {
        self.target_pid == target_pid && self.delivery_epoch == delivery_epoch
    }
}

/// Caller-selected run-admission owner carried from before target creation to
/// the final Kernel transition. The values are copied correlation records, not
/// authority; the retained IOOS owner and Kernel registries must match exactly.
#[must_use = "run-admission custody must be consumed by the matching initial-image commit"]
pub enum InitialImageRunAdmissionV1 {
    EndpointBound {
        creation_binding: abi::execution_creation::ExecutionCreationBindingV1,
        permit: abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1,
    },
    LocalDirect {
        creation_binding: abi::execution_creation::ExecutionCreationBindingV1,
    },
    Bootstrap {
        admission: abi::proc::BootstrapInitialImageAdmissionV1,
    },
}

#[cfg(any(test, target_arch = "aarch64"))]
enum InitialImageKernelCommitRequestV1 {
    EndpointBound(abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2),
    Local(abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1),
}

impl<PolicyCustody> core::fmt::Debug for InitialImagePolicyCommitReceiptV1<PolicyCustody> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InitialImagePolicyCommitReceiptV1")
            .field("proc_cap", &self.proc_cap)
            .finish_non_exhaustive()
    }
}

impl<PolicyCustody> InitialImagePolicyCommitReceiptV1<PolicyCustody> {
    pub fn into_parts(
        self,
    ) -> (
        ProcCap,
        PolicyCustody,
        Option<BootstrapInitialImageKernelPublicationV1>,
    ) {
        (
            self.proc_cap,
            self.policy_custody,
            self.bootstrap_publication,
        )
    }
}

/// Caller-owned libOS policy custody carried linearly across the final
/// PREPARED -> COMMITTED mechanism transition. Implementations own every
/// cleanup authority they publish; Copy identities alone cannot implement this
/// contract.
pub trait InitialImagePreparedPolicyCustodyV1: Sized {
    fn validate_precommit_exact(
        &self,
        proc_cap: &ProcCap,
        plan: &NamespaceProvisioningPlan,
        exact_plan_digest: abi::proof::Digest256,
        acl_lease_generation: u64,
    ) -> Result<()>;

    /// All recoverable checks have completed. This bounded suffix publishes
    /// libOS policy in place while retaining its non-Copy cleanup owners.
    fn bind_and_publish_infallible(
        &mut self,
        proc_cap: &ProcCap,
        exact_plan_digest: abi::proof::Digest256,
        bootstrap_delivery_epoch: Option<u64>,
    );

    /// Consume validated target-absence evidence after a rejected precommit
    /// plan or policy was successfully aborted. Existing callers may retain
    /// their prior Drop behavior; Bootstrap custody uses the exact receipt to
    /// retire its reservation without inferring absence from an errno.
    fn finish_after_confirmed_abort(self, receipt: InitialImageExactAbortReceiptV1) {
        drop(receipt);
    }

    /// Preserve an already-completed abort's exact receipt selector. This is
    /// invoked only after 606 returned EFAULT and immediate 624 reconciliation
    /// returned EAGAIN; implementations must retain it for later 624 replay.
    fn retain_abort_receipt_replay_pending_infallible(
        &mut self,
        pending: InitialImageAbortReceiptReplayPendingV1,
    );
}

/// Unique creator custody for a dynamic V3 or reserved-service bootstrap initial
/// image that remains closed in `CREATING`.
///
/// This owner deliberately implements neither `Clone` nor `Copy`. Loader and
/// grant code can borrow [`ProcCap`] through [`Self::proc`], but only a
/// consuming transition can use the generation-bound abort authority. A
/// syscall error during `mark_prepared`, `commit`, or `abort` consumes the
/// owner without retrying and asks the Kernel to quarantine the exact target.
#[must_use = "initial-image creation custody must be prepared, committed, aborted, or quarantined"]
pub struct InitialImageCreatingOwnerV1 {
    proc_cap: ProcCap,
    #[cfg(any(test, target_arch = "aarch64"))]
    abort_authority: abi::proc::EnvAbortCapabilityV1,
    binding: Option<abi::execution_creation::ExecutionCreationBindingV1>,
    address_space_incarnation: Option<u64>,
    #[cfg(any(test, target_arch = "aarch64"))]
    bootstrap_delivery_epoch: Option<u64>,
    #[cfg(any(test, target_arch = "aarch64"))]
    plan_digest: abi::proof::Digest256,
    active: bool,
}

/// Unique creator custody for a V3 initial image that is prepared but remains
/// closed to scheduling.
#[must_use = "prepared initial-image custody must be committed, aborted, or quarantined"]
pub struct InitialImagePreparedOwnerV1 {
    proc_cap: ProcCap,
    #[cfg(any(test, target_arch = "aarch64"))]
    abort_authority: abi::proc::EnvAbortCapabilityV1,
    binding: Option<abi::execution_creation::ExecutionCreationBindingV1>,
    address_space_incarnation: Option<u64>,
    #[cfg(any(test, target_arch = "aarch64"))]
    bootstrap_delivery_epoch: Option<u64>,
    #[cfg(any(test, target_arch = "aarch64"))]
    plan_digest: abi::proof::Digest256,
    active: bool,
}

/// Non-Copy proof that IOOS validated the complete exact Kernel abort receipt.
/// The raw ABI receipt remains diagnostic data; only this linear wrapper may
/// advance Orchestrator cleanup to known target absence.
#[must_use = "validated initial-image abort evidence must be consumed by cleanup custody"]
pub struct InitialImageExactAbortReceiptV1 {
    receipt: abi::proc::EnvAbortReceiptV1,
}

/// Non-Copy custody for an already-completed Kernel abort whose exact receipt
/// is still retained behind syscall 624. Consuming this value into the
/// Orchestrator cleanup ledger is the only recoverable path; dropping the
/// original target owner must not quarantine an already-absent target.
#[must_use = "pending abort receipt replay custody must enter the cleanup ledger"]
pub struct InitialImageAbortReceiptReplayPendingV1 {
    selector: abi::proc::EnvAbortCapabilityV1,
}

impl core::fmt::Debug for InitialImageAbortReceiptReplayPendingV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InitialImageAbortReceiptReplayPendingV1")
            .field("creator_pid", &self.selector.creator_pid)
            .field("target_pid", &self.selector.target_pid)
            .finish_non_exhaustive()
    }
}

impl InitialImageAbortReceiptReplayPendingV1 {
    pub fn target_pid(&self) -> u32 {
        self.selector.target_pid
    }

    /// Transfer the exact authenticated replay selector into a bounded policy
    /// state machine. The selector cannot re-execute abort; Kernel 624 accepts
    /// it only for the retained TargetAbsent tombstone.
    pub fn into_selector(self) -> abi::proc::EnvAbortCapabilityV1 {
        self.selector
    }
}

#[derive(Debug)]
pub enum InitialImageExactAbortErrorV1 {
    Failed(Error),
    ReceiptReplayPending(InitialImageAbortReceiptReplayPendingV1),
}

impl InitialImageExactAbortErrorV1 {
    pub fn into_legacy_error(self) -> Error {
        match self {
            Self::Failed(error) => error,
            Self::ReceiptReplayPending(_) => Error::WouldBlock,
        }
    }
}

impl InitialImageExactAbortReceiptV1 {
    pub fn pid(&self) -> u32 {
        self.receipt.pid
    }

    pub fn as_abi(&self) -> &abi::proc::EnvAbortReceiptV1 {
        &self.receipt
    }

    fn from_successful_syscall(receipt: abi::proc::EnvAbortReceiptV1) -> Self {
        Self { receipt }
    }

    #[cfg(test)]
    fn from_validated_test_fixture(
        proc_cap: &ProcCap,
        authority: &abi::proc::EnvAbortCapabilityV1,
        receipt: abi::proc::EnvAbortReceiptV1,
    ) -> Result<Self> {
        validate_abort_receipt(proc_cap, authority, &receipt)?;
        Ok(Self { receipt })
    }
}

/// Product-owned custody installed immediately after the Kernel returns an
/// initial-image owner and before capability grants or other fallible libOS
/// work. OrchestratorOS uses this hook to bind a pre-reserved cleanup ledger
/// slot to the exact PID; the Kernel remains policy-free.
pub trait TrackedInitialImageCreatingCustodyV1: Sized {
    fn proc(&self) -> &ProcCap;

    /// Data-only observation before abort can replace the delivery error. This
    /// cannot admit an effect, authorize cleanup or change the returned result.
    fn observe_capability_delivery_error(
        &self,
        _grant: &libos_common::namespace_plan::CapabilityGrant,
        _error: Error,
    ) {
    }

    /// Dedicated effects use the already retained exact cleanup owner. A
    /// tracked factory without this port cannot silently use generic grants.
    fn publish_iommu_binding_delegations(&self) -> Result<()> {
        Err(Error::PermissionDenied)
    }

    /// Implementations must consume their internal validated receipt into the
    /// bound cleanup state machine before returning the raw diagnostic copy.
    fn abort_exact(self) -> Result<abi::proc::EnvAbortReceiptV1>;
}

pub trait InitialImageCreateCustodyFactoryV1: Sized {
    type Tracked: TrackedInitialImageCreatingCustodyV1;

    /// Prepare optional binding cleanup storage before Kernel creation. A
    /// factory without this exact lifetime port rejects the dedicated plan.
    fn prepare_binding_cleanup(self, plan: &NamespaceProvisioningPlan) -> Result<Self> {
        if plan.iommu_bindings().is_empty() {
            Ok(self)
        } else {
            Err(Error::PermissionDenied)
        }
    }

    /// Bootstrap-only, pre-effect validation of the factory's retained lifetime
    /// owners for this final plan. A DTO or a generic factory cannot opt in.
    fn validate_prepared_bootstrap_binding_cleanup(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<()> {
        if plan.iommu_bindings().is_empty() {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }

    /// This is an infallible suffix because all capacity and recoverable
    /// validation must complete before Kernel create. An invariant failure may
    /// fail-stop/panic, in which case the raw owner's Drop quarantines the
    /// exact target; product code cannot fall back to the untracked owner.
    fn bind_created_exact(
        self,
        owner: InitialImageCreatingOwnerV1,
        plan: &NamespaceProvisioningPlan,
    ) -> Self::Tracked;
}

#[derive(Debug)]
pub enum InitialImageCreateWithPlanErrorV1 {
    Registration(InitialImageRegistrationErrorV1),
    Create(Error),
}

impl core::fmt::Debug for InitialImageCreatingOwnerV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InitialImageCreatingOwnerV1")
            .field("pid", &self.proc_cap.pid())
            .field("phase", &"CREATING")
            .finish_non_exhaustive()
    }
}

impl core::fmt::Debug for InitialImagePreparedOwnerV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InitialImagePreparedOwnerV1")
            .field("pid", &self.proc_cap.pid())
            .field("phase", &"PREPARED")
            .finish_non_exhaustive()
    }
}

impl InitialImageCreatingOwnerV1 {
    pub fn proc(&self) -> &ProcCap {
        &self.proc_cap
    }

    /// Dynamic V3 exposes its exact copyable mechanism binding. Reserved bootstrap
    /// uses the distinct Kernel bootstrap seal and therefore returns `None`;
    /// neither value grants lifecycle authority.
    pub fn binding(&self) -> Option<abi::execution_creation::ExecutionCreationBindingV1> {
        self.binding
    }

    /// Exact Kernel-minted dynamic address-space lifetime observation retained
    /// from create delivery. Reserved bootstrap targets have no dynamic
    /// lifecycle policy payload and return `None`.
    pub fn address_space_incarnation(&self) -> Option<u64> {
        self.address_space_incarnation
    }

    /// Compare with the immutable plan sealed into this create transaction.
    pub fn matches_creation_plan(&self, plan: &NamespaceProvisioningPlan) -> bool {
        #[cfg(any(test, target_arch = "aarch64"))]
        {
            libos_common::initial_image_registration::initial_image_plan_digest_v1(plan)
                == self.plan_digest
        }
        #[cfg(all(not(test), not(target_arch = "aarch64")))]
        {
            let _ = plan;
            false
        }
    }

    /// Consume `CREATING` custody and close the loader phase. An error is an
    /// unknown transition outcome; authority is not returned or retried, and
    /// Drop asks the Kernel to quarantine the exact target fail-closed.
    /// `observe` receives the actual raw Kernel status once before translation;
    /// unsupported paths do not manufacture an observation.
    pub fn mark_prepared(self, observe: impl FnOnce(isize)) -> Result<InitialImagePreparedOwnerV1> {
        #[cfg(all(not(test), target_arch = "aarch64"))]
        {
            return self.mark_prepared_with(|root| host::exo_initial_image_prepared(root, observe));
        }

        #[cfg(any(test, not(target_arch = "aarch64")))]
        {
            let _ = (self, observe);
            Err(Error::PermissionDenied)
        }
    }

    fn abort(
        self,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1> {
        #[cfg(all(not(test), target_arch = "aarch64"))]
        {
            return self.abort_with(host::exo_abort_env);
        }

        #[cfg(any(test, not(target_arch = "aarch64")))]
        {
            let _ = self;
            Err(InitialImageExactAbortErrorV1::Failed(
                Error::PermissionDenied,
            ))
        }
    }

    pub fn abort_exact(
        self,
    ) -> core::result::Result<InitialImageExactAbortReceiptV1, InitialImageExactAbortErrorV1> {
        self.abort()
            .map(InitialImageExactAbortReceiptV1::from_successful_syscall)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn mark_prepared_with<F>(mut self, prepare: F) -> Result<InitialImagePreparedOwnerV1>
    where
        F: FnOnce(&Capability) -> Result<()>,
    {
        prepare(self.proc_cap.root_authority())?;
        let prepared = InitialImagePreparedOwnerV1 {
            proc_cap: self.proc_cap.clone(),
            abort_authority: self.abort_authority,
            binding: self.binding,
            address_space_incarnation: self.address_space_incarnation,
            bootstrap_delivery_epoch: self.bootstrap_delivery_epoch,
            plan_digest: self.plan_digest,
            active: true,
        };
        self.active = false;
        Ok(prepared)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn abort_with<F>(
        mut self,
        abort: F,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1>
    where
        F: FnOnce(
            &abi::proc::EnvAbortCapabilityV1,
            &mut abi::proc::EnvAbortReceiptV1,
        ) -> Result<()>,
    {
        self.abort_active_with(abort)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn abort_active_with<F>(
        &mut self,
        abort: F,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1>
    where
        F: FnOnce(
            &abi::proc::EnvAbortCapabilityV1,
            &mut abi::proc::EnvAbortReceiptV1,
        ) -> Result<()>,
    {
        let mut receipt = abi::proc::EnvAbortReceiptV1::default();
        match abort(&self.abort_authority, &mut receipt) {
            Ok(()) => {}
            Err(Error::WouldBlock) => {
                self.active = false;
                return Err(InitialImageExactAbortErrorV1::ReceiptReplayPending(
                    InitialImageAbortReceiptReplayPendingV1 {
                        selector: self.abort_authority,
                    },
                ));
            }
            Err(error) => return Err(InitialImageExactAbortErrorV1::Failed(error)),
        }
        validate_abort_receipt(&self.proc_cap, &self.abort_authority, &receipt)
            .map_err(InitialImageExactAbortErrorV1::Failed)?;
        self.active = false;
        Ok(receipt)
    }
}

impl InitialImagePreparedOwnerV1 {
    pub fn proc(&self) -> &ProcCap {
        &self.proc_cap
    }

    /// Observe the exact retained Bootstrap delivery generation for local
    /// custody validation. This scalar does not grant commit authority.
    pub fn bootstrap_delivery_epoch(&self) -> Option<u64> {
        #[cfg(any(test, target_arch = "aarch64"))]
        {
            self.bootstrap_delivery_epoch
        }
        #[cfg(not(any(test, target_arch = "aarch64")))]
        {
            None
        }
    }

    pub fn binding(&self) -> Option<abi::execution_creation::ExecutionCreationBindingV1> {
        self.binding
    }

    pub fn address_space_incarnation(&self) -> Option<u64> {
        self.address_space_incarnation
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn build_kernel_commit_request_v1(
        &self,
        run_admission: InitialImageRunAdmissionV1,
    ) -> Result<InitialImageKernelCommitRequestV1> {
        match run_admission {
            InitialImageRunAdmissionV1::EndpointBound {
                creation_binding,
                permit,
            } => {
                if self.binding != Some(creation_binding)
                    || creation_binding.flags
                        != abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
                    || permit.creator_pid != self.abort_authority.creator_pid
                    || permit.target_pid != self.abort_authority.target_pid
                {
                    return Err(Error::PermissionDenied);
                }
                let request = abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2 {
                    version:
                        abi::execution_lifecycle::EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_VERSION_V2,
                    size: abi::execution_lifecycle::EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2,
                    abort_capability: self.abort_authority,
                    permit,
                    ..abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2::default()
                };
                abi::execution_lifecycle::validate_execution_initial_image_commit_request_v2(
                    &request,
                )
                .map_err(|_| Error::PermissionDenied)?;
                Ok(InitialImageKernelCommitRequestV1::EndpointBound(request))
            }
            InitialImageRunAdmissionV1::LocalDirect { creation_binding } => {
                if self.binding != Some(creation_binding)
                    || creation_binding.flags
                        != abi::execution_creation::EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
                {
                    return Err(Error::PermissionDenied);
                }
                let request =
                    abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1 {
                        version:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_VERSION_V1,
                        size:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1,
                        kind:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1,
                        abort_capability: self.abort_authority,
                        admission_generation: creation_binding.transaction_generation,
                        ..abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1::default()
                    };
                abi::execution_lifecycle::validate_execution_local_initial_image_commit_request_v1(
                    &request,
                )
                .map_err(|_| Error::PermissionDenied)?;
                Ok(InitialImageKernelCommitRequestV1::Local(request))
            }
            InitialImageRunAdmissionV1::Bootstrap { admission } => {
                let Some(delivery_epoch) = self.bootstrap_delivery_epoch else {
                    return Err(Error::PermissionDenied);
                };
                if self.binding.is_some()
                    || abi::proc::validate_bootstrap_initial_image_admission_v1(&admission).is_err()
                    || admission.holder_pid != self.abort_authority.creator_pid
                    || admission.expected_reserved_pid != self.abort_authority.target_pid
                {
                    return Err(Error::PermissionDenied);
                }
                let request =
                    abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1 {
                        version:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_VERSION_V1,
                        size:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1,
                        kind:
                            abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1,
                        abort_capability: self.abort_authority,
                        admission_generation: delivery_epoch,
                        ..abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1::default()
                    };
                abi::execution_lifecycle::validate_execution_local_initial_image_commit_request_v1(
                    &request,
                )
                .map_err(|_| Error::PermissionDenied)?;
                Ok(InitialImageKernelCommitRequestV1::Local(request))
            }
        }
    }

    /// Bind and publish all caller-owned protection policy while the target is
    /// still `PREPARED`, then commit the Kernel scheduling mechanism.
    ///
    /// The policy owner must complete every recoverable check in
    /// `validate_precommit_exact`, then make `bind_and_publish_infallible` an
    /// allocation-free, bounded in-place state transition. The enforced order
    /// is:
    ///
    /// 1. validate the exact plan digest while the target remains abortable,
    /// 2. validate the caller-owned policy custody,
    /// 3. publish policy through that linear custody,
    /// 4. commit the Kernel mechanism.
    ///
    /// The policy object remains live custody throughout. A validation failure
    /// first obtains exact abort evidence and then returns policy to its Drop
    /// path. A publication panic or uncertain Kernel commit also enters that
    /// Drop path, whose implementation must retain any published cleanup owner
    /// in a teardown ledger. There is no recoverable or allocating policy
    /// operation after Kernel commit.
    pub fn commit_with_prepared_namespace_acl_exact_v1<PolicyCustody>(
        self,
        plan: &NamespaceProvisioningPlan,
        acl_lease_generation: u64,
        policy_custody: PolicyCustody,
        run_admission: InitialImageRunAdmissionV1,
    ) -> Result<InitialImagePolicyCommitReceiptV1<PolicyCustody>>
    where
        PolicyCustody: InitialImagePreparedPolicyCustodyV1,
    {
        #[cfg(all(not(test), target_arch = "aarch64"))]
        {
            return self.commit_with_prepared_namespace_acl_exact_v1_with(
                plan,
                acl_lease_generation,
                policy_custody,
                run_admission,
                |request| match request {
                    InitialImageKernelCommitRequestV1::EndpointBound(request) => {
                        host::exo_commit_initial_image_v2(&request)
                    }
                    InitialImageKernelCommitRequestV1::Local(request) => {
                        host::exo_commit_local_initial_image(&request)
                    }
                },
                host::exo_abort_env,
            );
        }

        #[cfg(any(test, not(target_arch = "aarch64")))]
        {
            let _ = (
                self,
                plan,
                acl_lease_generation,
                policy_custody,
                run_admission,
            );
            Err(Error::PermissionDenied)
        }
    }

    fn abort(
        self,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1> {
        #[cfg(all(not(test), target_arch = "aarch64"))]
        {
            return self.abort_with(host::exo_abort_env);
        }

        #[cfg(any(test, not(target_arch = "aarch64")))]
        {
            let _ = self;
            Err(InitialImageExactAbortErrorV1::Failed(
                Error::PermissionDenied,
            ))
        }
    }

    pub fn abort_exact(
        self,
    ) -> core::result::Result<InitialImageExactAbortReceiptV1, InitialImageExactAbortErrorV1> {
        self.abort()
            .map(InitialImageExactAbortReceiptV1::from_successful_syscall)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn commit_with_prepared_namespace_acl_exact_v1_with<PolicyCustody, FCommit, FAbort>(
        mut self,
        plan: &NamespaceProvisioningPlan,
        acl_lease_generation: u64,
        mut policy_custody: PolicyCustody,
        run_admission: InitialImageRunAdmissionV1,
        commit: FCommit,
        abort: FAbort,
    ) -> Result<InitialImagePolicyCommitReceiptV1<PolicyCustody>>
    where
        PolicyCustody: InitialImagePreparedPolicyCustodyV1,
        FCommit: FnOnce(InitialImageKernelCommitRequestV1) -> Result<()>,
        FAbort: FnOnce(
            &abi::proc::EnvAbortCapabilityV1,
            &mut abi::proc::EnvAbortReceiptV1,
        ) -> Result<()>,
    {
        let kernel_commit_request = self.build_kernel_commit_request_v1(run_admission)?;
        let bootstrap_delivery_epoch = match &kernel_commit_request {
            InitialImageKernelCommitRequestV1::Local(request)
                if request.kind == abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1 =>
                Some(request.admission_generation),
            _ => None,
        };
        let exact_plan_digest =
            libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let policy_identity_matches = exact_plan_digest == self.plan_digest;
        if !policy_identity_matches {
            match self.abort_active_with(abort) {
                Ok(receipt) => policy_custody.finish_after_confirmed_abort(
                    InitialImageExactAbortReceiptV1::from_successful_syscall(receipt),
                ),
                Err(InitialImageExactAbortErrorV1::ReceiptReplayPending(pending)) => {
                    policy_custody.retain_abort_receipt_replay_pending_infallible(pending);
                    return Err(Error::WouldBlock);
                }
                Err(InitialImageExactAbortErrorV1::Failed(error)) => return Err(error),
            }
            return Err(Error::PermissionDenied);
        }

        if let Err(validation_error) = policy_custody.validate_precommit_exact(
            &self.proc_cap,
            plan,
            exact_plan_digest,
            acl_lease_generation,
        ) {
            match self.abort_active_with(abort) {
                Ok(receipt) => policy_custody.finish_after_confirmed_abort(
                    InitialImageExactAbortReceiptV1::from_successful_syscall(receipt),
                ),
                Err(InitialImageExactAbortErrorV1::ReceiptReplayPending(pending)) => {
                    policy_custody.retain_abort_receipt_replay_pending_infallible(pending);
                    return Err(Error::WouldBlock);
                }
                Err(InitialImageExactAbortErrorV1::Failed(error)) => return Err(error),
            }
            return Err(validation_error);
        }

        policy_custody.bind_and_publish_infallible(
            &self.proc_cap,
            exact_plan_digest,
            bootstrap_delivery_epoch,
        );
        // The Bootstrap hook has retained sticky Unknown. No fallible or
        // panicking work may intervene before disarming precommit Drop/620.
        if bootstrap_delivery_epoch.is_some() {
            self.active = false;
        }
        commit(kernel_commit_request)?;
        self.active = false;
        Ok(InitialImagePolicyCommitReceiptV1 {
            proc_cap: self.proc_cap.clone(),
            policy_custody,
            bootstrap_publication: bootstrap_delivery_epoch.map(|delivery_epoch| {
                BootstrapInitialImageKernelPublicationV1 {
                    target_pid: self.proc_cap.pid(),
                    delivery_epoch,
                }
            }),
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn abort_with<F>(
        mut self,
        abort: F,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1>
    where
        F: FnOnce(
            &abi::proc::EnvAbortCapabilityV1,
            &mut abi::proc::EnvAbortReceiptV1,
        ) -> Result<()>,
    {
        self.abort_active_with(abort)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn abort_active_with<F>(
        &mut self,
        abort: F,
    ) -> core::result::Result<abi::proc::EnvAbortReceiptV1, InitialImageExactAbortErrorV1>
    where
        F: FnOnce(
            &abi::proc::EnvAbortCapabilityV1,
            &mut abi::proc::EnvAbortReceiptV1,
        ) -> Result<()>,
    {
        let mut receipt = abi::proc::EnvAbortReceiptV1::default();
        match abort(&self.abort_authority, &mut receipt) {
            Ok(()) => {}
            Err(Error::WouldBlock) => {
                self.active = false;
                return Err(InitialImageExactAbortErrorV1::ReceiptReplayPending(
                    InitialImageAbortReceiptReplayPendingV1 {
                        selector: self.abort_authority,
                    },
                ));
            }
            Err(error) => return Err(InitialImageExactAbortErrorV1::Failed(error)),
        }
        validate_abort_receipt(&self.proc_cap, &self.abort_authority, &receipt)
            .map_err(InitialImageExactAbortErrorV1::Failed)?;
        self.active = false;
        Ok(receipt)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn quarantine_initial_image_or_fail_stop_v1(authority: &abi::proc::EnvAbortCapabilityV1) {
    host::exo_initial_image_quarantine(authority).unwrap_or_else(|error| {
        panic!(
            "initial-image quarantine failed for exact target {}: {error:?}",
            authority.target_pid
        )
    });
}

impl Drop for InitialImageCreatingOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        #[cfg(any(test, target_arch = "aarch64"))]
        quarantine_initial_image_or_fail_stop_v1(&self.abort_authority);
        #[cfg(not(any(test, target_arch = "aarch64")))]
        panic!("active initial-image creating owner has no quarantine mechanism on this target");
    }
}

impl Drop for InitialImagePreparedOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        #[cfg(any(test, target_arch = "aarch64"))]
        quarantine_initial_image_or_fail_stop_v1(&self.abort_authority);
        #[cfg(not(any(test, target_arch = "aarch64")))]
        panic!("active initial-image prepared owner has no quarantine mechanism on this target");
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn validate_abort_receipt(
    proc_cap: &ProcCap,
    authority: &abi::proc::EnvAbortCapabilityV1,
    receipt: &abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    validate_abort_receipt_for_selector(authority, receipt)?;
    if authority.target_pid != proc_cap.pid()
        || receipt.pid != proc_cap.pid()
        || receipt.root_res_id != proc_cap.root_authority().res_id
    {
        return Err(Error::IOError);
    }
    Ok(())
}

fn validate_abort_receipt_for_selector(
    authority: &abi::proc::EnvAbortCapabilityV1,
    receipt: &abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    let page_tables_reclaimed = receipt.page_tables_reclaimed;
    if authority.version != abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1
        || !abi::proc::exact_pid_identity_is_valid_v1(authority.target_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(authority.creator_pid)
        || authority.creator_pid == authority.target_pid
        || authority.reserved0 != 0
        || authority.root == 0
        || authority.root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0
        || authority.token.res_id
            != abi::capability::ResId::make(
                abi::proc::ENV_ABORT_RESOURCE_TYPE,
                authority.target_pid,
            )
            .0
        || authority.token.rights != abi::capability::Rights::A.bits()
        || authority.token.mac == 0
        || receipt.version != abi::proc::ENV_ABORT_RECEIPT_VERSION_V1
        || receipt.pid != authority.target_pid
        || receipt.root_res_id
            != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, authority.target_pid)
                .0
        || receipt.root != authority.root
        || receipt.expected_high_leaf_count != receipt.cleared_high_leaf_count
        || receipt.proc_mem_removed != 1
        || page_tables_reclaimed > 1
        || (receipt.shared_root_remaining == 0) != (page_tables_reclaimed == 1)
        || receipt.reserved0 != [0; 6]
    {
        return Err(Error::IOError);
    }
    Ok(())
}

/// Reconcile one retained TargetAbsent receipt without re-running abort.
/// `WouldBlock` preserves the selector in the caller's cleanup ledger; every
/// other error remains fail-closed and cannot create new lifecycle authority.
pub fn reconcile_initial_image_abort_receipt_exact(
    selector: &abi::proc::EnvAbortCapabilityV1,
) -> Result<InitialImageExactAbortReceiptV1> {
    // Reject malformed copyable selectors before crossing into the host ABI.
    let mut receipt = abi::proc::EnvAbortReceiptV1::default();
    if selector.version != abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1
        || !abi::proc::exact_pid_identity_is_valid_v1(selector.target_pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(selector.creator_pid)
        || selector.creator_pid == selector.target_pid
        || selector.reserved0 != 0
        || selector.root == 0
        || selector.root % abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 != 0
    {
        return Err(Error::PermissionDenied);
    }
    host::exo_abort_env_reconcile(selector, &mut receipt)?;
    validate_abort_receipt_for_selector(selector, &receipt)?;
    Ok(InitialImageExactAbortReceiptV1::from_successful_syscall(
        receipt,
    ))
}

#[cfg(any(test, target_arch = "aarch64"))]
fn initial_image_owner_from_result(
    request: &abi::proc::EnvCreateRequestV3,
    created: abi::proc::EnvCreateResultV3,
    plan_digest: abi::proof::Digest256,
) -> Result<InitialImageCreatingOwnerV1> {
    // Product delivery validation and request-keyed TargetAbsent
    // reconciliation happen in linux_compat before this boundary. Never turn
    // an unvalidated result PID or abort field into linear libOS custody.
    abi::proc::validate_env_create_result_v3(request, &created).map_err(|_| Error::IOError)?;
    let proc_cap = ProcCap::from_validated_kernel_result(
        created.pid,
        Capability {
            res_id: created.root.res_id,
            rights: created.root.rights,
            mac: created.root.mac,
        },
    )?;
    let owner = InitialImageCreatingOwnerV1 {
        proc_cap,
        abort_authority: created.abort,
        binding: Some(created.binding),
        address_space_incarnation: Some(created.address_space_incarnation),
        bootstrap_delivery_epoch: None,
        plan_digest,
        active: true,
    };
    Ok(owner)
}

#[cfg(any(test, target_arch = "aarch64"))]
fn bootstrap_initial_image_owner_from_delivery(
    creator_pid: u32,
    expected_pid: u32,
    delivery: abi::proc::BootstrapInitialImageDeliveryV1,
    plan_digest: abi::proof::Digest256,
) -> Result<InitialImageCreatingOwnerV1> {
    abi::proc::validate_bootstrap_initial_image_delivery_v1(
        &delivery,
        delivery.delivery_epoch,
        creator_pid,
        expected_pid,
    )
    .map_err(|_| Error::IOError)?;
    let created = delivery.result;
    let root = created.root;
    let abort = created.abort;
    let proc_cap = ProcCap::from_validated_kernel_result(
        created.pid,
        Capability {
            res_id: root.res_id,
            rights: root.rights,
            mac: root.mac,
        },
    )?;
    let owner = InitialImageCreatingOwnerV1 {
        proc_cap,
        abort_authority: abort,
        binding: None,
        address_space_incarnation: None,
        bootstrap_delivery_epoch: Some(delivery.delivery_epoch),
        plan_digest,
        active: true,
    };
    Ok(owner)
}

#[cfg(test)]
fn create_bootstrap_initial_image_with_plan_with<FCreate, FGrant, FAbort>(
    creator_pid: u32,
    admission: &abi::proc::BootstrapInitialImageAdmissionV1,
    plan: &NamespaceProvisioningPlan,
    mut create_env: FCreate,
    mut grant_cap: FGrant,
    mut abort: FAbort,
) -> Result<InitialImageCreatingOwnerV1>
where
    FCreate: FnMut(
        &abi::proc::BootstrapInitialImageAdmissionV1,
        Option<&NamespaceConfig>,
    ) -> Result<abi::proc::BootstrapInitialImageDeliveryV1>,
    FGrant: FnMut(u32, &Capability, abi::capability::CapabilityDomain) -> Result<()>,
    FAbort:
        FnMut(&abi::proc::EnvAbortCapabilityV1, &mut abi::proc::EnvAbortReceiptV1) -> Result<()>,
{
    if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) {
        return Err(Error::InvalidArgument);
    }
    abi::proc::validate_bootstrap_initial_image_admission_v1(admission)
        .map_err(|_| Error::InvalidArgument)?;
    if admission.holder_pid != creator_pid {
        return Err(Error::PermissionDenied);
    }
    let cfg = plan.namespace_config();
    if !initial_image_namespace_is_valid_v1(cfg) {
        return Err(Error::InvalidArgument);
    }
    let expected_pid = plan
        .bootstrap_reserved_target_pid()
        .filter(|pid| *pid == admission.expected_reserved_pid)
        .ok_or(Error::InvalidArgument)?;
    let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
    let created = create_env(admission, Some(&cfg))?;
    let owner = bootstrap_initial_image_owner_from_delivery(
        creator_pid,
        expected_pid,
        created,
        plan_digest,
    )?;

    for grant in plan
        .capabilities()
        .iter()
        .chain(plan.optional_capabilities().iter())
    {
        if let Err(grant_error) = grant_cap(owner.proc().pid(), &grant.capability, grant.domain) {
            return match owner.abort_with(&mut abort) {
                Ok(_) => Err(grant_error),
                Err(abort_error) => Err(abort_error.into_legacy_error()),
            };
        }
    }

    Ok(owner)
}

#[cfg(test)]
fn create_initial_image_with_plan_with<FCreate, FGrant, FAbort>(
    request: &abi::proc::EnvCreateRequestV3,
    plan: &NamespaceProvisioningPlan,
    mut create_env: FCreate,
    mut grant_cap: FGrant,
    mut abort: FAbort,
) -> Result<InitialImageCreatingOwnerV1>
where
    FCreate: FnMut(
        &abi::proc::EnvCreateRequestV3,
        Option<&NamespaceConfig>,
    ) -> Result<abi::proc::EnvCreateResultV3>,
    FGrant: FnMut(u32, &Capability, abi::capability::CapabilityDomain) -> Result<()>,
    FAbort:
        FnMut(&abi::proc::EnvAbortCapabilityV1, &mut abi::proc::EnvAbortReceiptV1) -> Result<()>,
{
    abi::proc::validate_env_create_request_v3(request).map_err(|_| Error::InvalidArgument)?;
    let cfg = plan.namespace_config();
    if !initial_image_namespace_is_valid_v1(cfg) {
        return Err(Error::InvalidArgument);
    }
    let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
    let created = create_env(request, Some(&cfg))?;
    let owner = initial_image_owner_from_result(request, created, plan_digest)?;

    for grant in plan
        .capabilities()
        .iter()
        .chain(plan.optional_capabilities().iter())
    {
        if let Err(grant_error) = grant_cap(owner.proc().pid(), &grant.capability, grant.domain) {
            return match owner.abort_with(&mut abort) {
                Ok(_) => Err(grant_error),
                Err(abort_error) => Err(abort_error.into_legacy_error()),
            };
        }
    }

    Ok(owner)
}

/// Create one dynamic initial image and transfer it into caller cleanup
/// custody before publishing any capability grant.
///
/// `registration`, `plan`, and `factory` enter IOOS together. The raw V3
/// request is constructed privately and submitted before this call can return;
/// no callback, accessor, or detachable request custody exists.
///
/// `factory.bind_created_exact` is an infallible suffix after it consumes
/// `owner`: product callers pre-reserve bounded ledger capacity before entering
/// this API, then bind the returned exact PID into that reservation. A grant
/// failure consumes the tracked owner, so an unknown abort outcome remains in
/// caller cleanup custody instead of disappearing inside IOOS.
#[cfg(all(not(test), target_arch = "aarch64"))]
fn deliver_initial_image_capability(
    proc: &ProcCap,
    grant: &libos_common::namespace_plan::CapabilityGrant,
    input_digest: abi::proof::Digest256,
) -> Result<()> {
    if let Some(preview) = grant.readonly_target {
        if grant.domain != abi::capability::CapabilityDomain::GENERIC {
            return Err(Error::PermissionDenied);
        }
        libos_common::initial_image_readonly::publish(
            grant.capability,
            preview,
            *proc.root_authority(),
            input_digest,
        )
        .map(|_| ())
        .map_err(|_| Error::PermissionDenied)
    } else {
        cap::grant_with_domain(proc.pid(), &grant.capability, grant.domain)
    }
}

pub fn create_initial_image_with_plan_tracked<Factory>(
    registration: InitialImageRegistrationInputV1<'_>,
    plan: &NamespaceProvisioningPlan,
    bootinfo: InitialImageBootInfoV1,
    factory: Factory,
) -> core::result::Result<Factory::Tracked, InitialImageCreateWithPlanErrorV1>
where
    Factory: InitialImageCreateCustodyFactoryV1,
{
    bootinfo
        .validate_dynamic_plan(plan)
        .map_err(InitialImageCreateWithPlanErrorV1::Create)?;
    let request = build_initial_image_create_request_v3(&registration, plan, bootinfo.digest())
        .map_err(InitialImageCreateWithPlanErrorV1::Registration)?;
    abi::proc::validate_env_create_request_v3(&request)
        .map_err(|_| InitialImageCreateWithPlanErrorV1::Create(Error::InvalidArgument))?;

    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        let input_bootinfo_digest = bootinfo.digest();
        let cfg = plan.namespace_config();
        let plan_digest =
            libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let created =
            host::exo_create_env_v3_with_inputs(&request, Some(&cfg), bootinfo.as_bytes())
                .map_err(InitialImageCreateWithPlanErrorV1::Create)?;
        let owner = initial_image_owner_from_result(&request, created, plan_digest)
            .map_err(InitialImageCreateWithPlanErrorV1::Create)?;
        let tracked = factory.bind_created_exact(owner, plan);
        if !plan.iommu_bindings().is_empty() {
            if let Err(error) = tracked.publish_iommu_binding_delegations() {
                return match tracked.abort_exact() {
                    Ok(_) => Err(InitialImageCreateWithPlanErrorV1::Create(error)),
                    Err(abort_error) => Err(InitialImageCreateWithPlanErrorV1::Create(abort_error)),
                };
            }
        }
        for grant in plan
            .capabilities()
            .iter()
            .chain(plan.optional_capabilities().iter())
        {
            if let Err(grant_error) =
                deliver_initial_image_capability(tracked.proc(), grant, input_bootinfo_digest)
            {
                tracked.observe_capability_delivery_error(grant, grant_error);
                return match tracked.abort_exact() {
                    Ok(_) => Err(InitialImageCreateWithPlanErrorV1::Create(grant_error)),
                    Err(abort_error) => Err(InitialImageCreateWithPlanErrorV1::Create(abort_error)),
                };
            }
        }
        return Ok(tracked);
    }

    #[cfg(any(test, not(target_arch = "aarch64")))]
    {
        let _ = (request, plan, bootinfo, factory);
        Err(InitialImageCreateWithPlanErrorV1::Create(
            Error::PermissionDenied,
        ))
    }
}

/// Reserved-service counterpart to
/// [`create_initial_image_with_plan_tracked`]. The typed bootstrap seal is
/// unchanged; only libOS cleanup custody is installed before grants.
pub fn create_bootstrap_initial_image_with_plan_tracked<Factory>(
    admission: abi::proc::BootstrapInitialImageAdmissionV1,
    plan: &NamespaceProvisioningPlan,
    bootinfo: InitialImageBootInfoV1,
    factory: Factory,
) -> Result<Factory::Tracked>
where
    Factory: InitialImageCreateCustodyFactoryV1,
{
    let factory = factory.prepare_binding_cleanup(plan)?;
    bootinfo.validate_prepared_bootstrap_plan(plan, &factory)?;
    if bootinfo.reserved_pid != Some(admission.expected_reserved_pid) {
        return Err(Error::PermissionDenied);
    }
    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        let input_bootinfo_digest = bootinfo.digest();
        let creator_pid = ::kagiroi_rt::process::getpid().map_err(|_| Error::PermissionDenied)?;
        if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid) {
            return Err(Error::InvalidArgument);
        }
        abi::proc::validate_bootstrap_initial_image_admission_v1(&admission)
            .map_err(|_| Error::InvalidArgument)?;
        if admission.holder_pid != creator_pid {
            return Err(Error::PermissionDenied);
        }
        let cfg = plan.namespace_config();
        if !initial_image_namespace_is_valid_v1(cfg) {
            return Err(Error::InvalidArgument);
        }
        let expected_pid = plan
            .bootstrap_reserved_target_pid()
            .filter(|pid| *pid == admission.expected_reserved_pid)
            .ok_or(Error::InvalidArgument)?;
        let plan_digest =
            libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let created = host::exo_create_bootstrap_initial_image(
            &admission,
            Some(&cfg),
            bootinfo.as_bytes(),
            bootinfo.initial_export(),
        )?;
        let owner = bootstrap_initial_image_owner_from_delivery(
            creator_pid,
            expected_pid,
            created,
            plan_digest,
        )?;
        let tracked = factory.bind_created_exact(owner, plan);
        if !plan.iommu_bindings().is_empty() {
            if let Err(error) = tracked.publish_iommu_binding_delegations() {
                return match tracked.abort_exact() {
                    Ok(_) => Err(error),
                    Err(abort_error) => Err(abort_error),
                };
            }
        }
        for grant in plan
            .capabilities()
            .iter()
            .chain(plan.optional_capabilities().iter())
        {
            if let Err(grant_error) =
                deliver_initial_image_capability(tracked.proc(), grant, input_bootinfo_digest)
            {
                tracked.observe_capability_delivery_error(grant, grant_error);
                return match tracked.abort_exact() {
                    Ok(_) => Err(grant_error),
                    Err(abort_error) => Err(abort_error),
                };
            }
        }
        return Ok(tracked);
    }

    #[cfg(any(test, not(target_arch = "aarch64")))]
    {
        let _ = (admission, plan, bootinfo, factory);
        Err(Error::PermissionDenied)
    }
}

/// Legacy implicit creation is not permitted to bypass V3.
pub fn create_with_namespace(ns: Option<&NamespaceConfig>) -> Result<ProcCap> {
    let _ = ns;
    Err(Error::IOError)
}

pub fn create() -> Result<ProcCap> {
    Err(Error::IOError)
}

/// Legacy implicit plan creation is fail-closed. Call
/// [`create_initial_image_with_plan_tracked`] with exact registration facts,
/// the final plan, and tracked cleanup custody instead.
pub fn create_with_plan(plan: &NamespaceProvisioningPlan) -> Result<ProcCap> {
    let _ = plan;
    Err(Error::IOError)
}

/// optional capability を best-effort で付与する。
#[cfg(not(test))]
pub fn grant_optional_caps_with<F>(pid: u32, plan: &NamespaceProvisioningPlan, mut on_error: F)
where
    F: FnMut(&libos_common::namespace_plan::CapabilityGrant, Error),
{
    for grant in plan.optional_capabilities() {
        if let Err(err) = cap::grant_with_domain(pid, &grant.capability, grant.domain) {
            on_error(grant, err);
        }
    }
}

#[cfg(test)]
pub fn grant_optional_caps_with<F>(_pid: u32, _plan: &NamespaceProvisioningPlan, _on_error: F)
where
    F: FnMut(&libos_common::namespace_plan::CapabilityGrant, Error),
{
}

/// 指定 PID の namespace 情報を取得
#[cfg(not(test))]
pub fn namespace(pid: u32) -> Result<NamespaceConfig> {
    host::exo_namespace_query(pid)
}

#[cfg(test)]
pub fn namespace(_pid: u32) -> Result<NamespaceConfig> {
    Err(libos_common::Error::IOError)
}

/// プロセスのページマップを設定
pub fn map_page(p: &ProcCap, cap: &Capability, v: *mut u8, perm: PagePerm) -> Result<()> {
    let exact_target = p.bind_exact_mapping_target(p.pid())?;
    exact_target.revalidate_exact()?;
    host::exo_map_page(exact_target.root_authority(), cap, v as usize, perm.into())
}

/// エントリポイントとスタックを設定
pub fn set_entry(p: &ProcCap, entry: usize, stack: usize) -> Result<()> {
    let exact_target = p.bind_exact_mapping_target(p.pid())?;
    exact_target.revalidate_exact()?;
    host::exo_set_entry(exact_target.root_authority(), entry, stack)
}

/// プロセス終了を待機
pub fn wait(pid: u32, nohang: bool) -> Result<Option<i32>> {
    host::waitpid(pid, nohang)
}

/// プロセスを強制終了
pub fn kill(pid: u32) -> Result<()> {
    host::exo_kill(pid)
}

/// Borrow-based abort cannot own creator custody and is therefore permanently
/// fail-closed. Consume an initial-image owner with its `abort` method.
pub fn abort(_proc_cap: &ProcCap) -> Result<abi::proc::EnvAbortReceiptV1> {
    Err(Error::PermissionDenied)
}

/// Borrow-based commit cannot own creator custody and is therefore
/// permanently fail-closed. Consume [`InitialImagePreparedOwnerV1`] instead.
pub fn commit(_proc_cap: &ProcCap) -> Result<()> {
    Err(Error::PermissionDenied)
}

#[cfg(test)]
mod prelude_api_tests {
    use super::*;
    use abi::capability::CapabilityDomain;
    use abi::execution_creation::{
        EXECUTION_CREATION_ABI_VERSION_V1, EXECUTION_CREATION_BINDING_SIZE_V1,
        ExecutionCreationBindingV1,
    };
    use abi::proc::{
        ENV_ABORT_CAPABILITY_VERSION_V1, ENV_ABORT_RESOURCE_TYPE, ENV_CREATE_REQUEST_SIZE_V3,
        ENV_CREATE_REQUEST_VERSION_V3, ENV_CREATE_RESULT_SIZE_V3, ENV_CREATE_RESULT_VERSION_V3,
        ENV_ROOT_CAPABILITY_RIGHTS_V1, ENV_ROOT_RESOURCE_TYPE, EnvAbortCapabilityV1,
        EnvAbortReceiptV1, EnvCreateRequestV3, EnvCreateResultV3, PID_INDEX_BITS_V1,
        PID_RESERVED_SERVICE_BOUND_V1,
    };
    use abi::proof::TraceId128;
    use abi::proof::{Correlation128, Digest256};
    use abi::spawn::ImageKind;
    use libos_common::initial_image_registration::initial_image_resolved_bytes_digest_v1;

    macro_rules! assert_not_impl_any {
        ($type:ty: $($trait:path),+ $(,)?) => {
            const _: fn() = || {
                trait AmbiguousIfImpl<A> {
                    fn some_item() {}
                }
                impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
                $(
                    {
                        #[allow(dead_code)]
                        struct Invalid;
                        impl<T: ?Sized + $trait> AmbiguousIfImpl<Invalid> for T {}
                    }
                )+
                let _ = <$type as AmbiguousIfImpl<_>>::some_item;
            };
        };
    }

    assert_not_impl_any!(InitialImageCreatingOwnerV1: Clone, Copy);
    assert_not_impl_any!(InitialImagePreparedOwnerV1: Clone, Copy);
    assert_not_impl_any!(InitialImageExactAbortReceiptV1: Clone, Copy);
    assert_not_impl_any!(BootstrapInitialImageKernelPublicationV1: Clone, Copy);
    assert_not_impl_any!(InitialImageRegistrationInputV1<'static>: Clone, Copy);

    fn dynamic_pid(slot: u32, generation: u32) -> u32 {
        (generation << PID_INDEX_BITS_V1) | slot
    }

    fn request_v3() -> EnvCreateRequestV3 {
        EnvCreateRequestV3 {
            version: ENV_CREATE_REQUEST_VERSION_V3,
            size: ENV_CREATE_REQUEST_SIZE_V3,
            flags: abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            initiator_pid: 1,
            endpoint_lease: abi::proc::SpawnEndpointLeaseV1 {
                version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
                size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
                endpoint_pid: 1,
                generation: 9,
                token: abi::capability::CapToken {
                    res_id: abi::capability::ResId::make(
                        abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                        1,
                    )
                    .0,
                    rights: abi::capability::Rights::S.bits(),
                    mac: 0x7788,
                },
            },
            registration_nonce: Correlation128::from_bytes([0x5a; 16]),
            registration_digest: Digest256::from_bytes([0xa5; 32]),
            ..EnvCreateRequestV3::default()
        }
    }

    fn result_v3(request: EnvCreateRequestV3) -> EnvCreateResultV3 {
        let pid = dynamic_pid(PID_RESERVED_SERVICE_BOUND_V1 as u32, 4);
        let target_root = 0x4000;
        EnvCreateResultV3 {
            version: ENV_CREATE_RESULT_VERSION_V3,
            size: ENV_CREATE_RESULT_SIZE_V3,
            flags: request.flags,
            pid,
            root: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0,
                rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 0x1234,
            },
            abort: EnvAbortCapabilityV1 {
                version: ENV_ABORT_CAPABILITY_VERSION_V1,
                creator_pid: request.initiator_pid,
                target_pid: pid,
                root: target_root,
                token: abi::capability::CapToken {
                    res_id: abi::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, pid).0,
                    rights: abi::capability::Rights::A.bits(),
                    mac: 0x5678,
                },
                ..EnvAbortCapabilityV1::default()
            },
            binding: ExecutionCreationBindingV1 {
                version: EXECUTION_CREATION_ABI_VERSION_V1,
                size: EXECUTION_CREATION_BINDING_SIZE_V1,
                flags: request.flags,
                transaction_generation: 7,
                target_pid: pid,
                initiator_pid: request.initiator_pid,
                target_root,
                target_address_revision: 11,
                endpoint_pid: request.endpoint_lease.endpoint_pid,
                endpoint_binding_generation: request.endpoint_lease.generation,
                registration_nonce: request.registration_nonce,
                registration_digest: request.registration_digest,
                ..ExecutionCreationBindingV1::default()
            },
            address_space_incarnation: 13,
            ..EnvCreateResultV3::default()
        }
    }

    fn reserved_plan(pid: u32) -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(pid)
            .expect("valid reserved service target");
        plan
    }

    fn bootstrap_admission(
        holder_pid: u32,
        expected_reserved_pid: u32,
    ) -> abi::proc::BootstrapInitialImageAdmissionV1 {
        abi::proc::BootstrapInitialImageAdmissionV1 {
            version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
            size: abi::proc::BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1,
            holder_pid,
            expected_reserved_pid,
            endpoint_lease: abi::proc::SpawnEndpointLeaseV1 {
                version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
                size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
                endpoint_pid: holder_pid,
                generation: 9,
                token: abi::capability::CapToken {
                    res_id: abi::capability::ResId::make(
                        abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                        holder_pid,
                    )
                    .0,
                    rights: abi::capability::Rights::S.bits(),
                    mac: 0x9988,
                },
            },
            ..abi::proc::BootstrapInitialImageAdmissionV1::default()
        }
    }

    fn bootstrap_result(creator_pid: u32, pid: u32) -> abi::proc::BootstrapInitialImageResultV1 {
        let target_root = 0x5000;
        abi::proc::BootstrapInitialImageResultV1 {
            version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_RESULT_VERSION_V1,
            pid,
            root: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0,
                rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 0x4321,
            },
            abort: EnvAbortCapabilityV1 {
                version: ENV_ABORT_CAPABILITY_VERSION_V1,
                creator_pid,
                target_pid: pid,
                root: target_root,
                token: abi::capability::CapToken {
                    res_id: abi::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, pid).0,
                    rights: abi::capability::Rights::A.bits(),
                    mac: 0x8765,
                },
                ..EnvAbortCapabilityV1::default()
            },
        }
    }

    fn bootstrap_delivery(
        creator_pid: u32,
        pid: u32,
    ) -> abi::proc::BootstrapInitialImageDeliveryV1 {
        abi::proc::BootstrapInitialImageDeliveryV1 {
            version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_VERSION_V1,
            size: abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1,
            delivery_epoch: 17,
            result: bootstrap_result(creator_pid, pid),
            ..abi::proc::BootstrapInitialImageDeliveryV1::default()
        }
    }

    fn complete_abort_receipt(result: &EnvCreateResultV3) -> EnvAbortReceiptV1 {
        EnvAbortReceiptV1 {
            version: abi::proc::ENV_ABORT_RECEIPT_VERSION_V1,
            pid: result.pid,
            root_res_id: result.root.res_id,
            shared_root_remaining: 0,
            root: result.abort.root,
            expected_high_leaf_count: 3,
            cleared_high_leaf_count: 3,
            proc_mem_removed: 1,
            page_tables_reclaimed: 1,
            ..EnvAbortReceiptV1::default()
        }
    }

    fn complete_bootstrap_abort_receipt(
        result: &abi::proc::BootstrapInitialImageResultV1,
    ) -> EnvAbortReceiptV1 {
        let root = result.root;
        let abort = result.abort;
        EnvAbortReceiptV1 {
            version: abi::proc::ENV_ABORT_RECEIPT_VERSION_V1,
            pid: result.pid,
            root_res_id: root.res_id,
            shared_root_remaining: 0,
            root: abort.root,
            expected_high_leaf_count: 2,
            cleared_high_leaf_count: 2,
            proc_mem_removed: 1,
            page_tables_reclaimed: 1,
            ..EnvAbortReceiptV1::default()
        }
    }

    fn owner_v3() -> InitialImageCreatingOwnerV1 {
        let request = request_v3();
        let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(
            &NamespaceProvisioningPlan::root(),
        );
        initial_image_owner_from_result(&request, result_v3(request), plan_digest)
            .expect("valid V3 owner")
    }

    fn endpoint_run_admission(
        prepared: &InitialImagePreparedOwnerV1,
    ) -> InitialImageRunAdmissionV1 {
        let creation_binding = prepared.binding().expect("dynamic creation binding");
        InitialImageRunAdmissionV1::EndpointBound {
            creation_binding,
            permit: abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1 {
                version: abi::execution_lifecycle::EXECUTION_LIFECYCLE_ABI_VERSION_V1,
                size: abi::execution_lifecycle::EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
                operation: abi::execution_lifecycle::ExecutionLifecycleOperationV1::InitialProcess
                    as u16,
                slot_index: 0,
                creator_pid: creation_binding.initiator_pid,
                target_pid: creation_binding.target_pid,
                endpoint_pid: 2,
                slot_generation: 19,
                binding_generation: 23,
                endpoint_delivery_generation: 29,
                permit_generation: 31,
                creator_delivery_generation: 37,
                offer_digest: Digest256::from_bytes([0x51; 32]),
                permit_digest: Digest256::from_bytes([0x61; 32]),
                ..abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1::default()
            },
        }
    }

    fn kernel_commit_target_pid(request: &InitialImageKernelCommitRequestV1) -> u32 {
        match request {
            InitialImageKernelCommitRequestV1::EndpointBound(request) => {
                request.abort_capability.target_pid
            }
            InitialImageKernelCommitRequestV1::Local(request) => {
                request.abort_capability.target_pid
            }
        }
    }

    struct TestPolicyProbeV1 {
        validation_calls: std::cell::Cell<u32>,
        published: std::cell::Cell<bool>,
    }

    struct TestPolicyCustodyV1 {
        prepared_acl: Option<fs::PreparedNamespaceAclOwner>,
        cleanup_acl: Option<fs::NamespaceAclCleanupOwnerV1>,
        scope: fs::NamespaceAclScopeV1,
        probe: std::rc::Rc<TestPolicyProbeV1>,
        forced_validation_error: Option<Error>,
    }

    impl TestPolicyCustodyV1 {
        fn probe(&self) -> std::rc::Rc<TestPolicyProbeV1> {
            self.probe.clone()
        }

        fn force_validation_error(&mut self, error: Error) {
            self.forced_validation_error = Some(error);
        }

        fn reclaim_after_simulated_exact_target_teardown(mut self) {
            let owner = self.cleanup_acl.take().expect("published cleanup owner");
            match owner.reclaim_after_target_teardown_exact(self.scope) {
                fs::NamespaceAclCleanupAttemptV1::Reclaimed(_) => {}
                fs::NamespaceAclCleanupAttemptV1::Retained { owner, error } => {
                    self.cleanup_acl = Some(owner);
                    panic!("exact test cleanup retained unexpectedly: {error:?}");
                }
            }
        }
    }

    impl InitialImagePreparedPolicyCustodyV1 for TestPolicyCustodyV1 {
        fn validate_precommit_exact(
            &self,
            _proc_cap: &ProcCap,
            _plan: &NamespaceProvisioningPlan,
            exact_plan_digest: Digest256,
            acl_lease_generation: u64,
        ) -> Result<()> {
            self.probe
                .validation_calls
                .set(self.probe.validation_calls.get().saturating_add(1));
            if let Some(error) = self.forced_validation_error {
                return Err(error);
            }
            if exact_plan_digest != self.scope.plan_digest()
                || acl_lease_generation != self.scope.lease_generation()
            {
                return Err(Error::PermissionDenied);
            }
            self.prepared_acl
                .as_ref()
                .ok_or(Error::PermissionDenied)?
                .validate_prepared_exact(self.scope)
                .map_err(|_| Error::PermissionDenied)
        }

        fn bind_and_publish_infallible(
            &mut self,
            _proc_cap: &ProcCap,
            exact_plan_digest: Digest256,
            _bootstrap_delivery_epoch: Option<u64>,
        ) {
            assert_eq!(exact_plan_digest, self.scope.plan_digest());
            let prepared = self
                .prepared_acl
                .take()
                .expect("prevalidated prepared ACL custody");
            self.cleanup_acl = Some(match prepared.publish() {
                fs::PreparedNamespaceAclTransitionAttemptV1::Published(owner) => owner,
                fs::PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                    self.prepared_acl = Some(owner);
                    panic!("prevalidated publish failed: {error:?}")
                }
                fs::PreparedNamespaceAclTransitionAttemptV1::Aborted
                | fs::PreparedNamespaceAclTransitionAttemptV1::Quarantined(_) => {
                    panic!("prevalidated publish returned the wrong transition")
                }
            });
            self.probe.published.set(true);
        }

        fn retain_abort_receipt_replay_pending_infallible(
            &mut self,
            pending: InitialImageAbortReceiptReplayPendingV1,
        ) {
            let _selector = pending.into_selector();
        }
    }

    impl Drop for TestPolicyCustodyV1 {
        fn drop(&mut self) {
            if let Some(prepared) = self.prepared_acl.take() {
                match prepared.abort() {
                    fs::PreparedNamespaceAclTransitionAttemptV1::Aborted => {}
                    fs::PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                        core::mem::forget(owner);
                        panic!("test prepared ACL abort failed: {error:?}")
                    }
                    fs::PreparedNamespaceAclTransitionAttemptV1::Published(_)
                    | fs::PreparedNamespaceAclTransitionAttemptV1::Quarantined(_) => {
                        panic!("test prepared ACL abort returned the wrong transition")
                    }
                }
            }
            assert!(
                self.cleanup_acl.is_none(),
                "published test ACL cleanup custody cannot be dropped before exact teardown"
            );
        }
    }

    struct LedgerBackedPolicyProbeV1<'a> {
        expected_digest: Digest256,
        expected_generation: u64,
        published: &'a std::cell::Cell<bool>,
        retained_on_drop: &'a std::cell::Cell<bool>,
        publication_binding: &'a std::cell::Cell<Option<(u32, Option<u64>)>>,
        panic_before_publication: bool,
    }

    impl InitialImagePreparedPolicyCustodyV1 for LedgerBackedPolicyProbeV1<'_> {
        fn validate_precommit_exact(
            &self,
            _proc_cap: &ProcCap,
            _plan: &NamespaceProvisioningPlan,
            exact_plan_digest: Digest256,
            acl_lease_generation: u64,
        ) -> Result<()> {
            if exact_plan_digest != self.expected_digest
                || acl_lease_generation != self.expected_generation
            {
                return Err(Error::PermissionDenied);
            }
            Ok(())
        }

        fn bind_and_publish_infallible(
            &mut self,
            proc_cap: &ProcCap,
            exact_plan_digest: Digest256,
            bootstrap_delivery_epoch: Option<u64>,
        ) {
            assert_eq!(exact_plan_digest, self.expected_digest);
            assert!(
                !self.panic_before_publication,
                "injected policy publication panic"
            );
            self.publication_binding
                .set(Some((proc_cap.pid(), bootstrap_delivery_epoch)));
            self.published.set(true);
        }

        fn retain_abort_receipt_replay_pending_infallible(
            &mut self,
            pending: InitialImageAbortReceiptReplayPendingV1,
        ) {
            let _selector = pending.into_selector();
            self.retained_on_drop.set(true);
        }
    }

    impl Drop for LedgerBackedPolicyProbeV1<'_> {
        fn drop(&mut self) {
            if self.published.get() {
                self.retained_on_drop.set(true);
            }
        }
    }

    #[derive(Default)]
    struct ConfirmedAbortProbeV1 {
        validations: std::cell::Cell<u32>,
        publications: std::cell::Cell<u32>,
        confirmations: std::cell::Cell<u32>,
        replay_pending: std::cell::Cell<u32>,
        drops: std::cell::Cell<u32>,
        abort_calls: std::cell::Cell<u32>,
        commit_calls: std::cell::Cell<u32>,
    }

    struct ConfirmedAbortPolicyV1<'a> {
        probe: &'a ConfirmedAbortProbeV1,
        expected_receipt: EnvAbortReceiptV1,
        validation_error: Option<Error>,
    }

    impl InitialImagePreparedPolicyCustodyV1 for ConfirmedAbortPolicyV1<'_> {
        fn validate_precommit_exact(
            &self,
            proc_cap: &ProcCap,
            _plan: &NamespaceProvisioningPlan,
            _exact_plan_digest: Digest256,
            _acl_lease_generation: u64,
        ) -> Result<()> {
            assert_eq!(proc_cap.pid(), self.expected_receipt.pid);
            self.probe.validations.set(self.probe.validations.get() + 1);
            self.validation_error.map_or(Ok(()), Err)
        }

        fn bind_and_publish_infallible(
            &mut self,
            _proc_cap: &ProcCap,
            _exact_plan_digest: Digest256,
            _bootstrap_delivery_epoch: Option<u64>,
        ) {
            self.probe
                .publications
                .set(self.probe.publications.get() + 1);
        }

        fn finish_after_confirmed_abort(self, receipt: InitialImageExactAbortReceiptV1) {
            assert_eq!(receipt.as_abi(), &self.expected_receipt);
            assert_eq!(self.probe.abort_calls.get(), 1);
            assert_eq!(self.probe.commit_calls.get(), 0);
            assert_eq!(self.probe.publications.get(), 0);
            self.probe
                .confirmations
                .set(self.probe.confirmations.get() + 1);
        }

        fn retain_abort_receipt_replay_pending_infallible(
            &mut self,
            pending: InitialImageAbortReceiptReplayPendingV1,
        ) {
            let selector = pending.into_selector();
            assert_eq!(selector.target_pid, self.expected_receipt.pid);
            assert_eq!(selector.root, self.expected_receipt.root);
            self.probe
                .replay_pending
                .set(self.probe.replay_pending.get() + 1);
        }
    }

    impl Drop for ConfirmedAbortPolicyV1<'_> {
        fn drop(&mut self) {
            self.probe.drops.set(self.probe.drops.get() + 1);
        }
    }

    // Deliberately inherits the trait's default confirmed-abort behavior.
    struct DefaultAbortPolicyV1<'a>(ConfirmedAbortPolicyV1<'a>);

    impl InitialImagePreparedPolicyCustodyV1 for DefaultAbortPolicyV1<'_> {
        fn validate_precommit_exact(
            &self,
            proc_cap: &ProcCap,
            plan: &NamespaceProvisioningPlan,
            exact_plan_digest: Digest256,
            acl_lease_generation: u64,
        ) -> Result<()> {
            self.0
                .validate_precommit_exact(proc_cap, plan, exact_plan_digest, acl_lease_generation)
        }

        fn bind_and_publish_infallible(
            &mut self,
            proc_cap: &ProcCap,
            exact_plan_digest: Digest256,
            bootstrap_delivery_epoch: Option<u64>,
        ) {
            self.0.bind_and_publish_infallible(
                proc_cap,
                exact_plan_digest,
                bootstrap_delivery_epoch,
            );
        }

        fn retain_abort_receipt_replay_pending_infallible(
            &mut self,
            pending: InitialImageAbortReceiptReplayPendingV1,
        ) {
            self.0
                .retain_abort_receipt_replay_pending_infallible(pending);
        }
    }

    fn policy_custody_for_plan(
        plan: &NamespaceProvisioningPlan,
        lease_generation: u64,
    ) -> TestPolicyCustodyV1 {
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let namespace = plan.namespace_config().fs;
        let scope = if namespace == abi::namespace::NamespaceId::new(abi::namespace::NAMESPACE_ROOT)
        {
            fs::NamespaceAclScopeV1::root(lease_generation, digest)
        } else {
            fs::NamespaceAclScopeV1::dynamic(namespace, lease_generation, digest)
        };
        TestPolicyCustodyV1 {
            prepared_acl: Some(
                fs::prepare_namespace_acl_publication_v1(scope, plan.fs_acl())
                    .expect("prepare exact deny-closed ACL"),
            ),
            cleanup_acl: None,
            scope,
            probe: std::rc::Rc::new(TestPolicyProbeV1 {
                validation_calls: std::cell::Cell::new(0),
                published: std::cell::Cell::new(false),
            }),
            forced_validation_error: None,
        }
    }

    fn isolated_plan(namespace_raw: u32, rule: &str) -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
            abi::namespace::NamespaceId::new(namespace_raw),
            abi::namespace::NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
            abi::namespace::NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
        );
        plan.allow_fs_path(rule).expect("bounded ACL rule");
        plan
    }

    fn prepared_owner_for_plan(
        plan: &NamespaceProvisioningPlan,
    ) -> (InitialImagePreparedOwnerV1, EnvCreateResultV3) {
        let request = request_v3();
        let result = result_v3(request);
        let plan_digest =
            libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let prepared = initial_image_owner_from_result(&request, result, plan_digest)
            .expect("owner")
            .mark_prepared_with(|_root| Ok(()))
            .expect("prepared owner");
        (prepared, result)
    }

    #[derive(Clone, Copy, Debug)]
    enum TestCommitPathV1 {
        Bootstrap,
        EndpointBound,
        LocalDirect,
    }

    fn prepared_commit_fixture(
        path: TestCommitPathV1,
    ) -> (
        NamespaceProvisioningPlan,
        InitialImagePreparedOwnerV1,
        InitialImageRunAdmissionV1,
        Option<u64>,
    ) {
        if let TestCommitPathV1::Bootstrap = path {
            let plan = reserved_plan(2);
            let delivery = bootstrap_delivery(1, 2);
            let epoch = delivery.delivery_epoch;
            let digest =
                libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
            let prepared = bootstrap_initial_image_owner_from_delivery(1, 2, delivery, digest)
                .expect("exact Bootstrap delivery")
                .mark_prepared_with(|_root| Ok(()))
                .expect("prepared Bootstrap owner");
            return (
                plan,
                prepared,
                InitialImageRunAdmissionV1::Bootstrap {
                    admission: bootstrap_admission(1, 2),
                },
                Some(epoch),
            );
        }
        let plan = NamespaceProvisioningPlan::root();
        let mut request = request_v3();
        if let TestCommitPathV1::LocalDirect = path {
            request.flags = abi::execution_creation::EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1;
        }
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let prepared = initial_image_owner_from_result(&request, result_v3(request), digest)
            .expect("exact dynamic delivery")
            .mark_prepared_with(|_root| Ok(()))
            .expect("prepared dynamic owner");
        let admission = match path {
            TestCommitPathV1::LocalDirect => InitialImageRunAdmissionV1::LocalDirect {
                creation_binding: prepared.binding().expect("dynamic binding"),
            },
            TestCommitPathV1::EndpointBound => endpoint_run_admission(&prepared),
            TestCommitPathV1::Bootstrap => unreachable!(),
        };
        (plan, prepared, admission, None)
    }

    #[test]
    fn v3_owner_enforces_creating_prepared_committed_order() {
        let owner = owner_v3();
        let expected_pid = owner.proc().pid();
        let expected_root = owner.proc().root_authority().res_id;
        let expected_generation = owner
            .binding()
            .expect("dynamic V3 binding")
            .transaction_generation;
        let mut prepared_calls = 0usize;
        let prepared = owner
            .mark_prepared_with(|root| {
                prepared_calls += 1;
                let root_res_id = root.res_id;
                assert_eq!(root_res_id, expected_root);
                Ok(())
            })
            .expect("prepared transition");
        assert_eq!(prepared_calls, 1);
        assert_eq!(prepared.proc().pid(), expected_pid);
        assert_eq!(
            prepared
                .binding()
                .expect("dynamic V3 binding")
                .transaction_generation,
            expected_generation
        );

        let plan = NamespaceProvisioningPlan::root();
        let acl_generation = 1_001;
        let policy_custody = policy_custody_for_plan(&plan, acl_generation);
        let policy_probe = policy_custody.probe();
        let run_admission = endpoint_run_admission(&prepared);
        let mut commit_calls = 0usize;
        let committed = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation,
                policy_custody,
                run_admission,
                |request| {
                    commit_calls += 1;
                    assert_eq!(kernel_commit_target_pid(&request), expected_pid);
                    assert!(policy_probe.published.get());
                    Ok(())
                },
                |_authority, _receipt| panic!("matching policy must not abort"),
            )
            .expect("commit transition");
        assert_eq!(commit_calls, 1);
        assert_eq!(policy_probe.validation_calls.get(), 1);
        assert!(policy_probe.published.get());
        assert_eq!(committed.proc_cap.pid(), expected_pid);
        let cloned = committed.proc_cap.clone();
        assert_eq!(cloned.pid(), expected_pid);
        committed
            .policy_custody
            .reclaim_after_simulated_exact_target_teardown();
    }

    #[test]
    fn process_handles_redact_capability_tokens_from_debug_output() {
        let owner = owner_v3();
        let owner_debug = alloc::format!("{owner:?}");
        let proc_debug = alloc::format!("{:?}", owner.proc());
        let commit_receipt_debug = alloc::format!(
            "{:?}",
            InitialImagePolicyCommitReceiptV1 {
                proc_cap: owner.proc().clone(),
                policy_custody: "secret-policy-custody",
                bootstrap_publication: None,
            }
        );
        assert!(owner_debug.contains("CREATING"));
        assert!(proc_debug.contains("pid"));
        for output in [&owner_debug, &proc_debug, &commit_receipt_debug] {
            assert!(!output.contains("root_pt_cap"));
            assert!(!output.contains("mac"));
            assert!(!output.contains("4660"));
            assert!(!output.contains("22136"));
            assert!(!output.contains("secret-policy-custody"));
        }
    }

    #[test]
    fn exact_proc_mapping_target_rejects_pid_and_root_authority_mismatch() {
        let pid = dynamic_pid(PID_RESERVED_SERVICE_BOUND_V1 as u32, 9);
        let exact_root = Capability {
            res_id: abi::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0,
            rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 0x9191,
        };
        let proc_cap =
            ProcCap::from_validated_kernel_result(pid, exact_root).expect("exact Kernel result");
        let target = proc_cap
            .bind_exact_mapping_target(pid)
            .expect("exact mapping target");
        assert_eq!(target.pid(), pid);
        assert_eq!(target.root_authority(), &exact_root);
        assert!(target.revalidate_exact().is_ok());

        let reused_pid = dynamic_pid(PID_RESERVED_SERVICE_BOUND_V1 as u32, 10);
        assert!(proc_cap.bind_exact_mapping_target(reused_pid).is_err());
        assert!(
            ProcCap::from_validated_kernel_result(
                pid,
                Capability {
                    res_id: abi::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, reused_pid,).0,
                    ..exact_root
                },
            )
            .is_err()
        );
        assert!(
            ProcCap::from_validated_kernel_result(
                pid,
                Capability {
                    rights: abi::capability::Rights::R.bits(),
                    ..exact_root
                },
            )
            .is_err()
        );
    }

    #[test]
    fn reserved_bootstrap_uses_typed_owner_without_dynamic_binding() {
        let creator_pid = 1;
        let expected_pid = 2;
        let plan = reserved_plan(expected_pid);
        let admission = bootstrap_admission(creator_pid, expected_pid);
        let created = bootstrap_delivery(creator_pid, expected_pid);
        let owner = create_bootstrap_initial_image_with_plan_with(
            creator_pid,
            &admission,
            &plan,
            |_admission, _ns| Ok(created),
            |_pid, _cap, _domain| Ok(()),
            |_authority, _receipt| panic!("successful bootstrap must not abort"),
        )
        .expect("typed reserved bootstrap owner");
        assert_eq!(owner.proc().pid(), expected_pid);
        assert_eq!(owner.binding(), None);

        let prepared = owner
            .mark_prepared_with(|root| {
                assert_eq!(
                    abi::capability::ResId::new(root.res_id).payload(),
                    expected_pid
                );
                Ok(())
            })
            .expect("bootstrap prepared owner");
        assert_eq!(prepared.binding(), None);
        let acl_generation = 1_002;
        let policy_custody = policy_custody_for_plan(&plan, acl_generation);
        let run_admission = InitialImageRunAdmissionV1::Bootstrap { admission };
        let committed = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation,
                policy_custody,
                run_admission,
                |request| {
                    assert_eq!(kernel_commit_target_pid(&request), expected_pid);
                    Ok(())
                },
                |_authority, _receipt| panic!("matching policy must not abort"),
            )
            .expect("bootstrap commit");
        assert_eq!(committed.proc_cap.pid(), expected_pid);
        committed
            .policy_custody
            .reclaim_after_simulated_exact_target_teardown();
    }

    #[test]
    fn bootstrap_api_rejects_missing_or_mismatched_reserved_intent() {
        let creator_pid = 1;
        let admission = bootstrap_admission(creator_pid, 2);
        let mut create_calls = 0usize;
        let err = create_bootstrap_initial_image_with_plan_with(
            creator_pid,
            &admission,
            &NamespaceProvisioningPlan::root(),
            |_admission, _ns| {
                create_calls += 1;
                Ok(bootstrap_delivery(creator_pid, 2))
            },
            |_pid, _cap, _domain| Ok(()),
            |_authority, _receipt| Ok(()),
        )
        .expect_err("missing reserved intent");
        assert_eq!(err, Error::InvalidArgument);
        assert_eq!(create_calls, 0);

        let plan = reserved_plan(2);
        host::reset_quarantine_observation();
        let err = create_bootstrap_initial_image_with_plan_with(
            creator_pid,
            &admission,
            &plan,
            |_admission, _ns| Ok(bootstrap_delivery(creator_pid, 3)),
            |_pid, _cap, _domain| Ok(()),
            |_authority, _receipt| panic!("mismatched result grants no trusted abort owner"),
        )
        .expect_err("Kernel result must match exact reserved intent");
        assert_eq!(err, Error::IOError);
        assert_eq!(
            host::quarantine_observation(),
            (0, 0),
            "an unvalidated reserved result must never become raw libOS custody"
        );
    }

    #[test]
    fn reserved_required_grant_failure_consumes_bootstrap_abort_once() {
        let creator_pid = 1;
        let expected_pid = 2;
        let mut plan = reserved_plan(expected_pid);
        let admission = bootstrap_admission(creator_pid, expected_pid);
        plan.add_capability_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0x20,
                rights: 0x1,
                mac: 0,
            },
        )
        .expect("required capability");
        let created = bootstrap_delivery(creator_pid, expected_pid);
        let mut abort_calls = 0usize;
        let err = create_bootstrap_initial_image_with_plan_with(
            creator_pid,
            &admission,
            &plan,
            |_admission, _ns| Ok(created),
            |_pid, _cap, _domain| Err(Error::PermissionDenied),
            |authority, receipt| {
                abort_calls += 1;
                assert_eq!(authority.target_pid, expected_pid);
                *receipt = complete_bootstrap_abort_receipt(&created.result);
                Ok(())
            },
        )
        .expect_err("required grant failure");
        assert_eq!(err, Error::PermissionDenied);
        assert_eq!(abort_calls, 1);
    }

    #[test]
    fn optional_grant_is_part_of_the_exact_transaction_and_aborts_on_failure() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_optional_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0x21,
                rights: 0x1,
                mac: 0,
            },
        )
        .expect("optional capability");
        let request = request_v3();
        let result = result_v3(request);
        let mut grant_calls = 0usize;
        let mut abort_calls = 0usize;
        let err = create_initial_image_with_plan_with(
            &request,
            &plan,
            |_request, _ns| Ok(result),
            |_pid, _cap, _domain| {
                grant_calls += 1;
                Err(Error::PermissionDenied)
            },
            |_authority, receipt| {
                abort_calls += 1;
                *receipt = complete_abort_receipt(&result);
                Ok(())
            },
        )
        .expect_err("optional grant cannot be best effort");
        assert_eq!(err, Error::PermissionDenied);
        assert_eq!(grant_calls, 1);
        assert_eq!(abort_calls, 1);
    }

    #[test]
    fn invalid_v3_request_is_rejected_before_host_create() {
        let request = EnvCreateRequestV3 {
            registration_digest: Digest256::zero(),
            ..request_v3()
        };
        let mut create_calls = 0usize;
        let err = create_initial_image_with_plan_with(
            &request,
            &NamespaceProvisioningPlan::root(),
            |_request, _ns| {
                create_calls += 1;
                Err(Error::WouldBlock)
            },
            |_pid, _cap, _domain| Ok(()),
            |_authority, _receipt| Ok(()),
        )
        .expect_err("invalid request must fail");
        assert_eq!(err, Error::InvalidArgument);
        assert_eq!(create_calls, 0);
    }

    #[test]
    fn kernel_result_must_match_the_exact_v3_request() {
        let request = request_v3();
        let mut result = result_v3(request);
        result.binding.endpoint_binding_generation += 1;
        host::reset_quarantine_observation();
        let err = create_initial_image_with_plan_with(
            &request,
            &NamespaceProvisioningPlan::root(),
            |_request, _ns| Ok(result),
            |_pid, _cap, _domain| Ok(()),
            |_authority, _receipt| panic!("invalid result grants no abort authority"),
        )
        .expect_err("mismatched binding must fail");
        assert_eq!(err, Error::IOError);
        assert_eq!(
            host::quarantine_observation(),
            (0, 0),
            "an unvalidated V3 result must never become raw libOS custody"
        );
    }

    #[test]
    fn owned_bootinfo_rejects_wrong_recipient_plan_and_malformed_bytes() {
        // Test-only structural blob. This test grants no capability authority.
        let mut blob = alloc::vec![0u8; 40];
        blob[0..4].copy_from_slice(&abi::version::EXO_ABI_MAGIC.to_le_bytes());
        blob[4..6].copy_from_slice(&abi::version::EXO_ABI_MAJOR.to_le_bytes());
        blob[6..8].copy_from_slice(&abi::version::EXO_ABI_MINOR.to_le_bytes());
        blob[8..10].copy_from_slice(&32u16.to_le_bytes());
        blob[10..14].copy_from_slice(&[2, 1, 64, 2]);
        blob[14..16].copy_from_slice(&1u16.to_le_bytes());
        blob[20..24].copy_from_slice(&40u32.to_le_bytes());
        blob[32..34].copy_from_slice(&abi::bootinfo::BOOTREC_END.to_le_bytes());
        blob[34..36].copy_from_slice(&abi::bootinfo::BOOTREC_VERSION_V1.to_le_bytes());
        let dynamic = InitialImageBootInfoV1::dynamic(blob.clone()).unwrap();
        let mut reserved_plan = NamespaceProvisioningPlan::root();
        reserved_plan.select_bootstrap_reserved_target(2).unwrap();
        assert!(
            dynamic
                .validate_plan(&NamespaceProvisioningPlan::root())
                .is_ok()
        );
        assert_eq!(
            dynamic.validate_plan(&reserved_plan),
            Err(Error::PermissionDenied)
        );
        let reserved = InitialImageBootInfoV1::reserved(blob.clone(), 2).unwrap();
        assert!(reserved.validate_plan(&reserved_plan).is_ok());
        assert_eq!(
            reserved.validate_dynamic_plan(&reserved_plan),
            Err(Error::PermissionDenied)
        );
        assert!(
            dynamic
                .validate_dynamic_plan(&NamespaceProvisioningPlan::root())
                .is_ok()
        );
        assert_eq!(
            reserved.validate_plan(&NamespaceProvisioningPlan::root()),
            Err(Error::PermissionDenied)
        );
        let wrong = InitialImageBootInfoV1::reserved(blob.clone(), 3).unwrap();
        assert_eq!(
            wrong.validate_plan(&reserved_plan),
            Err(Error::PermissionDenied)
        );
        assert!(InitialImageBootInfoV1::reserved(blob.clone(), (1 << 16) | 2).is_err());
        use abi::initial_image_export::*;
        let request = InitialImageExportRequestV1 {
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1,
            region_count: INITIAL_IMAGE_EXPORT_REGION_COUNT_V1 as u16,
            event_count: INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1 as u16,
            bundle_count: 1,
            regions: core::array::from_fn(|index| InitialImageExportRegionRequestV1 {
                start_va: 0x6000_0000 + index as u64 * 4096,
                byte_len: 4096,
                guest_perms: abi::mapping_lease::MAPPING_LEASE_PERM_READ,
                writer_domain: if index == 6 {
                    INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1
                } else {
                    INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1
                },
                ..Default::default()
            }),
            events: [InitialImageExportEventRequestV1 { rate: 1, burst: 1 }; 2],
            ..Default::default()
        };
        // No CAP_ARRAY means there is nowhere to append the three minted caps.
        assert!(
            InitialImageBootInfoV1::reserved_with_initial_export(blob.clone(), 2, request).is_err()
        );
        let mut export_blob = blob.clone();
        export_blob.splice(32..32, [0u8; 8]);
        export_blob[20..24].copy_from_slice(&48u32.to_le_bytes());
        export_blob[32..34].copy_from_slice(&abi::bootinfo::BOOTREC_CAP_ARRAY.to_le_bytes());
        export_blob[34..36].copy_from_slice(&abi::bootinfo::BOOTREC_VERSION_V1.to_le_bytes());
        let exported =
            InitialImageBootInfoV1::reserved_with_initial_export(export_blob.clone(), 2, request)
                .unwrap();
        assert_eq!(exported.initial_export(), Some(&request));
        assert!(exported.validate_plan(&reserved_plan).is_ok());
        assert_eq!(
            exported.validate_dynamic_plan(&reserved_plan),
            Err(Error::PermissionDenied)
        );
        assert_eq!(
            exported.validate_plan(&NamespaceProvisioningPlan::root()),
            Err(Error::PermissionDenied)
        );
        assert!(dynamic.initial_export().is_none());
        let mut invalid = request;
        invalid.regions[6].guest_perms |= abi::mapping_lease::MAPPING_LEASE_PERM_WRITE;
        assert!(
            InitialImageBootInfoV1::reserved_with_initial_export(export_blob, 2, invalid).is_err()
        );
        blob[0] = 0;
        assert!(InitialImageBootInfoV1::dynamic(blob).is_err());
        assert!(InitialImageBootInfoV1::dynamic(alloc::vec![]).is_err());
    }

    #[test]
    fn bootstrap_binding_requires_retained_preparation_and_generic_plan_stays_closed() {
        struct NoOwners;
        struct NoTarget;
        impl TrackedInitialImageCreatingCustodyV1 for NoTarget {
            fn proc(&self) -> &ProcCap {
                panic!("no target was created")
            }
            fn abort_exact(self) -> Result<abi::proc::EnvAbortReceiptV1> {
                panic!("no target was created")
            }
        }
        impl InitialImageCreateCustodyFactoryV1 for NoOwners {
            type Tracked = NoTarget;
            fn bind_created_exact(
                self,
                _: InitialImageCreatingOwnerV1,
                _: &NamespaceProvisioningPlan,
            ) -> NoTarget {
                panic!("default factory cannot create a binding target")
            }
        }
        let mut plan = NamespaceProvisioningPlan::root();
        assert!(
            NoOwners
                .validate_prepared_bootstrap_binding_cleanup(&plan)
                .is_ok()
        );
        plan.select_bootstrap_reserved_target(2).unwrap();
        plan.add_iommu_binding(libos_common::namespace_plan::IommuBindingGrantV2 {
            controller_root: Capability {
                res_id: 0xf0000001,
                rights: 3,
                mac: 1,
            },
            binding: Capability {
                res_id: 0xf0000002,
                rights: 3,
                mac: 2,
            },
            endpoint: 1,
            hardware_domain: 1,
            binding_generation: 1,
            purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
        })
        .unwrap();
        assert!(NoOwners.prepare_binding_cleanup(&plan).is_err());
        assert_eq!(
            NoOwners.validate_prepared_bootstrap_binding_cleanup(&plan),
            Err(Error::PermissionDenied)
        );
        // Already-owned bytes do not bypass the generic/dynamic contract.
        let input = InitialImageBootInfoV1 {
            bytes: Vec::new(),
            reserved_pid: Some(2),
            initial_export: None,
        };
        assert_eq!(input.validate_plan(&plan), Err(Error::PermissionDenied));
        assert_eq!(
            input.validate_prepared_bootstrap_plan(&plan, &NoOwners),
            Err(Error::PermissionDenied)
        );
        assert_eq!(
            input.validate_dynamic_plan(&plan),
            Err(Error::PermissionDenied)
        );
    }

    #[test]
    fn atomic_registration_builder_binds_the_plan_inside_ioos() {
        let exact_plan = NamespaceProvisioningPlan::root();
        let input = InitialImageRegistrationInputV1 {
            admission_class:
                abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            initiator_pid: 1,
            endpoint_lease: abi::proc::SpawnEndpointLeaseV1 {
                version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
                size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
                endpoint_pid: 1,
                generation: 9,
                token: abi::capability::CapToken {
                    res_id: abi::capability::ResId::make(
                        abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                        1,
                    )
                    .0,
                    rights: abi::capability::Rights::S.bits(),
                    mac: 0x9911,
                },
            },
            request_sequence: 1,
            trace_id: TraceId128::from_bytes([0x44; 16]),
            original_spawn_abi_version: 3,
            original_validated_payload: b"validated request",
            resolved_image_kind: ImageKind::ELF,
            resolved_image_digest: initial_image_resolved_bytes_digest_v1(b"exact image"),
        };
        let exact = build_initial_image_create_request_v3(
            &input,
            &exact_plan,
            abi::proof::Digest256::from_bytes([0x42; 32]),
        )
        .expect("private exact request");
        let mut unavailable = NamespaceProvisioningPlan::root();
        unavailable
            .add_iommu_binding(libos_common::namespace_plan::IommuBindingGrantV2 {
                controller_root: Capability {
                    res_id: 0xf000_0011,
                    rights: 3,
                    mac: 11,
                },
                binding: Capability {
                    res_id: 0xf000_0012,
                    rights: 3,
                    mac: 12,
                },
                endpoint: 24,
                hardware_domain: 7,
                binding_generation: 11,
                purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
            })
            .unwrap();
        assert!(matches!(
            build_initial_image_create_request_v3(
                &input,
                &unavailable,
                abi::proof::Digest256::from_bytes([0x42; 32])
            ),
            Err(InitialImageRegistrationErrorV1::BindingGrantCustodyUnavailable)
        ));
        let mut swapped_plan = NamespaceProvisioningPlan::root();
        swapped_plan
            .allow_fs_path("/digest-mismatch")
            .expect("real plan policy mutation");
        let swapped = build_initial_image_create_request_v3(
            &input,
            &swapped_plan,
            abi::proof::Digest256::from_bytes([0x42; 32]),
        )
        .expect("private swapped request");
        let bootinfo_changed = build_initial_image_create_request_v3(
            &input,
            &exact_plan,
            abi::proof::Digest256::from_bytes([0x43; 32]),
        )
        .expect("changed final BootInfo input");
        assert_eq!(
            exact.registration_nonce,
            bootinfo_changed.registration_nonce
        );
        assert_ne!(
            exact.registration_digest,
            bootinfo_changed.registration_digest
        );
        assert_eq!(exact.registration_nonce, swapped.registration_nonce);
        assert_ne!(exact.registration_digest, swapped.registration_digest);
        assert_eq!(exact.flags, input.admission_class);
        assert!(abi::proc::validate_env_create_request_v3(&exact).is_ok());
        assert!(abi::proc::validate_env_create_request_v3(&swapped).is_ok());
        let local_direct = InitialImageRegistrationInputV1 {
            admission_class: abi::execution_creation::EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1,
            initiator_pid: input.initiator_pid,
            endpoint_lease: input.endpoint_lease,
            request_sequence: input.request_sequence,
            trace_id: input.trace_id,
            original_spawn_abi_version: input.original_spawn_abi_version,
            original_validated_payload: input.original_validated_payload,
            resolved_image_kind: input.resolved_image_kind,
            resolved_image_digest: input.resolved_image_digest,
        };
        let local_direct_request = build_initial_image_create_request_v3(
            &local_direct,
            &exact_plan,
            abi::proof::Digest256::from_bytes([0x42; 32]),
        )
        .expect("private local-direct request");
        assert_ne!(
            exact.registration_digest, local_direct_request.registration_digest,
            "the exact admission class must be hashed once into the registration identity"
        );
        let invalid_class = InitialImageRegistrationInputV1 {
            admission_class: 0,
            initiator_pid: input.initiator_pid,
            endpoint_lease: input.endpoint_lease,
            request_sequence: input.request_sequence,
            trace_id: input.trace_id,
            original_spawn_abi_version: input.original_spawn_abi_version,
            original_validated_payload: input.original_validated_payload,
            resolved_image_kind: input.resolved_image_kind,
            resolved_image_digest: input.resolved_image_digest,
        };
        assert!(matches!(
            build_initial_image_create_request_v3(
                &invalid_class,
                &exact_plan,
                abi::proof::Digest256::from_bytes([0x42; 32])
            ),
            Err(InitialImageRegistrationErrorV1::InvalidAdmissionClass)
        ));
        let invalid_version = InitialImageRegistrationInputV1 {
            original_spawn_abi_version: 0,
            ..input
        };
        assert!(matches!(
            build_initial_image_create_request_v3(
                &invalid_version,
                &exact_plan,
                abi::proof::Digest256::from_bytes([0x42; 32])
            ),
            Err(InitialImageRegistrationErrorV1::InvalidOriginalSpawnAbiVersion)
        ));
    }

    #[test]
    fn failed_required_grant_consumes_owner_and_validates_single_abort_receipt() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0x10,
                rights: 0x1,
                mac: 0,
            },
        )
        .expect("add first capability");
        plan.add_capability_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0x11,
                rights: 0x1,
                mac: 0,
            },
        )
        .expect("add second capability");

        let request = request_v3();
        let result = result_v3(request);
        let mut granted = 0usize;
        let mut aborted = 0usize;
        let err = create_initial_image_with_plan_with(
            &request,
            &plan,
            |_request, _ns| Ok(result),
            |pid, _cap, _domain| {
                assert_eq!(pid, result.pid);
                granted += 1;
                if granted == 2 {
                    Err(Error::IOError)
                } else {
                    Ok(())
                }
            },
            |authority, receipt| {
                assert_eq!(authority, &result.abort);
                aborted += 1;
                *receipt = complete_abort_receipt(&result);
                Ok(())
            },
        )
        .expect_err("second grant must fail");

        assert!(matches!(err, Error::IOError));
        assert_eq!(granted, 2);
        assert_eq!(aborted, 1);
    }

    #[test]
    fn malformed_abort_receipt_quarantines_exact_target_without_retry() {
        host::reset_quarantine_observation();
        let request = request_v3();
        let result = result_v3(request);
        let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(
            &NamespaceProvisioningPlan::root(),
        );
        let owner = initial_image_owner_from_result(&request, result, plan_digest).expect("owner");
        let mut abort_calls = 0usize;
        let err = owner
            .abort_with(|_authority, receipt| {
                abort_calls += 1;
                *receipt = EnvAbortReceiptV1 {
                    cleared_high_leaf_count: 2,
                    ..complete_abort_receipt(&result)
                };
                Ok(())
            })
            .expect_err("incomplete receipt must fail");
        assert!(matches!(
            err,
            InitialImageExactAbortErrorV1::Failed(Error::IOError)
        ));
        assert_eq!(abort_calls, 1);
        assert_eq!(host::quarantine_observation(), (1, result.pid));
    }

    #[test]
    fn pending_receipt_replay_disarms_owner_without_requarantine() {
        host::reset_quarantine_observation();
        let request = request_v3();
        let result = result_v3(request);
        let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(
            &NamespaceProvisioningPlan::root(),
        );
        let owner = initial_image_owner_from_result(&request, result, plan_digest).expect("owner");
        let error = owner
            .abort_with(|_authority, _receipt| Err(Error::WouldBlock))
            .expect_err("second receipt copyout remains pending");
        let pending = match error {
            InitialImageExactAbortErrorV1::ReceiptReplayPending(pending) => pending,
            InitialImageExactAbortErrorV1::Failed(error) => {
                panic!("typed replay custody was lost: {error:?}")
            }
        };
        assert_eq!(pending.target_pid(), result.pid);
        assert_eq!(host::quarantine_observation(), (0, 0));
        drop(pending);
        assert_eq!(host::quarantine_observation(), (0, 0));
    }

    #[test]
    fn prepared_owner_can_only_abort_by_consuming_exact_authority() {
        let request = request_v3();
        let result = result_v3(request);
        let plan_digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(
            &NamespaceProvisioningPlan::root(),
        );
        let prepared = initial_image_owner_from_result(&request, result, plan_digest)
            .expect("owner")
            .mark_prepared_with(|_root| Ok(()))
            .expect("prepared owner");
        let mut abort_calls = 0usize;
        let receipt = prepared
            .abort_with(|authority, receipt| {
                abort_calls += 1;
                assert_eq!(authority, &result.abort);
                *receipt = complete_abort_receipt(&result);
                Ok(())
            })
            .expect("prepared abort");
        assert_eq!(abort_calls, 1);
        assert_eq!(receipt.pid, result.pid);
    }

    #[test]
    fn policy_digest_mismatch_aborts_before_policy_validation() {
        let exact_plan = NamespaceProvisioningPlan::root();
        let (prepared, result) = prepared_owner_for_plan(&exact_plan);
        let mut mismatched_plan = NamespaceProvisioningPlan::root();
        mismatched_plan
            .allow_fs_path("/digest-mismatch")
            .expect("real plan policy mutation");
        let acl_generation = 1_003;
        let policy_custody = policy_custody_for_plan(&exact_plan, acl_generation);
        let policy_probe = policy_custody.probe();
        let run_admission = endpoint_run_admission(&prepared);
        let mut commit_calls = 0usize;
        let mut abort_calls = 0usize;

        let error = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &mismatched_plan,
                acl_generation,
                policy_custody,
                run_admission,
                |_request| {
                    commit_calls += 1;
                    Ok(())
                },
                |_authority, receipt| {
                    abort_calls += 1;
                    *receipt = complete_abort_receipt(&result);
                    Ok(())
                },
            )
            .expect_err("mismatched policy must abort while still prepared");

        assert_eq!(error, Error::PermissionDenied);
        assert_eq!(commit_calls, 0);
        assert_eq!(abort_calls, 1);
        assert_eq!(policy_probe.validation_calls.get(), 0);
        assert!(!policy_probe.published.get());
    }

    #[test]
    fn prepared_policy_commit_publishes_typed_custody_before_kernel_commit() {
        let plan = isolated_plan(0xA4_2001, "apps/codex/*");
        let acl_generation = 2_001;
        let policy_custody = policy_custody_for_plan(&plan, acl_generation);
        let policy_probe = policy_custody.probe();
        let (prepared, _result) = prepared_owner_for_plan(&plan);
        let run_admission = endpoint_run_admission(&prepared);
        let kernel_committed = std::cell::Cell::new(false);

        let receipt = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation,
                policy_custody,
                run_admission,
                |_request| {
                    assert_eq!(policy_probe.validation_calls.get(), 1);
                    assert!(policy_probe.published.get());
                    kernel_committed.set(true);
                    Ok(())
                },
                |_authority, _receipt| panic!("exact policy must not abort"),
            )
            .expect("exact policy commit");

        assert!(kernel_committed.get());
        assert!(policy_probe.published.get());
        receipt
            .policy_custody
            .reclaim_after_simulated_exact_target_teardown();
    }

    #[test]
    fn acl_generation_mismatch_aborts_and_leaves_prepared_policy_unpublished() {
        let plan = isolated_plan(0xA4_2002, "apps/generation/*");
        let acl_generation = 2_002;
        let policy_custody = policy_custody_for_plan(&plan, acl_generation);
        let policy_probe = policy_custody.probe();
        let (prepared, result) = prepared_owner_for_plan(&plan);
        let run_admission = endpoint_run_admission(&prepared);
        let mut commit_calls = 0usize;
        let mut abort_calls = 0usize;

        let error = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation + 1,
                policy_custody,
                run_admission,
                |_request| {
                    commit_calls += 1;
                    Ok(())
                },
                |_authority, receipt| {
                    abort_calls += 1;
                    *receipt = complete_abort_receipt(&result);
                    Ok(())
                },
            )
            .expect_err("generation mismatch");

        assert_eq!(error, Error::PermissionDenied);
        assert_eq!(commit_calls, 0);
        assert_eq!(abort_calls, 1);
        assert_eq!(policy_probe.validation_calls.get(), 1);
        assert!(!policy_probe.published.get());
    }

    #[test]
    fn recoverable_policy_validation_error_aborts_before_kernel_commit() {
        let plan = isolated_plan(0xA4_2005, "apps/precommit-binding/*");
        let acl_generation = 2_005;
        let mut policy_custody = policy_custody_for_plan(&plan, acl_generation);
        policy_custody.force_validation_error(Error::WouldBlock);
        let policy_probe = policy_custody.probe();
        let (prepared, result) = prepared_owner_for_plan(&plan);
        let run_admission = endpoint_run_admission(&prepared);
        let mut commit_calls = 0usize;
        let mut abort_calls = 0usize;

        let error = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation,
                policy_custody,
                run_admission,
                |_request| {
                    commit_calls += 1;
                    Ok(())
                },
                |_authority, receipt| {
                    abort_calls += 1;
                    *receipt = complete_abort_receipt(&result);
                    Ok(())
                },
            )
            .expect_err("recoverable policy validation error");

        assert_eq!(error, Error::WouldBlock);
        assert_eq!(commit_calls, 0);
        assert_eq!(abort_calls, 1);
        assert_eq!(policy_probe.validation_calls.get(), 1);
        assert!(!policy_probe.published.get());
    }

    #[test]
    fn uncertain_kernel_commit_returns_published_policy_to_ledger_drop_path() {
        host::reset_quarantine_observation();
        let plan = NamespaceProvisioningPlan::root();
        let acl_generation = 2_003;
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let (prepared, result) = prepared_owner_for_plan(&plan);
        let run_admission = endpoint_run_admission(&prepared);
        let policy_published = std::cell::Cell::new(false);
        let retained_on_drop = std::cell::Cell::new(false);
        let publication_binding = std::cell::Cell::new(None);
        let policy_custody = LedgerBackedPolicyProbeV1 {
            expected_digest: digest,
            expected_generation: acl_generation,
            published: &policy_published,
            retained_on_drop: &retained_on_drop,
            publication_binding: &publication_binding,
            panic_before_publication: false,
        };

        let error = prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                acl_generation,
                policy_custody,
                run_admission,
                |_request| Err(Error::WouldBlock),
                |_authority, _receipt| panic!("unknown commit must not auto-abort"),
            )
            .expect_err("commit error");

        assert_eq!(error, Error::WouldBlock);
        assert!(policy_published.get());
        assert!(
            retained_on_drop.get(),
            "published policy must return to its ledger-backed Drop path"
        );
        assert_eq!(host::quarantine_observation(), (1, result.pid));
    }

    #[test]
    fn policy_commit_publication_witness_is_bootstrap_only_and_exact() {
        for path in [
            TestCommitPathV1::Bootstrap,
            TestCommitPathV1::EndpointBound,
            TestCommitPathV1::LocalDirect,
        ] {
            host::reset_quarantine_observation();
            let (plan, prepared, admission, epoch) = prepared_commit_fixture(path);
            let pid = prepared.proc().pid();
            assert_eq!(prepared.bootstrap_delivery_epoch(), epoch);
            let published = std::cell::Cell::new(false);
            let retained = std::cell::Cell::new(false);
            let binding = std::cell::Cell::new(None);
            let commit_calls = std::cell::Cell::new(0);
            let policy = LedgerBackedPolicyProbeV1 {
                expected_digest:
                    libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan),
                expected_generation: 2_010,
                published: &published,
                retained_on_drop: &retained,
                publication_binding: &binding,
                panic_before_publication: false,
            };
            let receipt = prepared
                .commit_with_prepared_namespace_acl_exact_v1_with(
                    &plan,
                    2_010,
                    policy,
                    admission,
                    |request| {
                        assert!(published.get());
                        assert_eq!(binding.get(), Some((pid, epoch)));
                        assert_eq!(kernel_commit_target_pid(&request), pid);
                        match (path, request) {
                            (TestCommitPathV1::Bootstrap, InitialImageKernelCommitRequestV1::Local(request)) => {
                                assert_eq!(request.kind, abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1);
                                assert_eq!(Some(request.admission_generation), epoch);
                            }
                            (TestCommitPathV1::LocalDirect, InitialImageKernelCommitRequestV1::Local(request)) => {
                                assert_eq!(request.kind, abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1);
                            }
                            (TestCommitPathV1::EndpointBound, InitialImageKernelCommitRequestV1::EndpointBound(_)) => {}
                            _ => panic!("commit request changed admission kind"),
                        }
                        commit_calls.set(commit_calls.get() + 1);
                        Ok(())
                    },
                    |_authority, _receipt| panic!("successful commit must not abort"),
                )
                .expect("successful atomic commit");
            let (proc_cap, policy, publication) = receipt.into_parts();
            assert_eq!(proc_cap.pid(), pid);
            assert_eq!(commit_calls.get(), 1);
            match epoch {
                Some(epoch) => {
                    let witness = publication.expect("Bootstrap strict-success witness");
                    assert!(witness.matches_exact(pid, epoch));
                    assert!(!witness.matches_exact(pid + 1, epoch));
                    assert!(!witness.matches_exact(pid | (1 << PID_INDEX_BITS_V1), epoch));
                    assert!(!witness.matches_exact(pid, epoch + 1));
                    assert!(!witness.matches_exact(pid, 0));
                }
                None => assert!(publication.is_none()),
            }
            drop(policy);
            assert_eq!(host::quarantine_observation(), (0, 0));
        }
    }

    fn assert_unknown_commit_cleanup(path: TestCommitPathV1, unwind: bool, commit_error: Error) {
        host::reset_quarantine_observation();
        let (plan, prepared, admission, epoch) = prepared_commit_fixture(path);
        let pid = prepared.proc().pid();
        let published = std::cell::Cell::new(false);
        let retained = std::cell::Cell::new(false);
        let binding = std::cell::Cell::new(None);
        let commit_calls = std::cell::Cell::new(0);
        let abort_calls = std::cell::Cell::new(0);
        let policy = LedgerBackedPolicyProbeV1 {
            expected_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
                &plan,
            ),
            expected_generation: 2_011,
            published: &published,
            retained_on_drop: &retained,
            publication_binding: &binding,
            panic_before_publication: false,
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prepared.commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                2_011,
                policy,
                admission,
                |_request| {
                    assert_eq!(binding.get(), Some((pid, epoch)));
                    assert!(published.get());
                    commit_calls.set(commit_calls.get() + 1);
                    if unwind {
                        panic!("injected unknown Kernel commit unwind");
                    }
                    Err(commit_error)
                },
                |_authority, _receipt| {
                    abort_calls.set(abort_calls.get() + 1);
                    Err(Error::IOError)
                },
            )
        }));
        if unwind {
            assert!(outcome.is_err());
        } else {
            assert_eq!(
                outcome
                    .expect("commit returned normally")
                    .expect_err("unknown commit"),
                commit_error
            );
        }
        assert_eq!(commit_calls.get(), 1);
        assert_eq!(abort_calls.get(), 0);
        assert!(
            retained.get(),
            "published policy must remain with ledger Drop custody"
        );
        let expected_quarantine = if epoch.is_some() { (0, 0) } else { (1, pid) };
        assert_eq!(host::quarantine_observation(), expected_quarantine);
    }

    #[test]
    fn unknown_bootstrap_commit_error_skips_precommit_cleanup_and_preserves_dynamic_cleanup() {
        for path in [
            TestCommitPathV1::Bootstrap,
            TestCommitPathV1::EndpointBound,
            TestCommitPathV1::LocalDirect,
        ] {
            for error in [Error::IOError, Error::WouldBlock, Error::PermissionDenied] {
                assert_unknown_commit_cleanup(path, false, error);
            }
        }
    }

    #[test]
    fn unknown_bootstrap_commit_unwind_skips_precommit_cleanup_and_preserves_dynamic_cleanup() {
        for path in [
            TestCommitPathV1::Bootstrap,
            TestCommitPathV1::EndpointBound,
            TestCommitPathV1::LocalDirect,
        ] {
            assert_unknown_commit_cleanup(path, true, Error::IOError);
        }
    }

    #[test]
    fn bootstrap_policy_hook_panic_before_publication_keeps_precommit_quarantine() {
        host::reset_quarantine_observation();
        let (plan, prepared, admission, _epoch) =
            prepared_commit_fixture(TestCommitPathV1::Bootstrap);
        let pid = prepared.proc().pid();
        let published = std::cell::Cell::new(false);
        let retained = std::cell::Cell::new(false);
        let binding = std::cell::Cell::new(None);
        let commit_calls = std::cell::Cell::new(0);
        let policy = LedgerBackedPolicyProbeV1 {
            expected_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
                &plan,
            ),
            expected_generation: 2_012,
            published: &published,
            retained_on_drop: &retained,
            publication_binding: &binding,
            panic_before_publication: true,
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prepared.commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                2_012,
                policy,
                admission,
                |_request| {
                    commit_calls.set(commit_calls.get() + 1);
                    Ok(())
                },
                |_authority, _receipt| panic!("publication unwind must not auto-abort"),
            )
        }));
        assert!(outcome.is_err());
        assert_eq!(commit_calls.get(), 0);
        assert!(!published.get());
        assert!(!retained.get());
        assert_eq!(binding.get(), None);
        assert_eq!(host::quarantine_observation(), (1, pid));
    }

    fn rejected_bootstrap_precommit_with_abort_delivery(
        plan_mismatch: bool,
        delivered_receipt: EnvAbortReceiptV1,
        abort_outcome: Result<()>,
        probe: &ConfirmedAbortProbeV1,
    ) -> Error {
        let (mut plan, prepared, admission, _epoch) =
            prepared_commit_fixture(TestCommitPathV1::Bootstrap);
        if plan_mismatch {
            plan.allow_fs_path("/confirmed-abort-digest-mismatch")
                .expect("change the prepared plan digest");
        }
        let policy = ConfirmedAbortPolicyV1 {
            probe,
            expected_receipt: complete_bootstrap_abort_receipt(&bootstrap_result(1, 2)),
            validation_error: Some(Error::PermissionDenied),
        };
        prepared
            .commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                2_020,
                policy,
                admission,
                |_request| {
                    probe.commit_calls.set(probe.commit_calls.get() + 1);
                    Ok(())
                },
                |_authority, receipt| {
                    probe.abort_calls.set(probe.abort_calls.get() + 1);
                    *receipt = delivered_receipt;
                    abort_outcome
                },
            )
            .expect_err("precommit rejection")
    }

    #[test]
    fn bootstrap_confirmed_abort_notifies_once_for_plan_and_policy_rejection() {
        for plan_mismatch in [true, false] {
            host::reset_quarantine_observation();
            let probe = ConfirmedAbortProbeV1::default();
            let receipt = complete_bootstrap_abort_receipt(&bootstrap_result(1, 2));
            assert_eq!(
                rejected_bootstrap_precommit_with_abort_delivery(
                    plan_mismatch,
                    receipt,
                    Ok(()),
                    &probe,
                ),
                Error::PermissionDenied
            );
            assert_eq!(probe.validations.get(), if plan_mismatch { 0 } else { 1 });
            assert_eq!(probe.abort_calls.get(), 1);
            assert_eq!(probe.commit_calls.get(), 0);
            assert_eq!(probe.publications.get(), 0);
            assert_eq!(probe.confirmations.get(), 1);
            assert_eq!(probe.replay_pending.get(), 0);
            assert_eq!(probe.drops.get(), 1);
            assert_eq!(host::quarantine_observation(), (0, 0));
        }
    }

    #[test]
    fn bootstrap_confirmed_abort_rejects_missing_invalid_and_failed_abort_receipts() {
        let exact = complete_bootstrap_abort_receipt(&bootstrap_result(1, 2));
        let deliveries = [
            (EnvAbortReceiptV1::default(), Ok(())),
            (
                EnvAbortReceiptV1 {
                    pid: exact.pid + 1,
                    ..exact
                },
                Ok(()),
            ),
            (
                EnvAbortReceiptV1 {
                    root: exact.root + 0x1000,
                    ..exact
                },
                Ok(()),
            ),
            (
                EnvAbortReceiptV1 {
                    cleared_high_leaf_count: 0,
                    ..exact
                },
                Ok(()),
            ),
            (exact, Err(Error::IOError)),
            (exact, Err(Error::PermissionDenied)),
            (exact, Err(Error::WouldBlock)),
        ];
        for plan_mismatch in [true, false] {
            for (receipt, abort_outcome) in deliveries {
                host::reset_quarantine_observation();
                let probe = ConfirmedAbortProbeV1::default();
                let expected_error = abort_outcome.err().unwrap_or(Error::IOError);
                assert_eq!(
                    rejected_bootstrap_precommit_with_abort_delivery(
                        plan_mismatch,
                        receipt,
                        abort_outcome,
                        &probe,
                    ),
                    expected_error
                );
                assert_eq!(probe.validations.get(), if plan_mismatch { 0 } else { 1 });
                assert_eq!(probe.abort_calls.get(), 1);
                assert_eq!(probe.commit_calls.get(), 0);
                assert_eq!(probe.publications.get(), 0);
                assert_eq!(probe.confirmations.get(), 0);
                assert_eq!(probe.drops.get(), 1);
                let replay_pending = expected_error == Error::WouldBlock;
                assert_eq!(
                    probe.replay_pending.get(),
                    if replay_pending { 1 } else { 0 }
                );
                assert_eq!(
                    host::quarantine_observation(),
                    if replay_pending {
                        (0, 0)
                    } else {
                        (1, exact.pid)
                    }
                );
            }
        }
    }

    #[test]
    fn bootstrap_confirmed_abort_does_not_infer_absence_from_same_commit_errno() {
        for error in [Error::PermissionDenied, Error::WouldBlock, Error::IOError] {
            host::reset_quarantine_observation();
            let (plan, prepared, admission, _epoch) =
                prepared_commit_fixture(TestCommitPathV1::Bootstrap);
            let probe = ConfirmedAbortProbeV1::default();
            let policy = ConfirmedAbortPolicyV1 {
                probe: &probe,
                expected_receipt: complete_bootstrap_abort_receipt(&bootstrap_result(1, 2)),
                validation_error: None,
            };
            let result = prepared.commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                2_021,
                policy,
                admission,
                |_request| {
                    probe.commit_calls.set(probe.commit_calls.get() + 1);
                    Err(error)
                },
                |_authority, _receipt| {
                    probe.abort_calls.set(probe.abort_calls.get() + 1);
                    Err(error)
                },
            );
            assert_eq!(result.expect_err("unknown Kernel commit"), error);
            assert_eq!(probe.validations.get(), 1);
            assert_eq!(probe.publications.get(), 1);
            assert_eq!(probe.commit_calls.get(), 1);
            assert_eq!(probe.abort_calls.get(), 0);
            assert_eq!(probe.confirmations.get(), 0);
            assert_eq!(probe.replay_pending.get(), 0);
            assert_eq!(probe.drops.get(), 1);
            assert_eq!(host::quarantine_observation(), (0, 0));
        }
    }

    #[test]
    fn dynamic_confirmed_abort_default_keeps_policy_drop_behavior() {
        for path in [
            TestCommitPathV1::EndpointBound,
            TestCommitPathV1::LocalDirect,
        ] {
            host::reset_quarantine_observation();
            let (plan, prepared, admission, _epoch) = prepared_commit_fixture(path);
            let expected_receipt = EnvAbortReceiptV1 {
                version: abi::proc::ENV_ABORT_RECEIPT_VERSION_V1,
                pid: prepared.proc().pid(),
                root_res_id: prepared.proc().root_authority().res_id,
                root: prepared.abort_authority.root,
                expected_high_leaf_count: 2,
                cleared_high_leaf_count: 2,
                proc_mem_removed: 1,
                page_tables_reclaimed: 1,
                ..EnvAbortReceiptV1::default()
            };
            let probe = ConfirmedAbortProbeV1::default();
            let policy = DefaultAbortPolicyV1(ConfirmedAbortPolicyV1 {
                probe: &probe,
                expected_receipt,
                validation_error: Some(Error::PermissionDenied),
            });
            let result = prepared.commit_with_prepared_namespace_acl_exact_v1_with(
                &plan,
                2_022,
                policy,
                admission,
                |_request| {
                    probe.commit_calls.set(probe.commit_calls.get() + 1);
                    Ok(())
                },
                |_authority, receipt| {
                    probe.abort_calls.set(probe.abort_calls.get() + 1);
                    *receipt = expected_receipt;
                    Ok(())
                },
            );
            assert_eq!(
                result.expect_err("dynamic policy rejection"),
                Error::PermissionDenied
            );
            assert_eq!(probe.validations.get(), 1);
            assert_eq!(probe.abort_calls.get(), 1);
            assert_eq!(probe.commit_calls.get(), 0);
            assert_eq!(probe.publications.get(), 0);
            assert_eq!(probe.confirmations.get(), 0);
            assert_eq!(probe.replay_pending.get(), 0);
            assert_eq!(probe.drops.get(), 1);
            assert_eq!(host::quarantine_observation(), (0, 0));
        }
    }

    #[test]
    fn unknown_prepare_outcome_quarantines_target_without_retry() {
        host::reset_quarantine_observation();
        let mut prepare_calls = 0usize;
        let error = owner_v3()
            .mark_prepared_with(|_root| {
                prepare_calls += 1;
                Err(Error::WouldBlock)
            })
            .expect_err("unknown prepared outcome");

        assert_eq!(error, Error::WouldBlock);
        assert_eq!(prepare_calls, 1);
        assert_eq!(host::quarantine_observation().0, 1);
    }

    #[test]
    fn dropping_creating_or_prepared_owner_quarantines_exact_target_once() {
        host::reset_quarantine_observation();
        let expected_pid = result_v3(request_v3()).pid;

        drop(owner_v3());
        assert_eq!(host::quarantine_observation(), (1, expected_pid));

        let prepared = owner_v3()
            .mark_prepared_with(|_root| Ok(()))
            .expect("prepared owner");
        drop(prepared);
        assert_eq!(host::quarantine_observation(), (2, expected_pid));
    }

    #[test]
    fn quarantine_syscall_failure_in_owner_drop_is_a_deterministic_fail_stop() {
        host::reset_quarantine_observation();
        host::set_quarantine_failure(true);
        let creating_outcome = std::panic::catch_unwind(|| drop(owner_v3()));
        assert!(creating_outcome.is_err(), "creating owner must fail-stop");
        assert_eq!(host::quarantine_observation().0, 1);

        host::reset_quarantine_observation();
        let prepared = owner_v3()
            .mark_prepared_with(|_root| Ok(()))
            .expect("prepared owner");
        host::set_quarantine_failure(true);
        let prepared_outcome = std::panic::catch_unwind(|| drop(prepared));
        assert!(prepared_outcome.is_err(), "prepared owner must fail-stop");
        assert_eq!(host::quarantine_observation().0, 1);
        host::reset_quarantine_observation();
    }

    #[test]
    fn exact_abort_receipt_has_no_public_structural_forge() {
        let request = request_v3();
        let result = result_v3(request);
        let proc_cap = ProcCap::from_validated_kernel_result(
            result.pid,
            Capability {
                res_id: result.root.res_id,
                rights: result.root.rights,
                mac: result.root.mac,
            },
        )
        .expect("validated exact ProcCap fixture");
        let fixture = InitialImageExactAbortReceiptV1::from_validated_test_fixture(
            &proc_cap,
            &result.abort,
            complete_abort_receipt(&result),
        )
        .expect("cfg(test) fixture still validates exact Kernel evidence");
        assert_eq!(fixture.pid(), result.pid);

    }

    #[test]
    fn legacy_and_borrow_based_apis_are_fail_closed_without_hidden_host_path() {
        let plan = NamespaceProvisioningPlan::root();
        let result = result_v3(request_v3());
        let proc_cap = ProcCap::from_validated_kernel_result(
            result.pid,
            Capability {
                res_id: result.root.res_id,
                rights: result.root.rights,
                mac: result.root.mac,
            },
        )
        .expect("validated exact ProcCap fixture");
        assert_eq!(create().expect_err("legacy create"), Error::IOError);
        assert_eq!(
            create_with_namespace(None).expect_err("legacy namespace create"),
            Error::IOError
        );
        assert_eq!(
            create_with_plan(&plan).expect_err("legacy plan create"),
            Error::IOError
        );
        assert_eq!(
            abort(&proc_cap).expect_err("borrow abort"),
            Error::PermissionDenied
        );
        assert_eq!(
            commit(&proc_cap).expect_err("borrow commit"),
            Error::PermissionDenied
        );

    }
}

pub fn cow_register_region(base: usize, len: usize, perm: PagePerm) -> Result<()> {
    cow::register_region(base, len, perm)
}

pub fn cow_clear_regions() {
    cow::clear_regions();
}
