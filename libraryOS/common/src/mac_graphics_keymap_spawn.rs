//! One enrolled keymap exchange. These bounded observations never create a
//! process, advance a soft clock, or turn a deadline into successful delivery.
use super::RequestV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressV1 {
    pub scope_digest: [u8; 32],
    pub nonce: u64,
    pub gtk_pid: u32,
    pub client: u32,
    pub keyboard: u32,
    /// 1 queued, 2 actual request publication, 3 actual response admitted.
    pub phase: u32,
    pub seq: u64,
    pub trace: u64,
    pub helper_pid: u32,
    /// 0 none, 1 original deadline, 2 another original owner failure.
    pub first_failure: u32,
    pub queued_ms: u64,
    pub deadline_ms: u64,
    pub observe_ms: u64,
    /// Scheduler-clock samples: bit0 tick start, bit1 tick end, bit2 handoff
    /// start, bit3 handoff end, bit4 response admission. Missing is not time 0.
    pub clock_flags: u32,
    pub loss_count: u32,
    pub tick_started: u32,
    pub tick_finished: u32,
    pub handoff_started: u32,
    pub handoff_finished: u32,
    pub observes: u32,
    pub admissions: u32,
    pub tick_start_ms: u64,
    pub tick_end_ms: u64,
    pub handoff_start_ms: u64,
    pub handoff_end_ms: u64,
    pub admission_ms: u64,
    pub target_pid: u32,
    pub progress_pid: u32,
    /// 0 unreturned, 1 progressed, 2 deferred, 3 backpressured, 4 rejected,
    /// 5 API error. It is the existing API result, not scheduler proof.
    pub handoff_result: u32,
    pub queue_clock_observed: bool,
    pub observe_clock_observed: bool,
}

