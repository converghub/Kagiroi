//! Scoped measurement of actual terminal sessions. Only already-linked arms
//! are available. This never commits a product selection.
use super::super::{layout, surface_print_bytes};
use crate::drivers::virtio_gpu::present_trace;
use crate::ui::runtime;
use crate::util::sync::Mutex;
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use sha2::{Digest, Sha256};

const WARM: u64 = 5000;
const SAMPLE: u64 = 30000;
// Two three-line bursts a second fit the foreground terminal on the software CPU.
const PERIOD: u64 = 500;
const MAX_INPUTS: usize = (SAMPLE / PERIOD) as usize;
const CHECK_LINE: u32 = 32;
const CHECK_WHEEL: u32 = 19;
const MAX_FRAMES: usize = 4096;
const ASCII: &str = "Dawn task=17 queue=04 [ok]\n";
const MIXED: &str = "Dawn 日本語 ✓ 履歴→描画 A7:+#>\n";
const NONE: usize = usize::MAX;
static STYLE: AtomicUsize = AtomicUsize::new(NONE);
static OBSERVING: AtomicBool = AtomicBool::new(false);
static RUN: Mutex<Option<Run>> = Mutex::new(None);
// Only an explicitly exported benchmark record arms this acknowledgement.
// Serial is used to pace input; acceptance is always checked from the disk journal.
static EXPORT_ARMED: AtomicBool = AtomicBool::new(false);
static EXPORT: Mutex<Option<([u8; 32], String)>> = Mutex::new(None);
pub(crate) fn export(name: &str, data: &str) -> bool {
    use abi::storage_channel::{STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, file_name_digest};
    let mut slot = EXPORT.lock();
    if slot.is_some() {
        return false;
    }
    if crate::storage::persistence::submit_command(name, Some(data)).is_err() {
        return false;
    }
    *slot = Some((
        file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name.as_bytes()),
        name.into(),
    ));
    EXPORT_ARMED.store(true, Ordering::Release);
    true
}
pub(crate) fn exported(name_digest: &[u8; 32]) {
    if !EXPORT_ARMED.load(Ordering::Acquire) {
        return;
    }
    let mut slot = EXPORT.lock();
    if slot
        .as_ref()
        .is_some_and(|(digest, _)| digest == name_digest)
    {
        let (_, name) = slot.take().unwrap();
        EXPORT_ARMED.store(false, Ordering::Release);
        crate::serial_println!("[DAWN_TRIAL_SYNC] saved {name}");
    }
}

struct Frame {
    interval_us: u32,
    draw_us: u32,
}

struct InputStage {
    offsets: [u32; 4],
    path: char,
    transfer: Option<[u32; 6]>,
    digest: Option<[u32; 3]>,
}

