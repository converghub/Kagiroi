use crate::capability::CapToken;
use crate::execution_creation::{
    ExecutionCreationBindingV1, validate_execution_creation_binding_v1,
};
use crate::proof::{Correlation128, Digest256};

pub const ENV_ABORT_CAPABILITY_VERSION_V1: u32 = 1;
pub const ENV_ABORT_RECEIPT_VERSION_V1: u32 = 1;
pub const BOOTSTRAP_INITIAL_IMAGE_RESULT_VERSION_V1: u32 = 1;
pub const BOOTSTRAP_INITIAL_IMAGE_DELIVERY_VERSION_V1: u16 = 1;
/// A positive syscall-623 return must fit in the signed syscall result lane.
pub const BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1: u64 = i64::MAX as u64;
pub const ENV_CREATE_REQUEST_VERSION_V3: u16 = 3;
pub const ENV_CREATE_RESULT_VERSION_V3: u16 = 3;
pub const ENV_CREATE_RECONCILE_RECEIPT_VERSION_V1: u16 = 1;
pub const BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_VERSION_V1: u16 = 1;
pub const ENV_CREATE_RECONCILE_STATE_TARGET_ABSENT_V1: u8 = 1;
pub const BOOTSTRAP_INITIAL_IMAGE_RECONCILE_STATE_TARGET_ABSENT_V1: u8 = 1;
pub const SPAWN_ENDPOINT_LEASE_VERSION_V1: u16 = 1;
pub const BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1: u16 = 1;
pub const ENV_CREATION_PHASE_CREATING: u8 = 1;
pub const ENV_CREATION_PHASE_COMMITTED: u8 = 2;
pub const ENV_CREATION_PHASE_ABORTING: u8 = 3;
pub const ENV_CREATION_PHASE_COMMITTING: u8 = 4;
pub const ENV_CREATION_PHASE_POISONED: u8 = 5;
pub const ENV_ABORT_RESOURCE_TYPE: u8 = 0x0A;
/// Kernel-minted creator endpoint lease. Generic `exo_claim` is not an
/// authority source for this resource type.
pub const SPAWN_ENDPOINT_RESOURCE_TYPE: u8 = 0x09;
pub const ENV_ROOT_RESOURCE_TYPE: u8 = 0x0E;
pub const ENV_ROOT_CAPABILITY_RIGHTS_V1: u32 = crate::capability::Rights::R.bits()
    | crate::capability::Rights::W.bits()
    | crate::capability::Rights::X.bits()
    | crate::capability::Rights::M.bits()
    | crate::capability::Rights::T.bits()
    | crate::capability::Rights::S.bits();

/// Stable V1 layout for a generation-tagged Kagiroi process identifier.
///
/// These are mechanism facts shared by the Kernel resource table and libOS
/// policy. Publishing them here prevents a personality implementation from
/// guessing the slot/generation split or the reserved service boundary.
pub const PID_INDEX_BITS_V1: u32 = 12;
pub const PID_GENERATION_BITS_V1: u32 = 16;
pub const PID_SLOT_COUNT_V1: usize = 1 << PID_INDEX_BITS_V1;
pub const PID_SLOT_MASK_V1: u32 = PID_SLOT_COUNT_V1 as u32 - 1;
pub const PID_GENERATION_MASK_V1: u32 = (1 << PID_GENERATION_BITS_V1) - 1;
pub const PID_VALUE_MASK_V1: u32 = PID_SLOT_MASK_V1 | (PID_GENERATION_MASK_V1 << PID_INDEX_BITS_V1);
pub const PID_RESERVED_SERVICE_BOUND_V1: usize = 6;

pub const fn pid_slot_v1(pid: u32) -> usize {
    (pid & PID_SLOT_MASK_V1) as usize
}

pub const fn pid_generation_v1(pid: u32) -> u32 {
    (pid >> PID_INDEX_BITS_V1) & PID_GENERATION_MASK_V1
}

pub const fn pid_layout_is_valid_v1(pid: u32) -> bool {
    pid & !PID_VALUE_MASK_V1 == 0
}

/// Returns whether `pid` is one canonical, nonzero, generation-exact process
/// identity under the V1 ABI layout.
///
/// Reserved service slots are fixed identities and therefore require
/// generation zero. Dynamic slots are reusable and therefore require a
/// nonzero generation. Bits outside the canonical V1 layout are always
/// rejected instead of being truncated into a slot alias.
pub const fn exact_pid_identity_is_valid_v1(pid: u32) -> bool {
    if pid == 0 || !pid_layout_is_valid_v1(pid) {
        return false;
    }
    let slot = pid_slot_v1(pid);
    let generation = pid_generation_v1(pid);
    if slot < PID_RESERVED_SERVICE_BOUND_V1 {
        generation == 0
    } else {
        generation != 0
    }
}

pub const fn is_dynamic_pid_v1(pid: u32) -> bool {
    exact_pid_identity_is_valid_v1(pid) && pid_slot_v1(pid) >= PID_RESERVED_SERVICE_BOUND_V1
}

/// The complete set of externally publishable V1 `ProcEntry` creation
/// phases. Private registration sentinels are deliberately excluded.
pub const fn env_creation_phase_is_valid_v1(phase: u8) -> bool {
    matches!(
        phase,
        ENV_CREATION_PHASE_CREATING
            | ENV_CREATION_PHASE_COMMITTED
            | ENV_CREATION_PHASE_ABORTING
            | ENV_CREATION_PHASE_COMMITTING
            | ENV_CREATION_PHASE_POISONED
    )
}

/// Generation-bound authority for aborting one environment creation.
///
/// The embedded root token is authenticated against the current resource-table
/// generation. Reusing this envelope after teardown/recreation therefore fails
/// even when a reserved PID is reused.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct EnvAbortCapabilityV1 {
    pub version: u32,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub reserved0: u32,
    pub root: u64,
    pub token: CapToken,
}

impl core::fmt::Debug for EnvAbortCapabilityV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EnvAbortCapabilityV1")
            .field("version", &self.version)
            .field("creator_pid", &self.creator_pid)
            .field("target_pid", &self.target_pid)
            .finish_non_exhaustive()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct BootstrapInitialImageResultV1 {
    pub version: u32,
    pub pid: u32,
    pub root: CapToken,
    pub abort: EnvAbortCapabilityV1,
}

/// Epoch-bound delivery for one reserved/bootstrap initial image.
///
/// `delivery_epoch` is the exact nonwrapping Kernel seal generation returned
/// in the syscall result lane. It is not policy or reusable authority: it can
/// only identify the matching retained delivery transaction to syscall 622.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct BootstrapInitialImageDeliveryV1 {
    pub version: u16,
    pub size: u16,
    /// V1 accepts zero only.
    pub reserved0: u32,
    pub delivery_epoch: u64,
    pub result: BootstrapInitialImageResultV1,
}

pub const BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1: u16 =
    core::mem::size_of::<BootstrapInitialImageDeliveryV1>() as u16;

impl core::fmt::Debug for BootstrapInitialImageDeliveryV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("BootstrapInitialImageDeliveryV1")
            .field("version", &self.version)
            .field("delivery_epoch", &self.delivery_epoch)
            .field("result", &self.result)
            .finish()
    }
}

impl core::fmt::Debug for BootstrapInitialImageResultV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("BootstrapInitialImageResultV1")
            .field("version", &self.version)
            .field("pid", &self.pid)
            .field("abort", &self.abort)
            .finish_non_exhaustive()
    }
}

fn env_root_capability_is_exact(pid: u32, root: CapToken) -> bool {
    root.res_id == crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0
        && root.rights == ENV_ROOT_CAPABILITY_RIGHTS_V1
        && root.mac != 0
}

fn env_abort_authority_is_exact(
    target_pid: u32,
    creator_pid: u32,
    abort: EnvAbortCapabilityV1,
) -> bool {
    let token = abort.token;
    abort.version == ENV_ABORT_CAPABILITY_VERSION_V1
        && abort.creator_pid == creator_pid
        && abort.target_pid == target_pid
        && abort.reserved0 == 0
        && exact_pid_identity_is_valid_v1(creator_pid)
        && creator_pid != target_pid
        && abort.root != 0
        && abort.root % crate::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1 == 0
        && token.res_id == crate::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, target_pid).0
        && token.rights == crate::capability::Rights::A.bits()
        && token.mac != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvAbortCapabilityValidationErrorV1 {
    InvalidAuthority,
}

