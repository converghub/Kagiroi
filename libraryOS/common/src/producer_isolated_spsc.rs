//! Producer-isolated SPSC endpoint admission and local runtime.
//!
//! ABI minor `0x0012` activates syscall 631 on both production architectures.
//! A copyable BootInfo observation becomes usable only after the Kernel
//! correlates it with the exact retained endpoint owner.

use abi::proof::Digest256;
#[cfg(any(target_os = "none", target_os = "unknown"))]
use abi::protected_endpoint::PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1;
use abi::protected_endpoint::{
    LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1,
    LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1,
    LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1,
    LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1,
    PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1, ProducerIsolatedSpscCacheOperationV1,
    ProducerIsolatedSpscCacheRangeV1, ProducerIsolatedSpscControlPageHeaderV1,
    ProducerIsolatedSpscDataPageHeaderV1, ProducerIsolatedSpscDirectionV1,
    ProducerIsolatedSpscLocalRoleV1, ProducerIsolatedSpscRuntimeEventV1,
    ProducerIsolatedSpscRuntimeReasonV1, ProducerIsolatedSpscSlotStateV1,
    ProtectedEndpointLocalProjectionValidationErrorV1,
    ProtectedEndpointLocalProjectionVerificationRequestV1, ProtectedEndpointRegionRoleV1,
    producer_isolated_spsc_publication_word_v1,
    validate_producer_isolated_spsc_control_header_snapshot_v1,
    validate_producer_isolated_spsc_data_header_snapshot_v1,
};
#[cfg(any(test, target_os = "none", target_os = "unknown"))]
use abi::protected_endpoint::{
    LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1, LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1,
    PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1, PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1,
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1,
    PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1,
    ProducerIsolatedSpscBootGrantV1, ProtectedEndpointLocalProjectionVerificationReceiptV1,
    decode_producer_isolated_spsc_boot_grant_v1,
    extract_producer_isolated_spsc_local_projection_tokens_v1,
    validate_protected_endpoint_local_projection_verification_correlation_v1,
};
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
use crate::bootinfo::BootInfo;
use crate::cap::Capability;

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProducerIsolatedSpscProfileV1 {
    LifecycleServiceAdmission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProducerIsolatedSpscRuntimeErrorV1 {
    FeatureUnavailable,
    CallerIdentityUnavailable,
    MissingRecord,
    InvalidRecord,
    ForeignGrant,
    DuplicateLocalGrant,
    InvalidProjection(ProtectedEndpointLocalProjectionValidationErrorV1),
    ProfileMismatch,
    VerificationUnavailable,
    VerificationRejected,
    CorrelationMismatch,
    RuntimeFull,
    RuntimeIncomplete,
    PayloadTooLarge,
    RuntimeInvalidated(ProducerIsolatedSpscRuntimeReasonV1),
    EventJournalFull,
    TransportUnavailable,
}

/// Copyable local BootInfo observation. It carries no authority.
#[cfg(any(test, target_os = "none", target_os = "unknown"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalProjectionCandidateV1 {
    profile: ProducerIsolatedSpscProfileV1,
    request: ProtectedEndpointLocalProjectionVerificationRequestV1,
}

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
impl LocalProjectionCandidateV1 {
    #[cfg(test)]
    const fn profile(&self) -> ProducerIsolatedSpscProfileV1 {
        self.profile
    }

    const fn request(&self) -> &ProtectedEndpointLocalProjectionVerificationRequestV1 {
        &self.request
    }

    /// A candidate alone is not a verified witness. Callers must use the
    /// syscall-backed activation path; this observation-only method cannot
    /// emit a local-ready event or mutate runtime state.
    #[cfg(test)]
    const fn kernel_verification_status(&self) -> Result<(), ProducerIsolatedSpscRuntimeErrorV1> {
        Err(ProducerIsolatedSpscRuntimeErrorV1::VerificationUnavailable)
    }
}

/// Opaque retained-owner verification witness.
///
/// Private fields plus `Drop` make this non-`Copy`; only the syscall-backed
/// correlation path constructs it in production.
struct KernelVerifiedLocalProjectionV1 {
    request: ProtectedEndpointLocalProjectionVerificationRequestV1,
    verification_digest: Digest256,
}

impl KernelVerifiedLocalProjectionV1 {
    const fn request(&self) -> &ProtectedEndpointLocalProjectionVerificationRequestV1 {
        &self.request
    }

    const fn verification_digest(&self) -> Digest256 {
        self.verification_digest
    }
}

impl Drop for KernelVerifiedLocalProjectionV1 {
    fn drop(&mut self) {}
}

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
const fn current_arch_id_v1() -> u8 {
    if cfg!(target_arch = "aarch64") {
        abi::version::EXO_ABI_ARCH_AARCH64
    } else {
        abi::version::EXO_ABI_ARCH_X86_64
    }
}

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
const fn protected_endpoint_is_compiled_for_current_arch_v1() -> bool {
    abi::version::exo_abi_feature_word_for_arch(current_arch_id_v1())
        & abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1
        != 0
}

/// Prepare the lifecycle profile through the feature-aware BootInfo path.
///
/// Missing feature advertisement fails before reading a protected-endpoint
/// record or querying caller identity.
#[cfg(any(test, target_os = "none", target_os = "unknown"))]
fn prepare_lifecycle_service_admission_candidate_v1(
    bootinfo: &BootInfo,
) -> Result<LocalProjectionCandidateV1, ProducerIsolatedSpscRuntimeErrorV1> {
    if !protected_endpoint_is_compiled_for_current_arch_v1()
        || !bootinfo.has_abi_feature(abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1)
    {
        return Err(ProducerIsolatedSpscRuntimeErrorV1::FeatureUnavailable);
    }
    let local_pid = kagiroi_rt::process::getpid()
        .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::CallerIdentityUnavailable)?;
    let payload = bootinfo
        .producer_isolated_spsc_grants_payload_v1()
        .ok_or(ProducerIsolatedSpscRuntimeErrorV1::MissingRecord)?;
    let caps = unsafe { bootinfo.cap_array() };
    parse_lifecycle_service_admission_candidate_v1(payload, caps, local_pid)
}

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
fn parse_lifecycle_service_admission_candidate_v1(
    grants_payload: &[u8],
    cap_array: &[Capability],
    local_pid: u32,
) -> Result<LocalProjectionCandidateV1, ProducerIsolatedSpscRuntimeErrorV1> {
    let entry_size = usize::from(PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1);
    if grants_payload.is_empty()
        || grants_payload.len() % entry_size != 0
        || grants_payload.len() / entry_size > PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1
    {
        return Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord);
    }

    let mut selected = None;
    for bytes in grants_payload.chunks_exact(entry_size) {
        let grant = decode_producer_isolated_spsc_boot_grant_v1(bytes)
            .map_err(ProducerIsolatedSpscRuntimeErrorV1::InvalidProjection)?;
        let ordered_tokens =
            extract_producer_isolated_spsc_local_projection_tokens_v1(&grant, cap_array)
                .map_err(ProducerIsolatedSpscRuntimeErrorV1::InvalidProjection)?;
        if grant.local_pid != local_pid {
            return Err(ProducerIsolatedSpscRuntimeErrorV1::ForeignGrant);
        }
        if lifecycle_service_admission_profile_matches_v1(&grant) {
            if selected.replace((grant, ordered_tokens)).is_some() {
                return Err(ProducerIsolatedSpscRuntimeErrorV1::DuplicateLocalGrant);
            }
        }
    }
    let (grant, ordered_tokens) =
        selected.ok_or(ProducerIsolatedSpscRuntimeErrorV1::ProfileMismatch)?;
    Ok(LocalProjectionCandidateV1 {
        profile: ProducerIsolatedSpscProfileV1::LifecycleServiceAdmission,
        request: ProtectedEndpointLocalProjectionVerificationRequestV1 {
            version: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_VERSION_V1,
            size: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1,
            local_pid,
            grant,
            ordered_tokens,
        },
    })
}

