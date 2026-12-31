//! Native controls that must follow the exact task release, or be rolled back.
use super::task_resources::{Registry, Task, TaskAdmission};
use super::thread_membership as membership;
use crate::arch::aarch64::syscall::{
    ProcControlExitTransaction, begin_proc_control_exit_transaction,
    commit_proc_control_exit_transaction, rollback_proc_control_exit_transaction,
};
use crate::sched::futex_queue;

pub(crate) struct Controls {
    pid: u32,
    clear_word: u64,
    page: Option<ProcControlExitTransaction>,
}

impl Controls {
    pub(crate) fn begin(pid: u32, reason: i32) -> Self {
        let clear_word = membership::take_retirement_word(pid);
        let page = begin_proc_control_exit_transaction(pid, reason);
        Self {
            pid,
            clear_word,
            page,
        }
    }

    pub(crate) fn commit(&mut self) {
        if let Some(page) = self.page.take() {
            commit_proc_control_exit_transaction(page);
        }
        let clear = core::mem::take(&mut self.clear_word);
        if clear != 0 {
            clear_retirement_word(self.pid, clear);
        }
    }

    /// Only the successful release continuation commits the controls.
    /// A rejected release must keep every pending wake and return context.
    pub(crate) fn finish(self) {
        let pid = self.pid;
        super::retained_exit::finish(pid);
        super::event_upcall::retire(pid);
        futex_queue::futex_disarm(pid);
        crate::arch::aarch64::usermode::context::invalidate_context(pid);
        crate::sched::clear_pid_stats(pid);
    }

    pub(crate) fn rollback(self) {
        if self.clear_word != 0 {
            membership::set_retirement_word(self.pid, self.clear_word);
        }
        if let Some(page) = self.page {
            let _ = rollback_proc_control_exit_transaction(page);
        }
    }
}

impl<R, G> Registry<R, G>
where
    Task<R, G>: TaskAdmission,
{
    /// Copy credentials from the same row as the exit facts. Only a
    /// committed, reparented record may be projected to a parent.
    pub(crate) fn release_and_notify(
        &self,
        pid: u32,
        reason: super::exit_completion_value::ExitReason,
        after_release: impl FnOnce(u32),
    ) -> Result<(), super::ProcError> {
        let group = membership::leader_or_enroll(pid);
        let mut creds = None;
        let payload = super::exit_completion::release_aarch64(
            pid,
            |record| creds = self.stage_exit(pid, group, reason, record),
            || after_release(group),
        )?;
        let info = creds.map(|ids| (payload.reason().child_record(payload.reported_pid), ids));
        self.notify_parent(pid, payload.parent, info);
        publish_notification(pid);
        Ok(())
    }

    /// Keep a retiring leader as the scheduler predecessor while peers
    /// still use the address space. Complete an earlier wait before checking
    /// the roster, then check the roster again after registering the wait.
    pub(crate) fn park_retiring_leader(
        &self,
        pid: u32,
        tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    ) -> bool {
        use crate::sched::waitset;
        let ticket = self
            .lock()
            .entry(pid)
            .or_insert_with(|| Task::<R, G>::new(pid))
            .leader_wait
            .take();
        if let Some(ticket) = ticket {
            let _ = waitset::finish_registered_wait(&ticket, pid);
        }
        if membership::leader_or_enroll(pid) != pid || membership::roster_len(pid) <= 1 {
            return false;
        }
        let address = membership::take_retirement_word(pid);
        if address != 0 {
            clear_retirement_word(pid, address);
        }
        crate::sched::exit_fence::park_waiting_for_peer(
            pid,
            tf,
            waitset::BLOCK_REASON_LINUX_LAST_THREAD,
            |ticket| {
                self.lock()
                    .entry(pid)
                    .or_insert_with(|| Task::<R, G>::new(pid))
                    .leader_wait = Some(ticket);
            },
            || membership::roster_len(pid) <= 1,
        );
        true
    }
}

