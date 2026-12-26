//! Live selection among the bounded byte-blending kernels in this image.
//! A replay owns private pixels. Only the index changes at a glyph boundary.
pub(crate) mod bench;
mod frames;
use super::layout::pixel_cell;
use crate::util::sync::Mutex;
use alloc::{format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
pub(crate) fn presented(total_us: u64) {
    frames::presented(total_us);
}
use kagiroi_improvement_trial::{Campaign, CaseResult, Sample, Verdict};

const WIDTH: usize = 96;
const HEIGHT: usize = 16;
const PIXELS: usize = WIDTH * HEIGHT;
const CASES: usize = 3;
const BLEND: usize = 0;
const HISTORY: usize = 1;
const SCHEDULED: usize = 4;
const REPLAY_INTERVAL_MS: u64 = 32;
static PROPOSED: AtomicBool = AtomicBool::new(false);
fn physical_style(which: usize) -> usize {
    if which == SCHEDULED && PROPOSED.load(Ordering::Relaxed) {
        5
    } else {
        which
    }
}

#[cfg(target_arch = "aarch64")]
fn blend_name(slot: usize) -> &'static str {
    match physical_style(slot) {
        0 => "Rust",
        1 => "A64-exact",
        2 => "Rust-endpoints",
        3 => "A64-exact+endpoints",
        4 => "A64-scheduled",
        5 => "A64-proposed",
        _ => "unknown",
    }
}

#[derive(Default)]
struct ScheduledTrial {
    binding: String,
    call: Option<String>,
    decisions: u64,
    last: Option<Verdict>,
    workloads: Option<[CaseResult; CASES]>,
}
struct Adapter {
    name: &'static str,
    replay: fn(usize, usize, usize, &mut [u32]) -> bool,
    active: AtomicUsize,
    reached: AtomicBool,
}
impl Adapter {
    const fn new(name: &'static str, replay: fn(usize, usize, usize, &mut [u32]) -> bool) -> Self {
        Self {
            name,
            replay,
            active: AtomicUsize::new(0),
            reached: AtomicBool::new(false),
        }
    }
    fn hit(&self) {
        if RUNNING.load(Ordering::Relaxed) {
            self.reached.store(true, Ordering::Relaxed);
        }
    }
}
static ADAPTERS: [Adapter; 2] = [
    Adapter::new("blend", replay),
    Adapter::new("history", replay_history),
];
static RUNNING: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State {
    targets: [Target::new(0x626c656e64, 4), Target::new(0x636f7079, 2)],
    turn: 0,
    next: 0,
    buffers: Vec::new(),
});
struct Target {
    scheduled: Option<ScheduledTrial>,
    campaign: Campaign<CASES>,
    reached: bool,
    adopted: u64,
    last_ticks: [u64; 3],
    pairs: usize,
    live_p95: Option<kagiroi_improvement_trial::CaseResult>,
}
impl Target {
    const fn new(domain: u64, versions: usize) -> Self {
        Self {
            scheduled: None,
            campaign: Campaign::new(domain, versions),
            reached: false,
            adopted: 0,
            last_ticks: [0; 3],
            pairs: 0,
            live_p95: None,
        }
    }
}
struct State {
    targets: [Target; 2],
    turn: usize,
    next: u64,
    buffers: Vec<u32>,
}
impl State {
    /// Do not wake for unused targets. Skipping a slot still leaves its
    /// time to the foreground, so a lone active target never runs faster.
    fn next_replay(&self) -> Option<(usize, u64)> {
        (0..ADAPTERS.len()).find_map(|offset| {
            let index = (self.turn + offset) % ADAPTERS.len();
            let used = ADAPTERS[index].reached.load(Ordering::Relaxed);
            let due = self.next.saturating_add(offset as u64 * REPLAY_INTERVAL_MS);
            self.targets[index]
                .campaign
                .ready_for_replay(used)
                .then_some((index, due))
        })
    }
}

