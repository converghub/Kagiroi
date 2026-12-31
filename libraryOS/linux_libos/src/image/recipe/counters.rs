//! An IPC_PRIVATE set is one atomic word. Sleep on a separate change
//! sequence, captured BEFORE the snapshot to avoid losing a wake-up.
use super::{EACCES, EAGAIN, EIDRM, EINVAL, ENOSPC, Family, Program, SETS, UNSUPPORTED};
use crate::image::{clock, futex, procself, signal, values};
use core::sync::atomic::Ordering::{AcqRel, Acquire, Release};
use core::sync::atomic::{AtomicU32, AtomicU64};
use linux_libos::clock::{split_ns, timespec_ns, valid_timespec};
use linux_libos::recipe::{
    Entry, LIMIT, MAX_OPS, Outcome, READ, REMOVED, WIDTH, WRITE, next_id, private, replace,
    seminfo, value,
};
use portable_atomic::AtomicU128;

const ERANGE: i64 = -34;
const IPC_RMID: u32 = 0;
const IPC_INFO: u32 = 3;
const SEM_INFO: u32 = 19;
const GETVAL: u32 = 12;
const GETALL: u32 = 13;
const GETNCNT: u32 = 14;
const GETZCNT: u32 = 15;
const SETVAL: u32 = 16;
const SETALL: u32 = 17;

pub(super) fn create(family: &Family, key: u64, count: i32, flags: u32) -> Result<i64, i64> {
    let permissions = private(key, flags)?;
    if !(1..=WIDTH as i32).contains(&count) {
        return Err(EINVAL);
    }
    for (i, cell) in family.sets.iter().enumerate() {
        let last = cell.load(Acquire);
        if last != 0 && last as u64 & REMOVED == 0 {
            continue;
        }
        let Some(id) = next_id((last >> 96) as u32, i, SETS) else {
            continue;
        };
        let mode = permissions << 8 | count as u32;
        let fresh = (u128::from(id) << 96) | (u128::from(mode) << 64);
        if cell.compare_exchange(last, fresh, AcqRel, Acquire).is_ok() {
            return Ok(i64::from(id));
        }
    }
    Err(ENOSPC)
}

/// No lock, pin or reference count can be left behind by a killed worker.
/// Even if removal, recreation and SETALL all happen during a sleep, the
/// generation participates in every CAS, including an unchanged vector.
struct Set<'a> {
    cell: &'a AtomicU128,
    changes: &'a AtomicU32,
    header: u128,
}

impl Set<'_> {
    fn state(&self) -> Result<u64, i64> {
        let snapshot = self.cell.load(Acquire);
        if snapshot >> 64 != self.header >> 64 || snapshot as u64 & REMOVED != 0 {
            return Err(EIDRM);
        }
        Ok(snapshot as u64)
    }

    fn commit(&self, old: u64, next: u64) -> bool {
        if self
            .cell
            .compare_exchange(
                self.header | u128::from(old),
                self.header | u128::from(next),
                AcqRel,
                Acquire,
            )
            .is_err()
        {
            return false;
        }
        if old != next {
            self.changes.fetch_add(1, Release);
            futex::call(self.changes.as_ptr() as u64, 1, i32::MAX as u64, 0, 0, 0);
        }
        true
    }
}

/// The limits of this family, which `IPC_INFO` reports, or with `SEM_INFO`
/// the sets and semaphores in use: what a program asks to learn whether
/// there are semaphores at all. No set is named and none is changed.
/// Returns the highest index in use.
fn totals(family: &Family, cmd: u32, out: u64) -> Result<i64, i64> {
    let (mut sets, mut semaphores, mut highest) = (0, 0, 0);
    for (i, cell) in family.sets.iter().enumerate() {
        let snapshot = cell.load(Acquire);
        if snapshot != 0 && snapshot as u64 & REMOVED == 0 {
            sets += 1;
            semaphores += (snapshot >> 64) as i32 & 255;
            highest = i as i64;
        }
    }
    let used = (cmd == SEM_INFO).then_some([sets, semaphores]);
    let bytes = seminfo(SETS as i32, used);
    match procself::copy_out(out, &bytes) {
        rc if rc < 0 => Err(rc),
        _ => Ok(highest),
    }
}

