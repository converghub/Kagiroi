//! Short dispatch custody for an already registered timer wait. The caller
//! supplies the real configuration writer; this core cannot mint that writer.

#[derive(Clone, Copy)]
pub(crate) struct TimedWaitStateV1 {
    pub blocked: bool,
    pub is_waitset: bool,
    pub wait_mask: u64,
    pub ready_mask: u64,
    pub deadline_tick: u64,
    pub out_ptr: u64,
    pub out_len: u32,
}

/// Configuration identity only. Production wraps this after acquiring its
/// real writer and atomically publishing the exact EXO_WAITSET registration.
#[derive(Clone, Copy)]
pub(crate) struct WaitRegistrationV1 {
    pub wait_mask: u64,
    pub deadline_tick: u64,
    pub out_ptr: u64,
    pub out_len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisteredWaitPhaseV1 {
    Waiting,
    CompletionCaptured,
    Finished,
    OwnershipTransferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CapturedWaitCompletionV1 {
    pub(crate) events: u64,
    pub(crate) result: isize,
}

/// Logical once ownership only: no active-operation pin or config writer is
/// retained across waiting, Busy re-evaluation, WFI, or a dispatch attempt.
#[must_use]
pub(crate) struct RegisteredWaitLifetimeV1<Registration> {
    registration: Registration,
    phase: RegisteredWaitPhaseV1,
    captured: Option<CapturedWaitCompletionV1>,
}

#[must_use]
pub(crate) struct RegisteredWaitReturnPermitV1(CapturedWaitCompletionV1);

impl RegisteredWaitReturnPermitV1 {
    pub(crate) fn into_completion(self) -> CapturedWaitCompletionV1 {
        self.0
    }
}

impl<Registration> RegisteredWaitLifetimeV1<Registration> {
    pub(crate) fn new(registration: Registration) -> Self {
        Self {
            registration,
            phase: RegisteredWaitPhaseV1::Waiting,
            captured: None,
        }
    }
    pub(crate) fn registration(&self) -> &Registration {
        &self.registration
    }
    pub(crate) fn phase(&self) -> RegisteredWaitPhaseV1 {
        self.phase
    }
    pub(crate) fn capture(&mut self, completion: CapturedWaitCompletionV1) -> Result<(), ()> {
        if self.phase != RegisteredWaitPhaseV1::Waiting {
            return Err(());
        }
        self.captured = Some(completion);
        self.phase = RegisteredWaitPhaseV1::CompletionCaptured;
        Ok(())
    }
    pub(crate) fn finish_after_exact_cleanup(
        &mut self,
    ) -> Result<RegisteredWaitReturnPermitV1, ()> {
        if self.phase != RegisteredWaitPhaseV1::CompletionCaptured {
            return Err(());
        }
        let completion = self.captured.take().ok_or(())?;
        self.phase = RegisteredWaitPhaseV1::Finished;
        Ok(RegisteredWaitReturnPermitV1(completion))
    }
    pub(crate) fn transfer_after_actual_handoff(&mut self) -> Result<(), ()> {
        if self.phase != RegisteredWaitPhaseV1::Waiting {
            return Err(());
        }
        self.phase = RegisteredWaitPhaseV1::OwnershipTransferred;
        Ok(())
    }
}

/// No runnable selection remains in the registered wait's local WFI path.
/// IRQ/WFI counts grant no timer readiness; only the registered tick does.
/// Reservation/PID/core eligibility is a separate query of the exact live
/// registration, rather than this wait's self-blocked dispatch predicate.
pub(crate) fn empty_wait_completion(
    mask: u64,
    ready_mask: u64,
    deadline_tick: Option<u64>,
    now_tick: u64,
) -> Option<u64> {
    let matching = ready_mask & mask;
    if matching != 0 {
        return Some(matching);
    }
    if deadline_tick.is_some_and(|deadline| now_tick >= deadline) {
        return Some(mask & abi::waitset::WAITSET_TIMER0);
    }
    None
}

pub(crate) fn register_wait<Writer, Error>(
    registration: WaitRegistrationV1,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    write: impl FnOnce(WaitRegistrationV1),
) -> Result<WaitRegistrationV1, Error> {
    let _writer = acquire()?;
    write(registration);
    Ok(registration)
}

#[must_use]
pub(crate) struct TimedWaitDispatchCustodyV1<Writer> {
    pid: u32,
    _writer: Writer,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl<Writer> TimedWaitDispatchCustodyV1<Writer> {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }
}

pub(crate) enum TimedWaitDispatchAttemptV1<Writer> {
    Ready(TimedWaitDispatchCustodyV1<Writer>),
    AlreadyReady,
}

/// Exact registered-configuration contention or an actual return-admission
/// deferral can preserve Waiting. Other selection/publication errors retain
/// their original failure; an errno alone is never classified as contention.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TimedWaitDispatchFailureV1 {
    Contended,
    Failed(isize),
}

pub(crate) fn dispatch_prepared_timed_wait<Selected, Wait, Error, Output>(
    selected: Selected,
    prepared: Result<Option<Wait>, Error>,
    writer_contended: impl FnOnce(&Error) -> bool,
    empty: Output,
    dispatch: impl FnOnce(Selected, Wait) -> Result<Output, TimedWaitDispatchFailureV1>,
) -> Result<Output, TimedWaitDispatchFailureV1> {
    match prepared {
        Ok(Some(wait)) => dispatch(selected, wait),
        Ok(None) => {
            drop(selected);
            Ok(empty)
        }
        Err(error) => {
            drop(selected);
            if writer_contended(&error) {
                Err(TimedWaitDispatchFailureV1::Contended)
            } else {
                Err(TimedWaitDispatchFailureV1::Failed(-abi::errno::EBUSY))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TimedWaitDispatchErrorV1<Error> {
    Acquisition(Error),
    InvalidState,
}

pub(crate) fn prepare_timed_wait_dispatch<Writer, Error>(
    pid: u32,
    registration: WaitRegistrationV1,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    read: impl FnOnce() -> TimedWaitStateV1,
) -> Result<TimedWaitDispatchAttemptV1<Writer>, TimedWaitDispatchErrorV1<Error>> {
    if pid == 0 {
        return Err(TimedWaitDispatchErrorV1::InvalidState);
    }
    let writer = acquire().map_err(TimedWaitDispatchErrorV1::Acquisition)?;
    let state = read();
    if !state.blocked
        || !state.is_waitset
        || state.wait_mask & abi::waitset::WAITSET_TIMER0 == 0
        || registration.deadline_tick == 0
        || state.wait_mask != registration.wait_mask
        || state.out_ptr != registration.out_ptr
        || state.out_len != registration.out_len
        || (state.deadline_tick != registration.deadline_tick
            && !(state.deadline_tick == 0 && state.ready_mask & abi::waitset::WAITSET_TIMER0 != 0))
    {
        return Err(TimedWaitDispatchErrorV1::InvalidState);
    }
    if state.ready_mask & state.wait_mask != 0 {
        return Ok(TimedWaitDispatchAttemptV1::AlreadyReady);
    }
    if state.deadline_tick == 0 {
        return Err(TimedWaitDispatchErrorV1::InvalidState);
    }
    Ok(TimedWaitDispatchAttemptV1::Ready(
        TimedWaitDispatchCustodyV1 {
            pid,
            _writer: writer,
            _not_send_sync: core::marker::PhantomData,
        },
    ))
}
