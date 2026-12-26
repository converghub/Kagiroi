use abi::syscall::{
    EXO_WAIT_FLAG_ARM_EXIT_V1, EXO_WAIT_FLAG_DISARM_EXIT_V1, SYS_EXO_WAIT, SYS_EXO_WAITSET_WAIT,
    SYS_SCHED_SET_NEXT,
};
use abi::waitset::{
    ExitWaitReplyV1, WaitSetFlags as WaitSet, exit_subscriptions_supported_v1, wait_for_exit_v1,
};

#[inline(always)]
fn without_cancel(waitset: WaitSet) -> WaitSet {
    WaitSet::from_bits_retain(waitset.bits() & !WaitSet::CANCEL.bits())
}

#[inline(always)]
fn exo_wait(pid: u32, nohang: bool, trace_id: u64) -> crate::RtResult<()> {
    let invoke = |nohang, flags| {
        crate::sys::syscall3_with_trace(SYS_EXO_WAIT, pid as usize, nohang, flags, trace_id)
    };
    if nohang || pid == 0 {
        return invoke(nohang as usize, 0).map(|_| ());
    }
    let mut abi = [0u8; 32];
    let feature_reply = crate::sys::syscall3_with_trace(
        abi::syscall::SYS_EXO_ABI_QUERY,
        abi.as_mut_ptr() as usize,
        abi.len(),
        0,
        trace_id,
    );
    if !exit_subscriptions_supported_v1(feature_reply.map_or(-1, |raw| raw as isize), &abi) {
        return invoke(0, 0).map(|_| ());
    }
    let result = wait_for_exit_v1(
        || {
            let raw = invoke(1, EXO_WAIT_FLAG_ARM_EXIT_V1 as usize)?;
            ExitWaitReplyV1::decode(raw as u64).ok_or_else(|| {
                crate::Status::err(abi::errno::EIO as i32, crate::STATUS_FLAG_ERROR, trace_id)
            })
        },
        |mask| exo_waitset_status(mask, trace_id).map(|_| ()),
        || {
            let _ = invoke(1, EXO_WAIT_FLAG_DISARM_EXIT_V1 as usize);
        },
    )?;
    crate::sys::status_from_ret(result as isize, trace_id).map(|_| ())
}

/// A registered wait can report status alone or additionally copy its event
/// bits. Both use the same registration, deadline, and consuming completion.
#[inline(always)]
fn registered_wait_args(
    waitset: WaitSet,
    timeout_ns: u64,
    completion: Option<&mut u64>,
) -> crate::sys::Syscall6Args {
    let (out, len) = completion.map_or((0, 0), |word| {
        (
            core::ptr::from_mut(word) as usize,
            core::mem::size_of::<u64>(),
        )
    });
    crate::sys::Syscall6Args::new(
        SYS_EXO_WAITSET_WAIT,
        waitset.bits() as usize,
        timeout_ns as usize,
        out,
        len,
        0,
        0,
    )
}

/// Read completions only for an API whose caller consumes the ready bits.
#[inline(always)]
fn exo_waitset_wait_for(
    waitset: WaitSet,
    timeout_ns: u64,
    trace_id: u64,
) -> crate::RtResult<WaitSet> {
    let mut completed = 0u64;
    crate::sys::syscall6_with_trace(
        registered_wait_args(waitset, timeout_ns, Some(&mut completed)),
        trace_id,
    )?;
    // SAFETY: this exact wait completed its copy into the live local.
    Ok(WaitSet::from_bits_retain(unsafe {
        core::ptr::read_volatile(&raw const completed)
    }))
}

#[inline(always)]
fn exo_waitset_status(waitset: WaitSet, trace_id: u64) -> crate::RtResult<WaitSet> {
    crate::sys::syscall6_with_trace(registered_wait_args(waitset, 0, None), trace_id)
        .map(|_| WaitSet::NONE)
}

/// Kernel timeout for a task deadline in milliseconds. A deadline is only a
/// deadline when TIMER0 is requested; zero means "the next tick".
#[inline(always)]
fn deadline_timeout_ns(waitset: WaitSet, timeout_ms: Option<u64>) -> u64 {
    match timeout_ms {
        Some(ms) if waitset.contains(WaitSet::TIMER0) => ms.max(1).saturating_mul(1_000_000),
        _ => 0,
    }
}

