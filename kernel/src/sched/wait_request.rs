//! Arm caller-owned descriptors, bells and child completions. The scheduler
//! keeps registrations through a rescan, restores a prior mask before a new
//! request and withdraws interests by the exact thread identity at retirement.
use super::descriptor_wait::{self as poll_arm_core, active};
use super::futex_queue::futex_disarm;
use crate::arch::aarch64::fido_device::Handle;
use crate::cap::credential_custody;
use crate::ipc::bell;
use crate::proc::exit_completion::target_ended;
use crate::proc::resident_descriptors::{FdEntry, FdKind, pipe_signal_waiters};
use crate::proc::resident_task::{
    ResidentFiles, TASKS, linux_waitable_child_live_pids, with_fds, with_state_mut,
};
use crate::proc::task_resources::wait_owner_pid;
use crate::storage::private_input::linux_compat_ephemeral_private_file_open_v1;
use crate::sync::Mutex;
use active::{
    Enrollment, Interests, Pending as PollArmEnrollment, copy_objects as poll_arm_objects,
    copy_request as poll_arm_request, discard as poll_arm_drop, keep as poll_arm_keep,
};
use alloc::{sync::Arc, vec::Vec};

#[path = "descriptor_facts.rs"]
mod descriptor_facts;

const O_CLOEXEC: u32 = abi::linux_descriptor::MARK;
const O_RDONLY: u32 = 0;
const O_WRONLY: u32 = 1;

/// The enrollment and the rescan must both recheck visibility. A
/// restricted caller can wait only on an endpoint it still holds.
fn object(pid: u32, fd: i32) -> Option<FdKind> {
    if credential_custody::changed(pid) {
        return credential_custody::poll_target(pid, fd);
    }
    with_fds(pid, |fds| fds.get(fd).map(|entry| entry.kind.clone()))
}

fn admit_device(pid: u32, handle: &Handle) -> bool {
    handle.checked::<ResidentFiles>(pid).is_ok()
}

fn restore(pid: u32, mask: Option<u64>) {
    if let Some(old) = mask {
        with_state_mut(pid, |state| state.signals.replace_mask(old));
    }
}

struct TemporaryMask {
    pid: u32,
    previous: Option<u64>,
}

impl TemporaryMask {
    fn inactive(pid: u32) -> Self {
        Self {
            pid,
            previous: None,
        }
    }

    fn apply(pid: u32, address: u64, size: usize) -> Result<Self, isize> {
        let mut mask = Self::inactive(pid);
        if address != 0 {
            let mut raw = [0u8; 8];
            if size != raw.len() {
                return Err(-abi::errno::EINVAL);
            }
            active::copy_input(address, &mut raw).map_err(|_| -abi::errno::EFAULT)?;
            let allowed = u64::from_le_bytes(raw) & abi::signal_upcall::SIGNAL_MASK_V1;
            mask.previous = Some(with_state_mut(pid, |state| {
                state.signals.replace_mask(allowed)
            }));
        }
        Ok(mask)
    }
}

impl Drop for TemporaryMask {
    fn drop(&mut self) {
        if self.previous.is_some() {
            restore(self.pid, self.previous);
            crate::proc::event_upcall::arm(self.pid);
        }
    }
}

