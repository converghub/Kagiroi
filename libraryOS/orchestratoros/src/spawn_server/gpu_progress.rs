//! Observation callbacks only. No effects are retried or admitted by progress.
use abi::gpu_progress::{self as wire, ProgressV1};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use spin::Mutex;
static SAMPLE: AtomicU64 = AtomicU64::new(0);
static LOSS: AtomicU32 = AtomicU32::new(0);
const PENDING_CAPACITY: usize = 2;
struct Pending {
    values: [Option<ProgressV1>; PENDING_CAPACITY],
    head: usize,
    len: usize,
    in_flight: bool,
    highwater: u64,
}
impl Pending {
    const fn new() -> Self {
        Self {
            values: [None; PENDING_CAPACITY],
            head: 0,
            len: 0,
            in_flight: false,
            highwater: 0,
        }
    }
    fn enqueue(&mut self, value: ProgressV1, loss: &AtomicU32) {
        if value.sample_seq <= self.highwater {
            count_loss(loss);
            return;
        }
        self.highwater = value.sample_seq;
        // The in-flight front is unknown until its callback returns. Only the
        // unattempted/known-unpublished tail can be replaced. Keep first failure.
        let replaceable = if self.in_flight {
            self.len > 1
        } else {
            self.len != 0
        };
        if replaceable {
            let tail = (self.head + self.len - 1) % PENDING_CAPACITY;
            if self.values[tail].as_ref().is_some_and(is_failure) {
                count_loss(loss);
                return;
            }
            self.values[tail] = Some(value);
            count_loss(loss);
            return;
        }
        if self.len == PENDING_CAPACITY {
            count_loss(loss);
            return;
        }
        let tail = (self.head + self.len) % PENDING_CAPACITY;
        self.values[tail] = Some(value);
        self.len += 1;
    }
    fn front(&self) -> Option<&ProgressV1> {
        if self.len == 0 {
            None
        } else {
            self.values[self.head].as_ref()
        }
    }
    fn pop_front(&mut self) {
        assert!(self.len != 0);
        self.values[self.head] = None;
        self.head = (self.head + 1) % PENDING_CAPACITY;
        self.len -= 1;
    }
    fn coalesce_after_known_unpublished(&mut self, loss: &AtomicU32) {
        if self.len != 2 {
            return;
        }
        if self.front().is_some_and(is_failure) {
            let tail = (self.head + self.len - 1) % PENDING_CAPACITY;
            self.values[tail] = None;
            self.len -= 1;
        } else {
            self.pop_front();
        }
        count_loss(loss);
    }
}
fn is_failure(value: &ProgressV1) -> bool {
    value.transition == wire::RETURNED && value.status < 0 || value.stage == wire::PARENT_RETIRED
}
static PENDING: Mutex<Pending> = Mutex::new(Pending::new());

fn count_loss(loss: &AtomicU32) {
    let _ = loss.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        Some(n.saturating_add(1))
    });
}

// The front stays in the FIFO while the callback runs, reserving its slot.
// Neither the queue lock nor an owner lock crosses a native publication effect.
struct PublicationAttempt<'a> {
    pending: &'a Mutex<Pending>,
    loss: &'a AtomicU32,
    value: ProgressV1,
    active: bool,
}
impl<'a> PublicationAttempt<'a> {
    fn claim(pending: &'a Mutex<Pending>, loss: &'a AtomicU32) -> Option<Self> {
        let mut queue = pending.lock();
        if queue.in_flight {
            return None;
        }
        let mut value = *queue.front()?;
        // Loss can occur after enqueue (overflow or an earlier unknown attempt).
        value.loss = loss.load(Ordering::Relaxed);
        queue.in_flight = true;
        Some(Self {
            pending,
            loss,
            value,
            active: true,
        })
    }
    fn finish(mut self, outcome: Publication) {
        self.resolve(outcome);
    }
    fn resolve(&mut self, outcome: Publication) {
        if !self.active {
            return;
        }
        let mut queue = self.pending.lock();
        assert!(
            queue.in_flight
                && queue
                    .front()
                    .is_some_and(|p| p.sample_seq == self.value.sample_seq)
        );
        if !matches!(outcome, Publication::KnownUnpublished(_)) {
            queue.pop_front();
            if outcome == Publication::PublicationUnknown {
                count_loss(self.loss);
            }
        } else {
            queue.coalesce_after_known_unpublished(self.loss);
        }
        queue.in_flight = false;
        self.active = false;
    }
}
impl Drop for PublicationAttempt<'_> {
    fn drop(&mut self) {
        // An unwound/unobserved attempt may have published; never replay it.
        self.resolve(Publication::PublicationUnknown);
    }
}

