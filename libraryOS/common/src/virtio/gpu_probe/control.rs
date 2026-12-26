//! Diagnostic data only. No wire field grants probe, host, or DMA authority.
use super::ExecutionDataV3;
pub const CONTROL_MAGIC: u32 = 0x3143_5047;
pub const PREPARE: u32 = 1;
pub const OBSERVE: u32 = 2;
pub const CLOSE: u32 = 3;
pub const ARM: u32 = 4;
pub const FAULT_POLL: u32 = 5;
pub const PREPARE_FAILED_DETAIL_BASE: u32 = 0x0001_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PrepareErrorV1 {
    Shape = 1,
    AlreadyAttempted = 2,
    Clock = 3,
    ResetUnknown = 4,
    Status = 5,
    Features = 6,
    Selector = 7,
    FeatureReadback = 8,
    QueueCount = 9,
    QueueAlreadyEnabled = 10,
    QueueSize = 11,
    QueueReadback = 12,
    NotifyWindow = 13,
    Generation = 14,
}
impl PrepareErrorV1 {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Shape,
            2 => Self::AlreadyAttempted,
            3 => Self::Clock,
            4 => Self::ResetUnknown,
            5 => Self::Status,
            6 => Self::Features,
            7 => Self::Selector,
            8 => Self::FeatureReadback,
            9 => Self::QueueCount,
            10 => Self::QueueAlreadyEnabled,
            11 => Self::QueueSize,
            12 => Self::QueueReadback,
            13 => Self::NotifyWindow,
            14 => Self::Generation,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparationFailureV1 {
    pub pid: u32,
    pub spawn_trace: u64,
    pub spawn_seq: u64,
    pub image: [u8; 32],
    pub error: PrepareErrorV1,
}
impl PreparationFailureV1 {
    pub const MAGIC: u32 = 0x3145_5047;
    pub const BYTE_LEN: usize = 128;
    pub fn from_data(data: &ExecutionDataV3, error: PrepareErrorV1) -> Self {
        Self {
            pid: data.pid,
            spawn_trace: data.spawn_trace,
            spawn_seq: data.spawn_seq,
            image: data.image_digest,
            error,
        }
    }
    pub fn canonical(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace)
            && self.spawn_seq != 0
            && self.image != [0; 32]
    }
    pub fn encode(&self) -> [u8; Self::BYTE_LEN] {
        let mut bytes = [0; Self::BYTE_LEN];
        bytes[..4].copy_from_slice(&Self::MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 0, 128, 0]);
        bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.pid.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.spawn_trace.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.spawn_seq.to_le_bytes());
        bytes[32..64].copy_from_slice(&self.image);
        bytes[64..68].copy_from_slice(&(self.error as u32).to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTE_LEN
            || bytes[..4] != Self::MAGIC.to_le_bytes()
            || bytes[4..8] != [1, 0, 128, 0]
            || bytes[8..12] != 7u32.to_le_bytes()
            || bytes[68..].iter().any(|v| *v != 0)
        {
            return None;
        }
        let value = Self {
            pid: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            spawn_trace: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            spawn_seq: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
            image: bytes[32..64].try_into().ok()?,
            error: PrepareErrorV1::from_code(u32::from_le_bytes(bytes[64..68].try_into().ok()?))?,
        };
        value.canonical().then_some(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyV1 {
    pub pid: u32,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub projection_generation: u64,
    pub endpoint_incarnation: u64,
    pub address_space_incarnation: u64,
    pub offered: u64,
    pub config_generation: u8,
    pub ram_mapping_generation: u64,
    pub notify_offsets: [u64; 2],
    pub queue_iovas: [u64; 2],
}
impl ReadyV1 {
    pub fn canonical(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.endpoint_resource >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource & 0x0fff_ffff != 0
            && self.projection_generation != 0
            && self.endpoint_incarnation != 0
            && self.address_space_incarnation != 0
            && self.ram_mapping_generation != 0
            && self.offered & (3u64 << 32) == 3u64 << 32
            && self.queue_iovas[0] != 0
            && self.queue_iovas[0] % 4096 == 0
            && self.queue_iovas[0].checked_add(8192) == Some(self.queue_iovas[1])
            && self.notify_offsets.iter().all(|v| v % 2 == 0)
    }
    pub fn matches(&self, data: &ExecutionDataV3) -> bool {
        self.canonical()
            && data.canonical()
            && self.pid == data.pid
            && self.endpoint == data.endpoint
            && self.endpoint_resource == data.endpoint_resource
            && self.endpoint_incarnation == data.endpoint_incarnation
            && self.ram_mapping_generation == data.ram_mapping_generation
            && self.queue_iovas[0] == data.ram_iova
            && (data.notify_multiplier == 0
                || data.notify_multiplier >= 4 && data.notify_multiplier.is_power_of_two())
            && self.notify_offsets.iter().all(|o| {
                if data.notify_multiplier == 0 {
                    *o == 0
                } else {
                    *o % u64::from(data.notify_multiplier) == 0
                        && *o / u64::from(data.notify_multiplier) <= u64::from(u16::MAX)
                }
            })
            && self.notify_offsets.iter().all(|o| {
                o.checked_add(2)
                    .is_some_and(|end| end <= u64::from(data.notify_len))
            })
    }
    pub fn encode(&self) -> [u8; 128] {
        let mut bytes = [0; 128];
        bytes[..4].copy_from_slice(&0x3150_474fu32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[2, 0, 128, 0]);
        for (o, v) in [
            (8, 7),
            (12, self.pid),
            (16, self.endpoint),
            (20, self.endpoint_resource),
            (56, 15),
            (60, u32::from(self.config_generation)),
            (72, 0),
            (76, 1),
        ] {
            bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (24, self.projection_generation),
            (32, self.endpoint_incarnation),
            (40, self.address_space_incarnation),
            (48, self.offered),
            (64, self.ram_mapping_generation),
            (80, self.notify_offsets[0]),
            (88, self.notify_offsets[1]),
            (96, self.queue_iovas[0]),
            (104, self.queue_iovas[1]),
        ] {
            bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 128 {
            return None;
        }
        let u32_at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        if u32_at(0) != 0x3150_474f
            || bytes[4..8] != [2, 0, 128, 0]
            || u32_at(8) != 7
            || u32_at(56) != 15
            || u32_at(60) > 255
            || u32_at(72) != 0
            || u32_at(76) != 1
            || bytes[112..].iter().any(|v| *v != 0)
        {
            return None;
        }
        let ready = Self {
            pid: u32_at(12),
            endpoint: u32_at(16),
            endpoint_resource: u32_at(20),
            projection_generation: u64_at(24),
            endpoint_incarnation: u64_at(32),
            address_space_incarnation: u64_at(40),
            offered: u64_at(48),
            config_generation: u32_at(60) as u8,
            ram_mapping_generation: u64_at(64),
            notify_offsets: [u64_at(80), u64_at(88)],
            queue_iovas: [u64_at(96), u64_at(104)],
        };
        ready.canonical().then_some(ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preparation_failure_codec_is_bounded_and_cannot_decode_as_ready() {
        let mut value = PreparationFailureV1 {
            pid: 0x1701,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_seq: 7,
            image: [3; 32],
            error: PrepareErrorV1::Shape,
        };
        for code in 1..=14 {
            value.error = PrepareErrorV1::from_code(code).unwrap();
            let wire = value.encode();
            assert_eq!(PreparationFailureV1::decode(&wire), Some(value));
            assert!(ReadyV1::decode(&wire).is_none());
            for offset in [0, 4, 6, 8, 68, 127] {
                let mut bad = wire;
                bad[offset] ^= 1;
                assert!(PreparationFailureV1::decode(&bad).is_none());
            }
        }
        for code in [0, 15, u32::MAX] {
            let mut wire = value.encode();
            wire[64..68].copy_from_slice(&code.to_le_bytes());
            assert!(PreparationFailureV1::decode(&wire).is_none());
        }
        for range in [12..16, 16..24, 24..32, 32..64] {
            let mut wire = value.encode();
            wire[range].fill(0);
            assert!(PreparationFailureV1::decode(&wire).is_none());
        }
        assert!(PreparationFailureV1::decode(&value.encode()[..127]).is_none());
    }
    fn ready() -> ReadyV1 {
        ReadyV1 {
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            projection_generation: 5,
            endpoint_incarnation: 2,
            address_space_incarnation: 3,
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            notify_offsets: [0, 4],
            queue_iovas: [0x40000000, 0x40002000],
        }
    }
    #[test]
    fn exact_ready_rejects_noncanonical_status_features_queue_identity_and_reserved_bytes() {
        let r = ready();
        assert_eq!(ReadyV1::decode(&r.encode()), Some(r));
        for offset in [0, 4, 6, 8, 24, 40, 52, 56, 63, 64, 72, 76, 104, 112, 127] {
            let mut bytes = r.encode();
            bytes[offset] ^= 1;
            // Nonzero generations may change legally as data; identity is checked by held job.
            if [24, 40, 64, 104].contains(&offset) {
                bytes[offset..offset + 8].fill(0);
            }
            assert!(ReadyV1::decode(&bytes).is_none(), "offset {offset}");
        }
        assert!(ReadyV1::decode(&r.encode()[..127]).is_none());
    }
    #[test]
    fn control_has_no_arm_or_caps_or_nonce_and_rejects_legacy_partial_payloads() {
        let control = ControlV1 {
            operation: PREPARE,
            spawn_seq: 1,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            image_digest: [2; 32],
            ready: ready(),
        };
        for operation in [PREPARE, OBSERVE, CLOSE, ARM, FAULT_POLL] {
            let c = ControlV1 {
                operation,
                ..control
            };
            assert_eq!(ControlV1::decode(&c.encode()), Some(c));
        }
        for operation in [0, 6, u32::MAX] {
            assert!(
                ControlV1::decode(
                    &ControlV1 {
                        operation,
                        ..control
                    }
                    .encode()
                )
                .is_none()
            );
        }
        for offset in [0, 4, 6, 12, 64, 71] {
            let mut bytes = control.encode();
            bytes[offset] ^= 1;
            assert!(ControlV1::decode(&bytes).is_none());
        }
        assert!(ControlV1::decode(&control.encode()[..199]).is_none());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlV1 {
    pub operation: u32,
    pub spawn_seq: u64,
    pub spawn_trace: u64,
    pub image_digest: [u8; 32],
    pub ready: ReadyV1,
}
impl ControlV1 {
    pub fn canonical(&self) -> bool {
        matches!(self.operation, PREPARE | OBSERVE | CLOSE | ARM | FAULT_POLL)
            && self.spawn_seq != 0
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace)
            && self.image_digest != [0; 32]
            && self.ready.canonical()
    }
    pub fn matches(&self, data: &ExecutionDataV3) -> bool {
        self.canonical()
            && self.spawn_seq == data.spawn_seq
            && self.spawn_trace == data.spawn_trace
            && self.image_digest == data.image_digest
            && self.ready.matches(data)
    }
    pub fn encode(&self) -> [u8; 200] {
        let mut bytes = [0; 200];
        bytes[..4].copy_from_slice(&CONTROL_MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 0, 200, 0]);
        bytes[8..12].copy_from_slice(&self.operation.to_le_bytes());
        bytes[12..16].copy_from_slice(&7u32.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.spawn_seq.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.spawn_trace.to_le_bytes());
        bytes[32..64].copy_from_slice(&self.image_digest);
        bytes[72..].copy_from_slice(&self.ready.encode());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 200
            || bytes[..4] != CONTROL_MAGIC.to_le_bytes()
            || bytes[4..8] != [1, 0, 200, 0]
            || bytes[12..16] != 7u32.to_le_bytes()
            || bytes[64..72].iter().any(|v| *v != 0)
        {
            return None;
        }
        let control = Self {
            operation: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            spawn_seq: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            spawn_trace: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
            image_digest: bytes[32..64].try_into().unwrap(),
            ready: ReadyV1::decode(&bytes[72..])?,
        };
        control.canonical().then_some(control)
    }
}
