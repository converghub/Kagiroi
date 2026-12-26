//! What DisplayOS shows of the orchestrator.
//!
//! OrchestratorOS runs as its own process. DisplayOS reports boot events to
//! it on the control lane and knows only what it reported and what
//! OrchestratorOS answered.
//!
//! - The orchestrator is up once it has answered one of this process's
//!   control requests (heartbeats and boot events start at once). That does
//!   not wait for storage.
//! - Its boot reaches runtime only after storage has settled: in
//!   OrchestratorOS's state machine (`Orchestrator::recompute_state`)
//!   `Runtime` is reached from `Mount` alone, and `Mount` needs the storage
//!   phase `Mount` or `MountComplete`, which DisplayOS reports when the root
//!   is mounted or no storage device was found. So DisplayOS reports runtime
//!   then, and until then the orchestrator, up and answering, waits for
//!   storage; that is no fault of its own (storage has its own row).
//! - It runs once it has accepted the runtime report; a report it has not
//!   answered, or refused, does not count.
//!
//! Pure functions, host-tested by `tests/support/orchestrator_runtime_report_tests.rs`.

use abi::spawn::{SPAWN_RESP_STATUS_OK, SPAWN_RING_OWNER_DISPLAYOS};
use orchestratoros::client::OrchestratorState;

/// Source of the control request that reports this boot reached runtime.
pub(crate) const RUNTIME_UNLOCK_REPORT_SOURCE: &str = "orch_runtime_unlock";

/// What OrchestratorOS answered to the runtime report.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeUnlockAnswer {
    /// Not reported yet, or reported and not answered.
    Pending = 0,
    Accepted = 1,
    Refused = 2,
}

impl RuntimeUnlockAnswer {
    pub(crate) const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Accepted,
            2 => Self::Refused,
            _ => Self::Pending,
        }
    }
}

/// The request a response was matched to (by its sequence), as far as the
/// answer check needs it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AnsweredRequest<'a> {
    pub(crate) control: bool,
    pub(crate) tracked: bool,
    pub(crate) source: &'a str,
    pub(crate) trace_id: u64,
}

/// True when the response answers one of this process's own untracked
/// control requests: the same trace, on this process's lane.
pub(crate) fn answers_own_control_request(
    request: AnsweredRequest<'_>,
    entry_trace_id: u64,
    entry_owner: u32,
) -> bool {
    request.control
        && !request.tracked
        && entry_trace_id == request.trace_id
        && entry_owner == SPAWN_RING_OWNER_DISPLAYOS
}

/// True when OrchestratorOS accepted one of this process's control
/// requests: it is up and serving its control lane.
pub(crate) fn orchestrator_answered(
    request: AnsweredRequest<'_>,
    entry_trace_id: u64,
    entry_owner: u32,
    status: u32,
) -> bool {
    status == SPAWN_RESP_STATUS_OK
        && answers_own_control_request(request, entry_trace_id, entry_owner)
}

/// OrchestratorOS's answer when the response answers the runtime report
/// itself. Any other response is no answer to it.
pub(crate) fn runtime_unlock_answer(
    request: AnsweredRequest<'_>,
    entry_trace_id: u64,
    entry_owner: u32,
    status: u32,
) -> Option<RuntimeUnlockAnswer> {
    let answers = request.source == RUNTIME_UNLOCK_REPORT_SOURCE
        && answers_own_control_request(request, entry_trace_id, entry_owner);
    answers.then_some(if status == SPAWN_RESP_STATUS_OK {
        RuntimeUnlockAnswer::Accepted
    } else {
        RuntimeUnlockAnswer::Refused
    })
}

/// How long this process waits for an answer before it says that there is
/// none. OrchestratorOS does one thing at a time and may be reading and
/// checking a whole program.
pub(crate) const ANSWER_LATE_MS: u64 = 12_000;
/// How long a program's start may keep OrchestratorOS from answering before
/// that no longer explains the silence.
pub(crate) const START_PATIENCE_MS: u64 = 60_000;

/// Whether OrchestratorOS answers what it is asked all the time (the
/// heartbeats are control requests), once it has answered before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AnswerPulse {
    /// It answers, or it was not asked anything it has not had time for.
    #[default]
    Answering,
    /// It has not answered for a while and works on a program's start.
    Busy,
    /// It has not answered for a while, and nothing explains it.
    Silent,
}

