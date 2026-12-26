//! Match actual presented frames before changing the owner's selected version.
//! Only pre-qualified, bounded implementations from the same image enter here.
use super::{ADAPTERS, Mutex, Ordering};
use core::sync::atomic::AtomicUsize;
use kagiroi_improvement_trial::{CaseResult, Probe, Sample, Trial, Verdict};

const NONE: usize = usize::MAX;
static TARGET: AtomicUsize = AtomicUsize::new(NONE);
static WINDOW: Mutex<Option<Window>> = Mutex::new(None);
const SEED: u64 = 0xcbf29ce484222325;
pub(super) fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}
struct Window {
    target: usize,
    ticket: Probe,
    expires: u64,
    arm: usize,
    order: usize,
    checksum: u64,
    calls: u32,
    first_tick: Option<u64>,
    key: Option<(u64, u32)>,
    elapsed: [u64; 3],
    misses: [usize; 3],
    trial: Trial<1>,
    result: Option<bool>,
    matched: usize,
    budget_us: u64,
    primed: bool,
}
pub(super) struct Outcome {
    pub target: usize,
    pub ticket: Probe,
    pub passed: bool,
    pub pairs: usize,
    pub tails: Option<CaseResult>,
}
pub(super) fn start(target: usize, ticket: Probe, now: u64) {
    let mut slot = WINDOW.lock();
    debug_assert!(slot.is_none());
    *slot = Some(Window {
        target,
        ticket,
        expires: now.saturating_add(20_000),
        arm: 0,
        order: 0,
        checksum: SEED,
        calls: 0,
        first_tick: None,
        key: None,
        elapsed: [0; 3],
        misses: [0; 3],
        trial: Trial::new(),
        result: None,
        matched: 0,
        budget_us: crate::ui::runtime::target_frame_interval_ms() * 1000,
        primed: false,
    });
    TARGET.store(target, Ordering::Release);
}
pub(super) fn enabled(target: usize) -> bool {
    TARGET.load(Ordering::Acquire) == target
}
pub(super) fn hit(target: usize, signature: u64, start: u64) {
    if !enabled(target) {
        return;
    }
    let mut slot = WINDOW.lock();
    if let Some(w) = slot.as_mut()
        && w.target == target
        && w.result.is_none()
    {
        w.first_tick.get_or_insert(start);
        w.checksum = mix(w.checksum, signature);
        w.calls = w.calls.saturating_add(1);
    }
}
fn select(w: &Window) {
    let which = if (w.arm + w.order) % 3 == 2 {
        w.ticket.candidate
    } else {
        w.ticket.active
    };
    ADAPTERS[w.target].active.store(which, Ordering::Relaxed);
}
pub(crate) fn presented(total_us: u64) {
    if TARGET.load(Ordering::Acquire) == NONE {
        return;
    }
    let mut slot = WINDOW.lock();
    let Some(w) = slot.as_mut() else {
        return;
    };
    if w.result.is_some() {
        return;
    }
    let key = (
        core::mem::replace(&mut w.checksum, SEED),
        core::mem::take(&mut w.calls),
    );
    let first = w.first_tick.take();
    if !w.primed {
        w.primed = true;
        select(w);
        return;
    }
    if key.1 == 0 || total_us == 0 {
        return;
    }
    let hz = crate::drivers::framebuffer::hud_tsc_hz();
    let Some(us) = first.and_then(|start| {
        crate::ui::runtime::rdtsc()
            .checked_sub(start)?
            .saturating_mul(1_000_000)
            .checked_div(hz)
    }) else {
        return;
    };
    // Include foreground terminal work performed before compositor entry.
    let duration = us.max(total_us);
    if w.arm == 0 {
        w.key = Some(key);
    }
    if w.key != Some(key) {
        w.arm = 0;
        w.key = None;
        select(w);
        return;
    }
    let role = (w.arm + w.order) % 3;
    w.elapsed[role] = duration;
    w.arm += 1;
    if w.arm == 3 {
        w.arm = 0;
        w.order = (w.order + 1) % 3;
        w.matched += 1;
        for (miss, time) in w.misses.iter_mut().zip(w.elapsed) {
            *miss += usize::from(time > w.budget_us);
        }
        if let Some(v) = w.trial.observe(Sample {
            current: w.elapsed[0],
            repeat: w.elapsed[1],
            candidate: w.elapsed[2],
            equivalent: true,
            exercised: true,
        }) {
            w.result = Some(v == Verdict::Adopt && w.misses[2] <= w.misses[0].max(w.misses[1]));
        }
    }
    if w.result.is_some() {
        ADAPTERS[w.target]
            .active
            .store(w.ticket.active, Ordering::Relaxed);
    } else {
        select(w);
    }
}
pub(super) fn finish(now: u64, cancel: bool) -> Option<Outcome> {
    if TARGET.load(Ordering::Acquire) == NONE {
        return None;
    }
    let mut slot = WINDOW.lock();
    let w = slot.as_ref()?;
    if !cancel && w.result.is_none() && now < w.expires {
        return None;
    }
    let w = slot.take()?;
    ADAPTERS[w.target]
        .active
        .store(w.ticket.active, Ordering::Relaxed);
    TARGET.store(NONE, Ordering::Release);
    Some(Outcome {
        target: w.target,
        ticket: w.ticket,
        passed: !cancel && w.result.unwrap_or(false),
        pairs: w.matched,
        tails: w.trial.measured.map(|rows| rows[0]),
    })
}
pub(super) fn busy() -> bool {
    TARGET.load(Ordering::Acquire) != NONE
}
