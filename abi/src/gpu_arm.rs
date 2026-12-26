//! Data-only actual ARMED observation, bound to one original GPU job and one
//! tracked ARM control request. No CAP, permission, or normal DMA authority.
pub const BYTE_LEN: usize = 128;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    CpuClose = 0,
    ArmClose = 1,
    MappedDmaClose = 2,
    ScanoutClose = 3,
    NegativeFaultClose = 4,
    FrameCycleClose = 5,
}
impl Mode {
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::CpuClose),
            1 => Some(Self::ArmClose),
            2 => Some(Self::MappedDmaClose),
            3 => Some(Self::ScanoutClose),
            4 => Some(Self::NegativeFaultClose),
            5 => Some(Self::FrameCycleClose),
            _ => None,
        }
    }
    pub const fn has_arm(self) -> bool {
        !matches!(self, Self::CpuClose)
    }
    pub const fn has_mapped_command(self) -> bool {
        matches!(
            self,
            Self::MappedDmaClose | Self::ScanoutClose | Self::FrameCycleClose
        )
    }
    pub const fn has_scanout(self) -> bool {
        matches!(self, Self::ScanoutClose | Self::FrameCycleClose)
    }
    pub const fn command(self) -> &'static [u8] {
        match self {
            Self::CpuClose => b"route 0\nspawn gpu-probe\n",
            Self::ArmClose => b"route 0\nspawn gpu-arm-close\n",
            Self::MappedDmaClose => b"route 0\nspawn gpu-mapped-dma\n",
            Self::ScanoutClose => b"route 0\nspawn gpu-scanout\n",
            Self::NegativeFaultClose => b"route 0\nspawn gpu-negative-fault\n",
            Self::FrameCycleClose => b"route 0\nspawn gpu-frame-cycle\n",
        }
    }
    pub const fn shell_command(self) -> &'static str {
        match self {
            Self::CpuClose => "spawn gpu-probe",
            Self::ArmClose => "spawn gpu-arm-close",
            Self::MappedDmaClose => "spawn gpu-mapped-dma",
            Self::ScanoutClose => "spawn gpu-scanout",
            Self::NegativeFaultClose => "spawn gpu-negative-fault",
            Self::FrameCycleClose => "spawn gpu-frame-cycle",
        }
    }
    pub const fn argument(self) -> Option<&'static str> {
        match self {
            Self::CpuClose => None,
            Self::ArmClose => Some("--arm-close"),
            Self::MappedDmaClose => Some("--mapped-dma-close"),
            Self::ScanoutClose => Some("--scanout-close"),
            Self::NegativeFaultClose => Some("--negative-fault-close"),
            Self::FrameCycleClose => Some("--frame-cycle-close"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub pid: u32,
    pub spawn_trace: u64,
    pub spawn_seq: u64,
    pub image: [u8; 32],
    pub arm_trace: u64,
    pub arm_seq: u64,
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub projection_generation: u64,
    pub guard_iova: u64,
    pub endpoint: u32,
}
impl Observation {
    pub fn canonical(&self) -> bool {
        crate::proc::is_dynamic_pid_v1(self.pid)
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace)
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.arm_trace)
            && self.spawn_trace != self.arm_trace
            && self.spawn_seq != 0
            && self.arm_seq > self.spawn_seq
            && self.image != [0; 32]
            && self.nonce != 0
            && self.backend_incarnation != 0
            && self.projection_generation != 0
            && self.guard_iova != 0
            && self.guard_iova % 4096 == 0
            && self.endpoint != 0
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut out = [0; BYTE_LEN];
        out[..4].copy_from_slice(&0x3141_5047u32.to_le_bytes());
        out[4..8].copy_from_slice(&[1, 0, 128, 0]);
        out[8..12].copy_from_slice(&7u32.to_le_bytes());
        out[12..16].copy_from_slice(&self.pid.to_le_bytes());
        for (o, v) in [
            (16, self.spawn_trace),
            (24, self.spawn_seq),
            (64, self.arm_trace),
            (72, self.arm_seq),
            (80, self.nonce),
            (88, self.backend_incarnation),
            (96, self.projection_generation),
            (104, self.guard_iova),
        ] {
            out[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        out[32..64].copy_from_slice(&self.image);
        out[112..116].copy_from_slice(&self.endpoint.to_le_bytes());
        out[116..120].copy_from_slice(&crate::iommu_probe::ARMED.to_le_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTE_LEN
            || bytes[..4] != 0x3141_5047u32.to_le_bytes()
            || bytes[4..8] != [1, 0, 128, 0]
            || bytes[8..12] != 7u32.to_le_bytes()
            || bytes[116..120] != crate::iommu_probe::ARMED.to_le_bytes()
            || bytes[120..].iter().any(|b| *b != 0)
        {
            return None;
        }
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            pid: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            spawn_trace: u64_at(16),
            spawn_seq: u64_at(24),
            image: bytes[32..64].try_into().ok()?,
            arm_trace: u64_at(64),
            arm_seq: u64_at(72),
            nonce: u64_at(80),
            backend_incarnation: u64_at(88),
            projection_generation: u64_at(96),
            guard_iova: u64_at(104),
            endpoint: u32::from_le_bytes(bytes[112..116].try_into().ok()?),
        };
        value.canonical().then_some(value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_arm_observation_is_fixed_and_rejects_authority_or_wrong_phase() {
        let v = Observation {
            pid: 0x1007,
            spawn_trace: (1 << 63) | 7,
            spawn_seq: 8,
            image: [3; 32],
            arm_trace: (1 << 63) | 9,
            arm_seq: 11,
            nonce: 1,
            backend_incarnation: 2,
            projection_generation: 3,
            guard_iova: 0x1000,
            endpoint: 24,
        };
        assert_eq!(Observation::decode(&v.encode()), Some(v));
        for offset in [0, 4, 6, 8, 116, 120, 127] {
            let mut b = v.encode();
            b[offset] ^= 1;
            assert!(Observation::decode(&b).is_none());
        }
        for v in [
            Observation {
                arm_trace: v.spawn_trace,
                ..v
            },
            Observation {
                arm_seq: v.spawn_seq,
                ..v
            },
            Observation { nonce: 0, ..v },
            Observation { guard_iova: 3, ..v },
            Observation { pid: 1, ..v },
        ] {
            assert!(!v.canonical());
        }
        assert_ne!(Mode::CpuClose.command(), Mode::ArmClose.command());
    }
}
