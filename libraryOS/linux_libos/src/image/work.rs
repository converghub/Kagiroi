//! Work areas for the image's redirect, signal and patched-call entries.
//!
//! A language runtime can have much less space below SP than even our
//! vector save needs. Reserve the mapping *before* creating a thread. Each
//! ordinary child binds its own area on its side of the clone stub. A fork
//! child can reuse the private copy of this thread's mapping. The special
//! suspended-parent path keeps its own lifetime (clone.rs).
//!
//! The index is bounded, optional and never evicts a live thread. A clone
//! that cannot obtain another work area keeps the ordinary entry contract.
//! Exiting threads cannot free the memory their exit call is running on.
//! Only a complete census, serialized with claims, permits recycling it.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::proc_self as wire;
use abi::svc_redirect::SVC_REDIRECT_OP_STACK_V1;

use super::svc6_raw;

pub(super) const BYTES: u64 = linux_libos::clone::VFORK_WORK_BYTES;
// Include a guard wider than the signal reserve and both register
// frames, so an entry cannot jump over it with a single adjustment.
pub(super) const GUARD: u64 = 16 * 1024;
pub(super) const SLOTS: usize = wire::MAX_RECORDS_V1;
const PENDING: u32 = u32::MAX;
const PAUSED: u32 = 1 << 31;
const INACTIVE: u32 = 1 << 30;
const _: () = assert!(abi::proc::PID_INDEX_BITS_V1 + abi::proc::PID_GENERATION_BITS_V1 <= 30);

#[repr(C)]
struct Area {
    /// Exact public task id from TPIDRRO_EL0, or 0 / PENDING.
    owner: AtomicU32,
    /// The thread id visible in the group's namespace. Used for a census
    /// only; an unknown id is never reclaimed.
    local: AtomicU32,
    base: AtomicU64,
}

const _: () = {
    assert!(core::mem::size_of::<Area>() == 16);
    assert!(core::mem::offset_of!(Area, base) == 8);
    assert!(BYTES.is_multiple_of(4096));
};

#[unsafe(no_mangle)]
static LIBOS_WORK: [Area; SLOTS] = [const {
    Area {
        owner: AtomicU32::new(0),
        local: AtomicU32::new(0),
        base: AtomicU64::new(0),
    }
}; SLOTS];
static LOCK: AtomicU32 = AtomicU32::new(0);

fn locked<T>(body: impl FnOnce() -> T) -> T {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
    let value = body();
    LOCK.store(0, Ordering::Release);
    value
}

fn tasks(ids: &mut [u32]) -> i64 {
    svc6_raw(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        wire::OP_TASKS_V1,
        ids.as_mut_ptr() as u64,
        ids.len() as u64,
        0,
        0,
        0,
    )
}

fn register(base: u64) -> bool {
    for _ in 0..16 {
        let ret = svc6_raw(
            abi::syscall::SYS_EXO_SVC_REDIRECT_V1 as u64,
            SVC_REDIRECT_OP_STACK_V1,
            base,
            if base == 0 { 0 } else { BYTES },
            0,
            0,
            0,
        );
        // Obtaining the current root can fail transiently during a
        // concurrent mutation of this address space.
        if ret != -(abi::errno::ESRCH as i64) {
            return ret == 0;
        }
        super::yield_hint();
    }
    false
}

/// The base is immutable once published. The placement lock protects both
/// publication and application changes to the mapping.
pub(super) fn overlaps(start: u64, end: u64) -> bool {
    for work in &LIBOS_WORK {
        let base = work.base.load(Ordering::Acquire);
        if base == 0 {
            break;
        }
        if start < base + BYTES && base - GUARD < end {
            return true;
        }
    }
    false
}

pub(super) fn current() -> u64 {
    let tid = super::task_id();
    LIBOS_WORK
        .iter()
        .find(|work| work.owner.load(Ordering::Acquire) == tid && tid != 0)
        .map_or(0, |work| work.base.load(Ordering::Acquire))
}

/// The caller holds LOCK. Keep the visible and public identities separate.
fn recyclable() -> Option<&'static Area> {
    let mut ids = [0u32; SLOTS + 2];
    let n = usize::try_from(tasks(&mut ids)).ok()?;
    let live = ids.get(2..2 + n)?;
    if ids[0] == 0 || ids[1] == 0 || !live.contains(&ids[1]) {
        return None;
    }
    LIBOS_WORK.iter().find(|work| {
        let local = work.local.load(Ordering::Relaxed);
        let owner = work.owner.load(Ordering::Acquire);
        owner != PENDING && owner != 0 && local != 0 && !live.contains(&local)
    })
}