struct Run {
    id: String,
    case: u8,
    diagnostic: bool,
    start: u64,
    next: u64,
    end: bool,
    control: [u8; 32],
    leaf: Option<(usize, usize, [u8; 32])>,
    frames: Vec<Frame>,
    flush_start: Option<(u64, u64)>,
    flush_end: (u64, u64),
    input_latencies: Vec<u32>,
    input_stages: Vec<InputStage>,
    overflow: u32,
    lines: u32,
    wheel: u32,
    shown: u32,
    copies: u64,
    routes: [u64; 4],
    pixels: [u64; 4],
    reused_masks: u64,
    previous_present: Option<u64>,
    input_tick: Option<u64>,
    long_frames: u32,
    checkpoint: Option<(u32, u32, usize, usize, [u8; 32])>,
    finished: Option<String>,
}
// Use the single architectural clock and its declared frequency for both windows
// and present intervals. The HUD estimate can change during boot.
fn counter() -> (u64, u64) {
    #[cfg(target_arch = "aarch64")]
    {
        let (ticks, hz): (u64, u64);
        unsafe {
            core::arch::asm!("isb","mrs {}, cntvct_el0","mrs {}, cntfrq_el0",out(reg) ticks,out(reg) hz,options(nostack,preserves_flags));
        }
        (ticks, hz)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        (runtime::rdtsc(), crate::drivers::framebuffer::hud_tsc_hz())
    }
}
fn millis() -> Option<u64> {
    let (ticks, hz) = counter();
    u64::try_from((u128::from(ticks) * 1000).checked_div(u128::from(hz))?).ok()
}
pub(super) fn arm() -> Option<usize> {
    let current = STYLE.load(Ordering::Relaxed);
    (current != NONE).then_some(current)
}
pub(crate) fn start(id: &str, approved: bool) -> Option<String> {
    let code = id.as_bytes();
    if !approved
        || code.len() != 15
        || !matches!(code[0], b'd' | b'm')
        || !matches!(code[1], b'r' | b'v' | b'p' | b'c')
        || !matches!(code[2], b'a' | b'j' | b'h')
        || !code[3..].iter().all(u8::is_ascii_hexdigit)
    {
        return None;
    }
    let style = match code[1] {
        // Both arms run the same verified leaf. Only coverage generation differs.
        b'p' | b'c' => 5,
        b'v' => 1,
        _ => 0,
    };
    let control = super::pixel_cell::blend_control(style)?;
    let leaf = super::pixel_cell::session_leaf(style);
    if style != 0 && leaf.is_none() {
        return None;
    }
    let mut slot = RUN.lock();
    if slot.as_ref().is_some_and(|r| !r.end) {
        return None;
    }
    let now = millis()?;
    let mut frames = Vec::new();
    frames.try_reserve_exact(MAX_FRAMES).ok()?;
    // At most 60 measured bursts or 40 wheel events in a scripted run.
    // A 32-hex-digit row per burst fits the existing 4 KiB journal record.
    let mut input_latencies = Vec::new();
    input_latencies.try_reserve_exact(MAX_INPUTS).ok()?;
    let mut input_stages = Vec::new();
    if code[0] == b'd' {
        input_stages.try_reserve_exact(MAX_INPUTS).ok()?;
    }
    *slot = Some(Run {
        id: id.into(),
        case: code[2],
        diagnostic: code[0] == b'd',
        start: now,
        next: now,
        end: false,
        control,
        leaf,
        frames,
        flush_start: None,
        flush_end: (0, 0),
        input_latencies,
        input_stages,
        overflow: 0,
        lines: 0,
        wheel: 0,
        shown: 0,
        copies: 0,
        routes: [0; 4],
        pixels: [0; 4],
        reused_masks: 0,
        input_tick: None,
        previous_present: None,
        long_frames: 0,
        checkpoint: None,
        finished: None,
    });
    let arm = if code[1] == b'c' {
        super::pixel_cell::COVERAGE_TRIAL
    } else {
        style
    };
    present_trace::enable(code[0] == b'd');
    STYLE.store(arm, Ordering::Release);
    OBSERVING.store(false, Ordering::Release);
    crate::serial_println!("[DAWN_TRIAL_SYNC] started {id}");
    Some(format!("terminal measurement {id}\n"))
}
pub(super) fn deadline() -> Option<u64> {
    if arm().is_none() {
        return None;
    }
    let now = millis()?;
    let due = RUN.lock().as_ref()?.next;
    Some(crate::orchestrator::monotonic_ms().saturating_add(due.saturating_sub(now)))
}
pub(crate) fn route(index: usize, pixels: usize) {
    count_route(index, pixels, false);
}
pub(crate) fn count_route(index: usize, pixels: usize, reused: bool) {
    if OBSERVING.load(Ordering::Relaxed)
        && let Some(r) = RUN.lock().as_mut()
    {
        r.routes[index] += 1;
        r.pixels[index] += pixels as u64;
        r.reused_masks += u64::from(reused);
    }
}
pub(super) fn history() {
    if OBSERVING.load(Ordering::Relaxed)
        && let Some(r) = RUN.lock().as_mut()
    {
        r.copies += 1;
    }
}
pub(crate) fn wheel() {
    if arm().is_some()
        && let Some(r) = RUN.lock().as_mut()
        && r.case == b'h'
    {
        r.wheel += 1;
        r.input_tick.get_or_insert_with(|| counter().0);
    }
}
// Read the window backing used for actual presentation, with the terminal's
// logical crop. Excludes decoration, scrollbar, clock and the caret/edit line.
fn checkpoint(case: u8) -> Option<(usize, usize, [u8; 32])> {
    let target = layout::current_terminal_surface_target()?;
    let mut result = None;
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        use crate::drivers::framebuffer::{GLYPH_H, GLYPH_W};
        let area = layout::term_paint_area_from_window(target, w);
        let width = (area.cols * GLYPH_W).min(320);
        let compare_rows = 4.min(area.rows.saturating_sub(2));
        let height = compare_rows * GLYPH_H;
        let stride = w.surf_w.max(0) as usize;
        let x = area.x_pad_px;
        // Compare the four completed rows above the cursor for fresh output.
        // Sample four body rows from the retained viewport while scrolled back.
        let first = if case == b'h' {
            area.rows.saturating_sub(8)
        } else {
            unsafe { layout::CUR_ROW }
                .checked_sub(compare_rows)
                .unwrap_or(0)
        };
        let y = (area.row_offset_rows + first) * GLYPH_H;
        if width == 0 || height == 0 || x + width > stride || y + height > w.surf_h.max(0) as usize
        {
            return false;
        }
        if let Some(surface) = crate::ui::window::surf_slice(w.surf_off, w.surf_w, w.surf_h) {
            let mut hash = Sha256::new();
            for row in y..y + height {
                for color in &surface[row * stride + x..row * stride + x + width] {
                    hash.update(color.to_le_bytes());
                }
            }
            result = Some((width, height, hash.finalize().into()));
        }
        false
    });
    result
}
pub(super) fn step(_scheduler_ms: u64) {
    if arm().is_none() {
        return;
    }
    let Some(now) = millis() else { return };
    let mut guard = RUN.lock();
    let Some(r) = guard.as_mut() else {
        return;
    };
    if now < r.next {
        return;
    }
    if now >= r.start + WARM + SAMPLE {
        r.end = true;
        crate::serial_println!(
            "[DAWN_TRIAL_SYNC] finished {} chunks={}",
            r.id,
            r.frames.len().div_ceil(384)
        );
        STYLE.store(NONE, Ordering::Release);
        present_trace::enable(false);
        OBSERVING.store(false, Ordering::Release);
        return;
    }
    let case = r.case;
    OBSERVING.store(r.diagnostic && now >= r.start + WARM, Ordering::Release);
    let count = if case == b'h' { r.wheel } else { r.lines };
    let mark = if case == b'h' {
        CHECK_WHEEL
    } else {
        CHECK_LINE
    };
    let at_mark = r.diagnostic && r.checkpoint.is_none() && count == mark;
    if at_mark && (r.shown != mark || crate::pty::output_pending_len() != 0) {
        r.next = now + 10;
        return;
    }
    let take = at_mark;
    // Bound the offered load and prevent a delayed pass from silently dropping
    // a logical input. Pause at the diagnostic checkpoint before feeding more.
    let span = if case == b'h' { WARM } else { WARM + SAMPLE };
    let due = ((now - r.start) / PERIOD + 1).min(span / PERIOD) as u32;
    let from = r.lines;
    let mut until = due.min(from + 4);
    if r.diagnostic && case != b'h' && from < mark {
        until = until.min(mark);
    }
    r.lines = until;
    r.next = (r.start + u64::from(until) * PERIOD)
        .max(now + 1)
        .min(r.start + WARM + SAMPLE);
    if case == b'h' && until == due {
        r.next = (now + 16).min(r.start + WARM + SAMPLE);
    }
    if until > from {
        r.input_tick.get_or_insert_with(|| counter().0);
    }
    let wheel = r.wheel;
    drop(guard);
    if take
        && let Some((w, h, digest)) = checkpoint(case)
        && let Some(r) = RUN.lock().as_mut()
    {
        r.checkpoint = Some((count, wheel, w, h, digest));
        if case == b'h' {
            crate::serial_println!("[DAWN_TRIAL_SYNC] pixels {}", r.id);
        }
    }
    for sequence in from + 1..=until {
        let line = if case == b'j' { MIXED } else { ASCII };
        // The normal PTY decodes fixed UTF-8 on the guest. Multiple lines fill
        // the viewport before the first compared logical input.
        let rows = if case == b'h' { 12 } else { 3 };
        for row in 0..rows {
            let numbered = alloc::format!("{:04} {line}", sequence * rows + row);
            surface_print_bytes(numbered.as_bytes());
        }
    }
}
pub(crate) fn present(draw_start: u64, composed: u64, draw_end: u64) {
    if arm().is_none() {
        return;
    }
    let (end, hz) = counter();
    if hz == 0 {
        return;
    }
    let now = (u128::from(end) * 1000 / u128::from(hz)) as u64;
    let mut slot = RUN.lock();
    let Some(r) = slot.as_mut() else {
        return;
    };
    let previous = r.previous_present.replace(end);
    if now >= r.start + WARM && now < r.start + WARM + SAMPLE {
        // A successful compositor submission can still be queued or merged.
        // Count only completed device flushes, independently from callbacks.
        let completed = crate::drivers::virtio_gpu::completed_scanout_flushes();
        r.flush_start.get_or_insert(completed);
        r.flush_end = completed;
    }
    if crate::pty::output_pending_len() == 0
        && let Some(input) = r.input_tick.take()
    {
        r.shown = if r.case == b'h' { r.wheel } else { r.lines };
        // Input latency starts at the input, not at the previous submission.
        // The first measured burst often follows a warmup submission whose
        // interval must be excluded below. Keep that burst in the input p95.
        if u128::from(input) * 1000 / u128::from(hz) >= u128::from(r.start + WARM)
            && now < r.start + WARM + SAMPLE
        {
            if input > end || r.input_latencies.len() == MAX_INPUTS {
                r.overflow += 1;
            } else {
                // All offsets are bounded by SAMPLE and share the same origin.
                let offset = |t: u64| (u128::from(t - input) * 1_000_000 / u128::from(hz)) as u32;
                let total = offset(end);
                r.input_latencies.push(total);
                if r.diagnostic
                    && input <= draw_start
                    && draw_start <= composed
                    && composed <= draw_end
                    && draw_end <= end
                {
                    use present_trace::Path;
                    let (path, transfer, digest) = match present_trace::take(composed, draw_end) {
                        Some((Path::Async, ticks, d)) => ('a', Some(ticks.map(offset)), d),
                        Some((Path::Sync, ticks, _)) => ('s', Some(ticks.map(offset)), None),
                        Some((Path::FlushBusy, ticks, d)) => ('b', Some(ticks.map(offset)), d),
                        Some((Path::Coalesced, _, _)) => ('q', None, None),
                        None => ('u', None, None),
                    };
                    r.input_stages.push(InputStage {
                        offsets: [
                            offset(draw_start),
                            offset(composed),
                            offset(draw_end),
                            total,
                        ],
                        path,
                        transfer,
                        digest: digest.map(|d| [offset(d.start), offset(d.end), d.bytes]),
                    });
                }
            }
        }
    }
    let Some(previous) = previous else {
        return;
    };
    if u128::from(previous) * 1000 / u128::from(hz) < u128::from(r.start + WARM)
        || now >= r.start + WARM + SAMPLE
    {
        return;
    }
    let elapsed = end.saturating_sub(previous).saturating_mul(1_000_000) / hz;
    if elapsed == 0 || elapsed > u64::from(u32::MAX) || r.frames.len() >= MAX_FRAMES {
        r.overflow += 1;
        return;
    }
    if elapsed > runtime::target_frame_interval_ms() * 1000 {
        r.long_frames += 1;
    }
    // Both draw timestamps come from runtime::rdtsc. Use the same architectural
    // frequency as the interval clock, not a changing HUD estimate. A long
    // idle gap between submissions is not time spent inside the compositor.
    let Some(draw_us) = draw_end
        .checked_sub(draw_start)
        .and_then(|ticks| u32::try_from(u128::from(ticks) * 1_000_000 / u128::from(hz)).ok())
    else {
        r.overflow += 1;
        return;
    };
    r.frames.push(Frame {
        interval_us: elapsed as u32,
        draw_us,
    });
}