#[cfg(any(test, target_os = "none", target_os = "unknown"))]
fn lifecycle_service_admission_profile_matches_v1(grant: &ProducerIsolatedSpscBootGrantV1) -> bool {
    grant.local_window_uva == LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1
        && grant.window_bytes == LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1
        && LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1 == 0
        && LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1 == 0x1000
        && LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1 == 0x2000
        && LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1 == 0x3000
}

mod runtime;

const LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1: usize = 64;
const PRODUCER_ISOLATED_SPSC_PUBLICATION_OFFSET_V1: usize = 8;

/// One exact, move-only inbound claim and the payload it authenticates.
///
/// A later drive cannot reconstruct this value from retained runtime state;
/// `complete_inbound` must consume the instance minted by `Ready -> Consuming`.
pub struct LifecycleServiceAdmissionInboundV1 {
    inner: runtime::LocalRuntimeInboundV1,
}

impl LifecycleServiceAdmissionInboundV1 {
    pub fn payload(&self) -> &[u8] {
        self.inner.payload()
    }
}

/// One exact, one-shot proof that the peer consumed the current outbound
/// payload.  The retained runtime receipt is deliberately non-copyable.
#[must_use = "outbound completion must be checked before advancing protocol state"]
pub struct LifecycleServiceAdmissionOutboundCompletionV1 {
    inner: runtime::LocalRuntimeOutboundCompletionV1,
}

impl LifecycleServiceAdmissionOutboundCompletionV1 {
    pub fn endpoint_generation(&self) -> u64 {
        self.inner.endpoint_generation()
    }

    pub fn direction(&self) -> ProducerIsolatedSpscDirectionV1 {
        self.inner.direction()
    }

    pub fn slot_sequence(&self) -> u64 {
        self.inner.slot_sequence()
    }

    pub fn direction_generation(&self) -> u64 {
        self.inner.direction_generation()
    }

    pub fn control_event_sequence(&self) -> u64 {
        self.inner.control_event_sequence()
    }

    pub fn payload_digest(&self) -> Digest256 {
        self.inner.payload_digest()
    }

    pub fn matches_payload(&self, payload: &[u8]) -> bool {
        self.inner.matches_payload(payload)
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

/// Canonical progress result for one bounded runtime drive.
///
/// Inbound custody and outbound completion are both move-only and must be
/// consumed through this single API; no alternate receive-only path exists.
#[must_use = "runtime progress must be inspected for inbound custody and outbound completion"]
pub struct LifecycleServiceAdmissionProgressV1 {
    inbound: Option<LifecycleServiceAdmissionInboundV1>,
    outbound_completion: Option<LifecycleServiceAdmissionOutboundCompletionV1>,
}

impl LifecycleServiceAdmissionProgressV1 {
    pub fn take_inbound(&mut self) -> Option<LifecycleServiceAdmissionInboundV1> {
        self.inbound.take()
    }

    pub fn take_outbound_completion(
        &mut self,
    ) -> Option<LifecycleServiceAdmissionOutboundCompletionV1> {
        self.outbound_completion.take()
    }
}

/// Sole verified production facade for `LifecycleServiceAdmissionV1`.
///
/// It owns one Kernel-correlated projection witness, the fixed four-page local
/// mapping, and both exact EventTx capabilities.  No raw descriptor or
/// alternate transport can construct this type.
pub struct LifecycleServiceAdmissionRuntimeV1 {
    core: runtime::LocalRuntimeCoreV1,
    port: LifecycleServiceAdmissionMappedPortV1,
}

impl LifecycleServiceAdmissionRuntimeV1 {
    pub fn local_role(&self) -> ProducerIsolatedSpscLocalRoleV1 {
        self.port.local_role
    }

    pub fn local_pid(&self) -> u32 {
        self.port.local_pid
    }

    pub fn peer_pid(&self) -> u32 {
        self.port.peer_pid
    }

    pub fn endpoint_generation(&self) -> u64 {
        self.port.endpoint_generation
    }

    pub fn endpoint_digest(&self) -> Digest256 {
        self.port.endpoint_digest
    }

    pub fn try_send(&mut self, payload: &[u8]) -> Result<(), ProducerIsolatedSpscRuntimeErrorV1> {
        self.core
            .reserve_outbound(&mut self.port)
            .map_err(map_runtime_error_v1)?;
        self.core
            .publish_outbound(&mut self.port, payload)
            .map_err(map_runtime_error_v1)
    }

    pub fn drive(
        &mut self,
    ) -> Result<LifecycleServiceAdmissionProgressV1, ProducerIsolatedSpscRuntimeErrorV1> {
        let mut observation = self
            .core
            .wait_and_observe(&mut self.port)
            .map_err(map_runtime_error_v1)?;
        let outbound_completion = observation
            .take_outbound_completion()
            .map(|inner| LifecycleServiceAdmissionOutboundCompletionV1 { inner });
        let inbound = observation
            .take_inbound()
            .map(|inner| LifecycleServiceAdmissionInboundV1 { inner });
        Ok(LifecycleServiceAdmissionProgressV1 {
            inbound,
            outbound_completion,
        })
    }

    pub fn complete_inbound(
        &mut self,
        inbound: LifecycleServiceAdmissionInboundV1,
    ) -> Result<(), ProducerIsolatedSpscRuntimeErrorV1> {
        let LifecycleServiceAdmissionInboundV1 { inner } = inbound;
        self.core
            .complete_inbound(&mut self.port, inner)
            .map_err(map_runtime_error_v1)
    }

    pub fn take_runtime_event(&mut self) -> Option<ProducerIsolatedSpscRuntimeEventV1> {
        self.port.take_runtime_event()
    }
}

/// Verify the current immutable BootInfo projection with syscall 631 and
/// activate the sole mapped lifecycle-service-admission runtime.
#[cfg(any(target_os = "none", target_os = "unknown"))]
fn activate_lifecycle_service_admission_v1(
    bootinfo: &BootInfo,
) -> Result<LifecycleServiceAdmissionRuntimeV1, ProducerIsolatedSpscRuntimeErrorV1> {
    let candidate = prepare_lifecycle_service_admission_candidate_v1(bootinfo)?;
    let receipt = verify_local_projection_with_kernel_v1(&candidate)?;
    let witness = verified_witness_from_receipt_v1(&candidate, &receipt)?;
    let mut port = LifecycleServiceAdmissionMappedPortV1::new(&witness)?;
    let mut core =
        runtime::LocalRuntimeCoreV1::new_verified(witness).map_err(map_runtime_error_v1)?;
    core.emit_local_ready(&mut port)
        .map_err(map_runtime_error_v1)?;
    Ok(LifecycleServiceAdmissionRuntimeV1 { core, port })
}

/// Guest-only convenience entry for services whose immutable BootInfo lives at
/// the canonical UVA.  Host targets fail before forming a reference.
pub fn activate_current_lifecycle_service_admission_v1()
-> Result<LifecycleServiceAdmissionRuntimeV1, ProducerIsolatedSpscRuntimeErrorV1> {
    #[cfg(any(target_os = "none", target_os = "unknown"))]
    {
        let bootinfo = unsafe {
            BootInfo::from_ptr(crate::bootinfo::bootinfo_base() as *const u8)
                .ok_or(ProducerIsolatedSpscRuntimeErrorV1::MissingRecord)?
        };
        activate_lifecycle_service_admission_v1(bootinfo)
    }
    #[cfg(not(any(target_os = "none", target_os = "unknown")))]
    {
        Err(ProducerIsolatedSpscRuntimeErrorV1::FeatureUnavailable)
    }
}

#[cfg(any(target_os = "none", target_os = "unknown"))]
fn verify_local_projection_with_kernel_v1(
    candidate: &LocalProjectionCandidateV1,
) -> Result<ProtectedEndpointLocalProjectionVerificationReceiptV1, ProducerIsolatedSpscRuntimeErrorV1>
{
    let mut receipt = ProtectedEndpointLocalProjectionVerificationReceiptV1::default();
    let ret = unsafe {
        crate::raw_syscall6(
            abi::syscall::SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY,
            candidate.request() as *const ProtectedEndpointLocalProjectionVerificationRequestV1
                as usize,
            usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_REQUEST_SIZE_V1),
            &mut receipt as *mut ProtectedEndpointLocalProjectionVerificationReceiptV1 as usize,
            usize::from(PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1),
            0,
            0,
        )
    };
    crate::errno_translate(ret)
        .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::VerificationUnavailable)?;
    validate_protected_endpoint_local_projection_verification_correlation_v1(
        candidate.request(),
        &receipt,
    )
    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::CorrelationMismatch)?;
    Ok(receipt)
}

