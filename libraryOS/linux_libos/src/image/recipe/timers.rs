//! POSIX timers of this execution. Only the next absolute counter tick,
//! channel and generation reach the kernel. Clock conversion, periodic
//! scheduling, overrun and the Linux signal payload stay here.
use super::{EAGAIN, EINVAL, UNSUPPORTED};
use crate::image::{Global, arm, clock, procself, svc6, yield_hint};
use abi::signal_upcall as wire;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use linux_libos::clock::{split_ns, timespec_ns, valid_timespec};
use linux_libos::recipe::{Arms, ClaimedArm, Deadline, Program};
use linux_libos::signal_wait::SI_TIMER;

mod interval;
pub(super) use interval::{inherit, snapshot};

const POSIX: usize = 32;
const MAX: usize = POSIX + 1;
const _: () = assert!(MAX <= wire::COUNTER_SLOTS_V1);
const SIGEV_SIGNAL: i32 = 0;
const SIGEV_NONE: i32 = 1;

#[derive(Clone, Copy)]
struct Timer {
    tag: u32,
    deleted: bool,
    realtime: bool,
    signal: u32,
    value: u64,
    absolute: bool,
    schedule: Deadline,
    arms: Arms,
    tick: u64,
    overrun: u32,
    error: i64,
}

impl Timer {
    const EMPTY: Self = Self {
        tag: 0,
        deleted: false,
        realtime: false,
        signal: 0,
        value: 0,
        absolute: false,
        schedule: Deadline::DISARMED,
        arms: Arms::EMPTY,
        tick: 0,
        overrun: 0,
        error: 0,
    };

    fn now(&self) -> u64 {
        timespec_ns(if self.realtime && self.absolute {
            clock::wall()
        } else {
            clock::monotonic()
        })
    }

    fn remaining(&self) -> [u8; 32] {
        let mut bytes = [0; 32];
        let [a, b] = split_ns(self.schedule.interval);
        let [c, d] = split_ns(self.schedule.left(self.now()));
        for (chunk, n) in bytes.chunks_exact_mut(8).zip([a, b, c, d]) {
            chunk.copy_from_slice(&n.to_le_bytes());
        }
        bytes
    }

    fn publish(&mut self, index: usize) -> Result<(), i64> {
        if self.signal == 0
            || (self.arms.current == 0 && self.arms.retained == 0 && self.schedule.first == 0)
        {
            return Ok(());
        }
        let (channel, tick, cookie) = if self.schedule.first == 0 {
            (0, 0, 0)
        } else {
            let channel = u64::from(self.signal);
            if !wire::counter_event_valid_v1(index as u64, channel, 1, 1, 0) {
                return Err(UNSUPPORTED);
            }
            let cookie = self.arms.next(self.tag).ok_or(EAGAIN)?;
            let ns = self.schedule.first.saturating_sub(self.now());
            let ticks = (u128::from(ns) * u128::from(arm::cntfrq())).div_ceil(1_000_000_000);
            let tick = arm::cntvct()
                .saturating_add(ticks.min(u128::from(u64::MAX)) as u64)
                .max(1);
            (channel, tick, cookie)
        };
        // A peer can already be waiting. Publish the earlier bound before
        // the kernel prompts peers to recheck. The lock owner recomputes
        // the exact minimum after both success and failure.
        if tick != 0 {
            EARLIEST_INVERTED.fetch_max(!tick, Ordering::Release);
        }
        // Linux standard signals coalesce on a process-directed send.
        // A realtime signal and a thread-directed send remain independent.
        let flags = wire::COUNTER_KEEP_READY_V1
            | if (1..32).contains(&channel) {
                wire::COUNTER_FOLD_OFFER_V1
            } else {
                0
            };
        let flags = if index == interval::REAL && channel != 0 {
            flags | wire::COUNTER_JOIN_EARLIER_V1
        } else {
            flags
        };
        let mut result = EAGAIN;
        for _ in 0..8 {
            result = svc6(
                abi::syscall::SYS_EXO_SIGNAL_V1 as u64,
                wire::OP_COUNTER_EVENT_V1,
                index as u64,
                channel,
                tick,
                cookie,
                flags,
            );
            if result != EAGAIN {
                break;
            }
            yield_hint();
        }
        match result {
            0..=2 => self.arms.published(cookie, result as u8),
            rc if rc < 0 => return Err(rc),
            _ => return Err(EAGAIN),
        }
        self.tick = tick;
        self.error = 0;
        Ok(())
    }