/// Validate the complete copyable identity of one creator-held abort
/// capability. This does not authenticate the capability MAC against live
/// Kernel custody and therefore grants no abort, commit, or scheduling
/// authority by itself.
pub fn validate_env_abort_capability_v1(
    abort: &EnvAbortCapabilityV1,
) -> Result<(), EnvAbortCapabilityValidationErrorV1> {
    if env_abort_authority_is_exact(abort.target_pid, abort.creator_pid, *abort) {
        Ok(())
    } else {
        Err(EnvAbortCapabilityValidationErrorV1::InvalidAuthority)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootstrapInitialImageResultValidationErrorV1 {
    UnsupportedResultVersion,
    InvalidExpectedCreator,
    InvalidExpectedReservedPid,
    UnexpectedResultPid,
    InvalidRootCapability,
    InvalidAbortAuthority,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootstrapInitialImageDeliveryValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    NonZeroReserved,
    InvalidDeliveryEpoch,
    Result(BootstrapInitialImageResultValidationErrorV1),
}

/// Validate the exact reserved-service result nested in the epoch-delivered
/// bootstrap envelope returned by `SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE`.
///
/// This is the shared Kernel/libOS structural boundary. It intentionally does
/// not authenticate either MAC; the Kernel already minted them, while a libOS
/// must still reject zero or structurally misbound tokens before retaining
/// copyable custody.
pub fn validate_bootstrap_initial_image_result_v1(
    result: &BootstrapInitialImageResultV1,
    expected_creator_pid: u32,
    expected_reserved_pid: u32,
) -> Result<(), BootstrapInitialImageResultValidationErrorV1> {
    if result.version != BOOTSTRAP_INITIAL_IMAGE_RESULT_VERSION_V1 {
        return Err(BootstrapInitialImageResultValidationErrorV1::UnsupportedResultVersion);
    }
    if !exact_pid_identity_is_valid_v1(expected_creator_pid)
        || expected_creator_pid == expected_reserved_pid
    {
        return Err(BootstrapInitialImageResultValidationErrorV1::InvalidExpectedCreator);
    }
    if !exact_pid_identity_is_valid_v1(expected_reserved_pid)
        || pid_slot_v1(expected_reserved_pid) >= PID_RESERVED_SERVICE_BOUND_V1
        || pid_generation_v1(expected_reserved_pid) != 0
    {
        return Err(BootstrapInitialImageResultValidationErrorV1::InvalidExpectedReservedPid);
    }
    if result.pid != expected_reserved_pid {
        return Err(BootstrapInitialImageResultValidationErrorV1::UnexpectedResultPid);
    }
    if !env_root_capability_is_exact(result.pid, result.root) {
        return Err(BootstrapInitialImageResultValidationErrorV1::InvalidRootCapability);
    }
    if !env_abort_authority_is_exact(result.pid, expected_creator_pid, result.abort) {
        return Err(BootstrapInitialImageResultValidationErrorV1::InvalidAbortAuthority);
    }
    Ok(())
}

pub fn validate_delivered_bootstrap_initial_image_result_v1(
    result: &BootstrapInitialImageResultV1,
    returned_pid: u32,
    expected_creator_pid: u32,
    expected_reserved_pid: u32,
) -> Result<(), BootstrapInitialImageResultValidationErrorV1> {
    if returned_pid != expected_reserved_pid || result.pid != returned_pid {
        return Err(BootstrapInitialImageResultValidationErrorV1::UnexpectedResultPid);
    }
    validate_bootstrap_initial_image_result_v1(result, expected_creator_pid, expected_reserved_pid)
}

pub fn validate_bootstrap_initial_image_delivery_v1(
    delivered: &BootstrapInitialImageDeliveryV1,
    returned_delivery_epoch: u64,
    expected_creator_pid: u32,
    expected_reserved_pid: u32,
) -> Result<(), BootstrapInitialImageDeliveryValidationErrorV1> {
    if delivered.version != BOOTSTRAP_INITIAL_IMAGE_DELIVERY_VERSION_V1 {
        return Err(BootstrapInitialImageDeliveryValidationErrorV1::UnsupportedVersion);
    }
    if delivered.size != BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1 {
        return Err(BootstrapInitialImageDeliveryValidationErrorV1::InvalidSize);
    }
    if delivered.reserved0 != 0 {
        return Err(BootstrapInitialImageDeliveryValidationErrorV1::NonZeroReserved);
    }
    if returned_delivery_epoch == 0
        || returned_delivery_epoch > BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
        || delivered.delivery_epoch != returned_delivery_epoch
    {
        return Err(BootstrapInitialImageDeliveryValidationErrorV1::InvalidDeliveryEpoch);
    }
    validate_bootstrap_initial_image_result_v1(
        &delivered.result,
        expected_creator_pid,
        expected_reserved_pid,
    )
    .map_err(BootstrapInitialImageDeliveryValidationErrorV1::Result)
}

/// Generation-exact authority for one initial-image creation endpoint.
///
/// The Kernel derives endpoint identity from this token and its current
/// resource-table generation. Shared-memory ring headers, sequence numbers,
/// and libOS self-report are deliberately absent from the authority model.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnEndpointLeaseV1 {
    pub version: u16,
    pub size: u16,
    pub endpoint_pid: u32,
    pub generation: u64,
    pub token: CapToken,
}

impl core::fmt::Debug for SpawnEndpointLeaseV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("SpawnEndpointLeaseV1")
            .field("endpoint_pid", &self.endpoint_pid)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

pub const SPAWN_ENDPOINT_LEASE_SIZE_V1: u16 = core::mem::size_of::<SpawnEndpointLeaseV1>() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnEndpointLeaseValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    InvalidEndpointPid,
    InvalidGeneration,
    InvalidToken,
}

pub fn validate_spawn_endpoint_lease_v1(
    lease: &SpawnEndpointLeaseV1,
    expected_endpoint_pid: u32,
) -> Result<(), SpawnEndpointLeaseValidationErrorV1> {
    if lease.version != SPAWN_ENDPOINT_LEASE_VERSION_V1 {
        return Err(SpawnEndpointLeaseValidationErrorV1::UnsupportedVersion);
    }
    if lease.size != SPAWN_ENDPOINT_LEASE_SIZE_V1 {
        return Err(SpawnEndpointLeaseValidationErrorV1::InvalidSize);
    }
    if !exact_pid_identity_is_valid_v1(expected_endpoint_pid)
        || lease.endpoint_pid != expected_endpoint_pid
    {
        return Err(SpawnEndpointLeaseValidationErrorV1::InvalidEndpointPid);
    }
    if lease.generation == 0 || lease.generation >= u16::MAX as u64 {
        return Err(SpawnEndpointLeaseValidationErrorV1::InvalidGeneration);
    }
    let expected = crate::capability::ResId::make(SPAWN_ENDPOINT_RESOURCE_TYPE, lease.endpoint_pid);
    if lease.token.res_id != expected.0
        || lease.token.rights != crate::capability::Rights::S.bits()
        || lease.token.mac == 0
    {
        return Err(SpawnEndpointLeaseValidationErrorV1::InvalidToken);
    }
    Ok(())
}

/// Exact libOS-selected admission for one reserved initial image.
///
/// The target PID is policy data chosen by the libOS. The embedded lease is
/// Kernel-minted mechanism authority held by the exact syscall caller. The
/// Kernel authenticates that live resource generation before allocating any
/// target state; this copyable descriptor cannot mint or delegate authority.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct BootstrapInitialImageAdmissionV1 {
    pub version: u16,
    pub size: u16,
    /// V1 accepts zero only.
    pub reserved0: u32,
    pub holder_pid: u32,
    pub expected_reserved_pid: u32,
    pub endpoint_lease: SpawnEndpointLeaseV1,
    /// V1 accepts zero only.
    pub reserved1: u64,
    /// V1 accepts zero only.
    pub reserved2: u64,
}

impl core::fmt::Debug for BootstrapInitialImageAdmissionV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("BootstrapInitialImageAdmissionV1")
            .field("holder_pid", &self.holder_pid)
            .field("expected_reserved_pid", &self.expected_reserved_pid)
            .field("endpoint_generation", &self.endpoint_lease.generation)
            .finish_non_exhaustive()
    }
}

pub const BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1: u16 =
    core::mem::size_of::<BootstrapInitialImageAdmissionV1>() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootstrapInitialImageAdmissionValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    NonZeroReserved,
    InvalidHolderPid,
    InvalidReservedPid,
    HolderTargetCollision,
    InvalidEndpointLease,
}

