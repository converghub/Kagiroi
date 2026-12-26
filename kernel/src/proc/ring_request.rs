//! Ownership and settlement of one outstanding request per execution.
use super::compat_connection::Settled;
use super::execution_address_identity::{
    PinnedProcRootGenerationV1, ProcExecutionAddressIdentityV1,
    pin_proc_execution_address_identity_exact, proc_execution_address_identity_for_pid,
};
use crate::sync::Mutex;
use abi::errno::{EBUSY, ENOSPC, ESTALE, ETIMEDOUT};
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
struct AdmittedRing {
    sequence: u64,
    origin: ProcExecutionAddressIdentityV1,
    generation: PinnedProcRootGenerationV1,
    incarnation: u64,
    id: u64,
    slot: usize,
    server: u32,
}

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
static ADMITTED_RINGS: [Mutex<Option<AdmittedRing>>; crate::proc::MAX_ENVS] =
    [const { Mutex::new(None) }; crate::proc::MAX_ENVS];

/// A subject owns at most one unfinished ring. The server sees the
/// request only after the subject and its generation have been recorded.
pub(crate) fn submit_ring(
    origin: ProcExecutionAddressIdentityV1,
    (id, slot): (u64, usize),
    server: u32,
    record: impl FnOnce() -> Result<(), isize>,
) -> Result<(), isize> {
    let _execution =
        crate::sched::config::begin_runtime_generation_operation(origin.pid).ok_or(-EBUSY)?;
    let (root, incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(origin.pid)
            .filter(|(root, _)| *root == origin.root)
            .ok_or(-ESTALE)?;
    let pin = pin_proc_execution_address_identity_exact(origin).ok_or(-EBUSY)?;
    let generation = pin.root_generation_for_scope_exact().map_err(|_| -EBUSY)?;
    if pin.root() != root || !pin.revalidate() {
        return Err(-EBUSY);
    }
    drop(pin);
    let pending = &ADMITTED_RINGS[crate::proc::pid_index(origin.pid)];
    let sequence = NEXT_REQUEST
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
            old.checked_add(1)
        })
        .map_err(|_| -ENOSPC)?;
    let ring = AdmittedRing {
        sequence,
        origin,
        generation,
        incarnation,
        id,
        slot,
        server,
    };
    {
        let mut current = pending.lock();
        if current.is_some() {
            return Err(-EBUSY);
        }
        *current = Some(ring);
    }
    if let Err(errno) = record() {
        detach(pending, origin.pid, Some(ring.sequence), |_| {});
        return Err(errno);
    }
    crate::sched::waitset::signal_and_publish(server);
    Ok(())
}

pub(crate) fn collect(
    pid: u32,
    cancel: bool,
    settle: impl FnOnce(u64, usize, u32) -> Settled,
    server_live: impl FnOnce(u64, u32) -> bool,
    withdraw: impl FnOnce(u64, usize, u32),
) -> Result<bool, isize> {
    let pending = &ADMITTED_RINGS[crate::proc::pid_index(pid)];
    let ring = pending
        .lock()
        .filter(|ring| ring.origin.pid == pid)
        .ok_or(-ESTALE)?;
    let abandon = |errno| {
        detach(pending, pid, Some(ring.sequence), |removed| {
            withdraw(removed.id, removed.slot, pid);
        });
        Err(errno)
    };
    let Some(current) = proc_execution_address_identity_for_pid(pid) else {
        if cancel {
            return abandon(-ETIMEDOUT);
        }
        return Err(-EBUSY);
    };
    if current != ring.origin {
        return abandon(-ESTALE);
    }
    let Some(pin) = pin_proc_execution_address_identity_exact(current) else {
        if cancel {
            return abandon(-ETIMEDOUT);
        }
        return Err(-EBUSY);
    };
    if pin.root_generation_for_scope_exact() != Ok(ring.generation)
        || crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
            != Some((current.root, ring.incarnation))
    {
        drop(pin);
        return abandon(-ESTALE);
    }
    // Keep the admission locked through settlement and take its record
    // while the exact address identity still excludes retirement.
    let mut active = pending.lock();
    if *active != Some(ring) {
        return Err(-ESTALE);
    }
    let outcome = settle(ring.id, ring.slot, pid);
    if outcome == Settled::Answered {
        active.take();
        return Ok(true);
    }
    drop(active);
    drop(pin);
    if outcome == Settled::Ended || !server_live(ring.id, ring.server) {
        return abandon(-ESTALE);
    }
    if cancel {
        return abandon(-ETIMEDOUT);
    }
    Ok(false)
}

/// Keep the request lock through withdrawal so a successor cannot publish
/// the same transport slot before the old request is removed from it.
fn detach(
    pending: &Mutex<Option<AdmittedRing>>,
    pid: u32,
    expected: Option<u64>,
    remove: impl FnOnce(AdmittedRing),
) {
    let mut current = pending.lock();
    if let Some(ring) = (*current)
        .filter(|value| value.origin.pid == pid && expected.is_none_or(|seq| seq == value.sequence))
    {
        current.take();
        remove(ring);
    }
}

pub(crate) fn withdraw(pid: u32, remove: impl FnOnce(u64, usize, u32)) {
    let pending = &ADMITTED_RINGS[crate::proc::pid_index(pid)];
    detach(pending, pid, None, |ring| remove(ring.id, ring.slot, pid));
}
