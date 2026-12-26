/// Diagnostic timing of one boundary-policy run (#195): how long each phase
/// and each top-level check of `evaluate_boundary_policy_v1` took (monotonic
/// clock, and the process's user+system CPU time), how many checks each
/// passed or failed, and how many files this module read and glob entries it
/// walked meanwhile. It is a record only: no check, item or verdict depends
/// on it, it is `acceptance_eligible=false`, and with no recorder started
/// (anything but the host gate) every call is a no-op.
pub(crate) mod run_timing {
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    pub(crate) static FILES_READ: AtomicU64 = AtomicU64::new(0);
    pub(crate) static BYTES_READ: AtomicU64 = AtomicU64::new(0);
    pub(crate) static GLOB_CALLS: AtomicU64 = AtomicU64::new(0);
    pub(crate) static GLOB_ENTRIES: AtomicU64 = AtomicU64::new(0);

    struct Recorder {
        started: Instant,
        last: Instant,
        last_cpu_ms: f64,
        last_passed: usize,
        last_failed: usize,
        last_counters: [u64; 4],
        marks: Vec<Value>,
    }

    static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

    fn counters() -> [u64; 4] {
        [
            FILES_READ.load(Ordering::Relaxed),
            BYTES_READ.load(Ordering::Relaxed),
            GLOB_CALLS.load(Ordering::Relaxed),
            GLOB_ENTRIES.load(Ordering::Relaxed),
        ]
    }

    /// The process's user + system CPU time so far, in ms.
    pub(crate) fn cpu_ms() -> f64 {
        #[cfg(unix)]
        {
            // SAFETY: an all-zero rusage is valid; getrusage fills it.
            let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
            // SAFETY: the pointer is valid for the call.
            if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
                let ms = |t: libc::timeval| t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3;
                return ms(usage.ru_utime) + ms(usage.ru_stime);
            }
        }
        0.0
    }

    /// Starts a recorder for this run (the host gate).
    pub(crate) fn begin() {
        let now = Instant::now();
        *RECORDER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Recorder {
            started: now,
            last: now,
            last_cpu_ms: cpu_ms(),
            last_passed: 0,
            last_failed: 0,
            last_counters: counters(),
            marks: Vec::new(),
        });
    }

    /// Ends the segment since the previous mark as `name`, with the checks
    /// passed and failed so far (their differences are the segment's).
    pub(crate) fn mark(name: &str, passed: usize, failed: usize) {
        let mut guard = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
        let Some(recorder) = guard.as_mut() else {
            return;
        };
        let now = Instant::now();
        let cpu = cpu_ms();
        let current = counters();
        let delta = |i: usize| current[i].saturating_sub(recorder.last_counters[i]);
        recorder.marks.push(json!({
            "name": name,
            "start_ms": round(recorder.last.duration_since(recorder.started).as_secs_f64() * 1e3),
            "ms": round(now.duration_since(recorder.last).as_secs_f64() * 1e3),
            "cpu_ms": round(cpu - recorder.last_cpu_ms),
            "checks_passed": passed.saturating_sub(recorder.last_passed),
            "checks_failed": failed.saturating_sub(recorder.last_failed),
            "files_read": delta(0), "bytes_read": delta(1),
            "glob_calls": delta(2), "glob_entries": delta(3),
        }));
        recorder.last = now;
        recorder.last_cpu_ms = cpu;
        recorder.last_passed = passed;
        recorder.last_failed = failed;
        recorder.last_counters = current;
    }

    /// The record, ending the recorder (`None` when none was started).
    pub(crate) fn take() -> Option<Value> {
        let recorder = RECORDER.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        let total_ms = round(recorder.last.duration_since(recorder.started).as_secs_f64() * 1e3);
        let mut ranked: Vec<&Value> = recorder.marks.iter().collect();
        ranked.sort_by(|a, b| {
            b["ms"]
                .as_f64()
                .partial_cmp(&a["ms"].as_f64())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Some(json!({
            "schema": "kagiroi.boundary_policy.run_timing.v1",
            "role": "diagnostic_timing", "acceptance_eligible": false, "release_proof": false,
            "clock": "monotonic (std::time::Instant); cpu_ms is the process's user+system time (getrusage)",
            "counters_scope": "files_read/bytes_read: shared boundary-policy fs reads; glob_calls/glob_entries: shared boundary-policy glob walks",
            "total_ms": total_ms,
            "segments": recorder.marks.len(),
            "top_segments": ranked.iter().take(15).map(|m| json!({"name": m["name"], "ms": m["ms"], "cpu_ms": m["cpu_ms"]})).collect::<Vec<_>>(),
            "marks": recorder.marks,
        }))
    }

    fn round(ms: f64) -> f64 {
        (ms * 1000.0).round() / 1000.0
    }
}

/// `std::fs` with the reads counted for [`run_timing`] (a counter only; the
/// read is `std::fs`'s).
pub(super) mod fs {
    pub use std::fs::*;
    use std::sync::atomic::Ordering;

    pub fn read_to_string<P: AsRef<std::path::Path>>(path: P) -> std::io::Result<String> {
        let text = std::fs::read_to_string(path)?;
        super::run_timing::FILES_READ.fetch_add(1, Ordering::Relaxed);
        super::run_timing::BYTES_READ.fetch_add(text.len() as u64, Ordering::Relaxed);
        Ok(text)
    }

    pub fn read<P: AsRef<std::path::Path>>(path: P) -> std::io::Result<Vec<u8>> {
        let bytes = std::fs::read(path)?;
        super::run_timing::FILES_READ.fetch_add(1, Ordering::Relaxed);
        super::run_timing::BYTES_READ.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }
}

/// `glob::glob` with its calls and yielded entries counted for [`run_timing`]
/// (a counter only; the walk is `glob`'s).
pub(super) fn glob(
    pattern: &str,
) -> std::result::Result<impl Iterator<Item = glob::GlobResult>, glob::PatternError> {
    use std::sync::atomic::Ordering;
    run_timing::GLOB_CALLS.fetch_add(1, Ordering::Relaxed);
    Ok(glob::glob(pattern)?.inspect(|_| {
        run_timing::GLOB_ENTRIES.fetch_add(1, Ordering::Relaxed);
    }))
}
