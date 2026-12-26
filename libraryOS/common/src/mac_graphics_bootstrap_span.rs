//! Two fixed diagnostic samples of one exact GTK bootstrap exchange.
//! Elapsed scheduler clocks are not CPU time or dispatch guarantees.
pub const BYTES: usize = 192;

/// Share the existing query only within the enrolled observation scope.
pub fn scoped_clock(wanted: bool, query: impl FnOnce() -> Option<u64>) -> Option<u64> {
    if wanted { query() } else { None }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interval {
    pub ordinal: u32,
    pub progress_pid: u32,
    pub result: u32,
    pub flags: u32,
    pub start: u64,
    pub returned: u64,
    pub next_start: u64,
}
impl Interval {
    pub fn handoff_ms(self) -> Option<u64> {
        (self.flags & 3 == 3).then_some(())?;
        self.returned.checked_sub(self.start)
    }
    pub fn gap_ms(self) -> Option<u64> {
        (self.flags & 6 == 6).then_some(())?;
        self.next_start.checked_sub(self.returned)
    }
    fn valid(self) -> bool {
        if self.ordinal == 0 {
            return self == Self::default();
        }
        self.progress_pid != 0
            && self.result <= 5
            && self.flags & !7 == 0
            && (self.flags & 1 != 0 || self.start == 0)
            && (self.flags & 2 != 0 || self.returned == 0)
            && (self.flags & 4 != 0 || self.next_start == 0)
            && (self.result != 0 || self.flags & 2 == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub pid: u32,
    pub seq: u64,
    pub trace: u64,
    /// bit0 terminal freeze; bit1 aggregate overflow.
    pub flags: u32,
    pub started: u32,
    pub returned: u32,
    pub gaps: u32,
    pub clock_unavailable: u32,
    pub backward: u32,
    pub loss: u32,
    pub total_handoff_ms: u64,
    pub total_gap_ms: u64,
    pub partial_ordinal: u32,
    /// bit0 return clock, bit1 existing terminal clock. Never a completed gap.
    pub partial_flags: u32,
    pub partial_return: u64,
    pub partial_end: u64,
    pub clock_samples: u32,
    pub first: Interval,
    pub max_gap: Interval,
}
impl Snapshot {
    pub fn matches(self, pid: u32, seq: u64, trace: u64) -> bool {
        (self.pid, self.seq, self.trace) == (pid, seq, trace)
    }
    pub fn partial_ms(self) -> Option<u64> {
        (self.partial_flags == 3).then_some(())?;
        self.partial_end.checked_sub(self.partial_return)
    }
    pub fn valid(self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.seq != 0
            && self.trace != 0
            && self.trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && self.flags & !3 == 0
            && self.returned <= self.started
            && self.gaps <= self.returned
            && self.gaps < self.started.max(1)
            && self.first.valid()
            && self.max_gap.valid()
            && (self.started == 0) == (self.first.ordinal == 0)
            && (self.first.ordinal == 0 || self.first.ordinal == 1)
            && self.max_gap.ordinal <= self.started
            && (self.max_gap.ordinal == 0
                || (self.max_gap.result != 0 && self.max_gap.gap_ms().is_some()))
            && self.partial_flags & !3 == 0
            && self.partial_ordinal <= self.started
            && (self.partial_ordinal == 0
                || (self.flags & 1 != 0 && self.partial_ordinal == self.started))
            && (self.partial_ordinal != 0
                || (self.partial_flags == 0 && self.partial_return == 0 && self.partial_end == 0))
            && (self.partial_flags & 1 != 0 || self.partial_return == 0)
            && (self.partial_flags & 2 != 0 || self.partial_end == 0)
    }
    pub fn encode(self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(b"KGHB\x01\x00\xc0\x00");
        for (o, v) in [
            (8, self.pid),
            (12, self.flags),
            (32, self.started),
            (36, self.returned),
            (40, self.gaps),
            (44, self.clock_unavailable),
            (48, self.backward),
            (52, self.loss),
            (72, self.partial_ordinal),
            (76, self.partial_flags),
            (96, self.clock_samples),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (16, self.seq),
            (24, self.trace),
            (56, self.total_handoff_ms),
            (64, self.total_gap_ms),
            (80, self.partial_return),
            (88, self.partial_end),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (o, r) in [(112, self.first), (152, self.max_gap)] {
            for (i, v) in [r.ordinal, r.progress_pid, r.result, r.flags]
                .into_iter()
                .enumerate()
            {
                b[o + i * 4..o + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            for (i, v) in [r.start, r.returned, r.next_start].into_iter().enumerate() {
                b[o + 16 + i * 8..o + 24 + i * 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || b[..8] != *b"KGHB\x01\x00\xc0\x00"
            || b[100..112].iter().any(|x| *x != 0)
        {
            return None;
        }
        let u32at = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64at = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let row = |o| Interval {
            ordinal: u32at(o),
            progress_pid: u32at(o + 4),
            result: u32at(o + 8),
            flags: u32at(o + 12),
            start: u64at(o + 16),
            returned: u64at(o + 24),
            next_start: u64at(o + 32),
        };
        let s = Self {
            pid: u32at(8),
            seq: u64at(16),
            trace: u64at(24),
            flags: u32at(12),
            started: u32at(32),
            returned: u32at(36),
            gaps: u32at(40),
            clock_unavailable: u32at(44),
            backward: u32at(48),
            loss: u32at(52),
            total_handoff_ms: u64at(56),
            total_gap_ms: u64at(64),
            partial_ordinal: u32at(72),
            partial_flags: u32at(76),
            partial_return: u64at(80),
            partial_end: u64at(88),
            clock_samples: u32at(96),
            first: row(112),
            max_gap: row(152),
        };
        s.valid().then_some(s)
    }
}

pub struct Probe {
    value: Snapshot,
    pending: Option<Interval>,
}
impl Probe {
    pub fn new(pid: u32, seq: u64, trace: u64) -> Option<Self> {
        let value = Snapshot {
            pid,
            seq,
            trace,
            flags: 0,
            started: 0,
            returned: 0,
            gaps: 0,
            clock_unavailable: 0,
            backward: 0,
            loss: 0,
            total_handoff_ms: 0,
            total_gap_ms: 0,
            partial_ordinal: 0,
            partial_flags: 0,
            partial_return: 0,
            partial_end: 0,
            clock_samples: 0,
            first: Interval::default(),
            max_gap: Interval::default(),
        };
        value.valid().then_some(Self {
            value,
            pending: None,
        })
    }
    pub fn wants(&self, target: u32) -> bool {
        self.value.flags & 1 == 0 && target == self.value.pid
    }
    fn count(&mut self, which: u8) {
        let n = match which {
            0 => &mut self.value.started,
            1 => &mut self.value.returned,
            2 => &mut self.value.gaps,
            3 => &mut self.value.clock_unavailable,
            4 => &mut self.value.backward,
            5 => &mut self.value.clock_samples,
            _ => &mut self.value.loss,
        };
        if let Some(v) = n.checked_add(1) {
            *n = v;
        } else {
            self.value.flags |= 2;
        }
    }
    fn elapsed(&mut self, a: Option<u64>, b: Option<u64>) -> Option<u64> {
        let (Some(a), Some(b)) = (a, b) else {
            self.count(3);
            return None;
        };
        let Some(d) = b.checked_sub(a) else {
            self.count(4);
            return None;
        };
        Some(d)
    }
    fn add(&mut self, handoff: bool, n: u64) {
        if self.value.flags & 2 != 0 {
            return;
        }
        let total = if handoff {
            &mut self.value.total_handoff_ms
        } else {
            &mut self.value.total_gap_ms
        };
        if let Some(v) = total.checked_add(n) {
            *total = v;
        } else {
            *total = 0;
            self.value.flags |= 2;
        }
    }
    pub fn enter(&mut self, target: u32, progress: u32, clock: Option<u64>) -> Option<u32> {
        if !self.wants(target) || progress == 0 {
            return None;
        }
        self.count(5);
        if let Some(mut r) = self.pending.take() {
            if r.result == 0 {
                self.count(6);
            } else {
                self.count(2);
            }
            if let Some(t) = clock {
                r.flags |= 4;
                r.next_start = t;
            }
            let gap = self.elapsed((r.flags & 2 != 0).then_some(r.returned), clock);
            if r.ordinal == 1 {
                self.value.first = r;
            }
            if let Some(d) = gap {
                self.add(false, d);
                if self.value.max_gap.ordinal == 0 || d > self.value.max_gap.gap_ms().unwrap_or(0) {
                    self.value.max_gap = r;
                }
            }
        }
        self.count(0);
        let r = Interval {
            ordinal: self.value.started,
            progress_pid: progress,
            result: 0,
            flags: u32::from(clock.is_some()),
            start: clock.unwrap_or(0),
            returned: 0,
            next_start: 0,
        };
        if r.ordinal == 1 {
            self.value.first = r;
        }
        self.pending = Some(r);
        Some(r.ordinal)
    }
    pub fn wants_return(&self, ordinal: u32) -> bool {
        self.value.flags & 1 == 0
            && self
                .pending
                .is_some_and(|r| r.ordinal == ordinal && r.result == 0)
    }
    pub fn returned(&mut self, ordinal: u32, result: u32, clock: Option<u64>) {
        if !self.wants_return(ordinal) || !(1..=5).contains(&result) {
            return;
        }
        let Some(mut r) = self.pending.take() else {
            return;
        };
        if r.result != 0 {
            self.count(6);
            self.pending = Some(r);
            return;
        }
        self.count(5);
        self.count(1);
        r.result = result;
        if let Some(t) = clock {
            r.flags |= 2;
            r.returned = t;
        }
        if let Some(d) = self.elapsed((r.flags & 1 != 0).then_some(r.start), clock) {
            self.add(true, d);
        }
        if r.ordinal == 1 {
            self.value.first = r;
        }
        self.pending = Some(r);
    }
    pub fn freeze(&mut self, end: Option<u64>) -> Snapshot {
        if self.value.flags & 1 != 0 {
            return self.value;
        }
        if let Some(r) = self.pending {
            self.value.partial_ordinal = r.ordinal;
            if r.result != 0 && r.flags & 2 != 0 {
                self.value.partial_flags |= 1;
                self.value.partial_return = r.returned;
            }
            if let Some(t) = end {
                self.value.partial_flags |= 2;
                self.value.partial_end = t;
            }
            let _ = self.elapsed(
                (self.value.partial_flags & 1 != 0).then_some(self.value.partial_return),
                end,
            );
        }
        self.value.flags |= 1;
        self.value
    }
}
