//! One fixed enrolled keymap owner. Data alone never proves a socket write.
use abi::spawn::{
    SPAWN_REASON_NONE, SPAWN_RESP_STATUS_OK, SPAWN_TRACE_ID_VALUE_MASK, SpawnResponseV2,
};
use libos_common::mac_graphics_keymap::{LifecycleV1, OutcomeV1, RequestV1};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Empty,
    Queued,
    Published,
    Spawned,
    Delegating,
    Delegated,
    Outcome,
    Closed,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub request: RequestV1,
    pub request_seq: u64,
    pub request_trace: u64,
    pub helper_pid: u32,
    pub outcome: OutcomeV1,
    pub exit_status: i32,
}
pub(crate) struct Owner {
    pub phase: Phase,
    pub request: Option<RequestV1>,
    pub request_seq: u64,
    pub request_trace: u64,
    pub helper_pid: Option<u32>,
    pub outcome: Option<OutcomeV1>,
    pub lifecycle: Option<LifecycleV1>,
    pub control_progress: Option<libos_common::mac_graphics_keymap::control::ProgressV1>,
    pub error: Option<&'static str>,
    pub spawn_progress: Option<libos_common::mac_graphics_keymap::spawn::ProgressV1>,
}
impl Owner {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Empty,
            request: None,
            request_seq: 0,
            request_trace: 0,
            helper_pid: None,
            outcome: None,
            lifecycle: None,
            control_progress: None,
            error: None,
            spawn_progress: None,
        }
    }
    pub fn fail<T>(&mut self, stage: &'static str) -> Result<T, ()> {
        if self.error.is_none() {
            if let Some(p) = self.spawn_progress.as_mut() {
                p.failed(stage == "deadline");
            }
        }
        self.error.get_or_insert(stage);
        self.phase = Phase::Unknown;
        Err(())
    }
    pub fn queue(&mut self, r: RequestV1) -> Result<(), ()> {
        if self.phase != Phase::Empty || !r.valid() {
            return self.fail("request");
        }
        self.request = Some(r);
        self.spawn_progress = libos_common::mac_graphics_keymap::spawn::ProgressV1::new(r);
        self.phase = Phase::Queued;
        Ok(())
    }
    pub fn deadline(&mut self, now: u64, budget: u64) -> Result<u64, ()> {
        if self.phase == Phase::Unknown {
            return Err(());
        }
        match now.checked_add(budget) {
            Some(v) => Ok(v),
            None => self.fail("deadline_overflow"),
        }
    }
    pub fn before_publish(&mut self, trace: u64) -> Result<(), ()> {
        if self.phase != Phase::Queued || trace == 0 || trace & !SPAWN_TRACE_ID_VALUE_MASK != 0 {
            return self.fail("publication_identity");
        }
        Ok(())
    }
    pub fn retain_actual_publication(&mut self, trace: u64, seq: u64) {
        if self.published(trace, seq).is_err() {
            self.request_seq = seq;
            self.request_trace = trace;
        }
    }
    pub fn published(&mut self, trace: u64, seq: u64) -> Result<(), ()> {
        if self.phase != Phase::Queued
            || trace == 0
            || trace & !SPAWN_TRACE_ID_VALUE_MASK != 0
            || seq == 0
        {
            return self.fail("publication");
        }
        self.request_seq = seq;
        self.request_trace = trace;
        self.phase = Phase::Published;
        if let Some(p) = self.spawn_progress.as_mut() {
            p.published(seq, trace);
        }
        Ok(())
    }
    pub fn accepted(
        &mut self,
        trace: u64,
        response: SpawnResponseV2,
        now: u64,
        deadline: u64,
    ) -> Result<(), ()> {
        if self.phase == Phase::Published && now >= deadline {
            if let Some(p) = self.spawn_progress.as_mut() {
                p.observe(now);
            }
            return self.fail("deadline");
        }
        if self.phase != Phase::Published
            || trace != self.request_trace
            || response.req_seq != self.request_seq
            || response.status != SPAWN_RESP_STATUS_OK
            || response.reason != SPAWN_REASON_NONE
            || response.cap_count != 0
            || !abi::proc::is_dynamic_pid_v1(response.pid)
            || self.request.is_some_and(|r| r.gtk_pid == response.pid)
        {
            return self.fail("spawn_response");
        }
        let Some(request) = self.request else {
            return self.fail("spawn_response");
        };
        self.helper_pid = Some(response.pid);
        self.lifecycle = Some(LifecycleV1 {
            request,
            request_seq: self.request_seq,
            request_trace: self.request_trace,
            helper_pid: response.pid,
            phase: 1,
            observer_state: 0,
            exit_status: None,
            observer_error: None,
        });
        self.control_progress = self
            .lifecycle
            .and_then(libos_common::mac_graphics_keymap::control::ProgressV1::new);
        self.phase = Phase::Spawned;
        if let Some(p) = self.spawn_progress.as_mut() {
            p.admitted(response.pid, None);
        }
        Ok(())
    }
    pub fn begin_delegate(&mut self) -> Result<(), ()> {
        if self.phase != Phase::Spawned {
            return self.fail("delegate_replay");
        }
        self.phase = Phase::Delegating;
        Ok(())
    }
    pub fn delegated(&mut self, actual: usize) -> Result<(), ()> {
        if self.phase != Phase::Delegating || actual != RequestV1::BYTES {
            return self.fail("delegate_socket");
        }
        self.phase = Phase::Delegated;
        Ok(())
    }
    pub fn receive(&mut self, outcome: OutcomeV1) -> Result<(), ()> {
        if self.phase != Phase::Delegated
            || !self
                .request
                .zip(self.helper_pid)
                .is_some_and(|(r, p)| outcome.matches(&r, p))
        {
            return self.fail("outcome_binding");
        }
        self.outcome = Some(outcome);
        if !self
            .request
            .zip(self.helper_pid)
            .is_some_and(|(r, p)| outcome.success(&r, p))
        {
            return self.fail("helper_effect");
        }
        self.phase = Phase::Outcome;
        Ok(())
    }
    pub fn record_exit(
        &mut self,
        pid: u32,
        observed: libos_common::Result<Option<i32>>,
    ) -> Result<(), ()> {
        let phase = match self.phase {
            Phase::Spawned => 1,
            Phase::Delegated => 2,
            Phase::Outcome => 3,
            _ => return self.fail("helper_exit_phase"),
        };
        if self.helper_pid != Some(pid) {
            return self.fail("helper_exit_identity");
        }
        let Some(mut lifecycle) = self.lifecycle else {
            return self.fail("helper_exit_identity");
        };
        lifecycle.phase = phase;
        lifecycle.exit_status = None;
        lifecycle.observer_error = None;
        match observed {
            Ok(None) => lifecycle.observer_state = 1,
            Ok(Some(status)) if status >= 0 => {
                lifecycle.observer_state = 2;
                lifecycle.exit_status = Some(status);
            }
            Ok(Some(_)) => return self.fail("helper_exit_status"),
            Err(error) => {
                lifecycle.observer_state = 3;
                lifecycle.observer_error = Some(error);
            }
        }
        if !lifecycle.valid() {
            return self.fail("helper_exit_identity");
        }
        self.lifecycle = Some(lifecycle);
        Ok(())
    }
    pub fn finish_exit(&mut self) -> Result<Option<Receipt>, ()> {
        if self.phase == Phase::Unknown {
            return Err(());
        }
        let Some(v) = self.lifecycle else {
            return self.fail("helper_exit_identity");
        };
        match v.observer_state {
            1 => Ok(None),
            2 if matches!(self.phase, Phase::Spawned | Phase::Delegated) => {
                self.fail("helper_exit_without_outcome")
            }
            2 if self.phase == Phase::Outcome && v.exit_status == Some(0) => {
                self.phase = Phase::Closed;
                Ok(self.receipt())
            }
            2 => self.fail("helper_exit"),
            3 => self.fail("helper_exit_observation"),
            _ => self.fail("helper_exit_unobserved"),
        }
    }
    pub fn receipt(&self) -> Option<Receipt> {
        if self.phase != Phase::Closed {
            return None;
        }
        Some(Receipt {
            request: self.request?,
            request_seq: self.request_seq,
            request_trace: self.request_trace,
            helper_pid: self.helper_pid?,
            outcome: self.outcome?,
            exit_status: 0,
        })
    }
}
