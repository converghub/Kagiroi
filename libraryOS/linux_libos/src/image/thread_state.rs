//! rseq, set_robust_list and get_robust_list (stage C1): the record of each
//! thread of this process (`linux_libos::thread_registry`). The Kernel has
//! no handler for these left; it walked neither a robust list nor an rseq
//! area, so only the record moved.
//!
//! None of these numbers is in `fast_mask`: a Linux syscall filter judges
//! the application's own call first. The area rseq marks and the outputs of
//! get_robust_list are written after the Kernel's own copy-out check
//! (`values::write_checked`), so an address the caller cannot write is
//! EFAULT, as before. A fork child keeps its thread's robust list and no
//! rseq registration (`after_fork`); an exec'd image starts with none.
//!
//! The same record keeps the thread's alternate stack (stage B2-2,
//! `signal.rs`): a fork child keeps its own, a new thread starts without
//! one (`forget_altstack`) and an exec'd image has none.
//!
//! A record leaves when its thread exits (`exit` is selected for that:
//! `thread_exit`), never to make room: when every slot holds a live thread
//! another chunk of this image's own memory is linked (`store`). Only when
//! that memory cannot be had is a record refused, counted in `REFUSED`, and
//! the call answers ENOMEM.
use core::sync::atomic::{AtomicU32, Ordering};

use linux_libos::linux_values as rules;
use linux_libos::thread_registry::{self as registry, Chunk, Record, Rseq};

use super::{Global, svc6};

pub(super) const NR_SET_ROBUST_LIST: u64 = 99;
pub(super) const NR_GET_ROBUST_LIST: u64 = 100;
pub(super) const NR_RSEQ: u64 = 293;
pub(super) const NR_EXIT: u64 = 93;
const PROT_RW: u64 = 3;
const MAP_PRIVATE_ANONYMOUS: u64 = 0x22;
const ENOMEM: i64 = 12;
const NR_GETTID: u64 = 178;
const ESRCH: i64 = 3;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
/// Records per chunk of the table; a full table links another chunk.
const THREADS: usize = 256;

static LOCK: AtomicU32 = AtomicU32::new(0);
static REGISTRY: Global<Chunk<THREADS>> = Global::new(Chunk::new());
/// Records refused because no memory for another chunk could be mapped
/// (diagnostic; the call answered ENOMEM).
static REFUSED: AtomicU32 = AtomicU32::new(0);

