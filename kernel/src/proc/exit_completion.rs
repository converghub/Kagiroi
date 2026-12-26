//! Native process completion registry and waitset subscription.
//! A personality supplies observer coordinates while its own state is locked.
use super::exit_completion_value::ExitPayload;
use crate::proc::exit_completion_core::CompletionState;
#[cfg(kagiroi_linux_personality_active)]
use crate::proc::exit_completion_core::completion_ready;
use crate::proc::exit_completion_core::{
    CompletionQuery, CompletionReservation, CompletionStore, ExecutionPresence, ExitSubscriptions,
    query_completion,
};
use crate::sync::Mutex;
#[cfg(kagiroi_linux_personality_active)]
use alloc::vec::Vec;

static COMPLETIONS: Mutex<CompletionStore<ExitPayload>> = Mutex::new(CompletionStore::new());
static EXIT_SUBSCRIPTIONS: Mutex<ExitSubscriptions> = Mutex::new(ExitSubscriptions::new());

pub(super) fn execution_presence(pid: u32) -> Option<ExecutionPresence> {
    #[cfg(target_arch = "x86_64")]
    {
        return crate::arch::x86_64::execution::completion_execution_presence(pid);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        if crate::proc::PROC_TABLE.lock().get_opt(pid).is_some() {
            Some(ExecutionPresence::Live)
        } else {
            Some(ExecutionPresence::Ended)
        }
    }
}