fn p95(values: &mut [u32]) -> u32 {
    values.sort_unstable();
    let rank = (values.len() * 95).div_ceil(100);
    values.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

pub(crate) fn report() -> Option<String> {
    use core::fmt::Write;
    let mut slot = RUN.lock();
    let r = slot.as_mut()?;
    if !r.end {
        return None;
    }
    if let Some(report) = &r.finished {
        return Some(report.clone());
    }
    let mut ordered: Vec<_> = r.frames.iter().map(|f| f.interval_us).collect();
    let interval = p95(&mut ordered);
    ordered.clear();
    ordered.extend(r.frames.iter().map(|f| f.draw_us));
    let draw = p95(&mut ordered);
    ordered.clear();
    ordered.extend_from_slice(&r.input_latencies);
    let input = p95(&mut ordered);
    let selected = crate::ui::compositor::dawn_renderer_selection();
    let mut raw = Sha256::new();
    for v in &r.frames {
        raw.update(v.interval_us.to_le_bytes());
    }
    let mut report = format!(
        "terminal id={} frames={} p95_us={} overflow={} warm_ms=5000 measure_ms=30000 over_budget={} vblank=unavailable renderer={} capset={} reason={} fallback={} lines={} wheel={} copies={} routes={:?} pixels={:?} samples={:x}",
        r.id,
        r.frames.len(),
        interval,
        r.overflow,
        r.long_frames,
        selected.backend,
        selected.capset,
        selected.reason,
        selected.fallback,
        r.lines,
        r.wheel,
        r.copies,
        r.routes,
        r.pixels,
        raw.finalize()
    );
    write!(
        &mut report,
        " draw_p95_us={draw} input_p95_us={input} input_samples={} reused_masks={} blend_pixels={} counter_hz={} input_to_present_max_us={} control=",
        ordered.len(),
        r.reused_masks,
        r.pixels[0] + r.pixels[1],
        counter().1,
        ordered.last().copied().unwrap_or(0)
    )
    .ok()?;
    for b in r.control {
        write!(&mut report, "{b:02x}").ok()?;
    }
    if let Some((entry, len, digest)) = r.leaf {
        write!(&mut report, " entry={entry} bytes={len} leaf=").ok()?;
        for b in digest {
            write!(&mut report, "{b:02x}").ok()?;
        }
    }
    if let Some((position, wheel, w, h, digest)) = r.checkpoint {
        write!(
            &mut report,
            " position={position} wheel_at={wheel} crop={w}x{h} sha="
        )
        .ok()?;
        for b in digest {
            write!(&mut report, "{b:02x}").ok()?;
        }
    }
    if let Some((two_d, virgl)) = r.flush_start {
        let n2 = r.flush_end.0.checked_sub(two_d)?;
        let n3 = r.flush_end.1.checked_sub(virgl)?;
        write!(&mut report, " flush_2d={n2} flush_virgl={n3}").ok()?;
    }
    if r.diagnostic && !ordered.is_empty() && ordered.len() == r.input_stages.len() {
        report.push_str(" input_trace=");
        for row in &r.input_stages {
            for offset in row.offsets {
                write!(&mut report, "{offset:08x}").ok()?;
            }
        }
        // Keep the 4 KiB journal bounded. Name every input's path but include
        // extra timestamps only for the p95, worst input and worst present.
        report.push_str(" present_paths=");
        for row in &r.input_stages {
            report.push(row.path);
        }
        let mut indices: Vec<usize> = (0..r.input_stages.len()).collect();
        indices.sort_unstable_by_key(|&i| (r.input_stages[i].offsets[3], i));
        let p95 = indices[(indices.len() * 95).div_ceil(100) - 1];
        let worst = *indices.last()?;
        let slowest = *indices.iter().max_by_key(|&&i| {
            let t = r.input_stages[i].offsets;
            (t[2] - t[1], i)
        })?;
        report.push_str(" transfer_trace=");
        let mut any = false;
        for (i, row) in r.input_stages.iter().enumerate() {
            if [p95, worst, slowest].contains(&i)
                && let Some(ticks) = row.transfer
            {
                write!(&mut report, "{i:02x}").ok()?;
                for t in ticks {
                    write!(&mut report, "{t:08x}").ok()?;
                }
                any = true;
            }
        }
        if !any {
            report.push('-');
        }
        // One record per selected async transaction. A missing digest is
        // explicit: no bytes or time may be inferred from the flush alone.
        report.push_str(" digest_trace=");
        let mut recorded = false;
        for (i, row) in r.input_stages.iter().enumerate() {
            if [p95, worst, slowest].contains(&i) && matches!(row.path, 'a' | 'b') {
                write!(&mut report, "{i:02x}").ok()?;
                for value in row.digest.unwrap_or_default() {
                    write!(&mut report, "{value:08x}").ok()?;
                }
                recorded = true;
            }
        }
        if !recorded {
            report.push('-');
        }
    }
    r.finished = Some(report.clone());
    Some(report)
}
pub(crate) fn samples(chunk: usize) -> Option<String> {
    use core::fmt::Write;
    let slot = RUN.lock();
    let r = slot.as_ref()?;
    if !r.end || chunk >= MAX_FRAMES.div_ceil(384) {
        return None;
    }
    let mut out = String::new();
    for frame in r.frames.chunks(384).nth(chunk).unwrap_or_default() {
        write!(&mut out, "{:08x}", frame.interval_us).ok()?;
    }
    if out.is_empty() {
        out.push('-');
    }
    Some(out)
}
