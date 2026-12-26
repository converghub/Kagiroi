//! Bounded observations of the existing parent control calls. Tracker loss
//! never changes socket/protocol decisions; no descriptor or effect is created.
use super::LifecycleV1;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Operation {
    Accept = 1,
    Peercred = 2,
    Delegate = 3,
}

/// Results are the existing libOS API classification, not reconstructed errno.
pub fn error_result(error: crate::Error) -> u32 {
    match error {
        crate::Error::WouldBlock => 1,
        crate::Error::InvalidArgument => 3,
        crate::Error::PermissionDenied => 4,
        crate::Error::NotFound => 5,
        crate::Error::IOError => 6,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressV1 {
    pub request_digest: [u8; 32],
    pub request_seq: u64,
    pub request_trace: u64,
    pub helper_pid: u32,
    /// 0: not entered; 1/2: accept entered/returned; 3/4: peercred;
    /// 5/6: delegation. Observing/Unknown never overwrites the last call stage.
    pub stage: u32,
    pub deadline_reached: bool,
    pub clock_observed: bool,
    pub loss_count: u32,
    pub observe_entries: u32,
    pub accept_entered: u32,
    pub accept_returned: u32,
    pub accept_would_block: u32,
    pub accept_accepted: u32,
    pub peercred_entered: u32,
    pub peercred_returned: u32,
    pub delegate_entered: u32,
    pub delegate_returned: u32,
    /// 0 unobserved, 1 WouldBlock, 2 success, 3..6 typed API error,
    /// 7 peer mismatch, 8 non-exact delegation write.
    pub accept_result: u32,
    pub peercred_result: u32,
    pub delegate_result: u32,
    pub first_error_operation: u32,
    pub first_error_result: u32,
    /// Values from the owner's already required clock/deadline evaluation.
    pub last_observe_ms: u64,
    pub deadline_ms: u64,
}

impl ProgressV1 {
    pub const BYTES: usize = 160;

    pub fn new(lifecycle: LifecycleV1) -> Option<Self> {
        lifecycle.valid().then(|| Self {
            request_digest: Sha256::digest(lifecycle.request.encode()).into(),
            request_seq: lifecycle.request_seq,
            request_trace: lifecycle.request_trace,
            helper_pid: lifecycle.helper_pid,
            stage: 0,
            deadline_reached: false,
            clock_observed: false,
            loss_count: 0,
            observe_entries: 0,
            accept_entered: 0,
            accept_returned: 0,
            accept_would_block: 0,
            accept_accepted: 0,
            peercred_entered: 0,
            peercred_returned: 0,
            delegate_entered: 0,
            delegate_returned: 0,
            accept_result: 0,
            peercred_result: 0,
            delegate_result: 0,
            first_error_operation: 0,
            first_error_result: 0,
            last_observe_ms: 0,
            deadline_ms: 0,
        })
    }

    fn bump(counter: &mut u32, loss: &mut u32) {
        if let Some(next) = counter.checked_add(1) {
            *counter = next;
        } else {
            *loss = loss.saturating_add(1);
        }
    }

    pub fn observe_entered(&mut self) {
        Self::bump(&mut self.observe_entries, &mut self.loss_count);
    }

    pub fn observe_clock(&mut self, now: u64, deadline: u64) {
        self.clock_observed = true;
        self.last_observe_ms = now;
        self.deadline_ms = deadline;
        self.deadline_reached |= now >= deadline;
    }

    pub fn entered(&mut self, operation: Operation) {
        let (entered, returned) = match operation {
            Operation::Accept => (&mut self.accept_entered, self.accept_returned),
            Operation::Peercred => (&mut self.peercred_entered, self.peercred_returned),
            Operation::Delegate => (&mut self.delegate_entered, self.delegate_returned),
        };
        if *entered != returned {
            self.loss_count = self.loss_count.saturating_add(1);
        }
        Self::bump(entered, &mut self.loss_count);
        self.stage = operation as u32 * 2 - 1;
    }

    pub fn returned(&mut self, operation: Operation, result: u32) {
        let (entered, returned, last) = match operation {
            Operation::Accept => (
                self.accept_entered,
                &mut self.accept_returned,
                &mut self.accept_result,
            ),
            Operation::Peercred => (
                self.peercred_entered,
                &mut self.peercred_returned,
                &mut self.peercred_result,
            ),
            Operation::Delegate => (
                self.delegate_entered,
                &mut self.delegate_returned,
                &mut self.delegate_result,
            ),
        };
        if entered.checked_sub(*returned) != Some(1) || self.stage != operation as u32 * 2 - 1 {
            self.loss_count = self.loss_count.saturating_add(1);
        }
        Self::bump(returned, &mut self.loss_count);
        *last = result;
        self.stage = operation as u32 * 2;
        if operation == Operation::Accept {
            if result == 1 {
                Self::bump(&mut self.accept_would_block, &mut self.loss_count);
            } else if result == 2 {
                Self::bump(&mut self.accept_accepted, &mut self.loss_count);
            }
        }
        if result != 2
            && !(operation == Operation::Accept && result == 1)
            && self.first_error_operation == 0
        {
            self.first_error_operation = operation as u32;
            self.first_error_result = result;
        }
    }

    pub fn matches(&self, lifecycle: LifecycleV1) -> bool {
        self.valid()
            && lifecycle.valid()
            && self.request_seq == lifecycle.request_seq
            && self.request_trace == lifecycle.request_trace
            && self.helper_pid == lifecycle.helper_pid
            && self.request_digest == <[u8; 32]>::from(Sha256::digest(lifecycle.request.encode()))
    }

    pub fn valid(&self) -> bool {
        let result_valid = |operation, result| match operation {
            1 => result <= 6,
            2 => result <= 7,
            3 => result <= 6 || result == 8,
            _ => false,
        };
        self.request_digest != [0; 32]
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && super::helper_pid_valid(self.helper_pid)
            && self.stage <= 6
            && if self.clock_observed {
                self.observe_entries != 0
                    && self.deadline_ms != 0
                    && (!self.deadline_reached || self.last_observe_ms >= self.deadline_ms)
            } else {
                self.last_observe_ms == 0 && !self.deadline_reached
            }
            && result_valid(1, self.accept_result)
            && result_valid(2, self.peercred_result)
            && result_valid(3, self.delegate_result)
            && ((self.first_error_operation == 0 && self.first_error_result == 0)
                || (result_valid(self.first_error_operation, self.first_error_result)
                    && self.first_error_result != 0
                    && self.first_error_result != 2
                    && !(self.first_error_operation == 1 && self.first_error_result == 1)))
            && (self.loss_count != 0
                || (self.accept_returned <= self.accept_entered
                    && self.accept_entered <= self.observe_entries
                    && self.accept_entered - self.accept_returned <= 1
                    && self.accept_would_block <= self.accept_returned
                    && self.accept_accepted <= 1
                    && self.accept_accepted <= self.accept_returned - self.accept_would_block
                    && self.peercred_returned <= self.peercred_entered
                    && self.peercred_entered <= self.accept_accepted
                    && self.delegate_returned <= self.delegate_entered
                    && self.delegate_entered
                        <= u32::from(self.peercred_returned == 1 && self.peercred_result == 2)
                    && (self.accept_returned == 0) == (self.accept_result == 0)
                    && (self.peercred_returned == 0) == (self.peercred_result == 0)
                    && (self.delegate_returned == 0) == (self.delegate_result == 0)
                    && match self.stage {
                        0 => {
                            self.accept_entered == 0
                                && self.peercred_entered == 0
                                && self.delegate_entered == 0
                        }
                        1 => {
                            self.accept_returned.checked_add(1) == Some(self.accept_entered)
                                && self.peercred_entered == 0
                                && self.delegate_entered == 0
                        }
                        2 => {
                            self.accept_returned > 0
                                && self.accept_returned == self.accept_entered
                                && self.peercred_entered == 0
                                && self.delegate_entered == 0
                        }
                        3 => {
                            self.peercred_entered == 1
                                && self.peercred_returned == 0
                                && self.accept_result == 2
                                && self.delegate_entered == 0
                        }
                        4 => {
                            self.peercred_returned == 1
                                && self.accept_result == 2
                                && self.delegate_entered == 0
                        }
                        5 => self.delegate_entered == 1 && self.delegate_returned == 0,
                        6 => self.delegate_returned == 1,
                        _ => false,
                    }))
    }

    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::BYTES];
        super::put16(&mut b, 0, 1);
        super::put16(&mut b, 2, Self::BYTES as u16);
        super::put32(&mut b, 4, self.stage);
        b[8..40].copy_from_slice(&self.request_digest);
        super::put64(&mut b, 40, self.request_seq);
        super::put64(&mut b, 48, self.request_trace);
        super::put32(&mut b, 56, self.helper_pid);
        super::put32(
            &mut b,
            60,
            u32::from(self.deadline_reached) | (u32::from(self.clock_observed) << 1),
        );
        for (i, value) in [
            self.loss_count,
            self.observe_entries,
            self.accept_entered,
            self.accept_returned,
            self.accept_would_block,
            self.accept_accepted,
            self.peercred_entered,
            self.peercred_returned,
            self.delegate_entered,
            self.delegate_returned,
            self.accept_result,
            self.peercred_result,
            self.delegate_result,
            self.first_error_operation,
            self.first_error_result,
        ]
        .into_iter()
        .enumerate()
        {
            super::put32(&mut b, 64 + i * 4, value);
        }
        super::put64(&mut b, 128, self.last_observe_ms);
        super::put64(&mut b, 136, self.deadline_ms);
        Some(b)
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || super::word16(b, 0) != 1
            || super::word16(b, 2) as usize != Self::BYTES
            || super::word32(b, 60) > 3
            || b[124..128] != [0; 4]
            || b[144..] != [0; 16]
        {
            return None;
        }
        let value = Self {
            request_digest: b[8..40].try_into().ok()?,
            request_seq: super::word64(b, 40),
            request_trace: super::word64(b, 48),
            helper_pid: super::word32(b, 56),
            stage: super::word32(b, 4),
            deadline_reached: super::word32(b, 60) & 1 != 0,
            clock_observed: super::word32(b, 60) & 2 != 0,
            loss_count: super::word32(b, 64),
            observe_entries: super::word32(b, 68),
            accept_entered: super::word32(b, 72),
            accept_returned: super::word32(b, 76),
            accept_would_block: super::word32(b, 80),
            accept_accepted: super::word32(b, 84),
            peercred_entered: super::word32(b, 88),
            peercred_returned: super::word32(b, 92),
            delegate_entered: super::word32(b, 96),
            delegate_returned: super::word32(b, 100),
            accept_result: super::word32(b, 104),
            peercred_result: super::word32(b, 108),
            delegate_result: super::word32(b, 112),
            first_error_operation: super::word32(b, 116),
            first_error_result: super::word32(b, 120),
            last_observe_ms: super::word64(b, 128),
            deadline_ms: super::word64(b, 136),
        };
        value.valid().then_some(value)
    }
}