#[cfg(any(target_os = "none", target_os = "unknown"))]
fn verified_witness_from_receipt_v1(
    candidate: &LocalProjectionCandidateV1,
    receipt: &ProtectedEndpointLocalProjectionVerificationReceiptV1,
) -> Result<KernelVerifiedLocalProjectionV1, ProducerIsolatedSpscRuntimeErrorV1> {
    validate_protected_endpoint_local_projection_verification_correlation_v1(
        candidate.request(),
        receipt,
    )
    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::CorrelationMismatch)?;
    Ok(KernelVerifiedLocalProjectionV1 {
        request: candidate.request,
        verification_digest: receipt.verification_digest,
    })
}

fn map_runtime_error_v1(error: runtime::LocalRuntimeErrorV1) -> ProducerIsolatedSpscRuntimeErrorV1 {
    match error {
        #[cfg(any(test, target_os = "none", target_os = "unknown"))]
        runtime::LocalRuntimeErrorV1::AdmissionRejected => {
            ProducerIsolatedSpscRuntimeErrorV1::VerificationRejected
        }
        runtime::LocalRuntimeErrorV1::Full => ProducerIsolatedSpscRuntimeErrorV1::RuntimeFull,
        runtime::LocalRuntimeErrorV1::Incomplete => {
            ProducerIsolatedSpscRuntimeErrorV1::RuntimeIncomplete
        }
        runtime::LocalRuntimeErrorV1::PayloadTooLarge => {
            ProducerIsolatedSpscRuntimeErrorV1::PayloadTooLarge
        }
        runtime::LocalRuntimeErrorV1::Invalidated(reason) => {
            ProducerIsolatedSpscRuntimeErrorV1::RuntimeInvalidated(reason)
        }
    }
}

struct LifecycleServiceAdmissionMappedPortV1 {
    local_role: ProducerIsolatedSpscLocalRoleV1,
    local_pid: u32,
    peer_pid: u32,
    endpoint_generation: u64,
    endpoint_digest: Digest256,
    window_base: usize,
    region_tokens: [Capability; 4],
    event_tokens: [Capability; 2],
    observed_signal_totals: [u64; 2],
    events: [Option<ProducerIsolatedSpscRuntimeEventV1>;
        LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1],
    event_head: usize,
    event_len: usize,
}

/// First activation of the Kernel-verified fresh endpoint generation only.
/// Local writable pages must still be untouched. Peer-owned pages may already
/// be Reserved/Ready, including an in-progress payload write, and are observed
/// only by the normal notification/acquire/validation path. This does not
/// support reconnecting or reconstructing an already used local runtime.
#[cfg(any(test, target_os = "none", target_os = "unknown"))]
fn initialize_fresh_local_projection_v1(
    local_role: ProducerIsolatedSpscLocalRoleV1,
    endpoint_generation: u64,
    mut data: impl FnMut(
        ProducerIsolatedSpscDirectionV1,
    ) -> Result<
        ProducerIsolatedSpscDataPageHeaderV1,
        ProducerIsolatedSpscRuntimeErrorV1,
    >,
    mut control: impl FnMut(
        ProducerIsolatedSpscDirectionV1,
    ) -> Result<
        ProducerIsolatedSpscControlPageHeaderV1,
        ProducerIsolatedSpscRuntimeErrorV1,
    >,
    mut query_event: impl FnMut(
        ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), ProducerIsolatedSpscRuntimeErrorV1>,
) -> Result<[u64; 2], ProducerIsolatedSpscRuntimeErrorV1> {
    use ProducerIsolatedSpscDirectionV1::{Request, Response};
    let (outbound, inbound) = match local_role {
        ProducerIsolatedSpscLocalRoleV1::Producer => (Request, Response),
        ProducerIsolatedSpscLocalRoleV1::Consumer => (Response, Request),
        _ => return Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord),
    };
    let data = data(outbound)?;
    let control = control(inbound)?;
    let data_empty = producer_isolated_spsc_publication_word_v1(
        outbound,
        ProducerIsolatedSpscSlotStateV1::Empty,
    )
    .ok_or(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)?;
    let control_empty =
        producer_isolated_spsc_publication_word_v1(inbound, ProducerIsolatedSpscSlotStateV1::Empty)
            .ok_or(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)?;
    validate_producer_isolated_spsc_data_header_snapshot_v1(
        &data,
        LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
    )
    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)?;
    validate_producer_isolated_spsc_control_header_snapshot_v1(&control)
        .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)?;
    if endpoint_generation == 0
        || data.publication != data_empty
        || control.publication != control_empty
        || data.endpoint_generation != endpoint_generation
        || control.endpoint_generation != endpoint_generation
        || data.tail_sequence != 1
        || data.direction_generation != 1
        || data.payload_len != 0
        || !data.payload_digest.is_zero()
        || control.head_sequence != 0
        || control.ack_sequence != 0
        || control.ack_direction_generation != 0
        || control.event_sequence != 0
        || control.runtime_reason != ProducerIsolatedSpscRuntimeReasonV1::None as u16
    {
        return Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord);
    }
    // Keep the exact token/receiver validation, but do not acknowledge a peer
    // signal by merely observing its current total during construction. These
    // are new-generation events, so pre-activation work starts unobserved.
    query_event(Request)?;
    query_event(Response)?;
    Ok([0; 2])
}

fn observe_signal_total_v1(
    previous: &mut u64,
    total: u64,
) -> Result<u8, runtime::LocalRuntimePortFailureV1> {
    if total < *previous {
        return Err(runtime::LocalRuntimePortFailureV1);
    }
    if total == *previous {
        return Ok(0);
    }
    *previous = total;
    Ok(1)
}