#[inline(always)]
fn sched_set_next(pid: u32, trace_id: u64) -> crate::RtResult<()> {
    crate::sys::syscall3_with_trace(SYS_SCHED_SET_NEXT, 0, pid as usize, 0, trace_id).map(|_| ())
}

/// Event wait primitive that guarantees a kernel boundary.
#[inline(always)]
pub fn wait(waitset: WaitSet) {
    let _ = try_wait(waitset);
}

/// nohang variant that still crosses the kernel boundary.
#[inline(always)]
pub fn wait_nohang(waitset: WaitSet) {
    let _ = try_wait_nohang(waitset);
}

/// Fallible event wait primitive that preserves the traced kernel status.
#[inline(always)]
pub fn try_wait(waitset: WaitSet) -> crate::RtResult<()> {
    try_wait_for(0, false, waitset)
}

/// Blocking registered pid0 wait that also returns the Kernel's completion
/// bits for this exact wait (ready events, or TIMER0 when its deadline ended
/// it). Same registration and status contract as [`try_wait`].
#[inline(always)]
pub fn try_wait_completion(waitset: WaitSet) -> crate::RtResult<WaitSet> {
    try_wait_completion_timeout(waitset, None)
}

/// [`try_wait_completion`] whose TIMER0 ends at the task's own deadline
/// (`timeout_ms` from now, at least 1 ms) instead of the next tick.
#[inline(always)]
pub fn try_wait_completion_timeout(
    waitset: WaitSet,
    timeout_ms: Option<u64>,
) -> crate::RtResult<WaitSet> {
    let trace_id = crate::trace::next_trace_id();
    let timeout_ns = deadline_timeout_ns(waitset, timeout_ms);
    wait_for_with_trace(
        0,
        false,
        waitset,
        trace_id,
        |mask, trace| exo_waitset_wait_for(mask, timeout_ns, trace),
        exo_wait,
    )
}

/// Fallible nohang wait primitive that preserves the traced kernel status.
#[inline(always)]
pub fn try_wait_nohang(waitset: WaitSet) -> crate::RtResult<()> {
    try_wait_for(0, true, waitset)
}

/// Explicit target/nohang wait; blocking pid0 event waits use the registered
/// waitset contract and preserve its result.
#[inline(always)]
pub fn wait_for(pid: u32, nohang: bool, waitset: WaitSet) {
    let _ = try_wait_for(pid, nohang, waitset);
}

/// pid/nohang flavored wait primitive that keeps scheduler/wait failures observable.
#[inline(always)]
pub fn try_wait_for(pid: u32, nohang: bool, waitset: WaitSet) -> crate::RtResult<()> {
    let trace_id = crate::trace::next_trace_id();
    wait_for_with_trace(pid, nohang, waitset, trace_id, exo_waitset_status, exo_wait).map(|_| ())
}

/// Scheduler handoff hint followed by a blocking wait.
#[inline(always)]
pub fn cooperate(next: Option<u32>, waitset: WaitSet) {
    let _ = try_cooperate(next, waitset);
}

/// Scheduler handoff hint followed by a nohang wait.
#[inline(always)]
pub fn cooperate_nohang(next: Option<u32>, waitset: WaitSet) {
    let _ = try_cooperate_nohang(next, waitset);
}

/// Fallible scheduler handoff followed by a blocking wait.
#[inline(always)]
pub fn try_cooperate(next: Option<u32>, waitset: WaitSet) -> crate::RtResult<()> {
    try_cooperate_with(next, waitset, false)
}

/// Fallible scheduler handoff followed by a nohang wait.
#[inline(always)]
pub fn try_cooperate_nohang(next: Option<u32>, waitset: WaitSet) -> crate::RtResult<()> {
    try_cooperate_with(next, waitset, true)
}

#[inline(always)]
fn try_cooperate_with(next: Option<u32>, waitset: WaitSet, nohang: bool) -> crate::RtResult<()> {
    let trace_id = crate::trace::next_trace_id();
    cooperate_with_trace(
        next,
        nohang,
        waitset,
        trace_id,
        sched_set_next,
        exo_waitset_status,
        exo_wait,
    )
    .map(|_| ())
}