/// The calling thread's key: its thread pointer.
fn key() -> u64 {
    let value: u64;
    // SAFETY: reads this thread's EL0 thread pointer.
    unsafe {
        core::arch::asm!("mrs {}, tpidr_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn with<R>(f: impl FnOnce(&mut Chunk<THREADS>) -> R) -> R {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
    // SAFETY: the lock serializes every access to the table.
    let result = f(unsafe { &mut *REGISTRY.get() });
    LOCK.store(0, Ordering::Release);
    result
}

/// Change the record of thread `key` with `change`; when every slot holds
/// a live thread, map another chunk (no call under the lock) and link it.
/// `false`: no memory for a chunk (counted; nothing changed).
fn update(key: u64, change: &dyn Fn(Record) -> Record) -> bool {
    loop {
        if with(|table| {
            let record = change(table.get(key));
            table.set(key, record)
        })
        .is_ok()
        {
            return true;
        }
        let bytes = core::mem::size_of::<Chunk<THREADS>>().next_multiple_of(4096) as u64;
        let more = super::memory::own_map(bytes, PROT_RW, MAP_PRIVATE_ANONYMOUS, u64::MAX, 0);
        if (-4095..0).contains(&more) {
            REFUSED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        // The zero-filled mapping is an empty chunk (no slot used, nothing
        // linked after it); none is built on this thread's stack.
        let more = more as *mut Chunk<THREADS>;
        // SAFETY: a fresh private mapping of at least one chunk, linked into
        // this table only and never unmapped.
        unsafe { with(|table| table.link(more)) };
    }
}

/// The calling thread exits (`exit`): its record leaves. A vfork child
/// shares its parent's thread pointer and keeps it.
pub(super) fn thread_exit() {
    if super::clone::child().is_none() {
        let key = key();
        with(|table| {
            let _ = table.set(key, Record::default());
        });
    }
}

/// In a fork child (one thread): another thread may have held the lock in
/// flight, and only this thread's record is this process's.
pub(super) fn after_fork() {
    LOCK.store(0, Ordering::Release);
    let key = key();
    with(|registry| registry.after_fork(key));
}

/// The calling thread's alternate stack (`ss_sp`, `ss_size`, `ss_flags`;
/// zero: none).
pub(super) fn altstack() -> [u64; 3] {
    let key = key();
    with(|registry| registry.get(key).altstack)
}

/// `false`: no memory for the record (sigaltstack answers ENOMEM).
pub(super) fn set_altstack(words: [u64; 3]) -> bool {
    update(key(), &|record| record.with_altstack(words))
}

/// The new thread's side of a clone (CLONE_VM, no CLONE_VFORK, its own
/// thread pointer): a record of a thread that ended on the same block
/// keeps no alternate stack for it.
pub(super) fn forget_altstack() {
    // Dropping a field never needs a slot.
    // After __unmapself the Kernel may have completed exit directly.
    // A recycled thread pointer must also lose the old rseq registration.
    update(key(), &|old| old.without_rseq().without_altstack());
}

pub(super) fn owns(nr: u64) -> bool {
    matches!(nr, NR_SET_ROBUST_LIST | NR_GET_ROBUST_LIST | NR_RSEQ)
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    match nr {
        NR_SET_ROBUST_LIST => set_robust_list(a, b),
        NR_GET_ROBUST_LIST => get_robust_list(a, b, c),
        _ => rseq(a, b as u32, c as u32, d as u32),
    }
}

fn set_robust_list(head: u64, len: u64) -> i64 {
    if !registry::robust_list_ok(head, len) {
        return -EINVAL;
    }
    let stored = update(key(), &|record| Record {
        robust_head: head,
        robust_len: len,
        ..record
    });
    if stored { 0 } else { -ENOMEM }
}

/// get_robust_list(pid, head, len): only the calling thread (0 or its own
/// number); the head is written before the length.
fn get_robust_list(pid: u64, head_ptr: u64, len_ptr: u64) -> i64 {
    let pid = pid as u32;
    if pid != 0 && i64::from(pid) != svc6(NR_GETTID, 0, 0, 0, 0, 0, 0) {
        return -ESRCH;
    }
    if head_ptr == 0 || len_ptr == 0 {
        return -EFAULT;
    }
    let key = key();
    let record = with(|registry| registry.get(key));
    for (at, value) in [(head_ptr, record.robust_head), (len_ptr, record.robust_len)] {
        let ret = super::values::write_checked(at, &value.to_le_bytes());
        if ret != 0 {
            return ret;
        }
    }
    0
}

fn rseq(ptr: u64, len: u32, flags: u32, sig: u32) -> i64 {
    let key = key();
    let current = with(|registry| registry.get(key));
    let (area, area_len, cpu) = match registry::rseq_call(&current, ptr, len, flags) {
        Err(errno) => return errno,
        Ok(Rseq::Register) => (ptr, len, rules::RSEQ_CURRENT_CPU),
        Ok(Rseq::Unregister { ptr, len }) => (ptr, len, rules::RSEQ_CPU_ID_UNINITIALIZED),
    };
    for (offset, bytes, count) in rules::rseq_writes(area_len, cpu) {
        if count == 0 {
            continue;
        }
        let ret = super::values::write_checked(area.wrapping_add(offset), &bytes[..count]);
        if ret != 0 {
            return ret;
        }
    }
    let stored = update(key, &|record| {
        if cpu == rules::RSEQ_CURRENT_CPU {
            Record {
                rseq_ptr: ptr,
                rseq_len: len,
                rseq_flags: flags,
                rseq_sig: sig,
                ..record
            }
        } else {
            record.without_rseq()
        }
    });
    if stored { 0 } else { -ENOMEM }
}