/// Side-effect-free bounded acquisition for this fresh one-shot endpoint.
/// Before the local ACK, a peer can publish Empty -> Reserved -> Ready once;
/// three observations cover those two transitions without an unbounded retry.
/// A matching publication still requires the canonical detached-wire checks.
fn acquire_data_snapshot_v1(
    mut read: impl FnMut() -> Result<
        ProducerIsolatedSpscDataPageHeaderV1,
        runtime::LocalRuntimePortFailureV1,
    >,
    mut publication_after: impl FnMut() -> Result<u64, runtime::LocalRuntimePortFailureV1>,
) -> Result<ProducerIsolatedSpscDataPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
    for _ in 0..3 {
        let snapshot = read()?;
        if snapshot.publication != publication_after()? {
            continue;
        }
        validate_producer_isolated_spsc_data_header_snapshot_v1(
            &snapshot,
            LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1,
        )
        .map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        return Ok(snapshot);
    }
    Err(runtime::LocalRuntimePortFailureV1)
}

fn validate_event_query_stats_v1(
    stats: &abi::eventtx::EventTxStatsV1,
    event_id: u32,
    direction: ProducerIsolatedSpscDirectionV1,
    local_role: ProducerIsolatedSpscLocalRoleV1,
    local_pid: u32,
    peer_pid: u32,
) -> Result<(), ProducerIsolatedSpscRuntimeErrorV1> {
    let receiver_pid = match (direction, local_role) {
        (ProducerIsolatedSpscDirectionV1::Request, ProducerIsolatedSpscLocalRoleV1::Producer)
        | (ProducerIsolatedSpscDirectionV1::Response, ProducerIsolatedSpscLocalRoleV1::Consumer) => {
            peer_pid
        }
        (ProducerIsolatedSpscDirectionV1::Request, ProducerIsolatedSpscLocalRoleV1::Consumer)
        | (ProducerIsolatedSpscDirectionV1::Response, ProducerIsolatedSpscLocalRoleV1::Producer) => {
            local_pid
        }
        _ => return Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord),
    };

    // Protected EventTx resources are receiver-owned: the signaller is kept
    // in the Kernel-private source identity while the public stats owner and
    // target both identify the terminal receiver.  The verified projection
    // and its ordered direction token bind the corresponding signaller.
    if stats.version != abi::eventtx::STATS_VERSION_V1
        || stats.active_events != 1
        || stats.event_id != event_id
        || stats.owner_pid != receiver_pid
        || stats.target_pid != receiver_pid
    {
        return Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable);
    }
    Ok(())
}

