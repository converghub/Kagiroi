//! Independent input diagnostic window. DTOs and mailbox bytes never grant
//! DMA, IRQ, process, retirement, renderer or release authority.
extern crate alloc;
use abi::{endpoint_dma as d, pci_irq as q, proof::Digest256};
use core::sync::atomic::{AtomicU64, Ordering};
use sha2::{Digest, Sha256};

#[path = "input_target_frame.rs"]
mod frame;
pub use frame::{FrameCompletionV1, FrameSurfaceV1, FrameV1, GpuClosedV1};

#[path = "input_target_stopped.rs"]
mod stopped;
pub use stopped::{ExpectedStoppedMode, ValidatedStoppedRecordV1};

#[cfg(not(target_arch = "wasm32"))]
pub const BASE: usize = 0x0000_0003_7500_0000;
pub const READY: u32 = 1;
pub const OPEN: u32 = 2;
pub const ARMED: u32 = 3;
pub const INPUT: u32 = 4;
pub const STOPPED: u32 = 5;
pub const PARENT_CLOSED: u32 = 6;
pub const FAILED: u32 = 7;
pub const FRAME: u32 = 8;
pub const FINAL_SEQUENCE: u64 = 9;
pub const STOPPED_SEQUENCE: u64 = 8;
pub const ARMED_SEQUENCE: u64 = 4;
pub const INPUT_SEQUENCE: u64 = 5;
pub const FRAME_SEQUENCES: [u64; 3] = [3, 6, 7];
pub const RECORD_KINDS: [u32; 9] = [
    READY,
    OPEN,
    FRAME,
    ARMED,
    INPUT,
    FRAME,
    FRAME,
    STOPPED,
    PARENT_CLOSED,
];
pub const EVENT_ID: u32 = 0x0042_0010;
pub const MAX_PAYLOAD: usize = 3072;
pub const MAX_EVENTS: usize = 16;
const BODY: usize = 64;
pub const CONTROL_ACK_OFFSET: usize = 320;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub target_pid: u32,
    pub namespace: u32,
    pub export_generation: u64,
    pub nonce: u64,
    pub domain_epoch: u64,
    pub grant_generation: u64,
    pub export_identity: Digest256,
    pub pages_digest: Digest256,
    pub commit_digest: Digest256,
    pub address_root: u64,
    pub prior_host_commit: u64,
    pub prior_record_cursor: u64,
    pub prior_guest_ack_cursor: u64,
    /// Root-observed full3 GPU member; this expected identity grants no authority.
    pub expected_gpu: crate::input_bootstrap_export::CohortBindingV1,
}
impl Scope {
    pub const BYTES: usize = 208;
    fn common_valid(&self) -> bool {
        self.target_pid == crate::spawn_policy::DISPLAYOS_PID
            && self.namespace == crate::spawn_policy::display_bootstrap_pid_namespace_v1().raw()
            && self.export_generation != 0
            && self.nonce != 0
            && self.domain_epoch != 0
            && self.grant_generation != 0
            && self
                .expected_gpu
                .canonical_for(abi::iommu_bootinfo::PURPOSE_DISPLAY)
            && self.prior_host_commit == 3
            && self.prior_record_cursor != 0
            && self.prior_guest_ack_cursor != 0
            && !self.export_identity.is_zero()
            && !self.pages_digest.is_zero()
            && !self.commit_digest.is_zero()
    }
    pub fn valid(&self) -> bool {
        self.common_valid() && self.address_root != 0 && self.address_root % 4096 == 0
    }
    pub fn valid_challenge(&self) -> bool {
        self.common_valid() && self.address_root == 0
    }
    pub fn same_challenge(&self, challenge: &Self) -> bool {
        let mut value = *self;
        value.address_root = 0;
        value == *challenge && challenge.valid_challenge() && self.valid()
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 2);
        put16(&mut b, 2, Self::BYTES as u16);
        put32(&mut b, 4, self.target_pid);
        put32(&mut b, 8, self.namespace);
        for (o, v) in [
            (16, self.export_generation),
            (24, self.nonce),
            (32, self.domain_epoch),
            (40, self.grant_generation),
            (144, self.address_root),
            (152, self.prior_host_commit),
            (160, self.prior_record_cursor),
            (168, self.prior_guest_ack_cursor),
        ] {
            put64(&mut b, o, v);
        }
        b[48..80].copy_from_slice(&self.export_identity.0);
        b[80..112].copy_from_slice(&self.pages_digest.0);
        b[112..144].copy_from_slice(&self.commit_digest.0);
        b[176..208].copy_from_slice(&self.expected_gpu.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || get16(b, 0) != 2
            || get16(b, 2) != Self::BYTES as u16
            || b[12..16] != [0; 4]
        {
            return None;
        }
        let s = Self {
            target_pid: get32(b, 4),
            namespace: get32(b, 8),
            export_generation: get64(b, 16),
            nonce: get64(b, 24),
            domain_epoch: get64(b, 32),
            grant_generation: get64(b, 40),
            export_identity: Digest256::from_bytes(b[48..80].try_into().ok()?),
            pages_digest: Digest256::from_bytes(b[80..112].try_into().ok()?),
            commit_digest: Digest256::from_bytes(b[112..144].try_into().ok()?),
            address_root: get64(b, 144),
            prior_host_commit: get64(b, 152),
            prior_record_cursor: get64(b, 160),
            prior_guest_ack_cursor: get64(b, 168),
            expected_gpu: crate::input_bootstrap_export::CohortBindingV1::decode(&b[176..208])?,
        };
        (s.valid() || s.valid_challenge()).then_some(s)
    }
}
pub fn pages_digest(
    source_owner: u32,
    target_pid: u32,
    generation: u64,
    caps: &[abi::capability::CapToken],
) -> Option<Digest256> {
    if source_owner != crate::spawn_policy::ORCHESTRATOROS_PID
        || target_pid != crate::spawn_policy::DISPLAYOS_PID
        || generation == 0
        || caps.len() != 2
        || caps[0].res_id.checked_add(1) != Some(caps[1].res_id)
        || caps.iter().any(|c| {
            c.res_id >> 28 != 0
                || c.mac == 0
                || (c.rights != abi::syscall::UnmappedRamModeV1::SharedData.rights()
                    && c.rights != abi::capability::Rights::R.bits())
        })
    {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"kagiroi.input.target.pages.v1\0");
    h.update(source_owner.to_le_bytes());
    h.update(target_pid.to_le_bytes());
    h.update(generation.to_le_bytes());
    // Physical page-set identity under the separately retained allocation /
    // creation lifetime. Each role's actual token digest is checked by Grant;
    // signed reader/writer tokens intentionally have different MACs/rights.
    for c in caps {
        h.update(c.res_id.to_le_bytes());
    }
    Some(Digest256::from_bytes(h.finalize().into()))
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub dma: d::Observation,
    pub irq: q::LineObservation,
    pub queue_size: u16,
    pub used_baseline: u16,
    pub role: u32,
}
impl Device {
    fn valid(&self, s: &Scope) -> bool {
        let (d, q) = (&self.dma, &self.irq);
        d.valid()
            && d.phase == d::ENABLED
            && d.owner_pid == s.target_pid
            && d.namespace == s.namespace
            && d.domain_epoch == s.domain_epoch
            && d.address_root == s.address_root
            && q.valid()
            && q.operation == q::OBSERVE_LINE
            && matches!(q.phase, q::BOUND | q::MASKED)
            && q.owner_pid == s.target_pid
            && q.address_root == s.address_root
            && q.trigger == 4
            && d.irq_resource == (0x10000000 | q.intid)
            && d.irq_incarnation == q.resource_incarnation
            && d.irq_ring_generation == q.ring_generation
            && q.lost == 0
            && self.queue_size != 0
            && self.queue_size <= 256
            && self.queue_size.is_power_of_two()
            && self.used_baseline == 0
            && matches!(self.role, 1 | 2)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ready {
    pub scope: Scope,
    pub devices: [Device; 2],
    pub binding_digest: Digest256,
}
impl Ready {
    pub const BYTES: usize = 640;
    pub fn valid(&self) -> bool {
        !self.binding_digest.is_zero()
            && self.scope.valid()
            && self.devices.iter().all(|v| v.valid(&self.scope))
            && self.devices[0].role != self.devices[1].role
            && self.devices[0].dma.endpoint != self.devices[1].dma.endpoint
            && self.devices[0].dma.dma_resource != self.devices[1].dma.dma_resource
            && self.devices[0].dma.backend == self.devices[1].dma.backend
            && self.devices[0].dma.address_incarnation == self.devices[1].dma.address_incarnation
            && self.devices.iter().all(|device| {
                device.dma.binding_resource != self.scope.expected_gpu.binding_resource
            })
            && (self.devices[0].irq.intid != self.devices[1].irq.intid
                || same_irq(&self.devices[0].irq, &self.devices[1].irq))
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 1);
        put16(&mut b, 2, Self::BYTES as u16);
        put32(&mut b, 4, 2);
        b[8..216].copy_from_slice(&self.scope.encode());
        for (i, v) in self.devices.iter().enumerate() {
            let o = 216 + i * 192;
            b[o..o + 112].copy_from_slice(&v.dma.encode());
            encode_irq(&mut b[o + 112..o + 176], v.irq);
            put16(&mut b, o + 176, v.queue_size);
            put16(&mut b, o + 178, v.used_baseline);
            put32(&mut b, o + 180, v.role);
        }
        b[608..640].copy_from_slice(&self.binding_digest.0);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || get16(b, 0) != 1
            || get16(b, 2) != Self::BYTES as u16
            || get32(b, 4) != 2
            || b[600..608].iter().any(|v| *v != 0)
        {
            return None;
        }
        let mut devices = [Device::default(); 2];
        for (i, v) in devices.iter_mut().enumerate() {
            let o = 216 + i * 192;
            if b[o + 184..o + 192] != [0; 8] {
                return None;
            }
            *v = Device {
                dma: d::Observation::decode(&b[o..o + 112])?,
                irq: decode_irq(&b[o + 112..o + 176])?,
                queue_size: get16(b, o + 176),
                used_baseline: get16(b, o + 178),
                role: get32(b, o + 180),
            };
        }
        let r = Self {
            scope: Scope::decode(&b[8..216])?,
            devices,
            binding_digest: Digest256::from_bytes(b[608..640].try_into().ok()?),
        };
        r.valid().then_some(r)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    pub sequence: u32,
    pub slot: u32,
    pub irq_delivery: u64,
    pub used_index: u16,
    pub descriptor: u16,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
    pub endpoint: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub scope: Scope,
    pub ready_digest: Digest256,
    pub count: u32,
    pub events: [InputEvent; MAX_EVENTS],
    pub irqs: [q::LineObservation; 2],
}
impl Input {
    pub const BYTES: usize = 896;
    pub fn matches(&self, ready: &Ready, ready_digest: Digest256) -> bool {
        if !ready.valid()
            || self.scope != ready.scope
            || self.ready_digest != ready_digest
            || !(1..=MAX_EVENTS as u32).contains(&self.count)
        {
            return false;
        }
        let mut used = [0u16; 2];
        let mut delivered = [0u64; 2];
        for (i, e) in self.events[..self.count as usize].iter().enumerate() {
            let slot = e.slot as usize;
            if slot >= 2 || e.sequence != i as u32 + 1 {
                return false;
            }
            let device = ready.devices[slot];
            if e.endpoint != device.dma.endpoint
                || e.used_index != device.used_baseline.wrapping_add(used[slot])
                || e.descriptor >= device.queue_size
                || e.irq_delivery == 0
                || e.irq_delivery < delivered[slot]
                || !event_allowed(device.role, e)
            {
                return false;
            }
            used[slot] += 1;
            delivered[slot] = e.irq_delivery;
        }
        for i in 0..2 {
            let q = self.irqs[i];
            if !q.valid()
                || !matches!(q.operation, q::OBSERVE_LINE | q::REARM)
                || !same_irq(&q, &ready.devices[i].irq)
                || !matches!(q.phase, q::BOUND | q::MASKED)
                || q.lost != 0
                || q.delivered < delivered[i]
                || used[i] == 0
            {
                return false;
            }
        }
        self.events[self.count as usize..]
            .iter()
            .all(|e| *e == InputEvent::default())
    }
    pub fn program_complete(&self, ready: &Ready) -> bool {
        if !self.matches(ready, record_digest(1, READY, &ready.encode())) {
            return false;
        }
        let expected_key = [
            (1, 30, 1),
            (1, 30, 0),
            (0, 0, 0),
            (1, 48, 1),
            (1, 48, 0),
            (0, 0, 0),
        ];
        let expected_pointer = [(3, 0, 8192), (3, 1, 16384), (0, 0, 0)];
        let mut positions = [0usize; 2];
        for e in self.events.iter().take(self.count as usize) {
            let role = ready.devices[e.slot as usize].role;
            let (expected, index) = if role == 1 {
                (&expected_key[..], 0)
            } else {
                (&expected_pointer[..], 1)
            };
            if expected.get(positions[index]) != Some(&(e.kind, e.code, e.value)) {
                return false;
            }
            positions[index] += 1;
        }
        positions == [expected_key.len(), expected_pointer.len()]
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..208].copy_from_slice(&self.scope.encode());
        b[208..240].copy_from_slice(&self.ready_digest.0);
        put32(&mut b, 240, self.count);
        for (i, e) in self.events.iter().enumerate() {
            let o = 256 + i * 32;
            put32(&mut b, o, e.sequence);
            put32(&mut b, o + 4, e.slot);
            put64(&mut b, o + 8, e.irq_delivery);
            put16(&mut b, o + 16, e.used_index);
            put16(&mut b, o + 18, e.descriptor);
            put16(&mut b, o + 20, e.kind);
            put16(&mut b, o + 22, e.code);
            put32(&mut b, o + 24, e.value as u32);
            put32(&mut b, o + 28, e.endpoint);
        }
        for i in 0..2 {
            encode_irq(&mut b[768 + i * 64..832 + i * 64], self.irqs[i]);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[244..256].iter().any(|v| *v != 0) {
            return None;
        }
        let mut events = [InputEvent::default(); MAX_EVENTS];
        for (i, e) in events.iter_mut().enumerate() {
            let o = 256 + i * 32;
            *e = InputEvent {
                sequence: get32(b, o),
                slot: get32(b, o + 4),
                irq_delivery: get64(b, o + 8),
                used_index: get16(b, o + 16),
                descriptor: get16(b, o + 18),
                kind: get16(b, o + 20),
                code: get16(b, o + 22),
                value: get32(b, o + 24) as i32,
                endpoint: get32(b, o + 28),
            };
        }
        let value = Self {
            scope: Scope::decode(&b[..208])?,
            ready_digest: Digest256::from_bytes(b[208..240].try_into().ok()?),
            count: get32(b, 240),
            events,
            irqs: [decode_irq(&b[768..832])?, decode_irq(&b[832..896])?],
        };
        (value.count <= MAX_EVENTS as u32).then_some(value)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub sequence: u64,
    pub kind: u32,
    pub length: usize,
    pub digest: Digest256,
    pub payload: [u8; MAX_PAYLOAD],
}
impl Record {
    pub fn encode(&self) -> Option<alloc::vec::Vec<u8>> {
        if self.length > MAX_PAYLOAD
            || self.sequence == 0
            || self.digest != record_digest(self.sequence, self.kind, &self.payload[..self.length])
        {
            return None;
        }
        let mut bytes = alloc::vec::Vec::new();
        bytes.try_reserve_exact(48 + self.length).ok()?;
        bytes.resize(48 + self.length, 0);
        put64(&mut bytes, 0, self.sequence);
        put32(&mut bytes, 8, self.kind);
        put32(&mut bytes, 12, self.length as u32);
        bytes[16..48].copy_from_slice(&self.digest.0);
        bytes[48..].copy_from_slice(&self.payload[..self.length]);
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 48 {
            return None;
        }
        let length = get32(bytes, 12) as usize;
        if length > MAX_PAYLOAD || bytes.len() != 48 + length {
            return None;
        }
        let mut record = Self {
            sequence: get64(bytes, 0),
            kind: get32(bytes, 8),
            length,
            digest: Digest256::from_bytes(bytes[16..48].try_into().ok()?),
            payload: [0; MAX_PAYLOAD],
        };
        record.payload[..length].copy_from_slice(&bytes[48..]);
        (record.sequence != 0
            && (READY..=FRAME).contains(&record.kind)
            && record.digest
                == record_digest(record.sequence, record.kind, &record.payload[..length]))
        .then_some(record)
    }
}

/// Data-only invalidation. An unready producer may bind the challenge (root=0)
/// without claiming a successfully created/initialized target address space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PreparationFrontierV1 {
    Lifecycle = 1,
    EvidenceMapping = 2,
    Descriptor = 3,
    IrqGrant = 4,
    IrqBind = 5,
    DmaLease = 6,
    DmaRegistration = 7,
    DmaGate = 8,
    CpuMap = 9,
    DeviceFeatures = 10,
    QueueSetup = 11,
    QueueEnable = 12,
    ReadyObservation = 13,
    ReadyValidation = 14,
}
impl PreparationFrontierV1 {
    pub fn from_raw(value: u32) -> Option<Self> {
        Some(match value {
            1 => Self::Lifecycle,
            2 => Self::EvidenceMapping,
            3 => Self::Descriptor,
            4 => Self::IrqGrant,
            5 => Self::IrqBind,
            6 => Self::DmaLease,
            7 => Self::DmaRegistration,
            8 => Self::DmaGate,
            9 => Self::CpuMap,
            10 => Self::DeviceFeatures,
            11 => Self::QueueSetup,
            12 => Self::QueueEnable,
            13 => Self::ReadyObservation,
            14 => Self::ReadyValidation,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PreparationResultKindV1 {
    /// No numeric result reached this owner. The frontier alone does not say
    /// whether a local check or a lower translated operation failed.
    NoStatusObserved = 0,
    KernelStatus = 1,
    CanonicalLibosError = 2,
}
impl PreparationResultKindV1 {
    pub fn from_raw(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::NoStatusObserved,
            1 => Self::KernelStatus,
            2 => Self::CanonicalLibosError,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparationFailureV1 {
    pub frontier: PreparationFrontierV1,
    /// 0/1 are actual device slots; 2 denotes a pair/global operation.
    pub slot: u32,
    pub resource: u32,
    pub result_kind: PreparationResultKindV1,
    /// Exact raw result only for KernelStatus. CanonicalLibosError uses the
    /// closed Error projection 1=InvalidArgument, 2=PermissionDenied,
    /// 3=NotFound, 4=WouldBlock, 5=IOError; it never reconstructs raw errno.
    pub observed_status: i64,
}
impl PreparationFailureV1 {
    pub fn valid(&self) -> bool {
        self.slot <= 2
            && match self.result_kind {
                PreparationResultKindV1::NoStatusObserved => self.observed_status == 0,
                PreparationResultKindV1::KernelStatus => self.observed_status != 0,
                PreparationResultKindV1::CanonicalLibosError => {
                    (1..=5).contains(&self.observed_status)
                }
            }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub scope: Scope,
    pub code: u32,
    pub prior_sequence: u64,
    pub preparation: Option<PreparationFailureV1>,
}
impl Failure {
    pub const BYTES: usize = 256;
    pub fn valid(&self) -> bool {
        self.valid_for_max(FINAL_SEQUENCE)
    }
    pub fn valid_interaction(&self) -> bool {
        self.valid_for_max(crate::mac_graphics_interaction_transport::FINAL_SEQUENCE)
    }
    fn valid_for_max(&self, final_sequence: u64) -> bool {
        (self.scope.valid() || self.scope.valid_challenge())
            && self.prior_sequence <= final_sequence
            && match (self.code, self.preparation) {
                (1, None) => true,
                (2, Some(preparation)) => {
                    self.prior_sequence == 0 && self.scope.valid_challenge() && preparation.valid()
                }
                _ => false,
            }
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 3);
        put16(&mut b, 2, Self::BYTES as u16);
        put32(&mut b, 4, self.code);
        put64(&mut b, 8, self.prior_sequence);
        if let Some(preparation) = self.preparation {
            put32(&mut b, 16, preparation.frontier as u32);
            put32(&mut b, 20, preparation.slot);
            put32(&mut b, 24, preparation.resource);
            put32(&mut b, 28, preparation.result_kind as u32);
            b[32..40].copy_from_slice(&preparation.observed_status.to_le_bytes());
        }
        b[48..].copy_from_slice(&self.scope.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        Self::decode_for_max(b, FINAL_SEQUENCE)
    }
    pub fn decode_interaction(b: &[u8]) -> Option<Self> {
        Self::decode_for_max(b, crate::mac_graphics_interaction_transport::FINAL_SEQUENCE)
    }
    fn decode_for_max(b: &[u8], final_sequence: u64) -> Option<Self> {
        if b.len() != Self::BYTES
            || get16(b, 0) != 3
            || get16(b, 2) != Self::BYTES as u16
            || b[40..48] != [0; 8]
        {
            return None;
        }
        let code = get32(b, 4);
        let preparation = match code {
            1 if b[16..48] == [0; 32] => None,
            2 => Some(PreparationFailureV1 {
                frontier: PreparationFrontierV1::from_raw(get32(b, 16))?,
                slot: get32(b, 20),
                resource: get32(b, 24),
                result_kind: PreparationResultKindV1::from_raw(get32(b, 28))?,
                observed_status: i64::from_le_bytes(b[32..40].try_into().ok()?),
            }),
            _ => return None,
        };
        let value = Self {
            scope: Scope::decode(&b[48..])?,
            code,
            prior_sequence: get64(b, 8),
            preparation,
        };
        value.valid_for_max(final_sequence).then_some(value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stopped {
    pub scope: Scope,
    pub ready_digest: Digest256,
    pub input_digest: Digest256,
    pub dma: [d::Observation; 2],
    pub irqs: [q::LineObservation; 2],
    pub unmap_mask: u32,
    pub reset_mask: u32,
    pub quiesced_mask: u32,
    pub binding_digest: Digest256,
    pub gpu: GpuClosedV1,
}
impl Stopped {
    pub const BYTES: usize = 912;
    pub fn valid(&self) -> bool {
        self.gpu.valid(&self.scope) && self.input_dma_irq_close_valid()
    }
    pub fn matches(&self, ready: &Ready, ready_digest: Digest256, input_digest: Digest256) -> bool {
        self.valid() && self.input_dma_irq_close_matches(ready, ready_digest, input_digest)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..208].copy_from_slice(&self.scope.encode());
        b[208..240].copy_from_slice(&self.ready_digest.0);
        b[240..272].copy_from_slice(&self.input_digest.0);
        for i in 0..2 {
            b[272 + i * 112..384 + i * 112].copy_from_slice(&self.dma[i].encode());
            encode_irq(&mut b[496 + i * 64..560 + i * 64], self.irqs[i]);
        }
        put32(&mut b, 624, self.unmap_mask);
        put32(&mut b, 628, self.reset_mask);
        put32(&mut b, 632, self.quiesced_mask);
        b[640..672].copy_from_slice(&self.binding_digest.0);
        b[672..912].copy_from_slice(&self.gpu.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[636..640] != [0; 4] {
            return None;
        }
        Some(Self {
            scope: Scope::decode(&b[..208])?,
            ready_digest: Digest256::from_bytes(b[208..240].try_into().ok()?),
            input_digest: Digest256::from_bytes(b[240..272].try_into().ok()?),
            dma: [
                d::Observation::decode(&b[272..384])?,
                d::Observation::decode(&b[384..496])?,
            ],
            irqs: [decode_irq(&b[496..560])?, decode_irq(&b[560..624])?],
            unmap_mask: get32(b, 624),
            reset_mask: get32(b, 628),
            quiesced_mask: get32(b, 632),
            binding_digest: Digest256::from_bytes(b[640..672].try_into().ok()?),
            gpu: GpuClosedV1::decode(&b[672..912])?,
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParentClosed {
    pub scope: Scope,
    pub stopped_digest: Digest256,
    pub grant: abi::input_lifecycle::InputLifecycleGrantV1,
    pub baseline: abi::eventtx::EventTxObserveReplyV1,
    pub completion: abi::eventtx::EventTxObserveReplyV1,
}
impl ParentClosed {
    pub const BYTES: usize = 560;
    pub fn matches(&self, stopped: &Stopped, stopped_digest: Digest256) -> bool {
        let request = abi::eventtx::EventTxObserveRequestV1::new(self.grant.completion_read);
        stopped.valid()
            && self.scope == stopped.scope
            && self.stopped_digest == stopped_digest
            && self.grant.matches_target(
                self.scope.target_pid,
                self.scope.namespace,
                stopped.binding_digest,
            )
            && self.grant.grantor_pid == crate::spawn_policy::ORCHESTRATOROS_PID
            && self.baseline.canonical_for(&request)
            && self.completion.canonical_for(&request)
            && self.baseline.stats.owner_pid == self.grant.grantor_pid
            && self.completion.stats.owner_pid == self.grant.grantor_pid
            && self.baseline.stats.signals_total == 0
            && self.completion.stats.signals_total == 1
            && self.baseline.resource_incarnation == self.completion.resource_incarnation
            && self.baseline.publication_epoch == self.completion.publication_epoch
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..208].copy_from_slice(&self.scope.encode());
        b[208..240].copy_from_slice(&self.stopped_digest.0);
        b[240..328].copy_from_slice(&self.grant.encode());
        b[328..440].copy_from_slice(&self.baseline.encode());
        b[440..552].copy_from_slice(&self.completion.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[552..] != [0; 8] {
            return None;
        }
        Some(Self {
            scope: Scope::decode(&b[..208])?,
            stopped_digest: Digest256::from_bytes(b[208..240].try_into().ok()?),
            grant: abi::input_lifecycle::InputLifecycleGrantV1::parse(&b[240..328])?,
            baseline: decode_eventtx(&b[328..440])?,
            completion: decode_eventtx(&b[440..552])?,
        })
    }
}
pub fn record_digest(sequence: u64, kind: u32, payload: &[u8]) -> Digest256 {
    let mut h = Sha256::new();
    h.update(b"kagiroi.input.target.record.v2\0");
    h.update(sequence.to_le_bytes());
    h.update(kind.to_le_bytes());
    h.update((payload.len() as u32).to_le_bytes());
    h.update(payload);
    Digest256::from_bytes(h.finalize().into())
}
/// Caller owns this exact process-local mapping for the complete operation.
pub unsafe fn initialize_page(base: usize) -> bool {
    if base == 0 || base % 4096 != 0 {
        return false;
    }
    for i in 0..4096 {
        if unsafe { core::ptr::read_volatile((base + i) as *const u8) } != 0 {
            return false;
        }
    }
    true
}
/// Read-only data parsing; success is not an authenticated mapping lease.
pub unsafe fn read_record(base: usize, expected: u64) -> Result<Option<Record>, ()> {
    if base == 0 || base % 4096 != 0 || expected == 0 {
        return Err(());
    }
    let publication = unsafe { &*(base as *const AtomicU64) };
    let seq = publication.load(Ordering::Acquire);
    if seq == 0 || seq == expected - 1 {
        return Ok(None);
    }
    if seq != expected {
        return Err(());
    }
    let kind = unsafe { core::ptr::read_volatile((base + 8) as *const u32) };
    let length = unsafe { core::ptr::read_volatile((base + 12) as *const u32) } as usize;
    if !(READY..=FRAME).contains(&kind) || length > MAX_PAYLOAD {
        return Err(());
    }
    let mut r = Record {
        sequence: seq,
        kind,
        length,
        digest: Digest256::zero(),
        payload: [0; MAX_PAYLOAD],
    };
    for i in 0..32 {
        r.digest.0[i] = unsafe { core::ptr::read_volatile((base + 16 + i) as *const u8) };
    }
    for i in 0..length {
        r.payload[i] = unsafe { core::ptr::read_volatile((base + BODY + i) as *const u8) };
    }
    if publication.load(Ordering::Acquire) != seq
        || r.digest != record_digest(seq, kind, &r.payload[..length])
    {
        return Err(());
    }
    Ok(Some(r))
}
/// Only the retained producer calls this after its exact preceding CONTROL_ACK_OFFSET.
pub unsafe fn publish_record(
    base: usize,
    sequence: u64,
    kind: u32,
    payload: &[u8],
    previous: Option<(u64, Digest256)>,
) -> Result<Digest256, ()> {
    if base == 0
        || base % 4096 != 0
        || sequence == 0
        || payload.len() > MAX_PAYLOAD
        || !(READY..=FRAME).contains(&kind)
    {
        return Err(());
    }
    let publication = unsafe { &*(base as *const AtomicU64) };
    let old = publication.load(Ordering::Acquire);
    if previous.map(|v| v.0) != sequence.checked_sub(1).filter(|v| *v != 0) || old != sequence - 1 {
        return Err(());
    }
    if let Some((old_seq, digest)) = previous {
        let prior = unsafe { read_record(base, old_seq) }?.ok_or(())?;
        if prior.digest != digest {
            return Err(());
        }
    }
    let digest = record_digest(sequence, kind, payload);
    unsafe {
        core::ptr::write_volatile((base + 8) as *mut u32, kind);
        core::ptr::write_volatile((base + 12) as *mut u32, payload.len() as u32);
    }
    for (i, v) in digest.0.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + 16 + i) as *mut u8, *v);
        }
    }
    for (i, v) in payload.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + BODY + i) as *mut u8, *v);
        }
    }
    publication.store(sequence, Ordering::Release);
    Ok(digest)
}
/// The data-page writer records real consumption of the exact control CONTROL_ACK_OFFSET.
/// This independent monotonic cursor is never reset or written by the reader.
pub unsafe fn mark_ack_consumed(base: usize, sequence: u64, digest: Digest256) -> Result<(), ()> {
    if base == 0 || base % 4096 != 0 || sequence == 0 || sequence > FINAL_SEQUENCE + 1 {
        return Err(());
    }
    let record = unsafe { read_record(base, sequence) }?.ok_or(())?;
    if record.digest != digest {
        return Err(());
    }
    let cursor = unsafe { &*((base + 48) as *const AtomicU64) };
    if cursor.load(Ordering::Acquire).checked_add(1) != Some(sequence) {
        return Err(());
    }
    cursor.store(sequence, Ordering::Release);
    Ok(())
}
pub unsafe fn read_ack_consumed(base: usize, expected: u64) -> Result<bool, ()> {
    if base == 0 || base % 4096 != 0 || expected == 0 || expected > FINAL_SEQUENCE + 1 {
        return Err(());
    }
    let cursor = unsafe { &*((base + 48) as *const AtomicU64) }.load(Ordering::Acquire);
    if cursor > expected {
        return Err(());
    }
    Ok(cursor == expected)
}
pub unsafe fn publish_challenge(base: usize, scope: Scope) -> Result<(), ()> {
    if !scope.valid_challenge() || !unsafe { initialize_page(base) } {
        return Err(());
    }
    let b = scope.encode();
    for (i, v) in b.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + BODY + i) as *mut u8, *v);
        }
    }
    unsafe {
        (&*(base as *const AtomicU64)).store(1, Ordering::Release);
    }
    Ok(())
}
pub unsafe fn read_challenge(base: usize) -> Result<Option<Scope>, ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let state = unsafe { (&*(base as *const AtomicU64)).load(Ordering::Acquire) };
    if state == 0 {
        return Ok(None);
    }
    if state != 1 {
        return Err(());
    }
    let mut b = [0; Scope::BYTES];
    for (i, v) in b.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + BODY + i) as *const u8) };
    }
    Scope::decode(&b)
        .filter(Scope::valid_challenge)
        .map(Some)
        .ok_or(())
}
pub unsafe fn read_ack(base: usize, expected: u64) -> Result<Option<(u64, Digest256)>, ()> {
    if base == 0 || base % 4096 != 0 || expected == 0 {
        return Err(());
    }
    let a = unsafe { &*((base + CONTROL_ACK_OFFSET) as *const AtomicU64) };
    let seq = a.load(Ordering::Acquire);
    if seq == 0 || seq == expected - 1 {
        return Ok(None);
    }
    if seq != expected {
        return Err(());
    }
    let mut d = [0; 32];
    for (i, v) in d.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + CONTROL_ACK_OFFSET + 8 + i) as *const u8) };
    }
    if a.load(Ordering::Acquire) != seq {
        return Err(());
    }
    Ok(Some((seq, Digest256::from_bytes(d))))
}
pub unsafe fn publish_ack(base: usize, record: &Record) -> Result<(), ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let a = unsafe { &*((base + CONTROL_ACK_OFFSET) as *const AtomicU64) };
    if a.load(Ordering::Acquire).checked_add(1) != Some(record.sequence) {
        return Err(());
    }
    for (i, v) in record.digest.0.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + CONTROL_ACK_OFFSET + 8 + i) as *mut u8, *v);
        }
    }
    a.store(record.sequence, Ordering::Release);
    Ok(())
}

