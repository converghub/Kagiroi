//! Plain-data view of the running system that the shell renders.

use super::custom::ShellNameV1;
use super::format::ShellText;
use super::input_line::ShellInputV1;
use super::mac::ShellMacV1;
use super::notices::ShellNoticesV1;
use super::pointer::ShellUiV1;

pub const SHELL_HISTORY_LEN: usize = 48;
/// The windows the shell lists. The compositor holds no more than these: one
/// that did not fit would be announced as closed while it is open, and there
/// would be no tab to go back to it.
pub const SHELL_MAX_WINDOWS: usize = 16;
pub const SHELL_MAX_EVENTS: usize = 8;
pub const SHELL_STARTUP_STEPS: usize = 7;
/// Custom panels a composition can define; each may have a program.
pub const SHELL_CUSTOM_PANELS: usize = 3;
/// Values of the system that only count up (`ShellValueSourceV1::TOTALS`).
pub const SHELL_TOTALS: usize = 2;
/// Values a custom panel's program can put out.
pub const SHELL_PROGRAM_OUTPUTS: usize = 8;

/// Where the program behind a custom panel stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellProgramStateV1 {
    /// The panel has no program, or it was not sampled yet.
    Off,
    /// `values` are the program's outputs for this sample.
    Ok,
    /// The program's file is not in the shell's file system.
    Missing,
    /// The file is not a program the runtime accepts.
    Refused,
    /// The program trapped or ran out of fuel; it stays stopped.
    Failed,
    /// This build has no runtime for programs.
    Unavailable,
}

/// What the program behind one custom panel put out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellProgramV1 {
    pub state: ShellProgramStateV1,
    pub values: [i64; SHELL_PROGRAM_OUTPUTS],
}

impl ShellProgramV1 {
    pub const OFF: Self = Self {
        state: ShellProgramStateV1::Off,
        values: [0; SHELL_PROGRAM_OUTPUTS],
    };
}

/// How an animation ran: the frames it drew and the time from its first
/// to its last one. Measured, not planned; zero frames means none ran yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPaceV1 {
    pub frames: u16,
    pub ms: u16,
}

impl ShellPaceV1 {
    pub const NONE: Self = Self { frames: 0, ms: 0 };

    /// Frames per second over the animation; `None` when it had fewer than
    /// two frames or no measurable duration.
    pub fn fps(&self) -> Option<u32> {
        (self.frames >= 2 && self.ms > 0)
            .then(|| (u32::from(self.frames) - 1) * 1000 / u32::from(self.ms))
    }
}

/// What is heard of a service that speaks by itself (DiagnosticsOS sends a
/// telemetry frame at least every second).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPulseV1 {
    /// This display has no such service to listen to.
    Absent,
    /// It has sent nothing yet.
    Silent,
    /// Its last word is this many milliseconds old.
    Heard(u64),
}

/// The network as the display knows it: whether this machine has a network
/// card, and whether NetworkOS runs to serve it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellNetV1 {
    /// Not known here.
    Unknown,
    /// The machine was started without a network card.
    NoCard,
    /// A card is there and NetworkOS is not.
    Stopped,
    Running,
    /// NetworkOS is running, but this display has no NIC in its own inventory.
    RunningCardUnknown,
}

impl ShellNetV1 {
    pub(crate) fn observed(card_visible: bool, service_alive: bool) -> Self {
        match (card_visible, service_alive) {
            (true, true) => Self::Running,
            (false, true) => Self::RunningCardUnknown,
            (true, false) => Self::Stopped,
            (false, false) => Self::NoCard,
        }
    }
}

/// Who runs programs made for Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellLinuxV1 {
    /// Not known here.
    Unknown,
    /// No compatibility server is bound: such programs can not start.
    Unbound,
    Bound,
}

/// How long input took to show, measured: from the last input before a
/// frame to the end of that frame. Earlier inputs of the same frame are not
/// in it, and neither is the time the host takes to put the frame on glass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellInputLatencyV1 {
    /// The 95th percentile and the worst of `window`.
    pub p95_us: u32,
    pub worst_us: u32,
    /// How many of the last measurements the two are of.
    pub window: u16,
}

impl ShellInputLatencyV1 {
    /// Nothing was measured yet.
    pub const NONE: Self = Self {
        p95_us: 0,
        worst_us: 0,
        window: 0,
    };
}