/// `SYS_EXO_POLL_ARM_V1` of the calling thread `pid`.
pub(crate) fn sys_exo_poll_arm_v1(pid: Option<u32>, a: [u64; 6]) -> isize {
    use abi::poll_arm::{
        OP_BELL_ACK_V1, OP_BELL_CREATE_V1, OP_BELL_RING_V1, OP_CHILD_V1, OP_DISARM_V1,
        OP_FUTEX_DISARM_V1, OP_POLL_V1,
    };
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return -abi::errno::EPERM;
    };
    match a[0] {
        OP_DISARM_V1 if a[1..].iter().all(|word| *word == 0) => {
            active::disarm(pid, restore);
            0
        }
        OP_FUTEX_DISARM_V1 if a[1..].iter().all(|word| *word == 0) => futex_disarm(pid),
        op @ OP_POLL_V1 if a[3..].iter().all(|word| *word == 0) => {
            // The previous enrollment's mask is restored now; its
            // registrations are kept only for what this arming enrolls again.
            let previous = active::take(pid, restore);
            let result = match poll_arm_request(op, a[1], a[2]) {
                Ok(req) => poll_arm(pid, &req, previous),
                Err(errno) => {
                    poll_arm_keep(pid, previous);
                    Err(errno)
                }
            };
            match result {
                Ok(n) => n as isize,
                Err(errno) => errno,
            }
        }
        OP_CHILD_V1 if a[3..].iter().all(|word| *word == 0) => poll_arm_children(pid, a[1], a[2]),
        op @ (abi::poll_arm::OP_BELL_RETAIN_V1 | abi::poll_arm::OP_BELL_SOURCE_V1) => {
            match abi::poll_arm::check_bell_v1(op, &a) {
                Ok(()) => {
                    held_bell(pid, op, a[1] as i32, a[2] as i32).unwrap_or_else(|errno| errno)
                }
                Err(errno) => -errno,
            }
        }
        op @ abi::poll_arm::OP_BELL_STORAGE_V1 => match abi::poll_arm::check_bell_v1(op, &a) {
            Ok(()) => bell_storage(pid, a[1]).map_or_else(|errno| errno, |()| 0),
            Err(errno) => -errno,
        },
        op @ (OP_BELL_CREATE_V1 | OP_BELL_RING_V1 | OP_BELL_ACK_V1) => {
            match abi::poll_arm::check_bell_v1(op, &a) {
                Ok(()) => bell_op(pid, op, a[1], a[2]),
                Err(errno) => -errno,
            }
        }
        _ => -abi::errno::EINVAL,
    }
}

/// `OP_CHILD_V1`: enroll the calling thread `pid` on the matching live
/// children of its thread group, replacing its previous enrollment; 1 when a
/// record already waits.
fn poll_arm_children(pid: u32, which: u64, id: u64) -> isize {
    let previous = active::take(pid, restore);
    let (parent, target, targets) = match arm_targets(pid, which, id) {
        Ok(Some(targets)) => targets,
        Ok(None) => {
            poll_arm_keep(pid, previous);
            return 1;
        }
        Err(errno) => {
            poll_arm_keep(pid, previous);
            return errno;
        }
    };
    poll_arm_drop(pid, previous);
    let waits = Enrollment::for_targets(pid, &targets);
    poll_arm_keep(
        pid,
        Some(PollArmEnrollment {
            waits,
            sigmask_restore: None,
        }),
    );
    // A record published before the registration reached its child woke
    // nobody. Recheck the exact selection we just enrolled. A concurrent
    // descriptor replacement must not redirect this arm to a different child.
    isize::from(child_completion::find(parent, target).is_some())
}

/// Enroll `pid` on its own `objects` (descriptor, wanted facts; an edge
/// object for what it wants, or for reading). The rest of `previous` is
/// withdrawn. Every interest is registered again, also one `previous` holds:
/// an object keeps one entry per thread, shared with the Kernel's own waits
/// of the same thread (a blocking read's pending wait), and those remove the
/// thread when they end. Trusting `previous` lost every later wake of such
/// an object until the libOS's one-second slice ended the wait (12-08,
/// filter_wait 142/145).
fn poll_arm_enroll(
    pid: u32,
    objects: &[(i32, u32)],
    previous: Option<PollArmEnrollment>,
) -> PollArmEnrollment {
    let mut interests = Interests::default();
    for &(fd, _) in objects {
        match object(pid, fd) {
            // Both directions must observe errors and peer closure even
            // if the caller requested only one direction.
            Some(FdKind::Channel { channel, end }) => {
                interests.add_channel(&channel, end, true, true)
            }
            Some(FdKind::Bell { bell, end }) => interests.add_bell(bell, end),
            Some(FdKind::PidFd { target_pid }) => interests.add_target(target_pid),
            _ => {}
        }
    }
    let waits = interests.replace(pid, previous.map(|old| old.waits));
    PollArmEnrollment {
        waits,
        sigmask_restore: None,
    }
}