/// The scheduler hint is advisory. The Kernel may decline it (today
/// `SYS_SCHED_SET_NEXT` is `ENOSYS` on both production targets), and a declined
/// hint must never skip, replace or change the wait the caller asked for:
/// otherwise every `cooperate(Some(pid), ..)` turns into a user-space spin.
/// The returned status is the wait's own status.
#[inline(always)]
fn cooperate_with_trace<Hint, WaitSetWait, WaitFn>(
    next: Option<u32>,
    nohang: bool,
    waitset: WaitSet,
    trace_id: u64,
    mut hint: Hint,
    waitset_wait: WaitSetWait,
    wait: WaitFn,
) -> crate::RtResult<WaitSet>
where
    Hint: FnMut(u32, u64) -> crate::RtResult<()>,
    WaitSetWait: FnMut(WaitSet, u64) -> crate::RtResult<WaitSet>,
    WaitFn: FnMut(u32, bool, u64) -> crate::RtResult<()>,
{
    if let Some(pid) = next {
        let _advisory = hint(pid, trace_id);
    }
    wait_for_with_trace(0, nohang, waitset, trace_id, waitset_wait, wait)
}

#[inline(always)]
fn wait_for_with_trace<WaitSetWait, WaitFn>(
    pid: u32,
    nohang: bool,
    waitset: WaitSet,
    trace_id: u64,
    mut waitset_wait: WaitSetWait,
    mut wait: WaitFn,
) -> crate::RtResult<WaitSet>
where
    WaitSetWait: FnMut(WaitSet, u64) -> crate::RtResult<WaitSet>,
    WaitFn: FnMut(u32, bool, u64) -> crate::RtResult<()>,
{
    let cancelled = waitset.contains(WaitSet::CANCEL);
    let mut waitset = without_cancel(waitset);
    if !nohang && pid == 0 {
        if cancelled {
            // The task already holds a cancellation (the Kernel strips CANCEL
            // and nothing in it produces one). Parking would delay the cancel
            // until an unrelated wake, so cross one non-blocking boundary and
            // resume with CANCEL as this wait's completion. The next Pending
            // is a fresh registration.
            return wait(0, true, trace_id).map(|()| WaitSet::CANCEL);
        }
        // TIMER0 is a deadline only when the caller asks for one; an event
        // wait parks until its events (no per-architecture periodic resume).
        if waitset.is_empty() {
            waitset = WaitSet::TIMER0;
        }
        // A rejection of this exact registered wait is not permission to
        // perform a different wait/requeue operation. Keep its traced status.
        return waitset_wait(waitset, trace_id);
    }
    wait(pid, nohang, trace_id).map(|()| WaitSet::NONE)
}

#[cfg(test)]
mod tests {
    use super::{cooperate_with_trace, wait_for_with_trace, without_cancel};