/// Validate descriptor shape without interpreting service identity policy or
/// authenticating the live resource-table generation.
pub fn validate_bootstrap_initial_image_admission_v1(
    admission: &BootstrapInitialImageAdmissionV1,
) -> Result<(), BootstrapInitialImageAdmissionValidationErrorV1> {
    if admission.version != BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1 {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::UnsupportedVersion);
    }
    if admission.size != BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1 {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::InvalidSize);
    }
    if admission.reserved0 != 0 || admission.reserved1 != 0 || admission.reserved2 != 0 {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::NonZeroReserved);
    }
    if !exact_pid_identity_is_valid_v1(admission.holder_pid) {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::InvalidHolderPid);
    }
    if !exact_pid_identity_is_valid_v1(admission.expected_reserved_pid)
        || pid_slot_v1(admission.expected_reserved_pid) >= PID_RESERVED_SERVICE_BOUND_V1
        || pid_generation_v1(admission.expected_reserved_pid) != 0
    {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::InvalidReservedPid);
    }
    if admission.holder_pid == admission.expected_reserved_pid {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::HolderTargetCollision);
    }
    if validate_spawn_endpoint_lease_v1(&admission.endpoint_lease, admission.holder_pid).is_err() {
        return Err(BootstrapInitialImageAdmissionValidationErrorV1::InvalidEndpointLease);
    }
    Ok(())
}

/// Exact base BootInfo and optional initial export, snapshotted before any
/// publication. ABI 0x0018 replaces V1 on both 617/623; no legacy dual-read.
/// An export is admitted only by the creator-owned bootstrap origin. Kernel
/// derivation retains a separate final BootInfo seal digest, never overwriting
/// this base-input commitment or treating it as capability authentication.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageCreationInputsV2 {
    pub version: u16,
    pub size: u16,
    pub reserved0: u32,
    pub namespace: crate::namespace::NamespaceConfig,
    pub bootinfo_ptr: u64,
    pub bootinfo_len: u64,
    pub bootinfo_digest: Digest256,
    pub export_kind: u16,
    pub reserved1: u16,
    pub reserved2: u32,
    pub initial_export: crate::initial_image_export::InitialImageExportRequestV1,
}

pub const INITIAL_IMAGE_CREATION_INPUTS_VERSION_V2: u16 = 2;
pub const INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2: u16 = 336;
const _: () = {
    assert!(core::mem::size_of::<InitialImageCreationInputsV2>() == 336);
    assert!(core::mem::align_of::<InitialImageCreationInputsV2>() == 8);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, namespace) == 8);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, bootinfo_ptr) == 24);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, bootinfo_len) == 32);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, bootinfo_digest) == 40);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, export_kind) == 72);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, reserved1) == 74);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, reserved2) == 76);
    assert!(core::mem::offset_of!(InitialImageCreationInputsV2, initial_export) == 80);
};

/// Validate copied base bytes, not a final Kernel-produced BootInfo. The
/// Kernel reader must call this after snapshotting user bytes as well.
pub fn validate_initial_image_base_bootinfo_v2(bootinfo: &[u8], has_export: bool) -> bool {
    use crate::bootinfo::*;
    if validate_bootinfo_blob_structure_v1(bootinfo).is_err() {
        return false;
    }
    if has_export
        && bootinfo.len()
            > BOOTINFO_MAX_BYTES_V1
                - crate::initial_image_export::INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1
    {
        return false;
    }
    // The structural validator above established the complete bounded walk.
    let header = unsafe { core::ptr::read_unaligned(bootinfo.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let offset = usize::from(header.header_len);
    let records =
        unsafe { BootRecordIter::new(bootinfo.as_ptr().add(offset), bootinfo.len() - offset) };
    let mut has_caps = false;
    for record in records {
        if record.header.record_type == BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1 {
            return false;
        }
        has_caps |= record.header.record_type == BOOTREC_CAP_ARRAY;
    }
    !has_export || has_caps
}

impl InitialImageCreationInputsV2 {
    pub fn from_bootinfo(
        namespace: crate::namespace::NamespaceConfig,
        bootinfo: &[u8],
        initial_export: Option<&crate::initial_image_export::InitialImageExportRequestV1>,
    ) -> Option<Self> {
        use crate::initial_image_export::*;
        if !validate_initial_image_base_bootinfo_v2(bootinfo, initial_export.is_some()) {
            return None;
        }
        let inputs = Self {
            version: INITIAL_IMAGE_CREATION_INPUTS_VERSION_V2,
            size: INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2,
            reserved0: 0,
            namespace,
            bootinfo_ptr: bootinfo.as_ptr() as u64,
            bootinfo_len: bootinfo.len() as u64,
            bootinfo_digest: crate::bootinfo::bootinfo_content_digest_v1(bootinfo),
            export_kind: if initial_export.is_some() {
                INITIAL_IMAGE_EXPORT_BUNDLE_V1
            } else {
                INITIAL_IMAGE_EXPORT_NONE
            },
            reserved1: 0,
            reserved2: 0,
            initial_export: initial_export.copied().unwrap_or_default(),
        };
        inputs.is_structurally_valid().then_some(inputs)
    }

    pub fn is_structurally_valid(&self) -> bool {
        use crate::initial_image_export::*;
        let export_valid = match self.export_kind {
            INITIAL_IMAGE_EXPORT_NONE => {
                self.initial_export == InitialImageExportRequestV1::default()
            }
            INITIAL_IMAGE_EXPORT_BUNDLE_V1 => {
                validate_initial_image_export_request_v1(&self.initial_export).is_ok()
                    && self.bootinfo_len
                        <= (crate::bootinfo::BOOTINFO_MAX_BYTES_V1
                            - INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1)
                            as u64
            }
            _ => false,
        };
        self.version == INITIAL_IMAGE_CREATION_INPUTS_VERSION_V2
            && self.size == INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2
            && self.reserved0 == 0
            && self.reserved1 == 0
            && self.reserved2 == 0
            && export_valid
            && self.namespace.version == crate::namespace::VERSION_V1
            && self.namespace.has_valid_reserved()
            && self.bootinfo_ptr != 0
            && self.bootinfo_len >= core::mem::size_of::<crate::bootinfo::ExoAbiHeaderV1>() as u64
            && self.bootinfo_len <= crate::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64
            && self.bootinfo_ptr.checked_add(self.bootinfo_len).is_some()
    }

    /// Content identity only. Invalid envelopes have no commitment accessor.
    pub fn creation_input_digest(&self) -> Option<Digest256> {
        if !self.is_structurally_valid() {
            return None;
        }
        Some(
            crate::initial_image_export::initial_image_creation_input_digest_v2(
                &self.namespace,
                self.bootinfo_digest,
                (self.export_kind == crate::initial_image_export::INITIAL_IMAGE_EXPORT_BUNDLE_V1)
                    .then_some(&self.initial_export),
            ),
        )
    }
}

/// Policy-free registration commitment supplied by the libOS before a
/// dynamic initial-image target exists.
///
/// The Kernel fills target PID/root/address-revision and transaction
/// generation. This descriptor carries only exact caller/endpoint mechanism
/// identity and opaque commitments; it does not encode process, personality,
/// namespace, lifecycle, or scheduling policy.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct EnvCreateRequestV3 {
    pub version: u16,
    pub size: u16,
    /// Exactly one `EXECUTION_CREATION_ADMISSION_*_V1` class.
    pub flags: u32,
    pub initiator_pid: u32,
    /// V3 accepts zero only. This explicit word also removes implicit padding
    /// before the embedded generation-aligned endpoint lease.
    pub reserved0: u32,
    pub endpoint_lease: SpawnEndpointLeaseV1,
    pub registration_nonce: Correlation128,
    pub registration_digest: Digest256,
    /// V3 accepts zero only.
    pub reserved1: u64,
}

impl core::fmt::Debug for EnvCreateRequestV3 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EnvCreateRequestV3")
            .field("version", &self.version)
            .field("flags", &self.flags)
            .field("initiator_pid", &self.initiator_pid)
            .field("endpoint_lease", &self.endpoint_lease)
            .field("registration_nonce", &self.registration_nonce)
            .field("registration_digest", &self.registration_digest)
            .finish_non_exhaustive()
    }
}

impl EnvCreateRequestV3 {
    pub fn is_structurally_valid(&self) -> bool {
        validate_env_create_request_v3(self).is_ok()
    }
}

