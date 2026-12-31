//! Execute an admitted request against the exact subject selected by the trap.
//! A refused operation is a result. Only an unserved number can fall back.
use super::resident_task::{
    TASKS, linux_has_proc_state, linux_registered_parent_pid, with_fds, with_state_mut,
};
use crate::arch::aarch64::usermode::TrapFrame;

fn linux_probe_signal_siginfo(ptr: u64) -> Result<(), isize> {
    let mut raw = [0u8; 128];
    crate::memory::io_copy::read_current(138, ptr, &mut raw)
}

/// A queue's input is probed before delivery without any task lock. All
/// selectors, including an exact held process reference, use one delivery.
fn signal_target(
    pid: u32,
    target: abi::linux_operation::Recipient,
    sig: u32,
) -> Result<super::event_upcall::Destination, isize> {
    use super::event_upcall;
    use abi::linux_entry::SignalRecipient::{Group, Thread};
    use abi::linux_operation::Recipient::{Held, Number, Queued};
    let group_offer = !matches!(target, Number(Thread(_, _)));
    let tid = match target {
        Number(Group(group)) => {
            let mask = event_upcall::bit(sig).unwrap_or(0) & abi::signal_upcall::SIGNAL_MASK_V1;
            TASKS.receiver(group, mask).ok_or(-abi::errno::ESRCH)
        }
        Number(Thread(tid, Some(group))) => {
            if !event_upcall::live(tid) || super::thread_membership::leader_or_enroll(tid) != group
            {
                return Err(-abi::errno::ESRCH);
            }
            Ok(tid)
        }
        Number(Thread(tid, None)) => Ok(tid),
        Queued { tid, info } => {
            if info != 0 && linux_probe_signal_siginfo(info).is_err() {
                return Err(-abi::errno::EFAULT);
            }
            Ok(tid)
        }
        Held(pidfd) => with_fds(pid, |fds| fds.held_process(pidfd)),
    }?;
    Ok(event_upcall::Destination { tid, group_offer })
}