fn event_allowed(role: u32, e: &InputEvent) -> bool {
    match (role, e.kind, e.code, e.value) {
        (_, 0, 0, 0) => (1..=2).contains(&role),
        (1, 1, 30 | 48, 0 | 1) => true,
        (2, 3, 0, 8192) | (2, 3, 1, 16384) => true,
        _ => false,
    }
}
fn same_irq(a: &q::LineObservation, b: &q::LineObservation) -> bool {
    a.owner_pid == b.owner_pid
        && a.intid == b.intid
        && a.trigger == b.trigger
        && a.resource_incarnation == b.resource_incarnation
        && a.address_root == b.address_root
        && a.ring_generation == b.ring_generation
}
fn encode_irq(b: &mut [u8], v: q::LineObservation) {
    put16(b, 0, v.version);
    put16(b, 2, v.size);
    for (o, n) in [
        (4, v.operation),
        (8, v.phase),
        (12, v.owner_pid),
        (16, v.intid),
        (20, v.trigger),
    ] {
        put32(b, o, n);
    }
    for (o, n) in [
        (24, v.resource_incarnation),
        (32, v.address_root),
        (40, v.ring_generation),
        (48, v.delivered),
        (56, v.lost),
    ] {
        put64(b, o, n);
    }
}
fn decode_irq(b: &[u8]) -> Option<q::LineObservation> {
    if b.len() != 64 {
        return None;
    }
    let v = q::LineObservation {
        version: get16(b, 0),
        size: get16(b, 2),
        operation: get32(b, 4),
        phase: get32(b, 8),
        owner_pid: get32(b, 12),
        intid: get32(b, 16),
        trigger: get32(b, 20),
        resource_incarnation: get64(b, 24),
        address_root: get64(b, 32),
        ring_generation: get64(b, 40),
        delivered: get64(b, 48),
        lost: get64(b, 56),
    };
    v.valid().then_some(v)
}
fn decode_eventtx(b: &[u8]) -> Option<abi::eventtx::EventTxObserveReplyV1> {
    let v = decode_eventtx_fields(b)?;
    v.canonical_for(&abi::eventtx::EventTxObserveRequestV1::new(v.capability))
        .then_some(v)
}
/// Field layout of `EventTxObserveReplyV1::encode` without the canonical
/// check, for diagnostics that keep a reply the child refused.
pub fn decode_eventtx_fields(b: &[u8]) -> Option<abi::eventtx::EventTxObserveReplyV1> {
    if b.len() != 112 || b[84..88] != [0; 4] {
        return None;
    }
    Some(abi::eventtx::EventTxObserveReplyV1 {
        version: get16(b, 0),
        size: get16(b, 2),
        flags: get32(b, 4),
        capability: abi::capability::CapToken {
            res_id: get32(b, 8),
            rights: get32(b, 12),
            mac: get64(b, 16),
        },
        resource_incarnation: get64(b, 24),
        publication_epoch: get64(b, 32),
        stats: abi::eventtx::EventTxStatsV1 {
            version: get32(b, 40),
            flags: get32(b, 44),
            event_id: get32(b, 48),
            owner_pid: get32(b, 52),
            target_pid: get32(b, 56),
            rate: get32(b, 60),
            burst: get32(b, 64),
            tokens: get32(b, 68),
            pending: get32(b, 72),
            active_events: get32(b, 76),
            reserved0: get32(b, 80),
            signals_total: get64(b, 88),
            signals_suppressed: get64(b, 96),
            signals_coalesced: get64(b, 104),
        },
    })
}
fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn get16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn get32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn get64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            target_pid: 2,
            namespace: crate::spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
            export_generation: 1,
            nonce: 1,
            domain_epoch: 1,
            grant_generation: 1,
            export_identity: Digest256::from_bytes([1; 32]),
            pages_digest: Digest256::from_bytes([2; 32]),
            commit_digest: Digest256::from_bytes([3; 32]),
            address_root: 4096,
            prior_host_commit: 3,
            prior_record_cursor: 456,
            prior_guest_ack_cursor: 288,
            expected_gpu: crate::input_bootstrap_export::CohortBindingV1 {
                binding_resource: 0xf0000023,
                endpoint: 40,
                binding_generation: 1,
                hardware_domain: 3,
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
                domain_generation: 1,
            },
        }
    }
    fn ready() -> Ready {
        Ready {
            scope: scope(),
            binding_digest: Digest256::from_bytes([4; 32]),
            devices: core::array::from_fn(|i| {
                let irq = q::LineObservation {
                    version: 1,
                    size: 64,
                    operation: q::OBSERVE_LINE,
                    phase: q::BOUND,
                    owner_pid: 2,
                    intid: 48 + i as u32,
                    trigger: 4,
                    resource_incarnation: 5 + i as u64,
                    address_root: 4096,
                    ring_generation: 2,
                    delivered: 0,
                    lost: 0,
                };
                Device {
                    dma: d::Observation {
                        phase: d::ENABLED,
                        owner_pid: 2,
                        dma_resource: 0x40000001 + i as u32,
                        mapping_generation: 10 + i as u64,
                        binding_resource: 0xf0000002 + i as u32 * 2,
                        endpoint_resource: 0xf0000003 + i as u32 * 2,
                        binding_incarnation: 20 + i as u64,
                        endpoint_incarnation: 30 + i as u64,
                        domain_epoch: 1,
                        backend: 1,
                        address_root: 4096,
                        address_incarnation: 2,
                        endpoint: 24 + i as u32 * 8,
                        namespace: crate::spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
                        irq_resource: 0x10000000 | irq.intid,
                        irq_incarnation: irq.resource_incarnation,
                        irq_ring_generation: irq.ring_generation,
                    },
                    irq,
                    queue_size: 64,
                    used_baseline: 0,
                    role: i as u32 + 1,
                }
            }),
        }
    }
    fn input(r: &Ready) -> Input {
        let mut v = Input {
            scope: r.scope,
            ready_digest: record_digest(1, READY, &r.encode()),
            count: 9,
            events: [InputEvent::default(); MAX_EVENTS],
            irqs: r.devices.map(|d| d.irq),
        };
        let mut used = [0; 2];
        for (i, (slot, kind, code, value)) in [
            (0, 1, 30, 1),
            (0, 1, 30, 0),
            (0, 0, 0, 0),
            (1, 3, 0, 8192),
            (1, 3, 1, 16384),
            (1, 0, 0, 0),
            (0, 1, 48, 1),
            (0, 1, 48, 0),
            (0, 0, 0, 0),
        ]
        .into_iter()
        .enumerate()
        {
            v.events[i] = InputEvent {
                sequence: i as u32 + 1,
                slot,
                irq_delivery: 1,
                used_index: used[slot as usize],
                descriptor: i as u16,
                kind,
                code,
                value,
                endpoint: r.devices[slot as usize].dma.endpoint,
            };
            used[slot as usize] += 1;
        }
        for q in &mut v.irqs {
            q.delivered = 1;
        }
        v
    }
    #[test]
    fn canonical_display_namespace_rejects_root_foreign_and_mismatched_dma() {
        let r = ready();
        assert_eq!(r.scope.namespace, 2);
        assert!(r.valid());
        for namespace in [0, 5, u32::MAX] {
            let mut foreign = r;
            foreign.scope.namespace = namespace;
            for device in &mut foreign.devices {
                device.dma.namespace = namespace;
            }
            assert!(!foreign.scope.valid());
            assert!(Scope::decode(&foreign.scope.encode()).is_none());
            assert!(Ready::decode(&foreign.encode()).is_none());
            let mut challenge = foreign.scope;
            challenge.address_root = 0;
            assert!(!challenge.valid_challenge());
            assert!(Scope::decode(&challenge.encode()).is_none());
            let failure = Failure {
                scope: challenge,
                code: 1,
                prior_sequence: 0,
                preparation: None,
            };
            assert!(Failure::decode(&failure.encode()).is_none());

            let mut mismatch = r;
            mismatch.devices[1].dma.namespace = namespace;
            assert!(!mismatch.valid());
            assert!(Ready::decode(&mismatch.encode()).is_none());
        }
    }
    #[test]
    fn ready_requires_exact_enabled_pair_irq_scope_and_roles() {
        let r = ready();
        assert!(r.valid());
        assert_eq!(Ready::decode(&r.encode()), Some(r));
        for qsz in [64, 256] {
            let mut valid = r;
            valid.devices[0].queue_size = qsz;
            assert!(valid.valid());
        }
        for qsz in [0, 63, 257, 512] {
            let mut bad = r;
            bad.devices[0].queue_size = qsz;
            assert!(!bad.valid());
        }
        for field in 0..8 {
            let mut bad = r;
            match field {
                0 => bad.devices[1].dma.phase = d::DISABLED,
                1 => bad.devices[1].irq.address_root = 8192,
                2 => bad.devices[0].dma.irq_ring_generation += 2,
                3 => bad.devices[0].irq.lost = 1,
                4 => bad.devices[1].role = 1,
                5 => bad.devices[1].dma.domain_epoch += 1,
                6 => bad.devices[1].dma.endpoint = bad.devices[0].dma.endpoint,
                _ => bad.scope.prior_host_commit = 2,
            };
            assert!(!bad.valid());
            assert!(Ready::decode(&bad.encode()).is_none());
        }
        let mut bytes = r.encode();
        bytes[600] = 1;
        assert!(Ready::decode(&bytes).is_none());
    }
    #[test]
    fn raw_input_binds_every_descriptor_used_cursor_irq_and_exact_program() {
        let r = ready();
        let input = input(&r);
        assert_eq!(Input::decode(&input.encode()), Some(input));
        assert!(input.matches(&r, input.ready_digest));
        assert!(input.program_complete(&r));
        for field in 0..9 {
            let mut bad = input;
            match field {
                0 => bad.events[1].sequence = 1,
                1 => bad.events[1].used_index = 0,
                2 => bad.events[1].descriptor = 256,
                3 => bad.events[2].endpoint += 1,
                4 => bad.events[3].irq_delivery = 0,
                5 => bad.irqs[0].ring_generation += 2,
                6 => bad.irqs[1].lost = 1,
                7 => bad.events[10].sequence = 11,
                _ => bad.ready_digest = Digest256::from_bytes([9; 32]),
            };
            assert!(!bad.matches(&r, input.ready_digest));
        }
        let mut wrong = input;
        wrong.events[3].value += 1;
        assert!(!wrong.program_complete(&r));
        let mut wrong = input;
        wrong.events[7].value = 1;
        assert!(!wrong.program_complete(&r));
        for (kind, code, value, slot) in [
            (0, 3, 0, 0),
            (0, 0, 1, 0),
            (4, 4, 30, 0),
            (1, 272, 1, 1),
            (3, 2, 1, 1),
        ] {
            let mut wrong = input;
            wrong.events[2].kind = kind;
            wrong.events[2].code = code;
            wrong.events[2].value = value;
            wrong.events[2].slot = slot;
            wrong.events[2].endpoint = r.devices[slot as usize].dma.endpoint;
            assert!(!wrong.matches(&r, input.ready_digest));
            assert!(!wrong.program_complete(&r));
        }
    }
    fn frame(ordinal: u32, r: &Ready, prior: Option<&FrameV1>) -> FrameV1 {
        let input = input(r);
        let irq = q::LineObservation {
            intid: 50,
            resource_incarnation: 7,
            ..r.devices[0].irq
        };
        let mut dma = d::Observation {
            dma_resource: 0x40000003,
            binding_resource: r.scope.expected_gpu.binding_resource,
            binding_incarnation: r.scope.expected_gpu.binding_generation,
            endpoint_resource: 0xf0000031,
            endpoint: r.scope.expected_gpu.endpoint,
            irq_resource: 0x10000000 | irq.intid,
            irq_incarnation: irq.resource_incarnation,
            ..r.devices[0].dma
        };
        dma.phase = d::ENABLED;
        let completion = |command, fence_id, used_idx| FrameCompletionV1 {
            lifecycle_generation: 1,
            command,
            response_type: 0x1100,
            fence_id,
            avail_idx: used_idx,
            expected_used_idx: used_idx,
            used_idx,
            head_id: 0,
            used_length: 24,
            response_flags: 1,
        };
        FrameV1 {
            scope: r.scope,
            ordinal,
            frame_id: ordinal as u64,
            lifecycle_generation: 1,
            framebuffer_pfn: 4096,
            arena_pages: 393,
            width: 800,
            height: 500,
            stride_bytes: 3200,
            resource_width: 800,
            resource_id: 1,
            scanout_id: 0,
            actual_hardware_domain: r.scope.expected_gpu.hardware_domain,
            ready_digest: input.ready_digest,
            input_digest: if ordinal == 1 {
                Digest256::zero()
            } else {
                record_digest(INPUT_SEQUENCE, INPUT, &input.encode())
            },
            previous_frame_digest: prior
                .map(|p| record_digest(FRAME_SEQUENCES[p.ordinal as usize - 1], FRAME, &p.encode()))
                .unwrap_or_default(),
            rgb_digest: Digest256([ordinal as u8; 32]),
            surfaces: core::array::from_fn(|i| FrameSurfaceV1 {
                window_id: i as u64 + 1,
                x: 20 + i as u32 * 200 + if ordinal == 3 { 32 } else { 0 },
                y: 40,
                width: 160,
                height: 120,
                source_rgb_digest: Digest256([if ordinal == 1 { 10 } else { 20 }; 32]),
            }),
            transfer: completion(0x105, ordinal as u64 * 2, ordinal as u16 * 2),
            flush: completion(0x104, ordinal as u64 * 2 + 1, ordinal as u16 * 2 + 1),
            dma,
            irq,
        }
    }
    #[test]
    fn frame_chain_requires_actual_scope_normal_completion_changed_pixels_and_same_arena() {
        let ready = ready();
        let input = input(&ready);
        let rd = input.ready_digest;
        let baseline = frame(1, &ready, None);
        assert!(baseline.matches(&ready, rd, None, None));
        assert_eq!(FrameV1::decode(&baseline.encode()), Some(baseline));
        for bad in [
            FrameV1 {
                dma: d::Observation {
                    backend: 2,
                    ..baseline.dma
                },
                ..baseline
            },
            FrameV1 {
                dma: d::Observation {
                    address_incarnation: 99,
                    ..baseline.dma
                },
                ..baseline
            },
            FrameV1 {
                scope: Scope {
                    expected_gpu: crate::input_bootstrap_export::CohortBindingV1 {
                        binding_generation: 99,
                        ..ready.scope.expected_gpu
                    },
                    ..ready.scope
                },
                ..baseline
            },
        ] {
            assert!(!bad.matches(&ready, rd, None, None));
        }
        let second = frame(2, &ready, Some(&baseline));
        let bd = record_digest(3, FRAME, &baseline.encode());
        let id = record_digest(INPUT_SEQUENCE, INPUT, &input.encode());
        assert!(second.matches(&ready, rd, Some((&input, id)), Some((&baseline, bd))));
        let third = frame(3, &ready, Some(&second));
        let sd = record_digest(6, FRAME, &second.encode());
        assert!(third.matches(&ready, rd, Some((&input, id)), Some((&second, sd))));
        for bad in [
            FrameV1 {
                rgb_digest: second.rgb_digest,
                ..third
            },
            FrameV1 {
                framebuffer_pfn: third.framebuffer_pfn + 1,
                ..third
            },
            FrameV1 {
                stride_bytes: 3204,
                resource_width: 801,
                arena_pages: 394,
                ..third
            },
            FrameV1 {
                flush: FrameCompletionV1 {
                    fence_id: third.transfer.fence_id,
                    ..third.flush
                },
                ..third
            },
            FrameV1 {
                dma: d::Observation {
                    phase: d::DISABLED,
                    ..third.dma
                },
                ..third
            },
            FrameV1 {
                previous_frame_digest: bd,
                ..third
            },
        ] {
            assert!(!bad.matches(&ready, rd, Some((&input, id)), Some((&second, sd))));
        }
        let closed = GpuClosedV1 {
            lifecycle_generation: 1,
            completed_frames: 3,
            close_steps: 127,
            unregister_count: 1,
            cpu_unmapped: 1,
            last_frame_digest: record_digest(7, FRAME, &third.encode()),
            dma: d::Observation {
                phase: d::DISABLED,
                ..third.dma
            },
            irq: q::LineObservation {
                operation: q::RETIRE_LINE,
                phase: q::RETIRED,
                ..third.irq
            },
        };
        assert!(closed.matches(&third, closed.last_frame_digest));
        assert_eq!(GpuClosedV1::decode(&closed.encode()), Some(closed));
        for bad in [
            GpuClosedV1 {
                completed_frames: 2,
                ..closed
            },
            GpuClosedV1 {
                close_steps: 63,
                ..closed
            },
            GpuClosedV1 {
                lifecycle_generation: 2,
                ..closed
            },
            GpuClosedV1 {
                unregister_count: 2,
                ..closed
            },
            GpuClosedV1 {
                dma: third.dma,
                ..closed
            },
        ] {
            assert!(!bad.matches(&third, closed.last_frame_digest));
        }
    }
    #[test]
    fn scope_v2_rejects_old_wire_and_ack_does_not_overlap_gpu_expectation() {
        let scope = scope();
        assert_eq!(Scope::decode(&scope.encode()), Some(scope));
        assert!(Scope::decode(&scope.encode()[..176]).is_none());
        let mut old = scope.encode();
        put16(&mut old, 0, 1);
        assert!(Scope::decode(&old).is_none());
        assert!(BODY + Scope::BYTES <= CONTROL_ACK_OFFSET);
        let mut page = std::boxed::Box::new(Page([0; 4096]));
        let base = page.0.as_mut_ptr() as usize;
        let mut challenge = scope;
        challenge.address_root = 0;
        unsafe {
            publish_challenge(base, challenge).unwrap();
            let payload = scope.encode();
            let r = Record {
                sequence: 1,
                kind: OPEN,
                length: payload.len(),
                digest: record_digest(1, OPEN, &payload),
                payload: {
                    let mut p = [0; MAX_PAYLOAD];
                    p[..payload.len()].copy_from_slice(&payload);
                    p
                },
            };
            publish_ack(base, &r).unwrap();
            assert_eq!(read_challenge(base).unwrap(), Some(challenge));
        }
    }
    #[repr(align(4096))]
    struct Page([u8; 4096]);
    #[test]
    fn mailbox_keeps_old_publication_pending_and_rejects_digest_gap_and_ack_replay() {
        let mut data = std::boxed::Box::new(Page([0; 4096]));
        let mut control = std::boxed::Box::new(Page([0; 4096]));
        let base = data.0.as_mut_ptr() as usize;
        let peer = control.0.as_mut_ptr() as usize;
        unsafe {
            assert!(initialize_page(base));
            let digest = publish_record(base, 1, READY, &ready().encode(), None).unwrap();
            assert!(read_record(base, 2).unwrap().is_none());
            let record = read_record(base, 1).unwrap().unwrap();
            assert_eq!(record.digest, digest);
            publish_ack(peer, &record).unwrap();
            assert_eq!(read_ack(peer, 1).unwrap(), Some((1, digest)));
            assert!(publish_ack(peer, &record).is_err());
            core::ptr::write_volatile((peer + CONTROL_ACK_OFFSET + 8) as *mut u8, 99);
            assert!(read_ack(peer, 2).unwrap().is_none());
            assert!(publish_record(base, 3, OPEN, b"gap", Some((1, digest))).is_err());
            assert!(publish_record(base, 2, OPEN, b"wrong", Some((1, Digest256::zero()))).is_err());
            publish_record(base, 2, OPEN, &scope().encode(), Some((1, digest))).unwrap();
            assert!(read_record(base, 1).is_err());
            core::ptr::write_volatile((base + BODY) as *mut u8, 3);
            assert!(read_record(base, 2).is_err());
        }
    }
    #[test]
    fn challenge_is_immutable_and_has_no_ambient_root_authority() {
        let mut p = std::boxed::Box::new(Page([0; 4096]));
        let base = p.0.as_mut_ptr() as usize;
        let mut challenge = scope();
        challenge.address_root = 0;
        assert!(challenge.valid_challenge());
        assert!(!challenge.valid());
        assert!(scope().same_challenge(&challenge));
        unsafe {
            publish_challenge(base, challenge).unwrap();
            assert_eq!(read_challenge(base).unwrap(), Some(challenge));
            assert!(publish_challenge(base, challenge).is_err());
        }
        let mut wrong = scope();
        wrong.export_identity = Digest256::from_bytes([8; 32]);
        assert!(!wrong.same_challenge(&challenge));
    }
    #[test]
    fn target_ack_consumption_is_separate_monotonic_and_digest_exact() {
        let mut data = std::boxed::Box::new(Page([0; 4096]));
        let base = data.0.as_mut_ptr() as usize;
        unsafe {
            let first = publish_record(base, 1, READY, &ready().encode(), None).unwrap();
            assert!(!read_ack_consumed(base, 1).unwrap());
            assert!(mark_ack_consumed(base, 1, Digest256::zero()).is_err());
            mark_ack_consumed(base, 1, first).unwrap();
            assert!(read_ack_consumed(base, 1).unwrap());
            assert!(mark_ack_consumed(base, 1, first).is_err());
            let second =
                publish_record(base, 2, OPEN, &scope().encode(), Some((1, first))).unwrap();
            assert!(!read_ack_consumed(base, 2).unwrap());
            mark_ack_consumed(base, 2, second).unwrap();
            assert!(read_ack_consumed(base, 1).is_err());
        }
        let mut challenge = scope();
        challenge.address_root = 0;
        let failure = Failure {
            scope: challenge,
            code: 1,
            prior_sequence: 0,
            preparation: None,
        };
        assert_eq!(Failure::decode(&failure.encode()), Some(failure));
        let mut wrong = failure;
        wrong.code = 0;
        assert!(!wrong.valid());
    }

    #[test]
    fn preparation_failure_v3_preserves_observed_kind_and_rejects_old_unknown_or_invalid_wire() {
        let mut challenge = scope();
        challenge.address_root = 0;
        let preparation = PreparationFailureV1 {
            frontier: PreparationFrontierV1::DmaRegistration,
            slot: 1,
            resource: 0x40000002,
            result_kind: PreparationResultKindV1::CanonicalLibosError,
            observed_status: 5,
        };
        let failure = Failure {
            scope: challenge,
            code: 2,
            prior_sequence: 0,
            preparation: Some(preparation),
        };
        assert!(failure.valid());
        assert_eq!(Failure::decode(&failure.encode()), Some(failure));
        for frontier in 1..=14 {
            let mut value = failure;
            value.preparation.as_mut().unwrap().frontier =
                PreparationFrontierV1::from_raw(frontier).unwrap();
            assert_eq!(Failure::decode(&value.encode()), Some(value));
        }
        let bytes = failure.encode();
        assert!(Failure::decode(&bytes[..bytes.len() - 1]).is_none());
        let mut legacy = [0; 192];
        put16(&mut legacy, 0, 1);
        put16(&mut legacy, 2, 192);
        put32(&mut legacy, 4, 1);
        legacy[16..].copy_from_slice(&challenge.encode()[..176]);
        assert!(Failure::decode(&legacy).is_none());
        let mutations: [fn(&mut [u8; Failure::BYTES]); 7] = [
            |b: &mut [u8; Failure::BYTES]| put32(b, 16, 0),
            |b: &mut [u8; Failure::BYTES]| put32(b, 16, 15),
            |b: &mut [u8; Failure::BYTES]| put32(b, 20, 3),
            |b: &mut [u8; Failure::BYTES]| put32(b, 28, 3),
            |b: &mut [u8; Failure::BYTES]| b[40] = 1,
            |b: &mut [u8; Failure::BYTES]| put64(b, 8, 1),
            |b: &mut [u8; Failure::BYTES]| put32(b, 4, 1),
        ];
        for mutate in mutations {
            let mut wrong = bytes;
            mutate(&mut wrong);
            assert!(Failure::decode(&wrong).is_none());
        }
        let mut wrong = failure;
        wrong.scope.address_root = 4096;
        assert!(!wrong.valid());
        let mut raw = failure;
        raw.preparation.as_mut().unwrap().result_kind = PreparationResultKindV1::KernelStatus;
        raw.preparation.as_mut().unwrap().observed_status = -16;
        assert_eq!(Failure::decode(&raw.encode()), Some(raw));
        raw.preparation.as_mut().unwrap().observed_status = 0;
        assert!(Failure::decode(&raw.encode()).is_none());
    }
}
