//! Host protocol/lifecycle model; no actual process or socket is minted.
#[path = "../src/runtime/tasks/mac_graphics_keymap_contract.rs"]
mod owner;
use libos_common::mac_graphics_keymap::{self as w, OutcomeV1, RequestV1};
use owner::*;
fn request() -> RequestV1 {
    RequestV1::new([3; 32], 1, 4103, 1, 33, 48).unwrap()
}
fn response() -> abi::spawn::SpawnResponseV2 {
    abi::spawn::SpawnResponseV2 {
        req_seq: 7,
        status: 0,
        reason: 0,
        pid: 4104,
        cap_count: 0,
    }
}
fn outcome() -> OutcomeV1 {
    let r = request();
    let mut o = OutcomeV1::new(&r, 4104, 3, 4);
    o.gtk_peer_pid = 4103;
    o.keymap_fd = 5;
    o.attempted_mask = 255;
    o.raw_results = [
        0,
        5,
        w::US_KEYMAP.len() as i64,
        0,
        w::KEYMAP_SEALS,
        16,
        0,
        0,
    ];
    o
}
fn delegated() -> Owner {
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.published(11, 7).unwrap();
    o.accepted(11, response(), 100, 12100).unwrap();
    o.begin_delegate().unwrap();
    o.delegated(128).unwrap();
    o
}

#[test]
fn keymap_control_owner_failure_keeps_observed_stage_and_does_not_create_a_receipt() {
    use w::control::Operation;
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.published(11, 7).unwrap();
    o.accepted(11, response(), 100, 12100).unwrap();
    let p = o.control_progress.as_mut().unwrap();
    p.observe_entered();
    p.observe_clock(100, 12100);
    p.entered(Operation::Accept);
    p.returned(Operation::Accept, 1);
    let before = o.control_progress;
    assert!(o.fail::<()>("deadline").is_err());
    assert!(o.fail::<()>("later_unknown").is_err());
    assert_eq!(o.error, Some("deadline"));
    assert_eq!(o.control_progress, before);
    assert!(o.receipt().is_none());
}

#[test]
fn keymap_control_loss_does_not_change_original_nonexact_delegate_rejection() {
    use w::control::Operation;
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.published(11, 7).unwrap();
    o.accepted(11, response(), 100, 12100).unwrap();
    let p = o.control_progress.as_mut().unwrap();
    p.observe_entries = u32::MAX;
    p.observe_entered();
    p.observe_clock(100, 12100);
    p.entered(Operation::Accept);
    p.returned(Operation::Accept, 2);
    p.entered(Operation::Peercred);
    p.returned(Operation::Peercred, 2);
    o.begin_delegate().unwrap();
    let p = o.control_progress.as_mut().unwrap();
    p.entered(Operation::Delegate);
    p.returned(Operation::Delegate, 8);
    assert!(o.delegated(127).is_err());
    assert_eq!(o.error, Some("delegate_socket"));
    assert!(o.receipt().is_none());
    let p = o.control_progress.unwrap();
    assert_eq!(
        (p.first_error_operation, p.first_error_result, p.loss_count),
        (3, 8, 1)
    );
    assert!(p.valid());
}
fn exited(o: &mut Owner, pid: u32, status: i32) -> Result<(), ()> {
    o.record_exit(pid, Ok(Some(status)))?;
    o.finish_exit().map(|_| ())
}
#[test]
fn positive_fd_send_is_not_delivery_until_same_helper_actual_exit_zero() {
    let mut o = delegated();
    assert!(o.receipt().is_none());
    o.receive(outcome()).unwrap();
    assert!(o.receipt().is_none());
    assert!(exited(&mut o, 4105, 0).is_err());
    assert!(exited(&mut o, 4104, 0).is_err());
    assert!(o.receipt().is_none());
    let mut o = delegated();
    o.receive(outcome()).unwrap();
    exited(&mut o, 4104, 0).unwrap();
    let r = o.receipt().unwrap();
    assert_eq!(
        (r.helper_pid, r.request_seq, r.request_trace, r.exit_status),
        (4104, 7, 11, 0)
    );
    assert_eq!(r.outcome, outcome());
}
#[test]
fn partial_unknown_stale_response_bad_close_and_nonzero_exit_never_recover() {
    for n in [0, 127, 129] {
        let mut o = Owner::new();
        o.queue(request()).unwrap();
        o.published(11, 7).unwrap();
        o.accepted(11, response(), 100, 12100).unwrap();
        o.begin_delegate().unwrap();
        assert!(o.delegated(n).is_err());
        assert!(o.delegated(128).is_err());
        assert!(o.receipt().is_none());
    }
    let mut o = delegated();
    let mut bad = outcome();
    bad.request_nonce += 1;
    assert!(o.receive(bad).is_err());
    assert!(o.receive(outcome()).is_err());
    let mut o = delegated();
    let mut bad = outcome();
    bad.raw_results[6] = -4;
    bad.stage = w::StageV1::CloseKeymap;
    assert!(o.receive(bad).is_err());
    assert_eq!(o.outcome, Some(bad));
    assert!(o.receive(outcome()).is_err());
    let mut o = delegated();
    o.receive(outcome()).unwrap();
    assert!(exited(&mut o, 4104, 1).is_err());
    assert!(exited(&mut o, 4104, 0).is_err());
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.published(11, 7).unwrap();
    assert!(o.accepted(12, response(), 100, 12100).is_err());
    assert!(o.accepted(11, response(), 100, 12100).is_err());
}