/// Return ownership of the frame only after a completed retirement or an
/// exact terminal intent. A half-retired generation cannot resume at EL0.
fn exit_request(tf: &mut TrapFrame, nr: usize, pid: u32, is_exit_group: bool) -> bool {
    use super::exit_completion_value::ExitReason;
    use super::retained_exit::{RetainedExit, retain as retain_linux_terminal_intent};
    use super::thread_exit::{linux_switch_after_exit, retire_linux_subject};
    let status = tf.x(0) as i32;
    crate::serial_println!(
        "[LINUX][EXIT_SYSCALL] pid={} tgid={} nr={} status={} is_exit_group={} role=linux_exit_origin schema=kagiroi.linux.exit_origin.v1 acceptance_eligible=0 direct_merge=0 release_proof=0",
        pid,
        super::thread_membership::leader_or_enroll(pid),
        nr,
        status,
        if is_exit_group { 1 } else { 0 }
    );
    if !is_exit_group && super::pid_domain_active::retain_exiting_leader(pid, status) {
        return true;
    }
    let retired = retire_linux_subject(pid, is_exit_group, ExitReason::Exited(status));
    if !retired {
        if crate::proc::current_pid() != Some(pid)
            || crate::proc::PROC_TABLE.lock().get_opt(pid).is_none()
        {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        let scope = if is_exit_group {
            RetainedExit::Group
        } else {
            RetainedExit::Thread
        };
        retain_linux_terminal_intent(pid, scope, status);
        return true;
    }
    linux_switch_after_exit(tf)
}

fn unhandled(tf: &mut TrapFrame, nr: usize, pid: u32) -> bool {
    use core::sync::atomic::{AtomicU32, Ordering};
    static UNHANDLED_SYSCALL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    // The bound LinuxCompat server is a native image: its diagnostic
    // write and other native calls are resolved only by the native table.
    if crate::proc::compat_service_binding::is_bound_service_pid(pid) {
        return false;
    }
    if !linux_has_proc_state(pid) {
        return false;
    }
    if UNHANDLED_SYSCALL_LOG_COUNT.fetch_add(1, Ordering::Relaxed) < 64 {
        crate::serial_println!(
            "[LINUX][UNHANDLED] nr={} x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x}",
            nr,
            tf.x(0),
            tf.x(1),
            tf.x(2),
            tf.x(3)
        );
    }
    tf.set_x(0, -abi::errno::ENOSYS as u64);
    true
}

pub(crate) fn handle_syscall(tf: &mut TrapFrame, nr: usize, pid: u32) -> bool {
    use super::thread_exit::linux_deliver_signal;
    use crate::storage::boot_open::{NameRoot, raw_name_call};
    use abi::linux_operation::Request;
    crate::storage::boot_namespace::initialize();
    let [a, b, c, d] = core::array::from_fn(|i| tf.x(i));
    let request = match Request::decode(nr, [a, b, c, d]) {
        Ok(Some(request)) => request,
        Ok(None) => return unhandled(tf, nr, pid),
        Err(errno) => {
            tf.set_x(0, errno as u64);
            return true;
        }
    };
    let result = match request {
        Request::File(operation) => super::descriptor_io::apply(pid, a as i32, operation),
        Request::Name(request) => raw_name_call(pid, nr, tf, NameRoot::Initial, request),
        Request::Directory => {
            let cwd = with_state_mut(pid, |state| state.cwd());
            super::directory_context::copy_path(nr, a, b as usize, cwd)
        }
        Request::ChangeDirectory => crate::memory::bounded_user_text::read_user_cstr(a, 4096)
            .and_then(|raw| {
                if raw.is_empty() {
                    return Err(-abi::errno::ENOENT);
                }
                // A CLONE_FS peer may change the base before the update.
                with_state_mut(pid, |state| {
                    let mut context = state.fs.lock();
                    context.cwd = crate::storage::name_walk::join_path(&context.cwd, &raw);
                });
                Ok(0)
            }),
        Request::Leader => Ok(super::thread_membership::leader_or_enroll(pid) as isize),
        Request::Parent => Ok(linux_registered_parent_pid(pid) as isize),
        Request::Thread => Ok(pid as isize),
        Request::ClearChildTid => {
            super::thread_membership::set_retirement_word(pid, a);
            Ok(pid as isize)
        }
        Request::Clone => {
            return crate::sched::execution_clone_origin::capture_from_trap(tf, pid, nr);
        }
        Request::Mapping(change) => {
            crate::memory::descriptor_mapping::change(
                pid,
                change,
                core::array::from_fn(|i| tf.x(i)),
                || with_state_mut(pid, |state| state.shm_maps.clone()),
                |fd| with_fds(pid, |table| table.get(fd).cloned()),
                || credential_custody::changed(pid).then(|| credential_custody::ids(pid)),
                |result| tf.set_x(0, result.unwrap_or_else(|errno| errno as u64)),
            );
            return true;
        }
        Request::Discard { address, length } => {
            crate::memory::proc_mem::discard_private_pages(pid, address, length)
                .map(|()| 0)
                .map_err(|error| -error)
        }
        Request::Signal { target, signal } => {
            match signal_target(pid, target, signal)
                .and_then(|tid| linux_deliver_signal(tf, pid, tid, signal))
            {
                Ok(true) => return true, // The next thread already owns the frame.
                Ok(false) => Ok(0),
                Err(errno) => Err(errno),
            }
        }
        Request::Exit { group } => return exit_request(tf, nr, pid, group),
        Request::Futex(form) => crate::sched::futex_operation::operate(
            pid,
            form,
            a,
            c as u32,
            d,
            tf.x(4),
            tf.x(5) as u32,
        ),
    };
    tf.set_x(0, result.unwrap_or_else(|errno| errno) as u64);
    true
}

use crate::storage::workspace_runtime;
use abi::linux_entry::Call;
use core::sync::atomic::{AtomicU32, Ordering};

pub(crate) fn dispatch_trap(
    tf: &mut TrapFrame,
    nr: usize,
    current_pid: Option<u32>,
    dispatch_scoped: impl FnOnce(&mut TrapFrame, Call) -> bool,
) -> bool {
    let Some(call) = Call::select(nr, current_pid) else {
        return false;
    };
    if crate::proc::is_reserved_pid(call.pid()) {
        return false;
    }
    // A fixed-form exec replaces the active root, so take it before the
    // ordinary dispatch callback can pin the root. The other form hands the
    // whole trapped frame to the group's leader.
    if nr as u64 == abi::image_replacement::NR_EXECVE_V1 {
        let args = core::array::from_fn(|i| tf.x(i));
        if abi::image_replacement::is_swap_form_v1(&args) {
            super::own_image_custody::swap_own_image(call.pid(), tf);
            return true;
        }
        if abi::image_replacement::is_succession_form_v1(&args) {
            super::succession::request(call.pid(), tf);
            return true;
        }
    }
    dispatch_scoped(tf, call)
}

// Diagnostic counters only. The host maps these live outcomes to historical
// route names. Filtered and jailed are overlapping attributes of a completion.
use crate::cap::credential_custody::{self, Completed, Route};
// Row zero is reserved for the retired low service route.
const INITIAL: usize = 1;
const LOCAL: usize = 2;
const FILTERED: usize = 3;
const JAILED: usize = 4;
const COMPLETED: usize = 5;
const ROUTES: usize = COMPLETED + Completed::PublicRoot as usize + 1;
const NUMBERS: usize = 512;

#[unsafe(no_mangle)]
static LINUX_ROUTE_COUNTS_V2: [[AtomicU32; NUMBERS]; ROUTES] =
    [const { [const { AtomicU32::new(0) }; NUMBERS] }; ROUTES];

fn note_linux_route(route: usize, nr: usize) {
    LINUX_ROUTE_COUNTS_V2[route][nr.min(NUMBERS - 1)].fetch_add(1, Ordering::Relaxed);
}

fn note_completed_route(pid: u32, nr: usize, kind: Completed) {
    note_linux_route(COMPLETED + kind as usize, nr);
    if super::call_filter_active::installed(pid) {
        note_linux_route(FILTERED, nr);
    }
    if super::directory_context::jailed(pid) {
        note_linux_route(JAILED, nr);
    }
}

/// A private mount may refuse before any address or descriptor is
/// inspected. Preserve a native fallback only for the original subject.
pub(crate) fn dispatch(tf: &mut TrapFrame, call: Call) -> bool {
    let (pid, nr) = call.into_parts();
    let route = credential_custody::route(pid, nr, tf);
    let initial = matches!(route, Route::Initial);
    if initial && !super::resident_task::linux_proc_image_enrolled(pid) {
        return false;
    }
    if matches!(route, Route::PrivateMount | Route::Initial)
        && workspace_runtime::ever_attached()
        && let Some(errno) = workspace_runtime::workspace_refusal(pid, nr, tf.x(2))
    {
        tf.set_x(0, errno as u64);
        return true;
    }
    let completed = match route {
        Route::PrivateMount => credential_custody::unmounted(pid, nr, tf),
        Route::Completed(kind) => Some(kind),
        Route::Local | Route::Initial => None,
    };
    if let Some(kind) = completed {
        note_completed_route(pid, nr, kind);
        return true;
    }
    note_linux_route(if initial { INITIAL } else { LOCAL }, nr);
    if !handle_syscall(tf, nr, pid) {
        if initial {
            return false;
        }
        tf.set_x(0, -abi::errno::ENOSYS as u64);
    }
    true
}
