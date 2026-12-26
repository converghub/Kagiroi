//! Input-only bootstrap policy/data. These values never grant RAM or activation.
use crate::artifact_stream::{
    artifact_stream_control_page_producer_generation,
    artifact_stream_control_page_static_binding_digest, artifact_stream_descriptor_digest,
};
use abi::{
    initial_image_export as e, klog2 as k,
    proof::{Digest256, TraceId128},
};

// KLog2 reserves the upper byte for schema ID; event IDs occupy 24 bits.
pub const EVENT_ID: u32 = 0x0042_0001;
const _: () = assert!(EVENT_ID & !k::KLOG2_EVENT_ID_MASK == 0);
pub const CHUNKS: usize = 2;
pub const TARGET_PID: u32 = crate::spawn_policy::DIAGNOSTICSOS_PID;
pub const WITNESS_EVENT_ID: u32 = 0x0042_0002;
#[cfg(not(target_arch = "wasm32"))]
pub const MAILBOX_BASE: usize = 0x0000_0003_7300_0000;
pub const WITNESS_BYTES: usize = 480;
pub const AUDIT_EVENT_ID: u32 = 0x0042_0003;
pub const AUDIT_MAILBOX_OFFSET: usize = 512;
pub const EVIDENCE_EVENT_ID: u32 = 0x0042_0004;
pub const EVIDENCE_MAILBOX_OFFSET: usize = 3072;
pub const REJECTION_EVENT_ID: u32 = 0x0042_0005;
pub const REJECTION_MAILBOX_OFFSET: usize = 3504;
pub const COMMIT_EVENT_ID: u32 = 0x0042_0006;
pub const COMMIT_MAILBOX_OFFSET: usize = 2976;
pub const NORMAL_DMA_EVENT_ID: u32 = 0x0042_0007;
/// Separate retained receiver RPC page; 0..136 remains the RPC protocol prefix.
pub const NORMAL_DMA_MAILBOX_OFFSET: usize = 512;
const _: () =
    assert!(NORMAL_DMA_MAILBOX_OFFSET + abi::iommu_activation::NormalDmaAudit::WIRE_BYTES <= 4096);
const _: () = assert!(
    AUDIT_MAILBOX_OFFSET + abi::iommu_activation::DeniedAudit::WIRE_BYTES <= COMMIT_MAILBOX_OFFSET
);
const _: () = assert!(
    COMMIT_MAILBOX_OFFSET + abi::iommu_activation::CommitReceipt::WIRE_BYTES
        <= EVIDENCE_MAILBOX_OFFSET
);
const _: () = assert!(8 + WITNESS_BYTES <= AUDIT_MAILBOX_OFFSET);
const _: () = assert!(
    AUDIT_MAILBOX_OFFSET + abi::iommu_activation::DeniedAudit::WIRE_BYTES
        <= EVIDENCE_MAILBOX_OFFSET
);
const _: () = assert!(
    EVIDENCE_MAILBOX_OFFSET + abi::iommu_activation::Evidence::WIRE_BYTES
        <= REJECTION_MAILBOX_OFFSET
);
const _: () =
    assert!(REJECTION_MAILBOX_OFFSET + abi::iommu_activation::RejectionAudit::WIRE_BYTES <= 4096);
#[cfg(not(target_arch = "wasm32"))]
pub const RECEIVER_IO_BASE: usize = 0x0000_0003_7400_0000;
pub const RECEIVER_IO_BYTES: usize = 128;
pub const RECEIVER_MAX_COMMANDS: u64 = 512;
const READY_MAGIC: u64 = u64::from_le_bytes(*b"KGINRD01");
const RESULT_MAGIC: u64 = u64::from_le_bytes(*b"KGINRS01");