/// Kernel-filled result for one dynamic initial-image creation.
///
/// The copyable result is an exact mechanism observation only. It grants no
/// scheduling authority and cannot by itself establish acceptance or release
/// proof. The returned binding must reproduce every libOS-origin commitment
/// from `EnvCreateRequestV3` and bind them to the Kernel-created target.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct EnvCreateResultV3 {
    pub version: u16,
    pub size: u16,
    /// Must exactly reproduce `EnvCreateRequestV3.flags`.
    pub flags: u32,
    pub pid: u32,
    /// V3 accepts zero only.
    pub reserved0: u32,
    pub root: CapToken,
    pub abort: EnvAbortCapabilityV1,
    pub binding: ExecutionCreationBindingV1,
    /// Exact Kernel-minted MappingLease/address-space lifetime identity.
    ///
    /// D4 adds this observation at the ABI `0x0012` atomic cutover so the
    /// retained creator custody can construct the complete lifecycle policy
    /// envelope without a second query, inference, or Kernel policy parsing.
    /// Copying the value grants no mapping or scheduling authority.
    pub address_space_incarnation: u64,
}

impl core::fmt::Debug for EnvCreateResultV3 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EnvCreateResultV3")
            .field("version", &self.version)
            .field("flags", &self.flags)
            .field("pid", &self.pid)
            .field("creator_pid", &self.abort.creator_pid)
            .field(
                "transaction_generation",
                &self.binding.transaction_generation,
            )
            .field("endpoint_pid", &self.binding.endpoint_pid)
            .field(
                "endpoint_binding_generation",
                &self.binding.endpoint_binding_generation,
            )
            .field("address_space_incarnation", &self.address_space_incarnation)
            .finish_non_exhaustive()
    }
}

impl EnvCreateResultV3 {
    pub fn is_structurally_valid_for(&self, request: &EnvCreateRequestV3) -> bool {
        validate_env_create_result_v3(request, self).is_ok()
    }
}

pub const ENV_CREATE_REQUEST_SIZE_V3: u16 = core::mem::size_of::<EnvCreateRequestV3>() as u16;
pub const ENV_CREATE_RESULT_SIZE_V3: u16 = core::mem::size_of::<EnvCreateResultV3>() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvCreateValidationErrorV3 {
    UnsupportedRequestVersion,
    InvalidRequestSize,
    UnknownRequestFlags,
    NonZeroRequestReserved,
    InvalidInitiatorPid,
    InvalidEndpointLease,
    EndpointInitiatorMismatch,
    ZeroRegistrationNonce,
    ZeroRegistrationDigest,
    UnsupportedResultVersion,
    InvalidResultSize,
    UnknownResultFlags,
    NonZeroResultReserved,
    InvalidResultPid,
    InvalidRootCapability,
    InvalidAbortAuthority,
    InvalidExecutionCreationBinding,
    InvalidAddressSpaceIncarnation,
    ResultPidBindingMismatch,
    AbortTargetMismatch,
    AbortCreatorMismatch,
    AbortRootMismatch,
    RequestBindingMismatch,
    ReturnedPidMismatch,
}

pub fn validate_env_create_request_v3(
    request: &EnvCreateRequestV3,
) -> Result<(), EnvCreateValidationErrorV3> {
    if request.version != ENV_CREATE_REQUEST_VERSION_V3 {
        return Err(EnvCreateValidationErrorV3::UnsupportedRequestVersion);
    }
    if request.size != ENV_CREATE_REQUEST_SIZE_V3 {
        return Err(EnvCreateValidationErrorV3::InvalidRequestSize);
    }
    if !crate::execution_creation::execution_creation_admission_class_is_exact_v1(request.flags) {
        return Err(EnvCreateValidationErrorV3::UnknownRequestFlags);
    }
    if request.reserved0 != 0 || request.reserved1 != 0 {
        return Err(EnvCreateValidationErrorV3::NonZeroRequestReserved);
    }
    if !exact_pid_identity_is_valid_v1(request.initiator_pid) {
        return Err(EnvCreateValidationErrorV3::InvalidInitiatorPid);
    }
    if validate_spawn_endpoint_lease_v1(
        &request.endpoint_lease,
        request.endpoint_lease.endpoint_pid,
    )
    .is_err()
    {
        return Err(EnvCreateValidationErrorV3::InvalidEndpointLease);
    }
    if request.endpoint_lease.endpoint_pid != request.initiator_pid {
        return Err(EnvCreateValidationErrorV3::EndpointInitiatorMismatch);
    }
    if request.registration_nonce.is_zero() {
        return Err(EnvCreateValidationErrorV3::ZeroRegistrationNonce);
    }
    if request.registration_digest.is_zero() {
        return Err(EnvCreateValidationErrorV3::ZeroRegistrationDigest);
    }
    Ok(())
}

pub fn validate_env_create_result_v3(
    request: &EnvCreateRequestV3,
    result: &EnvCreateResultV3,
) -> Result<(), EnvCreateValidationErrorV3> {
    validate_env_create_request_v3(request)?;
    if result.version != ENV_CREATE_RESULT_VERSION_V3 {
        return Err(EnvCreateValidationErrorV3::UnsupportedResultVersion);
    }
    if result.size != ENV_CREATE_RESULT_SIZE_V3 {
        return Err(EnvCreateValidationErrorV3::InvalidResultSize);
    }
    if result.flags != request.flags {
        return Err(EnvCreateValidationErrorV3::UnknownResultFlags);
    }
    if result.reserved0 != 0 {
        return Err(EnvCreateValidationErrorV3::NonZeroResultReserved);
    }
    if !is_dynamic_pid_v1(result.pid) {
        return Err(EnvCreateValidationErrorV3::InvalidResultPid);
    }

    if !env_root_capability_is_exact(result.pid, result.root) {
        return Err(EnvCreateValidationErrorV3::InvalidRootCapability);
    }

    if !env_abort_authority_is_exact(result.pid, result.abort.creator_pid, result.abort) {
        return Err(EnvCreateValidationErrorV3::InvalidAbortAuthority);
    }

    if validate_execution_creation_binding_v1(&result.binding).is_err() {
        return Err(EnvCreateValidationErrorV3::InvalidExecutionCreationBinding);
    }
    if result.address_space_incarnation == 0 {
        return Err(EnvCreateValidationErrorV3::InvalidAddressSpaceIncarnation);
    }
    if result.pid != result.binding.target_pid {
        return Err(EnvCreateValidationErrorV3::ResultPidBindingMismatch);
    }
    if result.abort.target_pid != result.pid {
        return Err(EnvCreateValidationErrorV3::AbortTargetMismatch);
    }
    if result.abort.creator_pid != result.binding.initiator_pid {
        return Err(EnvCreateValidationErrorV3::AbortCreatorMismatch);
    }
    if result.abort.root != result.binding.target_root {
        return Err(EnvCreateValidationErrorV3::AbortRootMismatch);
    }
    if result.binding.flags != request.flags
        || result.binding.initiator_pid != request.initiator_pid
        || result.binding.endpoint_pid != request.endpoint_lease.endpoint_pid
        || result.binding.endpoint_binding_generation != request.endpoint_lease.generation
        || result.binding.registration_nonce != request.registration_nonce
        || result.binding.registration_digest != request.registration_digest
    {
        return Err(EnvCreateValidationErrorV3::RequestBindingMismatch);
    }
    Ok(())
}

/// Validate one complete syscall delivery without treating the copyout buffer
/// as the authority for the target that the Kernel actually created.
///
/// `returned_pid` is the full generation-tagged positive syscall return.  A
/// malformed or cross-wired result must be reconciled using this PID and the
/// original request, never `result.pid` or `result.abort`.
pub fn validate_delivered_env_create_result_v3(
    request: &EnvCreateRequestV3,
    returned_pid: u32,
    result: &EnvCreateResultV3,
) -> Result<(), EnvCreateValidationErrorV3> {
    if !is_dynamic_pid_v1(returned_pid) || result.pid != returned_pid {
        return Err(EnvCreateValidationErrorV3::ReturnedPidMismatch);
    }
    validate_env_create_result_v3(request, result)
}

