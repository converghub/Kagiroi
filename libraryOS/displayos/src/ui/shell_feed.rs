//! Live data feed for the shell.
//!
//! Samples the running system about once per second and keeps short rate
//! histories for the sparklines. The feed only reads snapshots that other
//! DisplayOS surfaces already expose; it owns no policy and emits no
//! evidence. Rendering happens in `ui::shell`, which receives a plain copy.

use crate::ui::shell::{
    self, SHELL_HISTORY_LEN, SHELL_MAX_EVENTS, SHELL_MAX_WINDOWS, ShellDiskV1, ShellEventV1,
    ShellInputLatencyV1, ShellInputV1, ShellLinuxV1, ShellNetV1, ShellNoticeKindV1, ShellNoticeV1,
    ShellProcessListV1, ShellProcessSeenV1, ShellPulseV1, ShellRateMeterV1, ShellSnapshotV1,
    ShellStartupV1, ShellValueSourceV1, ShellViewV1, ShellWindowV1,
};
use crate::ui::shell_sources;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const SHELL_SAMPLE_INTERVAL_MS: u64 = 1_000;

/// Set while Dawn is drawn as the shell (not the compact fallback).
static SHELL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_shell_active(active: bool) {
    SHELL_ACTIVE.store(active, Ordering::Release);
}

pub fn shell_active() -> bool {
    SHELL_ACTIVE.load(Ordering::Acquire)
}

/// Processes asked for at once. The kernel says how many it has beyond them.
const PROCESS_ENTRIES: usize = 256;
/// How often the process table is asked whether NetworkOS is in it.
const NETWORK_LOOK_MS: u64 = 5_000;
/// How often the processors' work is noted: `cpu_usage` measures it by the
/// second. A little less, so that no second is passed over for a sample that
/// came early.
const WORK_EVERY_MS: u64 = 900;
/// Before this, an orchestrator that does not answer is still starting.
const ORCH_NEWS_AFTER_MS: u64 = 10_000;

struct FeedState {
    snapshot: ShellSnapshotV1,
    last_sample_ms: u64,
    last_faults: u64,
    last_doorbells: u64,
    rates: ShellRateMeterV1,
    /// The bar was told that OrchestratorOS does not answer, and not yet
    /// that it does again.
    orch_lost: bool,
    first_sample_ms: u64,
    dedicated_terminal_window: bool,
    /// From when on the next second of `ShellWorkV1` can be taken.
    work_due_ms: u64,
}

static FEED: Mutex<FeedState> = Mutex::new(FeedState {
    snapshot: ShellSnapshotV1::EMPTY,
    last_sample_ms: 0,
    last_faults: 0,
    last_doorbells: 0,
    rates: ShellRateMeterV1::EMPTY,
    orch_lost: false,
    first_sample_ms: 0,
    dedicated_terminal_window: false,
    work_due_ms: 0,
});

/// Window facts gathered by the compositor under its own lock.
#[derive(Clone, Copy)]
pub struct ShellWindowInput {
    pub windows: [ShellWindowV1; SHELL_MAX_WINDOWS],
    pub count: usize,
    pub dedicated_terminal_window: bool,
}

/// 2020-09-13T12:26:40Z; earlier realtime readings are treated as unset.
const WALL_CLOCK_MIN_PLAUSIBLE_S: u64 = 1_600_000_000;

pub fn sample_due(now_ms: u64) -> bool {
    let feed = FEED.lock();
    feed.last_sample_ms == 0 || now_ms.wrapping_sub(feed.last_sample_ms) >= SHELL_SAMPLE_INTERVAL_MS
}