/// The retiring task has lost its own translation. Clear its registered
/// word through a surviving member of the same address space, then wake
/// only that group's exact join registration.
pub(crate) fn clear_retirement_word(pid: u32, clear_child_tid: u64) {
    let zeros = 0u32.to_le_bytes();
    let members = membership::roster(pid);
    if let Some(peer) = members.iter().copied().find(|member| {
        *member != pid && *member != 0 && crate::proc::PROC_TABLE.lock().get_opt(*member).is_some()
    }) {
        // A surviving member may be changing this same address space. The
        // actual release has dropped its teardown guards. Keep the peer's
        // translation installed while the exact user-access writer quiesces.
        let copy = crate::arch::aarch64::usermode::copy::with_user_copy_root(peer, || {
            crate::arch::aarch64::usermode::copy::copy_bytes_to_installed_process_quiescent_diagnostic(
                peer, clear_child_tid, &zeros,
            )
        });
        let stored = matches!(copy, Ok(Ok(())));
        let joiner = if stored {
            futex_queue::wake_joiner(pid, clear_child_tid, &members)
        } else {
            None
        };
        if joiner.is_none() {
            let group = membership::leader_or_enroll(pid);
            let _ = futex_queue::wake(clear_child_tid, group, u32::MAX, u32::MAX);
        }
    }
}

/// Publish the terminal notification after the same process release committed.
pub(crate) fn publish_notification(pid: u32) {
    use crate::sched::target_wait;
    target_wait::clear_wait_pid(pid);
    let waiters = target_wait::take_waiters_for_target(pid);
    let _ = crate::sched::waitset::publish_targets(waiters, abi::waitset::WAITSET_IPC_STOR);
    {
        let _ = crate::sched::execution_clone_origin::release_vfork_parent_for_child_v1(pid);
    }
}

use super::exit_completion_value::ExitReason;
use super::resident_task::TASKS;
use crate::proc::retained_exit::{RetainedExit, pending as linux_terminal_intent};
use crate::storage::private_input::linux_compat_ephemeral_private_file_process_exit_v1;

fn linux_cleanup_thread_exit(pid: u32, status: ExitReason) -> bool {
    if pid == 0 || crate::proc::is_reserved_pid(pid) {
        return false;
    }
    if !super::pid_domain_active::drain_init(pid) {
        return false;
    }
    super::succession::abandon(pid);
    super::own_image_custody::discard_owner(pid);
    let mut controls = Controls::begin(pid, status.native());
    if release_and_record_exit_status(pid, status, || {
        crate::sched::descriptor_wait::active::retire(pid);
        controls.commit();
        let remain = TASKS.detach_released(
            pid,
            super::resident_connections::retire_actor,
            |init| TASKS.notify_parent(pid, init, None),
            linux_unregister_thread,
        );
        crate::serial_println!(
            "[LINUX][THREAD_EXIT] pid={} status={} remain={}",
            pid,
            status,
            remain
        );
    })
    .is_err()
    {
        controls.rollback();
        return false;
    }
    controls.finish();
    true
}
pub(crate) fn linux_cleanup_thread_group_exit(pid: u32, status: ExitReason) -> bool {
    if pid == 0 || crate::proc::is_reserved_pid(pid) {
        return false;
    }
    if !super::pid_domain_active::drain_init(membership::leader_or_enroll(pid)) {
        return false;
    }
    crate::sched::exit_fence::with_group(
        pid,
        || TASKS.peer_retirement(pid),
        |tgid, reclaimer, count| {
            crate::serial_println!(
                "[LINUX][THREAD_GROUP_EXIT] pid={} tgid={} reclaimer={} status={} members={}",
                pid,
                tgid,
                reclaimer,
                status,
                count
            );
        },
        |member| linux_cleanup_thread_exit(member, status),
    )
}

fn linux_with_exit_fence(pid: u32, members: &[u32], release: impl FnOnce(bool) -> bool) -> bool {
    crate::sched::exit_fence::with_exact_set(pid, members, || TASKS.peer_retirement(pid), release)
}

pub(crate) fn retire_linux_subject(pid: u32, group: bool, reason: ExitReason) -> bool {
    if group {
        return linux_cleanup_thread_group_exit(pid, reason);
    }
    linux_with_exit_fence(pid, &[pid], |_| linux_cleanup_thread_exit(pid, reason))
}