/// Compare only the request-key mechanism identity retained by the Kernel.
/// This helper grants no transition authority and deliberately ignores every
/// field of an unvalidated result copyout.
pub fn env_create_request_key_matches_binding_v3(
    request: &EnvCreateRequestV3,
    returned_pid: u32,
    current_creator_pid: u32,
    binding: &ExecutionCreationBindingV1,
) -> bool {
    validate_env_create_request_v3(request).is_ok()
        && validate_execution_creation_binding_v1(binding).is_ok()
        && is_dynamic_pid_v1(returned_pid)
        && request.initiator_pid == current_creator_pid
        && request.endpoint_lease.endpoint_pid == current_creator_pid
        && binding.flags == request.flags
        && binding.target_pid == returned_pid
        && binding.initiator_pid == current_creator_pid
        && binding.endpoint_pid == request.endpoint_lease.endpoint_pid
        && binding.endpoint_binding_generation == request.endpoint_lease.generation
        && binding.registration_nonce == request.registration_nonce
        && binding.registration_digest == request.registration_digest
}

/// Observation-only receipt for request-keyed teardown of one delivered but
/// unvalidated V3 creation. `state=TARGET_ABSENT` is published only after the
/// exact Proc generation, memory, resource, admission, and creation custody
/// are terminal. It is never scheduling authority, acceptance evidence, or
/// release proof. `replayed=1` means the exact same absence was already
/// recorded; no resource generation was released again.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct EnvCreateReconcileReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub state: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub replayed: u8,
    pub returned_pid: u32,
    /// V1 accepts zero only.
    pub reserved0: u32,
    pub binding: ExecutionCreationBindingV1,
}

impl core::fmt::Debug for EnvCreateReconcileReceiptV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EnvCreateReconcileReceiptV1")
            .field("state", &self.state)
            .field("replayed", &self.replayed)
            .field("returned_pid", &self.returned_pid)
            .field("binding", &self.binding)
            .finish_non_exhaustive()
    }
}

pub const ENV_CREATE_RECONCILE_RECEIPT_SIZE_V1: u16 =
    core::mem::size_of::<EnvCreateReconcileReceiptV1>() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvCreateReconcileValidationErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    InvalidState,
    AcceptanceClaimed,
    ReleaseProofClaimed,
    InvalidReplayFlag,
    NonZeroReserved,
    RequestKeyMismatch,
}

pub fn validate_env_create_reconcile_receipt_v1(
    request: &EnvCreateRequestV3,
    returned_pid: u32,
    current_creator_pid: u32,
    receipt: &EnvCreateReconcileReceiptV1,
) -> Result<(), EnvCreateReconcileValidationErrorV1> {
    if receipt.version != ENV_CREATE_RECONCILE_RECEIPT_VERSION_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::UnsupportedVersion);
    }
    if receipt.size != ENV_CREATE_RECONCILE_RECEIPT_SIZE_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidSize);
    }
    if receipt.state != ENV_CREATE_RECONCILE_STATE_TARGET_ABSENT_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidState);
    }
    if receipt.acceptance_eligible != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::AcceptanceClaimed);
    }
    if receipt.release_proof != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::ReleaseProofClaimed);
    }
    if receipt.replayed > 1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidReplayFlag);
    }
    if receipt.reserved0 != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::NonZeroReserved);
    }
    if receipt.returned_pid != returned_pid
        || !env_create_request_key_matches_binding_v3(
            request,
            returned_pid,
            current_creator_pid,
            &receipt.binding,
        )
    {
        return Err(EnvCreateReconcileValidationErrorV1::RequestKeyMismatch);
    }
    Ok(())
}

/// TargetAbsent observation for a bootstrap result delivery that
/// could not be validated. No result token is reflected into this receipt;
/// every identity field comes from retained Kernel binding/journal state.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootstrapInitialImageReconcileReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub state: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub replayed: u8,
    pub returned_pid: u32,
    pub expected_reserved_pid: u32,
    pub creator_pid: u32,
    /// V1 accepts zero only.
    pub reserved0: u32,
    pub target_root: u64,
    pub seal_generation: u64,
    pub target_address_revision: u64,
}

pub const BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_SIZE_V1: u16 =
    core::mem::size_of::<BootstrapInitialImageReconcileReceiptV1>() as u16;

pub fn validate_bootstrap_initial_image_reconcile_receipt_v1(
    expected_reserved_pid: u32,
    expected_creator_pid: u32,
    expected_delivery_epoch: u64,
    receipt: &BootstrapInitialImageReconcileReceiptV1,
) -> Result<(), EnvCreateReconcileValidationErrorV1> {
    if receipt.version != BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_VERSION_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::UnsupportedVersion);
    }
    if receipt.size != BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_SIZE_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidSize);
    }
    if receipt.state != BOOTSTRAP_INITIAL_IMAGE_RECONCILE_STATE_TARGET_ABSENT_V1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidState);
    }
    if receipt.acceptance_eligible != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::AcceptanceClaimed);
    }
    if receipt.release_proof != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::ReleaseProofClaimed);
    }
    if receipt.replayed > 1 {
        return Err(EnvCreateReconcileValidationErrorV1::InvalidReplayFlag);
    }
    if receipt.reserved0 != 0 {
        return Err(EnvCreateReconcileValidationErrorV1::NonZeroReserved);
    }
    if receipt.returned_pid != expected_reserved_pid
        || receipt.expected_reserved_pid != expected_reserved_pid
        || receipt.creator_pid != expected_creator_pid
        || !exact_pid_identity_is_valid_v1(expected_reserved_pid)
        || pid_slot_v1(expected_reserved_pid) >= PID_RESERVED_SERVICE_BOUND_V1
        || pid_generation_v1(expected_reserved_pid) != 0
        || !exact_pid_identity_is_valid_v1(expected_creator_pid)
        || expected_creator_pid == expected_reserved_pid
        || receipt.target_root == 0
        || receipt.target_root % crate::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1
            != 0
        || expected_delivery_epoch == 0
        || expected_delivery_epoch > BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
        || receipt.seal_generation != expected_delivery_epoch
        || receipt.target_address_revision == 0
    {
        return Err(EnvCreateReconcileValidationErrorV1::RequestKeyMismatch);
    }
    Ok(())
}