/// Token-free identity copied from one retained authenticated Binding Reply.
/// The order is actual INPUT0, INPUT1, DISPLAY; this data grants no authority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CohortBindingV1 {
    pub binding_resource: u32,
    pub endpoint: u32,
    pub binding_generation: u64,
    pub hardware_domain: u32,
    pub purpose: u32,
    pub domain_generation: u64,
}
impl CohortBindingV1 {
    pub fn encode(self) -> [u8; 32] {
        let mut b = [0; 32];
        b[0..4].copy_from_slice(&self.binding_resource.to_le_bytes());
        b[4..8].copy_from_slice(&self.endpoint.to_le_bytes());
        b[8..16].copy_from_slice(&self.binding_generation.to_le_bytes());
        b[16..20].copy_from_slice(&self.hardware_domain.to_le_bytes());
        b[20..24].copy_from_slice(&self.purpose.to_le_bytes());
        b[24..32].copy_from_slice(&self.domain_generation.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 32 {
            return None;
        }
        Some(Self {
            binding_resource: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            endpoint: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            binding_generation: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            hardware_domain: u32::from_le_bytes(b[16..20].try_into().unwrap()),
            purpose: u32::from_le_bytes(b[20..24].try_into().unwrap()),
            domain_generation: u64::from_le_bytes(b[24..32].try_into().unwrap()),
        })
    }
    pub fn canonical_for(&self, purpose: u32) -> bool {
        self.binding_resource >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.binding_resource & 0x0fff_ffff != 0
            && self.binding_generation != 0
            && self.hardware_domain != 0
            && self.domain_generation != 0
            && matches!(
                purpose,
                abi::iommu_bootinfo::PURPOSE_INPUT | abi::iommu_bootinfo::PURPOSE_DISPLAY
            )
            && self.purpose == purpose
    }
}
fn cohort_members_valid(members: &[CohortBindingV1; 3]) -> bool {
    use abi::iommu_bootinfo::{PURPOSE_DISPLAY, PURPOSE_INPUT};
    members.iter().enumerate().all(|(i, m)| {
        m.canonical_for(if i < 2 {
            PURPOSE_INPUT
        } else {
            PURPOSE_DISPLAY
        }) && members[..i].iter().all(|old| {
            old.binding_resource != m.binding_resource
                && old.endpoint != m.endpoint
                && old.hardware_domain != m.hardware_domain
        })
    })
}
fn cohort_evidence_matches(e: &abi::iommu_activation::Evidence, w: &Witness) -> bool {
    e.valid()
        && cohort_members_valid(&w.cohort_members)
        && e.binding_count == 3
        && e.mapping_count == 3
        && e.retired_mappings == 3
        && e.device_count == 3
        && e.retired_devices == 3
        && e.positive_count == 2
        && e.denied_count == 1
}

pub const PREPARATION_OWNER_GRAPHICS: u32 = 15;

/// A data-only view of the existing preparation fields, not device authority.
/// origin: 1=device port, 2=GPU probe port, 3=controller admission.
/// result_kind: 1=observed nonzero, 2=validation after observed zero,
/// 3=no numeric status observed. Operation and attempt belong to that status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsPositiveFailureV1 {
    pub stage: u8,
    pub origin: u8,
    pub result_kind: u8,
    pub operation: u16,
    pub attempt: u16,
    pub status: Option<i64>,
    pub calls: u32,
}
impl GraphicsPositiveFailureV1 {
    pub fn canonical(&self) -> bool {
        if self.stage > 6
            || !(1..=3).contains(&self.origin)
            || self.calls > 512
            || u32::from(self.attempt) > self.calls
            || self.status == Some(i64::MIN)
            || !match self.result_kind {
                1 => self.status.is_some_and(|status| status != 0),
                2 => self.status == Some(0),
                3 => self.status.is_none(),
                _ => false,
            }
        {
            return false;
        }
        if self.stage == 0 && (self.origin != 3 || self.calls != 0) {
            return false;
        }
        if self.operation == 0 {
            return self.attempt == 0 && self.result_kind == 3;
        }
        if self.attempt == 0 || self.stage == 0 {
            return false;
        }
        match self.origin {
            1 => matches!(
                u32::from(self.operation),
                abi::iommu_activation::DEVICE_POSITIVE_WINDOW
                    | abi::iommu_activation::DEVICE_OBSERVE
                    | abi::iommu_activation::DEVICE_ARM_POSITIVE
                    | abi::iommu_activation::DEVICE_STOP_POSITIVE
                    | abi::iommu_activation::DEVICE_CANCEL
            ),
            2 => match self.operation {
                0x1000..=0x6037 => {
                    (1..=6).contains(&(self.operation >> 12)) && self.operation & 0x0fff <= 55
                }
                0x7000 | 0x7100..=0x7103 | 0x7200..=0x7203 | 0x7300 | 0x8000..=0x8fff | 0x9000 => {
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }
    pub fn write_to(self, witness: &mut Witness) -> bool {
        if !self.canonical()
            || !matches!(witness.stage, 3 | 5)
            || witness.status == 0
            || witness.status == i64::MIN
        {
            return false;
        }
        witness.preparation_owner = PREPARATION_OWNER_GRAPHICS;
        witness.preparation_step = (16 << 16) | u32::from(self.attempt);
        witness.preparation_status = self.status;
        witness.preparation_calls = self.calls;
        witness.preparation_detail = u32::from(self.stage) << 24
            | u32::from(self.origin) << 20
            | u32::from(self.result_kind) << 16
            | u32::from(self.operation);
        true
    }
    pub fn from_witness(witness: &Witness) -> Option<Self> {
        if witness.preparation_owner != PREPARATION_OWNER_GRAPHICS
            || witness.preparation_step >> 16 != 16
            || !matches!(witness.stage, 3 | 5)
            || witness.status == 0
            || witness.status == i64::MIN
        {
            return None;
        }
        let detail = witness.preparation_detail;
        let value = Self {
            stage: (detail >> 24) as u8,
            origin: ((detail >> 20) & 15) as u8,
            result_kind: ((detail >> 16) & 15) as u8,
            operation: detail as u16,
            attempt: witness.preparation_step as u16,
            status: witness.preparation_status,
            calls: witness.preparation_calls,
        };
        value.canonical().then_some(value)
    }
}

/// Token-free observation, not Kernel authority or activation permission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Witness {
    pub export_generation: u64,
    pub export_identity: Digest256,
    pub stage: u32,
    pub controller: u32,
    pub device_phase: u32,
    pub pending_step: u32,
    pub status: i64,
    pub nonce: u64,
    pub backend: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub mapping_generation: u64,
    pub target_address_incarnation: u64,
    pub queue_digest: Digest256,
    /// Retained preparation failure data: owner 1=control, 2=activation, 4=self-MMIO.
    pub preparation_owner: u32,
    pub preparation_step: u32,
    pub preparation_status: Option<i64>,
    pub preparation_calls: u32,
    pub preparation_detail: u32,
    pub receiver_pid: u32,
    pub receiver_value: u32,
    pub receiver_descriptor_generation: u64,
    pub receiver_read_performed: bool,
    pub receiver_unprojected: bool,
    pub receiver_removed_status: Option<i64>,
    pub rpc_commands: u32,
    pub rpc_replies: u32,
    pub queue_ready: u32,
    pub queue_stopped: u32,
    pub queue_calls: u32,
    pub receiver_leases: u32,
    pub receiver_terminals: u32,
    pub used_before: u16,
    pub used_after: u16,
    pub used_id: u32,
    pub used_length: u32,
    pub negative_audit_digest: Digest256,
    pub activation_evidence_digest: Digest256,
    pub activation_commit_digest: Digest256,
    pub normal_dma_digest: Digest256,
    pub cohort_members: [CohortBindingV1; 3],
}
impl Witness {
    pub fn encode(self) -> [u8; WITNESS_BYTES] {
        let mut b = [0; WITNESS_BYTES];
        b[..8].copy_from_slice(b"KGINWT08");
        b[8..12].copy_from_slice(&8u32.to_le_bytes());
        b[12..16].copy_from_slice(&(WITNESS_BYTES as u32).to_le_bytes());
        b[16..24].copy_from_slice(&self.export_generation.to_le_bytes());
        b[24..56].copy_from_slice(self.export_identity.as_bytes());
        for (offset, v) in [
            (56, self.stage),
            (60, self.controller),
            (64, self.device_phase),
            (68, self.pending_step),
            (96, self.endpoint),
            (100, self.endpoint_resource),
        ] {
            b[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (offset, v) in [
            (72, self.status as u64),
            (80, self.nonce),
            (88, self.backend),
            (104, self.endpoint_generation),
            (112, self.mapping_generation),
            (120, self.target_address_incarnation),
        ] {
            b[offset..offset + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[128..160].copy_from_slice(self.queue_digest.as_bytes());
        for (offset, value) in [
            (160, self.preparation_owner),
            (164, self.preparation_step),
            (176, u32::from(self.preparation_status.is_some())),
            (180, self.preparation_calls),
            (184, self.preparation_detail),
        ] {
            b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        b[168..176].copy_from_slice(&self.preparation_status.unwrap_or(0).to_le_bytes());
        b[188..192].copy_from_slice(&self.receiver_pid.to_le_bytes());
        b[192..196].copy_from_slice(&self.receiver_value.to_le_bytes());
        b[196..204].copy_from_slice(&self.receiver_descriptor_generation.to_le_bytes());
        let flags = u32::from(self.receiver_read_performed)
            | u32::from(self.receiver_unprojected) << 1
            | u32::from(self.receiver_removed_status.is_some()) << 2;
        b[204..208].copy_from_slice(&flags.to_le_bytes());
        b[208..216].copy_from_slice(&self.receiver_removed_status.unwrap_or(0).to_le_bytes());
        for (n, v) in [
            (216, self.rpc_commands),
            (220, self.rpc_replies),
            (224, self.queue_ready),
            (228, self.queue_stopped),
            (232, self.queue_calls),
            (236, self.receiver_leases),
            (240, self.receiver_terminals),
        ] {
            b[n..n + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[244..246].copy_from_slice(&self.used_before.to_le_bytes());
        b[246..248].copy_from_slice(&self.used_after.to_le_bytes());
        b[248..252].copy_from_slice(&self.used_id.to_le_bytes());
        b[252..256].copy_from_slice(&self.used_length.to_le_bytes());
        b[256..288].copy_from_slice(self.negative_audit_digest.as_bytes());
        b[288..320].copy_from_slice(self.activation_evidence_digest.as_bytes());
        b[320..352].copy_from_slice(self.activation_commit_digest.as_bytes());
        b[352..384].copy_from_slice(self.normal_dma_digest.as_bytes());
        for (i, m) in self.cohort_members.iter().enumerate() {
            b[384 + i * 32..416 + i * 32].copy_from_slice(&m.encode());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != WITNESS_BYTES
            || &b[..8] != b"KGINWT08"
            || b[8..12] != 8u32.to_le_bytes()
            || b[12..16] != (WITNESS_BYTES as u32).to_le_bytes()
        {
            return None;
        }
        let u32at = |n: usize| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        let u64at = |n: usize| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
        if u32at(176) > 1 || (u32at(176) == 0 && u64at(168) != 0) {
            return None;
        }
        if u32at(204) & !7 != 0 || (u32at(204) & 4 == 0 && u64at(208) != 0) {
            return None;
        }
        let receiver_flags = u32at(204);
        if u32at(220) > u32at(216)
            || u64::from(u32at(216)) > RECEIVER_MAX_COMMANDS
            || u32at(224) > 2
            || u32at(228) > 2
            || u32at(232) > 512
            || u32at(240) > u32at(236)
        {
            return None;
        }
        if (receiver_flags & 2 != 0 && receiver_flags & 1 == 0)
            || (receiver_flags & 4 != 0 && receiver_flags & 2 == 0)
            || (receiver_flags != 0 && (u32at(188) != TARGET_PID || u64at(196) == 0))
            || (receiver_flags & 1 == 0 && u32at(192) != 0)
            || (u32at(188) != 0 && u32at(188) != TARGET_PID)
        {
            return None;
        }
        let has_dma = b[128..160].iter().any(|v| *v != 0);
        let first = u16::from_le_bytes(b[244..246].try_into().ok()?);
        let last = u16::from_le_bytes(b[246..248].try_into().ok()?);
        if has_dma {
            if !matches!(u32at(56), 3 | 4 | 5 | 6 | 7 | 8)
                || first != 1
                || last != 1
                || u32at(248) != 0
                || u32at(252) != 8
                || u64at(80) == 0
                || u64at(88) == 0
                || u64at(104) == 0
                || u64at(112) == 0
                || u64at(120) == 0
                || u32at(100) == 0
            {
                return None;
            }
        } else if matches!(u32at(56), 3 | 4 | 5 | 6 | 7 | 8) || b[244..256].iter().any(|v| *v != 0)
        {
            return None;
        }
        let negative_audit_digest = Digest256::from_bytes(b[256..288].try_into().ok()?);
        if u32at(56) == 5 && negative_audit_digest.is_zero() {
            return None;
        }
        if !negative_audit_digest.is_zero() && !matches!(u32at(56), 4 | 5 | 6 | 7 | 8) {
            return None;
        }
        let activation_evidence_digest = Digest256::from_bytes(b[288..320].try_into().ok()?);
        if (matches!(u32at(56), 6 | 7 | 8)
            && (activation_evidence_digest.is_zero() || negative_audit_digest.is_zero()))
            || (!activation_evidence_digest.is_zero() && !matches!(u32at(56), 5 | 6 | 7 | 8))
        {
            return None;
        }
        let activation_commit_digest = Digest256::from_bytes(b[320..352].try_into().ok()?);
        if (matches!(u32at(56), 7 | 8)) != !activation_commit_digest.is_zero()
            || (matches!(u32at(56), 7 | 8) && activation_evidence_digest.is_zero())
        {
            return None;
        }
        let normal_dma_digest = Digest256::from_bytes(b[352..384].try_into().ok()?);
        if (u32at(56) == 8 && (normal_dma_digest.is_zero() || u64at(72) != 0))
            || (!normal_dma_digest.is_zero() && !matches!(u32at(56), 7 | 8))
        {
            return None;
        }
        let cohort_members = core::array::from_fn(|i| {
            CohortBindingV1::decode(&b[384 + i * 32..416 + i * 32]).expect("checked fixed32 slice")
        });
        if activation_evidence_digest.is_zero() {
            if cohort_members != [CohortBindingV1::default(); 3] {
                return None;
            }
        } else if !cohort_members_valid(&cohort_members) {
            return None;
        }
        let w = Self {
            export_generation: u64at(16),
            export_identity: Digest256::from_bytes(b[24..56].try_into().ok()?),
            stage: u32at(56),
            controller: u32at(60),
            device_phase: u32at(64),
            pending_step: u32at(68),
            status: u64at(72) as i64,
            nonce: u64at(80),
            backend: u64at(88),
            endpoint: u32at(96),
            endpoint_resource: u32at(100),
            endpoint_generation: u64at(104),
            mapping_generation: u64at(112),
            target_address_incarnation: u64at(120),
            queue_digest: Digest256::from_bytes(b[128..160].try_into().ok()?),
            preparation_owner: u32at(160),
            preparation_step: u32at(164),
            preparation_status: (u32at(176) == 1).then_some(u64at(168) as i64),
            preparation_calls: u32at(180),
            preparation_detail: u32at(184),
            receiver_pid: u32at(188),
            receiver_value: u32at(192),
            receiver_descriptor_generation: u64at(196),
            receiver_read_performed: u32at(204) & 1 != 0,
            receiver_unprojected: u32at(204) & 2 != 0,
            receiver_removed_status: (u32at(204) & 4 != 0).then_some(u64at(208) as i64),
            rpc_commands: u32at(216),
            rpc_replies: u32at(220),
            queue_ready: u32at(224),
            queue_stopped: u32at(228),
            queue_calls: u32at(232),
            receiver_leases: u32at(236),
            receiver_terminals: u32at(240),
            used_before: first,
            used_after: last,
            used_id: u32at(248),
            used_length: u32at(252),
            negative_audit_digest,
            activation_evidence_digest,
            activation_commit_digest,
            normal_dma_digest,
            cohort_members,
        };
        if w.preparation_owner == PREPARATION_OWNER_GRAPHICS
            && GraphicsPositiveFailureV1::from_witness(&w).is_none()
        {
            return None;
        }
        (w.export_generation != 0 && !w.export_identity.is_zero() && w.stage > 0 && w.stage <= 8)
            .then_some(w)
    }
}
/// Actual mapped page with one local writer. This checks freshness, not CAPs.
/// # Safety
/// `base` is a live exclusively local-writer mapped page.
pub unsafe fn initialize_mailbox_page(base: usize) -> bool {
    base != 0
        && base % 4096 == 0
        && (0..4096).all(|i| unsafe { core::ptr::read_volatile((base + i) as *const u8) } == 0)
}
/// # Safety
/// Local response page remains RW; its peer only reads. Called once after ACK2.
pub unsafe fn publish_mailbox_ready(base: usize, generation: u64, identity: Digest256) -> bool {
    if generation == 0 || identity.is_zero() || !unsafe { initialize_mailbox_page(base) } {
        return false;
    }
    let mut b = [0; 48];
    b[..8].copy_from_slice(&generation.to_le_bytes());
    b[8..40].copy_from_slice(identity.as_bytes());
    b[40..].copy_from_slice(&2u64.to_le_bytes());
    for (i, v) in b.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + 8 + i) as *mut u8, *v);
        }
    }
    unsafe { &*(base as *const core::sync::atomic::AtomicU64) }
        .store(READY_MAGIC.to_le(), core::sync::atomic::Ordering::Release);
    true
}
/// # Safety
/// Peer response page remains R; it is never exposed as mutable Rust memory.
pub unsafe fn read_mailbox_ready(base: usize) -> Option<(u64, Digest256)> {
    if base == 0
        || base % 4096 != 0
        || u64::from_le(
            unsafe { &*(base as *const core::sync::atomic::AtomicU64) }
                .load(core::sync::atomic::Ordering::Acquire),
        ) != READY_MAGIC
    {
        return None;
    }
    let mut b = [0; 48];
    for (i, v) in b.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + 8 + i) as *const u8) };
    }
    let generation = u64::from_le_bytes(b[..8].try_into().ok()?);
    let identity = Digest256::from_bytes(b[8..40].try_into().ok()?);
    (generation != 0 && !identity.is_zero() && b[40..] == 2u64.to_le_bytes())
        .then_some((generation, identity))
}
/// # Safety
/// Local request page is RW with one writer; publication occurs exactly once.
pub unsafe fn publish_mailbox_witness(
    base: usize,
    witness: Witness,
    audit: Option<&abi::iommu_activation::DeniedAudit>,
    evidence: Option<&abi::iommu_activation::Evidence>,
    rejections: Option<&abi::iommu_activation::RejectionAudit>,
    committed: Option<&abi::iommu_activation::CommitReceipt>,
    normal: Option<(usize, &abi::iommu_activation::NormalDmaAudit)>,
) -> bool {
    if Witness::decode(&witness.encode()) != Some(witness)
        || !unsafe { initialize_mailbox_page(base) }
    {
        return false;
    }
    // Validate every optional body before the first write. A missing/foreign
    // evidence body must not turn a fresh page into an unpublished partial page.
    if match evidence {
        Some(evidence) => !evidence_bundle_matches(evidence, &witness, audit),
        None => !witness.activation_evidence_digest.is_zero(),
    } {
        return false;
    }
    if match (evidence, rejections) {
        (Some(e), Some(r)) => !rejection_bundle_matches(e, r),
        (None, None) => false,
        _ => true,
    } {
        return false;
    }
    if match committed {
        Some(r) => evidence.is_none_or(|e| !commit_bundle_matches(r, e, &witness)),
        None => !witness.activation_commit_digest.is_zero(),
    } {
        return false;
    }
    if match normal {
        Some((rpc_base, n)) => {
            rpc_base == base
                || rpc_base == 0
                || rpc_base % 4096 != 0
                || !((NORMAL_DMA_MAILBOX_OFFSET)
                    ..(NORMAL_DMA_MAILBOX_OFFSET
                        + abi::iommu_activation::NormalDmaAudit::WIRE_BYTES))
                    .all(|i| unsafe { core::ptr::read_volatile((rpc_base + i) as *const u8) } == 0)
                || committed
                    .zip(evidence)
                    .is_none_or(|(r, e)| !normal_dma_bundle_matches(n, r, e, &witness))
        }
        None => !witness.normal_dma_digest.is_zero(),
    } {
        return false;
    }
    match audit {
        Some(audit) => {
            if !audit.valid()
                || witness.negative_audit_digest != denied_audit_digest(audit)
                || audit.nonce != witness.nonce
                || audit.backend != witness.backend
                || audit.target_pid != TARGET_PID
                || audit.target_incarnation != witness.target_address_incarnation
            {
                return false;
            }
            let bytes = audit.encode();
            for (i, value) in bytes.iter().enumerate() {
                unsafe {
                    core::ptr::write_volatile((base + AUDIT_MAILBOX_OFFSET + i) as *mut u8, *value);
                }
            }
        }
        None => {
            if !witness.negative_audit_digest.is_zero() {
                return false;
            }
        }
    }
    match evidence {
        Some(evidence) => {
            let bytes = evidence.encode();
            for (i, value) in bytes.iter().enumerate() {
                unsafe {
                    core::ptr::write_volatile(
                        (base + EVIDENCE_MAILBOX_OFFSET + i) as *mut u8,
                        *value,
                    );
                }
            }
        }
        None => {}
    }
    if let Some(rejections) = rejections {
        for (i, value) in rejections.encode().iter().enumerate() {
            unsafe {
                core::ptr::write_volatile((base + REJECTION_MAILBOX_OFFSET + i) as *mut u8, *value);
            }
        }
    }
    if let Some(receipt) = committed {
        for (i, value) in receipt.encode().iter().enumerate() {
            unsafe {
                core::ptr::write_volatile((base + COMMIT_MAILBOX_OFFSET + i) as *mut u8, *value);
            }
        }
    }
    if let Some((rpc_base, normal)) = normal {
        for (i, value) in normal.encode().iter().enumerate() {
            unsafe {
                core::ptr::write_volatile(
                    (rpc_base + NORMAL_DMA_MAILBOX_OFFSET + i) as *mut u8,
                    *value,
                );
            }
        }
    }
    let b = witness.encode();
    for (i, v) in b.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + 8 + i) as *mut u8, *v);
        }
    }
    unsafe { &*(base as *const core::sync::atomic::AtomicU64) }
        .store(RESULT_MAGIC.to_le(), core::sync::atomic::Ordering::Release);
    true
}
/// # Safety
/// Peer request page remains mapped R and is immutable after publication.
pub unsafe fn read_mailbox_witness(base: usize) -> Option<Witness> {
    if base == 0
        || base % 4096 != 0
        || u64::from_le(
            unsafe { &*(base as *const core::sync::atomic::AtomicU64) }
                .load(core::sync::atomic::Ordering::Acquire),
        ) != RESULT_MAGIC
    {
        return None;
    }
    let mut b = [0; WITNESS_BYTES];
    for (i, v) in b.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + 8 + i) as *const u8) };
    }
    Witness::decode(&b)
}
pub fn denied_audit_digest(audit: &abi::iommu_activation::DeniedAudit) -> Digest256 {
    use sha2::{Digest, Sha256};
    Digest256::from_bytes(Sha256::digest(audit.encode()).into())
}
pub fn activation_evidence_digest(evidence: &abi::iommu_activation::Evidence) -> Digest256 {
    use sha2::{Digest, Sha256};
    Digest256::from_bytes(Sha256::digest(evidence.encode()).into())
}
pub fn rejection_bundle_matches(
    e: &abi::iommu_activation::Evidence,
    r: &abi::iommu_activation::RejectionAudit,
) -> bool {
    use sha2::{Digest, Sha256};
    e.valid()
        && r.complete()
        && e.nonce == r.nonce
        && e.backend == r.backend
        && e.rejection_count == r.count
        && e.rejection_mask == r.mask
        && e.rejection_audit_digest == <[u8; 32]>::from(Sha256::digest(r.encode()))
}
/// # Safety
/// Read only the immutable peer page after witness publication.
pub unsafe fn read_mailbox_rejections(
    base: usize,
    evidence: Option<&abi::iommu_activation::Evidence>,
) -> Result<Option<abi::iommu_activation::RejectionAudit>, ()> {
    let Some(e) = evidence else {
        return Ok(None);
    };
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let mut bytes = [0; abi::iommu_activation::RejectionAudit::WIRE_BYTES];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v =
            unsafe { core::ptr::read_volatile((base + REJECTION_MAILBOX_OFFSET + i) as *const u8) };
    }
    let r = abi::iommu_activation::RejectionAudit::decode(&bytes).ok_or(())?;
    if !rejection_bundle_matches(e, &r) {
        return Err(());
    }
    Ok(Some(r))
}
pub fn activation_commit_digest(r: &abi::iommu_activation::CommitReceipt) -> Digest256 {
    use sha2::{Digest, Sha256};
    Digest256::from_bytes(Sha256::digest(r.encode()).into())
}
pub fn commit_bundle_matches(
    r: &abi::iommu_activation::CommitReceipt,
    e: &abi::iommu_activation::Evidence,
    w: &Witness,
) -> bool {
    r.valid()
        && cohort_evidence_matches(e, w)
        && r.nonce == e.nonce
        && r.backend == e.backend
        && r.evidence_digest == activation_evidence_digest(e).0
        && w.nonce == e.nonce
        && w.backend == e.backend
        && w.activation_evidence_digest == activation_evidence_digest(e)
        && matches!(w.stage, 7 | 8)
        && activation_commit_digest(r) == w.activation_commit_digest
}
/// # Safety
/// The fixed peer page is immutable after its witness publication.
pub unsafe fn read_mailbox_commit(
    base: usize,
    witness: &Witness,
    evidence: Option<&abi::iommu_activation::Evidence>,
) -> Result<Option<abi::iommu_activation::CommitReceipt>, ()> {
    if witness.activation_commit_digest.is_zero() {
        return Ok(None);
    }
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let mut bytes = [0; abi::iommu_activation::CommitReceipt::WIRE_BYTES];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + COMMIT_MAILBOX_OFFSET + i) as *const u8) };
    }
    let r = abi::iommu_activation::CommitReceipt::decode(&bytes).ok_or(())?;
    if evidence.is_none_or(|e| !commit_bundle_matches(&r, e, witness)) {
        return Err(());
    }
    Ok(Some(r))
}
pub fn normal_dma_digest(a: &abi::iommu_activation::NormalDmaAudit) -> Digest256 {
    use sha2::{Digest, Sha256};
    Digest256::from_bytes(Sha256::digest(a.encode()).into())
}
/// A partial audit is diagnostic data. Only stage8 asserts both distinct Bindings retired.
pub fn normal_dma_bundle_matches(
    a: &abi::iommu_activation::NormalDmaAudit,
    r: &abi::iommu_activation::CommitReceipt,
    e: &abi::iommu_activation::Evidence,
    w: &Witness,
) -> bool {
    a.valid()
        && commit_bundle_matches(r, e, w)
        && a.nonce == r.nonce
        && a.backend == r.backend
        && a.domain_epoch == r.domain_epoch
        && a.owner_pid == e.owner_pid
        && a.root_resource == e.root_resource
        && normal_dma_digest(a) == w.normal_dma_digest
        && a.count <= 2
        && a.records[..a.count as usize]
            .iter()
            .enumerate()
            .all(|(i, v)| {
                let expected = w.cohort_members[i];
                v.owner_pid == a.owner_pid
                    && v.map_sequence >= e.next_command
                    && v.binding_resource == expected.binding_resource
                    && v.binding_incarnation == expected.binding_generation
                    && v.domain == expected.hardware_domain
                    && v.domain_generation == expected.domain_generation
            })
        && (w.stage != 8
            || (w.status == 0
                && a.complete()
                && a.count == 2
                && a.records[0].binding_resource != a.records[1].binding_resource))
        && (w.stage != 7 || w.status != 0)
}
/// # Safety
/// The separate RPC mapping remains readable; its fixed tail is immutable after
/// the main Witness acquire publication. The RPC prefix is never read here.
pub unsafe fn read_mailbox_normal_dma(
    rpc_base: usize,
    witness: &Witness,
    evidence: Option<&abi::iommu_activation::Evidence>,
    committed: Option<&abi::iommu_activation::CommitReceipt>,
) -> Result<Option<abi::iommu_activation::NormalDmaAudit>, ()> {
    if witness.normal_dma_digest.is_zero() {
        return Ok(None);
    }
    if rpc_base == 0 || rpc_base % 4096 != 0 {
        return Err(());
    }
    let mut bytes = [0; abi::iommu_activation::NormalDmaAudit::WIRE_BYTES];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v = unsafe {
            core::ptr::read_volatile((rpc_base + NORMAL_DMA_MAILBOX_OFFSET + i) as *const u8)
        };
    }
    let a = abi::iommu_activation::NormalDmaAudit::decode(&bytes).ok_or(())?;
    if committed
        .zip(evidence)
        .is_none_or(|(r, e)| !normal_dma_bundle_matches(&a, r, e, witness))
    {
        return Err(());
    }
    Ok(Some(a))
}
pub fn evidence_bundle_matches(
    e: &abi::iommu_activation::Evidence,
    w: &Witness,
    audit: Option<&abi::iommu_activation::DeniedAudit>,
) -> bool {
    use sha2::{Digest, Sha256};
    let Some(a) = audit else {
        return false;
    };
    let mut digest = Sha256::new();
    digest.update(b"kagiroi.iommu.activation.denied-audit-set.v2\0");
    digest.update(denied_audit_digest(a).as_bytes());
    cohort_evidence_matches(e, w)
        && a.valid()
        && w.negative_audit_digest == denied_audit_digest(a)
        && e.nonce == w.nonce
        && e.backend == w.backend
        && e.owner_pid == crate::spawn_policy::ORCHESTRATOROS_PID
        && a.phase == 4
        && a.nonce == e.nonce
        && a.backend == e.backend
        && e.denied_audits_digest == <[u8; 32]>::from(digest.finalize())
        && activation_evidence_digest(e) == w.activation_evidence_digest
}
/// # Safety
/// Same immutable published peer page; only the fixed evidence range is read.
pub unsafe fn read_mailbox_evidence(
    base: usize,
    witness: &Witness,
    audit: Option<&abi::iommu_activation::DeniedAudit>,
) -> Result<Option<abi::iommu_activation::Evidence>, ()> {
    if witness.activation_evidence_digest.is_zero() {
        return Ok(None);
    }
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let mut bytes = [0; abi::iommu_activation::Evidence::WIRE_BYTES];
    for (i, value) in bytes.iter_mut().enumerate() {
        *value =
            unsafe { core::ptr::read_volatile((base + EVIDENCE_MAILBOX_OFFSET + i) as *const u8) };
    }
    let e = abi::iommu_activation::Evidence::decode(&bytes).ok_or(())?;
    if !evidence_bundle_matches(&e, witness, audit) {
        return Err(());
    }
    Ok(Some(e))
}
/// # Safety
/// Same immutable mapped peer page and observed witness; no arbitrary range read.
pub unsafe fn read_mailbox_audit(
    base: usize,
    witness: &Witness,
) -> Result<Option<abi::iommu_activation::DeniedAudit>, ()> {
    if witness.negative_audit_digest.is_zero() {
        return Ok(None);
    }
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let mut bytes = [0; abi::iommu_activation::DeniedAudit::WIRE_BYTES];
    for (i, value) in bytes.iter_mut().enumerate() {
        *value =
            unsafe { core::ptr::read_volatile((base + AUDIT_MAILBOX_OFFSET + i) as *const u8) };
    }
    let audit = abi::iommu_activation::DeniedAudit::decode(&bytes).ok_or(())?;
    if denied_audit_digest(&audit) != witness.negative_audit_digest
        || audit.nonce != witness.nonce
        || audit.backend != witness.backend
        || audit.target_pid != TARGET_PID
        || audit.target_incarnation != witness.target_address_incarnation
    {
        return Err(());
    }
    Ok(Some(audit))
}
/// One read-only device operation. Descriptor bytes are selectors; the receiver
/// must QUERY_SELF_WINDOW and match the expectation before reading. Zero
/// generation/incarnation explicitly mean not yet observed, never guessed IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverReadRequest {
    pub export_generation: u64,
    pub export_identity: Digest256,
    pub pid: u32,
    pub offset: u32,
    pub descriptor: abi::endpoint_mmio::Descriptor,
}
fn put_descriptor(b: &mut [u8], d: abi::endpoint_mmio::Descriptor) {
    b[..2].copy_from_slice(&d.version.to_le_bytes());
    b[2..4].copy_from_slice(&d.size.to_le_bytes());
    for (n, v) in [
        (4, d.flags),
        (16, d.endpoint_resource),
        (20, d.endpoint),
        (40, d.permissions),
        (44, d.page_count),
    ] {
        b[n..n + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (n, v) in [
        (8, d.generation),
        (24, d.virtual_start),
        (32, d.byte_len),
        (48, d.endpoint_incarnation),
        (56, d.address_space_incarnation),
    ] {
        b[n..n + 8].copy_from_slice(&v.to_le_bytes());
    }
}
fn get_descriptor(b: &[u8]) -> abi::endpoint_mmio::Descriptor {
    let u32at = |n| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
    let u64at = |n| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
    abi::endpoint_mmio::Descriptor {
        version: u16::from_le_bytes(b[..2].try_into().unwrap()),
        size: u16::from_le_bytes(b[2..4].try_into().unwrap()),
        flags: u32at(4),
        generation: u64at(8),
        endpoint_resource: u32at(16),
        endpoint: u32at(20),
        virtual_start: u64at(24),
        byte_len: u64at(32),
        permissions: u32at(40),
        page_count: u32at(44),
        endpoint_incarnation: u64at(48),
        address_space_incarnation: u64at(56),
    }
}
fn receiver_header(magic: &[u8; 8]) -> [u8; RECEIVER_IO_BYTES] {
    let mut b = [0; RECEIVER_IO_BYTES];
    b[..8].copy_from_slice(magic);
    b[8..12].copy_from_slice(&1u32.to_le_bytes());
    b[12..16].copy_from_slice(&(RECEIVER_IO_BYTES as u32).to_le_bytes());
    b
}
fn receiver_header_valid(b: &[u8], magic: &[u8; 8]) -> bool {
    b.len() == RECEIVER_IO_BYTES
        && &b[..8] == magic
        && b[8..12] == 1u32.to_le_bytes()
        && b[12..16] == (RECEIVER_IO_BYTES as u32).to_le_bytes()
}
impl ReceiverReadRequest {
    pub fn canonical(&self) -> bool {
        self.export_generation != 0
            && !self.export_identity.is_zero()
            && self.pid == TARGET_PID
            && self.descriptor.version == abi::endpoint_mmio::VERSION
            && self.descriptor.size == 64
            && self.descriptor.flags == abi::endpoint_mmio::DEVICE_NX_FLAGS
            && self.descriptor.generation == 0
            && self.descriptor.address_space_incarnation == 0
            && self.descriptor.endpoint_resource >> 28
                == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.descriptor.endpoint_incarnation != 0
            && (1..=abi::endpoint_mmio::MAX_PAGES as u32).contains(&self.descriptor.page_count)
            && self.descriptor.byte_len == u64::from(self.descriptor.page_count) * 4096
            && abi::endpoint_mmio::canonical_virtual_range(
                self.descriptor.virtual_start,
                self.descriptor.byte_len,
            )
            && self.descriptor.virtual_start % 4096 == 0
            && self.descriptor.permissions == 3
            && self.offset % 4 == 0
            && u64::from(self.offset)
                .checked_add(4)
                .is_some_and(|end| end <= self.descriptor.byte_len)
    }
    pub fn encode(self) -> [u8; RECEIVER_IO_BYTES] {
        let mut b = receiver_header(b"KGINRQ02");
        b[16..24].copy_from_slice(&self.export_generation.to_le_bytes());
        b[24..56].copy_from_slice(self.export_identity.as_bytes());
        b[56..60].copy_from_slice(&self.pid.to_le_bytes());
        b[60..64].copy_from_slice(&self.offset.to_le_bytes());
        put_descriptor(&mut b[64..], self.descriptor);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if !receiver_header_valid(b, b"KGINRQ02") {
            return None;
        }
        let q = Self {
            export_generation: u64::from_le_bytes(b[16..24].try_into().ok()?),
            export_identity: Digest256::from_bytes(b[24..56].try_into().ok()?),
            pid: u32::from_le_bytes(b[56..60].try_into().ok()?),
            offset: u32::from_le_bytes(b[60..64].try_into().ok()?),
            descriptor: get_descriptor(&b[64..]),
        };
        q.canonical().then_some(q)
    }
    pub fn digest(self) -> Digest256 {
        use sha2::Digest;
        Digest256::from_bytes(sha2::Sha256::digest(self.encode()).into())
    }
    pub fn matches_observed(self, d: abi::endpoint_mmio::Descriptor) -> bool {
        self.canonical()
            && d.canonical()
            && d.version == self.descriptor.version
            && d.size == self.descriptor.size
            && d.flags == self.descriptor.flags
            && d.endpoint_resource == self.descriptor.endpoint_resource
            && d.endpoint == self.descriptor.endpoint
            && d.virtual_start == self.descriptor.virtual_start
            && d.byte_len == self.descriptor.byte_len
            && d.permissions == self.descriptor.permissions
            && d.page_count == self.descriptor.page_count
            && d.endpoint_incarnation == self.descriptor.endpoint_incarnation
    }
    pub fn session_digest(self, d: abi::endpoint_mmio::Descriptor) -> Option<Digest256> {
        if !self.matches_observed(d) {
            return None;
        }
        use sha2::Digest;
        let mut b = [0; 64];
        put_descriptor(&mut b, d);
        let mut h = sha2::Sha256::new();
        h.update(b"kagiroi.input.receiver.session.v1\0");
        h.update(self.digest().as_bytes());
        h.update(b);
        Some(Digest256::from_bytes(h.finalize().into()))
    }
}
/// Actual receiver output, not a DMA or activation receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverReadReply {
    pub request_digest: Digest256,
    pub status: i64,
    pub value: u32,
    pub performed: bool,
    pub descriptor: abi::endpoint_mmio::Descriptor,
}
impl ReceiverReadReply {
    pub fn encode(self) -> [u8; RECEIVER_IO_BYTES] {
        let mut b = receiver_header(b"KGINRP01");
        b[16..48].copy_from_slice(self.request_digest.as_bytes());
        b[48..56].copy_from_slice(&self.status.to_le_bytes());
        b[56..60].copy_from_slice(&self.value.to_le_bytes());
        b[60..64].copy_from_slice(&u32::from(self.performed).to_le_bytes());
        put_descriptor(&mut b[64..], self.descriptor);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if !receiver_header_valid(b, b"KGINRP01") {
            return None;
        }
        let flags = u32::from_le_bytes(b[60..64].try_into().ok()?);
        if flags > 1 {
            return None;
        }
        let r = Self {
            request_digest: Digest256::from_bytes(b[16..48].try_into().ok()?),
            status: i64::from_le_bytes(b[48..56].try_into().ok()?),
            value: u32::from_le_bytes(b[56..60].try_into().ok()?),
            performed: flags == 1,
            descriptor: get_descriptor(&b[64..]),
        };
        (!r.request_digest.is_zero()
            && (!r.performed || r.status == 0 && r.descriptor.canonical())
            && (r.performed || r.value == 0))
            .then_some(r)
    }
}
/// Slot1 carries a removal request (status0) or actual receiver QUERY status.
pub fn receiver_removal_payload(digest: Digest256, status: i64) -> [u8; RECEIVER_IO_BYTES] {
    let mut b = receiver_header(b"KGINRM01");
    b[16..48].copy_from_slice(digest.as_bytes());
    b[48..56].copy_from_slice(&status.to_le_bytes());
    b
}
pub fn receiver_removal_decode(b: &[u8]) -> Option<(Digest256, i64)> {
    if !receiver_header_valid(b, b"KGINRM01") || b[56..].iter().any(|v| *v != 0) {
        return None;
    }
    let d = Digest256::from_bytes(b[16..48].try_into().ok()?);
    (!d.is_zero()).then_some((d, i64::from_le_bytes(b[48..56].try_into().ok()?)))
}
/// The consumer reserves each effect before invoking it. It never replays a
/// query/read after error, interruption, foreign scope or duplicate request.
pub struct ReceiverIoConsumer {
    generation: u64,
    identity: Digest256,
    pid: u32,
    phase: u8,
    request: Option<ReceiverReadRequest>,
    observed: Option<abi::endpoint_mmio::Descriptor>,
    last_generation: u64,
}
impl ReceiverIoConsumer {
    pub fn new(generation: u64, identity: Digest256, pid: u32) -> Option<Self> {
        (generation != 0 && !identity.is_zero() && pid == TARGET_PID).then_some(Self {
            generation,
            identity,
            pid,
            phase: 0,
            request: None,
            observed: None,
            last_generation: 0,
        })
    }
    pub fn read_with(
        &mut self,
        request: ReceiverReadRequest,
        mut query: impl FnMut(u64, &mut abi::endpoint_mmio::Descriptor) -> isize,
        mut read: impl FnMut(u64) -> u32,
    ) -> Option<ReceiverReadReply> {
        if !matches!(self.phase, 0 | 2) {
            return None;
        }
        self.phase = 3;
        if !request.canonical()
            || request.export_generation != self.generation
            || request.export_identity != self.identity
            || request.pid != self.pid
        {
            return None;
        }
        self.request = Some(request);
        let mut d = abi::endpoint_mmio::Descriptor::default();
        let status = query(request.descriptor.virtual_start, &mut d);
        let mut reply = ReceiverReadReply {
            request_digest: request.digest(),
            status: status as i64,
            value: 0,
            performed: false,
            descriptor: d,
        };
        if status == 0 && request.matches_observed(d) && d.generation > self.last_generation {
            reply.value = read(d.virtual_start + u64::from(request.offset));
            reply.performed = true;
            self.phase = 1;
            self.observed = Some(d);
            self.last_generation = d.generation;
        }
        Some(reply)
    }
    pub fn removed_with(
        &mut self,
        digest: Digest256,
        mut query: impl FnMut(u64, &mut abi::endpoint_mmio::Descriptor) -> isize,
    ) -> Option<i64> {
        if self.phase != 1 {
            return None;
        }
        self.phase = 3;
        let request = self.request?;
        if digest != request.session_digest(self.observed?)? {
            return None;
        }
        let mut d = abi::endpoint_mmio::Descriptor::default();
        let status = query(request.descriptor.virtual_start, &mut d);
        if status == -abi::errno::EPERM {
            self.phase = 2;
            self.request = None;
            self.observed = None;
        }
        Some(status as i64)
    }
    pub fn operation_with(
        &mut self,
        op: ReceiverOperation,
        mut query: impl FnMut(u64, &mut abi::endpoint_mmio::Descriptor) -> isize,
        mut read: impl FnMut(u64, u32) -> u32,
        mut write: impl FnMut(u64, u32, u32),
    ) -> Option<ReceiverReadReply> {
        if self.phase != 1 {
            return None;
        }
        self.phase = 3;
        let request = self.request?;
        let observed = self.observed?;
        if !op.canonical()
            || op.scope != request.session_digest(observed)?
            || u64::from(op.offset) + u64::from(op.width) > observed.byte_len
        {
            return None;
        }
        let mut d = abi::endpoint_mmio::Descriptor::default();
        let status = query(observed.virtual_start, &mut d);
        let mut reply = ReceiverReadReply {
            request_digest: op.scope,
            status: status as i64,
            value: 0,
            performed: false,
            descriptor: d,
        };
        if status == 0 && d == observed {
            let address = d.virtual_start + u64::from(op.offset);
            if op.write {
                write(address, op.width, op.value);
            } else {
                reply.value = read(address, op.width);
            }
            reply.performed = true;
            self.phase = 1;
        }
        Some(reply)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverOperation {
    pub scope: Digest256,
    pub offset: u32,
    pub width: u32,
    pub write: bool,
    pub value: u32,
}
impl ReceiverOperation {
    pub fn canonical(self) -> bool {
        !self.scope.is_zero()
            && matches!(self.width, 1 | 2 | 4)
            && self.offset % self.width == 0
            && (self.write || self.value == 0)
            && (self.width == 4 || self.value < 1u32 << (self.width * 8))
    }
    pub fn encode(self) -> [u8; RECEIVER_IO_BYTES] {
        let mut b = receiver_header(b"KGINOP01");
        b[16..48].copy_from_slice(self.scope.as_bytes());
        for (n, v) in [
            (48, self.offset),
            (52, self.width),
            (56, u32::from(self.write)),
            (60, self.value),
        ] {
            b[n..n + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if !receiver_header_valid(b, b"KGINOP01") || b[64..].iter().any(|v| *v != 0) {
            return None;
        }
        let n = |i| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        if n(56) > 1 {
            return None;
        }
        let op = Self {
            scope: Digest256::from_bytes(b[16..48].try_into().ok()?),
            offset: n(48),
            width: n(52),
            write: n(56) == 1,
            value: n(60),
        };
        op.canonical().then_some(op)
    }
}
pub fn receiver_command_digest(seq: u64, payload: &[u8; RECEIVER_IO_BYTES]) -> Digest256 {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(b"kagiroi.input.receiver.command.v1\0");
    h.update(seq.to_le_bytes());
    h.update(payload);
    Digest256::from_bytes(h.finalize().into())
}
/// At most one request is outstanding. The previous reply acknowledges its
/// consumption; the next request acknowledges the previous reply. Each owner
/// retains command/output before publication and never resets this counter.
/// # Safety
/// Both pages are live; only `local` is writable. The caller is the sole sender
/// and has consumed `peer`'s previous payload before posting its next command.
pub unsafe fn publish_receiver_sequence(
    local: usize,
    peer: usize,
    seq: u64,
    payload: &[u8; RECEIVER_IO_BYTES],
    reply: bool,
) -> bool {
    if local == 0
        || peer == 0
        || local == peer
        || local % 4096 != 0
        || peer % 4096 != 0
        || seq == 0
        || seq > RECEIVER_MAX_COMMANDS
    {
        return false;
    }
    let load = |base| {
        u64::from_le(
            unsafe { &*(base as *const core::sync::atomic::AtomicU64) }
                .load(core::sync::atomic::Ordering::Acquire),
        )
    };
    if load(local) != seq - 1 || load(peer) != if reply { seq } else { seq - 1 } {
        return false;
    }
    for (i, v) in payload.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((local + 8 + i) as *mut u8, *v);
        }
    }
    unsafe { &*(local as *const core::sync::atomic::AtomicU64) }
        .store(seq.to_le(), core::sync::atomic::Ordering::Release);
    true
}
/// # Safety
/// Peer page is read-only. `expected` is the next unconsumed sequence; the
/// reader never reads an older payload after acknowledging it with its reply.
pub unsafe fn read_receiver_sequence(
    peer: usize,
    expected: u64,
) -> Result<Option<[u8; RECEIVER_IO_BYTES]>, ()> {
    if peer == 0 || peer % 4096 != 0 || expected == 0 || expected > RECEIVER_MAX_COMMANDS {
        return Err(());
    }
    let counter = unsafe { &*(peer as *const core::sync::atomic::AtomicU64) };
    let seq = u64::from_le(counter.load(core::sync::atomic::Ordering::Acquire));
    if seq < expected {
        return Ok(None);
    }
    if seq != expected {
        return Err(());
    }
    let mut b = [0; RECEIVER_IO_BYTES];
    for (i, v) in b.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((peer + 8 + i) as *const u8) };
    }
    if u64::from_le(counter.load(core::sync::atomic::Ordering::Acquire)) != expected {
        return Err(());
    }
    Ok(Some(b))
}
pub struct ReceiverCommandConsumer {
    io: ReceiverIoConsumer,
    next: u64,
    invalid: bool,
    failure_stage: u32,
}
impl ReceiverCommandConsumer {
    pub fn new(generation: u64, identity: Digest256, pid: u32) -> Option<Self> {
        Some(Self {
            io: ReceiverIoConsumer::new(generation, identity, pid)?,
            next: 1,
            invalid: false,
            failure_stage: 0,
        })
    }
    pub fn next_sequence(&self) -> Option<u64> {
        (!self.invalid && self.next <= RECEIVER_MAX_COMMANDS).then_some(self.next)
    }
    pub fn failure_stage(&self) -> u32 {
        self.failure_stage
    }
    pub fn execute_with(
        &mut self,
        seq: u64,
        payload: &[u8; RECEIVER_IO_BYTES],
        mut query: impl FnMut(u64, &mut abi::endpoint_mmio::Descriptor) -> isize,
        mut read: impl FnMut(u64, u32) -> u32,
        mut write: impl FnMut(u64, u32, u32),
    ) -> Option<ReceiverReadReply> {
        if self.invalid || seq != self.next || seq > RECEIVER_MAX_COMMANDS {
            self.invalid = true;
            self.failure_stage = 1;
            return None;
        }
        self.invalid = true;
        self.failure_stage = 2;
        self.next += 1; // reserve before any callback, including unwind
        let mut reply = if let Some(q) = ReceiverReadRequest::decode(payload) {
            self.failure_stage = 3;
            self.io.read_with(q, &mut query, |va| read(va, 4))?
        } else if let Some(op) = ReceiverOperation::decode(payload) {
            self.failure_stage = 4;
            self.io
                .operation_with(op, &mut query, &mut read, &mut write)?
        } else if let Some((scope, status)) = receiver_removal_decode(payload) {
            self.failure_stage = 5;
            if status != 0 {
                return None;
            }
            let status = self.io.removed_with(scope, &mut query)?;
            ReceiverReadReply {
                request_digest: scope,
                status,
                value: 0,
                performed: false,
                descriptor: abi::endpoint_mmio::Descriptor::default(),
            }
        } else {
            return None;
        };
        reply.request_digest = receiver_command_digest(seq, payload);
        if (reply.status == 0 && reply.performed)
            || (reply.status == -abi::errno::EPERM as i64 && self.io.phase == 2)
        {
            self.invalid = false;
            self.failure_stage = 0;
        }
        Some(reply)
    }
}

pub fn request() -> e::InitialImageExportRequestV1 {
    let mut value = e::InitialImageExportRequestV1 {
        version: e::INITIAL_IMAGE_EXPORT_VERSION_V1,
        size: e::INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1,
        region_count: 7,
        event_count: 2,
        bundle_count: 1,
        events: [e::InitialImageExportEventRequestV1 {
            rate: crate::ipc::shm_ring::IPC_RING_DOORBELL_RATE,
            burst: crate::ipc::shm_ring::IPC_RING_DOORBELL_BURST,
        }; 2],
        ..e::InitialImageExportRequestV1::default()
    };
    let mut address = 0x0000_0003_7200_0000;
    for (i, writer) in [
        e::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        e::INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1,
    ]
    .into_iter()
    .enumerate()
    {
        let len = if i == 0 { 524288 } else { 4096 };
        value.regions[i] = e::InitialImageExportRegionRequestV1 {
            start_va: address,
            byte_len: len,
            writer_domain: writer,
            guest_perms: 1 | if writer == e::INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1 {
                2
            } else {
                0
            },
            ..e::InitialImageExportRegionRequestV1::default()
        };
        address += len;
    }
    value
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub phase: u16,
    pub export_generation: u64,
    pub host_commit: u64,
    pub export_identity: Digest256,
}
impl Record {
    pub const BYTES: usize = 64;
    pub fn encode(self) -> [u8; 64] {
        let mut b = [0; 64];
        b[..8].copy_from_slice(b"KGINBT01");
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&self.phase.to_le_bytes());
        b[12..16].copy_from_slice(&64u32.to_le_bytes());
        b[16..24].copy_from_slice(&self.export_generation.to_le_bytes());
        b[24..32].copy_from_slice(&self.host_commit.to_le_bytes());
        b[32..].copy_from_slice(self.export_identity.as_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 64
            || &b[..8] != b"KGINBT01"
            || b[8..10] != 1u16.to_le_bytes()
            || b[12..16] != 64u32.to_le_bytes()
        {
            return None;
        }
        let r = Self {
            phase: u16::from_le_bytes(b[10..12].try_into().ok()?),
            export_generation: u64::from_le_bytes(b[16..24].try_into().ok()?),
            host_commit: u64::from_le_bytes(b[24..32].try_into().ok()?),
            export_identity: Digest256::from_bytes(b[32..].try_into().ok()?),
        };
        (matches!(r.phase, 1 | 2)
            && r.export_generation != 0
            && !r.export_identity.is_zero()
            && r.host_commit == u64::from(r.phase - 1))
        .then_some(r)
    }
}
pub fn descriptor(
    grant: &e::InitialImageExportBootGrantV1,
    projection: u32,
    stream: u32,
    ack: u32,
) -> k::ArtifactStreamDescriptorV1 {
    let mut id = [0; 16];
    id.copy_from_slice(&grant.export_identity_digest.0[..16]);
    let mut d = k::ArtifactStreamDescriptorV1 {
        schema_version: 1,
        flags: k::ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
        stream_id: TraceId128::from_bytes(id),
        producer_id: grant.target_full_pid,
        producer_kind: k::KlogProducerKind::DiagnosticsOS as u16,
        chunk_size: k::KLOG2_DEFAULT_CHUNK_SIZE,
        ring_base_res_id: projection,
        ring_len: grant.regions[0].byte_len as u32,
        doorbell_res_id: stream,
        ack_doorbell_res_id: ack,
        chunk_seq_start: 0,
        max_inflight_chunks: crate::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS as u16,
        max_fragment_bytes: u16::MAX,
        xchan2_lane: crate::xchan2::XChan2LaneId::ArtifactStream.as_raw(),
        xchan2_reserved: 0,
        xchan2_ring_magic: k::KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        xchan2_ring_version: k::KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        descriptor_digest: Digest256::zero(),
    };
    d.descriptor_digest = Digest256::from_bytes(artifact_stream_descriptor_digest(&d));
    d
}
pub fn static_body(
    grant: &e::InitialImageExportBootGrantV1,
    d: &k::ArtifactStreamDescriptorV1,
) -> k::ArtifactStreamControlPageStaticV1 {
    let mut b = k::ArtifactStreamControlPageStaticV1 {
        descriptor_schema_version: d.schema_version,
        descriptor_flags: d.flags,
        producer_kind: d.producer_kind,
        xchan2_lane: d.xchan2_lane,
        producer_id: d.producer_id,
        ring_base_res_id: d.ring_base_res_id,
        stream_id: d.stream_id,
        chunk_seq_start: d.chunk_seq_start,
        chunk_size: d.chunk_size,
        ring_len: d.ring_len,
        doorbell_res_id: d.doorbell_res_id,
        ack_doorbell_res_id: d.ack_doorbell_res_id,
        max_inflight_chunks: d.max_inflight_chunks,
        max_fragment_bytes: d.max_fragment_bytes,
        xchan2_ring_magic: d.xchan2_ring_magic,
        xchan2_ring_version: d.xchan2_ring_version,
        descriptor_digest: d.descriptor_digest,
        stream_ring_base_pa: grant.regions[0].physical_base,
        stream_ring_len: grant.regions[0].byte_len as u32,
        stream_ring_page_count: grant.regions[0].page_count as u16,
        record_ring_base_pa: grant.regions[1].physical_base,
        record_ring_len: 4096,
        ack_ring_base_pa: grant.regions[3].physical_base,
        ack_ring_len: 4096,
        lease_id: grant.mapping_receipt.lease_id,
        address_space_incarnation: grant.mapping_receipt.address_space_incarnation,
        mapping_epoch: grant.mapping_receipt.mapping_epoch,
        mapping_receipt_digest: grant.mapping_receipt.receipt_digest,
        mapping_spans_digest: Digest256::from_bytes(
            crate::mapping_lease::mapping_lease_spans_digest_v1(
                &e::initial_image_export_mapping_spans_v1(grant),
            ),
        ),
        control_page_self_pa: grant.regions[5].physical_base,
        control_page_len: k::ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32,
        control_page_version: k::ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
        control_page_header_len: core::mem::size_of::<k::ArtifactStreamControlPageHeaderV1>()
            as u16,
        control_page_static_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
        control_page_static_len: core::mem::size_of::<k::ArtifactStreamControlPageStaticV1>()
            as u16,
        control_page_dynamic_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
        control_page_dynamic_len: core::mem::size_of::<k::ArtifactStreamControlPageDynamicV1>()
            as u16,
        control_page_slots_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
        control_page_slot_len: core::mem::size_of::<k::ArtifactStreamControlPageSlotV1>() as u16,
        control_page_slot_count: k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16,
        ..k::ArtifactStreamControlPageStaticV1::default()
    };
    b.producer_generation = artifact_stream_control_page_producer_generation(&b);
    b.static_binding_digest =
        Digest256::from_bytes(artifact_stream_control_page_static_binding_digest(&b));
    b
}

#[cfg(test)]
mod tests {
    #[test]
    fn graphics_failure_fields_roundtrip_without_changing_480_wire_or_success_contract() {
        let base = super::Witness {
            export_generation: 9,
            export_identity: abi::proof::Digest256::from_bytes([8; 32]),
            stage: 5,
            status: -5,
            nonce: 17,
            backend: 7,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 30,
            mapping_generation: 30,
            target_address_incarnation: 8,
            queue_digest: abi::proof::Digest256::from_bytes([2; 32]),
            used_before: 1,
            used_after: 1,
            used_length: 8,
            negative_audit_digest: abi::proof::Digest256::from_bytes([3; 32]),
            ..Default::default()
        };
        for (origin, operation, attempt, status, calls) in [
            (
                1,
                abi::iommu_activation::DEVICE_ARM_POSITIVE as u16,
                14,
                Some(-16),
                14,
            ),
            (
                1,
                abi::iommu_activation::DEVICE_OBSERVE as u16,
                15,
                Some(0),
                15,
            ),
            (2, 0x9000, 58, Some(0), 58),
            (2, 0, 0, None, 51),
        ] {
            let view = super::GraphicsPositiveFailureV1 {
                stage: 3,
                origin,
                result_kind: match status {
                    None => 3,
                    Some(0) => 2,
                    Some(_) => 1,
                },
                operation,
                attempt,
                status,
                calls,
            };
            let mut witness = base;
            assert!(view.write_to(&mut witness));
            let bytes = witness.encode();
            assert_eq!(bytes.len(), 480);
            assert_eq!(&bytes[..8], b"KGINWT08");
            let decoded = super::Witness::decode(&bytes).unwrap();
            assert_eq!(
                super::GraphicsPositiveFailureV1::from_witness(&decoded),
                Some(view)
            );
            let mut before_denied = base;
            before_denied.stage = 3;
            before_denied.negative_audit_digest = abi::proof::Digest256::zero();
            assert!(view.write_to(&mut before_denied));
            assert_eq!(
                super::Witness::decode(&before_denied.encode()),
                Some(before_denied)
            );
            assert_eq!(
                super::GraphicsPositiveFailureV1::from_witness(&before_denied),
                Some(view)
            );
            for mutation in 0..7 {
                let mut bad = decoded;
                match mutation {
                    0 => bad.preparation_detail &= !(15 << 20),
                    1 => bad.preparation_step ^= 1 << 16,
                    2 => bad.preparation_calls = 513,
                    3 => bad.preparation_status = Some(i64::MIN),
                    4 => {
                        bad.preparation_status = if view.status.is_some() { None } else { Some(0) }
                    }
                    5 => bad.preparation_step = (16 << 16) | 514,
                    _ => bad.preparation_detail = 7 << 24 | 1 << 20 | 3 << 16,
                }
                assert!(
                    super::Witness::decode(&bad.encode()).is_none(),
                    "mutation {mutation}"
                );
            }
        }
        let mut success = base;
        success.stage = 8;
        success.status = 0;
        success.activation_evidence_digest = abi::proof::Digest256::from_bytes([4; 32]);
        success.activation_commit_digest = abi::proof::Digest256::from_bytes([5; 32]);
        success.normal_dma_digest = abi::proof::Digest256::from_bytes([6; 32]);
        success.cohort_members = core::array::from_fn(|i| super::CohortBindingV1 {
            binding_resource: 0xf0000100 + i as u32,
            endpoint: 24 + 8 * i as u32,
            binding_generation: 1,
            hardware_domain: i as u32 + 1,
            purpose: if i < 2 { 1 } else { 2 },
            domain_generation: 1,
        });
        assert_eq!(super::Witness::decode(&success.encode()), Some(success));
        success.preparation_owner = super::PREPARATION_OWNER_GRAPHICS;
        assert!(super::Witness::decode(&success.encode()).is_none());
    }
    fn rejection_fixture(nonce: u64, backend: u64) -> abi::iommu_activation::RejectionAudit {
        use abi::iommu_activation as a;
        let mut audit = a::RejectionAudit {
            nonce,
            backend,
            count: 6,
            mask: a::REJECTION_KINDS,
            ..Default::default()
        };
        for (i, r) in audit.records[..6].iter_mut().enumerate() {
            *r = a::RejectedMapping {
                kind: i as u32 + 1,
                status: if i == 5 {
                    -abi::errno::EINVAL as i32
                } else {
                    -abi::errno::EPERM as i32
                },
                operation: a::MAP,
                ordinal: i as u32 + 1,
                request_digest: [i as u8 + 1; 32],
                unchanged_state_digest: [3; 32],
            };
        }
        audit
    }
    /// Corrupt one byte through the raw address the reader under test uses.
    fn flip_byte(base: usize, offset: usize) {
        unsafe { *(base as *mut u8).add(offset) ^= 1 };
    }

    use super::*;
    #[test]
    fn mailbox_retired_evidence_roundtrip_preserves_one_page_boundaries_and_rejects_corruption() {
        use sha2::{Digest, Sha256};
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut audit = abi::iommu_activation::DeniedAudit {
            phase: 4,
            nonce: 17,
            backend: 7,
            endpoint: 32,
            endpoint_resource: 0xf0000101,
            endpoint_generation: 11,
            guard_iova: 0x100000,
            guard_resource: 0x100,
            target_pid: TARGET_PID,
            target_incarnation: 8,
            mapping_generation: 31,
            last_used: 1,
            count: 1,
            guard_before: [3; 32],
            guard_after: Some([3; 32]),
            ..Default::default()
        };
        let mut raw = [0; 24];
        raw[0] = 2;
        raw[4..8].copy_from_slice(&0x100u32.to_le_bytes());
        raw[8..12].copy_from_slice(&32u32.to_le_bytes());
        raw[16..24].copy_from_slice(&0x100000u64.to_le_bytes());
        audit.records[0] = abi::iommu_probe::FaultAuditRecordV1 {
            backend: 7,
            ordinal: 1,
            head: 0,
            reserved: 0,
            raw,
            digest: Sha256::digest(raw).into(),
        };
        let mut group = Sha256::new();
        group.update(b"kagiroi.iommu.activation.denied-audit-set.v2\0");
        group.update(denied_audit_digest(&audit).as_bytes());
        let rejections = rejection_fixture(17, 7);
        let evidence = abi::iommu_activation::Evidence {
            rejection_count: 6,
            rejection_mask: 63,
            rejection_audit_digest: Sha256::digest(rejections.encode()).into(),
            nonce: 17,
            backend: 7,
            owner_pid: 1,
            root_resource: 0xf0000001,
            root_incarnation: 9,
            binding_count: 3,
            endpoint_count: 3,
            mapping_count: 3,
            retired_mappings: 3,
            device_count: 3,
            retired_devices: 3,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
            command_acknowledged_route_model_digest: [3; 32],
            map_terminal_digest: [4; 32],
            device_terminal_digest: [5; 32],
            positive_ram_before_digest: [6; 32],
            positive_ram_after_digest: [7; 32],
            denied_audits_digest: group.finalize().into(),
            positive_count: 2,
            denied_count: 1,
            first_command: 2,
            last_command: 10,
            next_command: 11,
        };
        let witness = Witness {
            export_generation: 9,
            export_identity: Digest256::from_bytes([8; 32]),
            stage: 6,
            nonce: 17,
            backend: 7,
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 30,
            mapping_generation: 30,
            target_address_incarnation: 8,
            queue_digest: Digest256::from_bytes([2; 32]),
            used_before: 1,
            used_after: 1,
            used_length: 8,
            negative_audit_digest: denied_audit_digest(&audit),
            activation_evidence_digest: activation_evidence_digest(&evidence),
            cohort_members: core::array::from_fn(|i| CohortBindingV1 {
                binding_resource: 0xf0000002 + i as u32,
                endpoint: 24 + i as u32 * 8,
                binding_generation: 10 + i as u64,
                hardware_domain: 1 + i as u32,
                domain_generation: 20 + i as u64,
                purpose: if i < 2 {
                    abi::iommu_bootinfo::PURPOSE_INPUT
                } else {
                    abi::iommu_bootinfo::PURPOSE_DISPLAY
                },
            }),
            ..Default::default()
        };
        assert_eq!(Witness::decode(&witness.encode()), Some(witness));
        let mut oldwire = witness.encode();
        oldwire[..8].copy_from_slice(b"KGINWT07");
        oldwire[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert!(Witness::decode(&oldwire).is_none());
        oldwire[12..16].copy_from_slice(&384u32.to_le_bytes());
        assert!(Witness::decode(&oldwire[..384]).is_none());
        for (bindings, mappings, devices, positive, denied) in [
            (2, 2, 2, 1, 1),
            (3, 2, 3, 2, 1),
            (3, 3, 2, 2, 1),
            (3, 3, 3, 1, 1),
            (3, 3, 3, 3, 0),
        ] {
            let bad = abi::iommu_activation::Evidence {
                binding_count: bindings,
                mapping_count: mappings,
                retired_mappings: mappings,
                device_count: devices,
                retired_devices: devices,
                positive_count: positive,
                denied_count: denied,
                ..evidence
            };
            let wrong = Witness {
                activation_evidence_digest: activation_evidence_digest(&bad),
                ..witness
            };
            assert!(!evidence_bundle_matches(&bad, &wrong, Some(&audit)));
        }
        let mut page = Page([0; 4096]);
        let base = page.0.as_mut_ptr() as usize;
        unsafe {
            assert!(!publish_mailbox_witness(
                base,
                witness,
                Some(&audit),
                None,
                None,
                None,
                None
            ));
            assert!(read_mailbox_witness(base).is_none());
            assert!(publish_mailbox_witness(
                base,
                witness,
                Some(&audit),
                Some(&evidence),
                Some(&rejections),
                None,
                None
            ));
            assert_eq!(read_mailbox_witness(base), Some(witness));
            assert_eq!(
                read_mailbox_evidence(base, &witness, Some(&audit)),
                Ok(Some(evidence))
            );
            assert!(!publish_mailbox_witness(
                base,
                witness,
                Some(&audit),
                Some(&evidence),
                Some(&rejections),
                None,
                None
            ));
            assert!(read_mailbox_evidence(base, &witness, None).is_err());
            let mut wrong = audit;
            wrong.nonce += 1;
            assert!(read_mailbox_evidence(base, &witness, Some(&wrong)).is_err());
            assert_eq!(
                read_mailbox_rejections(base, Some(&evidence)),
                Ok(Some(rejections))
            );
            let receipt = abi::iommu_activation::CommitReceipt {
                nonce: evidence.nonce,
                backend: evidence.backend,
                domain_epoch: evidence.nonce,
                evidence_digest: activation_evidence_digest(&evidence).0,
                final_journal_digest: [7; 32],
            };
            let committed_witness = Witness {
                stage: 7,
                activation_commit_digest: activation_commit_digest(&receipt),
                ..witness
            };
            assert_eq!(
                Witness::decode(&committed_witness.encode()),
                Some(committed_witness)
            );
            let mut committed_page = Page([0; 4096]);
            let commit_base = committed_page.0.as_mut_ptr() as usize;
            assert!(!publish_mailbox_witness(
                commit_base,
                committed_witness,
                Some(&audit),
                Some(&evidence),
                Some(&rejections),
                None,
                None
            ));
            assert!(committed_page.0.iter().all(|v| *v == 0));
            let mut foreign = receipt;
            foreign.backend += 1;
            assert!(!publish_mailbox_witness(
                commit_base,
                committed_witness,
                Some(&audit),
                Some(&evidence),
                Some(&rejections),
                Some(&foreign),
                None
            ));
            assert!(committed_page.0.iter().all(|v| *v == 0));
            assert!(publish_mailbox_witness(
                commit_base,
                committed_witness,
                Some(&audit),
                Some(&evidence),
                Some(&rejections),
                Some(&receipt),
                None
            ));
            assert_eq!(
                read_mailbox_commit(commit_base, &committed_witness, Some(&evidence)),
                Ok(Some(receipt))
            );
            assert_eq!(
                read_mailbox_audit(commit_base, &committed_witness),
                Ok(Some(audit))
            );
            assert_eq!(
                read_mailbox_rejections(commit_base, Some(&evidence)),
                Ok(Some(rejections))
            );
            // Separate RPC tail carries success and failed-prefix audit without touching 0..136.
            for mode in 0..13 {
                let mut n = abi::iommu_activation::NormalDmaAudit {
                    nonce: 17,
                    backend: 7,
                    domain_epoch: 17,
                    owner_pid: 1,
                    root_resource: evidence.root_resource,
                    count: 2,
                    ..Default::default()
                };
                for i in 0..2 {
                    n.records[i] = abi::iommu_activation::NormalDmaRecord {
                        binding_resource: 0xf0000002 + i as u32,
                        owner_pid: 1,
                        domain: 1 + i as u32,
                        page_count: 4,
                        binding_incarnation: 10 + i as u64,
                        domain_generation: 20 + i as u64,
                        mapping_generation: 30 + i as u64,
                        iova: 0x100000 + i as u64 * 0x4000,
                        pfn: 0x100 + i as u64 * 4,
                        map_sequence: 11 + i as u64,
                        unmap_sequence: 13 + i as u64,
                        dma_resource: 0x40000001 + i as u32,
                        facts: 15,
                        map_digest: [3; 32],
                        unmap_digest: [4; 32],
                    };
                }
                let mut w = Witness {
                    stage: 8,
                    ..committed_witness
                };
                if mode == 1 {
                    w.stage = 7;
                    w.status = -abi::errno::EPERM as i64;
                    n.count = 1;
                    n.records[1] = Default::default();
                    n.records[0].facts = 3;
                    n.records[0].unmap_sequence = 0;
                    n.records[0].unmap_digest = [0; 32];
                }
                match mode {
                    6 => n.records.swap(0, 1),
                    7 => n.records[0].binding_resource = w.cohort_members[2].binding_resource,
                    8 => n.records[0].binding_resource += 0x100,
                    9 => n.records[0].binding_incarnation += 1,
                    10 => n.records[0].domain_generation += 1,
                    11 => n.records[0].domain += 4,
                    12 => w.cohort_members.swap(0, 2),
                    _ => {}
                }
                w.normal_dma_digest = normal_dma_digest(&n);
                let mut main = Page([0; 4096]);
                let mut rpc = Page([0; 4096]);
                rpc.0[..136].fill(0x5a);
                let main_base = main.0.as_mut_ptr() as usize;
                let rpc_base = rpc.0.as_mut_ptr() as usize;
                if mode == 2 {
                    rpc.0[NORMAL_DMA_MAILBOX_OFFSET] = 1;
                }
                if mode == 3 {
                    n.backend += 1;
                }
                if mode == 4 {
                    n.records[1].binding_resource = n.records[0].binding_resource;
                    w.normal_dma_digest = normal_dma_digest(&n);
                }
                if mode == 5 {
                    n.records[1].owner_pid = 2;
                    w.normal_dma_digest = normal_dma_digest(&n);
                }
                assert_eq!(
                    publish_mailbox_witness(
                        main_base,
                        w,
                        Some(&audit),
                        Some(&evidence),
                        Some(&rejections),
                        Some(&receipt),
                        Some((rpc_base, &n))
                    ),
                    mode < 2,
                    "normal mode {mode}"
                );
                assert!(rpc.0[..136].iter().all(|b| *b == 0x5a));
                if mode < 2 {
                    assert_eq!(read_mailbox_witness(main_base), Some(w));
                    assert_eq!(
                        read_mailbox_normal_dma(rpc_base, &w, Some(&evidence), Some(&receipt)),
                        Ok(Some(n))
                    );
                    assert_eq!(n.complete(), mode == 0);
                    assert_eq!(w.stage == 8, mode == 0);
                    flip_byte(rpc_base, NORMAL_DMA_MAILBOX_OFFSET + 128);
                    assert!(
                        read_mailbox_normal_dma(rpc_base, &w, Some(&evidence), Some(&receipt))
                            .is_err()
                    );
                } else {
                    assert!(main.0.iter().all(|b| *b == 0));
                }
            }
            flip_byte(commit_base, COMMIT_MAILBOX_OFFSET + 64);
            assert!(read_mailbox_commit(commit_base, &committed_witness, Some(&evidence)).is_err());
            flip_byte(base, REJECTION_MAILBOX_OFFSET + 48);
            assert!(read_mailbox_rejections(base, Some(&evidence)).is_err());
            flip_byte(base, EVIDENCE_MAILBOX_OFFSET + 128);
            assert!(read_mailbox_evidence(base, &witness, Some(&audit)).is_err());
        }
    }
    #[test]
    fn mailbox_audit_bundle_is_complete_bound_and_rejects_changed_bytes() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        assert!(8 + WITNESS_BYTES <= AUDIT_MAILBOX_OFFSET);
        assert!(AUDIT_MAILBOX_OFFSET + abi::iommu_activation::DeniedAudit::WIRE_BYTES <= 4096);
        let audit = abi::iommu_activation::DeniedAudit {
            phase: 2,
            nonce: 17,
            backend: 7,
            endpoint: 32,
            endpoint_resource: 0xf0000101,
            endpoint_generation: 11,
            guard_iova: 0x100000,
            guard_resource: 0x100,
            target_pid: TARGET_PID,
            target_incarnation: 8,
            mapping_generation: 31,
            guard_before: [3; 32],
            ..Default::default()
        };
        let witness = Witness {
            export_generation: 9,
            export_identity: Digest256::from_bytes([8; 32]),
            stage: 4,
            nonce: 17,
            backend: 7,
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 30,
            mapping_generation: 30,
            target_address_incarnation: 8,
            queue_digest: Digest256::from_bytes([2; 32]),
            used_before: 1,
            used_after: 1,
            used_length: 8,
            negative_audit_digest: denied_audit_digest(&audit),
            ..Default::default()
        };
        for mode in 0..5 {
            let mut page = Page([0; 4096]);
            let base = page.0.as_mut_ptr() as usize;
            let mut changed = witness;
            if mode == 1 {
                changed.nonce += 1;
            }
            if mode == 2 {
                changed.backend += 1;
            }
            if mode == 3 {
                changed.target_address_incarnation += 1;
            }
            if mode == 4 {
                changed.negative_audit_digest = Digest256::from_bytes([4; 32]);
            }
            unsafe {
                assert!(!publish_mailbox_witness(
                    base, changed, None, None, None, None, None
                ));
                assert!(read_mailbox_witness(base).is_none());
                if mode != 0 {
                    assert!(!publish_mailbox_witness(
                        base,
                        changed,
                        Some(&audit),
                        None,
                        None,
                        None,
                        None
                    ));
                    assert!(read_mailbox_witness(base).is_none());
                } else {
                    assert!(publish_mailbox_witness(
                        base,
                        witness,
                        Some(&audit),
                        None,
                        None,
                        None,
                        None
                    ));
                    assert_eq!(read_mailbox_witness(base), Some(witness));
                    assert_eq!(read_mailbox_audit(base, &witness), Ok(Some(audit)));
                    assert!(!publish_mailbox_witness(
                        base,
                        witness,
                        Some(&audit),
                        None,
                        None,
                        None,
                        None
                    ));
                    flip_byte(base, AUDIT_MAILBOX_OFFSET + 88);
                    assert!(read_mailbox_audit(base, &witness).is_err());
                }
            }
        }
    }
    #[test]
    fn command_stream_read_write_close_reopen_is_monotonic_and_never_replays() {
        let q = receiver_request();
        let mut consumer = ReceiverCommandConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
        let mut observed = receiver_observed(q);
        let writes = core::cell::Cell::new(0);
        let value = core::cell::Cell::new(0);
        let call = |c: &mut ReceiverCommandConsumer,
                    seq,
                    payload: &[u8; RECEIVER_IO_BYTES],
                    desc: abi::endpoint_mmio::Descriptor| {
            c.execute_with(
                seq,
                payload,
                |_, d| {
                    *d = desc;
                    0
                },
                |_, _| value.get(),
                |_, _, v| {
                    writes.set(writes.get() + 1);
                    value.set(v)
                },
            )
        };
        let reply = call(&mut consumer, 1, &q.encode(), observed).unwrap();
        assert!(reply.performed);
        assert_eq!(
            reply.request_digest,
            receiver_command_digest(1, &q.encode())
        );
        let write = ReceiverOperation {
            scope: q.session_digest(observed).unwrap(),
            offset: 20,
            width: 1,
            write: true,
            value: 3,
        };
        assert!(
            call(&mut consumer, 2, &write.encode(), observed)
                .unwrap()
                .performed
        );
        let read = ReceiverOperation {
            write: false,
            value: 0,
            ..write
        };
        assert_eq!(
            call(&mut consumer, 3, &read.encode(), observed)
                .unwrap()
                .value,
            3
        );
        let close = receiver_removal_payload(q.session_digest(observed).unwrap(), 0);
        let reply = consumer
            .execute_with(
                4,
                &close,
                |_, _| -abi::errno::EPERM,
                |_, _| panic!("close read"),
                |_, _, _| panic!("close write"),
            )
            .unwrap();
        assert_eq!(reply.status, -abi::errno::EPERM as i64);
        observed.generation += 1;
        assert!(
            call(&mut consumer, 5, &q.encode(), observed)
                .unwrap()
                .performed
        );
        assert!(call(&mut consumer, 6, &write.encode(), observed).is_none()); // old lease scope is not reusable
        assert!(call(&mut consumer, 5, &write.encode(), observed).is_none());
        assert!(consumer.next_sequence().is_none());
        assert_eq!(writes.get(), 1);
    }
    #[test]
    fn channel_credit_and_sequence_gap_are_fail_closed_without_reset() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut p = Page([0; 4096]);
        let mut c = Page([0; 4096]);
        let parent = p.0.as_mut_ptr() as usize;
        let child = c.0.as_mut_ptr() as usize;
        let q = receiver_request();
        let payload = q.encode();
        unsafe {
            assert!(publish_receiver_sequence(parent, child, 1, &payload, false));
            assert!(!publish_receiver_sequence(
                parent, child, 2, &payload, false
            ));
            assert_eq!(read_receiver_sequence(parent, 1), Ok(Some(payload)));
            assert!(publish_receiver_sequence(child, parent, 1, &payload, true));
            assert_eq!(read_receiver_sequence(child, 1), Ok(Some(payload)));
            assert!(!publish_receiver_sequence(
                parent, child, 1, &payload, false
            ));
            assert!(publish_receiver_sequence(parent, child, 2, &payload, false));
            assert!(read_receiver_sequence(parent, 1).is_err());
            assert_eq!(read_receiver_sequence(parent, 3), Ok(None));
            assert!(!publish_receiver_sequence(child, parent, 3, &payload, true));
        }
        let mut consumer = ReceiverCommandConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
        assert!(
            consumer
                .execute_with(
                    2,
                    &payload,
                    |_, _| panic!("gap query"),
                    |_, _| panic!("gap read"),
                    |_, _, _| panic!("gap write")
                )
                .is_none()
        );
        assert!(consumer.next_sequence().is_none());
    }
    #[test]
    fn command_failure_unwind_wrong_scope_width_and_descriptor_block_further_effects() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let q = receiver_request();
        let observed = receiver_observed(q);
        for mode in 0..5 {
            let mut c = ReceiverCommandConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
            c.execute_with(
                1,
                &q.encode(),
                |_, d| {
                    *d = observed;
                    0
                },
                |_, _| 0,
                |_, _, _| {},
            )
            .unwrap();
            let mut op = ReceiverOperation {
                scope: q.session_digest(observed).unwrap(),
                offset: 20,
                width: 1,
                write: true,
                value: 3,
            };
            if mode == 0 {
                op.scope = Digest256::from_bytes([4; 32]);
            }
            if mode == 1 {
                op.width = 3;
            }
            if mode == 2 {
                op.value = 256;
            }
            let result = catch_unwind(AssertUnwindSafe(|| {
                c.execute_with(
                    2,
                    &op.encode(),
                    |_, d| {
                        *d = observed;
                        if mode == 3 {
                            d.generation += 1;
                        }
                        if mode == 4 {
                            panic!("query interrupted");
                        }
                        0
                    },
                    |_, _| panic!("invalid read"),
                    |_, _, _| panic!("invalid write"),
                )
            }));
            if mode == 4 {
                assert!(result.is_err());
            } else if mode == 3 {
                assert!(!result.unwrap().unwrap().performed);
            } else {
                assert!(result.unwrap().is_none());
            }
            assert!(c.next_sequence().is_none());
            assert!(
                c.execute_with(
                    2,
                    &op.encode(),
                    |_, _| panic!("replay query"),
                    |_, _| panic!("replay read"),
                    |_, _, _| panic!("replay write")
                )
                .is_none()
            );
        }
    }
    fn receiver_request() -> ReceiverReadRequest {
        ReceiverReadRequest {
            export_generation: 7,
            export_identity: Digest256::from_bytes([9; 32]),
            pid: TARGET_PID,
            offset: 4,
            descriptor: abi::endpoint_mmio::Descriptor {
                version: 1,
                size: 64,
                flags: 3,
                generation: 0,
                endpoint_resource: 0xf0000100,
                endpoint: 24,
                virtual_start: 0x335000000,
                byte_len: 16384,
                permissions: 3,
                page_count: 4,
                endpoint_incarnation: 3,
                address_space_incarnation: 0,
            },
        }
    }
    fn receiver_observed(q: ReceiverReadRequest) -> abi::endpoint_mmio::Descriptor {
        let mut d = q.descriptor;
        d.generation = 11;
        d.address_space_incarnation = 5;
        d
    }
    #[test]
    fn receiver_io_requires_actual_self_descriptor_and_consumes_each_effect_once() {
        let q = receiver_request();
        let mut c = ReceiverIoConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
        let queries = core::cell::Cell::new(0);
        let reads = core::cell::Cell::new(0);
        let reply = c
            .read_with(
                q,
                |va, d| {
                    assert_eq!(va, q.descriptor.virtual_start);
                    *d = receiver_observed(q);
                    queries.set(queries.get() + 1);
                    0
                },
                |va| {
                    assert_eq!(va, q.descriptor.virtual_start + 4);
                    reads.set(reads.get() + 1);
                    0x12345678
                },
            )
            .unwrap();
        assert!(reply.performed);
        assert_eq!(reply.value, 0x12345678);
        assert_eq!(ReceiverReadReply::decode(&reply.encode()), Some(reply));
        assert!(
            c.read_with(
                q,
                |_, _| panic!("duplicate query"),
                |_| panic!("duplicate read")
            )
            .is_none()
        );
        assert_eq!(
            c.removed_with(q.session_digest(receiver_observed(q)).unwrap(), |va, _| {
                assert_eq!(va, q.descriptor.virtual_start);
                queries.set(queries.get() + 1);
                -abi::errno::EPERM
            }),
            Some(-abi::errno::EPERM as i64)
        );
        assert!(
            c.removed_with(
                q.session_digest(receiver_observed(q)).unwrap(),
                |_, _| panic!("duplicate removal query")
            )
            .is_none()
        );
        assert_eq!((queries.get(), reads.get()), (2, 1));
    }
    #[test]
    fn receiver_foreign_scope_bad_descriptor_error_and_interruption_never_read_or_replay() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let q = receiver_request();
        for mutation in 0..4 {
            let mut c = ReceiverIoConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
            let mut changed = q;
            match mutation {
                0 => changed.export_generation += 1,
                1 => changed.export_identity = Digest256::from_bytes([3; 32]),
                2 => changed.pid = 2,
                _ => changed.offset = 16384,
            }
            assert!(
                c.read_with(
                    changed,
                    |_, _| panic!("unauthorized query"),
                    |_| panic!("unauthorized read")
                )
                .is_none()
            );
            assert!(
                c.read_with(
                    q,
                    |_, _| panic!("failed consumer replay"),
                    |_| panic!("replay")
                )
                .is_none()
            );
        }
        for mode in 0..3 {
            let mut c = ReceiverIoConsumer::new(7, q.export_identity, TARGET_PID).unwrap();
            let r = catch_unwind(AssertUnwindSafe(|| {
                c.read_with(
                    q,
                    |_, d| {
                        *d = receiver_observed(q);
                        if mode == 0 {
                            d.endpoint_incarnation += 1;
                            0
                        } else if mode == 1 {
                            -abi::errno::EBUSY
                        } else {
                            panic!("query interrupted")
                        }
                    },
                    |_| panic!("failed query must not read"),
                )
            }));
            if mode == 2 {
                assert!(r.is_err());
            } else {
                let reply = r.unwrap().unwrap();
                assert!(!reply.performed);
                assert_eq!(
                    reply.status,
                    if mode == 0 {
                        0
                    } else {
                        -abi::errno::EBUSY as i64
                    }
                );
            }
            assert!(
                c.read_with(q, |_, _| panic!("query replay"), |_| panic!("read replay"))
                    .is_none()
            );
        }
    }
    #[test]
    fn mailbox_pages_have_one_writer_and_reject_replay_stale_identity_or_partial_data() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut request = Page([0; 4096]);
        let mut response = Page([0; 4096]);
        let q = request.0.as_mut_ptr() as usize;
        let r = response.0.as_mut_ptr() as usize;
        let id = Digest256::from_bytes([9; 32]);
        unsafe {
            assert!(initialize_mailbox_page(q));
            assert!(read_mailbox_ready(r).is_none());
            assert!(publish_mailbox_ready(r, 7, id));
            assert_eq!(read_mailbox_ready(r), Some((7, id)));
            assert!(!publish_mailbox_ready(r, 7, id));
        }
        let witness = Witness {
            export_generation: 7,
            export_identity: id,
            stage: 1,
            controller: 24,
            device_phase: 11,
            pending_step: 1,
            status: -22,
            nonce: 9,
            backend: 3,
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 1,
            mapping_generation: 2,
            target_address_incarnation: 3,
            queue_digest: Digest256::zero(),
            preparation_owner: 4,
            preparation_step: 1,
            preparation_status: Some(-1),
            preparation_calls: 1,
            preparation_detail: 0,
            receiver_pid: 0,
            receiver_value: 0,
            receiver_descriptor_generation: 0,
            receiver_read_performed: false,
            receiver_unprojected: false,
            receiver_removed_status: None,
            rpc_commands: 0,
            rpc_replies: 0,
            queue_ready: 0,
            queue_stopped: 0,
            queue_calls: 0,
            receiver_leases: 0,
            receiver_terminals: 0,
            used_before: 0,
            used_after: 0,
            used_id: 0,
            used_length: 0,
            negative_audit_digest: abi::proof::Digest256::zero(),
            activation_evidence_digest: Digest256::zero(),
            activation_commit_digest: Digest256::zero(),
            normal_dma_digest: Digest256::zero(),
            cohort_members: Default::default(),
        };
        unsafe {
            assert!(publish_mailbox_witness(
                q, witness, None, None, None, None, None
            ));
            assert_eq!(read_mailbox_witness(q), Some(witness));
            assert!(!publish_mailbox_witness(
                q, witness, None, None, None, None, None
            ));
        }
        let mut b = witness.encode();
        b[244] = 1;
        assert!(Witness::decode(&b).is_none());
        b = witness.encode();
        b[56] = 0;
        assert!(Witness::decode(&b).is_none());
        b = witness.encode();
        b[176] = 2;
        assert!(Witness::decode(&b).is_none());
        b[176] = 0;
        assert!(Witness::decode(&b).is_none());
        let mut unknown = witness;
        unknown.preparation_status = None;
        assert_eq!(Witness::decode(&unknown.encode()), Some(unknown));
        let mut cpu = witness;
        cpu.receiver_pid = TARGET_PID;
        cpu.receiver_descriptor_generation = 11;
        cpu.receiver_read_performed = true;
        cpu.receiver_unprojected = true;
        cpu.receiver_removed_status = Some(-abi::errno::EPERM as i64);
        assert_eq!(Witness::decode(&cpu.encode()), Some(cpu));
        // A failed current lease must remain reportable after earlier leases
        // were retired. Historical EPERM must not masquerade as its removal.
        let mut partial = cpu;
        partial.status = -abi::errno::ETIMEDOUT as i64;
        partial.rpc_commands = 34;
        partial.rpc_replies = 34;
        partial.receiver_leases = 3;
        partial.receiver_terminals = 2;
        partial.receiver_unprojected = false;
        let mut failure_page = Page([0; 4096]);
        let failure_base = failure_page.0.as_mut_ptr() as usize;
        unsafe {
            assert!(!publish_mailbox_witness(
                failure_base,
                partial,
                None,
                None,
                None,
                None,
                None
            ));
            assert!(initialize_mailbox_page(failure_base));
            partial.receiver_removed_status = None;
            assert!(publish_mailbox_witness(
                failure_base,
                partial,
                None,
                None,
                None,
                None,
                None
            ));
            assert_eq!(read_mailbox_witness(failure_base), Some(partial));
        }
        let mut malformed = cpu.encode();
        malformed[204] = 2;
        assert!(Witness::decode(&malformed).is_none());
        malformed = cpu.encode();
        malformed[188] = 2;
        assert!(Witness::decode(&malformed).is_none());
    }
    #[test]
    fn positive_wire_requires_actual_stable_tuple_scope_and_one_canonical_version() {
        let witness = Witness {
            export_generation: 7,
            export_identity: Digest256::from_bytes([9; 32]),
            stage: 4,
            nonce: 17,
            backend: 7,
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 30,
            mapping_generation: 30,
            target_address_incarnation: 8,
            queue_digest: Digest256::from_bytes([2; 32]),
            used_before: 1,
            used_after: 1,
            used_id: 0,
            used_length: 8,
            negative_audit_digest: abi::proof::Digest256::zero(),
            activation_evidence_digest: Digest256::zero(),
            activation_commit_digest: Digest256::zero(),
            normal_dma_digest: Digest256::zero(),
            ..Witness::default()
        };
        assert_eq!(Witness::decode(&witness.encode()), Some(witness));
        for offset in [244, 246, 248, 252] {
            let mut changed = witness.encode();
            changed[offset] ^= 1;
            assert!(Witness::decode(&changed).is_none());
        }
        let mut changed = witness.encode();
        changed[8] = 1;
        assert!(Witness::decode(&changed).is_none());
        for offset in [56, 80, 88, 100, 104, 112, 120, 128] {
            let mut changed = witness.encode();
            let end = if offset == 128 {
                160
            } else if matches!(offset, 56 | 100) {
                offset + 4
            } else {
                offset + 8
            };
            changed[offset..end].fill(0);
            assert!(Witness::decode(&changed).is_none());
        }
        let mut preflight = witness;
        preflight.queue_digest = Digest256::zero();
        assert!(Witness::decode(&preflight.encode()).is_none());
    }
    #[test]
    fn policy_is_valid_disjoint_and_cannot_replace_display_geometry() {
        let own = request();
        assert!(e::validate_initial_image_export_request_v1(&own).is_ok());
        let display = crate::artifact_stream::display_initial_image_export_request_v1();
        assert_ne!(own, display);
        for a in own.regions {
            for b in display.regions {
                assert!(
                    a.start_va + a.byte_len <= b.start_va || b.start_va + b.byte_len <= a.start_va
                );
            }
        }
    }
    #[test]
    fn fixed_records_bind_generation_identity_and_ack_phase() {
        for phase in [1, 2] {
            let r = Record {
                phase,
                export_generation: 7,
                host_commit: u64::from(phase - 1),
                export_identity: Digest256::from_bytes([3; 32]),
            };
            assert_eq!(Record::decode(&r.encode()), Some(r));
            for off in [0, 8, 10, 12, 16, 24] {
                let mut b = r.encode();
                b[off] ^= 4;
                assert!(Record::decode(&b).is_none() || off == 16);
            }
        }
    }
}
