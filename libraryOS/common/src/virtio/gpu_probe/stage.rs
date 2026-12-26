//! Parent-to-child stage data. No value authorizes ARM, DMA or host dispatch.
use super::ExecutionDataV3;
pub const CHILD_VA: u64 = 0x0000_0003_3f00_2000;
pub const WORDS: usize = 32;
const MAGIC: u32 = 0x3153_5047;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageV2 {
    pub guard_iova: u64,
    pub data: ExecutionDataV3,
    pub nonce: u64,
    pub projection_generation: u64,
}
impl StageV2 {
    pub fn canonical(&self) -> bool {
        self.data.canonical()
            && ((self.nonce == 0 && self.projection_generation == 0 && self.guard_iova == 0)
                || (self.nonce != 0
                    && self.projection_generation != 0
                    && (self.guard_iova == 0
                        || (self.data.mode.has_arm() && self.guard_iova % 4096 == 0))))
    }
    fn sequence(&self) -> u64 {
        if self.nonce == 0 {
            0
        } else if self.guard_iova != 0 || !self.data.mode.has_arm() {
            2
        } else {
            4
        }
    }
    fn state(&self) -> u32 {
        if self.nonce == 0 {
            0
        } else if self.guard_iova != 0 {
            1
        } else {
            2
        }
    }
    pub fn encode(&self) -> [u64; WORDS] {
        let mut bytes = [0u8; WORDS * 8];
        bytes[0..8].copy_from_slice(&self.sequence().to_le_bytes());
        bytes[8..12].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[12..16].copy_from_slice(&[2, 0, 0, 1]);
        bytes[16..20].copy_from_slice(&7u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.state().to_le_bytes());
        bytes[24..32].copy_from_slice(&self.nonce.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.projection_generation.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.guard_iova.to_le_bytes());
        bytes[64..224].copy_from_slice(&self.data.encode());
        let mut words = [0; WORDS];
        for (word, bytes) in words.iter_mut().zip(bytes.chunks_exact(8)) {
            *word = u64::from_le_bytes(bytes.try_into().unwrap());
        }
        words
    }
    pub fn decode(words: &[u64; WORDS]) -> Option<Self> {
        let mut bytes = [0u8; WORDS * 8];
        for (word, out) in words.iter().zip(bytes.chunks_exact_mut(8)) {
            out.copy_from_slice(&word.to_le_bytes());
        }
        if !matches!(words[0], 0 | 2 | 4)
            || bytes[8..12] != MAGIC.to_le_bytes()
            || bytes[12..16] != [2, 0, 0, 1]
            || bytes[16..20] != 7u32.to_le_bytes()
            || bytes[48..64]
                .iter()
                .chain(bytes[224..].iter())
                .any(|b| *b != 0)
        {
            return None;
        }
        let stage = Self {
            guard_iova: words[5],
            data: ExecutionDataV3::decode(&bytes[64..224])?,
            nonce: words[3],
            projection_generation: words[4],
        };

        if !stage.canonical()
            || words[0] != stage.sequence()
            || bytes[20..24] != stage.state().to_le_bytes()
        {
            return None;
        }
        Some(stage)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageReadV2 {
    Pending,
    Waiting,
    Armed { nonce: u64, guard_iova: u64 },
    Closed { nonce: u64 },
    Invalid,
}
/// The caller supplies two actual atomic sequence reads around a complete
/// atomic body snapshot. Sequence values select data; they are not authority.
pub fn classify_stage_v2(
    before: u64,
    words: &[u64; WORDS],
    after: u64,
    data: &ExecutionDataV3,
    projection: u64,
) -> StageReadV2 {
    if before > 4 || after > 4 || after < before {
        return StageReadV2::Invalid;
    }
    if before % 2 == 1 || after % 2 == 1 || before != after {
        return StageReadV2::Pending;
    }
    if words[0] != before {
        return StageReadV2::Invalid;
    }
    let Some(stage) = StageV2::decode(words) else {
        return StageReadV2::Invalid;
    };
    if stage.data != *data {
        return StageReadV2::Invalid;
    }
    if stage.nonce == 0 {
        StageReadV2::Waiting
    } else if projection != 0 && stage.projection_generation == projection {
        if stage.guard_iova != 0 {
            StageReadV2::Armed {
                nonce: stage.nonce,
                guard_iova: stage.guard_iova,
            }
        } else {
            StageReadV2::Closed { nonce: stage.nonce }
        }
    } else {
        StageReadV2::Invalid
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosedObservationV1 {
    pub pid: u32,
    pub spawn_seq: u64,
    pub spawn_trace: u64,
    pub projection_generation: u64,
    pub nonce: u64,
    pub query_status: i32,
}
impl ClosedObservationV1 {
    pub fn canonical(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.spawn_seq != 0
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace)
            && self.projection_generation != 0
            && self.nonce != 0
            && self.query_status == -(abi::errno::EPERM as i32)
    }
    pub fn encode(&self) -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[..4].copy_from_slice(&0x3143_474fu32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 0, 64, 0]);
        bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.pid.to_le_bytes());
        for (o, v) in [
            (16, self.spawn_seq),
            (24, self.spawn_trace),
            (32, self.projection_generation),
            (40, self.nonce),
        ] {
            bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        bytes[48..52].copy_from_slice(&self.query_status.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 64
            || bytes[..4] != 0x3143_474fu32.to_le_bytes()
            || bytes[4..8] != [1, 0, 64, 0]
            || bytes[8..12] != 7u32.to_le_bytes()
            || bytes[52..].iter().any(|v| *v != 0)
        {
            return None;
        }
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            spawn_seq: u64_at(16),
            spawn_trace: u64_at(24),
            projection_generation: u64_at(32),
            nonce: u64_at(40),
            query_status: i32::from_le_bytes(bytes[48..52].try_into().unwrap()),
        };
        value.canonical().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn data() -> ExecutionDataV3 {
        ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        }
    }
    #[test]
    fn actual_arm_stage_and_close_are_distinct_and_version1_never_decodes() {
        let data = ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::MappedDmaClose,
            ..data()
        };
        let arm = StageV2 {
            data,
            nonce: 71,
            projection_generation: 7,
            guard_iova: 0x20000000,
        };
        assert_eq!(
            classify_stage_v2(2, &arm.encode(), 2, &data, 7),
            StageReadV2::Armed {
                nonce: 71,
                guard_iova: arm.guard_iova
            }
        );
        let closed = StageV2 {
            guard_iova: 0,
            ..arm
        };
        assert_eq!(
            classify_stage_v2(4, &closed.encode(), 4, &data, 7),
            StageReadV2::Closed { nonce: 71 }
        );
        let mut legacy = arm.encode();
        let mut word = legacy[1].to_le_bytes();
        word[4] = 1;
        legacy[1] = u64::from_le_bytes(word);
        assert!(StageV2::decode(&legacy).is_none());
        let bad = StageV2 {
            data: ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                ..data
            },
            ..arm
        };
        assert!(!bad.canonical());
    }

    #[test]
    fn stage_snapshot_rejects_partial_backward_wrong_job_and_unknown_command() {
        let data = data();
        let waiting = StageV2 {
            guard_iova: 0,
            data,
            nonce: 0,
            projection_generation: 0,
        };
        let closed = StageV2 {
            guard_iova: 0,
            data,
            nonce: 71,
            projection_generation: 7,
        };
        assert_eq!(StageV2::decode(&waiting.encode()), Some(waiting));
        assert_eq!(
            classify_stage_v2(0, &waiting.encode(), 0, &data, 7),
            StageReadV2::Waiting
        );
        assert_eq!(
            classify_stage_v2(2, &closed.encode(), 2, &data, 7),
            StageReadV2::Closed { nonce: 71 }
        );
        for (before, after) in [(0, 1), (0, 2), (1, 1), (1, 2), (3, 3), (0, 4)] {
            assert_eq!(
                classify_stage_v2(before, &closed.encode(), after, &data, 7),
                StageReadV2::Pending
            );
        }
        for (before, after) in [(2, 0), (2, 1), (5, 5), (0, 6)] {
            assert_eq!(
                classify_stage_v2(before, &closed.encode(), after, &data, 7),
                StageReadV2::Invalid
            );
        }
        assert_eq!(
            classify_stage_v2(2, &closed.encode(), 2, &data, 8),
            StageReadV2::Invalid
        );
        assert_eq!(
            classify_stage_v2(
                2,
                &closed.encode(),
                2,
                &ExecutionDataV3 {
                    mode: abi::gpu_arm::Mode::CpuClose,
                    spawn_seq: 3,
                    ..data
                },
                7
            ),
            StageReadV2::Invalid
        );
        for index in [1, 2, 5, 6, 7, 28, 31] {
            let mut words = closed.encode();
            words[index] ^= 1;
            assert!(StageV2::decode(&words).is_none(), "word {index}");
        }
        let mut words = closed.encode();
        words[3] = 0;
        assert!(StageV2::decode(&words).is_none());
    }
    #[test]
    fn closed_cpu_observation_requires_independent_removed_query_and_diagnostic_flags() {
        let value = ClosedObservationV1 {
            pid: 0x1701,
            spawn_seq: 2,
            spawn_trace: data().spawn_trace,
            projection_generation: 7,
            nonce: 71,
            query_status: -(abi::errno::EPERM as i32),
        };
        assert_eq!(ClosedObservationV1::decode(&value.encode()), Some(value));
        for status in [0, -14, -22] {
            assert!(
                !ClosedObservationV1 {
                    query_status: status,
                    ..value
                }
                .canonical()
            );
        }
        for offset in [0, 4, 6, 8, 52, 63] {
            let mut bytes = value.encode();
            bytes[offset] ^= 1;
            assert!(ClosedObservationV1::decode(&bytes).is_none());
        }
    }
}
