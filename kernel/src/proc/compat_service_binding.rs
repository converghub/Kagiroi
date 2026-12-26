//! Own the service endpoint and the generation used by its pending handoffs.
use abi::errno::{EBUSY, ENOENT};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static SERVER: AtomicU32 = AtomicU32::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn alive(pid: u32) -> bool {
    pid != 0 && crate::proc::PROC_TABLE.lock().get_opt(pid).is_some()
}

pub(crate) fn server() -> u32 {
    SERVER.load(Ordering::Acquire)
}

pub(crate) fn live_server() -> u32 {
    let bound = server();
    if alive(bound) { bound } else { 0 }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn lock() -> Result<
    (
        crate::sched::execution_retirement::ProductionLinuxTerminalCompletionLifecycleGuardV1,
        u32,
        u64,
    ),
    isize,
> {
    let guard = crate::sched::execution_retirement::try_lock_linux_terminal_completion_lifecycle()
        .ok_or(-abi::errno::EAGAIN)?;
    Ok((guard, server(), generation()))
}

/// Change the endpoint only after retiring the previous service's transport.
/// The caller has already verified its authority to configure this endpoint.
pub(crate) fn bind(pid: u32, reset: impl FnOnce()) -> Result<(), isize> {
    let _lifecycle =
        crate::sched::execution_retirement::try_lock_linux_terminal_completion_lifecycle()
            .ok_or(-EBUSY)?;
    if pid == 0 || !(alive(pid) || crate::proc::is_reserved_pid(pid)) {
        return Err(-ENOENT);
    }
    if server() == pid {
        return Ok(());
    }
    GENERATION
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current
                .checked_add(1)
                .filter(|next| *next <= u32::MAX as u64)
        })
        .map_err(|_| -EBUSY)?;
    reset();
    SERVER.store(pid, Ordering::Release);
    Ok(())
}

/// A service stream never selects the native ABI on a caller's word.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn is_bound_service_pid(pid: u32) -> bool {
    pid != 0 && server() == pid
}

#[cfg(kagiroi_linux_personality_active)]
fn control_subject(caller: Option<u32>) -> Result<(), isize> {
    match caller {
        Some(crate::storage::ORCHESTRATOROS_PID | crate::storage::DISPLAYOS_PID) => Ok(()),
        _ => Err(-abi::errno::EPERM),
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn query(caller: Option<u32>, op: u64, arg1: u64, arg2: u64) -> isize {
    if let Err(error) = control_subject(caller) {
        return error;
    }
    if op != abi::linux_forward::LINUX_FWD_CFG_GET_PID || arg1 | arg2 != 0 {
        return -abi::errno::EINVAL;
    }
    live_server() as isize
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn nominate(caller: Option<u32>, service: u64) -> isize {
    control_subject(caller)
        .and_then(|()| bind(service as u32, crate::storage::workspace_runtime::reset))
        .map_or_else(|error| error, |()| 0)
}