const _: [(); 104] = [(); core::mem::size_of::<EnvCreateRequestV3>()];
const _: [(); 64] = [(); core::mem::size_of::<BootstrapInitialImageAdmissionV1>()];
const _: [(); 184] = [(); core::mem::size_of::<EnvCreateResultV3>()];
const _: [(); 120] = [(); core::mem::size_of::<EnvCreateReconcileReceiptV1>()];
const _: [(); 48] = [(); core::mem::size_of::<BootstrapInitialImageReconcileReceiptV1>()];
const _: [(); 80] = [(); core::mem::size_of::<BootstrapInitialImageDeliveryV1>()];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnvAbortReceiptV1 {
    pub version: u32,
    pub pid: u32,
    pub root_res_id: u32,
    pub shared_root_remaining: u32,
    pub root: u64,
    pub unmapped_pages: u32,
    pub unmapped_blocks: u32,
    pub expected_high_leaf_count: u32,
    pub cleared_high_leaf_count: u32,
    pub proc_mem_removed: u8,
    pub page_tables_reclaimed: u8,
    pub reserved0: [u8; 6],
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProcStateV1 {
    #[default]
    Unknown = 0,
    Running = 1,
    Runnable = 2,
    Dormant = 3,
}

/// AArch64 SYS_EXO_PROC_STATS mode. With x0..x2 and x4..x5 zero, return
/// the 1 kHz counter at entry to the current kernel boot.
pub const PROC_STATS_MODE_BOOT_ORIGIN_V1: u64 = 2;

pub const SNAPSHOT_VERSION_V1: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcStatsSnapshotV1 {
    pub version: u32,
    pub total_slots: u32,
    pub active_count: u32,
    pub returned_count: u32,
    pub running_count: u32,
    pub truncated_count: u32,
    pub scheduler_ticks: u64,
    pub reserved0: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcStatEntryV1 {
    pub pid: u32,
    pub state: ProcStateV1,
    pub current_core: i16,
    pub reserved0: u16,
    pub linux_tgid: u32,
    /// Time this PID executed, in the 1 kHz domain of `scheduler_ticks`. On
    /// AArch64 it excludes every wait (WFI and the wake poll before it), so the
    /// difference of two samples is CPU use. It never decreases for one PID.
    pub total_ticks: u64,
    pub last_run_tick: u64,
    pub cr3_phys: u64,
    pub entry_point: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    #[test]
    fn generation_tagged_pid_layout_is_stable_and_rejects_slot_only_aliases() {
        let dynamic = (7 << PID_INDEX_BITS_V1) | PID_RESERVED_SERVICE_BOUND_V1 as u32;
        let upper_bit_alias = dynamic | (1 << (PID_INDEX_BITS_V1 + PID_GENERATION_BITS_V1));
        let reserved_generation_alias = (1 << PID_INDEX_BITS_V1) | 1;
        assert_eq!(PID_SLOT_COUNT_V1, 4096);
        assert_eq!(pid_slot_v1(dynamic), PID_RESERVED_SERVICE_BOUND_V1);
        assert_eq!(pid_generation_v1(dynamic), 7);
        assert!(exact_pid_identity_is_valid_v1(dynamic));
        assert!(exact_pid_identity_is_valid_v1(1));
        assert!(!exact_pid_identity_is_valid_v1(0));
        assert!(!exact_pid_identity_is_valid_v1(upper_bit_alias));
        assert!(!exact_pid_identity_is_valid_v1(reserved_generation_alias));
        assert!(!exact_pid_identity_is_valid_v1(
            PID_RESERVED_SERVICE_BOUND_V1 as u32
        ));
        assert!(is_dynamic_pid_v1(dynamic));
        assert!(!is_dynamic_pid_v1(PID_RESERVED_SERVICE_BOUND_V1 as u32));
        assert!(!is_dynamic_pid_v1(1 << PID_INDEX_BITS_V1));
        assert!(!pid_layout_is_valid_v1(
            1 << (PID_INDEX_BITS_V1 + PID_GENERATION_BITS_V1)
        ));
        assert!(!is_dynamic_pid_v1(upper_bit_alias));
    }

    fn dynamic_pid(slot: u32, generation: u32) -> u32 {
        (generation << PID_INDEX_BITS_V1) | slot
    }

    fn endpoint_lease(endpoint_pid: u32, generation: u64) -> SpawnEndpointLeaseV1 {
        SpawnEndpointLeaseV1 {
            version: SPAWN_ENDPOINT_LEASE_VERSION_V1,
            size: SPAWN_ENDPOINT_LEASE_SIZE_V1,
            endpoint_pid,
            generation,
            token: CapToken {
                res_id: crate::capability::ResId::make(SPAWN_ENDPOINT_RESOURCE_TYPE, endpoint_pid)
                    .0,
                rights: crate::capability::Rights::S.bits(),
                mac: 0x9876,
            },
        }
    }

    fn bootstrap_admission(
        holder_pid: u32,
        expected_reserved_pid: u32,
    ) -> BootstrapInitialImageAdmissionV1 {
        BootstrapInitialImageAdmissionV1 {
            version: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
            size: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1,
            holder_pid,
            expected_reserved_pid,
            endpoint_lease: endpoint_lease(holder_pid, 9),
            ..BootstrapInitialImageAdmissionV1::default()
        }
    }

    fn create_bootstrap_result(creator_pid: u32, pid: u32) -> BootstrapInitialImageResultV1 {
        BootstrapInitialImageResultV1 {
            version: BOOTSTRAP_INITIAL_IMAGE_RESULT_VERSION_V1,
            pid,
            root: CapToken {
                res_id: crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0,
                rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 0x1234,
            },
            abort: EnvAbortCapabilityV1 {
                version: ENV_ABORT_CAPABILITY_VERSION_V1,
                creator_pid,
                target_pid: pid,
                root: 0x4000,
                token: CapToken {
                    res_id: crate::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, pid).0,
                    rights: crate::capability::Rights::A.bits(),
                    mac: 0x5678,
                },
                ..EnvAbortCapabilityV1::default()
            },
        }
    }

    fn create_request_v3() -> EnvCreateRequestV3 {
        EnvCreateRequestV3 {
            version: ENV_CREATE_REQUEST_VERSION_V3,
            size: ENV_CREATE_REQUEST_SIZE_V3,
            flags: crate::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            initiator_pid: 1,
            endpoint_lease: endpoint_lease(1, 9),
            registration_nonce: Correlation128::from_bytes([0x5a; 16]),
            registration_digest: Digest256::from_bytes([0xa5; 32]),
            ..EnvCreateRequestV3::default()
        }
    }

    fn create_result_v3(request: EnvCreateRequestV3) -> EnvCreateResultV3 {
        let pid = dynamic_pid(PID_RESERVED_SERVICE_BOUND_V1 as u32, 4);
        let target_root = 0x4000;
        EnvCreateResultV3 {
            version: ENV_CREATE_RESULT_VERSION_V3,
            size: ENV_CREATE_RESULT_SIZE_V3,
            flags: request.flags,
            pid,
            root: CapToken {
                res_id: crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0,
                rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 0x1234,
            },
            abort: EnvAbortCapabilityV1 {
                version: ENV_ABORT_CAPABILITY_VERSION_V1,
                creator_pid: request.initiator_pid,
                target_pid: pid,
                root: target_root,
                token: CapToken {
                    res_id: crate::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, pid).0,
                    rights: crate::capability::Rights::A.bits(),
                    mac: 0x5678,
                },
                ..EnvAbortCapabilityV1::default()
            },
            binding: ExecutionCreationBindingV1 {
                version: crate::execution_creation::EXECUTION_CREATION_ABI_VERSION_V1,
                size: crate::execution_creation::EXECUTION_CREATION_BINDING_SIZE_V1,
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

    #[test]
    fn env_create_v3_request_rejects_noncanonical_or_fabricated_identity() {
        let valid = create_request_v3();
        let cases = [
            EnvCreateRequestV3 {
                version: ENV_CREATE_REQUEST_VERSION_V3 + 1,
                ..valid
            },
            EnvCreateRequestV3 {
                size: ENV_CREATE_REQUEST_SIZE_V3 - 1,
                ..valid
            },
            EnvCreateRequestV3 { flags: 0, ..valid },
            EnvCreateRequestV3 {
                flags: crate::execution_creation::EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
                    | crate::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
                ..valid
            },
            EnvCreateRequestV3 {
                flags: 1 << 31,
                ..valid
            },
            EnvCreateRequestV3 {
                reserved0: 1,
                ..valid
            },
            EnvCreateRequestV3 {
                reserved1: 1,
                ..valid
            },
            EnvCreateRequestV3 {
                initiator_pid: PID_RESERVED_SERVICE_BOUND_V1 as u32,
                ..valid
            },
            EnvCreateRequestV3 {
                endpoint_lease: endpoint_lease(1 << PID_INDEX_BITS_V1, 9),
                ..valid
            },
            EnvCreateRequestV3 {
                endpoint_lease: endpoint_lease(1, 0),
                ..valid
            },
            EnvCreateRequestV3 {
                endpoint_lease: SpawnEndpointLeaseV1 {
                    token: CapToken {
                        rights: crate::capability::Rights::S.bits()
                            | crate::capability::Rights::D.bits(),
                        ..valid.endpoint_lease.token
                    },
                    ..valid.endpoint_lease
                },
                ..valid
            },
            EnvCreateRequestV3 {
                registration_nonce: Correlation128::zero(),
                ..valid
            },
            EnvCreateRequestV3 {
                registration_digest: Digest256::zero(),
                ..valid
            },
        ];
        for candidate in cases {
            assert!(validate_env_create_request_v3(&candidate).is_err());
        }

        let different_mechanism_participant = EnvCreateRequestV3 {
            endpoint_lease: endpoint_lease(2, 9),
            ..valid
        };
        assert_eq!(
            validate_env_create_request_v3(&different_mechanism_participant),
            Err(EnvCreateValidationErrorV3::EndpointInitiatorMismatch)
        );
    }

    #[test]
    fn creation_results_refuse_weak_tokens_and_foreign_identities() {
        type E = EnvCreateValidationErrorV3;
        let request = create_request_v3();
        let valid = create_result_v3(request);
        assert_eq!(validate_env_create_result_v3(&request, &valid), Ok(()));
        let cases: [(fn(&mut EnvCreateResultV3), E); 13] = [
            (|r| r.version += 1, E::UnsupportedResultVersion),
            (|r| r.size -= 1, E::InvalidResultSize),
            (|r| r.flags = 1 << 31, E::UnknownResultFlags),
            (|r| r.reserved0 = 1, E::NonZeroResultReserved),
            (|r| r.pid &= PID_SLOT_MASK_V1, E::InvalidResultPid),
            (|r| r.root.mac = 0, E::InvalidRootCapability),
            (|r| r.root.rights |= 1 << 31, E::InvalidRootCapability),
            (
                |r| r.abort.token.rights |= 1 << 31,
                E::InvalidAbortAuthority,
            ),
            (
                |r| r.address_space_incarnation = 0,
                E::InvalidAddressSpaceIncarnation,
            ),
            (|r| r.binding.target_pid += 1, E::ResultPidBindingMismatch),
            (|r| r.abort.creator_pid = 2, E::AbortCreatorMismatch),
            (|r| r.abort.root += 0x1000, E::AbortRootMismatch),
            (
                |r| r.binding.endpoint_binding_generation += 1,
                E::RequestBindingMismatch,
            ),
        ];
        for (mutate, error) in cases {
            let mut altered = valid;
            mutate(&mut altered);
            assert_eq!(
                validate_env_create_result_v3(&request, &altered),
                Err(error)
            );
        }

        type B = BootstrapInitialImageResultValidationErrorV1;
        let valid = create_bootstrap_result(1, 3);
        assert_eq!(
            validate_bootstrap_initial_image_result_v1(&valid, 1, 3),
            Ok(())
        );
        assert_eq!(
            validate_bootstrap_initial_image_result_v1(&valid, 1, create_result_v3(request).pid),
            Err(B::InvalidExpectedReservedPid)
        );
        let cases: [(fn(&mut BootstrapInitialImageResultV1), B); 6] = [
            (|r| r.pid = 4, B::UnexpectedResultPid),
            (|r| r.root.mac = 0, B::InvalidRootCapability),
            (|r| r.abort.token.mac = 0, B::InvalidAbortAuthority),
            (|r| r.abort.root += 1, B::InvalidAbortAuthority),
            (|r| r.abort.creator_pid = 2, B::InvalidAbortAuthority),
            (|r| r.abort.target_pid = 4, B::InvalidAbortAuthority),
        ];
        for (mutate, error) in cases {
            let mut altered = valid;
            mutate(&mut altered);
            assert_eq!(
                validate_bootstrap_initial_image_result_v1(&altered, 1, 3),
                Err(error)
            );
        }
    }

    #[test]
    fn bootstrap_reconcile_receipt_is_bound_to_its_request_and_claims_nothing() {
        type E = EnvCreateReconcileValidationErrorV1;
        let valid = BootstrapInitialImageReconcileReceiptV1 {
            version: BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_VERSION_V1,
            size: BOOTSTRAP_INITIAL_IMAGE_RECONCILE_RECEIPT_SIZE_V1,
            state: BOOTSTRAP_INITIAL_IMAGE_RECONCILE_STATE_TARGET_ABSENT_V1,
            returned_pid: 3,
            expected_reserved_pid: 3,
            creator_pid: 1,
            target_root: 0x4000,
            seal_generation: 9,
            target_address_revision: 11,
            ..Default::default()
        };
        let validate = validate_bootstrap_initial_image_reconcile_receipt_v1;
        assert_eq!(validate(3, 1, 9, &valid), Ok(()));
        for (pid, creator, epoch) in [(4, 1, 9), (3, 2, 9), (3, 1, 10)] {
            assert_eq!(
                validate(pid, creator, epoch, &valid),
                Err(E::RequestKeyMismatch)
            );
        }
        let cases: [(fn(&mut BootstrapInitialImageReconcileReceiptV1), E); 6] = [
            (|r| r.state = 0, E::InvalidState),
            (|r| r.acceptance_eligible = 1, E::AcceptanceClaimed),
            (|r| r.release_proof = 1, E::ReleaseProofClaimed),
            (|r| r.replayed = 2, E::InvalidReplayFlag),
            (|r| r.reserved0 = 1, E::NonZeroReserved),
            (|r| r.target_root += 1, E::RequestKeyMismatch),
        ];
        for (mutate, error) in cases {
            let mut altered = valid;
            mutate(&mut altered);
            assert_eq!(validate(3, 1, 9, &altered), Err(error));
        }
    }

    #[test]
    fn debug_output_names_no_token_root_or_reserved_word() {
        let request = create_request_v3();
        let result = create_result_v3(request);
        for debug in [
            format!("{:?}", request.endpoint_lease),
            format!("{request:?}"),
            format!("{:?}", result.abort),
            format!("{result:?}"),
            format!("{:?}", create_bootstrap_result(1, 3)),
        ] {
            for hidden in ["root", "token", "res_id", "rights", "mac", "reserved"] {
                assert!(!debug.contains(hidden), "{hidden}: {debug}");
            }
        }
        assert!(!format!("{result:?}").contains("registration"));
    }

    #[test]
    fn delivered_v3_crosswire_always_reconciles_the_raw_returned_pid_key() {
        let request_a = create_request_v3();
        let result_a = create_result_v3(request_a);
        let returned_a = result_a.pid;
        assert_eq!(
            validate_delivered_env_create_result_v3(&request_a, returned_a, &result_a),
            Ok(())
        );

        let request_b = EnvCreateRequestV3 {
            registration_nonce: Correlation128::from_bytes([0x6b; 16]),
            registration_digest: Digest256::from_bytes([0xb6; 32]),
            ..request_a
        };
        let result_b = create_result_v3(request_b);
        assert_eq!(
            validate_delivered_env_create_result_v3(&request_a, returned_a, &result_b),
            Err(EnvCreateValidationErrorV3::RequestBindingMismatch),
            "a full result-B crosswire must not redirect reconciliation away from returned A"
        );

        let different_pid = dynamic_pid(PID_RESERVED_SERVICE_BOUND_V1 as u32 + 1, 4);
        let abort_only_b = EnvCreateResultV3 {
            abort: EnvAbortCapabilityV1 {
                target_pid: different_pid,
                token: CapToken {
                    res_id: crate::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, different_pid)
                        .0,
                    ..result_a.abort.token
                },
                ..result_a.abort
            },
            ..result_a
        };
        assert!(
            validate_delivered_env_create_result_v3(&request_a, returned_a, &abort_only_b).is_err(),
            "abort-only result-B crosswire must be rejected"
        );

        let pid_b_copyout = EnvCreateResultV3 {
            pid: different_pid,
            ..result_a
        };
        assert_eq!(
            validate_delivered_env_create_result_v3(&request_a, returned_a, &pid_b_copyout),
            Err(EnvCreateValidationErrorV3::ReturnedPidMismatch),
            "raw returned A remains the only reconciliation target"
        );
    }

    #[test]
    fn reconcile_request_key_rejects_foreign_or_mutated_identity_and_receipt_claims() {
        let request = create_request_v3();
        let result = create_result_v3(request);
        assert!(env_create_request_key_matches_binding_v3(
            &request,
            result.pid,
            request.initiator_pid,
            &result.binding,
        ));

        let wrong_nonce = EnvCreateRequestV3 {
            registration_nonce: Correlation128::from_bytes([0x33; 16]),
            ..request
        };
        let wrong_digest = EnvCreateRequestV3 {
            registration_digest: Digest256::from_bytes([0x44; 32]),
            ..request
        };
        let wrong_generation_pid = result.pid ^ (1 << PID_INDEX_BITS_V1);
        assert!(!env_create_request_key_matches_binding_v3(
            &wrong_nonce,
            result.pid,
            request.initiator_pid,
            &result.binding,
        ));
        assert!(!env_create_request_key_matches_binding_v3(
            &wrong_digest,
            result.pid,
            request.initiator_pid,
            &result.binding,
        ));
        assert!(!env_create_request_key_matches_binding_v3(
            &request,
            result.pid,
            request.initiator_pid + 1,
            &result.binding,
        ));
        assert!(!env_create_request_key_matches_binding_v3(
            &request,
            wrong_generation_pid,
            request.initiator_pid,
            &result.binding,
        ));

        let receipt = EnvCreateReconcileReceiptV1 {
            version: ENV_CREATE_RECONCILE_RECEIPT_VERSION_V1,
            size: ENV_CREATE_RECONCILE_RECEIPT_SIZE_V1,
            state: ENV_CREATE_RECONCILE_STATE_TARGET_ABSENT_V1,
            returned_pid: result.pid,
            binding: result.binding,
            ..EnvCreateReconcileReceiptV1::default()
        };
        assert_eq!(
            validate_env_create_reconcile_receipt_v1(
                &request,
                result.pid,
                request.initiator_pid,
                &receipt,
            ),
            Ok(())
        );
        assert_eq!(
            validate_env_create_reconcile_receipt_v1(
                &request,
                result.pid,
                request.initiator_pid,
                &EnvCreateReconcileReceiptV1 {
                    acceptance_eligible: 1,
                    ..receipt
                },
            ),
            Err(EnvCreateReconcileValidationErrorV1::AcceptanceClaimed)
        );
        assert_eq!(
            validate_env_create_reconcile_receipt_v1(
                &request,
                result.pid,
                request.initiator_pid,
                &EnvCreateReconcileReceiptV1 {
                    release_proof: 1,
                    ..receipt
                },
            ),
            Err(EnvCreateReconcileValidationErrorV1::ReleaseProofClaimed)
        );
    }

    #[test]
    fn delivered_bootstrap_envelope_binds_whole_result_to_raw_epoch() {
        let creator_pid = 1;
        let expected_pid = 3;
        let epoch = 17;
        let delivered = BootstrapInitialImageDeliveryV1 {
            version: BOOTSTRAP_INITIAL_IMAGE_DELIVERY_VERSION_V1,
            size: BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1,
            reserved0: 0,
            delivery_epoch: epoch,
            result: create_bootstrap_result(creator_pid, expected_pid),
        };
        assert_eq!(core::mem::size_of_val(&delivered), 80);
        assert_eq!(
            validate_bootstrap_initial_image_delivery_v1(
                &delivered,
                epoch,
                creator_pid,
                expected_pid,
            ),
            Ok(())
        );
        assert_eq!(
            validate_bootstrap_initial_image_delivery_v1(
                &delivered,
                epoch + 1,
                creator_pid,
                expected_pid,
            ),
            Err(BootstrapInitialImageDeliveryValidationErrorV1::InvalidDeliveryEpoch)
        );
        assert_eq!(
            validate_bootstrap_initial_image_delivery_v1(
                &BootstrapInitialImageDeliveryV1 {
                    reserved0: 1,
                    ..delivered
                },
                epoch,
                creator_pid,
                expected_pid,
            ),
            Err(BootstrapInitialImageDeliveryValidationErrorV1::NonZeroReserved)
        );
        assert_eq!(
            validate_bootstrap_initial_image_delivery_v1(
                &BootstrapInitialImageDeliveryV1 {
                    result: create_bootstrap_result(creator_pid, expected_pid + 1),
                    ..delivered
                },
                epoch,
                creator_pid,
                expected_pid,
            ),
            Err(BootstrapInitialImageDeliveryValidationErrorV1::Result(
                BootstrapInitialImageResultValidationErrorV1::UnexpectedResultPid,
            ))
        );
        for invalid_epoch in [0, BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1 + 1] {
            assert_eq!(
                validate_bootstrap_initial_image_delivery_v1(
                    &BootstrapInitialImageDeliveryV1 {
                        delivery_epoch: invalid_epoch,
                        ..delivered
                    },
                    invalid_epoch,
                    creator_pid,
                    expected_pid,
                ),
                Err(BootstrapInitialImageDeliveryValidationErrorV1::InvalidDeliveryEpoch)
            );
        }
    }

    #[test]
    fn spawn_endpoint_lease_requires_exact_pid_generation_and_kernel_token_shape() {
        let valid = endpoint_lease(2, 9);
        assert_eq!(validate_spawn_endpoint_lease_v1(&valid, 2), Ok(()));
        assert!(validate_spawn_endpoint_lease_v1(&valid, 1).is_err());
        for candidate in [
            SpawnEndpointLeaseV1 {
                generation: u16::MAX as u64,
                ..valid
            },
            SpawnEndpointLeaseV1 {
                token: CapToken {
                    res_id: crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, 2).0,
                    ..valid.token
                },
                ..valid
            },
            SpawnEndpointLeaseV1 {
                token: CapToken {
                    mac: 0,
                    ..valid.token
                },
                ..valid
            },
        ] {
            assert!(validate_spawn_endpoint_lease_v1(&candidate, 2).is_err());
        }
    }

    #[test]
    fn a_root_token_names_its_own_process_with_the_exact_rights_and_a_mac() {
        let root = CapToken {
            res_id: crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, 2).0,
            rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 7,
        };
        assert!(env_root_capability_is_exact(2, root));
        assert!(!env_root_capability_is_exact(3, root));
        let more = root.rights | crate::capability::Rights::A.bits();
        let rights = if more == root.rights { 0 } else { more };
        for wrong in [CapToken { rights, ..root }, CapToken { mac: 0, ..root }] {
            assert!(!env_root_capability_is_exact(2, wrong));
        }
    }

    #[test]
    fn bootstrap_admission_binds_exact_holder_target_generation_and_zero_reserved() {
        let valid = bootstrap_admission(1, 2);
        assert_eq!(core::mem::size_of::<BootstrapInitialImageAdmissionV1>(), 64);
        assert_eq!(core::mem::align_of::<BootstrapInitialImageAdmissionV1>(), 8);
        assert_eq!(
            validate_bootstrap_initial_image_admission_v1(&valid),
            Ok(())
        );

        for candidate in [
            BootstrapInitialImageAdmissionV1 {
                version: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1 + 1,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                size: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1 - 1,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                holder_pid: 3,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                expected_reserved_pid: PID_RESERVED_SERVICE_BOUND_V1 as u32,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                expected_reserved_pid: 1,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                endpoint_lease: endpoint_lease(1, 0),
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                endpoint_lease: endpoint_lease(3, 9),
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                endpoint_lease: SpawnEndpointLeaseV1 {
                    token: CapToken {
                        res_id: crate::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, 1).0,
                        ..valid.endpoint_lease.token
                    },
                    ..valid.endpoint_lease
                },
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                endpoint_lease: SpawnEndpointLeaseV1 {
                    token: CapToken {
                        mac: 0,
                        ..valid.endpoint_lease.token
                    },
                    ..valid.endpoint_lease
                },
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                reserved0: 1,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                reserved1: 1,
                ..valid
            },
            BootstrapInitialImageAdmissionV1 {
                reserved2: 1,
                ..valid
            },
        ] {
            assert!(validate_bootstrap_initial_image_admission_v1(&candidate).is_err());
        }
    }
}

