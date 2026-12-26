//! Host tests of shutting down and restarting: what is waited for, when the
//! request is sent, and that every way of not happening says why and leaves
//! the desktop usable. They run the production functions; they are no witness
//! that a machine ended. Included by `bound_input_retirement_tests`: a file of
//! its own directly under `tests/` would be another Cargo test target.

#[allow(dead_code)]
#[path = "../../src/runtime/machine_power_core.rs"]
mod machine_power_core;

use abi::spawn::{
    SPAWN_REASON_POLICY_DENY, SPAWN_RESP_STATUS_DENIED, SPAWN_RESP_STATUS_ERROR,
    machine_power_refusal_reason,
};
use machine_power_core::{
    ANSWER_MS, MachinePower, PendingWork, PowerAction, Refusal, SETTLE_MS, Step,
};

const NOTHING_PENDING: PendingWork = PendingWork {
    waiting: None,
    save_failed: false,
    unsaved_note: false,
};
const SAVING: PendingWork = PendingWork {
    waiting: Some("構成の保存が終わっていません"),
    save_failed: false,
    unsaved_note: false,
};

fn refused(errno: isize) -> Option<(u32, u32)> {
    Some((SPAWN_RESP_STATUS_ERROR, machine_power_refusal_reason(errno)))
}

fn asked(action: PowerAction, now_ms: u64) -> MachinePower {
    let mut power = MachinePower::new();
    power.request(action, false, now_ms).unwrap();
    assert_eq!(
        power.tick(now_ms, NOTHING_PENDING, None),
        Step::Ask {
            action,
            deadline_ms: now_ms + ANSWER_MS
        }
    );
    power
}

#[test]
fn the_request_is_sent_only_when_every_save_is_confirmed() {
    let mut power = MachinePower::new();
    assert_eq!(power.tick(1, NOTHING_PENDING, None), Step::Nothing);
    power.request(PowerAction::Restart, false, 100).unwrap();
    assert!(power.in_progress());
    for now in [100, 101, 100 + SETTLE_MS - 1] {
        assert_eq!(power.tick(now, SAVING, None), Step::Nothing);
    }
    assert_eq!(
        power.tick(5_000, NOTHING_PENDING, None),
        Step::Ask {
            action: PowerAction::Restart,
            deadline_ms: 5_000 + ANSWER_MS
        }
    );
    // Once: the answer is awaited, not asked for again.
    assert_eq!(power.tick(5_001, NOTHING_PENDING, None), Step::Nothing);
}

#[test]
fn a_save_that_does_not_settle_or_fails_keeps_the_machine_on() {
    let mut power = MachinePower::new();
    power.request(PowerAction::Off, false, 0).unwrap();
    assert_eq!(power.tick(SETTLE_MS - 1, SAVING, None), Step::Nothing);
    let step = power.tick(SETTLE_MS, SAVING, None);
    let Step::Refused(PowerAction::Off, why @ Refusal::Unconfirmed(what)) = step else {
        panic!("{step:?}");
    };
    assert_eq!(what, SAVING.waiting.unwrap());
    assert!(why.can_be_forced() && !power.in_progress());

    let failed = PendingWork {
        waiting: None,
        save_failed: true,
        unsaved_note: false,
    };
    power.request(PowerAction::Off, false, 0).unwrap();
    assert_eq!(power.tick(1, SAVING, None), Step::Nothing);
    assert_eq!(
        power.tick(2, failed, None),
        Step::Refused(PowerAction::Off, Refusal::SaveFailed)
    );
    // An earlier failure still leaves the save unconfirmed.
    power.request(PowerAction::Off, false, 10).unwrap();
    assert_eq!(
        power.tick(11, failed, None),
        Step::Refused(PowerAction::Off, Refusal::SaveFailed)
    );
}

#[test]
fn an_unsaved_note_is_named_as_such_and_now_still_goes_ahead() {
    let mut power = MachinePower::new();
    let unsaved = PendingWork {
        unsaved_note: true,
        ..NOTHING_PENDING
    };
    power.request(PowerAction::Restart, false, 0).unwrap();
    let step = power.tick(1, unsaved, None);
    assert_eq!(
        step,
        Step::Refused(PowerAction::Restart, Refusal::UnsavedNote)
    );
    // Nothing failed: the words must not say a save was lost.
    assert!(!Refusal::UnsavedNote.reason().contains("確かめられ"));
    assert!(Refusal::UnsavedNote.reason().contains("保存していない"));
    assert!(Refusal::UnsavedNote.can_be_forced());
    // A failed save is still told first, as before.
    power.request(PowerAction::Restart, false, 10).unwrap();
    let both = PendingWork {
        save_failed: true,
        ..unsaved
    };
    assert_eq!(
        power.tick(11, both, None),
        Step::Refused(PowerAction::Restart, Refusal::SaveFailed)
    );
    // `restart now` does not wait for the note.
    power.request(PowerAction::Restart, true, 20).unwrap();
    assert!(matches!(power.tick(21, unsaved, None), Step::Ask { .. }));
}

