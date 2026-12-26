//! A bounded native watch over the authenticator's hotplug history.
use crate::arch::aarch64::fido_console as provider;
use crate::arch::aarch64::fido_device::Subjects;
use crate::proc::resident_descriptors::{FdEntry, FdKind};
use crate::{ipc::bell, memory::io_copy, sync::Mutex};
use abi::fido_device as wire;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

const KERNEL_END: bell::End = bell::End::Second;
pub(crate) const GROUP_END: bell::End = bell::End::First;
/// Monitors the Kernel keeps at once (their descriptors may be shared).
const MAX_MONITORS: usize = 8;
/// Threads one tick wakes per monitor.
const MAX_TICK_WAITERS: usize = 8;

type Monitors = [Option<(Arc<Mutex<bell::Bell>>, bool)>; MAX_MONITORS];
/// The bells the Kernel issued, each with whether a grant holder subscribed it.
static MONITORS: Mutex<Monitors> = Mutex::new([const { None }; MAX_MONITORS]);
/// The device history's cursor last rung on every subscribed bell.
static RUNG: AtomicU64 = AtomicU64::new(0);

/// `SYS_EXO_FIDO_DEVICE_V1` of the calling thread `pid`.
pub(crate) fn syscall<S: Subjects>(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0 && !crate::proc::is_reserved_pid(*pid)) else {
        return -abi::errno::EPERM;
    };
    let result = match a[0] {
        wire::OP_OPEN_EVENTS_V1 if a[2] | a[3] | a[4] | a[5] == 0 => open_events::<S>(pid, a[1]),
        wire::OP_SUBSCRIBE_V1 if a[2] | a[3] | a[4] | a[5] == 0 => subscribe_held::<S>(pid, a[1]),
        wire::OP_NEXT_EVENT_V1 if a[4] | a[5] == 0 => next_event::<S>(pid, a[1], a[2], a[3]),
        wire::OP_HANDLE_V1 if a[5] == 0 => super::fido_device::held_field::<S>(pid, a),
        wire::OP_ENDPOINT_V1 if a[3] | a[4] | a[5] == 0 => match (a[1], a[2]) {
            (wire::PROBE_V1, 0) => S::endpoint(pid, None),
            (wire::CLAIM_V1, word) => u32::try_from(word)
                .map_err(|_| -abi::errno::EINVAL)
                .and_then(|flags| S::endpoint(pid, Some(flags))),
            _ => Err(-abi::errno::EINVAL),
        },
        _ => Err(-abi::errno::EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// Only a holder of the FIDO grant subscribes its own descriptor.
fn subscribe_held<S: Subjects>(pid: u32, fd: u64) -> Result<isize, isize> {
    if S::holder(pid).is_none() {
        return Err(-abi::errno::EACCES);
    }
    let fd = i32::try_from(fd).map_err(|_| -abi::errno::EBADF)?;
    let bell = S::with_fds(pid, |fds| match &fds.get(fd)?.kind {
        FdKind::Bell { bell, end } if *end == GROUP_END => Some(bell.clone()),
        _ => None,
    })
    .ok_or(-abi::errno::EINVAL)?;
    subscribe(&bell)
}

/// The first change after `after`, for a holder of the FIDO grant.
fn next_event<S: Subjects>(pid: u32, after: u64, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::EVENT_RECORD_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    if S::holder(pid).is_none() {
        return Err(-abi::errno::EACCES);
    }
    next(after, out)
}

fn open_events<S: Subjects>(pid: u32, flags: u64) -> Result<isize, isize> {
    if flags & !wire::EVENTS_CLOEXEC_V1 != 0 {
        return Err(-abi::errno::EINVAL);
    }
    let cloexec = if flags != 0 {
        abi::linux_descriptor::MARK
    } else {
        0
    };
    open(|bell| {
        S::with_fds(pid, |fds| {
            fds.alloc(FdEntry {
                kind: FdKind::Bell {
                    bell,
                    end: GROUP_END,
                },
                flags: cloexec,
                offset: 0,
                resource_id: 0,
            })
        })
    })
}

fn open(install: impl FnOnce(Arc<Mutex<bell::Bell>>) -> i32) -> Result<isize, isize> {
    let bell = Arc::try_new(Mutex::new(bell::Bell::new())).map_err(|_| -abi::errno::ENOMEM)?;
    bell.lock().retain(KERNEL_END);
    let slot = {
        let mut monitors = MONITORS.lock();
        for entry in monitors.iter_mut() {
            if entry
                .as_ref()
                .is_some_and(|(b, _)| b.lock().readiness(KERNEL_END).hung_up)
            {
                *entry = None;
            }
        }
        let slot = monitors
            .iter()
            .position(Option::is_none)
            .ok_or(-abi::errno::EMFILE)?;
        monitors[slot] = Some((bell.clone(), false));
        slot
    };
    let fd = install(bell.clone());
    if fd < 0 {
        MONITORS.lock()[slot] = None;
        drop(bell.lock().release(KERNEL_END));
        return Err(fd as isize);
    }
    Ok(fd as isize)
}

fn subscribe(bell: &Arc<Mutex<bell::Bell>>) -> Result<isize, isize> {
    let mut monitors = MONITORS.lock();
    let (_, subscribed) = monitors
        .iter_mut()
        .flatten()
        .find(|(b, _)| Arc::ptr_eq(b, bell))
        .ok_or(-abi::errno::EINVAL)?;
    *subscribed = true;
    drop(monitors);
    Ok(provider::hotplug_cursor() as isize)
}

fn next(after: u64, out: u64) -> Result<isize, isize> {
    let (ret, record) = match provider::hotplug_next(after) {
        Ok(None) => return Ok(0),
        Ok(Some(e)) => (
            wire::NEXT_EVENT_V1,
            wire::EventRecordV1 {
                seq: e.seq,
                generation: e.generation,
                vendor: e.vendor,
                product: e.product,
                port: e.port,
                interface: e.interface,
                added: e.added,
            },
        ),
        Err(resume) => (
            wire::NEXT_LOST_V1,
            wire::EventRecordV1 {
                seq: resume,
                ..wire::EventRecordV1::default()
            },
        ),
    };
    io_copy::write_current(
        abi::syscall::SYS_EXO_FIDO_DEVICE_V1,
        out,
        &record.to_bytes(),
    )?;
    Ok(ret as isize)
}

/// From the platform timer: once the device's history
/// moved past the change rung last, ring every subscribed bell. Nothing here
/// waits or allocates; what another core holds is rung at a later tick.
pub(crate) fn device_tick() {
    let Some(cursor) = provider::try_hotplug_cursor() else {
        return;
    };
    if cursor == RUNG.load(Ordering::Acquire) {
        return;
    }
    let Some(monitors) = MONITORS.try_lock() else {
        return;
    };
    let mut woken = [[0u32; MAX_TICK_WAITERS]; MAX_MONITORS];
    let mut counts = [0usize; MAX_MONITORS];
    let mut complete = true;
    for (i, entry) in monitors.iter().enumerate() {
        let Some((bell, true)) = entry else {
            continue;
        };
        match bell.try_lock() {
            Some(mut bell) => counts[i] = bell.ring_into(KERNEL_END, &mut woken[i]).unwrap_or(0),
            None => complete = false,
        }
    }
    drop(monitors);
    if complete {
        RUNG.store(cursor, Ordering::Release);
    }
    for (waiters, n) in woken.iter().zip(counts) {
        waiters[..n]
            .iter()
            .copied()
            .for_each(crate::sched::waitset::signal_and_publish);
    }
}
