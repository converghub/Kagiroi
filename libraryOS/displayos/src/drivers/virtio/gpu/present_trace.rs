//! CPU scanout timing for an explicitly armed terminal diagnostic. A successful
//! function return can mean deferred damage. It never establishes physical vsync.
use crate::ui::runtime::rdtsc;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

static ENABLED: AtomicBool = AtomicBool::new(false);
static WAIT: Mutex<Option<[u64; 2]>> = Mutex::new(None);
static LAST: Mutex<Option<Sample>> = Mutex::new(None);

pub(crate) fn enable(active: bool) {
    ENABLED.store(false, Ordering::Release);
    *WAIT.lock() = None;
    *LAST.lock() = None;
    ENABLED.store(active, Ordering::Release);
}

// The GPU runtime lock serializes the transfer, its synchronous response
// and the following flush. Take the response before a sync flush can replace it.
pub(super) fn completed(start: u64) {
    if ENABLED.load(Ordering::Relaxed) {
        *WAIT.lock() = Some([start, rdtsc()]);
    }
}

pub(super) struct Transfer {
    ticks: [u64; 6],
    digest: Option<DigestTiming>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DigestTiming {
    pub start: u64,
    pub end: u64,
    pub bytes: u32,
}

impl Transfer {
    pub(super) fn start() -> Option<Self> {
        if !ENABLED.load(Ordering::Relaxed) {
            return None;
        }
        *WAIT.lock() = None;
        let mut ticks = [0; 6];
        ticks[0] = rdtsc();
        Some(Self {
            ticks,
            digest: None,
        })
    }

    pub(super) fn staged(&mut self) {
        self.ticks[1] = rdtsc();
    }

    pub(super) fn transferred(&mut self) {
        self.ticks[4] = rdtsc();
        if let Some(wait) = WAIT.lock().take() {
            self.ticks[2..4].copy_from_slice(&wait);
        }
    }

    pub(super) fn hashed(&mut self, start: u64, bytes: u64) {
        if let Ok(bytes) = u32::try_from(bytes) {
            self.digest = Some(DigestTiming {
                start,
                end: rdtsc(),
                bytes,
            });
        }
    }

    pub(super) fn finish(mut self, path: Path) {
        self.ticks[5] = rdtsc();
        publish(path, self.ticks, self.digest);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Path {
    Async,
    Sync,
    FlushBusy,
    Coalesced,
}

pub(super) fn coalesced() {
    if ENABLED.load(Ordering::Relaxed) {
        publish(Path::Coalesced, [rdtsc(); 6], None);
    }
}

struct Sample {
    previous_end: Option<u64>,
    path: Path,
    ticks: [u64; 6],
    digest: Option<DigestTiming>,
}

fn publish(path: Path, ticks: [u64; 6], digest: Option<DigestTiming>) {
    let mut last = LAST.lock();
    let previous_end = last.as_ref().map(|s| s.ticks[5]);
    *last = Some(Sample {
        previous_end,
        path,
        ticks,
        digest,
    });
}

pub(crate) fn take(composed: u64, end: u64) -> Option<(Path, [u64; 6], Option<DigestTiming>)> {
    // A cursor-only callback, stale job, multiple jobs in one callback or
    // missing synchronous completion must not inherit another job's duration.
    let sample = LAST.lock().take()?;
    (sample.previous_end.is_none_or(|t| t < composed)
        && sample.ticks[0] >= composed
        && sample.ticks[5] <= end
        && sample.ticks.is_sorted()
        && sample.ticks[2] != 0
        && sample.digest.is_none_or(|d| {
            matches!(sample.path, Path::Async | Path::FlushBusy)
                && d.bytes > 0
                && d.bytes.is_multiple_of(4)
                && sample.ticks[4] <= d.start
                && d.start <= d.end
                && d.end <= sample.ticks[5]
        }))
    .then_some((sample.path, sample.ticks, sample.digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish(path: Path, ticks: [u64; 6]) {
        super::publish(path, ticks, None);
    }

    #[test]
    fn only_one_ordered_transfer_inside_the_exact_callback_can_be_attributed() {
        enable(true);
        let sample = [21, 22, 25, 37, 38, 39];
        publish(Path::Async, sample);
        assert_eq!(take(20, 40), Some((Path::Async, sample, None)));
        assert!(take(20, 40).is_none());
        for span in [(22, 40), (20, 38), (40, 50)] {
            publish(Path::Sync, sample);
            assert!(take(span.0, span.1).is_none());
        }
        publish(Path::Async, [21, 22, 0, 0, 38, 39]);
        assert!(take(20, 40).is_none());
        publish(Path::Async, [21, 22, 25, 39, 38, 40]);
        assert!(take(20, 40).is_none());
        publish(Path::Async, sample);
        publish(Path::Coalesced, [40; 6]);
        assert!(take(20, 40).is_none());
        publish(Path::Coalesced, [42; 6]);
        assert_eq!(take(41, 47), Some((Path::Coalesced, [42; 6], None)));
        let d = DigestTiming {
            start: 38,
            end: 39,
            bytes: 256,
        };
        super::publish(Path::Async, sample, Some(d));
        assert_eq!(take(20, 40), Some((Path::Async, sample, Some(d))));
        for bad in [
            DigestTiming { start: 37, ..d },
            DigestTiming { end: 40, ..d },
            DigestTiming { bytes: 5, ..d },
        ] {
            super::publish(Path::Async, sample, Some(bad));
            assert!(take(20, 40).is_none());
        }
        enable(false);
        assert!(Transfer::start().is_none());
    }
}