impl LifecycleServiceAdmissionMappedPortV1 {
    #[cfg(any(target_os = "none", target_os = "unknown"))]
    fn new(
        witness: &KernelVerifiedLocalProjectionV1,
    ) -> Result<Self, ProducerIsolatedSpscRuntimeErrorV1> {
        let request = witness.request();
        let local_role = match request.grant.local_role {
            value if value == ProducerIsolatedSpscLocalRoleV1::Producer as u16 => {
                ProducerIsolatedSpscLocalRoleV1::Producer
            }
            value if value == ProducerIsolatedSpscLocalRoleV1::Consumer as u16 => {
                ProducerIsolatedSpscLocalRoleV1::Consumer
            }
            _ => return Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord),
        };
        let window_base = usize::try_from(request.grant.local_window_uva)
            .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)?;
        let event_tokens = [request.ordered_tokens[4], request.ordered_tokens[5]];
        let mut port = Self {
            local_role,
            local_pid: request.grant.local_pid,
            peer_pid: request.grant.peer_pid,
            endpoint_generation: request.grant.endpoint_generation,
            endpoint_digest: request.grant.endpoint_digest,
            window_base,
            region_tokens: core::array::from_fn(|index| request.ordered_tokens[index]),
            event_tokens,
            observed_signal_totals: [0; 2],
            events: [None; LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1],
            event_head: 0,
            event_len: 0,
        };
        port.observed_signal_totals = port.validate_initial_pages()?;
        Ok(port)
    }

    #[cfg(any(target_os = "none", target_os = "unknown"))]
    fn validate_initial_pages(&self) -> Result<[u64; 2], ProducerIsolatedSpscRuntimeErrorV1> {
        initialize_fresh_local_projection_v1(
            self.local_role,
            self.endpoint_generation,
            |direction| {
                self.data_snapshot(direction, Ordering::Acquire)
                    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
            },
            |direction| {
                self.control_snapshot(direction, Ordering::Acquire)
                    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
            },
            |direction| self.query_event(direction).map(|_| ()),
        )
    }

    fn data_base(
        &self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<usize, runtime::LocalRuntimePortFailureV1> {
        let offset = match direction {
            ProducerIsolatedSpscDirectionV1::Request => {
                LIFECYCLE_SERVICE_ADMISSION_REQUEST_DATA_OFFSET_V1
            }
            ProducerIsolatedSpscDirectionV1::Response => {
                LIFECYCLE_SERVICE_ADMISSION_RESPONSE_DATA_OFFSET_V1
            }
            ProducerIsolatedSpscDirectionV1::Invalid => {
                return Err(runtime::LocalRuntimePortFailureV1);
            }
        };
        self.window_base
            .checked_add(offset as usize)
            .ok_or(runtime::LocalRuntimePortFailureV1)
    }

    fn control_base(
        &self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<usize, runtime::LocalRuntimePortFailureV1> {
        let offset = match direction {
            ProducerIsolatedSpscDirectionV1::Request => {
                LIFECYCLE_SERVICE_ADMISSION_REQUEST_CONTROL_OFFSET_V1
            }
            ProducerIsolatedSpscDirectionV1::Response => {
                LIFECYCLE_SERVICE_ADMISSION_RESPONSE_CONTROL_OFFSET_V1
            }
            ProducerIsolatedSpscDirectionV1::Invalid => {
                return Err(runtime::LocalRuntimePortFailureV1);
            }
        };
        self.window_base
            .checked_add(offset as usize)
            .ok_or(runtime::LocalRuntimePortFailureV1)
    }

    fn data_snapshot(
        &self,
        direction: ProducerIsolatedSpscDirectionV1,
        ordering: Ordering,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        let base = self.data_base(direction)?;
        let header = base as *const ProducerIsolatedSpscDataPageHeaderV1;
        acquire_data_snapshot_v1(
            || {
                let first = load_publication_v1(base, ordering)?;
                Ok(unsafe {
                    ProducerIsolatedSpscDataPageHeaderV1 {
                        magic: addr_of!((*header).magic).read_volatile(),
                        version: addr_of!((*header).version).read_volatile(),
                        size: addr_of!((*header).size).read_volatile(),
                        publication: first,
                        endpoint_generation: addr_of!((*header).endpoint_generation)
                            .read_volatile(),
                        tail_sequence: addr_of!((*header).tail_sequence).read_volatile(),
                        direction_generation: addr_of!((*header).direction_generation)
                            .read_volatile(),
                        payload_len: addr_of!((*header).payload_len).read_volatile(),
                        reserved0: addr_of!((*header).reserved0).read_volatile(),
                        payload_digest: addr_of!((*header).payload_digest).read_volatile(),
                        reserved1: addr_of!((*header).reserved1).read_volatile(),
                    }
                })
            },
            || load_publication_v1(base, Ordering::Acquire),
        )
    }

    fn control_snapshot(
        &self,
        direction: ProducerIsolatedSpscDirectionV1,
        ordering: Ordering,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        let base = self.control_base(direction)?;
        let header = base as *const ProducerIsolatedSpscControlPageHeaderV1;
        let first = load_publication_v1(base, ordering)?;
        let snapshot = unsafe {
            ProducerIsolatedSpscControlPageHeaderV1 {
                magic: addr_of!((*header).magic).read_volatile(),
                version: addr_of!((*header).version).read_volatile(),
                size: addr_of!((*header).size).read_volatile(),
                publication: first,
                endpoint_generation: addr_of!((*header).endpoint_generation).read_volatile(),
                head_sequence: addr_of!((*header).head_sequence).read_volatile(),
                ack_sequence: addr_of!((*header).ack_sequence).read_volatile(),
                ack_direction_generation: addr_of!((*header).ack_direction_generation)
                    .read_volatile(),
                event_sequence: addr_of!((*header).event_sequence).read_volatile(),
                runtime_reason: addr_of!((*header).runtime_reason).read_volatile(),
                reserved0: addr_of!((*header).reserved0).read_volatile(),
                reserved1: addr_of!((*header).reserved1).read_volatile(),
            }
        };
        if first != load_publication_v1(base, Ordering::Acquire)? {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
        validate_producer_isolated_spsc_control_header_snapshot_v1(&snapshot)
            .map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        Ok(snapshot)
    }

    fn query_event(
        &self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<abi::eventtx::EventTxStatsV1, ProducerIsolatedSpscRuntimeErrorV1> {
        let index = direction_index_v1(direction)?;
        let token = &self.event_tokens[index];
        let event_id = crate::eventtx::event_id_of(token);
        let mut stats = abi::eventtx::EventTxStatsV1::default();
        crate::eventtx::event_query(&mut stats, event_id)
            .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)?;
        validate_event_query_stats_v1(
            &stats,
            event_id,
            direction,
            self.local_role,
            self.local_pid,
            self.peer_pid,
        )?;
        Ok(stats)
    }

    fn take_runtime_event(&mut self) -> Option<ProducerIsolatedSpscRuntimeEventV1> {
        if self.event_len == 0 {
            return None;
        }
        let event = self.events[self.event_head].take();
        self.event_head =
            (self.event_head + 1) % LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1;
        self.event_len -= 1;
        event
    }
}

impl runtime::sealed::Sealed for LifecycleServiceAdmissionMappedPortV1 {}

impl runtime::LocalRuntimePortV1 for LifecycleServiceAdmissionMappedPortV1 {
    fn observe_data_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        self.data_snapshot(direction, Ordering::Relaxed)
    }

    fn observe_data_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        self.data_snapshot(direction, Ordering::Acquire)
    }

    fn observe_control_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        self.control_snapshot(direction, Ordering::Relaxed)
    }

    fn observe_control_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, runtime::LocalRuntimePortFailureV1> {
        self.control_snapshot(direction, Ordering::Acquire)
    }

    fn read_payload(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        output: &mut [u8],
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let base = self
            .data_base(direction)?
            .checked_add(usize::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1))
            .ok_or(runtime::LocalRuntimePortFailureV1)?;
        if output.len()
            > usize::try_from(
                LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1
                    - u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1),
            )
            .map_err(|_| runtime::LocalRuntimePortFailureV1)?
        {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(base as *const u8, output.as_mut_ptr(), output.len());
        }
        Ok(())
    }

    fn release_data_reserved(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let base = self.data_base(direction)?;
        let header = base as *mut ProducerIsolatedSpscDataPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).endpoint_generation).write_volatile(endpoint_generation);
            addr_of_mut!((*header).tail_sequence).write_volatile(sequence);
            addr_of_mut!((*header).direction_generation).write_volatile(direction_generation);
            addr_of_mut!((*header).payload_len).write_volatile(0);
            addr_of_mut!((*header).payload_digest).write_volatile(Digest256::zero());
        }
        store_publication_v1(base, direction, ProducerIsolatedSpscSlotStateV1::Reserved)
    }

    fn release_data_ready(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
        payload: &[u8],
        payload_digest: Digest256,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let max = match direction {
            ProducerIsolatedSpscDirectionV1::Request => {
                LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1
            }
            ProducerIsolatedSpscDirectionV1::Response => {
                LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1
            }
            ProducerIsolatedSpscDirectionV1::Invalid => {
                return Err(runtime::LocalRuntimePortFailureV1);
            }
        };
        if payload.is_empty() || payload.len() > max || payload_digest.is_zero() {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
        let base = self.data_base(direction)?;
        let payload_base = base
            .checked_add(usize::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1))
            .ok_or(runtime::LocalRuntimePortFailureV1)?;
        unsafe {
            core::ptr::copy_nonoverlapping(
                payload.as_ptr(),
                payload_base as *mut u8,
                payload.len(),
            );
        }
        let header = base as *mut ProducerIsolatedSpscDataPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).endpoint_generation).write_volatile(endpoint_generation);
            addr_of_mut!((*header).tail_sequence).write_volatile(sequence);
            addr_of_mut!((*header).direction_generation).write_volatile(direction_generation);
            addr_of_mut!((*header).payload_len).write_volatile(payload.len() as u32);
            addr_of_mut!((*header).payload_digest).write_volatile(payload_digest);
        }
        store_publication_v1(base, direction, ProducerIsolatedSpscSlotStateV1::Ready)
    }

    fn release_data_empty(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let base = self.data_base(direction)?;
        let header = base as *mut ProducerIsolatedSpscDataPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).payload_len).write_volatile(0);
            addr_of_mut!((*header).payload_digest).write_volatile(Digest256::zero());
        }
        store_publication_v1(base, direction, ProducerIsolatedSpscSlotStateV1::Empty)
    }

    fn release_control_consuming(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let base = self.control_base(direction)?;
        let header = base as *mut ProducerIsolatedSpscControlPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).head_sequence).write_volatile(head_sequence);
            addr_of_mut!((*header).runtime_reason)
                .write_volatile(ProducerIsolatedSpscRuntimeReasonV1::None as u16);
        }
        store_publication_v1(base, direction, ProducerIsolatedSpscSlotStateV1::Consuming)
    }

    fn release_control_ack(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
        ack_sequence: u64,
        ack_direction_generation: u64,
        event_sequence: u64,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let base = self.control_base(direction)?;
        let header = base as *mut ProducerIsolatedSpscControlPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).head_sequence).write_volatile(head_sequence);
            addr_of_mut!((*header).ack_sequence).write_volatile(ack_sequence);
            addr_of_mut!((*header).ack_direction_generation)
                .write_volatile(ack_direction_generation);
            addr_of_mut!((*header).event_sequence).write_volatile(event_sequence);
            addr_of_mut!((*header).runtime_reason)
                .write_volatile(ProducerIsolatedSpscRuntimeReasonV1::None as u16);
        }
        store_publication_v1(base, direction, ProducerIsolatedSpscSlotStateV1::Empty)
    }

    fn release_data_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        store_publication_v1(
            self.data_base(direction)?,
            direction,
            ProducerIsolatedSpscSlotStateV1::Invalidated,
        )
    }

    fn release_control_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        reason: ProducerIsolatedSpscRuntimeReasonV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        if reason == ProducerIsolatedSpscRuntimeReasonV1::None {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
        let base = self.control_base(direction)?;
        let header = base as *mut ProducerIsolatedSpscControlPageHeaderV1;
        unsafe {
            addr_of_mut!((*header).runtime_reason).write_volatile(reason as u16);
        }
        store_publication_v1(
            base,
            direction,
            ProducerIsolatedSpscSlotStateV1::Invalidated,
        )
    }

    fn cache(
        &mut self,
        range: ProducerIsolatedSpscCacheRangeV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let role = match range.region_role {
            value if value == ProtectedEndpointRegionRoleV1::RequestData as u16 => {
                ProtectedEndpointRegionRoleV1::RequestData
            }
            value if value == ProtectedEndpointRegionRoleV1::RequestControl as u16 => {
                ProtectedEndpointRegionRoleV1::RequestControl
            }
            value if value == ProtectedEndpointRegionRoleV1::ResponseData as u16 => {
                ProtectedEndpointRegionRoleV1::ResponseData
            }
            value if value == ProtectedEndpointRegionRoleV1::ResponseControl as u16 => {
                ProtectedEndpointRegionRoleV1::ResponseControl
            }
            _ => return Err(runtime::LocalRuntimePortFailureV1),
        };
        let base = match role {
            ProtectedEndpointRegionRoleV1::RequestData => {
                self.data_base(ProducerIsolatedSpscDirectionV1::Request)?
            }
            ProtectedEndpointRegionRoleV1::RequestControl => {
                self.control_base(ProducerIsolatedSpscDirectionV1::Request)?
            }
            ProtectedEndpointRegionRoleV1::ResponseData => {
                self.data_base(ProducerIsolatedSpscDirectionV1::Response)?
            }
            ProtectedEndpointRegionRoleV1::ResponseControl => {
                self.control_base(ProducerIsolatedSpscDirectionV1::Response)?
            }
            ProtectedEndpointRegionRoleV1::Invalid => {
                return Err(runtime::LocalRuntimePortFailureV1);
            }
        };
        let offset =
            usize::try_from(range.offset).map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        let len = usize::try_from(range.len).map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        let start = base
            .checked_add(offset)
            .ok_or(runtime::LocalRuntimePortFailureV1)?;
        start
            .checked_add(len)
            .filter(|end| *end <= base + LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1 as usize)
            .ok_or(runtime::LocalRuntimePortFailureV1)?;
        let operation = ProducerIsolatedSpscCacheOperationV1::from_raw(range.operation)
            .ok_or(runtime::LocalRuntimePortFailureV1)?;
        let token = self.region_tokens[role as usize - 1];
        cache_range_v1(token, offset, len, operation)
    }

    fn signal(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        let index =
            direction_index_v1(direction).map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        crate::eventtx::event_signal(&self.event_tokens[index])
            .map_err(|_| runtime::LocalRuntimePortFailureV1)
    }

    fn wait(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<u8, runtime::LocalRuntimePortFailureV1> {
        let index =
            direction_index_v1(direction).map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        let stats = self
            .query_event(direction)
            .map_err(|_| runtime::LocalRuntimePortFailureV1)?;
        observe_signal_total_v1(&mut self.observed_signal_totals[index], stats.signals_total)
    }

    fn event_slots_available(
        &mut self,
        needed: u8,
    ) -> Result<bool, runtime::LocalRuntimePortFailureV1> {
        Ok(usize::from(needed)
            <= LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1 - self.event_len)
    }

    fn emit_event(
        &mut self,
        event: ProducerIsolatedSpscRuntimeEventV1,
    ) -> Result<(), runtime::LocalRuntimePortFailureV1> {
        if self.event_len == LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1 {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
        let index = (self.event_head + self.event_len)
            % LIFECYCLE_SERVICE_ADMISSION_RUNTIME_EVENT_CAPACITY_V1;
        self.events[index] = Some(event);
        self.event_len += 1;
        Ok(())
    }
}

fn direction_index_v1(
    direction: ProducerIsolatedSpscDirectionV1,
) -> Result<usize, ProducerIsolatedSpscRuntimeErrorV1> {
    match direction {
        ProducerIsolatedSpscDirectionV1::Request => Ok(0),
        ProducerIsolatedSpscDirectionV1::Response => Ok(1),
        ProducerIsolatedSpscDirectionV1::Invalid => {
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
        }
    }
}

fn load_publication_v1(
    base: usize,
    ordering: Ordering,
) -> Result<u64, runtime::LocalRuntimePortFailureV1> {
    let address = base
        .checked_add(PRODUCER_ISOLATED_SPSC_PUBLICATION_OFFSET_V1)
        .ok_or(runtime::LocalRuntimePortFailureV1)?;
    if address % core::mem::align_of::<AtomicU64>() != 0 {
        return Err(runtime::LocalRuntimePortFailureV1);
    }
    Ok(unsafe { (&*(address as *const AtomicU64)).load(ordering) })
}

fn store_publication_v1(
    base: usize,
    direction: ProducerIsolatedSpscDirectionV1,
    state: ProducerIsolatedSpscSlotStateV1,
) -> Result<(), runtime::LocalRuntimePortFailureV1> {
    let publication = producer_isolated_spsc_publication_word_v1(direction, state)
        .ok_or(runtime::LocalRuntimePortFailureV1)?;
    let address = base
        .checked_add(PRODUCER_ISOLATED_SPSC_PUBLICATION_OFFSET_V1)
        .ok_or(runtime::LocalRuntimePortFailureV1)?;
    if address % core::mem::align_of::<AtomicU64>() != 0 {
        return Err(runtime::LocalRuntimePortFailureV1);
    }
    unsafe {
        (&*(address as *const AtomicU64)).store(publication, Ordering::Release);
    }
    Ok(())
}

fn cache_range_v1(
    token: Capability,
    offset: usize,
    len: usize,
    operation: ProducerIsolatedSpscCacheOperationV1,
) -> Result<(), runtime::LocalRuntimePortFailureV1> {
    let op = match operation {
        ProducerIsolatedSpscCacheOperationV1::CleanForPeer => abi::cache::CacheMaintOp::Flush,
        ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal => {
            abi::cache::CacheMaintOp::Invalidate
        }
        ProducerIsolatedSpscCacheOperationV1::Invalid => {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
    };
    if len == 0 || offset.checked_add(len).is_none() {
        return Err(runtime::LocalRuntimePortFailureV1);
    }
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        // The installed protected-region token, not a PFN or a copied
        // verification receipt, authorizes this exact byte range at EL1.
        let ret = unsafe {
            crate::raw_syscall6(
                abi::syscall::SYS_EXO_CACHE_MAINT,
                &token as *const Capability as usize,
                offset,
                len,
                op as usize,
                0,
                0,
            )
        };
        if ret != 0 {
            return Err(runtime::LocalRuntimePortFailureV1);
        }
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(any(target_os = "none", target_os = "unknown"))
    ))]
    {
        let _ = (token, op);
        return Err(runtime::LocalRuntimePortFailureV1);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (token, offset, len, op);
        core::sync::atomic::fence(Ordering::SeqCst);
    }
    #[cfg(any(
        not(target_arch = "aarch64"),
        target_os = "none",
        target_os = "unknown"
    ))]
    Ok(())
}

