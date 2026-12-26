//! Structured virtio-input path state for paused-guest diagnosis.
//!
//! DisplayOS publishes this record from its existing input pump. Values are
//! copied from the ordinary driver path: the ISR value is the one the driver
//! already read (read-to-clear) for its own decision; no diagnostic ISR read
//! exists. Ring indices are read from guest ring memory and the device status
//! from the config window, both of which have no device side effect. Every
//! "last" value carries its own count, so "not read" and "read as zero" differ.
use core::sync::atomic::{AtomicU64, Ordering, fence};

pub const SYMBOL: &str = "KAGIROI_VINPUT_DIAGNOSTIC_V1";
pub const MAGIC: [u8; 8] = *b"KGVIN001";
pub const VERSION: u16 = 1;
pub const LINES: usize = 3;
pub const DEVICES: usize = 2;
pub const BYTES: usize = 512;
pub const ALIGN: usize = 64;
const LINE_AT: usize = 8;
const LINE_WORDS: usize = 8;
const DEVICE_AT: usize = LINE_AT + LINES * LINE_WORDS;
const DEVICE_WORDS: usize = 12;
const USED_WORDS: usize = DEVICE_AT + DEVICES * DEVICE_WORDS;
const _: () = assert!(USED_WORDS * 8 <= BYTES);

/// Line state bits.
pub const LINE_BOUND: u32 = 1;
pub const LINE_DEFERRED_REARM: u32 = 2;
pub const LINE_INVALIDATED: u32 = 4;
pub const LINE_RETIRED: u32 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Line {
    /// drain returned a delivered batch (`Ok(true)`).
    pub drains_delivered: u64,
    /// drain returned no delivery without an effect-free refusal.
    pub drains_idle: u64,
    /// Effect-free Kernel refusals this owner survived.
    pub busy_refusals: u64,
    pub rearm_ok: u64,
    /// REARM refused before any effect and deferred to the next pump.
    pub rearm_deferred: u64,
    /// Deferred REARM completed after the masked receipt was re-observed.
    pub resume_ok: u64,
    pub state: u32,
    /// 0 none, otherwise a driver failure site code (see DisplayOS).
    pub last_failure: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// 0 unbound, otherwise bound line slot + 1.
    pub line: u32,
    pub lifecycle: u32,
    /// Ordinary ISR reads by the driver (each read clears the device ISR).
    pub isr_reads: u64,
    /// Valid only when `isr_reads != 0`.
    pub last_isr: u32,
    /// Ordinary ISR reads whose queue bit (bit0) was set.
    pub isr_queue_bit: u64,
    pub validated_batches: u64,
    pub raw_events: u64,
    /// Driver consumption position.
    pub last_used_idx: u32,
    /// Ring memory samples; `ring_samples == 0` means unobserved.
    pub ring_samples: u64,
    pub used_idx_sampled: u32,
    pub avail_idx_sampled: u32,
    pub queue_size: u32,
    /// Config-window status; `status_samples == 0` means unobserved.
    pub status_samples: u64,
    pub device_status: u32,
    pub last_raw_ms: u64,
    pub disabled_reason: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub pump_calls: u64,
    /// Pump returned before any line was drained because input was not ready.
    pub pump_not_ready: u64,
    pub last_pump_ms: u64,
    pub lines: [Line; LINES],
    pub devices: [Device; DEVICES],
}

impl Line {
    pub const ZERO: Self = Self {
        drains_delivered: 0,
        drains_idle: 0,
        busy_refusals: 0,
        rearm_ok: 0,
        rearm_deferred: 0,
        resume_ok: 0,
        state: 0,
        last_failure: 0,
    };
}
impl Device {
    pub const ZERO: Self = Self {
        line: 0,
        lifecycle: 0,
        isr_reads: 0,
        last_isr: 0,
        isr_queue_bit: 0,
        validated_batches: 0,
        raw_events: 0,
        last_used_idx: 0,
        ring_samples: 0,
        used_idx_sampled: 0,
        avail_idx_sampled: 0,
        queue_size: 0,
        status_samples: 0,
        device_status: 0,
        last_raw_ms: 0,
        disabled_reason: 0,
    };
}
impl Snapshot {
    pub const ZERO: Self = Self {
        pump_calls: 0,
        pump_not_ready: 0,
        last_pump_ms: 0,
        lines: [Line::ZERO; LINES],
        devices: [Device::ZERO; DEVICES],
    };
}