pub fn snapshot() -> ShellSnapshotV1 {
    let mut snapshot = FEED.lock().snapshot;
    snapshot.startup = startup();
    // The motion clock runs with every snapshot taken; with motion off it
    // stands at zero and everything is drawn at rest.
    snapshot.anim_ms = if crate::ui::shell::shell_config().motion {
        crate::orchestrator::monotonic_ms().max(1)
    } else {
        0
    };
    // The pointer moves between samples; what it touches is read when the
    // snapshot is taken, so a refresh always shows where it is now.
    snapshot.ui = crate::ui::shell::shell_ui();
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    {
        snapshot.reader = crate::storage::persistence::reader_report();
    }
    // How old the Mac's copy is moves on by itself.
    if snapshot
        .ui
        .palette
        .is_some_and(|p| matches!(p.sheet(), crate::ui::shell::ShellSheetV1::Power { .. }))
    {
        snapshot.unsaved_notes = crate::ui::memo::has_unsaved();
    }
    snapshot.mac = crate::runtime::tasks::host_view::shell_view();
    // So does the terminal's view of its kept lines: the wheel and the
    // scrollbar move it between samples.
    let (kept, back) = crate::ui::terminal::surface_history_lines();
    let (found, rows) = crate::ui::terminal::surface_found_rows();
    snapshot.term_lines = crate::ui::shell::ShellTermLinesV1::new(
        kept.min(u16::MAX as usize) as u16,
        back.min(u16::MAX as usize) as u16,
    )
    .with_found(found, rows);
    // And the text that has the keyboard: typing does not wait for a sample.
    snapshot.input = input();
    snapshot
}

/// A text that can have the keyboard, in the order of what covers what: the
/// open palette takes the keys from the terminal under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputOwner {
    Terminal,
    /// The desk while no text has the keyboard: how the search will be read.
    Desk,
    Memo,
    Files,
    Client,
    Palette,
}

static INPUT: Mutex<[Option<ShellInputV1>; 6]> = Mutex::new([None, None, None, None, None, None]);

/// What the frontmost of the texts says.
fn input() -> ShellInputV1 {
    INPUT
        .lock()
        .iter()
        .rev()
        .find_map(|said| *said)
        .unwrap_or(ShellInputV1::EMPTY)
}

/// Says in the bottom bar how it stands with the text of `owner`; `None`
/// once that text no longer has the keyboard. Shown with the next frame.
pub fn set_input(owner: InputOwner, said: Option<ShellInputV1>) {
    let before = input();
    INPUT.lock()[owner as usize] = said;
    if input() != before {
        crate::ui::compositor::refresh_shell_pointer();
    }
}

/// Whether Japanese goes in where the next key goes, as the bar says it.
pub fn reads_kana() -> bool {
    input().kana
}

/// What a composer has to say: its mode, and the candidates of a conversion.
pub fn composing(composer: &crate::ui::ime::Composer) -> ShellInputV1 {
    let mut said = ShellInputV1::EMPTY;
    said.kana = composer.enabled();
    if let Some(view) = composer.candidates() {
        said = said.with_candidates(view.items, view.first, view.selected, view.total);
    }
    said
}

/// Puts a notice in the bottom bar and keeps it among the messages. It shows
/// with the next refresh, which this asks for.
pub fn notify(kind: ShellNoticeKindV1, text: &str) {
    notify_opening(kind, text, crate::ui::shell::ShellNoticeOpenV1::Nothing);
}

/// `notify`, for a notice whose card opens `open`: the place that says more
/// about what happened.
pub fn notify_opening(
    kind: ShellNoticeKindV1,
    text: &str,
    open: crate::ui::shell::ShellNoticeOpenV1,
) {
    let notice = ShellNoticeV1::new(kind, text, crate::orchestrator::monotonic_ms()).opening(open);
    let mut feed = FEED.lock();
    announce(&mut feed.snapshot, notice);
    feed.last_sample_ms = 0;
}

/// The one place every notice goes through: the bar shows it, and the
/// messages keep it when the bar has moved on.
fn announce(snapshot: &mut ShellSnapshotV1, notice: ShellNoticeV1) {
    shell::record_shell_message(notice);
    crate::ui::shell_toast::announce(notice);
    snapshot.notices = snapshot.notices.pushed(notice);
    snapshot.messages =
        shell::with_shell_messages(|messages| messages.len()).min(usize::from(u16::MAX)) as u16;
}