    #[test]
    fn status_only_and_event_result_select_the_exact_optional_copyout() {
        let mask = WaitSet::IPC_STOR | WaitSet::TIMER0;
        let mut bits = 0u64;
        let address = core::ptr::from_mut(&mut bits) as usize;
        let without = super::registered_wait_args(mask, 19, None);
        let with = super::registered_wait_args(mask, 19, Some(&mut bits));
        assert_eq!(
            without,
            crate::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_WAITSET_WAIT,
                mask.bits() as usize,
                19,
                0,
                0,
                0,
                0
            )
        );
        assert_eq!(
            with,
            crate::sys::Syscall6Args {
                a3: address,
                a4: 8,
                ..without
            }
        );
    }
    use abi::waitset::WaitSetFlags as WaitSet;
    use core::cell::Cell;

    #[test]
    fn without_cancel_strips_cancel_bit_only() {
        let waitset = WaitSet::EVENTFD | WaitSet::IPC_STOR | WaitSet::CANCEL;
        let actual = without_cancel(waitset);
        assert!(actual.contains(WaitSet::EVENTFD));
        assert!(actual.contains(WaitSet::IPC_STOR));
        assert!(!actual.contains(WaitSet::CANCEL));
    }

    #[test]
    fn canonical_event_wait_rejection_preserves_status_without_second_primitive() {
        let trace_id = 0xAABB_CCDD_EEFF_0011u64;
        let waitset_trace = Cell::new(0u64);
        let fallback_trace = Cell::new(0u64);
        let seen_waitset = Cell::new(WaitSet::NONE);
        let status = wait_for_with_trace(
            0,
            false,
            WaitSet::EVENTFD,
            trace_id,
            |waitset, trace_id| {
                seen_waitset.set(waitset);
                waitset_trace.set(trace_id);
                Err(crate::Status::err(
                    abi::errno::EAGAIN as i32,
                    crate::STATUS_FLAG_ERROR,
                    trace_id,
                ))
            },
            |pid, nohang, trace_id| {
                assert_eq!(pid, 0);
                assert!(!nohang);
                fallback_trace.set(trace_id);
                Err(crate::Status::err(
                    abi::errno::EINVAL as i32,
                    crate::STATUS_FLAG_ERROR,
                    trace_id,
                ))
            },
        )
        .unwrap_err();

        assert_eq!(waitset_trace.get(), trace_id);
        assert_eq!(
            fallback_trace.get(),
            0,
            "a rejected registered wait cannot change into a different operation"
        );
        assert!(!seen_waitset.get().contains(WaitSet::CANCEL));
        assert_eq!(status.trace_id, trace_id);
        assert_eq!(status.errno, abi::errno::EAGAIN as i32);
    }

    #[test]
    fn wait_for_with_trace_returns_early_on_waitset_success() {
        let trace_id = 0x2233_4455_6677_8899u64;
        let fallback_called = Cell::new(false);
        let status = wait_for_with_trace(
            0,
            false,
            WaitSet::IPC_STOR,
            trace_id,
            |_, status_trace| {
                assert_eq!(status_trace, trace_id);
                Ok(WaitSet::IPC_STOR)
            },
            |_, _, _| {
                fallback_called.set(true);
                Ok(())
            },
        );

        assert_eq!(status, Ok(WaitSet::IPC_STOR));
        assert!(!fallback_called.get());
    }

    #[test]
    fn every_registered_wait_error_preserves_errno_flags_and_trace_without_requeue() {
        for errno in [
            abi::errno::EBUSY,
            abi::errno::EPERM,
            abi::errno::ENOSYS,
            abi::errno::EFAULT,
        ] {
            let trace = 41;
            let result = wait_for_with_trace(
                0,
                false,
                WaitSet::TIMER0,
                trace,
                |mask, actual_trace| {
                    assert_eq!(mask, WaitSet::TIMER0);
                    assert_eq!(actual_trace, trace);
                    Err(crate::Status::err(
                        errno as i32,
                        crate::STATUS_FLAG_ERROR,
                        trace,
                    ))
                },
                |_, _, _| panic!("rejected event wait must not issue a second primitive"),
            )
            .unwrap_err();
            assert_eq!(result.errno, errno as i32);
            assert_eq!(result.flags, crate::STATUS_FLAG_ERROR);
            assert_eq!(result.trace_id, trace);
        }
    }

    #[test]
    fn explicit_target_and_nohang_waits_keep_their_own_operation() {
        for (pid, nohang) in [(4102, false), (4102, true), (0, true)] {
            let called = Cell::new(false);
            wait_for_with_trace(
                pid,
                nohang,
                WaitSet::IPC_STOR,
                51,
                |_, _| panic!("explicit target/nohang is not a registered event wait"),
                |actual_pid, actual_nohang, trace| {
                    assert_eq!((actual_pid, actual_nohang, trace), (pid, nohang, 51));
                    called.set(true);
                    Ok(())
                },
            )
            .unwrap();
            assert!(called.get());
        }
    }

    fn declined(errno: isize, trace: u64) -> crate::Status {
        crate::Status::err(errno as i32, crate::STATUS_FLAG_ERROR, trace)
    }

    #[test]
    fn declined_scheduler_hint_never_skips_the_registered_wait() {
        for errno in [abi::errno::ENOSYS, abi::errno::EBUSY, abi::errno::EINVAL] {
            let hinted = Cell::new(0u32);
            let waits = Cell::new(0u32);
            let completion = cooperate_with_trace(
                Some(4),
                false,
                WaitSet::IPC_STOR,
                77,
                |pid, trace| {
                    hinted.set(pid);
                    Err(declined(errno, trace))
                },
                |mask, trace| {
                    assert_eq!(trace, 77);
                    assert!(mask.contains(WaitSet::IPC_STOR));
                    assert!(!mask.contains(WaitSet::CANCEL));
                    waits.set(waits.get() + 1);
                    Ok(WaitSet::IPC_STOR)
                },
                |_, _, _| panic!("a blocking cooperate is one registered wait"),
            );
            assert_eq!(hinted.get(), 4);
            assert_eq!(
                waits.get(),
                1,
                "errno {errno}: the wait must still happen once"
            );
            assert_eq!(completion, Ok(WaitSet::IPC_STOR));
        }
    }

    #[test]
    fn declined_scheduler_hint_keeps_the_intentional_nohang_boundary() {
        let boundaries = Cell::new(0u32);
        let result = cooperate_with_trace(
            Some(2),
            true,
            WaitSet::TIMER0,
            9,
            |_, trace| Err(declined(abi::errno::ENOSYS, trace)),
            |_, _| panic!("nohang is not a registered wait"),
            |pid, nohang, trace| {
                assert_eq!((pid, nohang, trace), (0, true, 9));
                boundaries.set(boundaries.get() + 1);
                Ok(())
            },
        );
        assert_eq!(result, Ok(WaitSet::NONE));
        assert_eq!(boundaries.get(), 1);
    }

    #[test]
    fn wait_status_wins_over_an_accepted_hint() {
        let result = cooperate_with_trace(
            Some(3),
            false,
            WaitSet::TIMER0,
            5,
            |_, _| Ok(()),
            |_, trace| Err(declined(abi::errno::EBUSY, trace)),
            |_, _, _| panic!("a rejected registered wait is not retried as another primitive"),
        );
        assert_eq!(result.unwrap_err().errno, abi::errno::EBUSY as i32);
    }

    /// The Kernel side of one registered pid0 wait, reduced to what the libOS
    /// observes: ready bits present at registration complete without a park;
    /// otherwise the wait parks until a signal or its TIMER0 deadline.
    struct RegisteredWaitModel {
        ready: Cell<u64>,
        parks: Cell<u32>,
        signal_while_parked: Cell<u64>,
    }

    impl RegisteredWaitModel {
        fn new() -> Self {
            Self {
                ready: Cell::new(0),
                parks: Cell::new(0),
                signal_while_parked: Cell::new(0),
            }
        }
        fn wait(&self, mask: WaitSet) -> crate::RtResult<WaitSet> {
            let ready = self.ready.replace(0) & mask.bits();
            if ready != 0 {
                return Ok(WaitSet::from_bits_retain(ready));
            }
            self.parks.set(self.parks.get() + 1);
            let signal = self.signal_while_parked.replace(0) & mask.bits();
            if signal != 0 {
                Ok(WaitSet::from_bits_retain(signal))
            } else {
                Ok(mask & WaitSet::TIMER0)
            }
        }
    }

    #[test]
    fn wake_before_park_then_timeout_then_reregistered_wake_each_complete_once() {
        let kernel = RegisteredWaitModel::new();
        let run = |ws: WaitSet| {
            wait_for_with_trace(
                0,
                false,
                ws,
                1,
                |mask, _| kernel.wait(mask),
                |_, _, _| panic!("pid0 blocking wait is a registered wait"),
            )
        };
        // A wake published before the wait is registered is not lost.
        kernel.ready.set(WaitSet::IPC_STOR.bits());
        assert_eq!(
            run(WaitSet::IPC_STOR).unwrap() & WaitSet::IPC_STOR,
            WaitSet::IPC_STOR
        );
        assert_eq!(kernel.parks.get(), 0);
        // Nothing pending: the wait parks and the deadline ends it (timeout).
        assert_eq!(
            run(WaitSet::IPC_STOR | WaitSet::TIMER0),
            Ok(WaitSet::TIMER0)
        );
        assert_eq!(kernel.parks.get(), 1);
        // Re-registering after the timeout still sees the next real wake.
        kernel.signal_while_parked.set(WaitSet::IPC_STOR.bits());
        assert_eq!(
            run(WaitSet::IPC_STOR | WaitSet::TIMER0),
            Ok(WaitSet::IPC_STOR)
        );
        assert_eq!(kernel.parks.get(), 2);
    }

    #[test]
    fn event_waits_are_not_turned_into_periodic_timer_polls() {
        for ws in [WaitSet::IPC_STOR, WaitSet::IRQ_KBD | WaitSet::EVENTFD] {
            let seen = Cell::new(WaitSet::NONE);
            let _ = wait_for_with_trace(
                0,
                false,
                ws,
                3,
                |mask, _| {
                    seen.set(mask);
                    Ok(mask)
                },
                |_, _, _| panic!("blocking event wait is a registered wait"),
            );
            assert_eq!(seen.get(), ws, "no TIMER0 is added on any architecture");
        }
        // An empty set still needs a boundary that ends: the next tick.
        let seen = Cell::new(WaitSet::NONE);
        let _ = wait_for_with_trace(
            0,
            false,
            WaitSet::NONE,
            3,
            |mask, _| {
                seen.set(mask);
                Ok(mask)
            },
            |_, _, _| unreachable!(),
        );
        assert_eq!(seen.get(), WaitSet::TIMER0);
    }

    #[test]
    fn task_deadlines_reach_the_kernel_only_with_timer0() {
        use super::deadline_timeout_ns;
        assert_eq!(deadline_timeout_ns(WaitSet::TIMER0, None), 0);
        assert_eq!(deadline_timeout_ns(WaitSet::TIMER0, Some(0)), 1_000_000);
        assert_eq!(
            deadline_timeout_ns(WaitSet::TIMER0 | WaitSet::IPC_STOR, Some(10)),
            10_000_000
        );
        assert_eq!(deadline_timeout_ns(WaitSet::IPC_STOR, Some(10)), 0);
        assert_eq!(
            deadline_timeout_ns(WaitSet::TIMER0, Some(u64::MAX)),
            u64::MAX
        );
    }

    #[test]
    fn cancel_wins_over_park_and_the_next_wait_registers_again() {
        let kernel = RegisteredWaitModel::new();
        let boundaries = Cell::new(0u32);
        let run = |ws: WaitSet| {
            wait_for_with_trace(
                0,
                false,
                ws,
                7,
                |mask, _| kernel.wait(mask),
                |pid, nohang, _| {
                    assert_eq!((pid, nohang), (0, true));
                    boundaries.set(boundaries.get() + 1);
                    Ok(())
                },
            )
        };
        // A wake racing the cancel stays queued: cancel completes first,
        // without registering or parking.
        kernel.ready.set(WaitSet::EVENTFD.bits());
        assert_eq!(run(WaitSet::EVENTFD | WaitSet::CANCEL), Ok(WaitSet::CANCEL));
        assert_eq!((kernel.parks.get(), boundaries.get()), (0, 1));
        // Re-registering after the cancel sees the queued wake at once.
        assert_eq!(
            run(WaitSet::EVENTFD).unwrap() & WaitSet::EVENTFD,
            WaitSet::EVENTFD
        );
        // And a later re-registration parks until its deadline.
        assert_eq!(run(WaitSet::EVENTFD | WaitSet::TIMER0), Ok(WaitSet::TIMER0));
        assert_eq!(kernel.parks.get(), 1);
        // CANCEL alone never becomes a TIMER0 poll.
        assert_eq!(run(WaitSet::CANCEL), Ok(WaitSet::CANCEL));
        assert_eq!(kernel.parks.get(), 1);
    }

    #[test]
    fn many_resumes_issue_exactly_one_kernel_wait_each() {
        let kernel = RegisteredWaitModel::new();
        let calls = Cell::new(0u32);
        for round in 0..10_000u32 {
            if round % 3 == 0 {
                kernel.ready.set(WaitSet::IPC_STOR.bits());
            }
            let completion = cooperate_with_trace(
                (round % 2 == 0).then_some(2),
                false,
                WaitSet::IPC_STOR | WaitSet::TIMER0,
                u64::from(round),
                |_, trace| Err(declined(abi::errno::ENOSYS, trace)),
                |mask, _| {
                    calls.set(calls.get() + 1);
                    kernel.wait(mask)
                },
                |_, _, _| panic!("blocking cooperate is one registered wait"),
            )
            .unwrap();
            assert!(!completion.is_empty());
        }
        assert_eq!(calls.get(), 10_000);
    }
}
