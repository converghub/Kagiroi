//! Host tests of what DisplayOS shows of the orchestrator: which response
//! answers the runtime report, and the word the shell shows. They run the
//! production functions; they are not a guest witness that OrchestratorOS
//! answered. Included by `dawn_zero_contract_tests`: a file of its own
//! directly under `tests/` would be another Cargo test target.

#[path = "../../src/orchestrator/runtime_report.rs"]
mod runtime_report;

use abi::spawn::{
    SPAWN_RESP_STATUS_ERROR, SPAWN_RESP_STATUS_INVALID, SPAWN_RESP_STATUS_OK,
    SPAWN_RESP_STATUS_TIMEOUT, SPAWN_RING_OWNER_DISPLAYOS,
};
use orchestratoros::client::OrchestratorState as S;
use runtime_report::{
    ANSWER_LATE_MS, AnswerPulse, AnsweredRequest, OrchestratorView, RUNTIME_UNLOCK_REPORT_SOURCE,
    RuntimeUnlockAnswer as A, START_PATIENCE_MS, Unanswered, orchestrator_answered,
    runtime_unlock_answer,
};

const TRACE: u64 = 0x4040;

fn report() -> AnsweredRequest<'static> {
    AnsweredRequest {
        control: true,
        tracked: false,
        source: RUNTIME_UNLOCK_REPORT_SOURCE,
        trace_id: TRACE,
    }
}

#[test]
fn the_answer_to_the_runtime_report_is_accepted_only_when_ok() {
    let own = SPAWN_RING_OWNER_DISPLAYOS;
    assert_eq!(
        runtime_unlock_answer(report(), TRACE, own, SPAWN_RESP_STATUS_OK),
        Some(A::Accepted)
    );
    for status in [
        SPAWN_RESP_STATUS_INVALID,
        SPAWN_RESP_STATUS_ERROR,
        SPAWN_RESP_STATUS_TIMEOUT,
    ] {
        assert_eq!(
            runtime_unlock_answer(report(), TRACE, own, status),
            Some(A::Refused),
            "status {status}"
        );
    }
}

#[test]
fn only_a_response_to_the_runtime_report_itself_is_an_answer() {
    let own = SPAWN_RING_OWNER_DISPLAYOS;
    let ok = SPAWN_RESP_STATUS_OK;
    assert_eq!(runtime_unlock_answer(report(), TRACE + 1, own, ok), None);
    assert_eq!(runtime_unlock_answer(report(), TRACE, own ^ 1, ok), None);
    let heartbeat = AnsweredRequest {
        source: "display_heartbeat",
        ..report()
    };
    assert_eq!(runtime_unlock_answer(heartbeat, TRACE, own, ok), None);
    let spawn = AnsweredRequest {
        control: false,
        ..report()
    };
    assert_eq!(runtime_unlock_answer(spawn, TRACE, own, ok), None);
    let tracked = AnsweredRequest {
        tracked: true,
        ..report()
    };
    assert_eq!(runtime_unlock_answer(tracked, TRACE, own, ok), None);
}

fn view(state: S, runtime_answer: A, answered: bool, storage_settled: bool) -> &'static str {
    OrchestratorView {
        state,
        runtime_answer,
        answered,
        storage_settled,
        answer_overdue: false,
        pulse: AnswerPulse::Answering,
    }
    .label()
}

#[test]
fn any_accepted_request_of_its_own_shows_the_orchestrator_is_up() {
    let own = SPAWN_RING_OWNER_DISPLAYOS;
    let ok = SPAWN_RESP_STATUS_OK;
    let heartbeat = AnsweredRequest {
        source: "display_heartbeat",
        ..report()
    };
    assert!(orchestrator_answered(heartbeat, TRACE, own, ok));
    assert!(orchestrator_answered(report(), TRACE, own, ok));
    assert!(!orchestrator_answered(
        heartbeat,
        TRACE,
        own,
        SPAWN_RESP_STATUS_ERROR
    ));
    assert!(!orchestrator_answered(heartbeat, TRACE + 1, own, ok));
    assert!(!orchestrator_answered(heartbeat, TRACE, own ^ 1, ok));
    let spawn = AnsweredRequest {
        control: false,
        ..heartbeat
    };
    assert!(!orchestrator_answered(spawn, TRACE, own, ok));
    let tracked = AnsweredRequest {
        tracked: true,
        ..heartbeat
    };
    assert!(!orchestrator_answered(tracked, TRACE, own, ok));
}

