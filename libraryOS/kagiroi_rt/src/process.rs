#[cfg(target_arch = "x86_64")]
use abi::syscall::SYS_SCHED_FETCH_PREEMPTED;
use abi::syscall::{
    SYS_EXO_SCHED_HANDOFF, SYS_EXO_YIELD_TO, SYS_GETPID, SYS_SCHED_PREEMPT_EVENT_ACK,
    SYS_SCHED_PREEMPT_EVENT_QUERY, SYS_SCHED_SET_NEXT,
};

#[inline(always)]
pub fn getpid() -> crate::RtResult<u32> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if crate::aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_TASK_IDENTITY != 0
    {
        let identity: u64;
        unsafe {
            core::arch::asm!("mrs {}, tpidrro_el0", out(reg) identity, options(nomem, nostack, preserves_flags));
        }
        let pid = identity as u32;
        if pid != 0 {
            return Ok(pid);
        }
    }
    let trace_id = crate::trace::next_trace_id();
    crate::sys::syscall1_with_trace(SYS_GETPID, 0, trace_id)
        .and_then(|pid| pid_from_usize(pid, trace_id))
}

#[inline(always)]
pub fn sched_set_next(core: usize, pid: u32) -> crate::RtResult<()> {
    crate::sys::syscall3(SYS_SCHED_SET_NEXT, core, pid as usize, 0).map(|_| ())
}

#[inline(always)]
pub fn sched_handoff_to(pid: u32, budget: u32) -> crate::RtResult<()> {
    crate::sys::syscall3(
        SYS_EXO_SCHED_HANDOFF,
        pid as usize,
        budget.max(1) as usize,
        0,
    )
    .map(|_| ())
}

#[inline(always)]
pub fn sched_preempt_event_query(core: usize) -> crate::RtResult<abi::sched::SchedPreemptEventV1> {
    let core_id = u32::try_from(core).map_err(|_| {
        crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            crate::trace::next_trace_id(),
        )
    })?;
    // PREEMPT_EVENT_CONSUMER is Kernel-minted lifecycle authority and is
    // deliberately forbidden to generic claim. The query syscall validates
    // the resident projection and fails closed when that projection is absent.
    let mut event = abi::sched::SchedPreemptEventV1::empty(core_id);
    crate::sys::syscall3(
        SYS_SCHED_PREEMPT_EVENT_QUERY,
        core,
        (&mut event as *mut abi::sched::SchedPreemptEventV1) as usize,
        core::mem::size_of::<abi::sched::SchedPreemptEventV1>(),
    )?;
    if !event.has_valid_layout() || event.core_id as usize != core {
        return Err(crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            crate::trace::next_trace_id(),
        ));
    }
    Ok(event)
}

#[inline(always)]
pub fn sched_preempt_event_ack(event: &abi::sched::SchedPreemptEventV1) -> crate::RtResult<()> {
    if !event.is_ack_request() {
        return Err(crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            crate::trace::next_trace_id(),
        ));
    }
    crate::sys::syscall3(
        SYS_SCHED_PREEMPT_EVENT_ACK,
        (event as *const abi::sched::SchedPreemptEventV1) as usize,
        core::mem::size_of::<abi::sched::SchedPreemptEventV1>(),
        0,
    )
    .map(|_| ())
}

/// x86_64 compatibility-only scalar consumer. The architecture does not
/// advertise `SCHED_PREEMPT_EVENT_V1`; callers must not treat this path as
/// versioned or acceptance-eligible evidence.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn sched_fetch_preempted_legacy(core: usize) -> crate::RtResult<u32> {
    crate::sys::syscall1(SYS_SCHED_FETCH_PREEMPTED, core)
        .and_then(|pid| pid_from_usize(pid, crate::trace::next_trace_id()))
}

#[inline(always)]
pub fn sched_ready_hint(pid: u32) -> crate::RtResult<()> {
    sched_set_next(0, pid)?;
    #[cfg(target_arch = "aarch64")]
    {
        let _ = sched_set_next(1, pid);
    }
    Ok(())
}

#[deprecated(note = "use sched_handoff_to")]
#[inline(always)]
pub fn run_for(pid: u32, quantum: u32) -> crate::RtResult<()> {
    sched_handoff_to(pid, quantum)
}

#[inline(always)]
pub fn yield_to(pid: u32) -> crate::RtResult<()> {
    crate::sys::syscall1(SYS_EXO_YIELD_TO, pid as usize).map(|_| ())
}

#[inline(always)]
fn pid_from_usize(pid: usize, trace_id: u64) -> crate::RtResult<u32> {
    u32::try_from(pid).map_err(|_| {
        crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            trace_id,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{pid_from_usize, sched_preempt_event_ack};

    #[test]
    fn pid_from_usize_preserves_trace_id_on_width_error() {
        let trace_id = 0x1122_3344_5566_7788u64;
        let err = pid_from_usize((u32::MAX as usize) + 1, trace_id).unwrap_err();
        assert_eq!(err.errno, abi::errno::EINVAL as i32);
        assert_eq!(err.flags, crate::STATUS_FLAG_ERROR);
        assert_eq!(err.trace_id, trace_id);
    }

    #[test]
    fn preempt_event_ack_rejects_non_published_state_before_syscall() {
        let err = sched_preempt_event_ack(&abi::sched::SchedPreemptEventV1::empty(0))
            .expect_err("empty event must not be ACK eligible");
        assert_eq!(err.errno, abi::errno::EINVAL as i32);
    }
}