/// Programs and notes the Start panel can name.
pub const SHELL_START_PROGRAMS: usize = 6;
pub const SHELL_START_NOTES: usize = 3;

/// A note the Start panel offers: which one, and what it is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellNoteV1 {
    pub id: u16,
    title: ShellText,
}

impl ShellNoteV1 {
    pub const EMPTY: Self = Self {
        id: 0,
        title: ShellText::EMPTY,
    };

    pub fn new(id: u16, title: &str) -> Self {
        Self {
            id,
            title: super::format::plain(title),
        }
    }

    pub fn title(&self) -> &str {
        self.title.as_str()
    }
}

/// The names the Start panel shows; what opens behind a program is the
/// caller's (`ShellIoV1::Program`). An empty name ends a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellStartV1 {
    pub programs: [ShellNameV1; SHELL_START_PROGRAMS],
    pub notes: [ShellNoteV1; SHELL_START_NOTES],
    /// This desktop keeps notes: there is a Memo window to write them in.
    pub memo: bool,
    /// What was open before the restart and is not opened again yet.
    pub again: ShellNameV1,
}

impl ShellStartV1 {
    pub const EMPTY: Self = Self {
        programs: [ShellNameV1::EMPTY; SHELL_START_PROGRAMS],
        notes: [ShellNoteV1::EMPTY; SHELL_START_NOTES],
        memo: false,
        again: ShellNameV1::EMPTY,
    };
}

/// What the desktop knows of the disk it saves to: StorageOS's named-file
/// channel, which the native boot projects to DisplayOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellDiskV1 {
    /// This boot has no such channel; the legacy root file system bootstrap
    /// is the storage there.
    NoChannel,
    /// StorageOS has not attached the channel yet.
    Unattached,
    /// Attached; StorageOS has answered no request yet.
    Attached,
    /// StorageOS answered from a disk.
    Present,
    /// StorageOS answered that this run has no disk.
    Absent,
    /// The disk had no room for a save.
    Full,
    /// A request failed on the disk, its outcome is unknown, or the channel
    /// left service.
    Failed,
}