/// A fatal thread is never allowed to execute another user instruction. A
/// retained group leader is still a live scheduler predecessor: use the same
/// typed runnable handoff used by yield, with its own exact row preserved.
pub(crate) fn before_linux_user_return(
    pid: u32,
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    pstate: u64,
    withdraw: impl FnOnce() -> bool,
) -> bool {
    use crate::arch::aarch64::usermode::context;
    let intent = super::call_filter_active::pending(pid)
        .map(|(group, signal)| (group, !group, ExitReason::Signal(signal)))
        .or_else(|| {
            linux_terminal_intent(pid).map(|(scope, status)| {
                let retire_group = scope != RetainedExit::Thread;
                let wait_for_peers = scope == RetainedExit::NamespaceLeader;
                (retire_group, wait_for_peers, ExitReason::Exited(status))
            })
        });
    let Some((group, wait_for_peers, reason)) = intent else {
        // A thread that goes on alone, or the leader in whose place it does.
        if super::succession::before_return(pid, tf, withdraw) {
            return true;
        }
        // A signal the group handles enters the libOS (stage B2-1).
        return super::event_upcall::before_return(pid, tf, pstate);
    };
    super::succession::abandon(pid);
    if !withdraw() {
        context::wait_for_interrupt_preserving_exception_return();
        return true;
    }
    if wait_for_peers && TASKS.park_retiring_leader(pid, tf) {
        return true;
    }
    let retired = retire_linux_subject(pid, group, reason);
    crate::sched::exit_fence::continue_retirement(pid, tf, retired, |other| {
        super::call_filter_active::pending(other).is_none()
    });
    true
}

pub(crate) fn linux_switch_after_exit(tf: &mut crate::arch::aarch64::usermode::TrapFrame) -> bool {
    crate::arch::aarch64::usermode::switch_after_current_retirement(tf);
    true
}

/// Admission and the fatal group mark share the exact task row. A
/// registered process always resumes through the retirement frontier.
/// Keep the immediate fallback outside the registry lock.
pub(crate) fn force_exit_group_from_fault(
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    pid: u32,
    signal: u8,
    require_row: bool,
    failure: Option<abi::fatal_page_fault_failure::Record>,
) -> bool {
    let reason = ExitReason::Signal(signal);
    let mut states = TASKS.lock();
    let enrolled = states.contains_key(&pid);
    if require_row && !enrolled {
        return false;
    }
    if enrolled && let Some(failure) = failure {
        crate::memory::mapping_lease::observe_fatal_page_fault_failure(failure);
    }
    if enrolled {
        return crate::proc::call_filter_active::mark_fatal(&mut states, pid, true, signal);
    }
    drop(states);
    linux_cleanup_thread_group_exit(pid, reason) && linux_switch_after_exit(tf)
}

/// A busy target's group receives the same retained intent as a fatal
/// filter outcome. No transient release failure reaches the sender.
pub(crate) fn linux_deliver_signal(
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    caller_pid: u32,
    target: super::event_upcall::Destination,
    sig: u32,
) -> Result<bool, isize> {
    if !super::event_upcall::needs_termination(caller_pid, target, sig)? {
        return Ok(false);
    }
    let target_tid = target.tid;
    let reason = ExitReason::Signal(sig as u8);
    let retired = TASKS.terminate_group(caller_pid, target_tid, sig as u8, |members| {
        crate::serial_println!(
            "[LINUX][SIGNAL_TERMINATE] caller_pid={} target_tid={} target_tgid={} sig={} status={} members={} role=linux_signal_termination schema=kagiroi.linux.signal_termination.v1 signal_is_proof=0 acceptance_eligible=0 direct_merge=0 release_proof=0",
            caller_pid,
            target_tid,
            membership::leader_or_enroll(target_tid),
            sig,
            reason.native(),
            members.len()
        );
        linux_cleanup_thread_group_exit(target_tid, reason)
    });
    if !retired {
        return Ok(false);
    }
    Ok(linux_switch_after_exit(tf))
}

pub(crate) fn linux_unregister_thread(pid: u32) -> (u32, usize) {
    if pid == 0 {
        return (0, 0);
    }
    let (tgid, remain) = membership::retire(pid);
    if remain == 1
        && (super::call_filter_active::pending(tgid).is_some()
            || matches!(
                linux_terminal_intent(tgid),
                Some((RetainedExit::NamespaceLeader, _))
            )
            || super::succession::outlasts(tgid))
    {
        crate::sched::waitset::signal(tgid, abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
        crate::sched::wake_pid(tgid);
    }
    linux_compat_ephemeral_private_file_process_exit_v1(pid, tgid, remain == 0);
    (tgid, remain)
}

/// The registry binds the exact release, terminal reservation and parent
/// publication. Private files retire with the original thread group.
pub(crate) fn release_and_record_exit_status(
    pid: u32,
    status: impl Into<ExitReason>,
    after_release: impl FnOnce(),
) -> Result<(), crate::proc::ProcError> {
    TASKS.release_and_notify(pid, status.into(), |tgid| {
        after_release();
        linux_compat_ephemeral_private_file_process_exit_v1(pid, tgid, false);
    })
}
