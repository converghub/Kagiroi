//! Typed endpoint-to-address-space projection. BAR/VA/generation operands are
//! selectors only. Mutation returns status, self QUERY returns no new token.
use crate::capability::CapToken;
pub const VERSION: u16 = 1;
pub const PROJECT: usize = 1;
pub const UNPROJECT: usize = 2;
/// Exact writer admission observed active readers and rolled back before this
/// UNPROJECT's mapping mutation. The gate generation may have advanced. This
/// status is not an errno, successful retirement, or authorization to replay
/// any other failure. PROJECT and QUERY never accept it.
pub const UNPROJECT_DEFERRED_READERS_ACTIVE: isize = 0x4d4d_0001;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnprojectOutcome {
    Complete,
    DeferredReadersActive,
    Unknown(isize),
}
pub const fn unproject_outcome(status: isize) -> UnprojectOutcome {
    match status {
        0 => UnprojectOutcome::Complete,
        UNPROJECT_DEFERRED_READERS_ACTIVE => UnprojectOutcome::DeferredReadersActive,
        status => UnprojectOutcome::Unknown(status),
    }
}

#[cfg(test)]
#[test]
fn unproject_only_exact_nonerrno_reader_status_is_deferred() {
    assert!(UNPROJECT_DEFERRED_READERS_ACTIVE > 4095);
    assert_eq!(unproject_outcome(0), UnprojectOutcome::Complete);
    assert_eq!(
        unproject_outcome(UNPROJECT_DEFERRED_READERS_ACTIVE),
        UnprojectOutcome::DeferredReadersActive
    );
    for status in [
        -crate::errno::EBUSY,
        -crate::errno::EIO,
        1,
        isize::MIN,
        isize::MAX,
        UNPROJECT_DEFERRED_READERS_ACTIVE + 1,
    ] {
        assert_eq!(unproject_outcome(status), UnprojectOutcome::Unknown(status));
    }
}
pub const QUERY_SELF: usize = 3;
/// Exact parent observation; all three capabilities require Kernel authentication.
pub const QUERY_TARGET: usize = 4;
/// Read-only exact selector in the current caller's own retained projections.
pub const QUERY_SELF_WINDOW: usize = 5;

pub fn canonical_self_window_selector(virtual_start: u64) -> bool {
    virtual_start != 0 && virtual_start % 4096 == 0 && canonical_virtual_range(virtual_start, 4096)
}
pub const MAX_PAGES: usize = 16;
pub const DEVICE_NX_FLAGS: u32 = 3;

