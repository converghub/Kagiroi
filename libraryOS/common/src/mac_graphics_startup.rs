//! Existing two ProcStats snapshots, not a CPU-service or instruction proof.
//! Raw zero can be Kernel's unavailable default; state is derived and core is
//! caller-only. Ticks cover dispatch intervals, including EL1/idle, and omit the
//! current unswitched interval. The fixed peer wire area now carries bounded
//! actual-clock service gaps; historical peer records are not dual-read.
use abi::spawn::SPAWN_TRACE_ID_VALUE_MASK;
pub const BYTES: usize = 240;
pub const PROC_STATS_QUERY_LIMIT: u32 = 2;
pub const REAL_CLOCK_QUERY_LIMIT: u32 = 3;

/// One successful same-process AUTH EXTERNAL transition, observed by DisplayOS.
/// These statuses describe this bounded observation, never protocol absence.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMidpointStatusV2 {
    #[default]
    NotObserved = 0,
    /// No clock result was retained before the terminal froze, including an
    /// in-flight query. A reserved query is never repeated to repair this state.
    ClockUnavailable = 1,
    StartClockUnavailable = 2,
    OrderInvalid = 3,
    RangeInvalid = 4,
    Present = 5,
}
impl AuthMidpointStatusV2 {
    fn decode(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::NotObserved,
            1 => Self::ClockUnavailable,
            2 => Self::StartClockUnavailable,
            3 => Self::OrderInvalid,
            4 => Self::RangeInvalid,
            5 => Self::Present,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::NotObserved => "not_observed",
            Self::ClockUnavailable => "clock_unavailable_at_terminal",
            Self::StartClockUnavailable => "start_clock_unavailable",
            Self::OrderInvalid => "clock_order_invalid",
            Self::RangeInvalid => "delta_out_of_u32_range",
            Self::Present => "present",
        }
    }
}