/// Takes the notices off the bar. The messages keep them.
pub fn clear_notices() {
    let mut feed = FEED.lock();
    feed.snapshot.notices = crate::ui::shell::ShellNoticesV1::EMPTY;
    feed.last_sample_ms = 0;
}

/// The kept notices, newest first.
pub fn notices() -> crate::ui::shell::ShellNoticesV1 {
    FEED.lock().snapshot.notices
}

/// Moves the tab of window `tab` to where the tab of `before` stands
/// (`None`: to the end of the row), and has the shell drawn again.
pub fn move_tab(tab: u16, before: Option<u16>) {
    let mut feed = FEED.lock();
    feed.snapshot.tab_order = crate::ui::shell::shell_tab_order_moved(&feed.snapshot, tab, before);
    feed.last_sample_ms = 0;
}

/// Puts the tabs of `first` before the others, in that order. Ids that are
/// not listed yet keep their place for the sample that lists them.
pub fn order_tabs(first: impl Iterator<Item = u16>) {
    let mut feed = FEED.lock();
    let before = feed.snapshot.tab_order;
    let mut order = [0u16; SHELL_MAX_WINDOWS];
    let mut n = 0;
    for id in first.chain(before) {
        if id != 0 && n < order.len() && !order[..n].contains(&id) {
            order[n] = id;
            n += 1;
        }
    }
    feed.snapshot.tab_order = order;
    feed.last_sample_ms = 0;
}

/// Makes the next shell tick sample and refresh without waiting for the
/// one-second interval, for example after the composition changed.
pub fn request_refresh() {
    FEED.lock().last_sample_ms = 0;
}

/// The updates view shows something new (`number`), and whether an update
/// waits.
pub fn note_updates(number: Option<u32>, waits: bool) {
    let mut feed = FEED.lock();
    let snap = &mut feed.snapshot;
    let now = (number.unwrap_or(snap.updates), waits);
    if now != (snap.updates, snap.update_waits) {
        (snap.updates, snap.update_waits) = now;
        feed.last_sample_ms = 0;
    }
}

/// The boot steps the display has timed so far.
pub fn startup() -> ShellStartupV1 {
    use crate::ui::startup_phase as phase;
    let seen = phase::startup_first_seen_ms();
    let base = phase::boot_base_ms();
    ShellStartupV1 {
        at_ms: [
            phase::PHASE_FRAMEBUFFER_READY,
            phase::PHASE_FIRST_PAINT,
            phase::PHASE_INTERACTIVE_READY,
            phase::PHASE_INPUT_READY,
            phase::PHASE_GPU_READY,
            phase::PHASE_STORAGE_QUEUED,
            phase::PHASE_READY,
        ]
        // Zero stays "not reached"; the first step of a restart is not.
        .map(|id| phase::since_boot_ms(seen[id as usize], base)),
    }
}

/// Records the cost of the shell refresh that just ran; shown next tick.
pub fn note_refresh(cost_us: u32, dirty_px: usize, total_px: usize) {
    let permille = if total_px == 0 {
        0
    } else {
        (dirty_px.saturating_mul(1000) / total_px).min(1000) as u16
    };
    let mut feed = FEED.lock();
    feed.snapshot.refresh_us = cost_us;
    feed.snapshot.refresh_permille = permille;
}

/// Records how an animation ran: `slide` for a move of the layout, else the
/// motion of changed values. `frames` were drawn over `ms` milliseconds.
pub fn note_pace(slide: bool, frames: u16, ms: u64) {
    let pace = crate::ui::shell::ShellPaceV1 {
        frames,
        ms: ms.min(u16::MAX as u64) as u16,
    };
    let mut feed = FEED.lock();
    if slide {
        feed.snapshot.slide_pace = pace;
    } else {
        feed.snapshot.value_pace = pace;
    }
}

