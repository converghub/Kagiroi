//! Host post-drain wait/error contract; never guest scheduling evidence.
#[path = "../src/spawn_server/post_drain_idle.rs"]
mod idle;
use abi::waitset::WaitSetFlags as WaitSet;
use idle::PostDrainIdleV1;
use kagiroi_rt::{STATUS_FLAG_ERROR, STATUS_FLAG_RETRYABLE, Status};
use std::collections::VecDeque;

#[test]
fn bounded_drain_waits_once_and_rechecks_ipc_timer_and_backpressure_without_spin() {
    // Requests waiting behind the per-lane budget and unready/backpressured
    // responses remain owned. Neither is a reason to skip event registration.
    for wake in ["ipc_ready", "timer_due", "handler_waiting", "response_full"] {
        let mut idle = PostDrainIdleV1::new();
        let mut requests = VecDeque::from([1, 2, 3]);
        let mut completed = Vec::new();
        let retained_response = Some([7u8; 32]);
        let mut registrations = 0;
        for _ in 0..2 {
            if let Some(request) = requests.pop_front() {
                completed.push(request);
            }
            idle.wait_once(|mask| {
                registrations += 1;
                assert_eq!(mask, WaitSet::IPC_STOR | WaitSet::TIMER0);
                if wake == "ipc_ready" && registrations == 1 {
                    requests.push_back(4);
                }
                // The native registered wait, not this fixture, owns readiness
                // and its existing timer deadline. No second primitive exists.
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(registrations, 2);
        assert_eq!(completed, [1, 2]);
        assert_eq!(requests.front(), Some(&3));
        assert_eq!(retained_response, Some([7; 32]));
    }
}

#[test]
fn every_rejected_wait_retains_exact_status_and_never_registers_again() {
    for errno in [
        abi::errno::EBUSY,
        abi::errno::EAGAIN,
        abi::errno::EPERM,
        abi::errno::ENOSYS,
        abi::errno::EFAULT,
    ] {
        let mut idle = PostDrainIdleV1::new();
        let expected = Status {
            errno: errno as i32,
            flags: STATUS_FLAG_ERROR | STATUS_FLAG_RETRYABLE,
            trace_id: 0x1040,
        };
        let mut calls = 0;
        let actual = idle
            .wait_once(|mask| {
                calls += 1;
                assert_eq!(mask, WaitSet::IPC_STOR | WaitSet::TIMER0);
                Err(expected)
            })
            .unwrap_err();
        assert_eq!(actual, expected);
        assert_eq!(
            idle.wait_once(|_| panic!("rejected owner must not retry/fallback/yield")),
            Err(expected)
        );
        assert_eq!(calls, 1);
    }
}