fn lookup(family: &Family, id: u32) -> Result<(Set<'_>, usize, u32), i64> {
    if id == 0 || id > i32::MAX as u32 {
        return Err(EINVAL);
    }
    let i = (id as usize - 1) % SETS;
    let cell = &family.sets[i];
    let snapshot = cell.load(Acquire);
    let mode = (snapshot >> 64) as u32;
    let count = (mode & 255) as usize;
    if (snapshot >> 96) as u32 != id
        || count == 0
        || count > WIDTH
        || snapshot as u64 & REMOVED != 0
    {
        return Err(EINVAL);
    }
    Ok((
        Set {
            cell,
            changes: &family.changes[i],
            header: snapshot & !(u64::MAX as u128),
        },
        count,
        mode >> 8,
    ))
}

// 31 bits of non-repeating IPC id, three bits of wait reason and the
// 30-bit task identity. Polling timeouts do not drop a registration.
const TASK_BITS: u32 = 30;
const TASK_MASK: u64 = (1 << TASK_BITS) - 1;
const _: () = assert!(
    WIDTH == 4 && abi::proc::PID_INDEX_BITS_V1 + abi::proc::PID_GENERATION_BITS_V1 <= TASK_BITS
);

fn reason(id: u32, index: usize, zero: bool) -> u64 {
    (u64::from(id) << 3 | (index as u64) << 1 | u64::from(zero)) << TASK_BITS
}

fn stale(slot: &AtomicU64, entry: u64) -> bool {
    let tid = (entry & TASK_MASK) as u32;
    // Never interpret a refused liveness probe as an exit.
    values::named_task(tid) == -(abi::errno::ESRCH as i64)
        && slot.compare_exchange(entry, 0, AcqRel, Acquire).is_ok()
}

fn waiters(family: &Family, kind: u64) -> i64 {
    family
        .waiting
        .iter()
        .filter(|slot| {
            let entry = slot.load(Acquire);
            entry & !TASK_MASK == kind && !stale(slot, entry) && slot.load(Acquire) == entry
        })
        .count() as i64
}

#[derive(Default)]
struct Registration<'a> {
    slot: Option<(&'a AtomicU64, u64)>,
}

impl<'a> Registration<'a> {
    fn register(&mut self, family: &'a Family, kind: u64) -> Result<(), i64> {
        let tid = crate::image::svc6(178, 0, 0, 0, 0, 0, 0);
        if !(1..=TASK_MASK as i64).contains(&tid) {
            return Err(EAGAIN);
        }
        let entry = kind | tid as u64;
        if let Some((slot, old)) = self.slot {
            if old != entry {
                slot.compare_exchange(old, entry, AcqRel, Acquire)
                    .map_err(|_| EIDRM)?;
            }
            self.slot = Some((slot, entry));
            return Ok(());
        }
        for slot in &family.waiting {
            let prior = slot.load(Acquire);
            if prior != 0 && !stale(slot, prior) {
                continue;
            }
            if slot.compare_exchange(0, entry, AcqRel, Acquire).is_ok() {
                self.slot = Some((slot, entry));
                return Ok(());
            }
        }
        Err(ENOSPC)
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if let Some((slot, entry)) = self.slot {
            let _ = slot.compare_exchange(entry, 0, AcqRel, Acquire);
        }
    }
}

fn access(mode: u32, needed: u32) -> Result<(), i64> {
    if mode & needed == needed {
        Ok(())
    } else {
        Err(EACCES)
    }
}

fn read(src: u64, bytes: &mut [u8]) -> Result<(), i64> {
    match procself::copy_in(src, bytes) {
        n if n < 0 => Err(n),
        0 => Ok(()),
        _ => Err(-14),
    }
}