/// Driver failure site codes recorded in `Line::last_failure`.
pub const FAILURE_DRAIN: u32 = 1;
pub const FAILURE_REARM: u32 = 2;
pub const FAILURE_DEFERRED_REARM: u32 = 3;
pub const FAILURE_RETIRED_LINE: u32 = 4;

/// Ring indices are sampled every this many pump calls, the device status
/// every `STATUS_EVERY` calls.
pub const RING_EVERY: u64 = 64;
const STATUS_EVERY: u64 = 512;

/// Which device memory a pump may sample: `(ring, status)`.
///
/// `running` must be the device lifecycle read under the same RUNTIME guard
/// that the sample is taken under. Stop marks the device non-running under
/// that guard before any reset, DMA unregister or parent unmap, so a running
/// device's ring and config window stay owned for the whole sample. A device
/// that is not running is never read again; its last values stay published.
pub const fn sample_plan(pump_calls: u64, running: bool) -> (bool, bool) {
    (
        running && pump_calls % RING_EVERY == 1,
        running && pump_calls % STATUS_EVERY == 1,
    )
}

/// Device disable reason codes recorded in `Device::disabled_reason`.
pub fn disabled_reason_code(reason: &str) -> u32 {
    match reason {
        "" => 0,
        "graphics_irq_retired_before_device_off" => 1,
        "bound_irq_rearm_unknown" => 2,
        "bound_irq_delivery_unknown" => 3,
        "bound_irq_device_configuration_changed" => 4,
        "avail_ownership_empty" => 5,
        "notify_indeterminate" => 6,
        "used_idx_jump" => 7,
        "invalid_used_receipt" => 8,
        _ => 255,
    }
}

#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; BYTES / 8],
}
const _: () =
    assert!(core::mem::size_of::<Memory>() == BYTES && core::mem::align_of::<Memory>() == ALIGN);

impl Memory {
    pub const fn new() -> Self {
        Self {
            words: [const { AtomicU64::new(0) }; BYTES / 8],
        }
    }
    /// Single pump writer. A concurrent writer drops this publication.
    pub fn publish(&self, value: &Snapshot) -> bool {
        let old = self.words[0].load(Ordering::Acquire);
        let Some(next) = old.checked_add(2).filter(|_| old & 1 == 0) else {
            return false;
        };
        if self.words[0]
            .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        for (word, v) in self.words[1..].iter().zip(encode_words(value)[1..].iter()) {
            word.store(*v, Ordering::Relaxed);
        }
        self.words[0].store(next, Ordering::Release);
        true
    }
    pub fn snapshot_into(&self, out: &mut [u8]) -> bool {
        if out.len() != BYTES {
            return false;
        }
        let revision = self.words[0].load(Ordering::Acquire);
        if revision & 1 != 0 {
            return false;
        }
        for (dst, w) in out.chunks_exact_mut(8).zip(self.words.iter()) {
            dst.copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes());
        }
        fence(Ordering::Acquire);
        self.words[0].load(Ordering::Acquire) == revision
    }
}
impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

fn split(v: u64) -> (u32, u32) {
    (v as u32, (v >> 32) as u32)
}
fn join(lo: u32, hi: u32) -> u64 {
    u64::from(lo) | (u64::from(hi) << 32)
}

