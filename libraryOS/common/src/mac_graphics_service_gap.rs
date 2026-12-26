//! Bounded actual-clock diagnostics for progress-request returns and the next
//! real control-plane entry. No protocol completion or CPU-time inference.

pub const BYTES: usize = 48;
pub const CONTROL_CLOCK_QUERY_LIMIT: u16 = 128;
pub const MAX_GAP: u16 = 1 << 0;
pub const MAX_REQUEST: u16 = 1 << 1;
pub const PARTIAL_GAP: u16 = 1 << 2;
pub const MISSING_CLOCK: u16 = 1 << 3;
pub const BACKWARD_CLOCK: u16 = 1 << 4;
pub const RANGE_OVERFLOW: u16 = 1 << 5;
pub const COUNT_OVERFLOW: u16 = 1 << 6;
pub const QUERY_LIMIT_REACHED: u16 = 1 << 7;
pub const IN_FLIGHT_AT_TERMINAL: u16 = 1 << 8;
pub const CONTROL_PATH_MISSING: u16 = 1 << 9;
pub const ORIGIN_MISSING: u16 = 1 << 10;
pub const CLOCK_QUERY_OVERLAP: u16 = 1 << 11;
pub const MAX_GAP_ORIGIN_VALID: u16 = 1 << 12;
pub const REQUEST_OVERLAP: u16 = 1 << 13;
pub const PARTIAL_CLOCK_VALID: u16 = 1 << 14;
pub const KNOWN_FLAGS: u16 = (1 << 15) - 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SummaryV3 {
    pub requests_started: u16,
    pub requests_returned: u16,
    pub completed_gaps: u16,
    pub control_entries_seen: u16,
    pub request_total_ms: u64,
    pub gap_total_ms: u64,
    pub max_gap_start_delta_ms: u32,
    pub max_gap_ms: u32,
    pub max_request_ms: u32,
    pub partial_gap_ms: u32,
    pub control_queries_added: u16,
    pub clocks_unavailable: u16,
    pub clocks_backward: u16,
    pub flags: u16,
}