pub(super) fn control(
    family: &Family,
    id: u32,
    index: u32,
    cmd: u32,
    arg: u64,
) -> Result<i64, i64> {
    if matches!(cmd, IPC_INFO | SEM_INFO) {
        return totals(family, cmd, arg);
    }
    let (set, count, mode) = lookup(family, id)?;
    let n = index as usize;
    if matches!(cmd, SETVAL | GETVAL | GETNCNT | GETZCNT) && n >= count {
        return Err(EINVAL);
    }
    let mut values = [0u8; WIDTH * 2];
    let mut all = 0;
    match cmd {
        IPC_RMID => {}
        GETVAL | GETALL | GETNCNT | GETZCNT => access(mode, READ)?,
        SETVAL => {
            access(mode, WRITE)?;
            if arg as u32 > u32::from(LIMIT) {
                return Err(ERANGE);
            }
        }
        SETALL => {
            access(mode, WRITE)?;
            read(arg, &mut values[..2 * count])?;
            for i in 0..count {
                let v = u16::from_le_bytes([values[i * 2], values[i * 2 + 1]]);
                if v > LIMIT {
                    return Err(ERANGE);
                }
                all = replace(all, i, v);
            }
        }
        _ => return Err(UNSUPPORTED),
    }
    loop {
        let old = set.state()?;
        let next = match cmd {
            IPC_RMID => REMOVED,
            SETVAL => replace(old, n, arg as u16),
            SETALL => all,
            GETNCNT | GETZCNT => {
                let result = waiters(family, reason(id, n, cmd == GETZCNT));
                set.state()?;
                return Ok(result);
            }
            GETVAL => return Ok(i64::from(value(old, n))),
            GETALL => {
                for i in 0..count {
                    values[2 * i..2 * i + 2].copy_from_slice(&value(old, i).to_le_bytes());
                }
                let rc = procself::copy_out(arg, &values[..count * 2]);
                return if rc < 0 { Err(rc) } else { Ok(0) };
            }
            _ => return Err(UNSUPPORTED),
        };
        if set.commit(old, next) {
            return Ok(0);
        }
    }
}

fn deadline(pointer: u64) -> Result<Option<u64>, i64> {
    if pointer == 0 {
        return Ok(None);
    }
    let mut bytes = [0u8; 16];
    read(pointer, &mut bytes)?;
    let ts = [
        i64::from_le_bytes(bytes[..8].try_into().unwrap()),
        i64::from_le_bytes(bytes[8..].try_into().unwrap()),
    ];
    if !valid_timespec(ts) {
        return Err(EINVAL);
    }
    Ok(Some(
        timespec_ns(clock::monotonic()).saturating_add(timespec_ns(ts)),
    ))
}

pub(super) fn apply(
    family: &Family,
    p: Program,
    id: u32,
    ptr: u64,
    length: u64,
    timeout: u64,
) -> Result<i64, i64> {
    let (set, count, mode) = lookup(family, id)?;
    let n = length as u32 as usize;
    if n == 0 {
        return Err(EINVAL);
    }
    if n > MAX_OPS {
        return Err(-7);
    }
    let until = deadline(timeout)?;
    let mut bytes = [0; MAX_OPS * 6];
    read(ptr, &mut bytes[..6 * n])?;
    let mut ops = [Entry::default(); MAX_OPS];
    for (entry, raw) in ops[..n].iter_mut().zip(bytes.chunks_exact(6)) {
        *entry = Entry::parse(raw, count)?;
    }
    access(
        mode,
        if ops[..n].iter().any(|op| op.delta != 0) {
            WRITE
        } else {
            READ
        },
    )?;
    let mut registration = Registration::default();
    loop {
        let observed = set.changes.load(Acquire);
        let old = set.state()?;
        let kind = match p.evaluate(old, &ops[..n])? {
            Outcome::Publish(next) => {
                if set.commit(old, next) {
                    return Ok(0);
                }
                continue;
            }
            Outcome::Wait { index, zero } => reason(id, index, zero),
        };
        // A killed committer may not reach WAKE. Also recheck periodically
        // in that case. A relative user timeout bounds the entire vector.
        let left = until.map_or(u64::MAX, |at| {
            at.saturating_sub(timespec_ns(clock::monotonic()))
        });
        if left == 0 {
            return Err(EAGAIN);
        }
        let slice = split_ns(left.min(100_000_000));
        signal::take(0, true)?;
        registration.register(family, kind)?;
        let rc = futex::wait_interruptible(set.changes, observed, &slice);
        if rc < 0 && rc != EAGAIN && rc != -(abi::errno::ETIMEDOUT as i64) {
            return Err(rc);
        }
    }
}
