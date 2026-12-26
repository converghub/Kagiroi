#[path = "../src/ui/runtime/frame_cadence.rs"]
mod contract;
#[path = "../src/orchestrator/native_clock.rs"]
mod native_clock;
use contract::{CadenceClockV1 as Clock, FramePacer};
#[test]
fn unavailable_clock_cannot_drain_and_valid_zero_is_not_uninitialized_sentinel() {
    let p = FramePacer::new();
    p.set_target_hz(0, 160);
    let d = p.admission(false, 0, None);
    assert_eq!(d.clock, Clock::Unavailable);
    assert!(!d.allows_work(true, true));
    let d = p.admission(false, 0, Some(0));
    assert_eq!(d.clock, Clock::MonotonicMs);
    assert!(d.allows_work(true, false));
    assert!(d.allows_work(false, true));
    assert!(!d.allows_work(false, false));
    p.mark_completed(0, Some(0));
    assert!(!p.admission(false, 0, Some(0)).ready);
    assert!(!p.admission(false, 0, Some(6)).ready);
    assert!(p.admission(false, 0, Some(7)).ready);
}
#[test]
fn long_frame_completion_ms_and_regression_keep_pending_work_capped() {
    let p = FramePacer::new();
    p.set_target_hz(24000000, 160);
    assert_eq!(p.budget_ms(), 7);
    assert!(p.admission(false, 100, Some(100)).ready);
    p.mark_completed(200, Some(1100));
    for ms in [1099, 1100, 1106] {
        assert!(!p.admission(false, 201, Some(ms)).allows_work(true, true));
    }
    assert!(p.admission(false, 203, Some(1107)).ready);
    p.mark_completed(100, Some(0));
    assert_eq!(p.last_frame_ms(), 1100);
    assert_eq!(p.last_frame_tsc(), 200);
    assert_eq!(p.budget_tsc(), 150000);
}
#[test]
fn clock_switch_keeps_marks_and_invalid_frequency_cannot_invent_tsc_admission() {
    let p = FramePacer::new();
    p.set_target_hz(24000000, 160);
    p.mark_completed(1000000, Some(500));
    assert_eq!(
        p.admission(true, 1000001, Some(501)).clock,
        Clock::ReliableTsc
    );
    assert!(!p.admission(true, 999999, Some(501)).ready);
    assert!(!p.admission(true, 1000001, Some(501)).ready);
    assert!(!p.admission(false, 0, Some(501)).ready);
    assert!(p.admission(false, 0, Some(507)).ready);
    p.set_target_hz(1, 60);
    assert_eq!(p.budget_tsc(), 0);
    assert_eq!(p.budget_ms(), 17);
    assert_eq!(p.admission(true, 0, None).clock, Clock::Unavailable);
    assert_eq!(p.admission(true, 0, Some(517)).clock, Clock::MonotonicMs);
    assert!(p.ready_ms(517));
}
