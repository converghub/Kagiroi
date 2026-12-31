//! ITIMER_REAL belongs to the thread group. Match Linux's relative
//! monotonic deadline, one pending standard signal and rearm on dequeue.
//! CPU time cannot be approximated with a wall clock.
use super::{Deadline, EINVAL, MAX, Timer, discarded, load, store, with};
use crate::image::Global;
use linux_libos::recipe::RealInterval;
use linux_libos::signal_wait::SI_KERNEL;

pub(super) const REAL: usize = MAX - 1;
const TAG: u32 = u32::MAX;
pub(super) const ALARM: u32 = 14;
const ENOSYS: i64 = -38;

fn fresh() -> Timer {
    Timer {
        tag: TAG,
        signal: ALARM,
        ..Timer::EMPTY
    }
}

pub(super) fn translate(info: &mut abi::signal_upcall::TakenV1) {
    *info = abi::signal_upcall::TakenV1 {
        signo: ALARM,
        code: SI_KERNEL,
        ..Default::default()
    };
}

// A different shared event can deliver our edge. The timestamp and
// the event generation are fixed by its successful kernel claim.
pub(super) fn resume_joined(t: &mut Timer) {
    let joined = |cookie| super::outcome(abi::signal_upcall::OP_COUNTER_JOINED_V1, REAL, cookie);
    if joined(t.arms.retained) {
        t.arms.retained = 0;
    }
    if joined(t.arms.current) {
        t.advance(REAL);
    }
}

fn stopped(t: &Timer) -> bool {
    t.schedule.interval != 0
        && t.schedule.first != 0
        && t.error == 0
        && (t.arms.current == 0 || discarded(REAL, t.arms.current))
}

/// A discarded periodic edge alone does not restart the clock. Taking
/// even a different shared alarm restarts it on the original grid.
pub(super) fn on_shared_delivery(t: &mut Timer) {
    resume_joined(t);
    if stopped(t) && t.schedule.first <= t.now() {
        t.advance(REAL);
    }
}

pub(super) fn call(
    timer: &mut Timer,
    nr: u64,
    which: u32,
    value: u64,
    old: u64,
) -> Result<i64, i64> {
    let next = if nr == 103 {
        let raw = if value == 0 {
            [0; 32]
        } else {
            load::<32>(value)?
        };
        Some(RealInterval::decode(&raw).ok_or(EINVAL)?)
    } else {
        None
    };
    match which {
        0 => {}
        1 | 2 => return Err(ENOSYS),
        _ => return Err(EINVAL),
    }
    let now = timer.now();
    let current = RealInterval::encode(timer.schedule, now);
    if let Some(request) = next {
        let mut update = if timer.tag == 0 { fresh() } else { *timer };
        update.schedule = request.arm(now);
        update.error = 0;
        update.publish(REAL)?;
        *timer = update;
        // On Linux a fault copying the old value does not undo the new one.
        if old != 0 {
            store(old, &current)?;
        }
    } else {
        if timer.error != 0 {
            return Err(timer.error);
        }
        store(value, &current)?;
    }
    Ok(0)
}

// Three numbers copied into the otherwise zeroed replacement libOS, never
// a pointer, signal handler, receipt or raw native cookie. The new image
// must independently opt in. POSIX timers and a fork child's bank stay empty.
static HANDOFF: Global<[u8; 24]> = Global::new([0; 24]);
const RETAINED: u64 = 1;
const STOPPED: u64 = 2;

pub(in crate::image::recipe) fn snapshot() -> Option<(u64, [u8; 24])> {
    with(|timers| {
        let t = &mut timers[REAL];
        resume_joined(t);
        let retained = t.arms.retained != 0 && !discarded(REAL, t.arms.retained);
        let active = t.arms.current != 0 && !discarded(REAL, t.arms.current);
        if !retained && !active && t.schedule.interval == 0 {
            return None;
        }
        let mut bytes = [0; 24];
        let paused = !active && stopped(t);
        if active || paused {
            bytes[..8].copy_from_slice(&t.schedule.first.to_le_bytes());
        }
        bytes[8..16].copy_from_slice(&t.schedule.interval.to_le_bytes());
        let flags = u64::from(retained) * RETAINED | u64::from(paused) * STOPPED;
        bytes[16..].copy_from_slice(&flags.to_le_bytes());
        Some((HANDOFF.get() as u64, bytes))
    })
}

pub(in crate::image::recipe) fn inherit() -> Result<(), i64> {
    // SAFETY: single-threaded image entry. Only the image builder wrote
    // these bytes. The absolute deadline includes time spent in exec.
    let bytes = unsafe { *HANDOFF.get() };
    if bytes == [0; 24] {
        return Ok(());
    }
    let word = |i: usize| u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
    let flags = word(16);
    if flags & !(RETAINED | STOPPED) != 0 || flags & STOPPED != 0 && (word(0) == 0 || word(8) == 0)
    {
        return Err(EINVAL);
    }
    with(|timers| {
        let mut t = fresh();
        if flags & RETAINED != 0 {
            // Recreate the pending slot before replacing its arm. Do not
            // disturb a later arm when the pending notification is taken.
            t.schedule.first = 1;
            t.publish(REAL)?;
        }
        let schedule = Deadline {
            first: word(0),
            interval: word(8),
        };
        t.schedule = if flags & STOPPED != 0 {
            Deadline::DISARMED
        } else {
            schedule
        };
        t.publish(REAL)?;
        t.schedule = schedule;
        timers[REAL] = t;
        Ok(())
    })
}