/// Records how the arrival or leaving of a window ran: `frames` drawn over
/// `ms` milliseconds.
pub fn note_fx_pace(frames: u16, ms: u64) {
    FEED.lock().snapshot.fx_pace = crate::ui::shell::ShellPaceV1 {
        frames,
        ms: ms.min(u16::MAX as u64) as u16,
    };
}

/// Counters sampled at the two boundaries of the same animation. The
/// compositor timers cover its work before, and inside, the present call.
pub struct AnimationTiming(abi::klog2::KlogDawnAnimationTimingV1);

static LAST_ANIMATION: Mutex<[Option<abi::klog2::KlogDawnAnimationTimingV1>; 5]> =
    Mutex::new([None; 5]);

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum AnimationKind {
    Boot = 1,
    Replay,
    Enter,
    Leave,
    Values,
}

impl AnimationTiming {
    pub fn begin(kind: AnimationKind) -> Self {
        let (flush_2d, flush_virgl) = crate::drivers::virtio_gpu::completed_scanout_flushes();
        let (compose_us, present_call_us) = crate::ui::runtime::compositor_time_totals();
        Self(abi::klog2::KlogDawnAnimationTimingV1 {
            start_ticks: crate::ui::runtime::rdtsc(),
            counter_hz: crate::drivers::framebuffer::hud_tsc_hz(),
            flush_2d,
            flush_virgl,
            compose_us,
            present_call_us,
            kind: kind as u32,
            ..Default::default()
        })
    }

    pub fn painted(&mut self, start: u64, restored: u64, grain: crate::ui::shell::GrainTiming) {
        let total = crate::ui::runtime::rdtsc().saturating_sub(restored);
        self.0.drawn += 1;
        self.0.restore_ticks += restored.saturating_sub(start);
        self.0.compute_ticks += grain.compute_ticks;
        self.0.raster_ticks += grain.paint_ticks;
        self.0.painted_spots += grain.spots;
        self.0.other_paint_ticks += total.saturating_sub(grain.compute_ticks + grain.paint_ticks);
    }

    pub fn finish(&self, whole: bool) {
        let mut row = self.0;
        row.end_ticks = crate::ui::runtime::rdtsc();
        let (two_d, virgl) = crate::drivers::virtio_gpu::completed_scanout_flushes();
        let (compose, present) = crate::ui::runtime::compositor_time_totals();
        row.flush_2d = two_d.wrapping_sub(row.flush_2d);
        row.flush_virgl = virgl.wrapping_sub(row.flush_virgl);
        row.compose_us = compose.wrapping_sub(row.compose_us);
        row.present_call_us = present.wrapping_sub(row.present_call_us);
        row.ran_whole = u32::from(whole);
        LAST_ANIMATION.lock()[row.kind as usize - 1] = Some(row);
        crate::trace::klog2::emit_dawn_animation_timing(&row);
    }
}

pub fn animation_timings() -> [Option<abi::klog2::KlogDawnAnimationTimingV1>; 5] {
    *LAST_ANIMATION.lock()
}

pub fn dedicated_terminal_window() -> bool {
    FEED.lock().dedicated_terminal_window
}

fn push(series: &mut [u16; SHELL_HISTORY_LEN], value: u64) {
    series.copy_within(1.., 0);
    series[SHELL_HISTORY_LEN - 1] = value.min(u16::MAX as u64) as u16;
}

fn per_second(delta: u64, elapsed_ms: u64) -> u64 {
    if elapsed_ms == 0 {
        0
    } else {
        delta.saturating_mul(1_000) / elapsed_ms
    }
}

fn desktop_disk(disk: crate::storage::persistence::Disk) -> ShellDiskV1 {
    use crate::storage::persistence::Disk;
    match disk {
        Disk::NoChannel => ShellDiskV1::NoChannel,
        Disk::Unattached => ShellDiskV1::Unattached,
        Disk::Attached => ShellDiskV1::Attached,
        Disk::Present => ShellDiskV1::Present,
        Disk::Absent => ShellDiskV1::Absent,
        Disk::Full => ShellDiskV1::Full,
        Disk::Failed => ShellDiskV1::Failed,
    }
}

