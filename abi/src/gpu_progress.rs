//! Diagnostic-only parent preparation progress. No capability or final response.
pub const BYTE_LEN: usize = 112;
pub const ENTER: u32 = 1;
pub const RETURNED: u32 = 2;
pub const HANDLER: u32 = 1;
pub const COMMIT: u32 = 2;
pub const ACQUIRE_ROOT: u32 = 3;
pub const QUERY_ENDPOINT: u32 = 4;
pub const OPEN_ENDPOINT: u32 = 5;
pub const DISCOVER: u32 = 6;
pub const DOMAIN: u32 = 7;
pub const ATTACH: u32 = 8;
pub const PROJECT: u32 = 9;
pub const ALLOCATE: u32 = 10;
pub const CLAIM: u32 = 11;
pub const CPU_MAP: u32 = 12;
pub const MAP_RUN: u32 = 13;
pub const CONFIG: u32 = 14;
pub const STAGE_PAGE: u32 = 15;
pub const PREPARED: u32 = 16;
pub const PERMIT: u32 = 17;
pub const CREATOR_POLL: u32 = 18;
/// Actual parent retirement cursor reached its known terminal after all ten
/// cleanup steps. This observation grants no activation or release authority.
pub const PARENT_RETIRED: u32 = 19;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressV1 {
    pub pid: u32,
    pub trace: u64,
    pub request_seq: u64,
    pub image: [u8; 32],
    pub stage: u32,
    pub transition: u32,
    pub ordinal: u32,
    pub completed: u32,
    pub status: i64,
    pub monotonic_ms: u64,
    pub sample_seq: u64,
    pub loss: u32,
}
impl ProgressV1 {
    pub fn canonical(&self) -> bool {
        (1..=PARENT_RETIRED).contains(&self.stage)
            && (crate::proc::is_dynamic_pid_v1(self.pid)
                || (self.pid == 0 && self.stage == HANDLER))
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
            && self.request_seq != 0
            && self.image != [0; 32]
            && self.sample_seq != 0
            && matches!(self.transition, ENTER | RETURNED)
            && (self.stage == CREATOR_POLL || (self.ordinal <= 4096 && self.completed <= 4096))
            && (self.transition != ENTER || self.status == 0)
            && (self.stage != PARENT_RETIRED
                || (self.transition == RETURNED
                    && self.status == 0
                    && self.ordinal == 9
                    && self.completed == 10))
            && (self.stage != CREATOR_POLL
                || (self.transition == RETURNED
                    && self.completed <= self.ordinal
                    && (self.status < 0 || matches!(self.status, 0 | 2 | 3 | 4))))
    }
    /// Diagnostic continuity. Known failed publication/notification attempts may
    /// explain a gap, but never establish a complete progress history.
    pub fn follows(&self, old: &Self) -> bool {
        self.sample_seq > old.sample_seq
            && self.loss >= old.loss
            && self.sample_seq - old.sample_seq - 1 <= u64::from(self.loss - old.loss)
            && self.monotonic_ms >= old.monotonic_ms
            && self.request_seq == old.request_seq
            && self.trace == old.trace
            && self.image == old.image
            && (old.pid == 0 || self.pid == old.pid)
    }
    /// Data correlation only; the caller must supply its real inflight request.
    pub fn matches_inflight(&self, trace: u64, request_seq: u64, owner_flags: u32) -> bool {
        self.canonical()
            && self.trace == trace
            && self.request_seq == request_seq
            && crate::spawn::spawn_ring_entry_owner(owner_flags)
                == crate::spawn::SPAWN_RING_OWNER_DISPLAYOS
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut out = [0; BYTE_LEN];
        out[..4].copy_from_slice(&0x3150_5047u32.to_le_bytes());
        out[4..8].copy_from_slice(&[1, 0, 112, 0]);
        for (o, v) in [
            (8, 7),
            (12, self.pid),
            (64, self.stage),
            (68, self.transition),
            (72, self.ordinal),
            (76, self.completed),
            (104, self.loss),
        ] {
            out[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (16, self.trace),
            (24, self.request_seq),
            (80, self.status as u64),
            (88, self.monotonic_ms),
            (96, self.sample_seq),
        ] {
            out[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        out[32..64].copy_from_slice(&self.image);
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTE_LEN
            || bytes[..4] != 0x3150_5047u32.to_le_bytes()
            || bytes[4..8] != [1, 0, 112, 0]
            || bytes[8..12] != 7u32.to_le_bytes()
            || bytes[108..].iter().any(|v| *v != 0)
        {
            return None;
        }
        let u32_at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            pid: u32_at(12),
            trace: u64_at(16),
            request_seq: u64_at(24),
            image: bytes[32..64].try_into().ok()?,
            stage: u32_at(64),
            transition: u32_at(68),
            ordinal: u32_at(72),
            completed: u32_at(76),
            status: u64_at(80) as i64,
            monotonic_ms: u64_at(88),
            sample_seq: u64_at(96),
            loss: u32_at(104),
        };
        value.canonical().then_some(value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_progress_codec_rejects_noncanonical_fields_and_preserves_raw_result() {
        let mut p = ProgressV1 {
            pid: 0,
            trace: crate::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            request_seq: 9,
            image: [7; 32],
            stage: HANDLER,
            transition: ENTER,
            ordinal: 0,
            completed: 0,
            status: 0,
            monotonic_ms: 1,
            sample_seq: 1,
            loss: 0,
        };
        assert_eq!(ProgressV1::decode(&p.encode()), Some(p));
        assert!(p.matches_inflight(p.trace, 9, crate::spawn::SPAWN_RING_OWNER_DISPLAYOS));
        assert!(!p.matches_inflight(p.trace + 1, 9, crate::spawn::SPAWN_RING_OWNER_DISPLAYOS));
        assert!(!p.matches_inflight(p.trace, 10, crate::spawn::SPAWN_RING_OWNER_DISPLAYOS));
        assert!(!p.matches_inflight(p.trace, 9, crate::spawn::SPAWN_RING_OWNER_IOOS));
        for offset in [0, 4, 6, 8, 108] {
            let mut b = p.encode();
            b[offset] ^= 1;
            assert!(ProgressV1::decode(&b).is_none());
        }
        p.stage = CPU_MAP;
        assert!(!p.canonical());
        p.pid = (1 << crate::proc::PID_INDEX_BITS_V1) | 41;
        p.transition = RETURNED;
        p.status = -5;
        p.loss = 2;
        assert_eq!(ProgressV1::decode(&p.encode()), Some(p));
        p.transition = ENTER;
        assert!(!p.canonical());
        p.status = 0;
        p.sample_seq = 0;
        assert!(!p.canonical());
    }
}