/// Current AArch64 MMIO leaf geometry: canonical, untagged L0=0/L1=12-13.
/// Shape only; the Kernel still requires exact target/range/PTE authority.
pub fn canonical_virtual_range(start: u64, len: u64) -> bool {
    let Some(last) = len.checked_sub(1).and_then(|n| start.checked_add(n)) else {
        return false;
    };
    [start, last]
        .into_iter()
        .all(|va| va >> 39 == 0 && matches!((va >> 30) & 0x1ff, 12 | 13))
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProjectRequest {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub iommu_root: CapToken,
    pub endpoint: CapToken,
    pub target_root: CapToken,
    pub bar_index: u32,
    pub permissions: u32,
    pub bar_offset: u64,
    pub byte_len: u64,
    pub target_va: u64,
}
impl ProjectRequest {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.bar_index < 6
            && matches!(self.permissions, 1 | 3)
            && self.byte_len != 0
            && self.byte_len % 4096 == 0
            && self.byte_len <= MAX_PAGES as u64 * 4096
            && self.bar_offset % 4096 == 0
            && self.bar_offset.checked_add(self.byte_len).is_some()
            && self.target_va != 0
            && self.target_va % 4096 == 0
            && self.target_va.checked_add(self.byte_len).is_some()
            && canonical_virtual_range(self.target_va, self.byte_len)
            && self.iommu_root != CapToken::default()
            && self.endpoint != CapToken::default()
            && self.target_root != CapToken::default()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UnprojectRequest {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub iommu_root: CapToken,
    pub endpoint: CapToken,
    pub target_root: CapToken,
    pub generation: u64,
}
impl UnprojectRequest {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.generation != 0
            && self.iommu_root != CapToken::default()
            && self.endpoint != CapToken::default()
            && self.target_root != CapToken::default()
    }
}

/// Read-only selector for one already retained foreign projection. Token bytes
/// and shape alone are never proof of ownership or address-space authority.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct QueryTargetRequest {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub iommu_root: CapToken,
    pub endpoint: CapToken,
    pub target_root: CapToken,
    pub virtual_start: u64,
}
impl QueryTargetRequest {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.iommu_root != CapToken::default()
            && self.endpoint != CapToken::default()
            && self.target_root != CapToken::default()
            && self.virtual_start != 0
            && self.virtual_start % 4096 == 0
            && canonical_virtual_range(self.virtual_start, 4096)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub generation: u64,
    pub endpoint_resource: u32,
    pub endpoint: u32,
    pub virtual_start: u64,
    pub byte_len: u64,
    pub permissions: u32,
    pub page_count: u32,
    pub endpoint_incarnation: u64,
    pub address_space_incarnation: u64,
}
impl Descriptor {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == DEVICE_NX_FLAGS
            && self.generation != 0
            && self.endpoint_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_incarnation != 0
            && self.address_space_incarnation != 0
            && self.virtual_start != 0
            && self.virtual_start % 4096 == 0
            && self.virtual_start.checked_add(self.byte_len).is_some()
            && canonical_virtual_range(self.virtual_start, self.byte_len)
            && (1..=MAX_PAGES as u32).contains(&self.page_count)
            && self.byte_len == u64::from(self.page_count) * 4096
            && matches!(self.permissions, 1 | 3)
    }
}
const _: () = assert!(core::mem::size_of::<ProjectRequest>() == 88);
const _: () = assert!(core::mem::size_of::<UnprojectRequest>() == 64);
const _: () = assert!(core::mem::size_of::<QueryTargetRequest>() == 64);
const _: () = assert!(core::mem::size_of::<Descriptor>() == 64);

/// EL0 CPU register observation. This is diagnostic data, never DMA or
/// activation authority. Encoding is explicit so stdout has no native padding.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CpuReadObservationV1 {
    pub magic: u32,
    pub version: u16,
    pub size: u16,
    pub pid: u32,
    pub register_offset: u32,
    pub descriptor: Descriptor,
    pub value: u32,
    pub reserved: u32,
}

impl CpuReadObservationV1 {
    pub const BYTE_LEN: usize = 88;
    pub const MAGIC: u32 = 0x314d_4d45;
    pub fn canonical(&self) -> bool {
        self.magic == Self::MAGIC
            && self.version == VERSION
            && self.size as usize == Self::BYTE_LEN
            && crate::proc::is_dynamic_pid_v1(self.pid)
            && self.descriptor.canonical()
            && self.descriptor.permissions == 1
            && self.register_offset == 0
            && self.reserved == 0
    }
    pub fn encode(&self) -> [u8; Self::BYTE_LEN] {
        let mut bytes = [0; Self::BYTE_LEN];
        for (offset, value) in [
            (0, self.magic),
            (8, self.pid),
            (12, self.register_offset),
            (20, self.descriptor.flags),
            (32, self.descriptor.endpoint_resource),
            (36, self.descriptor.endpoint),
            (56, self.descriptor.permissions),
            (60, self.descriptor.page_count),
            (80, self.value),
            (84, self.reserved),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (4, self.version),
            (6, self.size),
            (16, self.descriptor.version),
            (18, self.descriptor.size),
        ] {
            bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (24, self.descriptor.generation),
            (40, self.descriptor.virtual_start),
            (48, self.descriptor.byte_len),
            (64, self.descriptor.endpoint_incarnation),
            (72, self.descriptor.address_space_incarnation),
        ] {
            bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTE_LEN {
            return None;
        }
        let u16_at = |o| u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap());
        let u32_at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            magic: u32_at(0),
            version: u16_at(4),
            size: u16_at(6),
            pid: u32_at(8),
            register_offset: u32_at(12),
            descriptor: Descriptor {
                version: u16_at(16),
                size: u16_at(18),
                flags: u32_at(20),
                generation: u64_at(24),
                endpoint_resource: u32_at(32),
                endpoint: u32_at(36),
                virtual_start: u64_at(40),
                byte_len: u64_at(48),
                permissions: u32_at(56),
                page_count: u32_at(60),
                endpoint_incarnation: u64_at(64),
                address_space_incarnation: u64_at(72),
            },
            value: u32_at(80),
            reserved: u32_at(84),
        };
        value.canonical().then_some(value)
    }
}
const _: () = assert!(core::mem::size_of::<CpuReadObservationV1>() == 88);