#[cfg(test)]
mod creation_inputs_tests {
    use super::*;
    #[test]
    fn creation_inputs_layout_and_bounds_are_exact() {
        assert_eq!(core::mem::size_of::<InitialImageCreationInputsV2>(), 336);
        assert_eq!(
            core::mem::offset_of!(InitialImageCreationInputsV2, namespace),
            8
        );
        assert_eq!(
            core::mem::offset_of!(InitialImageCreationInputsV2, bootinfo_ptr),
            24
        );
        assert_eq!(
            core::mem::offset_of!(InitialImageCreationInputsV2, bootinfo_digest),
            40
        );
        let valid = InitialImageCreationInputsV2 {
            version: 2,
            size: INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2,
            reserved0: 0,
            namespace: crate::namespace::NamespaceConfig::unbound(),
            bootinfo_ptr: 0x1000,
            bootinfo_len: 48,
            bootinfo_digest: Digest256::zero(),
            ..Default::default()
        };
        assert!(valid.is_structurally_valid());
        assert!(
            InitialImageCreationInputsV2 {
                bootinfo_len: crate::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64,
                ..valid
            }
            .is_structurally_valid()
        );
        for invalid in [
            InitialImageCreationInputsV2 {
                version: 0,
                ..valid
            },
            InitialImageCreationInputsV2 {
                version: 1,
                size: 72,
                ..valid
            },
            InitialImageCreationInputsV2 { size: 40, ..valid },
            InitialImageCreationInputsV2 {
                export_kind: 2,
                ..valid
            },
            InitialImageCreationInputsV2 {
                reserved1: 1,
                ..valid
            },
            InitialImageCreationInputsV2 {
                reserved2: 1,
                ..valid
            },
            InitialImageCreationInputsV2 {
                reserved0: 1,
                ..valid
            },
            InitialImageCreationInputsV2 {
                bootinfo_ptr: 0,
                ..valid
            },
            InitialImageCreationInputsV2 {
                bootinfo_ptr: u64::MAX,
                ..valid
            },
            InitialImageCreationInputsV2 {
                bootinfo_len: 0,
                ..valid
            },
            InitialImageCreationInputsV2 {
                bootinfo_len: crate::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64 + 1,
                ..valid
            },
            InitialImageCreationInputsV2 {
                namespace: crate::namespace::NamespaceConfig::default(),
                ..valid
            },
        ] {
            assert!(!invalid.is_structurally_valid());
        }
    }
}
