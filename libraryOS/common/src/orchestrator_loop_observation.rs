//! Bounded heartbeat of OrchestratorOS's native D4 service loop (PID 1).
//!
//! The loop counts each pass and stage, brackets its TIMER0 wait with the
//! wait's own raw result, and keeps the first and latest stop notice (native
//! bootstrap stop, pre-create rejection, cleanup fail-closed, lifecycle halt)
//! with a bounded Debug text of the reason. A host reader takes bounded reads
//! of this record to tell a looping service from one that stopped returning.
//!
//! Nothing here issues, retries or changes a service step, a wait or a
//! scheduling decision, and no value is a progress, acceptance or release
//! verdict: counters say only how far the single writer got. The writer is the
//! loop itself (one thread); a reader accepts only an even, unchanged sequence.
extern crate alloc;

use core::sync::atomic::{AtomicU64, Ordering, fence};

pub const SYMBOL: &str = "KAGIROI_ORCHESTRATOR_LOOP_OBSERVATION_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KORLO001");
pub const VERSION: u64 = 1;
const COUNTER_WORDS: usize = 32;
pub const TEXT_BYTES: usize = 96;
const TEXT_WORDS: usize = TEXT_BYTES / 8;
pub const WORDS: usize = COUNTER_WORDS + 2 * TEXT_WORDS;
pub const BYTES: usize = WORDS * 8;
pub const ALIGN: usize = 64;

/// Word indexes of the counter block.
mod word {
    pub(super) const MAGIC: usize = 0;
    pub(super) const VERSION: usize = 1;
    /// Even when stable; odd while the single writer updates the record.
    pub(super) const SEQUENCE: usize = 2;
    /// Loop passes entered.
    pub(super) const PASSES: usize = 3;
    /// Last stage completed (`super::Stage` code) and the pass it ended in.
    pub(super) const STAGE: usize = 4;
    pub(super) const STAGE_PASS: usize = 5;
    pub(super) const LIFECYCLE: usize = 6;
    pub(super) const INPUT: usize = 7;
    pub(super) const CLEANUP_READY: usize = 8;
    pub(super) const CLEANUP_SKIPPED: usize = 9;
    pub(super) const BOOTSTRAP_DRIVE: usize = 10;
    pub(super) const BOOTSTRAP_SERVICE: usize = 11;
    pub(super) const WAIT_ENTER: usize = 12;
    pub(super) const WAIT_RETURN: usize = 13;
    pub(super) const WAIT_ERRORS: usize = 14;
    /// errno of the latest wait return (0 when it returned Ok).
    pub(super) const WAIT_LAST_ERRNO: usize = 15;
    /// errno | pass << 32 of the first wait that returned an errno.
    pub(super) const WAIT_FIRST_ERROR: usize = 16;
    /// Authority clock value the latest cleanup step used (read back from
    /// the loop's own clock state; this record reads no clock).
    pub(super) const CLEANUP_NOW_MS: usize = 17;
    pub(super) const STOP_NOTICES: usize = 18;
    pub(super) const FIRST_STOP_KIND: usize = 19;
    pub(super) const FIRST_STOP_PASS: usize = 20;
    pub(super) const FIRST_STOP_MS: usize = 21;
    pub(super) const LAST_STOP_KIND: usize = 22;
    pub(super) const LAST_STOP_PASS: usize = 23;
    pub(super) const LAST_STOP_MS: usize = 24;
    /// Bytes of each stop text actually written (first | last << 32).
    pub(super) const STOP_TEXT_LEN: usize = 25;
}
/// Byte offset of the even/odd sequence word for external paused readers.
pub const SEQUENCE_BYTE_OFFSET: usize = word::SEQUENCE * 8;

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    PassEntered = 1,
    Lifecycle = 2,
    Input = 3,
    Cleanup = 4,
    BootstrapDrive = 5,
    BootstrapService = 6,
    WaitEntered = 7,
    WaitReturned = 8,
}

impl Stage {
    pub const fn decode(code: u64) -> Option<Self> {
        Some(match code {
            1 => Self::PassEntered,
            2 => Self::Lifecycle,
            3 => Self::Input,
            4 => Self::Cleanup,
            5 => Self::BootstrapDrive,
            6 => Self::BootstrapService,
            7 => Self::WaitEntered,
            8 => Self::WaitReturned,
            _ => return None,
        })
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::PassEntered => "pass_entered",
            Self::Lifecycle => "lifecycle",
            Self::Input => "input",
            Self::Cleanup => "cleanup",
            Self::BootstrapDrive => "bootstrap_drive",
            Self::BootstrapService => "bootstrap_service",
            Self::WaitEntered => "wait_entered",
            Self::WaitReturned => "wait_returned",
        }
    }
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopKind {
    BootstrapDriveStopped = 1,
    BootstrapServiceStopped = 2,
    PrecreateRejected = 3,
    CleanupFailClosed = 4,
    LifecycleHalt = 5,
}