/// Exact integer milliseconds relative to the already retained real start
/// clock. This uses the former four reserved bytes without increasing the
/// full 3072-byte frame. No truncation, saturation, or controller-clock fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuthMidpointV2 {
    pub status: AuthMidpointStatusV2,
    pub delta_ms: u32,
}
impl AuthMidpointV2 {
    pub const fn missing(status: AuthMidpointStatusV2) -> Self {
        Self {
            status,
            delta_ms: 0,
        }
    }
    pub fn from_clocks(before: Option<u64>, auth: Option<u64>) -> Self {
        let Some(auth) = auth else {
            return Self::missing(AuthMidpointStatusV2::ClockUnavailable);
        };
        let Some(before) = before else {
            return Self::missing(AuthMidpointStatusV2::StartClockUnavailable);
        };
        let Some(delta) = auth.checked_sub(before) else {
            return Self::missing(AuthMidpointStatusV2::OrderInvalid);
        };
        match u32::try_from(delta) {
            Ok(delta_ms) => Self {
                status: AuthMidpointStatusV2::Present,
                delta_ms,
            },
            Err(_) => Self::missing(AuthMidpointStatusV2::RangeInvalid),
        }
    }
    pub fn query_reserved(self) -> bool {
        self.status != AuthMidpointStatusV2::NotObserved
    }
    fn absolute_ms(self, before: Option<u64>) -> Option<u64> {
        if self.status != AuthMidpointStatusV2::Present {
            return None;
        }
        before?.checked_add(u64::from(self.delta_ms))
    }
    /// Clock anomalies invalidate the partition, not the existing account pair.
    pub fn at_terminal(self, before: Option<u64>, after: Option<u64>) -> Self {
        if self.status == AuthMidpointStatusV2::Present {
            match self.absolute_ms(before) {
                Some(auth) if after.is_none_or(|end| auth <= end) => self,
                _ => Self::missing(AuthMidpointStatusV2::OrderInvalid),
            }
        } else {
            self
        }
    }
    fn valid_with(self, before: Option<u64>, after: Option<u64>) -> bool {
        match self.status {
            AuthMidpointStatusV2::Present => self
                .absolute_ms(before)
                .is_some_and(|auth| after.is_none_or(|end| auth <= end)),
            AuthMidpointStatusV2::StartClockUnavailable => before.is_none() && self.delta_ms == 0,
            AuthMidpointStatusV2::OrderInvalid | AuthMidpointStatusV2::RangeInvalid => {
                before.is_some() && self.delta_ms == 0
            }
            AuthMidpointStatusV2::NotObserved | AuthMidpointStatusV2::ClockUnavailable => {
                self.delta_ms == 0
            }
        }
    }
}
pub const FIRST_SURFACE: u8 = 1;
pub const SURFACE_DEADLINE: u8 = 2;
pub const TRANSPORT_FAILURE: u8 = 3;
pub const PRESENT: u8 = 5;
const PRESENT_TRUNCATED: u8 = 6;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub scheduler_ticks: u64,
    pub total_ticks: u64,
    pub last_run_tick: u64,
    pub state: u16,
    pub current_core: i16,
    pub active_count: u32,
    pub returned_count: u32,
    pub truncated_count: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupV3 {
    pub pid: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    pub end: u8,
    pub before_status: u8,
    pub after_status: u8,
    pub real_before_ms: Option<u64>,
    pub real_after_ms: Option<u64>,
    pub auth: AuthMidpointV2,
    pub before: Option<Sample>,
    pub after: Option<Sample>,
    /// requested, then Progressed/Deferred/Rejected/Throttle/Busy/Error raw returns.
    pub handoffs: [u64; 7],
    pub counts_overflowed: bool,
    pub service: crate::mac_graphics_service_gap::SummaryV3,
}
pub fn capture_status(value: &str) -> Option<u8> {
    Some(match value {
        "not_queried" => 0,
        "snapshot_unavailable" => 1,
        "snapshot_shape_invalid" => 2,
        "main_entry_not_present" => 3,
        "main_identity_mismatch_or_duplicate" => 4,
        "main_present" => PRESENT,
        "main_present_snapshot_truncated" => PRESENT_TRUNCATED,
        _ => return None,
    })
}
impl StartupV3 {
    pub fn valid(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !SPAWN_TRACE_ID_VALUE_MASK == 0
            && (1..=3).contains(&self.end)
            && self
                .auth
                .valid_with(self.real_before_ms, self.real_after_ms)
            && [self.before_status, self.after_status]
                .iter()
                .all(|s| *s <= PRESENT_TRUNCATED)
            && self.before.is_some() == matches!(self.before_status, PRESENT | PRESENT_TRUNCATED)
            && self.after.is_some() == matches!(self.after_status, PRESENT | PRESENT_TRUNCATED)
            && [
                (self.before_status, self.before),
                (self.after_status, self.after),
            ]
            .iter()
            .all(|(status, sample)| {
                sample.is_none_or(|s| {
                    s.returned_count > 0
                        && s.returned_count <= 64
                        && s.returned_count <= s.active_count
                        && ((*status == PRESENT && s.truncated_count == 0)
                            || (*status == PRESENT_TRUNCATED && s.truncated_count > 0))
                })
            })
            && (self.counts_overflowed
                || self.handoffs[1..]
                    .iter()
                    .try_fold(0u64, |a, n| a.checked_add(*n))
                    == Some(self.handoffs[0]))
            && self.service.valid_shape()
            && (self.service.flags & crate::mac_graphics_service_gap::MAX_GAP_ORIGIN_VALID == 0
                || self.real_before_ms.is_some())
    }
    pub fn matches_key(&self, pid: u32, seq: u64, trace: u64) -> bool {
        self.valid() && (self.pid, self.request_seq, self.request_trace) == (pid, seq, trace)
    }
    pub fn auth_clock_ms(&self) -> Option<u64> {
        self.valid()
            .then(|| self.auth.absolute_ms(self.real_before_ms))?
    }
    pub fn pre_auth_elapsed_ms(&self) -> Option<u64> {
        self.auth_clock_ms()?.checked_sub(self.real_before_ms?)
    }
    pub fn post_auth_elapsed_ms(&self) -> Option<u64> {
        self.real_after_ms?.checked_sub(self.auth_clock_ms()?)
    }
    pub fn main_accounted_delta(&self) -> Option<u64> {
        if !self.valid() {
            return None;
        }
        let (a, b) = (self.before?, self.after?);
        (b.scheduler_ticks >= a.scheduler_ticks)
            .then(|| b.total_ticks.checked_sub(a.total_ticks))?
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..4].copy_from_slice(b"KGSC");
        b[4..6].copy_from_slice(&3u16.to_le_bytes());
        b[6..8].copy_from_slice(&(BYTES as u16).to_le_bytes());
        b[8..12].copy_from_slice(&self.pid.to_le_bytes());
        b[12] = self.end;
        b[13] = self.before_status;
        b[14] = self.after_status;
        b[15] = u8::from(self.real_before_ms.is_some())
            | (u8::from(self.real_after_ms.is_some()) << 1)
            | (u8::from(self.counts_overflowed) << 2)
            | ((self.auth.status as u8) << 3);
        put64(&mut b, 16, self.request_seq);
        put64(&mut b, 24, self.request_trace);
        put64(&mut b, 32, self.real_before_ms.unwrap_or(0));
        put64(&mut b, 40, self.real_after_ms.unwrap_or(0));
        let mask = u32::from(self.before.is_some()) | (u32::from(self.after.is_some()) << 1);
        for (at, sample) in [(48, self.before), (88, self.after)] {
            if let Some(s) = sample {
                put64(&mut b, at, s.scheduler_ticks);
                put64(&mut b, at + 8, s.total_ticks);
                put64(&mut b, at + 16, s.last_run_tick);
                b[at + 24..at + 26].copy_from_slice(&s.state.to_le_bytes());
                b[at + 26..at + 28].copy_from_slice(&s.current_core.to_le_bytes());
                for (i, v) in [s.active_count, s.returned_count, s.truncated_count]
                    .into_iter()
                    .enumerate()
                {
                    put32(&mut b, at + 28 + i * 4, v);
                }
            }
        }
        for (i, c) in self.handoffs.into_iter().enumerate() {
            put64(&mut b, 128 + i * 8, c);
        }
        b[184..232].copy_from_slice(&self.service.encode());
        put32(&mut b, 232, mask);
        put32(&mut b, 236, self.auth.delta_ms);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || &b[..4] != b"KGSC"
            || b[4..6] != 3u16.to_le_bytes()
            || b[6..8] != (BYTES as u16).to_le_bytes()
            || b[15] & !0x3f != 0
        {
            return None;
        }
        let mask = u32at(b, 232);
        if mask & !3 != 0 {
            return None;
        }
        let clock = |at, flag| {
            if b[15] & flag != 0 {
                Some(Some(u64at(b, at)))
            } else {
                (u64at(b, at) == 0).then_some(None)
            }
        };
        let sample = |at, flag| {
            if mask & flag == 0 {
                b[at..at + 40].iter().all(|v| *v == 0).then_some(None)
            } else {
                Some(Some(Sample {
                    scheduler_ticks: u64at(b, at),
                    total_ticks: u64at(b, at + 8),
                    last_run_tick: u64at(b, at + 16),
                    state: u16::from_le_bytes(b[at + 24..at + 26].try_into().ok()?),
                    current_core: i16::from_le_bytes(b[at + 26..at + 28].try_into().ok()?),
                    active_count: u32at(b, at + 28),
                    returned_count: u32at(b, at + 32),
                    truncated_count: u32at(b, at + 36),
                }))
            }
        };
        let v = Self {
            pid: u32at(b, 8),
            end: b[12],
            before_status: b[13],
            after_status: b[14],
            request_seq: u64at(b, 16),
            request_trace: u64at(b, 24),
            real_before_ms: clock(32, 1)?,
            real_after_ms: clock(40, 2)?,
            auth: AuthMidpointV2 {
                status: AuthMidpointStatusV2::decode((b[15] >> 3) & 7)?,
                delta_ms: u32at(b, 236),
            },
            before: sample(48, 1)?,
            after: sample(88, 2)?,
            handoffs: core::array::from_fn(|i| u64at(b, 128 + i * 8)),
            counts_overflowed: b[15] & 4 != 0,
            service: crate::mac_graphics_service_gap::SummaryV3::decode(&b[184..232])?,
        };
        v.valid().then_some(v)
    }
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn u64at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn u32at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