#[test]
fn publication_unknown_and_deadline_overflow_are_sticky_but_actual_receipt_is_retained() {
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.before_publish(11).unwrap();
    let _ = o.fail::<()>("publication_unknown");
    assert!(o.before_publish(11).is_err());
    assert!(o.published(11, 7).is_err());
    let mut o = Owner::new();
    o.queue(request()).unwrap();
    o.before_publish(11).unwrap();
    let _ = o.fail::<()>("interrupted_after_actual_write");
    o.retain_actual_publication(11, 7);
    assert_eq!((o.request_seq, o.request_trace), (7, 11));
    assert!(o.before_publish(11).is_err());
    let mut o = Owner::new();
    assert_eq!(o.deadline(100, 12_000), Ok(12_100));
    assert!(o.deadline(u64::MAX - 1, 12_000).is_err());
    assert_eq!(o.error, Some("deadline_overflow"));
    assert!(o.queue(request()).is_err());
}

#[test]
fn early_exit_in_control_or_outcome_wait_keeps_raw_status_and_never_proves_fd_delivery() {
    for phase in [Phase::Spawned, Phase::Delegated] {
        for status in [0, 61, 65, 69, 65 << 8] {
            let mut o = delegated();
            o.phase = phase;
            o.record_exit(4104, Ok(None)).unwrap();
            assert!(o.finish_exit().unwrap().is_none());
            assert_eq!(o.phase, phase);
            assert!(o.lifecycle.unwrap().exit_status.is_none());
            o.record_exit(4104, Ok(Some(status))).unwrap();
            assert!(o.finish_exit().is_err());
            assert_eq!(o.error, Some("helper_exit_without_outcome"));
            let v = o.lifecycle.unwrap();
            assert_eq!(
                (v.request, v.request_seq, v.request_trace, v.helper_pid),
                (request(), 7, 11, 4104)
            );
            assert_eq!(v.phase, if phase == Phase::Spawned { 1 } else { 2 });
            assert_eq!(v.exit_status, Some(status));
            assert!(o.receive(outcome()).is_err());
            assert!(exited(&mut o, 4104, 0).is_err());
            assert!(o.receipt().is_none());
            assert_eq!(o.lifecycle.unwrap().exit_status, Some(status));
        }
    }
}

#[test]
fn queued_outcome_is_consumed_before_exit_and_deadline_never_closes_a_late_success() {
    let mut o = delegated();
    o.receive(outcome()).unwrap();
    o.record_exit(4104, Ok(Some(0))).unwrap();
    assert_eq!(o.lifecycle.unwrap().phase, 3);
    assert_eq!(o.finish_exit().unwrap().unwrap().exit_status, 0);
    let mut o = delegated();
    o.receive(outcome()).unwrap();
    o.record_exit(4104, Ok(Some(0))).unwrap();
    let _ = o.fail::<()>("deadline");
    assert!(o.finish_exit().is_err());
    assert_eq!(o.lifecycle.unwrap().exit_status, Some(0));
    assert!(o.receipt().is_none());
    let mut o = delegated();
    o.record_exit(4104, Ok(None)).unwrap();
    let _ = o.fail::<()>("deadline");
    assert!(o.finish_exit().is_err());
    assert_eq!(o.error, Some("deadline"));
    assert_eq!(o.phase, Phase::Unknown);
}

#[test]
fn exit_observer_error_or_wrong_helper_never_becomes_pending_or_unsupported() {
    for error in [
        libos_common::Error::PermissionDenied,
        libos_common::Error::IOError,
    ] {
        let mut o = delegated();
        o.record_exit(4104, Err(error)).unwrap();
        assert!(o.finish_exit().is_err());
        let v = o.lifecycle.unwrap();
        assert_eq!(v.observer_state, 3);
        assert_eq!(v.observer_error, Some(error));
        assert_eq!(v.exit_status, None);
        assert!(o.record_exit(4104, Ok(Some(0))).is_err());
        assert_eq!(o.lifecycle, Some(v));
    }
    let mut o = delegated();
    assert!(o.record_exit(4105, Ok(Some(65))).is_err());
    assert_eq!(o.lifecycle.unwrap().observer_state, 0);
    assert!(o.record_exit(4104, Ok(None)).is_err());
}

#[path = "support/mac_graphics_keymap_service_cycle_tests.rs"]
mod service_cycle_tests;