fn poll_arm(
    pid: u32,
    req: &abi::poll_arm::RequestV1,
    previous: Option<PollArmEnrollment>,
) -> Result<usize, isize> {
    use poll_arm_core::Outcome;
    let scan_only = req.flags & abi::poll_arm::FLAG_SCAN_ONLY_V1 != 0;
    let signal = req.flags & abi::poll_arm::FLAG_SIGNAL_V1 != 0;
    // Copy the entire interest set before replacing a mask or registration.
    let read = || -> Result<_, isize> {
        let objects = poll_arm_objects(req)?;
        let sigmask = if scan_only {
            TemporaryMask::inactive(pid)
        } else {
            TemporaryMask::apply(pid, req.sigmask, req.sigsetsize as usize)?
        };
        Ok((objects, sigmask))
    };
    let (mut objects, mut sigmask) = match read() {
        Ok(read) => read,
        Err(errno) => {
            poll_arm_keep(pid, previous);
            return Err(errno);
        }
    };
    // Enroll before judging: a change after the judgment wakes the thread.
    let mut enrollment = if scan_only {
        // A scan enrolls nothing: the previous enrollment stays as it is.
        previous
    } else {
        Some(poll_arm_enroll(
            pid,
            &poll_arm_core::enrollment(&objects),
            previous,
        ))
    };
    // Recheck the current holder after enrollment, including a close or
    // replacement since the interests were registered.
    let ready = descriptor_facts::scan(&mut objects, pid, object, admit_device);
    // A thread with a libOS entry gets the signal at its next application
    // return, under this arming's mask (stage B2-3); one without has no
    // handler (only the libOS names that class).
    let outcome = poll_arm_core::outcome(ready, scan_only, signal, || {
        crate::proc::event_upcall::interrupt(pid, sigmask.previous).unwrap_or(false)
    });
    if outcome == Outcome::Enrolled {
        let enrollment = enrollment.as_mut().expect("an enrolling arming enrolled");
        enrollment.sigmask_restore = sigmask.previous.take();
    }
    // The enrollment stays; a temporary mask stays only while the thread
    // waits (otherwise it is restored on drop).
    poll_arm_keep(pid, enrollment);
    if outcome == Outcome::Interrupted {
        return Err(-abi::errno::EINTR);
    }
    active::copy_ready(req.objects, &objects)?;
    Ok(if outcome == Outcome::Enrolled {
        0
    } else {
        ready
    })
}

/// The bell end `fd` of the caller's own table.
fn bell_of(pid: u32, fd: i32) -> Result<(Arc<Mutex<bell::Bell>>, bell::End), isize> {
    with_fds(pid, |fds| match fds.get(fd).map(|entry| &entry.kind) {
        Some(FdKind::Bell { bell, end }) => Ok((bell.clone(), *end)),
        Some(_) => Err(-abi::errno::EINVAL),
        None => Err(-abi::errno::EBADF),
    })
}

/// `OP_BELL_CREATE_V1`, `OP_BELL_RING_V1` and `OP_BELL_ACK_V1` of the calling
/// thread `pid` (shape checked by `abi::poll_arm::check_bell_v1`).
fn bell_op(pid: u32, op: u64, x1: u64, x2: u64) -> isize {
    use abi::poll_arm::{BELL_CLOEXEC_V1, OP_BELL_CREATE_V1, OP_BELL_RING_V1};
    if op == OP_BELL_CREATE_V1 {
        let cloexec = if x2 & BELL_CLOEXEC_V1 != 0 {
            O_CLOEXEC
        } else {
            0
        };
        return match bell_create(pid, x1, cloexec) {
            Ok(()) => 0,
            Err(errno) => errno,
        };
    }
    let (bell, end) = match bell_of(pid, x1 as i32) {
        Ok(target) => target,
        Err(errno) => return errno,
    };
    if op == OP_BELL_RING_V1 {
        let rung = bell.lock().ring(end);
        match rung {
            Ok(waiters) => {
                pipe_signal_waiters(waiters);
                0
            }
            Err(bell::PeerGone) => -abi::errno::EPIPE,
        }
    } else {
        bell.lock().ack(end) as isize
    }
}