impl ProgressV1 {
    pub const BYTES: usize = 208;
    pub fn new(r: RequestV1) -> Option<Self> {
        r.valid().then_some(Self {
            scope_digest: r.run_scope_digest,
            nonce: r.request_nonce,
            gtk_pid: r.gtk_pid,
            client: r.client_tag,
            keyboard: r.keyboard_object,
            phase: 1,
            seq: 0,
            trace: 0,
            helper_pid: 0,
            first_failure: 0,
            queued_ms: 0,
            deadline_ms: 0,
            observe_ms: 0,
            clock_flags: 0,
            loss_count: 0,
            tick_started: 0,
            tick_finished: 0,
            handoff_started: 0,
            handoff_finished: 0,
            observes: 0,
            admissions: 0,
            tick_start_ms: 0,
            tick_end_ms: 0,
            handoff_start_ms: 0,
            handoff_end_ms: 0,
            admission_ms: 0,
            target_pid: 0,
            progress_pid: 0,
            handoff_result: 0,
            queue_clock_observed: false,
            observe_clock_observed: false,
        })
    }
    fn bump(&mut self, which: u32) {
        let counter = match which {
            0 => &mut self.tick_started,
            1 => &mut self.tick_finished,
            2 => &mut self.handoff_started,
            3 => &mut self.handoff_finished,
            _ => &mut self.observes,
        };
        if let Some(n) = counter.checked_add(1) {
            *counter = n;
        } else {
            self.loss_count = self.loss_count.saturating_add(1);
        }
    }
    fn sample(&mut self, bit: u32, clock: Option<u64>) -> u64 {
        self.clock_flags &= !(1 << bit);
        match clock {
            Some(v) => {
                self.clock_flags |= 1 << bit;
                v
            }
            None => 0,
        }
    }
    pub fn queued(&mut self, now: u64, deadline: u64) {
        self.queue_clock_observed = true;
        self.queued_ms = now;
        self.deadline_ms = deadline;
    }
    pub fn published(&mut self, seq: u64, trace: u64) {
        if self.first_failure != 0 {
            return;
        }
        self.phase = 2;
        self.seq = seq;
        self.trace = trace;
    }
    pub fn admitted(&mut self, pid: u32, clock: Option<u64>) {
        if self.first_failure != 0 {
            return;
        }
        self.phase = 3;
        self.helper_pid = pid;
        self.admissions = 1;
        self.admission_ms = self.sample(4, clock);
    }
    pub fn observe(&mut self, now: u64) {
        if self.first_failure != 0 {
            return;
        }
        self.bump(4);
        self.observe_clock_observed = true;
        self.observe_ms = now;
    }
    pub fn failed(&mut self, deadline: bool) {
        if self.first_failure == 0 {
            self.first_failure = if deadline { 1 } else { 2 };
        }
    }
    pub fn tick_enter(&mut self, clock: Option<u64>) {
        if self.first_failure != 0 || self.phase == 3 {
            return;
        }
        if self.tick_started != self.tick_finished {
            self.loss_count = self.loss_count.saturating_add(1);
        }
        self.bump(0);
        self.tick_start_ms = self.sample(0, clock);
        self.clock_flags &= !2;
        self.tick_end_ms = 0;
    }
    pub fn wants_tick_clock(&self, entered: bool) -> bool {
        self.first_failure == 0
            && if entered {
                self.phase != 3
            } else {
                self.tick_started != self.tick_finished
            }
    }
    pub fn wants_handoff_clock(&self) -> bool {
        self.first_failure == 0 && self.phase != 3
    }
    pub fn matches_handoff(&self, token: Self) -> bool {
        (
            self.scope_digest,
            self.nonce,
            self.gtk_pid,
            self.client,
            self.keyboard,
            self.seq,
            self.trace,
            self.handoff_started,
        ) == (
            token.scope_digest,
            token.nonce,
            token.gtk_pid,
            token.client,
            token.keyboard,
            token.seq,
            token.trace,
            token.handoff_started,
        ) && self.first_failure == 0
            && self.handoff_started != self.handoff_finished
    }
    pub fn tick_exit(&mut self, clock: Option<u64>) {
        if self.first_failure != 0 || self.tick_started == self.tick_finished {
            return;
        }
        self.bump(1);
        self.tick_end_ms = self.sample(1, clock);
    }
    pub fn handoff_enter(&mut self, target: u32, progress: u32, clock: Option<u64>) {
        if self.first_failure != 0 || self.phase == 3 {
            return;
        }
        if self.handoff_started != self.handoff_finished {
            self.loss_count = self.loss_count.saturating_add(1);
        }
        self.bump(2);
        self.target_pid = target;
        self.progress_pid = progress;
        self.handoff_start_ms = self.sample(2, clock);
        self.clock_flags &= !8;
        self.handoff_end_ms = 0;
        self.handoff_result = 0;
    }
    pub fn handoff_exit(&mut self, result: u32, clock: Option<u64>) {
        if self.first_failure != 0 || self.handoff_started == self.handoff_finished {
            return;
        }
        self.bump(3);
        self.handoff_result = result;
        self.handoff_end_ms = self.sample(3, clock);
    }
    pub fn valid(&self) -> bool {
        self.scope_digest != [0; 32]
            && self.nonce != 0
            && abi::proc::is_dynamic_pid_v1(self.gtk_pid)
            && self.client != 0
            && self.keyboard != 0
            && matches!(self.phase, 1..=3)
            && self.first_failure <= 2
            && self.clock_flags & !31 == 0
            && self.handoff_result <= 5
            && (self.queue_clock_observed || (self.queued_ms == 0 && self.deadline_ms == 0))
            && (!self.queue_clock_observed || self.deadline_ms > self.queued_ms)
            && (self.observe_clock_observed || self.observe_ms == 0)
            && (self.observe_clock_observed == (self.observes != 0))
            && self.tick_finished <= self.tick_started
            && self.handoff_finished <= self.handoff_started
            && (self.loss_count != 0
                || (self.tick_started - self.tick_finished <= 1
                    && self.handoff_started - self.handoff_finished <= 1))
            && (self.tick_started != 0
                || (self.tick_start_ms == 0 && self.tick_end_ms == 0 && self.clock_flags & 3 == 0))
            && (self.handoff_started != 0
                || (self.target_pid == 0
                    && self.progress_pid == 0
                    && self.handoff_start_ms == 0
                    && self.handoff_end_ms == 0
                    && self.handoff_result == 0
                    && self.clock_flags & 12 == 0))
            && (self.handoff_started == 0
                || (abi::proc::is_dynamic_pid_v1(self.target_pid)
                    && abi::proc::is_dynamic_pid_v1(self.progress_pid)))
            && (self.clock_flags & 1 != 0 || self.tick_start_ms == 0)
            && (self.clock_flags & 2 != 0 || self.tick_end_ms == 0)
            && (self.clock_flags & 4 != 0 || self.handoff_start_ms == 0)
            && (self.clock_flags & 8 != 0 || self.handoff_end_ms == 0)
            && (self.clock_flags & 16 != 0 || self.admission_ms == 0)
            && match self.phase {
                1 => {
                    self.seq == 0
                        && self.trace == 0
                        && self.helper_pid == 0
                        && self.admissions == 0
                        && self.clock_flags & 16 == 0
                }
                2 => {
                    self.seq != 0
                        && self.trace != 0
                        && self.trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
                        && self.helper_pid == 0
                        && self.admissions == 0
                        && self.clock_flags & 16 == 0
                }
                3 => {
                    self.seq != 0
                        && self.trace != 0
                        && self.trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
                        && abi::proc::is_dynamic_pid_v1(self.helper_pid)
                        && self.helper_pid != self.gtk_pid
                        && self.admissions == 1
                }
                _ => false,
            }
    }
    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::BYTES];
        b[..2].copy_from_slice(&1u16.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        b[8..40].copy_from_slice(&self.scope_digest);
        for (at, v) in [
            (4, self.phase),
            (48, self.gtk_pid),
            (52, self.client),
            (56, self.keyboard),
            (60, self.helper_pid),
            (80, self.first_failure),
            (84, self.clock_flags),
            (88, self.loss_count),
            (92, self.tick_started),
            (96, self.tick_finished),
            (100, self.handoff_started),
            (104, self.handoff_finished),
            (108, self.observes),
            (112, self.admissions),
            (176, self.target_pid),
            (180, self.progress_pid),
            (184, self.handoff_result),
            (
                188,
                u32::from(self.queue_clock_observed)
                    | (u32::from(self.observe_clock_observed) << 1),
            ),
        ] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (at, v) in [
            (40, self.nonce),
            (64, self.seq),
            (72, self.trace),
            (120, self.queued_ms),
            (128, self.deadline_ms),
            (136, self.observe_ms),
            (144, self.tick_start_ms),
            (152, self.tick_end_ms),
            (160, self.handoff_start_ms),
            (168, self.handoff_end_ms),
            (192, self.admission_ms),
        ] {
            b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..2] != 1u16.to_le_bytes()
            || b[2..4] != (Self::BYTES as u16).to_le_bytes()
            || b[116..120] != [0; 4]
            || b[200..208] != [0; 8]
        {
            return None;
        }
        let word = |at| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let wide = |at| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        if word(188) & !3 != 0 {
            return None;
        }
        let p = Self {
            scope_digest: b[8..40].try_into().ok()?,
            nonce: wide(40),
            gtk_pid: word(48),
            client: word(52),
            keyboard: word(56),
            phase: word(4),
            helper_pid: word(60),
            seq: wide(64),
            trace: wide(72),
            first_failure: word(80),
            clock_flags: word(84),
            loss_count: word(88),
            tick_started: word(92),
            tick_finished: word(96),
            handoff_started: word(100),
            handoff_finished: word(104),
            observes: word(108),
            admissions: word(112),
            queued_ms: wide(120),
            deadline_ms: wide(128),
            observe_ms: wide(136),
            tick_start_ms: wide(144),
            tick_end_ms: wide(152),
            handoff_start_ms: wide(160),
            handoff_end_ms: wide(168),
            target_pid: word(176),
            progress_pid: word(180),
            handoff_result: word(184),
            queue_clock_observed: word(188) & 1 != 0,
            observe_clock_observed: word(188) & 2 != 0,
            admission_ms: wide(192),
        };
        p.valid().then_some(p)
    }
}