#[test]
fn the_orchestrator_runs_only_once_it_accepted_the_runtime_report() {
    for (answered, settled) in [(false, false), (true, false), (true, true)] {
        assert_eq!(view(S::Runtime, A::Accepted, answered, settled), "run");
        assert_eq!(view(S::Runtime, A::Refused, answered, settled), "refused");
    }
    // The report on its way to an orchestrator that answers is no fault;
    // past the deadline of a control request, or with no answer to anything
    // at all, it is.
    assert_eq!(view(S::Runtime, A::Pending, true, true), "waiting");
    assert_eq!(view(S::Runtime, A::Pending, false, true), "no answer");
    let overdue = OrchestratorView {
        state: S::Runtime,
        runtime_answer: A::Pending,
        answered: true,
        storage_settled: true,
        answer_overdue: true,
        pulse: AnswerPulse::Answering,
    };
    assert_eq!(overdue.label(), "no answer");
    let late = OrchestratorView {
        runtime_answer: A::Accepted,
        ..overdue
    };
    assert_eq!(late.label(), "run", "a late answer still counts");
    for answer in [A::Pending, A::Accepted, A::Refused] {
        assert_eq!(view(S::Degraded, answer, true, true), "degraded");
        assert_eq!(view(S::Recovery, answer, true, true), "recovery");
    }
}

#[test]
fn before_runtime_an_orchestrator_that_answers_waits_for_storage() {
    // OrchestratorOS reaches runtime only from mount, after storage settled:
    // before that, up and answering, it waits for storage.
    for state in [S::ColdBoot, S::Identify, S::Mount] {
        assert_eq!(view(state, A::Pending, true, false), "waits for storage");
        assert_eq!(view(state, A::Pending, false, false), "no answer");
        assert_eq!(view(state, A::Pending, false, true), "no answer");
    }
    // Storage settled and still no runtime report: say where it stands.
    assert_eq!(view(S::ColdBoot, A::Pending, true, true), "cold");
    assert_eq!(view(S::Identify, A::Pending, true, true), "identify");
    assert_eq!(view(S::Mount, A::Pending, true, true), "mount");
}

#[test]
fn the_stored_answer_reads_back_as_itself() {
    for answer in [A::Pending, A::Accepted, A::Refused] {
        assert_eq!(A::from_u8(answer as u8), answer);
    }
    assert_eq!(A::from_u8(7), A::Pending);
}

/// What is said of an orchestrator that ran, from what waits for its answer
/// at `now_ms`: `(control, sent_ms)` each, and the last answer.
fn running(asked: &[(bool, u64)], answered_ms: u64, now_ms: u64) -> &'static str {
    let mut unanswered = Unanswered::default();
    for (control, sent_ms) in asked {
        unanswered.add(*control, *sent_ms, now_ms);
    }
    OrchestratorView {
        state: S::Runtime,
        runtime_answer: A::Accepted,
        answered: true,
        storage_settled: true,
        answer_overdue: false,
        pulse: unanswered.pulse(answered_ms, now_ms),
    }
    .label()
}

#[test]
fn an_orchestrator_that_ran_has_to_keep_answering() {
    let answered = 100_000;
    // A heartbeat on its way is no silence until its time is up.
    let asked = [(true, answered + 1_000)];
    let late = answered + 1_000 + ANSWER_LATE_MS;
    assert_eq!(running(&asked, answered, late - 1), "run");
    assert_eq!(running(&asked, answered, late), "no answer");
    // The answer to it ends that at once.
    assert_eq!(running(&[], late + 500, late + 600), "run");
    // Not asked is not silent, however long ago the last answer is.
    assert_eq!(running(&[], answered, answered + 3_600_000), "run");
    // A request from before the last answer was passed over: what came
    // after it was answered, so it says nothing about now.
    let passed_over = [(true, answered - 5_000)];
    assert_eq!(running(&passed_over, answered, answered + 60_000), "run");
}

#[test]
fn a_program_being_started_explains_a_silence_for_a_while() {
    let answered = 100_000;
    let start = (false, answered + 200);
    let beat = (true, answered + 1_000);
    let late = answered + 1_000 + ANSWER_LATE_MS;
    assert_eq!(running(&[start, beat], answered, late), "busy");
    // Not for ever: past its time the silence stands by itself.
    let given_up = answered + 200 + START_PATIENCE_MS;
    assert_eq!(running(&[start, beat], answered, given_up - 1), "busy");
    assert_eq!(running(&[start, beat], answered, given_up), "no answer");
    // A start that is answered in time never shows.
    assert_eq!(running(&[start], answered, late), "run");
    // What this process recorded itself comes first.
    let degraded = OrchestratorView {
        state: S::Degraded,
        runtime_answer: A::Accepted,
        answered: true,
        storage_settled: true,
        answer_overdue: false,
        pulse: AnswerPulse::Silent,
    };
    assert_eq!(degraded.label(), "degraded");
}