pub(crate) fn active() -> usize {
    bench::arm().unwrap_or_else(|| physical_style(ADAPTERS[BLEND].active.load(Ordering::Relaxed)))
}
pub(crate) fn glyph_start() -> Option<u64> {
    frames::enabled(BLEND).then(crate::ui::runtime::rdtsc)
}
pub(crate) fn foreground_hit(
    start: Option<u64>,
    ch: char,
    at: (usize, usize),
    cell: (usize, usize),
    columns: usize,
    scale: usize,
    stride: usize,
    fg: [u8; 3],
    bg: [u8; 3],
) {
    ADAPTERS[BLEND].hit();
    if let Some(start) = start {
        let mut h = ch as u64;
        for v in [at.0, at.1, cell.0, cell.1, columns, scale, stride] {
            h = frames::mix(h, v as u64);
        }
        for v in fg.into_iter().chain(bg) {
            h = frames::mix(h, v as u64);
        }
        frames::hit(BLEND, h, start);
    }
}
pub(super) fn copy_history(dest: &mut [u32], src: &[u32]) {
    bench::history();
    let adapter = &ADAPTERS[HISTORY];
    adapter.hit();
    if frames::enabled(HISTORY) {
        let start = crate::ui::runtime::rdtsc();
        let hash = dest.iter().zip(src).fold(src.len() as u64, |h, (&a, &b)| {
            frames::mix(h, ((a as u64) << 32) | b as u64)
        });
        frames::hit(HISTORY, hash, start);
    }
    row(adapter.active.load(Ordering::Relaxed), dest, src)
}
#[inline(always)]
fn row(which: usize, dest: &mut [u32], src: &[u32]) {
    if which == 0 || dest != src {
        dest.copy_from_slice(src);
    }
}
fn replay_history(which: usize, _case: usize, _round: usize, pixels: &mut [u32]) -> bool {
    let (src, dest) = pixels.split_at_mut(PIXELS / 2);
    row(which, dest, src);
    true
}
pub(crate) fn deadline() -> Option<u64> {
    bench::deadline().or_else(|| {
        if !RUNNING.load(Ordering::Relaxed) {
            return None;
        }
        let state = STATE.lock();
        if frames::busy() {
            Some(state.next)
        } else {
            state.next_replay().map(|(_, at)| at)
        }
    })
}
pub(crate) fn command(action: &str, proof_binding: Option<&str>) -> Option<String> {
    use core::fmt::Write;
    let mut s = STATE.lock();
    if action == "bench" {
        let approved = !RUNNING.load(Ordering::Acquire)
            && PROPOSED.load(Ordering::Acquire)
            && s.targets[BLEND]
                .scheduled
                .as_ref()
                .is_some_and(|trial| trial.call.is_some());
        return bench::start(proof_binding?, approved);
    }
    if bench::arm().is_some() && action != "status" {
        return None;
    }
    if action == "self-improve" {
        let (proposed, loaded) = [false, true].into_iter().find_map(|proposed| {
            let id = pixel_cell::loaded_blend_id(proposed)?;
            (Some(id.as_str()) == proof_binding).then_some((proposed, id))
        })?;
        if let Some(trial) = &s.targets[BLEND].scheduled
            && trial.binding != loaded
        {
            return None;
        }
        crate::serial_println!("[DAWN_TRIAL_SYNC] bound {loaded}");
        PROPOSED.store(proposed, Ordering::Relaxed);
        let target = &mut s.targets[BLEND];
        if target.scheduled.is_none() {
            assert_eq!(target.campaign.register(), Some(SCHEDULED));
            target.scheduled = Some(ScheduledTrial {
                binding: loaded,
                ..Default::default()
            });
        }
    }
    if action == "probe" {
        let trial = s.targets[BLEND].scheduled.as_mut()?;
        trial.call = Some(pixel_cell::call_witness(
            PROPOSED.load(Ordering::Relaxed),
            proof_binding?,
        )?);
    }
    if action == "probe" {
        crate::serial_println!("[DAWN_TRIAL_SYNC] probe {}", proof_binding?);
    }
    match action {
        "start" | "self-improve" if !RUNNING.load(Ordering::Relaxed) => {
            s.buffers = vec![0; PIXELS * 4];
            s.next = 0;
            RUNNING.store(true, Ordering::Relaxed);
        }
        "stop" | "reset" => {
            RUNNING.store(false, Ordering::Relaxed);
            let _ = frames::finish(0, true);
            s.buffers = Vec::new();
            for (target, adapter) in s.targets.iter_mut().zip(&ADAPTERS) {
                adapter.reached.store(false, Ordering::Relaxed);
                target.campaign.discard_window();
                if action == "reset" {
                    target.campaign.reset();
                    adapter.active.store(0, Ordering::Relaxed);
                }
            }
        }
        "start" | "self-improve" | "status" | "probe" => {}
        _ => return None,
    }
    let mut report = format!(
        "tune {}\n",
        if RUNNING.load(Ordering::Relaxed) {
            "running"
        } else {
            "stopped"
        }
    );
    for (t, a) in s.targets.iter().zip(&ADAPTERS) {
        let p = t.campaign.probe();
        let _ = writeln!(
            report,
            "{} active={} next={} case={} pair={} decisions={} adopted={} last={:?} ticks={:?} matched={} live_p95_us={:?}",
            a.name,
            p.active,
            p.candidate,
            p.case,
            p.round,
            t.campaign.decisions,
            t.adopted,
            t.campaign.last,
            t.last_ticks,
            t.pairs,
            t.live_p95
                .map(|r| [r.current_p95, r.repeat_p95, r.candidate_p95])
        );
    }
    if let Some(trial) = &s.targets[BLEND].scheduled {
        let _ = writeln!(
            report,
            "scheduled slot={SCHEDULED} digest={} decisions={} last={:?} p95_ticks={:?}",
            trial.binding,
            trial.decisions,
            trial.last,
            trial.workloads.map(|cases| cases.map(|c| [
                c.current_p95,
                c.repeat_p95,
                c.candidate_p95
            ]))
        );
    }
    if let Some(call) = s.targets[BLEND]
        .scheduled
        .as_ref()
        .and_then(|trial| trial.call.as_ref())
    {
        let _ = writeln!(report, "{call}");
    }
    if let Some(window) = bench::report() {
        let _ = writeln!(report, "{window}");
    }
    #[cfg(target_arch = "aarch64")]
    if action == "status" && bench::arm().is_none() {
        let p = s.targets[BLEND].campaign.probe();
        let next = if p.candidate == p.active {
            "none"
        } else {
            blend_name(p.candidate)
        };
        let work = if !RUNNING.load(Ordering::Relaxed) {
            "stopped"
        } else if frames::busy() {
            "live"
        } else if let Some((index, _)) = s.next_replay() {
            ADAPTERS[index].name
        } else {
            "waiting"
        };
        let _ = writeln!(
            report,
            "KEX blend={} candidate={next} work={work}",
            blend_name(p.active)
        );
    }
    Some(report)
}

