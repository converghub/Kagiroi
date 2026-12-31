//! IPC_PRIVATE segments created in this address space or inherited by fork.
//! The backing mapping stays private to the libOS. Attachments are real
//! shared aliases (including their normal inheritance across fork).
//! Removal closes lookup; existing attachments last until detach or exit.
use super::{EACCES, EINVAL, ENOSPC, Family, PAGE, SEGMENTS, UNSUPPORTED, shared};
use crate::image::{Global, memory, svc6, yield_hint};
use abi::linux_memory as wire;
use core::sync::atomic::{AtomicU32, Ordering};
use linux_libos::recipe::{READ, WRITE, next_id, private};

const RETIRED: u32 = 1 << 31;
const ATTACHMENTS: usize = 64;
const MAX_BYTES: u64 = 16 << 20;
const SHM_RDONLY: u32 = 0o10000;

#[derive(Clone, Copy)]
struct Mapping {
    base: u64,
    bytes: u64,
    readonly: bool,
}

impl Mapping {
    const EMPTY: Self = Self {
        base: 0,
        bytes: 0,
        readonly: false,
    };
    fn intersects(self, start: u64, end: u64) -> bool {
        self.base != 0 && self.base < end && start < self.base + self.bytes
    }
}

struct Book {
    segments: [(Mapping, u32, u32); SEGMENTS],
    attachments: [Mapping; ATTACHMENTS],
}

static LOCK: AtomicU32 = AtomicU32::new(0);
static BOOK: Global<Book> = Global::new(Book {
    segments: [(Mapping::EMPTY, 0, 0); SEGMENTS],
    attachments: [Mapping::EMPTY; ATTACHMENTS],
});

// Each fork copy owns its own anchors. Reclaim one after *any*
// process in the family removes its ID, including reuse by a sibling.
// A failed withdrawal stays recorded until the next attempt.
fn reap(book: &mut Book, family: &Family) -> Result<(), i64> {
    for (i, (m, _, id)) in book.segments.iter_mut().enumerate() {
        if m.base != 0 && family.owners[i].load(Ordering::Acquire) != *id {
            let rc = memory::own_unmap(m.base, m.bytes);
            if rc < 0 {
                return Err(rc);
            }
            *m = Mapping::EMPTY;
        }
    }
    Ok(())
}

pub(super) fn before_fork(family: &Family) -> bool {
    if LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return false;
    }
    // SAFETY: this thread holds LOCK through the clone stub.
    if reap(unsafe { &mut *BOOK.get() }, family).is_err() {
        unlock();
        return false;
    }
    true
}

pub(super) fn unlock() {
    LOCK.store(0, Ordering::Release);
}

pub(super) fn after_fork() {
    // The copy is private and no other thread in the child holds its lock.
    LOCK.store(0, Ordering::Release);
}

/// Serialize application range changes with publication and retirement.
/// Acquire this *before* the memory placement lock on all three paths.
/// A check followed by unlock would let shmat publish in the gap.
pub(super) struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        unlock();
    }
}

pub(super) fn lock() -> Guard {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        yield_hint();
    }
    Guard
}

impl Guard {
    pub(super) fn check(&self, start: u64, end: u64, protection: Option<u64>) -> Result<(), i64> {
        // SAFETY: guard is exclusive. No reference survives this call.
        let book = unsafe { &*BOOK.get() };
        if book
            .segments
            .iter()
            .any(|(m, _, _)| m.intersects(start, end))
        {
            return Err(-(abi::errno::EBUSY as i64));
        }
        for m in &book.attachments {
            if m.intersects(start, end) {
                let Some(prot) = protection else {
                    return Err(-(abi::errno::EBUSY as i64));
                };
                if m.readonly && prot & u64::from(wire::PROT_WRITE) != 0 {
                    return Err(EACCES);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn call(family: &Family, nr: u64, a: u64, b: u64, c: u64) -> Result<i64, i64> {
    let _guard = lock();
    if !super::permitted() {
        return Err(super::ENOSYS);
    }
    // SAFETY: guard is exclusive. No reference survives its release.
    let book = unsafe { &mut *BOOK.get() };
    reap(book, family)?;
    match nr {
        194 => {
            let mode = private(a, c as u32)?;
            if !(1..=MAX_BYTES).contains(&b) {
                return Err(EINVAL);
            }
            let bytes = (b + PAGE - 1) & !(PAGE - 1);
            let base = shared(bytes)?;
            for (i, owner) in family.owners.iter().enumerate() {
                let last = owner.load(Ordering::Acquire);
                if book.segments[i].0.base != 0 || (last != 0 && last & RETIRED == 0) {
                    continue;
                }
                let Some(id) = next_id(last & !RETIRED, i, SEGMENTS) else {
                    continue;
                };
                if owner
                    .compare_exchange(last, id, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    book.segments[i] = (
                        Mapping {
                            base,
                            bytes,
                            readonly: false,
                        },
                        mode,
                        id,
                    );
                    return Ok(i64::from(id));
                }
            }
            let rc = memory::own_unmap(base, bytes);
            Err(if rc < 0 { rc } else { ENOSPC })
        }
        195 | 196 => {
            let id = a as u32;
            let i = id.wrapping_sub(1) as usize % SEGMENTS;
            // A sibling can remove a handle received after fork even
            // though it has no local mapping from which to make an alias.
            if id == 0 || id & RETIRED != 0 {
                return Err(EINVAL);
            }
            if nr == 195 {
                if b as u32 != 0 {
                    return Err(UNSUPPORTED);
                }
                family.owners[i]
                    .compare_exchange(id, id | RETIRED, Ordering::AcqRel, Ordering::Acquire)
                    .map_err(|_| EINVAL)?;
                // Only the anchor is withdrawn. Each attached alias retains
                // its own reference, including the ones inherited by fork.
                reap(book, family)?;
                return Ok(0);
            }
            let (mapping, mode, local_id) = book.segments[i];
            if mapping.base == 0 || id != local_id || family.owners[i].load(Ordering::Acquire) != id
            {
                return Err(EINVAL);
            }
            if b != 0 || c as u32 & !SHM_RDONLY != 0 {
                return Err(UNSUPPORTED);
            }
            let readonly = c as u32 & SHM_RDONLY != 0;
            if mode & READ == 0 || (!readonly && mode & WRITE == 0) {
                return Err(EACCES);
            }
            let slot = book
                .attachments
                .iter_mut()
                .find(|m| m.base == 0)
                .ok_or(ENOSPC)?;
            let alias = memory::own_alias(mapping.base, mapping.bytes);
            if alias < 0 {
                return Err(alias);
            }
            if readonly {
                let rc = svc6(
                    super::PROTECT,
                    alias as u64,
                    mapping.bytes,
                    u64::from(wire::PROT_READ),
                    0,
                    0,
                    0,
                );
                if rc < 0 {
                    memory::own_unmap(alias as u64, mapping.bytes);
                    return Err(rc);
                }
            }
            *slot = Mapping {
                base: alias as u64,
                bytes: mapping.bytes,
                readonly,
            };
            Ok(alias)
        }
        197 => {
            let slot = book
                .attachments
                .iter_mut()
                .find(|m| m.base != 0 && m.base == a)
                .ok_or(EINVAL)?;
            let rc = memory::own_unmap(slot.base, slot.bytes);
            if rc < 0 {
                return Err(rc);
            }
            *slot = Mapping::EMPTY;
            Ok(0)
        }
        _ => Err(UNSUPPORTED),
    }
}