/// The process table, for the list or the open Nexus orbits. Asked for only while
/// the view is shown: the kernel reserves room for its whole table each time.
fn sample_processes() -> Option<u32> {
    let mut entries = alloc::vec::Vec::new();
    entries.try_reserve_exact(PROCESS_ENTRIES).ok()?;
    entries.resize(PROCESS_ENTRIES, abi::proc::ProcStatEntryV1::default());
    let mut header = abi::proc::ProcStatsSnapshotV1::default();
    let count = libos_common::query_proc_stats(&mut header, &mut entries).ok()?;
    if header.version != abi::proc::SNAPSHOT_VERSION_V1
        || header.returned_count as usize != count
        || header.returned_count.checked_add(header.truncated_count)? != header.active_count
        || entries.get(..count)?.iter().any(|row| {
            !abi::proc::exact_pid_identity_is_valid_v1(row.pid)
                || (row.linux_tgid != 0
                    && !abi::proc::exact_pid_identity_is_valid_v1(row.linux_tgid))
                || row.state == abi::proc::ProcStateV1::Unknown
        })
    {
        return None;
    }
    let mut seen = alloc::vec::Vec::new();
    seen.try_reserve_exact(count).ok()?;
    let shares = shell_sources::cpu_usage(&header, &entries[..count]);
    for (index, entry) in entries[..count].iter().enumerate() {
        seen.push(ShellProcessSeenV1 {
            pid: entry.pid,
            group: entry.linux_tgid,
            waiting: entry.state == abi::proc::ProcStateV1::Dormant,
            kind: shell_sources::proc_kind(entry.pid),
            name: shell_sources::proc_label(entry.pid)
                .or_else(|| {
                    let own = crate::runtime::launch_report::name_of(entry.pid)?;
                    shell::ShellNameV1::titled(&own)
                })
                .unwrap_or(shell::ShellNameV1::EMPTY),
            stamp: crate::runtime::launch_report::line_of_pid(entry.pid)
                .and_then(|line| crate::ui::shell_dock::stamp_of(&line)),
            cpu_permille: shares
                .as_ref()
                .and_then(|rows| rows.get(index).copied().flatten()),
        });
    }
    Some(shell::set_shell_processes(ShellProcessListV1::of(
        &seen,
        header.active_count.saturating_sub(count as u32),
    )))
}

/// Whether this machine has a network card and NetworkOS runs to serve it.
fn network(now_ms: u64) -> ShellNetV1 {
    static LOOKED_MS: AtomicU64 = AtomicU64::new(0);
    static ALIVE: AtomicBool = AtomicBool::new(false);
    let looked = LOOKED_MS.load(Ordering::Acquire);
    if looked == 0 || now_ms.saturating_sub(looked) >= NETWORK_LOOK_MS {
        LOOKED_MS.store(now_ms.max(1), Ordering::Release);
        ALIVE.store(
            crate::runtime::tasks::network_service_alive(),
            Ordering::Release,
        );
    }
    ShellNetV1::observed(
        crate::runtime::tasks::bootinfo_has_virtio_net(),
        ALIVE.load(Ordering::Acquire),
    )
}

/// The wall clock in whole seconds; 0 while it has not been set and reads
/// near the epoch: uptime is shown then.
pub fn wall_clock_s() -> u64 {
    kagiroi_compat_rt::clock_realtime()
        .ok()
        .map(|(secs, _)| secs)
        .filter(|secs| *secs >= WALL_CLOCK_MIN_PLAUSIBLE_S)
        .unwrap_or(0)
}

