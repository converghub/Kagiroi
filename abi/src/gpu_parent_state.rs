//! Diagnostic Kernel process-state observation. No CAP, root pointer or action.
pub const BYTE_LEN: usize = 112;
pub const UNAVAILABLE: u32 = 0;
pub const FOUND: u32 = 1;
pub const MISSING: u32 = 2;
pub const AMBIGUOUS: u32 = 3;
pub const MALFORMED: u32 = 4;
pub const TRUNCATED: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservationV1 {
    pub target_pid: u32,
    pub lookup: u32,
    pub state: u32,
    pub current_core: i32,
    pub trace: u64,
    pub request_seq: u64,
    pub observed_tick: u64,
    pub last_run_tick: u64,
    pub total_ticks: u64,
    pub image: [u8; 32],
}
impl ObservationV1 {
    pub fn canonical(&self) -> bool {
        (self.target_pid == 0 || crate::proc::is_dynamic_pid_v1(self.target_pid))
            && self.lookup <= TRUNCATED
            && crate::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
            && self.request_seq != 0
            && self.image != [0; 32]
            && if self.lookup == FOUND {
                self.state <= 3 && (-1..8).contains(&self.current_core)
            } else {
                self.state == 0
                    && self.current_core == -1
                    && self.last_run_tick == 0
                    && self.total_ticks == 0
                    && (self.lookup != UNAVAILABLE || self.observed_tick == 0)
            }
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut bytes = [0; BYTE_LEN];
        bytes[..4].copy_from_slice(&0x3152_5047u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 0, 112, 0]);
        for (o, v) in [
            (8, 7),
            (12, 1),
            (16, self.target_pid),
            (20, self.lookup),
            (24, self.state),
            (28, self.current_core as u32),
        ] {
            bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (32, self.trace),
            (40, self.request_seq),
            (48, self.observed_tick),
            (56, self.last_run_tick),
            (64, self.total_ticks),
        ] {
            bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        bytes[72..104].copy_from_slice(&self.image);
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTE_LEN
            || bytes[..4] != 0x3152_5047u32.to_le_bytes()
            || bytes[4..8] != [1, 0, 112, 0]
            || bytes[8..12] != 7u32.to_le_bytes()
            || bytes[12..16] != 1u32.to_le_bytes()
            || bytes[104..].iter().any(|b| *b != 0)
        {
            return None;
        }
        let u32_at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            target_pid: u32_at(16),
            lookup: u32_at(20),
            state: u32_at(24),
            current_core: u32_at(28) as i32,
            trace: u64_at(32),
            request_seq: u64_at(40),
            observed_tick: u64_at(48),
            last_run_tick: u64_at(56),
            total_ticks: u64_at(64),
            image: bytes[72..104].try_into().unwrap(),
        };
        value.canonical().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn value() -> ObservationV1 {
        ObservationV1 {
            target_pid: 0x1007,
            lookup: FOUND,
            state: 2,
            current_core: -1,
            trace: (1 << 63) | 7,
            request_seq: 7,
            observed_tick: 80,
            last_run_tick: 70,
            total_ticks: 30,
            image: [3; 32],
        }
    }
    #[test]
    fn unknown_lookup_never_carries_a_claimed_process_state_or_tick() {
        for lookup in [UNAVAILABLE, MISSING, AMBIGUOUS, MALFORMED, TRUNCATED] {
            let mut v = value();
            v.lookup = lookup;
            assert!(!v.canonical());
            v.state = 0;
            v.current_core = -1;
            v.last_run_tick = 0;
            v.total_ticks = 0;
            if lookup == UNAVAILABLE {
                v.observed_tick = 0;
            }
            assert_eq!(ObservationV1::decode(&v.encode()), Some(v));
        }
        let mut v = value();
        v.target_pid = 1;
        assert!(!v.canonical());
        let mut v = value();
        v.current_core = 8;
        assert!(!v.canonical());
    }
}