    fn advance(&mut self, index: usize) -> bool {
        let Some((next, overrun)) = self.schedule.delivered(self.now()) else {
            // Counter conversion can round across a clock edge.
            self.arms.current = 0;
            self.tick = 0;
            if let Err(rc) = self.publish(index) {
                self.error = rc;
            }
            return false;
        };
        self.schedule = next;
        if index == interval::REAL {
            self.schedule.first = self.schedule.first.min(i64::MAX as u64);
        }
        self.overrun = overrun;
        self.tick = 0;
        self.arms.current = 0;
        if let Err(rc) = self.publish(index) {
            self.error = rc;
        }
        true
    }
}

static TABLE: Global<[Timer; MAX]> = Global::new([Timer::EMPTY; MAX]);
static LOCK: AtomicU32 = AtomicU32::new(0);
static LAST: AtomicU32 = AtomicU32::new(0);
// The image starts zero-filled. Store the complement so zero denotes no deadline.
static EARLIEST_INVERTED: AtomicU64 = AtomicU64::new(0);

pub(super) fn after_fork() {
    // POSIX timers belong to the parent. The new process is single-threaded.
    // SAFETY: only this thread runs in the child's address space.
    unsafe { (*TABLE.get()).fill(Timer::EMPTY) };
    EARLIEST_INVERTED.store(0, Ordering::Release);
    LOCK.store(0, Ordering::Release);
}

pub(super) fn wait_limit(ns: u64, start: u64, freq: u64) -> u64 {
    let tick = !EARLIEST_INVERTED.load(Ordering::Acquire);
    if tick == u64::MAX || super::super::clone::child().is_some() {
        return ns;
    }
    if tick <= start {
        // A masked or ignored signal may stay pending across many waits.
        // Keep rechecking without spinning on an expired counter.
        return ns.min(1_000_000);
    }
    let limit = (u128::from(tick - start) * 1_000_000_000).div_ceil(u128::from(freq));
    u128::from(ns).min(limit) as u64
}

fn with<T>(operation: impl FnOnce(&mut [Timer; MAX]) -> T) -> T {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        yield_hint();
    }
    // SAFETY: all operations run under LOCK. Asynchronous events enter
    // only outside the libOS, never while this thread owns the lock.
    let timers = unsafe { &mut *TABLE.get() };
    let result = operation(timers);
    let first = timers
        .iter()
        .filter_map(|t| (t.tick != 0).then_some(t.tick))
        .min();
    EARLIEST_INVERTED.store(!first.unwrap_or(u64::MAX), Ordering::Release);
    LOCK.store(0, Ordering::Release);
    result
}

/// Serialize the nonblocking take and translation with all timer updates.
/// Never hold the table lock over a wait or an application-memory access.
pub(super) fn take(
    info: &mut wire::TakenV1,
    perform: impl FnOnce(&mut wire::TakenV1) -> i64,
) -> i64 {
    if !super::program().is_some_and(|p| p.notifications) || super::super::clone::child().is_some()
    {
        let rc = perform(info);
        return if rc > 0 && info.code == wire::COUNTER_EVENT_V1 {
            0
        } else {
            rc
        };
    }
    with(|timers| {
        let rc = perform(info);
        if rc > 0 && info.signo == interval::ALARM && info.code != wire::MEMBER_OFFER_V1 {
            interval::on_shared_delivery(&mut timers[interval::REAL]);
        }
        if rc > 0 && info.code == wire::COUNTER_EVENT_V1 && !translate(timers, info) {
            return 0;
        }
        rc
    })
}