fn encode_words(v: &Snapshot) -> [u64; BYTES / 8] {
    let mut w = [0u64; BYTES / 8];
    w[1] = u64::from_le_bytes(MAGIC);
    w[2] = u64::from(VERSION) | ((BYTES as u64) << 16);
    w[3] = v.pump_calls;
    w[4] = v.pump_not_ready;
    w[5] = v.last_pump_ms;
    for (i, l) in v.lines.iter().enumerate() {
        let at = LINE_AT + i * LINE_WORDS;
        w[at] = l.drains_delivered;
        w[at + 1] = l.drains_idle;
        w[at + 2] = l.busy_refusals;
        w[at + 3] = l.rearm_ok;
        w[at + 4] = l.rearm_deferred;
        w[at + 5] = l.resume_ok;
        w[at + 6] = join(l.state, l.last_failure);
    }
    for (i, d) in v.devices.iter().enumerate() {
        let at = DEVICE_AT + i * DEVICE_WORDS;
        w[at] = join(d.line, d.lifecycle);
        w[at + 1] = d.isr_reads;
        w[at + 2] = u64::from(d.last_isr);
        w[at + 3] = d.isr_queue_bit;
        w[at + 4] = d.validated_batches;
        w[at + 5] = d.raw_events;
        w[at + 6] = join(d.last_used_idx, d.queue_size);
        w[at + 7] = d.ring_samples;
        w[at + 8] = join(d.used_idx_sampled, d.avail_idx_sampled);
        w[at + 9] = d.status_samples;
        w[at + 10] = join(d.device_status, d.disabled_reason);
        w[at + 11] = d.last_raw_ms;
    }
    w
}

/// Structural decode of a paused copy. Never-published and torn copies are
/// errors; counters are returned as recorded.
pub fn decode(b: &[u8]) -> Result<(u64, Snapshot), &'static str> {
    if b.len() != BYTES {
        return Err("VINPUT_DIAG_LENGTH");
    }
    let word = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
    let revision = word(0);
    if revision == 0 {
        return Err("VINPUT_DIAG_NEVER_PUBLISHED");
    }
    if revision & 1 != 0 {
        return Err("VINPUT_DIAG_WRITING");
    }
    if word(1) != u64::from_le_bytes(MAGIC)
        || word(2) != u64::from(VERSION) | ((BYTES as u64) << 16)
        || (USED_WORDS..BYTES / 8).any(|i| word(i) != 0)
        || (0..LINES).any(|i| word(LINE_AT + i * LINE_WORDS + 7) != 0)
        || (6..8).any(|i| word(i) != 0)
    {
        return Err("VINPUT_DIAG_HEADER");
    }
    let mut v = Snapshot {
        pump_calls: word(3),
        pump_not_ready: word(4),
        last_pump_ms: word(5),
        ..Snapshot::default()
    };
    for (i, l) in v.lines.iter_mut().enumerate() {
        let at = LINE_AT + i * LINE_WORDS;
        let (state, last_failure) = split(word(at + 6));
        *l = Line {
            drains_delivered: word(at),
            drains_idle: word(at + 1),
            busy_refusals: word(at + 2),
            rearm_ok: word(at + 3),
            rearm_deferred: word(at + 4),
            resume_ok: word(at + 5),
            state,
            last_failure,
        };
    }
    for (i, d) in v.devices.iter_mut().enumerate() {
        let at = DEVICE_AT + i * DEVICE_WORDS;
        let (line, lifecycle) = split(word(at));
        let (last_used_idx, queue_size) = split(word(at + 6));
        let (used_idx_sampled, avail_idx_sampled) = split(word(at + 8));
        let (device_status, disabled_reason) = split(word(at + 10));
        let last_isr = word(at + 2);
        if last_isr > u64::from(u8::MAX) {
            return Err("VINPUT_DIAG_ISR");
        }
        *d = Device {
            line,
            lifecycle,
            isr_reads: word(at + 1),
            last_isr: last_isr as u32,
            isr_queue_bit: word(at + 3),
            validated_batches: word(at + 4),
            raw_events: word(at + 5),
            last_used_idx,
            ring_samples: word(at + 7),
            used_idx_sampled,
            avail_idx_sampled,
            queue_size,
            status_samples: word(at + 9),
            device_status,
            last_raw_ms: word(at + 11),
            disabled_reason,
        };
        if d.isr_queue_bit > d.isr_reads || (d.isr_reads == 0 && d.last_isr != 0) {
            return Err("VINPUT_DIAG_ISR");
        }
    }
    Ok((revision, v))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn device_memory_is_sampled_only_while_running() {
        assert_eq!(sample_plan(1, true), (true, true));
        assert_eq!(sample_plan(65, true), (true, false));
        assert_eq!(sample_plan(513, true), (true, true));
        assert_eq!(sample_plan(2, true), (false, false));
        for calls in [1, 65, 513, 1025] {
            assert_eq!(sample_plan(calls, false), (false, false));
        }
    }
}