/// Bind each operation to the two complementary ends in this caller's
/// table. The held reader is for enrollment only. A separate query reports
/// whether its source description still exists, without a number or count
/// from any other process.
fn held_bell(pid: u32, op: u64, reader: i32, peer: i32) -> Result<isize, isize> {
    use abi::errno::{EBADF, EINVAL};

    if credential_custody::changed(pid) {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    TASKS.with_self_effect(pid, None, |state| {
        if crate::proc::directory_context::confined(state) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let mut table = state.fds.lock();
        let paired = |r: &FdEntry, w: &FdEntry| {
            matches!((&r.kind, &w.kind),
                (FdKind::Bell { bell: a, end: bell::End::First },
                 FdKind::Bell { bell: b, end: bell::End::Second }) if Arc::ptr_eq(a, b))
        };
        if op == abi::poll_arm::OP_BELL_SOURCE_V1 {
            if !table.is_companion(reader) || !table.is_companion(peer) {
                return Err(-EBADF);
            }
            let source = table.get(reader).ok_or(-EBADF)?;
            if !paired(source, table.get(peer).ok_or(-EBADF)?) {
                return Err(-EINVAL);
            }
            return source
                .source_live()
                .map(|live| live as isize)
                .ok_or(-EINVAL);
        }
        let number = table.retain_paired(reader, peer, paired)?;
        table
            .get_mut(number)
            .expect("new companion under the same lock")
            .observe_source();
        Ok(number as isize)
    })
}

/// Publish a public endpoint with two bounded native companions. The
/// storage has no data, owner-supplied name, access to a file or external
/// producer. The caller still has to request its size and mapping.
fn bell_storage(pid: u32, out: u64) -> Result<(), isize> {
    if credential_custody::changed(pid) {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    let output = crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(out, 12)
        .map_err(|error| {
            error.record_external_efault_for_syscall(
                abi::execution_rejection::Site::UnlockedSyscallCopyOut,
                abi::syscall::SYS_EXO_POLL_ARM_V1,
            );
            -abi::errno::EFAULT
        })?;
    let bell = Arc::new(Mutex::new(bell::Bell::new()));
    let entry = |end, access| {
        FdEntry::fresh(
            FdKind::Bell {
                bell: bell.clone(),
                end,
            },
            access | O_CLOEXEC,
        )
    };
    let entries = [
        entry(bell::End::First, O_RDONLY),
        entry(bell::End::Second, O_WRONLY),
        FdEntry::memory_file(alloc::string::String::new(), false, None, 2 | O_CLOEXEC),
    ];
    TASKS.with_self_effect(pid, None, |state| {
        if crate::proc::directory_context::confined(state) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        state
            .fds
            .lock()
            .install_group(entries, |bytes| output.copy_exact_bounded(bytes))
    })
}

/// A new pair in the caller's own table: its numbers are written to `out`
/// before either is published (as pipe2's).
fn bell_create(pid: u32, out: u64, cloexec: u32) -> Result<(), isize> {
    let output = crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(out, 8)
        .map_err(|error| {
            error.record_external_efault_for_syscall(
                abi::execution_rejection::Site::UnlockedSyscallCopyOut,
                abi::syscall::SYS_EXO_POLL_ARM_V1,
            );
            -abi::errno::EFAULT
        })?;
    let bell = Arc::new(Mutex::new(bell::Bell::new()));
    let entry = |end, access| {
        FdEntry::fresh(
            FdKind::Bell {
                bell: bell.clone(),
                end,
            },
            access | cloexec,
        )
    };
    let entries = [
        entry(bell::End::First, O_RDONLY),
        entry(bell::End::Second, O_WRONLY),
    ];
    with_fds(pid, |fds| {
        fds.install_pair(entries, |bytes| output.copy_exact_bounded(bytes))
            .map(|_| ())
    })
}

use crate::proc::child_completion::{self, Target, child_by_reported_pid};
use abi::child_exit as wire;

/// A number of the caller's own PID namespace, as the full PID of its child.
fn resolve_wait_number(pid: u32, owner: u32, number: u32) -> Result<Target, isize> {
    if !TASKS.private(pid) {
        return Ok(Target::Pid(number));
    }
    TASKS
        .resolve_visible(pid, number, Some(owner))
        .or_else(|| child_by_reported_pid(owner, number))
        .map(Target::Pid)
        .ok_or(-abi::errno::ECHILD)
}

/// The children `which` and `id` name for the calling thread `pid` (the
/// caller's PID namespace, its own process group for `WHICH_PGID_V1` 0, a
/// pidfd of its own table). A named group is refused inside a private PID
/// namespace: there is no namespace-local group lookup, and a group number
/// must never select a group by its outer Kernel ID.
fn target(pid: u32, parent: u32, which: u64, id: u64) -> Result<Target, isize> {
    match which {
        wire::WHICH_ALL_V1 => Ok(Target::AnyChild),
        wire::WHICH_PID_V1 => {
            let target_pid = u32::try_from(id).map_err(|_| -(abi::errno::EINVAL))?;
            if target_pid == 0 {
                Err(-(abi::errno::EINVAL))
            } else {
                resolve_wait_number(pid, parent, target_pid)
            }
        }
        wire::WHICH_PGID_V1 => {
            if id != 0 && TASKS.private(pid) {
                return Err(-abi::errno::EOPNOTSUPP);
            }
            let pgrp = if id == 0 {
                with_state_mut(pid, |state| state.pgrp)
            } else {
                u32::try_from(id).map_err(|_| -(abi::errno::EINVAL))?
            };
            if pgrp == 0 {
                Err(-(abi::errno::EINVAL))
            } else {
                Ok(Target::Pgrp(pgrp))
            }
        }
        wire::WHICH_PIDFD_V1 => {
            if id > i32::MAX as u64 {
                return Err(-(abi::errno::EBADF));
            }
            with_fds(pid, |fds| fds.held_process(id as i32)).map(Target::Pid)
        }
        _ => Err(-(abi::errno::EINVAL)),
    }
}

fn exists(parent: u32, target: Target) -> bool {
    let group = match target {
        Target::Pid(child) => return TASKS.child_exists(parent, child),
        Target::AnyChild => None,
        Target::Pgrp(group) => Some(group),
    };
    !linux_waitable_child_live_pids(parent, group).is_empty()
        || !child_completion::matching_children(parent, group).is_empty()
}

/// The caller's own destination of `len` bytes must be writable.
fn check_destination(dest: u64, len: usize) -> Result<(), isize> {
    if len == 0 {
        return Ok(());
    }
    crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(dest, len)
        .map(drop)
        .map_err(|error| {
            error.record_external_efault_for_syscall(
                abi::execution_rejection::Site::UnlockedSyscallCopyOut,
                abi::syscall::SYS_EXO_CHILD_EXIT_V1,
            );
            -abi::errno::EFAULT
        })
}

fn take(pid: u32, a: [u64; 6], dest_len: usize) -> Result<isize, isize> {
    let [_, which, id, flags, output, destination] = a;
    let parent = wait_owner_pid(pid);
    let target = target(pid, parent, which, id)?;
    child_completion::take(
        parent,
        target,
        flags & wire::TAKE_KEEP_V1 != 0,
        flags & wire::TAKE_CHECK_EMPTY_V1 != 0,
        || exists(parent, target),
        || check_destination(destination, dest_len),
        |reported, reason| {
            crate::memory::io_copy::write_current(
                abi::syscall::SYS_EXO_CHILD_EXIT_V1,
                output,
                &reason.child_record(reported).to_bytes(),
            )
        },
    )
    .map(isize::from)
}

/// `SYS_EXO_CHILD_EXIT_V1` of the calling thread `pid`.
pub(crate) fn sys_exo_child_exit_v1(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return -abi::errno::EPERM;
    };
    match a[0] {
        wire::OP_TAKE_V1 => match wire::check_take_v1(&a) {
            Ok(dest_len) => take(pid, a, dest_len).unwrap_or_else(|errno| errno),
            Err(errno) => -errno,
        },
        _ => -abi::errno::EINVAL,
    }
}

/// What a child arming of the calling thread `pid` (`OP_CHILD_V1`) enrolls:
/// the live matching children, or nothing when a record already waits
/// (`Ok(None)`). `ECHILD` when no child matches.
fn arm_targets(pid: u32, which: u64, id: u64) -> Result<Option<(u32, Target, Vec<u32>)>, isize> {
    if which > wire::WHICH_PIDFD_V1
        || (which == wire::WHICH_ALL_V1 && id != 0)
        || id > i32::MAX as u64
    {
        return Err(-abi::errno::EINVAL);
    }
    let parent = wait_owner_pid(pid);
    let target = target(pid, parent, which, id)?;
    if child_completion::find(parent, target).is_some() {
        return Ok(None);
    }
    let (child, group) = child_completion::selector(target);
    let live: Vec<u32> = linux_waitable_child_live_pids(parent, group)
        .into_iter()
        .filter(|candidate| child.is_none_or(|child| child == *candidate))
        .collect();
    if live.is_empty() && !exists(parent, target) {
        return Err(-abi::errno::ECHILD);
    }
    Ok(Some((parent, target, live)))
}