fn query(pid: u32, consume: bool) -> CompletionQuery<ExitPayload> {
    query_completion(
        || COMPLETIONS.lock().read(pid, consume),
        || execution_presence(pid),
    )
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn target_ended(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    completion_ready(query(pid, false))
}

fn subscribe(waiter: u32, target: u32) {
    EXIT_SUBSCRIPTIONS.lock().arm(waiter, target);
}

fn unsubscribe(waiter: u32) {
    EXIT_SUBSCRIPTIONS.lock().disarm(waiter);
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn matching(predicate: impl Fn(&ExitPayload) -> bool) -> Vec<(u32, bool)> {
    COMPLETIONS.lock().matching(predicate).collect()
}

/// Leave the selected committed record in the ledger until the observer
/// finishes its delivery and verifies it for consumption.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn peek_committed(
    pid: Option<u32>,
    predicate: impl Fn(&ExitPayload) -> bool,
) -> Option<(u32, ExitPayload)> {
    let mut store = COMPLETIONS.lock();
    let candidate = store
        .matching(predicate)
        .find_map(|(candidate, committed)| {
            (committed && pid.is_none_or(|pid| pid == candidate)).then_some(candidate)
        })?;
    match store.read(candidate, false) {
        CompletionState::Committed(value) => Some((candidate, value)),
        _ => unreachable!("same completion lock retains selected committed entry"),
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn consume_if(pid: u32, predicate: impl FnOnce(&ExitPayload) -> bool) -> bool {
    COMPLETIONS.lock().consume_if(pid, predicate)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn first_matching_id(predicate: impl Fn(&ExitPayload) -> bool) -> Option<u32> {
    COMPLETIONS
        .lock()
        .matching(predicate)
        .next()
        .map(|(full, _)| full)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn update_payloads(update: impl FnMut(&mut ExitPayload) -> bool) -> bool {
    COMPLETIONS.lock().update_payloads(update)
}

/// Admission for exactly one native record. The adapter submits the facts
/// under its own observation lock and cannot consume the retirement owner.
pub(crate) struct ExitRecordSlot<'a> {
    pid: u32,
    owner: &'a mut Option<CompletionReservation>,
}

impl ExitRecordSlot<'_> {
    pub(crate) fn stage(self, value: ExitPayload) {
        *self.owner = COMPLETIONS.lock().reserve(self.pid, value);
    }
}

fn reserve(pid: u32, stage: impl FnOnce(ExitRecordSlot<'_>)) -> Option<CompletionReservation> {
    // The producer's actual retirement operation supplies the stronger custody.
    // This pre-effect check rejects arbitrary missing identities.
    if crate::proc::PROC_TABLE.lock().get_opt(pid).is_none() {
        return None;
    }
    let mut owner = None;
    stage(ExitRecordSlot {
        pid,
        owner: &mut owner,
    });
    owner
}

fn commit(owner: CompletionReservation) -> ExitPayload {
    let pid = owner.pid();
    let mut ledger = COMPLETIONS.lock();
    if !ledger.commit(owner) {
        completion_fail_stop();
    }
    let value = match ledger.read(pid, false) {
        CompletionState::Committed(value) => value,
        _ => completion_fail_stop(),
    };
    drop(ledger);
    let ready = EXIT_SUBSCRIPTIONS.lock().finish(pid);
    for waiter in ready {
        crate::sched::waitset::signal(waiter, abi::waitset::WAITSET_PROC_EXIT);
        crate::sched::wake_pid(waiter);
    }
    value
}

#[cfg(target_arch = "aarch64")]
fn cancel_still_live(owner: CompletionReservation) {
    let live = crate::proc::PROC_TABLE
        .lock()
        .get_opt(owner.pid())
        .is_some();
    if !COMPLETIONS.lock().cancel_live(owner, live) {
        completion_fail_stop();
    }
}

fn completion_fail_stop() -> ! {
    #[cfg(target_arch = "aarch64")]
    crate::proc::proc_group_exit_preclaimed_fail_stop();
    #[cfg(not(target_arch = "aarch64"))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PlatformStopReason::X86CurrentExecution,
        &[],
    );
}

/// The private success continuation invokes the real release itself. A copied
/// public receipt cannot enter commit. No completion lock spans the effect.
#[cfg(target_arch = "aarch64")]
pub(crate) fn release_aarch64(
    pid: u32,
    stage: impl FnOnce(ExitRecordSlot<'_>),
    after_release: impl FnOnce(),
) -> Result<ExitPayload, crate::proc::ProcError> {
    crate::proc::with_deferred_slot_reuse(pid, || {
        let owner = reserve(pid, stage).ok_or(crate::proc::ProcError::Busy)?;
        match crate::proc::release_with_teardown_receipt(pid) {
            Ok(_receipt) => {
                // Unknown/panicking suffix leaves the reservation Retiring.
                after_release();
                Ok(commit(owner))
            }
            Err(error) => {
                cancel_still_live(owner);
                Err(error)
            }
        }
    })
}

#[cfg(target_arch = "x86_64")]
#[must_use = "losing the real retirement owner must not fabricate completion"]
pub(crate) struct X86ExitPublication {
    completion: Option<CompletionReservation>,
    retirement: Option<crate::arch::x86_64::execution::PreparedX86ExecutionRetirementV1>,
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn prepare_x86(
    pid: u32,
    stage: impl FnOnce(ExitRecordSlot<'_>),
    retirement: crate::arch::x86_64::execution::PreparedX86ExecutionRetirementV1,
) -> Option<X86ExitPublication> {
    if retirement.pid() != pid {
        return None;
    }
    Some(X86ExitPublication {
        completion: Some(reserve(pid, stage)?),
        retirement: Some(retirement),
    })
}

#[cfg(target_arch = "x86_64")]
impl X86ExitPublication {
    pub(crate) fn commit(mut self) {
        let retirement = self
            .retirement
            .take()
            .unwrap_or_else(|| completion_fail_stop());
        let _receipt = retirement.commit_absent_infallible();
        commit(
            self.completion
                .take()
                .unwrap_or_else(|| completion_fail_stop()),
        );
    }
}

#[cfg(target_arch = "x86_64")]
impl Drop for X86ExitPublication {
    fn drop(&mut self) {
        // Outcome-unknown loss cannot run the prepared owner's rollback Drop.
        // Retain both its execution fence/claim and the Retiring entry.
        if let Some(retirement) = self.retirement.take() {
            core::mem::forget(retirement);
        }
    }
}

pub(crate) fn native_exit_wait(waiter: u32, target: u32, flags: u64) -> isize {
    use abi::syscall::{
        EXO_WAIT_FLAG_ARM_EXIT_V1, EXO_WAIT_FLAG_DISARM_EXIT_V1, EXO_WAIT_FLAG_OBSERVE_EXIT_V1,
    };
    use abi::waitset::ExitWaitReplyV1;

    if flags == EXO_WAIT_FLAG_DISARM_EXIT_V1 {
        unsubscribe(waiter);
        return 0;
    }
    let armed = flags == EXO_WAIT_FLAG_ARM_EXIT_V1;
    if armed {
        // An exit before this registration is seen by the query. An exit
        // after it leaves the readiness bit for the caller's WaitSet.
        subscribe(waiter, target);
    }
    let result = query(target, flags != EXO_WAIT_FLAG_OBSERVE_EXIT_V1);
    if armed && !matches!(result, CompletionQuery::Pending) {
        unsubscribe(waiter);
    }
    match result {
        CompletionQuery::Completed(value) if armed => {
            ExitWaitReplyV1::Exited(value.status).encode() as isize
        }
        CompletionQuery::Completed(value) => value.status as isize,
        CompletionQuery::Pending if armed => ExitWaitReplyV1::Armed.encode() as isize,
        CompletionQuery::Unavailable if armed => ExitWaitReplyV1::Retry.encode() as isize,
        CompletionQuery::Pending | CompletionQuery::Unavailable => -abi::errno::EAGAIN,
        CompletionQuery::Absent => -abi::errno::ENOENT,
    }
}

#[cfg(all(target_arch = "aarch64", not(kagiroi_linux_personality_active)))]
pub(crate) fn release_and_record_exit_status(
    pid: u32,
    status: i32,
    after_release: impl FnOnce(),
) -> Result<(), crate::proc::ProcError> {
    let payload = crate::proc::exit_completion_value::ExitPayload {
        signal: None,
        status,
        #[cfg(kagiroi_linux_personality_active)]
        parent: 0,
        #[cfg(kagiroi_linux_personality_active)]
        reported_pid: pid,
        #[cfg(kagiroi_linux_personality_active)]
        group: 0,
    };
    crate::proc::exit_completion::release_aarch64(
        pid,
        |record| record.stage(payload),
        after_release,
    )
    .map(|_| ())
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn prepare_x86_exit_status(
    pid: u32,
    status: i32,
    retirement: crate::arch::x86_64::execution::PreparedX86ExecutionRetirementV1,
) -> Option<impl FnOnce()> {
    let payload = crate::proc::exit_completion_value::ExitPayload {
        signal: None,
        status,
    };
    let publication =
        crate::proc::exit_completion::prepare_x86(pid, |record| record.stage(payload), retirement)?;
    Some(move || {
        publication.commit();
    })
}