fn replay(which: usize, case: usize, round: usize, pixels: &mut [u32]) -> bool {
    let which = physical_style(which);
    let mut reached = false;
    if case == 2 {
        // The terminal's saved pixel rows are copied, with no blend calls.
        for row in 1..HEIGHT {
            pixels.copy_within(row * WIDTH..(row + 1) * WIDTH, (row - 1) * WIDTH);
        }
    } else {
        let text = if case == 0 { "A7:+#>" } else { "日A語✓+" };
        let mut x = 0;
        for ch in text.chars() {
            let cols = if ch.is_ascii() { 1 } else { 2 };
            reached |= pixel_cell::paint_variant(
                which,
                pixels,
                WIDTH,
                (x, 0),
                (8, HEIGHT),
                cols,
                1,
                [round as u8, 221, 197],
                [17, 31, round as u8],
                ch,
            );
            x += 8 * cols;
        }
    }
    reached
}

/// One bounded set of matched tiles per timer firing; input is serviced first.
/// Replays do not write window pixels, dispatch input or mutate terminal history.
pub(crate) fn step(now: u64) {
    bench::step(now);
    if !RUNNING.load(Ordering::Relaxed) {
        return;
    }
    let mut s = STATE.lock();
    if now < s.next || s.buffers.len() != PIXELS * 4 {
        return;
    }
    if let Some(outcome) = frames::finish(now, false) {
        let t = &mut s.targets[outcome.target];
        t.pairs = outcome.pairs;
        t.live_p95 = outcome.tails;
        let decision = t.campaign.resolve(outcome.ticket, outcome.passed);
        if decision == Some(Verdict::Adopt) {
            t.adopted += 1;
        }
        if outcome.ticket.candidate == SCHEDULED
            && let Some(trial) = &mut t.scheduled
        {
            if let Some(verdict) = decision {
                trial.decisions += 1;
                trial.last = Some(verdict);
            }
        }
        ADAPTERS[outcome.target]
            .active
            .store(t.campaign.probe().active, Ordering::Relaxed);
    }
    if frames::busy() {
        s.next = now.saturating_add(REPLAY_INTERVAL_MS);
        return;
    }
    let Some((index, due)) = s.next_replay() else {
        return;
    };
    if now < due {
        return;
    }
    s.turn = (index + 1) % ADAPTERS.len();
    let adapter = &ADAPTERS[index];
    let State {
        targets,
        buffers,
        next,
        ..
    } = &mut *s;
    let target = &mut targets[index];
    let p = target.campaign.probe();
    if p.case == 0 && p.round == 0 {
        target.reached = false;
    }
    target.reached |= adapter.reached.swap(false, Ordering::Relaxed);
    let mut times = [0; 4];
    let mut reached = false;
    for i in 0..4 {
        let arm = (i + p.round + p.case) % 4;
        let which = [0, p.active, p.active, p.candidate][arm];
        let buf = &mut buffers[arm * PIXELS..(arm + 1) * PIXELS];
        for (i, px) in buf.iter_mut().enumerate() {
            *px = (i as u32).wrapping_mul(0x9e3779b9) ^ p.round as u32;
        }
        if index == HISTORY {
            let (src, dest) = buf.split_at_mut(PIXELS / 2);
            match p.case {
                0 => dest.copy_from_slice(src),
                1 => {}
                _ => {
                    dest.copy_from_slice(src);
                    dest[(p.round * 17) % src.len()] ^= 1;
                }
            }
        }
        let start = crate::ui::runtime::rdtsc();
        reached |= (adapter.replay)(which, p.case, p.round, core::hint::black_box(buf));
        core::hint::black_box(&*buf);
        times[arm] = crate::ui::runtime::rdtsc().saturating_sub(start);
    }
    let (reference, variants) = buffers.split_at(PIXELS);
    let active_correct =
        variants[..PIXELS] == *reference && variants[PIXELS..2 * PIXELS] == *reference;
    let sample = Sample {
        current: times[1],
        repeat: times[2],
        candidate: times[3],
        equivalent: variants[2 * PIXELS..] == *reference,
        exercised: reached && target.reached,
    };
    target.last_ticks = [times[1], times[2], times[3]];
    let decision = target.campaign.submit(p, sample, active_correct);
    if p.candidate == SCHEDULED
        && let Some(verdict) = decision
        && let Some(trial) = &mut target.scheduled
    {
        trial.last = Some(verdict);
        trial.workloads = target.campaign.measured;
        if verdict != Verdict::Qualify {
            trial.decisions += 1;
        }
    }
    let chosen = target.campaign.probe().active;
    adapter.active.store(chosen, Ordering::Relaxed);
    if decision == Some(kagiroi_improvement_trial::Verdict::Qualify) {
        frames::start(index, p, now);
    }
    *next = now.saturating_add(if decision.is_some() {
        1000
    } else {
        REPLAY_INTERVAL_MS
    });
}