/// What this process has asked OrchestratorOS and not been answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unanswered {
    /// When the newest control request was sent that is late.
    pub(crate) late_control_sent_ms: Option<u64>,
    /// When the newest request to start something was sent.
    pub(crate) start_sent_ms: Option<u64>,
}

impl Unanswered {
    /// Takes a request that waits for its answer: what it is, and when it
    /// was sent.
    pub(crate) fn add(&mut self, control: bool, sent_ms: u64, now_ms: u64) {
        let newest = |kept: &mut Option<u64>| {
            *kept = Some(kept.map_or(sent_ms, |kept: u64| kept.max(sent_ms)));
        };
        if !control {
            newest(&mut self.start_sent_ms);
        } else if now_ms.saturating_sub(sent_ms) >= ANSWER_LATE_MS {
            newest(&mut self.late_control_sent_ms);
        }
    }

    /// Whether OrchestratorOS answers, when its last answer came at
    /// `answered_ms`. A request from before that answer was passed over (its
    /// lane is first in, first out) and says nothing about now, and silence
    /// without an open question is no silence: this process did not ask.
    pub(crate) fn pulse(&self, answered_ms: u64, now_ms: u64) -> AnswerPulse {
        let late = self
            .late_control_sent_ms
            .is_some_and(|sent_ms| sent_ms >= answered_ms);
        if !late {
            return AnswerPulse::Answering;
        }
        match self.start_sent_ms {
            Some(sent_ms) if now_ms.saturating_sub(sent_ms) < START_PATIENCE_MS => {
                AnswerPulse::Busy
            }
            _ => AnswerPulse::Silent,
        }
    }
}

/// What DisplayOS knows of the orchestrator at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrchestratorView {
    /// What this process reported (`Runtime` once the runtime report was
    /// handed to the control lane).
    pub(crate) state: OrchestratorState,
    pub(crate) runtime_answer: RuntimeUnlockAnswer,
    /// OrchestratorOS has accepted one of this process's control requests.
    pub(crate) answered: bool,
    /// Storage has settled: mounted, no device, or failed.
    pub(crate) storage_settled: bool,
    /// The runtime report has waited for its answer past the deadline of a
    /// control request.
    pub(crate) answer_overdue: bool,
    /// Whether it answers now.
    pub(crate) pulse: AnswerPulse,
}

/// The word the shell shows for the orchestrator.
pub(crate) const WAITS_FOR_STORAGE: &str = "waits for storage";

impl OrchestratorView {
    /// The orchestrator in a few words for the shell: `run` once it accepted
    /// the runtime report; while it is up (it answers), `waits for storage`
    /// before the report and `waiting` for the answer to it; `no answer`
    /// while it has answered nothing or the answer to the report is overdue;
    /// `refused` when it refused the report. Once it runs it has to keep
    /// answering: `busy` while a program's start keeps it from that, and
    /// `no answer` when nothing does.
    pub(crate) const fn label(&self) -> &'static str {
        match (self.state, self.runtime_answer) {
            (OrchestratorState::Degraded, _) => "degraded",
            (OrchestratorState::Recovery, _) => "recovery",
            (_, RuntimeUnlockAnswer::Refused) => "refused",
            (OrchestratorState::Runtime, RuntimeUnlockAnswer::Accepted)
                if matches!(self.pulse, AnswerPulse::Busy) =>
            {
                "busy"
            }
            (OrchestratorState::Runtime, RuntimeUnlockAnswer::Accepted)
                if matches!(self.pulse, AnswerPulse::Silent) =>
            {
                "no answer"
            }
            (OrchestratorState::Runtime, RuntimeUnlockAnswer::Accepted) => "run",
            _ if !self.answered || self.answer_overdue => "no answer",
            (OrchestratorState::Runtime, RuntimeUnlockAnswer::Pending) => "waiting",
            _ if !self.storage_settled => WAITS_FOR_STORAGE,
            (OrchestratorState::ColdBoot, _) => "cold",
            (OrchestratorState::Identify, _) => "identify",
            (OrchestratorState::Mount, _) => "mount",
        }
    }
}