pub(super) fn after_group(signo: u32, code: i32) {
    if signo == interval::ALARM
        && code != wire::MEMBER_OFFER_V1
        && super::program().is_some_and(|p| p.real)
        && super::super::clone::child().is_none()
    {
        with(|timers| interval::on_shared_delivery(&mut timers[interval::REAL]));
    }
}

/// Handler delivery has already claimed the event before entering the
/// libOS. A concurrent arm of the same timer cannot retract that claim.
pub(super) fn accept(info: &mut wire::TakenV1) -> bool {
    if info.code != wire::COUNTER_EVENT_V1 || super::super::clone::child().is_some() {
        return false;
    }
    with(|timers| translate(timers, info))
}

fn translate(timers: &mut [Timer; MAX], info: &mut wire::TakenV1) -> bool {
    let cookie = u64::from(info.pid) | (u64::from(info.uid) << 32);
    let Some((index, timer)) = timers
        .iter_mut()
        .enumerate()
        .find(|(_, timer)| timer.tag == info.uid && timer.signal == info.signo)
    else {
        return false;
    };
    let additional = info.status as u32;
    let overrun = match timer.arms.classify(timer.tag, cookie) {
        Some(ClaimedArm::Retained) => {
            timer.arms.retained = 0;
            timer.overrun = 0;
            0
        }
        Some(ClaimedArm::Current) => {
            if additional != 0 {
                timer.arms.retained = 0;
            }
            if !timer.advance(index) {
                return false;
            }
            timer.overrun
        }
        // The prior notification still owns its value. It does not own
        // the new arm, its overrun or a newer retained event.
        Some(ClaimedArm::Replaced) => 0,
        None => return false,
    };
    if index == interval::REAL {
        interval::translate(info);
        return true;
    }
    info.code = SI_TIMER;
    info.pid = timer.tag - 1;
    info.uid = overrun.saturating_add(additional).min(i32::MAX as u32);
    info.status = timer.value as i32;
    info.reserved = (timer.value >> 32) as u32;
    if timer.deleted && timer.arms.retained == 0 {
        *timer = Timer::EMPTY;
    }
    true
}

fn discarded(index: usize, cookie: u64) -> bool {
    outcome(wire::OP_COUNTER_DISCARDED_V1, index, cookie)
}

fn outcome(op: u64, index: usize, cookie: u64) -> bool {
    cookie != 0
        && svc6(
            abi::syscall::SYS_EXO_SIGNAL_V1 as u64,
            op,
            index as u64,
            cookie,
            0,
            0,
            0,
        ) == 1
}

pub(super) fn resume_periodic(mask: u64) {
    if EARLIEST_INVERTED.load(Ordering::Acquire) == 0
        || mask == 0
        || super::super::clone::child().is_some()
    {
        return;
    }
    with(|timers| {
        for (index, t) in timers.iter_mut().enumerate() {
            if t.tick == 0
                || t.signal == 0
                || mask & (1u64 << (t.signal - 1)) == 0
                || t.tick > arm::cntvct()
            {
                continue;
            }
            // Only a discard may be advanced lazily. A signal masked at
            // expiry can still be taken, even after a handler was added.
            if discarded(index, t.arms.current) {
                if index == interval::REAL {
                    // Keep the original grid for a future shared delivery.
                    // Until then no event remains in the pending set.
                    t.tick = 0;
                    t.arms.current = 0;
                    continue;
                }
                let reported = t.overrun;
                t.advance(index);
                t.overrun = reported;
            }
        }
    })
}

fn store(dst: u64, bytes: &[u8]) -> Result<(), i64> {
    match procself::copy_out(dst, bytes) {
        0 => Ok(()),
        rc => Err(rc),
    }
}

fn load<const N: usize>(src: u64) -> Result<[u8; N], i64> {
    let mut bytes = [0; N];
    match procself::copy_in(src, &mut bytes) {
        0 => Ok(bytes),
        rc => Err(rc),
    }
}