#[test]
fn now_does_not_wait_for_saves() {
    let mut power = MachinePower::new();
    power.request(PowerAction::Off, true, 50).unwrap();
    assert_eq!(
        power.tick(50, SAVING, None),
        Step::Ask {
            action: PowerAction::Off,
            deadline_ms: 50 + ANSWER_MS
        }
    );
}

#[test]
fn every_answer_is_a_refusal_with_its_reason_and_the_next_request_works() {
    for (answer, why) in [
        (refused(abi::errno::ENOSYS), Refusal::Unsupported),
        (refused(abi::errno::EPERM), Refusal::Denied),
        (refused(abi::errno::ETIMEDOUT), Refusal::NoAnswer),
        (
            refused(abi::errno::EIO),
            Refusal::Failed(machine_power_refusal_reason(abi::errno::EIO)),
        ),
        (
            Some((SPAWN_RESP_STATUS_DENIED, SPAWN_REASON_POLICY_DENY)),
            Refusal::Denied,
        ),
    ] {
        let mut power = asked(PowerAction::Off, 1_000);
        assert_eq!(
            power.tick(1_001, NOTHING_PENDING, answer),
            Step::Refused(PowerAction::Off, why)
        );
        assert!(!power.in_progress() && !why.can_be_forced());
        power.request(PowerAction::Restart, false, 2_000).unwrap();
    }
}

#[test]
fn a_program_being_started_is_waited_for_and_then_named() {
    let mut power = asked(PowerAction::Off, 1_000);
    let mut now = 1_000;
    let mut again = 0;
    let end = loop {
        match power.tick(now, NOTHING_PENDING, refused(abi::errno::EBUSY)) {
            Step::Nothing => now += 50,
            Step::Ask { deadline_ms, .. } => {
                // The same request: its deadline does not move.
                assert_eq!(deadline_ms, 1_000 + ANSWER_MS);
                again += 1;
                now += 10;
            }
            step => break step,
        }
        assert!(now < 20_000);
    };
    assert!(again > 5);
    assert_eq!(end, Step::Refused(PowerAction::Off, Refusal::Starting));
}

#[test]
fn silence_ends_at_the_deadline_the_request_carries() {
    let mut power = asked(PowerAction::Off, 1_000);
    assert_eq!(
        power.tick(1_000 + ANSWER_MS, NOTHING_PENDING, None),
        Step::Nothing
    );
    assert_eq!(
        power.tick(1_001 + ANSWER_MS, NOTHING_PENDING, None),
        Step::Refused(PowerAction::Off, Refusal::NoAnswer)
    );
    // A late answer finds nothing to change.
    assert_eq!(
        power.tick(9_000, NOTHING_PENDING, refused(abi::errno::ETIMEDOUT)),
        Step::Nothing
    );
}

#[test]
fn a_second_request_and_a_closed_lane_are_refused() {
    let mut power = asked(PowerAction::Off, 1_000);
    assert_eq!(
        power.request(PowerAction::Restart, true, 1_001),
        Err(Refusal::AlreadyRequested)
    );
    assert_eq!(
        power.ask_failed(),
        Step::Refused(PowerAction::Off, Refusal::NoChannel)
    );
    assert!(!power.in_progress());
}

/// What a notice holds of a text (`ShellNoticeTextV1`).
const NOTICE_BYTES: usize = 144;

#[test]
fn a_reason_fits_a_notice() {
    for refusal in [
        Refusal::AlreadyRequested,
        Refusal::Unconfirmed("構成の保存が終わっていません"),
        Refusal::Unconfirmed("アカウント情報の保存が終わっていません"),
        Refusal::Unconfirmed("ディスクへの保存がまだ確かめられていません"),
        Refusal::SaveFailed,
        Refusal::UnsavedNote,
        Refusal::NoChannel,
        Refusal::NoAnswer,
        Refusal::Starting,
        Refusal::Unsupported,
        Refusal::Denied,
        Refusal::Failed(1),
    ] {
        for action in [PowerAction::Off, PowerAction::Restart] {
            assert!(action.not_done().len() + 2 + refusal.reason().len() <= NOTICE_BYTES);
        }
    }
    assert_ne!(
        PowerAction::Off.operation(),
        PowerAction::Restart.operation()
    );
}
