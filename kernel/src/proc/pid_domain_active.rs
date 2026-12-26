//! Admission and leaf-first retirement for generation-owned execution domains.
use super::exit_completion_value::ExitReason;
use super::pid_domain::Membership;
use super::resident_task::TASKS;
use super::retained_exit::{RetainedExit, retain};
use super::{ClonePeerRetirementV1, PROC_TABLE, ProcCloneChildPidReservationV1};
use super::{thread_exit, thread_membership};
use crate::arch::aarch64::usermode::TrapFrame;
use abi::errno::{EBUSY, ENOMEM, ENOSPC, EOPNOTSUPP, ESRCH};
use abi::linux_entry::DomainCall;
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DOMAIN_INODE_BASE: u64 = 1 << 63;
static NEXT_DOMAIN: AtomicU64 = AtomicU64::new(DOMAIN_INODE_BASE + 1);
static HAS_DOMAIN: AtomicBool = AtomicBool::new(false);

pub(crate) fn inode(member: &Membership) -> u64 {
    DOMAIN_INODE_BASE | member.domain_id()
}

pub(crate) fn has_domain() -> bool {
    HAS_DOMAIN.load(Ordering::Acquire)
}

pub(crate) fn reserve_domain() -> Result<u64, isize> {
    NEXT_DOMAIN
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| -ENOSPC)
}

/// Bind retirement before exposing any address or publishing the child.
pub(crate) fn prepare_child(
    base: &Membership,
    child: &ProcCloneChildPidReservationV1<'_>,
    thread_group: Option<u32>,
    new_domain: Option<u64>,
) -> Result<(Membership, Option<Arc<ClonePeerRetirementV1>>), isize> {
    let member = if thread_group.is_some() {
        base.thread(child.pid())?
    } else {
        base.child(child.pid(), new_domain)?
    };
    if let Some(init) = base.init() {
        // The native group retires its own threads before its leader.
        child
            .bind_retirement_parent(thread_group.unwrap_or(init))
            .map_err(|_| -EBUSY)?;
        if base.closing() {
            return Err(-ENOMEM);
        }
    }
    if new_domain.is_some() {
        HAS_DOMAIN.store(true, Ordering::Release);
    }
    let peer = if member.init().is_some() {
        Some(Arc::try_new(child.retain_peer_retirement_handle()).map_err(|_| -ENOMEM)?)
    } else {
        None
    };
    Ok((member, peer))
}

pub(crate) fn committed(pid: u32) -> bool {
    PROC_TABLE
        .lock()
        .get_opt(pid)
        .is_some_and(|entry| entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED)
}

pub(crate) fn committed_numbers(members: Vec<(u32, u32)>) -> Vec<u32> {
    let table = PROC_TABLE.lock();
    members
        .into_iter()
        .filter_map(|(pid, number)| {
            (number != 0
                && table.get_opt(pid).is_some_and(|entry| {
                    entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                }))
            .then_some(number)
        })
        .collect()
}

/// Close ancestor admissions, then retire one leaf completely before
/// selecting the next. Never nest one execution-set fence inside another.
pub(crate) fn drain_init(pid: u32) -> bool {
    if !has_domain()
        || !TASKS
            .member(pid)
            .is_some_and(|member| member.close_if_init())
    {
        return true;
    }
    let first =
        |owner| super::first_retirement_child_excluding(owner, &thread_membership::roster(owner));
    while let Some(mut child) = first(pid) {
        loop {
            let Some(view) = TASKS.member(child) else {
                return false;
            };
            view.close_if_init();
            let Some(next) = first(child) else {
                break;
            };
            child = next;
        }
        if !committed(child)
            || !thread_exit::linux_cleanup_thread_group_exit(
                child,
                ExitReason::Signal(abi::signal_upcall::SIGKILL as u8),
            )
        {
            return false;
        }
    }
    true
}

/// The leader remains waitable until its last peer leaves the group.
pub(crate) fn retain_exiting_leader(pid: u32, status: i32) -> bool {
    if !TASKS.private(pid)
        || thread_membership::leader(pid) != pid
        || thread_membership::roster_len(pid) <= 1
    {
        return false;
    }
    retain(pid, RetainedExit::NamespaceLeader, status);
    true
}

/// After directory and subject admission, project every number through
/// the caller's domain. Only a verified full identity may receive an event.
pub(crate) fn handle(pid: u32, request: DomainCall, tf: &mut TrapFrame) -> bool {
    if !TASKS.private(pid) {
        return false;
    }
    let Some(view) = TASKS.member(pid) else {
        tf.set_x(0, (-ESRCH) as u64);
        return true;
    };
    let group = |member: &Membership, task| {
        member
            .group_numbers(thread_membership::leader(task))
            .visible(view.domain_id()) as isize
    };
    let value = match request {
        DomainCall::Group => group(&view, pid),
        DomainCall::Thread => view.local_tid(pid) as isize,
        DomainCall::Parent => {
            let parent = TASKS.parent_of(pid);
            TASKS
                .member(parent)
                .map_or(0, |member| group(&member, parent))
        }
        DomainCall::RetirementWord(address) => {
            thread_membership::set_retirement_word(pid, address);
            view.local_tid(pid) as isize
        }
        DomainCall::Signal(target, signal) => match TASKS.signal_recipient(pid, target) {
            Err(errno) => errno,
            Ok(_) if signal == 0 => 0,
            Ok(target) => match thread_exit::linux_deliver_signal(tf, pid, target, signal) {
                Ok(true) => return true,
                Ok(false) => 0,
                Err(errno) => errno,
            },
        },
        DomainCall::Lookup(number) => TASKS
            .resolve_visible(pid, number, None)
            .map_or(-ESRCH, |_| -EOPNOTSUPP),
        DomainCall::Reject(errno) => errno,
    };
    tf.set_x(0, value as u64);
    true
}