fn create(
    timers: &mut [Timer; MAX],
    clocks: u8,
    clock: u32,
    event: u64,
    target: u64,
) -> Result<i64, i64> {
    if clock >= 2 || clocks >> clock & 1 == 0 {
        return Err(UNSUPPORTED);
    }
    let previous = LAST.load(Ordering::Relaxed);
    if previous >= i32::MAX as u32 {
        return Err(EAGAIN);
    }
    let (signal, value) = if event == 0 {
        (14, u64::from(previous))
    } else {
        let bytes = load::<64>(event)?;
        let signal = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        match i32::from_le_bytes(bytes[12..16].try_into().unwrap()) {
            SIGEV_NONE => (0, 0),
            SIGEV_SIGNAL if (1..=64).contains(&signal) => (
                signal as u32,
                u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            ),
            SIGEV_SIGNAL => return Err(EINVAL),
            _ => return Err(UNSUPPORTED),
        }
    };
    let slot = timers[..POSIX]
        .iter_mut()
        .enumerate()
        .find(|(index, t)| t.tag == 0 || (t.deleted && discarded(*index, t.arms.retained)))
        .map(|(_, timer)| timer)
        .ok_or(EAGAIN)?;
    store(target, &previous.to_le_bytes())?;
    let tag = previous + 1;
    LAST.store(tag, Ordering::Relaxed);
    *slot = Timer {
        tag,
        realtime: clock == 0,
        signal,
        value,
        ..Timer::EMPTY
    };
    Ok(0)
}

fn set(
    index: usize,
    timer: &mut Timer,
    flags: u32,
    request: u64,
    previous: u64,
    notify: bool,
) -> Result<i64, i64> {
    if flags & !1 != 0 {
        return Err(EINVAL);
    }
    let bytes = load::<32>(request)?;
    let ns = |i: usize| {
        let ts = [
            i64::from_le_bytes(bytes[i..i + 8].try_into().unwrap()),
            i64::from_le_bytes(bytes[i + 8..i + 16].try_into().unwrap()),
        ];
        if !valid_timespec(ts) {
            return Err(EINVAL);
        }
        Ok(timespec_ns(ts))
    };
    let interval = ns(0)?;
    let initial = ns(16)?;
    if timer.signal != 0 && initial != 0 && !notify {
        return Err(UNSUPPORTED);
    }
    let old = timer.remaining();
    let mut update = *timer;
    if initial == 0 {
        update.schedule = timer.schedule.stopped(timer.now(), timer.signal != 0);
    } else {
        update.absolute = flags == 1;
        update.schedule = Deadline::set(update.now(), initial, interval, update.absolute);
    }
    update.overrun = 0;
    update.error = 0;
    update.publish(index)?;
    *timer = update;
    if previous != 0 {
        store(previous, &old)?;
    }
    Ok(0)
}

pub(super) fn call(program: Program, nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    with(|timers| {
        if nr == 102 || nr == 103 {
            return interval::call(&mut timers[interval::REAL], nr, a as u32, b, c);
        }
        if nr == 107 {
            return create(timers, program.timer_clocks(), a as u32, b, c);
        }
        let tag = (a as u32).checked_add(1).ok_or(EINVAL)?;
        let (index, timer) = timers[..POSIX]
            .iter_mut()
            .enumerate()
            .find(|(_, t)| t.tag == tag && !t.deleted)
            .ok_or(EINVAL)?;
        match nr {
            108 | 109 if timer.error != 0 => Err(timer.error),
            108 => store(b, &timer.remaining()).map(|()| 0),
            109 => Ok(i64::from(timer.overrun)),
            110 => set(index, timer, b as u32, c, d, program.notifications),
            111 => {
                let mut update = *timer;
                update.schedule = Deadline::DISARMED;
                // Invalidate the timer ID immediately. The Debian reference
                // still delivers a queued siginfo after deletion. Keep its
                // original value until consumed or explicitly discarded.
                update.publish(index)?;
                update.deleted = true;
                *timer = if update.arms.retained == 0 {
                    Timer::EMPTY
                } else {
                    update
                };
                Ok(0)
            }
            _ => Err(EINVAL),
        }
    })
    .unwrap_or_else(|rc| rc)
}