#[cfg(test)]
fn verify_candidate_against_retained_owner_for_test_v1(
    candidate: &LocalProjectionCandidateV1,
    retained_request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
    receipt: &ProtectedEndpointLocalProjectionVerificationReceiptV1,
) -> Result<KernelVerifiedLocalProjectionV1, ProducerIsolatedSpscRuntimeErrorV1> {
    if candidate.request != *retained_request {
        return Err(ProducerIsolatedSpscRuntimeErrorV1::VerificationRejected);
    }
    validate_protected_endpoint_local_projection_verification_correlation_v1(
        &candidate.request,
        receipt,
    )
    .map_err(|_| ProducerIsolatedSpscRuntimeErrorV1::CorrelationMismatch)?;
    Ok(KernelVerifiedLocalProjectionV1 {
        request: candidate.request,
        verification_digest: receipt.verification_digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::bootinfo::BootCapRangeV1;
    use abi::capability::{CapToken, ResId};
    use abi::protected_endpoint::{
        PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1, PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
        PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1,
        PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
        PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1,
        ProducerIsolatedSpscLocalRoleV1, ProtectedEndpointRegionRoleV1,
        encode_producer_isolated_spsc_boot_grant_v1,
        producer_isolated_spsc_local_projection_digest_v1, protected_endpoint_eventtx_rights_v1,
        protected_endpoint_region_rights_v1,
    };

    fn test_pids() -> (u32, u32) {
        (
            (7 << abi::proc::PID_INDEX_BITS_V1) | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32,
            (9 << abi::proc::PID_INDEX_BITS_V1)
                | (abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 + 1),
        )
    }

    #[test]
    fn lifecycle_event_query_stats_are_receiver_owned_for_both_roles() {
        let (local_pid, peer_pid) = test_pids();
        let cases = [
            (
                ProducerIsolatedSpscLocalRoleV1::Producer,
                ProducerIsolatedSpscDirectionV1::Request,
                local_pid,
                peer_pid,
            ),
            (
                ProducerIsolatedSpscLocalRoleV1::Producer,
                ProducerIsolatedSpscDirectionV1::Response,
                peer_pid,
                local_pid,
            ),
            (
                ProducerIsolatedSpscLocalRoleV1::Consumer,
                ProducerIsolatedSpscDirectionV1::Request,
                peer_pid,
                local_pid,
            ),
            (
                ProducerIsolatedSpscLocalRoleV1::Consumer,
                ProducerIsolatedSpscDirectionV1::Response,
                local_pid,
                peer_pid,
            ),
        ];

        for (index, (local_role, direction, signaller_pid, receiver_pid)) in
            cases.into_iter().enumerate()
        {
            let event_id = 0x1000 + index as u32;
            let exact = abi::eventtx::EventTxStatsV1 {
                version: abi::eventtx::STATS_VERSION_V1,
                event_id,
                owner_pid: receiver_pid,
                target_pid: receiver_pid,
                active_events: 1,
                ..abi::eventtx::EventTxStatsV1::default()
            };
            assert_eq!(
                validate_event_query_stats_v1(
                    &exact, event_id, direction, local_role, local_pid, peer_pid,
                ),
                Ok(())
            );

            let mut legacy_writer_owned = exact;
            legacy_writer_owned.owner_pid = signaller_pid;
            assert_eq!(
                validate_event_query_stats_v1(
                    &legacy_writer_owned,
                    event_id,
                    direction,
                    local_role,
                    local_pid,
                    peer_pid,
                ),
                Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)
            );

            let mut wrong_target = exact;
            wrong_target.target_pid = signaller_pid;
            assert_eq!(
                validate_event_query_stats_v1(
                    &wrong_target,
                    event_id,
                    direction,
                    local_role,
                    local_pid,
                    peer_pid,
                ),
                Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)
            );

            let mut wrong_version = exact;
            wrong_version.version += 1;
            assert_eq!(
                validate_event_query_stats_v1(
                    &wrong_version,
                    event_id,
                    direction,
                    local_role,
                    local_pid,
                    peer_pid,
                ),
                Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)
            );

            let mut inactive = exact;
            inactive.active_events = 0;
            assert_eq!(
                validate_event_query_stats_v1(
                    &inactive, event_id, direction, local_role, local_pid, peer_pid,
                ),
                Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)
            );

            assert_eq!(
                validate_event_query_stats_v1(
                    &exact,
                    event_id + 8,
                    direction,
                    local_role,
                    local_pid,
                    peer_pid,
                ),
                Err(ProducerIsolatedSpscRuntimeErrorV1::TransportUnavailable)
            );
        }
    }

    fn canonical_projection(
        local_role: ProducerIsolatedSpscLocalRoleV1,
    ) -> (ProducerIsolatedSpscBootGrantV1, [Capability; 8]) {
        let (local_pid, peer_pid) = test_pids();
        let ranges: [BootCapRangeV1; 6] = core::array::from_fn(|index| BootCapRangeV1 {
            offset: (index + 1) as u32,
            count: 1,
        });
        let mut caps = [CapToken::empty(); 8];
        caps[0] = CapToken {
            res_id: ResId::try_make(abi::capability::LOG_SINK_RESOURCE_TYPE_V1, 1)
                .expect("unrelated cap")
                .0,
            rights: 1,
            mac: 1,
        };
        for index in 0..6 {
            let (resource_type, rights) = if index < PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
            {
                (
                    abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                    protected_endpoint_region_rights_v1((index + 1) as u16, local_role as u16)
                        .expect("canonical region rights"),
                )
            } else {
                let direction = if index == PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                    ProtectedEndpointRegionRoleV1::RequestData
                } else {
                    ProtectedEndpointRegionRoleV1::ResponseData
                };
                (
                    abi::capability::EVENT_TX_RESOURCE_TYPE_V1,
                    protected_endpoint_eventtx_rights_v1(direction as u16, local_role as u16)
                        .expect("canonical EventTx rights"),
                )
            };
            caps[index + 1] = CapToken {
                res_id: ResId::try_make(resource_type, index as u32 + 1)
                    .expect("canonical resource")
                    .0,
                rights,
                mac: 0xA100_0000_0000_0000 | index as u64,
            };
        }
        caps[7] = CapToken {
            res_id: ResId::try_make(abi::capability::LOG_SINK_RESOURCE_TYPE_V1, 2)
                .expect("unrelated cap")
                .0,
            rights: 1,
            mac: 2,
        };
        let ordered_tokens = core::array::from_fn(|index| caps[index + 1]);
        let mut grant = ProducerIsolatedSpscBootGrantV1 {
            version: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
            local_role: local_role as u16,
            flags: 0,
            endpoint_generation: 17,
            local_pid,
            peer_pid,
            local_window_uva: LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1,
            window_bytes: LIFECYCLE_SERVICE_ADMISSION_WINDOW_BYTES_V1,
            request_data: ranges[0],
            request_control: ranges[1],
            response_data: ranges[2],
            response_control: ranges[3],
            request_eventtx: ranges[4],
            response_eventtx: ranges[5],
            endpoint_digest: Digest256::from_bytes([0xA5; 32]),
            local_projection_digest: Digest256::zero(),
            reserved0: [0; 8],
        };
        grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(grant, ordered_tokens);
        (grant, caps)
    }

    fn canonical_candidate() -> (
        LocalProjectionCandidateV1,
        [Capability; 8],
        [u8; PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as usize],
    ) {
        let (grant, caps) = canonical_projection(ProducerIsolatedSpscLocalRoleV1::Producer);
        let payload = encode_producer_isolated_spsc_boot_grant_v1(grant);
        let candidate =
            parse_lifecycle_service_admission_candidate_v1(&payload, &caps, grant.local_pid)
                .expect("canonical candidate");
        (candidate, caps, payload)
    }

    fn correlation_receipt(
        request: &ProtectedEndpointLocalProjectionVerificationRequestV1,
    ) -> ProtectedEndpointLocalProjectionVerificationReceiptV1 {
        ProtectedEndpointLocalProjectionVerificationReceiptV1 {
            version: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_VERSION_V1,
            size: PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFICATION_RECEIPT_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: 0,
            local_pid: request.local_pid,
            reserved1: 0,
            endpoint_generation: request.grant.endpoint_generation,
            normative_endpoint_digest: request.grant.endpoint_digest,
            local_projection_digest: request.grant.local_projection_digest,
            verification_digest: Digest256::from_bytes([0x5C; 32]),
        }
    }

    #[repr(align(8))]
    struct AlignedBootInfoBytes([u8; 64]);

    #[test]
    fn production_entry_requires_advertised_feature_before_record_access() {
        let bytes = AlignedBootInfoBytes([0; 64]);
        let bootinfo =
            unsafe { BootInfo::from_ptr(bytes.0.as_ptr()) }.expect("aligned BootInfo view");
        assert_eq!(
            prepare_lifecycle_service_admission_candidate_v1(bootinfo),
            Err(ProducerIsolatedSpscRuntimeErrorV1::FeatureUnavailable)
        );
        assert!(protected_endpoint_is_compiled_for_current_arch_v1());
    }

    #[test]
    fn strict_parser_selects_exactly_one_local_projection_in_field_order() {
        let (candidate, caps, payload) = canonical_candidate();
        assert_eq!(
            candidate.profile(),
            ProducerIsolatedSpscProfileV1::LifecycleServiceAdmission
        );
        assert_eq!(candidate.request().ordered_tokens[0], caps[1]);
        assert_eq!(candidate.request().ordered_tokens[5], caps[6]);
        assert_eq!(
            candidate.kernel_verification_status(),
            Err(ProducerIsolatedSpscRuntimeErrorV1::VerificationUnavailable)
        );
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &payload,
                &caps,
                candidate.request().grant.peer_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::ForeignGrant)
        );

        let mut other_profile = candidate.request().grant;
        other_profile.local_window_uva = 0x0000_0003_0400_0000;
        other_profile.local_projection_digest = producer_isolated_spsc_local_projection_digest_v1(
            other_profile,
            candidate.request().ordered_tokens,
        );
        let mut multiple_profiles =
            std::vec::Vec::from(encode_producer_isolated_spsc_boot_grant_v1(other_profile));
        multiple_profiles.extend_from_slice(&payload);
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &multiple_profiles,
                &caps,
                candidate.request().local_pid
            )
            .expect("one exact lifecycle profile"),
            candidate
        );

        let mut duplicate = std::vec::Vec::from(payload);
        duplicate.extend_from_slice(&payload);
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &duplicate,
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::DuplicateLocalGrant)
        );
    }

    #[test]
    fn strict_parser_rejects_record_profile_and_projection_drift() {
        let (candidate, caps, payload) = canonical_candidate();
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &[],
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
        );
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &payload[..payload.len() - 1],
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
        );
        let too_many = payload.repeat(PRODUCER_ISOLATED_SPSC_LOCAL_BOOT_GRANT_CAPACITY_V1 + 1);
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &too_many,
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidRecord)
        );

        let mut wrong_profile = candidate.request().grant;
        wrong_profile.local_window_uva += 0x1000;
        wrong_profile.local_projection_digest = producer_isolated_spsc_local_projection_digest_v1(
            wrong_profile,
            candidate.request().ordered_tokens,
        );
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &encode_producer_isolated_spsc_boot_grant_v1(wrong_profile),
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::ProfileMismatch)
        );

        let mut wrong_rights = caps;
        wrong_rights[1].rights ^= abi::capability::Rights::W.bits();
        assert!(matches!(
            parse_lifecycle_service_admission_candidate_v1(
                &payload,
                &wrong_rights,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidProjection(_))
        ));

        let mut malformed_other_profile = candidate.request().grant;
        malformed_other_profile.local_window_uva = 0x0000_0003_0400_0000;
        malformed_other_profile.local_projection_digest = Digest256::from_bytes([0xC3; 32]);
        let mut mixed_record = std::vec::Vec::from(payload);
        mixed_record.extend_from_slice(&encode_producer_isolated_spsc_boot_grant_v1(
            malformed_other_profile,
        ));
        assert!(matches!(
            parse_lifecycle_service_admission_candidate_v1(
                &mixed_record,
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::InvalidProjection(_))
        ));

        let mut foreign_grant = candidate.request().grant;
        foreign_grant.local_pid = (11 << abi::proc::PID_INDEX_BITS_V1)
            | (abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 + 2);
        foreign_grant.local_projection_digest = producer_isolated_spsc_local_projection_digest_v1(
            foreign_grant,
            candidate.request().ordered_tokens,
        );
        let mut foreign_mixed_record = std::vec::Vec::from(payload);
        foreign_mixed_record
            .extend_from_slice(&encode_producer_isolated_spsc_boot_grant_v1(foreign_grant));
        assert_eq!(
            parse_lifecycle_service_admission_candidate_v1(
                &foreign_mixed_record,
                &caps,
                candidate.request().local_pid
            ),
            Err(ProducerIsolatedSpscRuntimeErrorV1::ForeignGrant)
        );
    }

    #[test]
    fn retained_owner_test_seam_rejects_same_rights_reorder() {
        let (candidate, mut caps, _) = canonical_candidate();
        let retained_request = *candidate.request();
        caps.swap(1, 4);
        let mut reordered_grant = retained_request.grant;
        let reordered_tokens = core::array::from_fn(|index| caps[index + 1]);
        reordered_grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(reordered_grant, reordered_tokens);
        let reordered_payload = encode_producer_isolated_spsc_boot_grant_v1(reordered_grant);
        let reordered = parse_lifecycle_service_admission_candidate_v1(
            &reordered_payload,
            &caps,
            retained_request.local_pid,
        )
        .expect("same-rights reorder is structurally valid");
        let receipt = correlation_receipt(reordered.request());
        assert_eq!(
            verify_candidate_against_retained_owner_for_test_v1(
                &reordered,
                &retained_request,
                &receipt
            )
            .err(),
            Some(ProducerIsolatedSpscRuntimeErrorV1::VerificationRejected)
        );

        let canonical_receipt = correlation_receipt(candidate.request());
        let witness = verify_candidate_against_retained_owner_for_test_v1(
            &candidate,
            &retained_request,
            &canonical_receipt,
        )
        .expect("exact retained match");
        assert_eq!(witness.request(), candidate.request());
        assert_eq!(
            witness.verification_digest(),
            canonical_receipt.verification_digest
        );
        assert!(core::mem::needs_drop::<KernelVerifiedLocalProjectionV1>());
    }

    #[test]
    fn correlation_drift_cannot_mint_test_witness() {
        let (candidate, _, _) = canonical_candidate();
        let mut receipt = correlation_receipt(candidate.request());
        receipt.endpoint_generation += 1;
        assert_eq!(
            verify_candidate_against_retained_owner_for_test_v1(
                &candidate,
                candidate.request(),
                &receipt
            )
            .err(),
            Some(ProducerIsolatedSpscRuntimeErrorV1::CorrelationMismatch)
        );
    }

    include!("producer_isolated_spsc/phase5_disconnected_runtime.rs");
}