/// Same-run spawn/output envelope. Every eligibility bit is zero; the sole
/// flag declares diagnostic_fallback. An exit receipt is not a TLBI receipt.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ProcessObservationV1 {
    pub version: u16,
    pub size: u16,
    pub diagnostic_fallback: u8,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub direct_merge: u8,
    pub spawn_trace_id: u64,
    pub spawn_req_seq: u64,
    pub image_digest: crate::proof::Digest256,
    pub exit_status: i32,
    pub reserved: u32,
    pub read: CpuReadObservationV1,
}
impl ProcessObservationV1 {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size == 152
            && self.diagnostic_fallback == 1
            && self.acceptance_eligible == 0
            && self.release_proof == 0
            && self.direct_merge == 0
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace_id)
            && self.spawn_req_seq != 0
            && self.image_digest != crate::proof::Digest256::from_bytes([0; 32])
            && self.exit_status == 0
            && self.reserved == 0
            && self.read.canonical()
    }
}
const _: () = assert!(core::mem::size_of::<ProcessObservationV1>() == 152);

/// Existing CTL1 data message. The creator's retained capabilities, not these
/// selectors or the transport label, authorize the Kernel mutation.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct UnprojectReportV1 {
    pub abi_version: u32,
    pub operation: u32,
    pub spawn_trace_id: u64,
    pub spawn_req_seq: u64,
    pub image_digest: crate::proof::Digest256,
    pub read: CpuReadObservationV1,
}
impl UnprojectReportV1 {
    pub const BYTE_LEN: usize = 144;
    pub fn canonical(&self) -> bool {
        self.abi_version == crate::spawn::SPAWN_CONTROL_REQUEST_ABI_V1
            && self.operation == crate::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace_id)
            && self.spawn_req_seq != 0
            && !self.image_digest.is_zero()
            && self.read.canonical()
    }
    pub fn encode(&self) -> [u8; Self::BYTE_LEN] {
        let mut bytes = [0; Self::BYTE_LEN];
        bytes[0..4].copy_from_slice(&self.abi_version.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.operation.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.spawn_trace_id.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.spawn_req_seq.to_le_bytes());
        bytes[24..56].copy_from_slice(self.image_digest.as_bytes());
        bytes[56..].copy_from_slice(&self.read.encode());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTE_LEN {
            return None;
        }
        let value = Self {
            abi_version: u32::from_le_bytes(bytes[0..4].try_into().ok()?),
            operation: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            spawn_trace_id: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            spawn_req_seq: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            image_digest: crate::proof::Digest256::from_bytes(bytes[24..56].try_into().ok()?),
            read: CpuReadObservationV1::decode(&bytes[56..])?,
        };
        value.canonical().then_some(value)
    }
}
const _: () = assert!(core::mem::size_of::<UnprojectReportV1>() == 144);