/// Take one sample. `fps` is the compositor's present rate; frame cost is the
/// render time of the last composed frame.
pub fn sample(now_ms: u64, windows: ShellWindowInput, fps: u32) {
    crate::runtime::cpu_usage::sample(now_ms);
    // Gather every external snapshot before taking the feed lock.
    let orch = crate::orchestrator::orchestrator_hud_snapshot();
    let storage_status = crate::storage_bootstrap::storage_bootstrap_status();
    let disk = desktop_disk(crate::storage::persistence::disk_state());
    let gate_open = crate::shell_gate::gate_is_open();
    let hud = crate::drivers::framebuffer::hud_dev_snapshot();
    let sched = ioos::sched::telemetry_snapshot();
    let wl = crate::runtime::tasks::wayland_runtime_snapshot();
    let frame_cost_us = crate::ui::runtime::last_frame_us().0.min(u32::MAX as u64) as u32;
    // Header-only query: no per-process entries are copied. The count changes
    // when a process starts or ends, not with every composed frame, and the
    // kernel walks its process table for each query.
    let (procs_ok, process_count) = {
        use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
        const EVERY_MS: u64 = 250;
        const UNKNOWN: u32 = u32::MAX;
        static NEXT_MS: AtomicU64 = AtomicU64::new(0);
        static COUNT: AtomicU32 = AtomicU32::new(UNKNOWN);
        if now_ms >= NEXT_MS.load(Ordering::Relaxed) {
            NEXT_MS.store(now_ms.saturating_add(EVERY_MS), Ordering::Relaxed);
            let mut procs = abi::proc::ProcStatsSnapshotV1::default();
            let count = if libos_common::query_proc_stats(&mut procs, &mut []).is_ok() {
                procs.active_count.min(UNKNOWN - 1)
            } else {
                UNKNOWN
            };
            COUNT.store(count, Ordering::Relaxed);
        }
        let count = COUNT.load(Ordering::Relaxed);
        (count != UNKNOWN, count)
    };
    let gpu_active = crate::drivers::virtio_gpu::is_active();
    let net = network(now_ms);
    let diagnostics = match crate::log::diagnostics_ring::frame_age_ms() {
        None | Some(None) => ShellPulseV1::Silent,
        Some(Some(age)) => ShellPulseV1::Heard(age),
    };
    let linux_server = shell_sources::linux_server_pid();
    let orch_age_ms = crate::orchestrator::orchestrator_answer_age_ms();
    let (p95_us, worst_us, window) = crate::ui::runtime::input_latency_window();
    let start = shell_sources::start();
    let ui = shell::shell_ui();
    let orbits = ui.view == ShellViewV1::City && ui.spatial.orbiting();
    // A single try_lock before FEED. A missed read is an interruption, not zero traffic.
    let channel = orbits.then(crate::storage::recent_transfers).flatten().map(
        |crate::storage::Transfers {
             generation,
             sent,
             received,
             completed,
             failed,
             not_found,
             inflight,
         }| {
            shell::spatial::wires::Tally {
                generation,
                sent,
                received,
                completed,
                failed,
                not_found,
                inflight,
            }
        },
    );
    let looked_at = shell::ShellSystemPageV1::of(&ui).is_some()
        || ui.bar.open == Some(shell::ShellBarSignV1::Work);
    let process_list = (looked_at || orbits).then(sample_processes).flatten();
    if orbits && process_list.is_none() {
        // Discard the old targets for keyboard navigation as well.
        shell::set_shell_processes(ShellProcessListV1::EMPTY);
    }
    let input_devices = crate::drivers::virtio_input::debug_snapshot()
        .dev_count
        .min(u8::MAX as u32) as u8;
    let wall_clock_s = wall_clock_s();
    let machine = shell_sources::machine();
    let busy = shell_sources::busy();

    let mut feed = FEED.lock();
    let elapsed = if feed.last_sample_ms == 0 {
        0
    } else {
        now_ms.wrapping_sub(feed.last_sample_ms)
    };
    // True from the second sample on: there is a window list to compare with.
    let sampled_before = feed.first_sample_ms != 0;
    if feed.first_sample_ms == 0 {
        feed.first_sample_ms = now_ms.max(1);
    }
    let first_sample_ms = feed.first_sample_ms;
    let faults = sched.map(|t| t.user_page_faults).unwrap_or(0);
    let has_baseline = elapsed > 0;
    let fault_rate = per_second(faults.saturating_sub(feed.last_faults), elapsed);
    let doorbell_rate = per_second(
        hud.doorbell_total.saturating_sub(feed.last_doorbells),
        elapsed,
    );
    feed.last_faults = faults;
    feed.last_doorbells = hud.doorbell_total;
    feed.last_sample_ms = now_ms;
    feed.dedicated_terminal_window = windows.dedicated_terminal_window;

    // An orchestrator that stops answering can start nothing any more, and
    // nothing else on the desktop shows it: said once, and once when it is
    // over. The start is this boot's: after `restart` the counter runs on.
    let booted_ms =
        crate::ui::startup_phase::since_boot_ms(now_ms, crate::ui::startup_phase::boot_base_ms());
    let lost = orch.label() == "no answer" && booted_ms >= ORCH_NEWS_AFTER_MS;
    let was_lost = core::mem::replace(&mut feed.orch_lost, lost);

    let FeedState {
        snapshot: snap,
        rates,
        work_due_ms,
        ..
    } = &mut *feed;
    if lost && !was_lost {
        let text = "アプリの起動が止まっています。開いているアプリはそのまま使えます";
        announce(
            snap,
            ShellNoticeV1::new(ShellNoticeKindV1::Attention, text, now_ms),
        );
    } else if was_lost && !lost {
        let text = "アプリをまた開けるようになりました";
        announce(
            snap,
            ShellNoticeV1::new(ShellNoticeKindV1::Ok, text, now_ms),
        );
    }
    snap.live = true;
    snap.channel = shell::spatial::wires::Observation::read(snap.channel, now_ms, channel);
    snap.uptime_ms = now_ms;
    snap.boot_ms = crate::ui::startup_phase::boot_base_ms();
    snap.wall_clock_s = wall_clock_s;
    snap.work.started(wall_clock_s, snap.since_boot_ms());
    if let Some((cores, memory_mib, free_mib)) = machine {
        snap.work.cores = cores;
        snap.work.memory_mib = memory_mib;
        snap.work.free_mib = free_mib;
    }
    // A sample asked for out of turn stands for no second of its own.
    if let Some(busy) = busy.filter(|_| snap.work.cores > 0 && now_ms >= *work_due_ms) {
        *work_due_ms = now_ms.saturating_add(WORK_EVERY_MS);
        snap.work.push(busy);
    }
    snap.orch_label = orch.label();
    snap.orch_age_ms = orch_age_ms;
    // The storage the desktop saves to: the named-file channel when this
    // boot projected it, the legacy root file system bootstrap otherwise.
    snap.storage_label = crate::ui::shell::shell_storage_label(
        disk,
        crate::storage_bootstrap::storage_bootstrap_status_label(storage_status),
    );
    snap.gate_open = gate_open;
    snap.net = net;
    snap.diagnostics = diagnostics;
    snap.linux = if linux_server == 0 {
        ShellLinuxV1::Unbound
    } else {
        ShellLinuxV1::Bound
    };
    snap.input_latency = ShellInputLatencyV1 {
        p95_us,
        worst_us,
        window: window.min(usize::from(u16::MAX)) as u16,
    };
    snap.start = start;
    if let Some(number) = process_list {
        snap.process_list = number;
    } else if orbits {
        // A failed query must not keep a vanished PID on the flight deck.
        snap.process_list = 0;
    }
    snap.fps = fps.min(u16::MAX as u32) as u16;
    snap.frame_us = frame_cost_us;
    snap.gpu_active = gpu_active;
    let selection = crate::ui::compositor::dawn_renderer_selection();
    snap.renderer_label = (selection.backend != 0).then(|| selection.backend_name());
    snap.renderer_fallback = (selection.fallback != 0).then(|| selection.reason_name());
    snap.input_devices = input_devices;
    if has_baseline {
        push(&mut snap.faults_per_s, fault_rate);
        push(&mut snap.doorbells_per_s, doorbell_rate);
        push(&mut snap.frame_us_hist, frame_cost_us as u64);
        snap.history_len = snap
            .history_len
            .saturating_add(1)
            .min(SHELL_HISTORY_LEN as u8);
    }
    snap.page_faults = faults;
    if procs_ok {
        snap.process_count = process_count;
    }
    snap.caps_total = hud.caps_total;
    snap.lease_known = hud.lease_known;
    snap.lease_active = hud.lease_active;
    snap.lease_revoking = hud.lease_revoking;
    snap.lease_revoked = hud.lease_revoked;
    snap.doorbell_total = hud.doorbell_total;
    // After the totals are in the snapshot. Telemetry that did not answer
    // read no faults, which is not a count of zero.
    let totals = ShellValueSourceV1::TOTALS.map(|source| match source {
        ShellValueSourceV1::PageFaults if sched.is_none() => None,
        source => u64::try_from(source.raw(snap)).ok(),
    });
    snap.rates = rates.sample(now_ms, totals);
    snap.wayland_listener_ready = wl.listener_ready;
    snap.wayland_clients = wl.total_clients;
    snap.wayland_surfaces = wl.total_surfaces;
    snap.wayland_toplevels = wl.total_toplevels;
    // Windows that came or went since the last sample are announced. The
    // first sample has nothing to compare with: what is open then is not news.
    // On a desk it never is: the dock shows what is open where it was opened.
    if sampled_before && !ui.desk {
        let before = &snap.windows[..(snap.window_count as usize).min(SHELL_MAX_WINDOWS)];
        let after = &windows.windows[..windows.count.min(SHELL_MAX_WINDOWS)];
        for notice in crate::ui::shell::shell_window_notices(before, after, now_ms) {
            announce(snap, notice);
        }
    }
    snap.windows = windows.windows;
    snap.window_count = windows.count.min(SHELL_MAX_WINDOWS) as u8;
    // The tabs keep their order: a window that is still open stays where
    // its tab stood, a new one goes to the end, and a closed one drops out.
    let listed = &snap.windows[..snap.window_count as usize];
    let mut order = [0u16; SHELL_MAX_WINDOWS];
    let mut n = 0;
    let known = snap
        .tab_order
        .into_iter()
        .filter(|id| *id != 0 && listed.iter().any(|window| window.id == *id));
    let new = listed
        .iter()
        .map(|window| window.id)
        .filter(|id| !snap.tab_order.contains(id));
    for id in known.chain(new) {
        if n < order.len() {
            order[n] = id;
            n += 1;
        }
    }
    snap.tab_order = order;

    // Boot milestones, oldest first, timed from this boot's start (the
    // counter runs on across `restart`). Zero means "not reached yet".
    let base = crate::ui::startup_phase::boot_base_ms();
    let since = |at_ms| crate::ui::startup_phase::since_boot_ms(at_ms, base);
    let milestones: [(&'static str, u64); 5] = [
        ("desktop", since(first_sample_ms)),
        ("wayland", since(wl.ready_set_ms)),
        ("client", since(wl.first_attach_ms)),
        ("toplevel", since(wl.first_toplevel_ms)),
        ("mapped", since(wl.first_map_ms)),
    ];
    let mut events = [ShellEventV1::EMPTY; SHELL_MAX_EVENTS];
    let mut count = 0usize;
    for (label, at_ms) in milestones {
        if at_ms != 0 && count < events.len() {
            events[count] = ShellEventV1 { label, at_ms };
            count += 1;
        }
    }
    events[..count].sort_unstable_by_key(|e| e.at_ms);
    snap.events = events;
    snap.event_count = count as u8;

    // Last, so that the programs see this sample's values.
    let cfg = shell::shell_config();
    snap.programs = crate::ui::shell_programs::sample(&cfg, snap);
    shell::note_shell_programs(&cfg, &snap.programs);
}