pub(super) fn reserve() -> u64 {
    if super::arm::rejudges() || super::clone::child().is_some() {
        return 0;
    }
    #[cfg(recovery_diagnostic)]
    if super::contract::active() {
        return 0;
    }
    locked(|| {
        let free = LIBOS_WORK
            .iter()
            .find(|work| work.owner.load(Ordering::Acquire) == 0);
        let unused = free.filter(|work| work.base.load(Ordering::Acquire) != 0);
        let existing = unused.or_else(|| {
            (LIBOS_WORK[0].base.load(Ordering::Acquire) != 0)
                .then(recyclable)
                .flatten()
        });
        let Some(work) = existing.or(free) else {
            return 0;
        };
        if work.base.load(Ordering::Acquire) == 0 {
            super::memory::allocate_work(&work.base);
        }
        let base = work.base.load(Ordering::Acquire);
        if base != 0 {
            work.local.store(0, Ordering::Relaxed);
            work.owner.store(PENDING, Ordering::Release);
        }
        base
    })
}

fn at(base: u64) -> Option<&'static Area> {
    LIBOS_WORK
        .iter()
        .find(|work| work.base.load(Ordering::Acquire) == base)
}

/// A rejected clone never made the reserved mapping live.
pub(super) fn cancel(base: u64) {
    if base != 0 {
        locked(|| {
            if let Some(work) = at(base) {
                let _ =
                    work.owner
                        .compare_exchange(PENDING, 0, Ordering::Release, Ordering::Relaxed);
            }
        });
    }
}

/// Only a suspended parent's return proves a shared child has stopped
/// using this image. It never belongs to the parent's thread census.
pub(super) fn release_shared(base: u64) -> bool {
    if base == 0 {
        return true;
    }
    locked(|| {
        if let Some(work) = at(base) {
            work.owner.store(0, Ordering::Release);
            true
        } else {
            false
        }
    })
}

pub(super) fn retained(base: u64) -> bool {
    base != 0 && at(base).is_some()
}

pub(super) fn bind(base: u64) {
    bind_area(base, false, false);
}

pub(super) fn bind_shared(base: u64) {
    bind_area(base, true, false);
}

fn bind_area(base: u64, shared: bool, paused: bool) {
    if base == 0 {
        return;
    }
    locked(|| {
        let Some(work) = at(base) else {
            return;
        };
        if work.owner.load(Ordering::Acquire) != PENDING {
            return;
        }
        let tid = super::task_id();
        // The clone stub is already using this mapping for its first
        // SIMD save. Even a refused registration cannot release it.
        let owner = if paused {
            PAUSED | tid
        } else if tid != 0 && register(base) {
            tid
        } else {
            INACTIVE | tid
        };
        let mut ids = [0u32; 2];
        if !shared && tasks(&mut ids) > 0 {
            work.local.store(ids[1], Ordering::Relaxed);
        }
        work.owner.store(owner, Ordering::Release);
    });
}

/// The low bit is set only when the interrupted context still needs
/// the mapping but the fork stub must not use it (signal on altstack).
pub(super) fn fork_area() -> u64 {
    let tid = super::task_id();
    for work in &LIBOS_WORK {
        let owner = work.owner.load(Ordering::Acquire);
        if owner & !PAUSED == tid && tid != 0 {
            return work.base.load(Ordering::Acquire) | u64::from(owner & PAUSED != 0);
        }
    }
    0
}

pub(super) fn after_fork(saved: u64) {
    let base = saved & !1;
    LOCK.store(0, Ordering::Relaxed);
    for work in &LIBOS_WORK {
        let at = work.base.load(Ordering::Acquire);
        if at == 0 {
            break;
        }
        work.local.store(0, Ordering::Relaxed);
        work.owner
            .store(if at == base { PENDING } else { 0 }, Ordering::Release);
    }
    bind_area(base, false, saved & 1 != 0);
}

/// A synchronous trap in the libOS may deliver a handler on a different
/// stack. Keep the live work stack out of use until that context resumes.
pub(super) fn leave_for_handler(interrupted: u64, handler: u64) {
    super::clone::pause_child(interrupted, handler);
    let base = current();
    if base == 0 || interrupted.wrapping_sub(base) > BYTES || handler.wrapping_sub(base) <= BYTES {
        return;
    }
    if let Some(work) = at(base) {
        if !register(0) {
            super::exit_group(126);
        }
        work.owner
            .store(super::task_id() | PAUSED, Ordering::Release);
    }
}

pub(super) fn resume(sp: u64) {
    super::clone::resume_child(sp);
    let tid = super::task_id();
    for work in &LIBOS_WORK {
        if work.owner.load(Ordering::Acquire) == tid | PAUSED {
            let base = work.base.load(Ordering::Acquire);
            if sp.wrapping_sub(base) <= BYTES {
                if !register(base) {
                    super::exit_group(126);
                }
                work.owner.store(tid, Ordering::Release);
            }
            return;
        }
    }
}