/// Receiver's post-removal observation. A denial by itself proves no terminal.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct UnprojectSelfObservationV1 {
    pub magic: u32,
    pub version: u16,
    pub size: u16,
    pub pid: u32,
    pub query_status: i32,
    pub generation: u64,
}
impl UnprojectSelfObservationV1 {
    pub const BYTE_LEN: usize = 24;
    pub const MAGIC: u32 = 0x3150_5545;
    pub fn canonical(&self) -> bool {
        self.magic == Self::MAGIC
            && self.version == VERSION
            && self.size == 24
            && crate::proc::is_dynamic_pid_v1(self.pid)
            && self.query_status == -crate::errno::EPERM as i32
            && self.generation != 0
    }
    pub fn encode(&self) -> [u8; 24] {
        let mut b = [0; 24];
        b[0..4].copy_from_slice(&self.magic.to_le_bytes());
        b[4..6].copy_from_slice(&self.version.to_le_bytes());
        b[6..8].copy_from_slice(&self.size.to_le_bytes());
        b[8..12].copy_from_slice(&self.pid.to_le_bytes());
        b[12..16].copy_from_slice(&self.query_status.to_le_bytes());
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 24 {
            return None;
        }
        let value = Self {
            magic: u32::from_le_bytes(b[0..4].try_into().ok()?),
            version: u16::from_le_bytes(b[4..6].try_into().ok()?),
            size: u16::from_le_bytes(b[6..8].try_into().ok()?),
            pid: u32::from_le_bytes(b[8..12].try_into().ok()?),
            query_status: i32::from_le_bytes(b[12..16].try_into().ok()?),
            generation: u64::from_le_bytes(b[16..24].try_into().ok()?),
        };
        value.canonical().then_some(value)
    }
}
const _: () = assert!(core::mem::size_of::<UnprojectSelfObservationV1>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct UnprojectProcessObservationV1 {
    pub process: ProcessObservationV1,
    pub control_trace_id: u64,
    pub control_req_seq: u64,
    pub query_status: i32,
    pub reserved: u32,
}
impl UnprojectProcessObservationV1 {
    pub fn canonical(&self) -> bool {
        self.process.canonical()
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.control_trace_id)
            && self.control_trace_id != self.process.spawn_trace_id
            && self.control_req_seq > self.process.spawn_req_seq
            && self.query_status == -crate::errno::EPERM as i32
            && self.reserved == 0
    }
}
const _: () = assert!(core::mem::size_of::<UnprojectProcessObservationV1>() == 176);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whole_projection_rejects_low_other_l1_and_upper_alias_before_effect() {
        for slot in 0..512u64 {
            assert_eq!(
                canonical_virtual_range(slot << 30, 4096),
                matches!(slot, 12 | 13)
            );
        }
        for alias in [1 << 39, 1 << 48, 1 << 56, 0xffff_8000_0000_0000] {
            assert!(!canonical_virtual_range(0x3_3400_0000 | alias, 4096));
        }
        assert!(canonical_virtual_range(0x3_3fff_f000, 8192));
        assert!(!canonical_virtual_range(0x3_7fff_f000, 8192));
        assert!(!canonical_virtual_range(0x3_3400_0000, 0));
        assert!(!canonical_virtual_range(u64::MAX - 4095, 8192));
    }
    fn read() -> CpuReadObservationV1 {
        CpuReadObservationV1 {
            magic: CpuReadObservationV1::MAGIC,
            version: 1,
            size: 88,
            pid: (1 << crate::proc::PID_INDEX_BITS_V1) | 7,
            register_offset: 0,
            descriptor: Descriptor {
                version: 1,
                size: 64,
                flags: DEVICE_NX_FLAGS,
                generation: 2,
                endpoint_resource: 0xf0000001,
                endpoint: 24,
                virtual_start: 0x0000_0003_3400_0000,
                byte_len: 4096,
                permissions: 1,
                page_count: 1,
                endpoint_incarnation: 3,
                address_space_incarnation: 4,
            },
            value: 0xa5a5_1234,
            reserved: 0,
        }
    }
    #[test]
    fn cpu_read_binary_rejects_partial_expanded_or_noncanonical_identity() {
        let valid = read();
        let bytes = valid.encode();
        assert_eq!(CpuReadObservationV1::decode(&bytes), Some(valid));
        for len in 0..bytes.len() {
            assert_eq!(CpuReadObservationV1::decode(&bytes[..len]), None);
        }
        for offset in [0, 4, 6, 16, 18, 20, 35, 56, 60, 84] {
            let mut bad = bytes;
            bad[offset] ^= 0x80;
            assert_eq!(CpuReadObservationV1::decode(&bad), None, "offset {offset}");
        }
        for offset in [24, 64, 72] {
            let mut bad = bytes;
            bad[offset..offset + 8].fill(0);
            assert_eq!(CpuReadObservationV1::decode(&bad), None);
        }
        let mut root = valid;
        root.pid = 1;
        assert_eq!(CpuReadObservationV1::decode(&root.encode()), None);
    }
    #[test]
    fn observed_read_envelope_cannot_claim_acceptance_or_unknown_terminal() {
        let valid = ProcessObservationV1 {
            version: 1,
            size: 152,
            diagnostic_fallback: 1,
            spawn_trace_id: crate::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_req_seq: 3,
            image_digest: crate::proof::Digest256::from_bytes([7; 32]),
            read: read(),
            ..Default::default()
        };
        assert!(valid.canonical());
        for case in 0..7 {
            let mut bad = valid;
            match case {
                0 => bad.acceptance_eligible = 1,
                1 => bad.release_proof = 1,
                2 => bad.direct_merge = 1,
                3 => bad.exit_status = 1,
                4 => bad.spawn_req_seq = 0,
                5 => bad.spawn_trace_id = 9,
                6 => bad.diagnostic_fallback = 0,
                _ => unreachable!(),
            }
            assert!(!bad.canonical());
        }
    }
    #[test]
    fn parent_query_is_one_exact_shape_and_does_not_authenticate_token_bytes() {
        let cap = CapToken {
            res_id: 0xf0000001,
            rights: 3,
            mac: 1,
        };
        let request = QueryTargetRequest {
            version: VERSION,
            size: 64,
            iommu_root: cap,
            endpoint: CapToken {
                res_id: 0xf0000002,
                ..cap
            },
            target_root: CapToken {
                res_id: 0xa0003002,
                rights: 0x10,
                mac: 2,
            },
            virtual_start: 0x0000_0003_3400_0000,
            ..Default::default()
        };
        assert_eq!(core::mem::offset_of!(QueryTargetRequest, target_root), 40);
        assert_eq!(core::mem::offset_of!(QueryTargetRequest, virtual_start), 56);
        assert!(request.canonical());
        for candidate in [
            QueryTargetRequest {
                version: VERSION + 1,
                ..request
            },
            QueryTargetRequest {
                size: 63,
                ..request
            },
            QueryTargetRequest {
                flags: 1,
                ..request
            },
            QueryTargetRequest {
                iommu_root: CapToken::default(),
                ..request
            },
            QueryTargetRequest {
                endpoint: CapToken::default(),
                ..request
            },
            QueryTargetRequest {
                target_root: CapToken::default(),
                ..request
            },
            QueryTargetRequest {
                virtual_start: 0,
                ..request
            },
            QueryTargetRequest {
                virtual_start: request.virtual_start + 1,
                ..request
            },
            QueryTargetRequest {
                virtual_start: 14 << 30,
                ..request
            },
            QueryTargetRequest {
                virtual_start: request.virtual_start | (1 << 63),
                ..request
            },
            QueryTargetRequest {
                virtual_start: u64::MAX - 4095,
                ..request
            },
        ] {
            assert!(!candidate.canonical());
        }
        // A valid shape with a forged MAC still requires the exact Kernel batch.
        assert!(
            QueryTargetRequest {
                endpoint: CapToken {
                    mac: 0,
                    ..request.endpoint
                },
                ..request
            }
            .canonical()
        );
    }
    #[test]
    fn wire_has_explicit_sizes_and_no_physical_or_pid_authority() {
        assert_eq!(core::mem::offset_of!(ProjectRequest, iommu_root), 8);
        assert_eq!(core::mem::offset_of!(ProjectRequest, target_va), 80);
        assert_eq!(core::mem::offset_of!(UnprojectRequest, generation), 56);
        assert_eq!(
            core::mem::offset_of!(Descriptor, address_space_incarnation),
            56
        );
        let cap = CapToken {
            res_id: 0xf0000001,
            rights: 3,
            mac: 1,
        };
        let request = ProjectRequest {
            version: VERSION,
            size: 88,
            iommu_root: cap,
            endpoint: cap,
            target_root: cap,
            bar_index: 4,
            permissions: 3,
            byte_len: 16384,
            target_va: 0x0000_0003_3400_0000,
            ..Default::default()
        };
        assert!(request.canonical());
        for bits in [0, 2, 4, 7, 8, u32::MAX] {
            assert!(
                !ProjectRequest {
                    permissions: bits,
                    ..request
                }
                .canonical()
            );
        }
        assert!(
            !ProjectRequest {
                flags: 1,
                ..request
            }
            .canonical()
        );
        assert!(
            !ProjectRequest {
                bar_index: 6,
                ..request
            }
            .canonical()
        );
        assert!(
            !ProjectRequest {
                byte_len: 4097,
                ..request
            }
            .canonical()
        );
        assert!(
            !ProjectRequest {
                bar_offset: u64::MAX - 4095,
                ..request
            }
            .canonical()
        );
    }
}