/// The Storage row's text. With the channel it says what StorageOS
/// answered; without it, what the legacy bootstrap reached.
pub fn shell_storage_label(disk: ShellDiskV1, legacy: &'static str) -> &'static str {
    match disk {
        ShellDiskV1::NoChannel => match legacy {
            "no_device" => "no disk",
            // The root file system is mounted.
            "ready" => "mounted",
            other => other,
        },
        ShellDiskV1::Unattached => "starting",
        ShellDiskV1::Attached => "waiting",
        ShellDiskV1::Present => "mounted",
        ShellDiskV1::Absent => "no disk",
        ShellDiskV1::Full => "full",
        ShellDiskV1::Failed => "error",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellWindowV1 {
    pub id: u16,
    pub title: &'static str,
    pub focused: bool,
    pub visible: bool,
    pub external: bool,
    /// The window is a tile of the work area: it fills it and follows it.
    pub tiled: bool,
}

impl ShellWindowV1 {
    pub const EMPTY: Self = Self {
        id: 0,
        title: "",
        focused: false,
        visible: false,
        external: false,
        tiled: false,
    };
}

/// How busy the machine is, as far as it is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellWorkV1 {
    /// Processors that programs run on; zero while that is not known.
    pub cores: u8,
    /// How busy they were in each of the last seconds, in thousandths of all
    /// of them together, the newest last. The last `len` of them count.
    busy: [u16; SHELL_HISTORY_LEN],
    len: u8,
    /// Where the newest second stands on a dial of a minute.
    second: u8,
    /// Memory there is for programs, and how much of it nobody has, in MiB;
    /// zero while that is not known.
    pub memory_mib: u32,
    pub free_mib: u32,
    /// When the machine was started, in seconds since 1970; zero while its
    /// clock is not set.
    pub started_s: u64,
}

impl ShellWorkV1 {
    pub const UNKNOWN: Self = Self {
        cores: 0,
        busy: [0; SHELL_HISTORY_LEN],
        len: 0,
        second: 0,
        memory_mib: 0,
        free_mib: 0,
        started_s: 0,
    };

    /// The clock says `now_s` (zero: it is not set), `since_ms` after the
    /// start. Both count whole seconds on their own, so that their
    /// difference goes to and fro by one: that is no other start.
    pub fn started(&mut self, now_s: u64, since_ms: u64) {
        let at = match now_s {
            0 => 0,
            now => now.saturating_sub(since_ms / 1000),
        };
        if at == 0 || self.started_s.abs_diff(at) > 1 {
            self.started_s = at;
        }
    }

    /// One more second, in which programs ran for `core_permille`
    /// thousandths of one processor, all together.
    pub fn push(&mut self, core_permille: u32) {
        let of_all = core_permille / u32::from(self.cores.max(1));
        self.busy.rotate_left(1);
        self.busy[SHELL_HISTORY_LEN - 1] = of_all.min(1000) as u16;
        self.len = (self.len + 1).min(SHELL_HISTORY_LEN as u8);
        self.second = (self.second + 1) % super::system::DIAL as u8;
    }

    /// How busy the processors were in the last second, in thousandths;
    /// `None` until that was measured.
    pub fn busy(&self) -> Option<u16> {
        (self.len > 0).then(|| self.busy[SHELL_HISTORY_LEN - 1])
    }

    /// What was measured, a second each, the newest last.
    pub(super) fn last(&self) -> &[u16] {
        &self.busy[SHELL_HISTORY_LEN - usize::from(self.len)..]
    }

    /// Where the newest second stands on the dial.
    pub(super) fn newest(&self) -> usize {
        usize::from(self.second)
    }

    /// The second that stands at `at` on the dial: how many seconds ago it
    /// was and how busy.
    pub(super) fn at(&self, at: usize) -> Option<(usize, u16)> {
        let dial = super::system::DIAL;
        let age = (self.newest() + dial - at % dial) % dial;
        (age < usize::from(self.len)).then(|| (age, self.busy[SHELL_HISTORY_LEN - 1 - age]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellEventV1 {
    pub label: &'static str,
    pub at_ms: u64,
}

impl ShellEventV1 {
    pub const EMPTY: Self = Self {
        label: "",
        at_ms: 0,
    };
}

/// The steps of the boot that the display can time, in the order they are
/// reached. `at_ms` is milliseconds since power on; zero means not reached.
/// Everything before the first step (firmware, kernel, orchestrator) happens
/// before the display exists and shows only as the time of that first step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellStartupV1 {
    pub at_ms: [u64; SHELL_STARTUP_STEPS],
}

impl ShellStartupV1 {
    pub const EMPTY: Self = Self {
        at_ms: [0; SHELL_STARTUP_STEPS],
    };
    pub const LABELS: [&'static str; SHELL_STARTUP_STEPS] = [
        "画面",
        "描画",
        "シェル",
        "入力",
        "GPU",
        "ディスク",
        "準備完了",
    ];
    pub const STEP_GPU: usize = 4;
    pub const STEP_READY: usize = SHELL_STARTUP_STEPS - 1;

    pub fn reached(&self, step: usize) -> bool {
        self.at_ms.get(step).is_some_and(|at| *at != 0)
    }

    pub fn ready_ms(&self) -> Option<u64> {
        Some(self.at_ms[Self::STEP_READY]).filter(|at| *at != 0)
    }
}

/// The terminal's lines as its scrollbar shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellTermLinesV1 {
    /// Lines that scrolled out of the grid and are kept above it.
    pub kept: u16,
    /// How many lines back from the newest the grid shows; 0 is the end.
    pub back: u16,
    /// Where the search's matches lie (Ctrl+F): of all the rows, kept and
    /// in the grid, cut into `SHELL_FOUND_BUCKETS` even parts, the parts
    /// with a match, the oldest first.
    pub found: [u32; SHELL_FOUND_WORDS],
}

/// Parts the rows are cut into for the scrollbar's matches.
pub const SHELL_FOUND_BUCKETS: usize = 32 * SHELL_FOUND_WORDS;
pub const SHELL_FOUND_WORDS: usize = 8;

impl ShellTermLinesV1 {
    pub const NONE: Self = Self {
        kept: 0,
        back: 0,
        found: [0; SHELL_FOUND_WORDS],
    };

    /// Lines kept and how far back the grid shows them, without matches.
    pub const fn new(kept: u16, back: u16) -> Self {
        Self {
            kept,
            back,
            found: [0; SHELL_FOUND_WORDS],
        }
    }

    /// With the matches at `rows` of `total` rows marked.
    pub fn with_found(mut self, rows: impl IntoIterator<Item = usize>, total: usize) -> Self {
        let total = total.max(1);
        for row in rows {
            let part =
                (row.min(total - 1) * SHELL_FOUND_BUCKETS / total).min(SHELL_FOUND_BUCKETS - 1);
            self.found[part / 32] |= 1 << (part % 32);
        }
        self
    }

    /// Whether a match lies between `from` and `to`, as parts of the whole
    /// (0.0 the oldest row, 1.0 past the newest).
    pub fn found_between(&self, from: f32, to: f32) -> bool {
        if self.found == [0; SHELL_FOUND_WORDS] {
            return false;
        }
        let n = SHELL_FOUND_BUCKETS as f32;
        let a = (from.max(0.0) * n) as usize;
        let b = ((to.min(1.0) * n) as usize)
            .max(a + 1)
            .min(SHELL_FOUND_BUCKETS);
        (a..b).any(|part| self.found[part / 32] & (1 << (part % 32)) != 0)
    }
}

/// Histories are oldest-first; only the trailing `history_len` samples are
/// valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellSnapshotV1 {
    pub live: bool,
    pub uptime_ms: u64,
    /// `uptime_ms` when this boot began: a restart does not set the clock back.
    pub boot_ms: u64,
    /// The clock of motion that is not a change of values: dots that
    /// breathe, a notice arriving, a wave from a press. On the clock of
    /// `uptime_ms`; zero draws everything at rest.
    pub anim_ms: u64,
    /// UTC seconds since the Unix epoch; 0 when no realtime clock is known.
    pub wall_clock_s: u64,
    pub orch_label: &'static str,
    /// How old OrchestratorOS's last answer is; `None` where it was never
    /// heard or is not listened to.
    pub orch_age_ms: Option<u64>,
    pub storage_label: &'static str,
    /// What a person changes in the settings is kept without being asked
    /// for. In a browser it is saved by `shell save`.
    pub keeps: bool,
    pub gate_open: bool,
    pub net: ShellNetV1,
    pub diagnostics: ShellPulseV1,
    pub linux: ShellLinuxV1,
    pub fps: u16,
    pub frame_us: u32,
    pub input_latency: ShellInputLatencyV1,
    /// The virtio-gpu device presents the frames; false means they go to
    /// the boot framebuffer. Frames are drawn on the CPU in both cases.
    pub gpu_active: bool,
    pub renderer_label: Option<&'static str>,
    pub renderer_fallback: Option<&'static str>,
    /// Number of initialized pointer/keyboard devices.
    pub input_devices: u8,
    /// Cost of the previous shell refresh and the share of the surface it
    /// rewrote (per mille), so the 1 Hz update's footprint stays visible.
    pub refresh_us: u32,
    pub refresh_permille: u16,
    pub history_len: u8,
    pub faults_per_s: [u16; SHELL_HISTORY_LEN],
    pub frame_us_hist: [u16; SHELL_HISTORY_LEN],
    pub doorbells_per_s: [u16; SHELL_HISTORY_LEN],
    pub page_faults: u64,
    /// What each of `ShellValueSourceV1::TOTALS` grew by per second between
    /// the last two samples (`ShellRateMeterV1`); `None` until there are two
    /// to compare.
    pub rates: [Option<u64>; SHELL_TOTALS],
    pub process_count: u32,
    pub caps_total: u32,
    /// This machine answers questions about leases; without it the three
    /// counts mean nothing and are not shown.
    pub lease_known: bool,
    pub lease_active: u32,
    pub lease_revoking: u32,
    pub lease_revoked: u32,
    pub doorbell_total: u64,
    pub wayland_listener_ready: bool,
    pub wayland_clients: u32,
    pub wayland_surfaces: u32,
    pub wayland_toplevels: u32,
    pub window_count: u8,
    pub windows: [ShellWindowV1; SHELL_MAX_WINDOWS],
    /// The ids of the windows in the order of their tabs; zero ends the
    /// list. `windows` is front-most first and changes with the keyboard,
    /// this order only when the user moves a tab. A window that is not
    /// named here has its tab after the named ones.
    pub tab_order: [u16; SHELL_MAX_WINDOWS],
    pub event_count: u8,
    pub events: [ShellEventV1; SHELL_MAX_EVENTS],
    /// What happened lately that the user should hear of, newest first.
    pub notices: ShellNoticesV1,
    pub startup: ShellStartupV1,
    /// What the Start panel offers beside the shell's own.
    pub start: ShellStartV1,
    /// Moves on with every new list of processes (`processes.rs`); zero
    /// until the first.
    pub process_list: u32,
    /// The number of what the updates view shows (`updates.rs`); zero until
    /// it was gathered once.
    pub updates: u32,
    /// An update waits for the person's word.
    pub update_waits: bool,
    /// How busy the processors are and how much memory is taken.
    pub work: ShellWorkV1,
    /// Snapshot of just the DisplayOS end of the storage channel.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) channel: Option<super::spatial::wires::Observation>,
    /// Messages kept since the boot (`history.rs`).
    pub messages: u16,
    /// Outputs of the custom panels' programs, by custom panel slot.
    pub programs: [ShellProgramV1; SHELL_CUSTOM_PANELS],
    /// Where the pointer is on the shell and what it holds.
    pub ui: ShellUiV1,
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    pub reader: super::reader_model::Report,
    /// The terminal's kept lines and how far back it shows them.
    pub term_lines: ShellTermLinesV1,
    /// The text that has the keyboard: its Japanese mode and candidates, and
    /// a line of its own (the history search, the pager).
    pub input: ShellInputV1,
    pub unsaved_notes: bool,
    /// How the last motion of changed values and the last move of the
    /// layout ran.
    pub value_pace: ShellPaceV1,
    pub slide_pace: ShellPaceV1,
    /// How the last arrival or leaving of a window ran.
    pub fx_pace: ShellPaceV1,
    /// What the Mac's work server recorded, as far as this desktop was told.
    pub mac: ShellMacV1,
}

impl ShellSnapshotV1 {
    pub const EMPTY: Self = Self {
        live: false,
        uptime_ms: 0,
        boot_ms: 0,
        anim_ms: 0,
        wall_clock_s: 0,
        orch_label: "--",
        orch_age_ms: None,
        storage_label: "--",
        keeps: true,
        gate_open: false,
        net: ShellNetV1::Unknown,
        diagnostics: ShellPulseV1::Absent,
        linux: ShellLinuxV1::Unknown,
        fps: 0,
        frame_us: 0,
        input_latency: ShellInputLatencyV1::NONE,
        gpu_active: false,
        renderer_label: None,
        renderer_fallback: None,
        input_devices: 0,
        refresh_us: 0,
        refresh_permille: 0,
        history_len: 0,
        faults_per_s: [0; SHELL_HISTORY_LEN],
        frame_us_hist: [0; SHELL_HISTORY_LEN],
        doorbells_per_s: [0; SHELL_HISTORY_LEN],
        page_faults: 0,
        rates: [None; SHELL_TOTALS],
        process_count: 0,
        caps_total: 0,
        lease_known: false,
        lease_active: 0,
        lease_revoking: 0,
        lease_revoked: 0,
        doorbell_total: 0,
        wayland_listener_ready: false,
        wayland_clients: 0,
        wayland_surfaces: 0,
        wayland_toplevels: 0,
        window_count: 0,
        windows: [ShellWindowV1::EMPTY; SHELL_MAX_WINDOWS],
        tab_order: [0; SHELL_MAX_WINDOWS],
        event_count: 0,
        events: [ShellEventV1::EMPTY; SHELL_MAX_EVENTS],
        notices: ShellNoticesV1::EMPTY,
        startup: ShellStartupV1::EMPTY,
        start: ShellStartV1::EMPTY,
        process_list: 0,
        updates: 0,
        update_waits: false,
        work: ShellWorkV1::UNKNOWN,
        #[cfg(not(target_arch = "wasm32"))]
        channel: None,
        messages: 0,
        programs: [ShellProgramV1::OFF; SHELL_CUSTOM_PANELS],
        ui: ShellUiV1::REST,
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        reader: super::reader_model::Report::EMPTY,
        term_lines: ShellTermLinesV1::NONE,
        input: ShellInputV1::EMPTY,
        unsaved_notes: false,
        value_pace: ShellPaceV1::NONE,
        slide_pace: ShellPaceV1::NONE,
        fx_pace: ShellPaceV1::NONE,
        mac: ShellMacV1::OFF,
    };

    /// Milliseconds since this boot began.
    pub(crate) const fn since_boot_ms(&self) -> u64 {
        self.uptime_ms.saturating_sub(self.boot_ms)
    }

    pub(super) fn history<'a>(&self, series: &'a [u16; SHELL_HISTORY_LEN]) -> &'a [u16] {
        let n = (self.history_len as usize).min(SHELL_HISTORY_LEN);
        &series[SHELL_HISTORY_LEN - n..]
    }
}