impl SummaryV3 {
    pub fn valid_shape(self) -> bool {
        self.flags & !KNOWN_FLAGS == 0
            && self.requests_returned <= self.requests_started
            && self.completed_gaps <= self.requests_returned
            && self.completed_gaps <= self.control_queries_added
            && self.control_queries_added <= CONTROL_CLOCK_QUERY_LIMIT
            && (self.control_queries_added <= self.control_entries_seen
                || self.flags & COUNT_OVERFLOW != 0)
            && (self.flags & QUERY_LIMIT_REACHED == 0
                || self.control_queries_added == CONTROL_CLOCK_QUERY_LIMIT)
            && (self.flags & MAX_GAP != 0
                || (self.max_gap_start_delta_ms == 0
                    && self.max_gap_ms == 0
                    && self.gap_total_ms == 0))
            && ((self.completed_gaps != 0) == (self.flags & MAX_GAP != 0))
            && (self.flags & MAX_GAP_ORIGIN_VALID == 0 || self.flags & MAX_GAP != 0)
            && (self.flags & MAX_GAP_ORIGIN_VALID != 0 || self.max_gap_start_delta_ms == 0)
            && (self.flags & MAX_REQUEST != 0
                || (self.max_request_ms == 0 && self.request_total_ms == 0))
            && (self.flags & MAX_REQUEST == 0 || self.requests_returned != 0)
            && (self.flags & PARTIAL_GAP != 0 || self.partial_gap_ms == 0)
            && (self.flags & PARTIAL_CLOCK_VALID == 0 || self.flags & PARTIAL_GAP != 0)
            && (self.flags & PARTIAL_CLOCK_VALID != 0 || self.partial_gap_ms == 0)
            && (self.clocks_unavailable == 0 || self.flags & MISSING_CLOCK != 0)
            && (self.clocks_backward == 0 || self.flags & BACKWARD_CLOCK != 0)
            && u64::from(self.max_gap_ms) <= self.gap_total_ms
            && u64::from(self.max_request_ms) <= self.request_total_ms
    }
    pub fn complete_intervals_only(self) -> bool {
        self.valid_shape()
            && self.requests_started != 0
            && self.requests_started == self.requests_returned
            && self.requests_returned == self.completed_gaps
            && self.flags & (MAX_GAP | MAX_REQUEST) == (MAX_GAP | MAX_REQUEST)
            && self.flags & !(MAX_GAP | MAX_REQUEST | MAX_GAP_ORIGIN_VALID) == 0
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        for (i, n) in [
            self.requests_started,
            self.requests_returned,
            self.completed_gaps,
            self.control_entries_seen,
        ]
        .into_iter()
        .enumerate()
        {
            b[i * 2..i * 2 + 2].copy_from_slice(&n.to_le_bytes());
        }
        b[8..16].copy_from_slice(&self.request_total_ms.to_le_bytes());
        b[16..24].copy_from_slice(&self.gap_total_ms.to_le_bytes());
        for (i, n) in [
            self.max_gap_start_delta_ms,
            self.max_gap_ms,
            self.max_request_ms,
            self.partial_gap_ms,
        ]
        .into_iter()
        .enumerate()
        {
            b[24 + i * 4..28 + i * 4].copy_from_slice(&n.to_le_bytes());
        }
        for (i, n) in [
            self.control_queries_added,
            self.clocks_unavailable,
            self.clocks_backward,
            self.flags,
        ]
        .into_iter()
        .enumerate()
        {
            b[40 + i * 2..42 + i * 2].copy_from_slice(&n.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES {
            return None;
        }
        let u16at = |at| u16::from_le_bytes(b[at..at + 2].try_into().unwrap());
        let u32at = |at| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let u64at = |at| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let v = Self {
            requests_started: u16at(0),
            requests_returned: u16at(2),
            completed_gaps: u16at(4),
            control_entries_seen: u16at(6),
            request_total_ms: u64at(8),
            gap_total_ms: u64at(16),
            max_gap_start_delta_ms: u32at(24),
            max_gap_ms: u32at(28),
            max_request_ms: u32at(32),
            partial_gap_ms: u32at(36),
            control_queries_added: u16at(40),
            clocks_unavailable: u16at(42),
            clocks_backward: u16at(44),
            flags: u16at(46),
        };
        v.valid_shape().then_some(v)
    }
}

pub struct Probe {
    origin: Option<u64>,
    value: SummaryV3,
    pending_request: Option<(u32, Option<u64>)>,
    pending_return: Option<(u32, Option<u64>)>,
    pending_control: Option<u16>,
    pending_control_return: Option<(u32, Option<u64>)>,
}
impl Probe {
    pub const fn new(origin: Option<u64>) -> Self {
        Self {
            origin,
            value: SummaryV3 {
                requests_started: 0,
                requests_returned: 0,
                completed_gaps: 0,
                control_entries_seen: 0,
                request_total_ms: 0,
                gap_total_ms: 0,
                max_gap_start_delta_ms: 0,
                max_gap_ms: 0,
                max_request_ms: 0,
                partial_gap_ms: 0,
                control_queries_added: 0,
                clocks_unavailable: 0,
                clocks_backward: 0,
                flags: 0,
            },
            pending_request: None,
            pending_return: None,
            pending_control: None,
            pending_control_return: None,
        }
    }
    fn increment(&mut self, select: impl FnOnce(&mut SummaryV3) -> &mut u16) {
        let field = select(&mut self.value);
        if let Some(next) = field.checked_add(1) {
            *field = next;
        } else {
            self.value.flags |= COUNT_OVERFLOW;
        }
    }
    fn duration(&mut self, before: Option<u64>, after: Option<u64>) -> Option<u64> {
        let (Some(before), Some(after)) = (before, after) else {
            self.value.flags |= MISSING_CLOCK;
            return None;
        };
        let Some(delta) = after.checked_sub(before) else {
            self.increment(|s| &mut s.clocks_backward);
            self.value.flags |= BACKWARD_CLOCK;
            return None;
        };
        Some(delta)
    }
    fn note_clock(&mut self, clock: Option<u64>) {
        if clock.is_none() {
            self.increment(|s| &mut s.clocks_unavailable);
            self.value.flags |= MISSING_CLOCK;
        }
    }
    /// Reserve before the caller drops its collector guard and queries the
    /// actual clock. None consumes a reservation too; no repair/retry.
    pub fn reserve_control_entry(&mut self) -> Option<u16> {
        self.increment(|s| &mut s.control_entries_seen);
        if self.pending_return.is_none() {
            return None;
        }
        if self.value.control_queries_added == CONTROL_CLOCK_QUERY_LIMIT {
            self.value.flags |= QUERY_LIMIT_REACHED;
            return None;
        }
        if self.pending_control.is_some() {
            self.value.flags |= CLOCK_QUERY_OVERLAP;
            return None;
        }
        self.value.control_queries_added += 1;
        let token = self.value.control_queries_added;
        self.pending_control = Some(token);
        self.pending_control_return = self.pending_return;
        Some(token)
    }
    pub fn retain_control_entry(&mut self, token: u16, clock: Option<u64>) -> bool {
        if self.pending_control != Some(token) {
            return false;
        }
        self.pending_control = None;
        self.note_clock(clock);
        let selected = self.pending_control_return.take();
        if selected.is_some() && self.pending_return != selected {
            self.value.flags |= CLOCK_QUERY_OVERLAP;
            return true;
        }
        if let Some((_, before)) = selected {
            self.pending_return = None;
            if let Some(delta) = self.duration(before, clock) {
                let Ok(ms) = u32::try_from(delta) else {
                    self.value.flags |= RANGE_OVERFLOW;
                    return true;
                };
                let Some(total) = self.value.gap_total_ms.checked_add(delta) else {
                    self.value.flags |= RANGE_OVERFLOW;
                    return true;
                };
                self.value.gap_total_ms = total;
                self.increment(|s| &mut s.completed_gaps);
                if self.value.flags & MAX_GAP == 0 || ms > self.value.max_gap_ms {
                    self.value.max_gap_ms = ms;
                    self.value.flags |= MAX_GAP;
                    self.value.flags &= !MAX_GAP_ORIGIN_VALID;
                    self.value.max_gap_start_delta_ms = 0;
                    match before.zip(self.origin) {
                        None => self.value.flags |= ORIGIN_MISSING,
                        Some((at, origin)) => match at.checked_sub(origin) {
                            None => {
                                self.increment(|s| &mut s.clocks_backward);
                                self.value.flags |= BACKWARD_CLOCK;
                            }
                            Some(delta) => match u32::try_from(delta) {
                                Ok(n) => {
                                    self.value.max_gap_start_delta_ms = n;
                                    self.value.flags |= MAX_GAP_ORIGIN_VALID;
                                }
                                Err(_) => self.value.flags |= RANGE_OVERFLOW,
                            },
                        },
                    }
                }
            }
        }
        true
    }
    /// The shared original bootstrap clock, not another clock query.
    pub fn request_enter(&mut self, token: u32, clock: Option<u64>) {
        if self.pending_request.is_some() {
            self.value.flags |= REQUEST_OVERLAP;
            return;
        }
        if self.pending_return.take().is_some() {
            self.value.flags |= CONTROL_PATH_MISSING;
        }
        self.increment(|s| &mut s.requests_started);
        self.note_clock(clock);
        self.pending_request = Some((token, clock));
    }
    /// All Progressed/Deferred/Busy/Error returns remain requests, not a claim
    /// that the target executed on CPU or completed four syscalls.
    pub fn request_return(&mut self, token: u32, clock: Option<u64>) -> bool {
        let Some((expected, before)) = self.pending_request else {
            return false;
        };
        if expected != token {
            return false;
        }
        self.pending_request = None;
        self.increment(|s| &mut s.requests_returned);
        self.note_clock(clock);
        if let Some(delta) = self.duration(before, clock) {
            match (
                u32::try_from(delta),
                self.value.request_total_ms.checked_add(delta),
            ) {
                (Ok(ms), Some(total)) => {
                    self.value.request_total_ms = total;
                    self.value.max_request_ms = self.value.max_request_ms.max(ms);
                    self.value.flags |= MAX_REQUEST;
                }
                _ => self.value.flags |= RANGE_OVERFLOW,
            }
        }
        self.pending_return = Some((token, clock));
        true
    }
    pub fn snapshot(&self, end: Option<u64>) -> SummaryV3 {
        let mut v = self.value;
        if self.pending_request.is_some() || self.pending_control.is_some() {
            v.flags |= IN_FLIGHT_AT_TERMINAL;
        }
        if let Some((_, before)) = self.pending_return {
            v.flags |= PARTIAL_GAP;
            if end.is_none() {
                match v.clocks_unavailable.checked_add(1) {
                    Some(next) => v.clocks_unavailable = next,
                    None => v.flags |= COUNT_OVERFLOW,
                }
            }
            match before.zip(end) {
                None => v.flags |= MISSING_CLOCK,
                Some((before, end)) => match end.checked_sub(before) {
                    None => {
                        match v.clocks_backward.checked_add(1) {
                            Some(next) => v.clocks_backward = next,
                            None => v.flags |= COUNT_OVERFLOW,
                        }
                        v.flags |= BACKWARD_CLOCK;
                    }
                    Some(delta) => match u32::try_from(delta) {
                        Ok(ms) => {
                            v.partial_gap_ms = ms;
                            v.flags |= PARTIAL_CLOCK_VALID;
                        }
                        Err(_) => v.flags |= RANGE_OVERFLOW,
                    },
                },
            }
        }
        v
    }
}
