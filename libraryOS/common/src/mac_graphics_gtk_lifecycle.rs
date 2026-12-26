//! A non-consuming completion publication; absence never proves liveness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleV1 {
    pub pid: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    /// 1: publication absent, 2: published status, 3: API error, 4: malformed status.
    pub observer_state: u32,
    pub exit_status: Option<i32>,
    pub observer_error: Option<crate::Error>,
}
impl LifecycleV1 {
    pub const BYTES: usize = 64;
    pub fn from_observation(
        pid: u32,
        seq: u64,
        trace: u64,
        result: crate::Result<Option<i32>>,
    ) -> Self {
        let (observer_state, exit_status, observer_error) = match result {
            Ok(None) => (1, None, None),
            Ok(Some(s)) => (if s >= 0 { 2 } else { 4 }, Some(s), None),
            Err(e) => (3, None, Some(e)),
        };
        Self {
            pid,
            request_seq: seq,
            request_trace: trace,
            observer_state,
            exit_status,
            observer_error,
        }
    }
    pub fn valid(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && match self.observer_state {
                1 => self.exit_status.is_none() && self.observer_error.is_none(),
                2 => self.exit_status.is_some_and(|v| v >= 0) && self.observer_error.is_none(),
                3 => self.exit_status.is_none() && self.observer_error.is_some(),
                4 => self.exit_status.is_some_and(|v| v < 0) && self.observer_error.is_none(),
                _ => false,
            }
    }
    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KGLE");
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[6..8].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        b[8..12].copy_from_slice(&self.pid.to_le_bytes());
        b[12..16].copy_from_slice(&self.observer_state.to_le_bytes());
        b[16..24].copy_from_slice(&self.request_seq.to_le_bytes());
        b[24..32].copy_from_slice(&self.request_trace.to_le_bytes());
        b[32..36].copy_from_slice(&self.exit_status.unwrap_or(0).to_le_bytes());
        let e: u32 = match self.observer_error {
            None => 0,
            Some(crate::Error::InvalidArgument) => 1,
            Some(crate::Error::PermissionDenied) => 2,
            Some(crate::Error::NotFound) => 3,
            Some(crate::Error::WouldBlock) => 4,
            Some(crate::Error::IOError) => 5,
        };
        b[36..40].copy_from_slice(&e.to_le_bytes());
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || &b[..4] != b"KGLE"
            || b[4..6] != 1u16.to_le_bytes()
            || b[6..8] != (Self::BYTES as u16).to_le_bytes()
            || b[40..] != [0; 24]
        {
            return None;
        }
        let u = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let q = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let state = u(12);
        if !matches!(state, 2 | 4) && u(32) != 0 {
            return None;
        }
        let observer_error = match u(36) {
            0 => None,
            1 => Some(crate::Error::InvalidArgument),
            2 => Some(crate::Error::PermissionDenied),
            3 => Some(crate::Error::NotFound),
            4 => Some(crate::Error::WouldBlock),
            5 => Some(crate::Error::IOError),
            _ => return None,
        };
        let value = Self {
            pid: u(8),
            observer_state: state,
            request_seq: q(16),
            request_trace: q(24),
            exit_status: matches!(state, 2 | 4)
                .then(|| i32::from_le_bytes(b[32..36].try_into().unwrap())),
            observer_error,
        };
        value.valid().then_some(value)
    }
}