fn flush_with(pending: &Mutex<Pending>, loss: &AtomicU32, publish: &mut Publisher<'_>) {
    if let Some(attempt) = PublicationAttempt::claim(pending, loss) {
        let outcome = publish(&attempt.value);
        attempt.finish(outcome);
    }
}
pub(super) fn flush_pending(publish: &mut Publisher<'_>) {
    flush_with(&PENDING, &LOSS, publish);
}
/// Read-only: the next `flush_pending` would claim a front value. Each pass
/// publishes at most one, so the loop re-runs while this holds.
pub(super) fn publication_pending() -> bool {
    let queue = PENDING.lock();
    !queue.in_flight && queue.front().is_some()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unpublished {
    Capacity,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notification {
    NotRequested,
    Sent,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Publication {
    KnownUnpublished(Unpublished),
    Published(Notification),
    PublicationUnknown,
}
pub(super) type Publisher<'a> = dyn FnMut(&ProgressV1) -> Publication + 'a;
#[derive(Clone, Copy)]
pub(super) struct Identity {
    pub pid: u32,
    pub trace: u64,
    pub seq: u64,
    pub image: [u8; 32],
}
#[derive(Clone, Copy)]
pub(super) struct Point {
    pub stage: u32,
    pub transition: u32,
    pub ordinal: u32,
    pub completed: u32,
    pub status: isize,
}
pub(super) type Observer<'a> = dyn FnMut(Point) + 'a;
impl Point {
    pub fn enter(stage: u32, ordinal: u32) -> Self {
        Self {
            stage,
            transition: wire::ENTER,
            ordinal,
            completed: ordinal,
            status: 0,
        }
    }
    pub fn returned(stage: u32, ordinal: u32, status: isize) -> Self {
        Self {
            stage,
            transition: wire::RETURNED,
            ordinal,
            completed: ordinal + u32::from(status >= 0),
            status,
        }
    }
}
pub(super) fn sampled(ordinal: u32, count: usize) -> bool {
    ordinal == 0 || (ordinal + 1) % 256 == 0 || ordinal as usize + 1 == count
}
pub(super) fn emit(id: Identity, point: Point, publish: &mut Publisher<'_>) {
    if let Some(value) = progress_with(&SAMPLE, &LOSS, super::authority_now_ms(), id, point) {
        PENDING.lock().enqueue(value, &LOSS);
    }
    flush_pending(publish);
}

/// Called once from the actual known terminal. The ordinary owned publisher
/// flushes it; no resource owner lock crosses a transport effect.
pub(super) fn queue_parent_retired(data: libos_common::virtio::gpu_probe::ExecutionDataV3) {
    let id = Identity {
        pid: data.pid,
        trace: data.spawn_trace,
        seq: data.spawn_seq,
        image: data.image_digest,
    };
    if let Some(value) = progress_with(
        &SAMPLE,
        &LOSS,
        super::authority_now_ms(),
        id,
        Point::returned(wire::PARENT_RETIRED, 9, 0),
    ) {
        PENDING.lock().enqueue(value, &LOSS);
    }
}
fn progress_with(
    sample: &AtomicU64,
    loss: &AtomicU32,
    now: u64,
    id: Identity,
    point: Point,
) -> Option<ProgressV1> {
    let Ok(old) = sample.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
    else {
        count_loss(loss);
        return None;
    };
    let p = ProgressV1 {
        pid: id.pid,
        trace: id.trace,
        request_seq: id.seq,
        image: id.image,
        stage: point.stage,
        transition: point.transition,
        ordinal: point.ordinal,
        completed: point.completed,
        status: point.status as i64,
        monotonic_ms: now,
        sample_seq: old + 1,
        loss: loss.load(Ordering::Relaxed),
    };
    if !p.canonical() {
        count_loss(loss);
        None
    } else {
        Some(p)
    }
}
pub(super) fn libos_status(result: &libos_common::Result<()>) -> isize {
    use libos_common::Error;
    match result {
        Ok(()) => 0,
        Err(Error::InvalidArgument) => -abi::errno::EINVAL,
        Err(Error::PermissionDenied) => -abi::errno::EPERM,
        Err(Error::NotFound) => -abi::errno::ENOENT,
        Err(Error::WouldBlock) => -abi::errno::EAGAIN,
        Err(Error::IOError) => -abi::errno::EIO,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn value(seq: u64, loss: &AtomicU32) -> ProgressV1 {
        progress_with(
            &AtomicU64::new(seq - 1),
            loss,
            seq,
            Identity {
                pid: 0,
                trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
                seq: 9,
                image: [7; 32],
            },
            Point::enter(wire::HANDLER, 0),
        )
        .unwrap()
    }
    #[test]
    fn actual_retirement_terminal_survives_coalescing_and_unknown_is_not_replayed() {
        let loss = AtomicU32::new(0);
        let pending = Mutex::new(Pending::new());
        let mut terminal = value(1, &loss);
        terminal.pid = 0x1007;
        terminal.stage = wire::PARENT_RETIRED;
        terminal.transition = wire::RETURNED;
        terminal.ordinal = 9;
        terminal.completed = 10;
        pending.lock().enqueue(terminal, &loss);
        pending.lock().enqueue(value(2, &loss), &loss);
        assert_eq!(pending.lock().front().unwrap().stage, wire::PARENT_RETIRED);
        let attempt = PublicationAttempt::claim(&pending, &loss).unwrap();
        attempt.finish(Publication::KnownUnpublished(Unpublished::Capacity));
        assert_eq!(pending.lock().front().unwrap().stage, wire::PARENT_RETIRED);
        let attempt = PublicationAttempt::claim(&pending, &loss).unwrap();
        attempt.finish(Publication::PublicationUnknown);
        assert!(PublicationAttempt::claim(&pending, &loss).is_none());
        assert!(loss.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn known_unpublished_coalesces_to_latest_without_lock_across_publish() {
        let pending = Mutex::new(Pending::new());
        let loss = AtomicU32::new(0);
        pending.lock().enqueue(value(1, &loss), &loss);
        flush_with(&pending, &loss, &mut |_| {
            Publication::KnownUnpublished(Unpublished::Capacity)
        });
        for seq in 2..=3 {
            pending.lock().enqueue(value(seq, &loss), &loss);
        }
        assert_eq!(pending.lock().len, 1);
        assert_eq!(loss.load(Ordering::Relaxed), 2);
        flush_with(&pending, &loss, &mut |p| {
            assert!(pending.try_lock().is_some());
            assert!(PublicationAttempt::claim(&pending, &loss).is_none());
            assert_eq!(p.sample_seq, 3);
            assert_eq!(p.monotonic_ms, 3);
            assert_eq!(p.loss, 2);
            Publication::Published(Notification::Failed)
        });
        flush_with(&pending, &loss, &mut |_| panic!("published replay"));
        assert_eq!(loss.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn unknown_or_unobserved_attempt_is_consumed_once_and_gap_loss_reaches_next_point() {
        let pending = Mutex::new(Pending::new());
        let loss = AtomicU32::new(0);
        pending.lock().enqueue(value(1, &loss), &loss);
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 1);
            Publication::PublicationUnknown
        });
        pending.lock().enqueue(value(2, &loss), &loss);
        drop(PublicationAttempt::claim(&pending, &loss).unwrap());
        pending.lock().enqueue(value(3, &loss), &loss);
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 3);
            assert_eq!(p.loss, 2);
            Publication::Published(Notification::NotRequested)
        });
        flush_with(&pending, &loss, &mut |_| panic!("unknown replay"));
    }
    fn failed(seq: u64, loss: &AtomicU32) -> ProgressV1 {
        let mut p = value(seq, loss);
        p.transition = wire::RETURNED;
        p.status = -abi::errno::EIO as i64;
        p
    }
    #[test]
    fn in_flight_front_is_immutable_and_first_failure_survives_new_snapshots() {
        let pending = Mutex::new(Pending::new());
        let loss = AtomicU32::new(0);
        pending.lock().enqueue(value(1, &loss), &loss);
        let attempt = PublicationAttempt::claim(&pending, &loss).unwrap();
        for seq in 2..=4 {
            pending.lock().enqueue(value(seq, &loss), &loss);
        }
        assert_eq!(pending.lock().len, 2);
        assert_eq!(pending.lock().front().unwrap().sample_seq, 1);
        attempt.finish(Publication::KnownUnpublished(Unpublished::Capacity));
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 4);
            assert_eq!(p.loss, 3);
            Publication::Published(Notification::Sent)
        });
        pending.lock().enqueue(failed(5, &loss), &loss);
        pending.lock().enqueue(value(6, &loss), &loss);
        pending.lock().enqueue(failed(7, &loss), &loss);
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 5);
            assert_eq!(p.status, -abi::errno::EIO as i64);
            assert_eq!(p.loss, 5);
            Publication::PublicationUnknown
        });
        pending.lock().enqueue(value(8, &loss), &loss);
        pending.lock().enqueue(value(1, &loss), &loss); // stale source cannot replace it
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 8);
            assert_eq!(p.loss, 7);
            Publication::Published(Notification::Sent)
        });
        assert_eq!(pending.lock().len, 0);
    }
    #[test]
    fn known_unpublished_failed_front_keeps_first_failure_and_drops_unattempted_tail() {
        let pending = Mutex::new(Pending::new());
        let loss = AtomicU32::new(0);
        pending.lock().enqueue(failed(1, &loss), &loss);
        let attempt = PublicationAttempt::claim(&pending, &loss).unwrap();
        pending.lock().enqueue(value(2, &loss), &loss);
        attempt.finish(Publication::KnownUnpublished(Unpublished::Unavailable));
        assert_eq!(pending.lock().len, 1);
        flush_with(&pending, &loss, &mut |p| {
            assert_eq!(p.sample_seq, 1);
            assert_eq!(p.loss, 1);
            assert!(is_failure(p));
            Publication::Published(Notification::NotRequested)
        });
        flush_with(&pending, &loss, &mut |_| panic!("failed published replay"));
    }
    #[test]
    fn exhausted_or_noncanonical_source_never_creates_a_publishable_point() {
        let loss = AtomicU32::new(0);
        let id = Identity {
            pid: 0,
            trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            seq: 9,
            image: [7; 32],
        };
        assert!(
            progress_with(
                &AtomicU64::new(u64::MAX),
                &loss,
                1,
                id,
                Point::enter(wire::HANDLER, 0)
            )
            .is_none()
        );
        let mut invalid = Point::enter(wire::HANDLER, 0);
        invalid.status = -abi::errno::EIO;
        assert!(progress_with(&AtomicU64::new(0), &loss, 1, id, invalid).is_none());
        assert_eq!(loss.load(Ordering::Relaxed), 2);
    }
}