impl StopKind {
    pub const fn decode(code: u64) -> Option<Self> {
        Some(match code {
            1 => Self::BootstrapDriveStopped,
            2 => Self::BootstrapServiceStopped,
            3 => Self::PrecreateRejected,
            4 => Self::CleanupFailClosed,
            5 => Self::LifecycleHalt,
            _ => return None,
        })
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::BootstrapDriveStopped => "bootstrap_drive_stopped",
            Self::BootstrapServiceStopped => "bootstrap_service_stopped",
            Self::PrecreateRejected => "precreate_rejected",
            Self::CleanupFailClosed => "cleanup_fail_closed",
            Self::LifecycleHalt => "lifecycle_halt",
        }
    }
}

/// Fixed-size Debug text of a stop reason; longer text is cut at the bound.
struct TextV1 {
    bytes: [u8; TEXT_BYTES],
    len: usize,
}

impl core::fmt::Write for TextV1 {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let take = s.len().min(TEXT_BYTES - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; WORDS],
}
const _: () =
    assert!(core::mem::size_of::<Memory>() == BYTES && core::mem::align_of::<Memory>() == ALIGN);

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory {
    pub const fn new() -> Self {
        let mut words = [const { AtomicU64::new(0) }; WORDS];
        words[word::MAGIC] = AtomicU64::new(MAGIC);
        words[word::VERSION] = AtomicU64::new(VERSION);
        Self { words }
    }

    fn load(&self, index: usize) -> u64 {
        self.words[index].load(Ordering::Relaxed)
    }

    fn store(&self, index: usize, value: u64) {
        self.words[index].store(value, Ordering::Relaxed);
    }

    fn bump(&self, index: usize) -> u64 {
        let next = self.load(index).wrapping_add(1);
        self.store(index, next);
        next
    }

    fn update(&self, write: impl FnOnce(&Self)) {
        let sequence = self.load(word::SEQUENCE);
        self.words[word::SEQUENCE].store(sequence | 1, Ordering::Relaxed);
        fence(Ordering::Release);
        write(self);
        self.words[word::SEQUENCE].store((sequence | 1).wrapping_add(1), Ordering::Release);
    }

    fn stage_locked(&self, stage: Stage) {
        self.store(word::STAGE, stage as u64);
        self.store(word::STAGE_PASS, self.load(word::PASSES));
    }

    pub fn pass(&self) {
        self.update(|m| {
            m.bump(word::PASSES);
            m.stage_locked(Stage::PassEntered);
        });
    }

    pub fn stage(&self, stage: Stage) {
        let counter = match stage {
            Stage::Lifecycle => Some(word::LIFECYCLE),
            Stage::Input => Some(word::INPUT),
            Stage::BootstrapDrive => Some(word::BOOTSTRAP_DRIVE),
            Stage::BootstrapService => Some(word::BOOTSTRAP_SERVICE),
            Stage::PassEntered | Stage::Cleanup | Stage::WaitEntered | Stage::WaitReturned => None,
        };
        self.update(|m| {
            if let Some(counter) = counter {
                m.bump(counter);
            }
            m.stage_locked(stage);
        });
    }

    /// `now_ms` is the clock value the cleanup step was given.
    pub fn cleanup(&self, ready: bool, now_ms: u64) {
        self.update(|m| {
            m.store(word::CLEANUP_NOW_MS, now_ms);
            m.bump(if ready {
                word::CLEANUP_READY
            } else {
                word::CLEANUP_SKIPPED
            });
            m.stage_locked(Stage::Cleanup);
        });
    }

    pub fn wait_entered(&self) {
        self.update(|m| {
            m.bump(word::WAIT_ENTER);
            m.stage_locked(Stage::WaitEntered);
        });
    }

    /// `errno` is the wait's own decoded errno, 0 when it returned Ok.
    pub fn wait_returned(&self, errno: i32) {
        self.update(|m| {
            m.bump(word::WAIT_RETURN);
            m.store(word::WAIT_LAST_ERRNO, errno as u32 as u64);
            if errno != 0 {
                m.bump(word::WAIT_ERRORS);
                if m.load(word::WAIT_FIRST_ERROR) == 0 {
                    m.store(
                        word::WAIT_FIRST_ERROR,
                        u64::from(errno as u32) | (m.load(word::PASSES) << 32),
                    );
                }
            }
            m.stage_locked(Stage::WaitReturned);
        });
    }

    /// Records one stop notice. The first notice is kept; the latest replaces
    /// the previous latest. The reason is kept as bounded Debug text; its time
    /// is the latest cleanup step's clock value (no clock is read here).
    pub fn stop(&self, kind: StopKind, reason: &dyn core::fmt::Debug) {
        let mut text = TextV1 {
            bytes: [0; TEXT_BYTES],
            len: 0,
        };
        let _ = core::fmt::write(&mut text, format_args!("{reason:?}"));
        self.update(|m| {
            let notices = m.bump(word::STOP_NOTICES);
            let pass = m.load(word::PASSES);
            let now_ms = m.load(word::CLEANUP_NOW_MS);
            let first = notices == 1;
            if first {
                m.store(word::FIRST_STOP_KIND, kind as u64);
                m.store(word::FIRST_STOP_PASS, pass);
                m.store(word::FIRST_STOP_MS, now_ms);
                m.write_text(COUNTER_WORDS, &text.bytes);
            }
            m.store(word::LAST_STOP_KIND, kind as u64);
            m.store(word::LAST_STOP_PASS, pass);
            m.store(word::LAST_STOP_MS, now_ms);
            m.write_text(COUNTER_WORDS + TEXT_WORDS, &text.bytes);
            let lens = m.load(word::STOP_TEXT_LEN);
            let first_len = if first {
                text.len as u64
            } else {
                lens & 0xffff_ffff
            };
            m.store(word::STOP_TEXT_LEN, first_len | ((text.len as u64) << 32));
        });
    }

    fn write_text(&self, start: usize, bytes: &[u8; TEXT_BYTES]) {
        for (index, chunk) in bytes.chunks_exact(8).enumerate() {
            self.store(start + index, u64::from_le_bytes(chunk.try_into().unwrap()));
        }
    }

    pub fn snapshot(&self) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        for (index, chunk) in out.chunks_exact_mut(8).enumerate() {
            chunk.copy_from_slice(&self.words[index].load(Ordering::Acquire).to_le_bytes());
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopNoticeV1 {
    pub kind: Option<StopKind>,
    pub kind_code: u64,
    pub pass: u64,
    pub now_ms: u64,
    /// Bounded Debug text of the reason (lossy UTF-8, cut at `TEXT_BYTES`).
    pub reason: alloc::string::String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservationV1 {
    pub sequence: u64,
    pub passes: u64,
    pub stage: Option<Stage>,
    pub stage_code: u64,
    pub stage_pass: u64,
    pub lifecycle: u64,
    pub input: u64,
    pub cleanup_ready: u64,
    pub cleanup_skipped: u64,
    pub bootstrap_drive: u64,
    pub bootstrap_service: u64,
    pub wait_enter: u64,
    pub wait_return: u64,
    pub wait_errors: u64,
    pub wait_last_errno: u32,
    pub wait_first_error: Option<(u32, u64)>,
    pub cleanup_now_ms: u64,
    pub stop_notices: u64,
    pub first_stop: Option<StopNoticeV1>,
    pub last_stop: Option<StopNoticeV1>,
}

fn word_at(bytes: &[u8], index: usize) -> u64 {
    u64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap())
}

fn text_at(bytes: &[u8], start: usize, len: u64) -> alloc::string::String {
    let len = (len as usize).min(TEXT_BYTES);
    alloc::string::String::from_utf8_lossy(&bytes[start * 8..start * 8 + len]).into_owned()
}

/// Decodes one stable snapshot. A wrong size, magic or version, or an odd
/// (writing) sequence is an error: such bytes are kept raw by the reader.
pub fn decode(bytes: &[u8]) -> Result<ObservationV1, &'static str> {
    if bytes.len() != BYTES {
        return Err("ORCHESTRATOR_LOOP_SIZE");
    }
    let w = |index| word_at(bytes, index);
    if w(word::MAGIC) != MAGIC || w(word::VERSION) != VERSION {
        return Err("ORCHESTRATOR_LOOP_HEADER");
    }
    let sequence = w(word::SEQUENCE);
    if sequence & 1 != 0 {
        return Err("ORCHESTRATOR_LOOP_WRITING");
    }
    let lens = w(word::STOP_TEXT_LEN);
    let notice = |kind: usize, pass: usize, ms: usize, text: usize, len: u64| {
        let kind_code = w(kind);
        (kind_code != 0).then(|| StopNoticeV1 {
            kind: StopKind::decode(kind_code),
            kind_code,
            pass: w(pass),
            now_ms: w(ms),
            reason: text_at(bytes, text, len),
        })
    };
    let first_error = w(word::WAIT_FIRST_ERROR);
    Ok(ObservationV1 {
        sequence,
        passes: w(word::PASSES),
        stage: Stage::decode(w(word::STAGE)),
        stage_code: w(word::STAGE),
        stage_pass: w(word::STAGE_PASS),
        lifecycle: w(word::LIFECYCLE),
        input: w(word::INPUT),
        cleanup_ready: w(word::CLEANUP_READY),
        cleanup_skipped: w(word::CLEANUP_SKIPPED),
        bootstrap_drive: w(word::BOOTSTRAP_DRIVE),
        bootstrap_service: w(word::BOOTSTRAP_SERVICE),
        wait_enter: w(word::WAIT_ENTER),
        wait_return: w(word::WAIT_RETURN),
        wait_errors: w(word::WAIT_ERRORS),
        wait_last_errno: w(word::WAIT_LAST_ERRNO) as u32,
        wait_first_error: (first_error != 0).then(|| (first_error as u32, first_error >> 32)),
        cleanup_now_ms: w(word::CLEANUP_NOW_MS),
        stop_notices: w(word::STOP_NOTICES),
        first_stop: notice(
            word::FIRST_STOP_KIND,
            word::FIRST_STOP_PASS,
            word::FIRST_STOP_MS,
            COUNTER_WORDS,
            lens & 0xffff_ffff,
        ),
        last_stop: notice(
            word::LAST_STOP_KIND,
            word::LAST_STOP_PASS,
            word::LAST_STOP_MS,
            COUNTER_WORDS + TEXT_WORDS,
            lens >> 32,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    #[allow(dead_code)]
    enum Reason {
        TransportUnavailable,
        OutcomeUnknown { target_pid: u32, sequence: u64 },
    }

    #[test]
    fn a_pass_records_each_stage_wait_result_and_stops_in_order() {
        let m = Memory::new();
        m.pass();
        m.stage(Stage::Lifecycle);
        m.stage(Stage::Input);
        m.cleanup(true, 101);
        m.stage(Stage::BootstrapDrive);
        m.stop(
            StopKind::BootstrapDriveStopped,
            &Reason::TransportUnavailable,
        );
        m.stage(Stage::BootstrapService);
        m.wait_entered();
        m.wait_returned(0);
        m.pass();
        m.cleanup(false, 111);
        m.stop(
            StopKind::CleanupFailClosed,
            &Reason::OutcomeUnknown {
                target_pid: 3,
                sequence: 9,
            },
        );
        m.wait_entered();
        m.wait_returned(16);
        let got = decode(&m.snapshot()).unwrap();
        assert_eq!(got.sequence % 2, 0);
        assert_eq!((got.passes, got.cleanup_now_ms), (2, 111));
        assert_eq!((got.stage, got.stage_pass), (Some(Stage::WaitReturned), 2));
        assert_eq!((got.lifecycle, got.input), (1, 1));
        assert_eq!((got.cleanup_ready, got.cleanup_skipped), (1, 1));
        assert_eq!((got.bootstrap_drive, got.bootstrap_service), (1, 1));
        assert_eq!(
            (got.wait_enter, got.wait_return, got.wait_errors),
            (2, 2, 1)
        );
        assert_eq!(
            (got.wait_last_errno, got.wait_first_error),
            (16, Some((16, 2)))
        );
        assert_eq!(got.stop_notices, 2);
        let first = got.first_stop.unwrap();
        assert_eq!(
            (first.kind, first.pass, first.now_ms, first.reason.as_str()),
            (
                Some(StopKind::BootstrapDriveStopped),
                1,
                101,
                "TransportUnavailable"
            )
        );
        let last = got.last_stop.unwrap();
        assert_eq!(
            (last.kind, last.pass, last.reason.as_str()),
            (
                Some(StopKind::CleanupFailClosed),
                2,
                "OutcomeUnknown { target_pid: 3, sequence: 9 }"
            )
        );
    }
}
