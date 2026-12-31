//! What each part of the shell shows. Every part has a static layer (drawn
//! once into the cached base) and a value layer that reads the snapshot.

use super::bar;
use super::boot;
use super::config::{SHELL_PANEL_KIND_COUNT, ShellPanelKindV1};
use super::custom::{SHELL_CUSTOM_VALUES, ShellCustomPanelV1};
use super::dots::{self, Share, Shares, Stir};
use super::format::{self, ShellText};
use super::home;
use super::input_line;
use super::keys;
use core::fmt::Write as _;

use super::layout::{CARD_HEAD_H, CUSTOM_CHART_H, ShellLayoutV1, ShellRect, TOP_H, VALUE_ROW_H};
use super::mac;
use super::motion;
use super::notices::{self, ShellNoticeKindV1};
use super::paint::{self, Rgb, Surface};
use super::pointer::{self, CardUi, EDGE, ShellGripPhaseV1, ShellHitV1, ShellToolV1, ShellViewV1};
use super::snapshot::{
    SHELL_STARTUP_STEPS, ShellLinuxV1, ShellNetV1, ShellProgramStateV1, ShellProgramV1,
    ShellPulseV1, ShellSnapshotV1, ShellStartupV1,
};
use super::start;
use super::theme::ShellThemeV1;
use super::views;
use super::widgets::{self, GripLook, Icon, Touch};

pub(super) const SERVICE_COUNT: usize = 8;
/// Eight services take the height seven rows of `ROW_H` take, so a saved
/// column that lists the panel keeps room for what is under it.
pub(super) const SERVICE_ROW_H: i32 = 21;
pub(super) const ROW_H: i32 = 24;
pub(super) const WINDOW_ROWS: usize = 3;
pub(super) const STARTUP_ROWS: usize = SHELL_STARTUP_STEPS;
pub(super) const STARTUP_ROW_H: i32 = 20;
/// The line under the startup timetable that says when the desktop, the
/// Wayland server and the first client and window were up.
pub(super) const STARTUP_EVENTS_H: i32 = 18;

/// Services that are still coming up are not a problem during this window
/// after power on; afterwards a missing one needs attention.
pub(super) const BOOT_GRACE_MS: u64 = 10_000;
/// A service that speaks every second is quiet after this long.
const PULSE_LOST_MS: u64 = 5_000;
/// An age below this is "now": at one sample a second it would only count.
const AGE_NOW_MS: u64 = 3_000;
/// The compositor keeps its own frame under this to stay ahead of input.
pub(super) const INPUT_BUDGET_US: u32 = 4_000;

const STATE_W: i32 = 240;
const CLOCK_W: i32 = 84;
const DESK_STATE_W: i32 = 150;
/// The mark and the title of a desk's bar lead home.
const HOME_PRESS: ShellHitV1 = ShellHitV1::View(ShellViewV1::Home);

pub(super) const REGION_STATE: usize = 0;
pub(super) const REGION_CLOCK: usize = 1;
pub(super) const REGION_STATUS: usize = 2;
pub(super) const REGION_TOOLS: usize = 3;
pub(super) const REGION_RAIL: usize = 4;
pub(super) const REGION_TABS: usize = 5;
/// The work area, while it shows another view than the terminal.
pub(super) const REGION_VIEW: usize = 6;
/// The mark at the left end of the top bar.
pub(super) const REGION_MARK: usize = 7;
/// The frame of the terminal's pane while the work area is split.
pub(super) const REGION_TERMINAL: usize = 8;
/// The terminal's scrollbar, in the margin right of its text.
pub(super) const REGION_SCROLL: usize = 9;
/// The mark of what the Mac recorded, left of the state.
pub(super) const REGION_MAC: usize = 10;
/// The sea of a desk's home, while a wave runs over it.
pub(super) const REGION_SEA: usize = 11;
pub(super) const REGION_PANEL0: usize = 12;
pub(super) const REGION_COUNT: usize = REGION_PANEL0 + SHELL_PANEL_KIND_COUNT;

/// How long a changed value takes to settle.
pub(super) const MOTION_MS: u64 = super::motion::MOVE_MS;
/// How long a notice takes to arrive in the bottom bar.
pub(super) const NOTICE_ARRIVE_MS: u64 = 700;
/// How long the wave from a press runs, and how far it gets.
pub(super) const RIPPLE_MS: u64 = 900;
pub(super) const RIPPLE_REACH: f32 = 300.0;

/// Center and size of the mark in the top bar.
const MARK_CX: i32 = 24;
const MARK_SIZE: i32 = 20;
/// Rows of dots under the values of the lease and counter panels.
pub(super) const METER_ROWS: i32 = 2;
/// Size of a dot of the numbers drawn in dots.
const DIGIT_PITCH: f32 = 4.0;

/// The wave from the last press, while it runs.
fn ripple_of(snap: &ShellSnapshotV1) -> Option<dots::Ripple> {
    let press = snap.ui.ripple.filter(|press| !press.sea)?;
    if snap.anim_ms == 0 || snap.anim_ms < press.at_ms {
        return None;
    }
    let age = (snap.anim_ms - press.at_ms) as f32 / RIPPLE_MS as f32;
    // The press is kept in the surface's pixels; the wave runs in units.
    let scale = super::scale::shell_scale();
    (age < 1.0).then_some(dots::Ripple {
        x: scale.units(i32::from(press.x)) as f32,
        y: scale.units(i32::from(press.y)) as f32,
        age,
        reach: RIPPLE_REACH,
    })
}

/// What moves a field of dots in this snapshot. `front` is how much of a
/// new value shows.
fn stir(snap: &ShellSnapshotV1, front: f32) -> Stir {
    Stir {
        ms: snap.anim_ms,
        front,
        ripple: ripple_of(snap),
    }
}

/// True for a region that moves by itself in this snapshot: its dots
/// breathe, something arrives in it, or a wave passes through it. Such a
/// region is drawn again when the motion clock moves on.
fn region_stirs(layout: &ShellLayoutV1, region: usize, s: &ShellSnapshotV1) -> bool {
    if s.anim_ms == 0 {
        return false;
    }
    let rect = region_rect(layout, region);
    if rect.is_empty() {
        return false;
    }
    if region >= REGION_PANEL0
        && ShellPanelKindV1::ALL
            .get(region - REGION_PANEL0)
            .is_some_and(|kind| grip_moment(s, *kind).is_some())
    {
        return true;
    }
    if region >= REGION_PANEL0
        && let Some(wave) = ripple_of(s)
    {
        let near = ShellRect {
            x: rect.x - RIPPLE_REACH as i32,
            y: rect.y - RIPPLE_REACH as i32,
            w: rect.w + RIPPLE_REACH as i32 * 2,
            h: rect.h + RIPPLE_REACH as i32 * 2,
        };
        if near.contains(wave.x as i32, wave.y as i32) {
            return true;
        }
    }
    match region {
        // A desk where nothing happens stands still, its mark too.
        REGION_MARK => layout.desk.is_none(),
        REGION_VIEW => match layout.view {
            ShellViewV1::City => s.ui.palette.is_none(),
            ShellViewV1::Updates => super::updates::shell_updates_stir(s),
            ShellViewV1::Settings => super::settings::shell_settings_moving(s),
            ShellViewV1::System | ShellViewV1::Processes => super::system::shell_system_moving(s),
            _ => false,
        },
        REGION_MAC => layout.mac && mac::lamp_stirs(s),
        REGION_SEA => {
            s.ui.ripple
                .is_some_and(|press| press.sea && s.anim_ms >= press.at_ms && press.runs(s.anim_ms))
        }
        REGION_STATUS => {
            !s.ui.edit
                && !s.input.speaks()
                && s.notices
                    .newest()
                    .is_some_and(|n| s.anim_ms.saturating_sub(n.at_ms) < NOTICE_ARRIVE_MS + 150)
        }
        _ if region >= REGION_PANEL0 => match ShellPanelKindV1::ALL[region - REGION_PANEL0] {
            ShellPanelKindV1::Services => {
                s.live
                    && service_rows(s)
                        .iter()
                        .any(|row| row.class == ServiceClass::Starting)
            }
            ShellPanelKindV1::Leases => {
                s.live && s.lease_known && s.lease_active + s.lease_revoking + s.lease_revoked > 0
            }
            ShellPanelKindV1::Startup => s.live && s.startup.ready_ms().is_none(),
            ShellPanelKindV1::Frame
            | ShellPanelKindV1::Windows
            | ShellPanelKindV1::Counters
            | ShellPanelKindV1::Start
            | ShellPanelKindV1::Keys
            | ShellPanelKindV1::Custom(_) => false,
        },
        _ => false,
    }
}

/// The step between two snapshots that a frame shows. `t` is 0 at `prev` and
/// 1 at the snapshot being drawn; without `prev` the snapshot is drawn as is.
#[derive(Clone, Copy)]
pub(super) struct Motion<'a> {
    pub(super) prev: Option<&'a ShellSnapshotV1>,
    pub(super) t: f32,
}

impl<'a> Motion<'a> {
    pub(super) const NONE: Self = Self { prev: None, t: 1.0 };

    /// The earlier snapshot and the position as it is, 0..1, while
    /// something moves: for a part that has its own timing.
    pub(super) fn raw(&self) -> Option<(&'a ShellSnapshotV1, f32)> {
        let prev = self.prev?;
        (self.t < 1.0).then(|| (prev, self.t.max(0.0)))
    }

    /// The earlier snapshot and the eased position, while something moves.
    pub(super) fn moving(&self) -> Option<(&'a ShellSnapshotV1, f32)> {
        let prev = self.prev?;
        if self.t >= 1.0 {
            return None;
        }
        let u = 1.0 - self.t.max(0.0);
        Some((prev, 1.0 - u * u * u))
    }
}

/// Regions whose values move when they change. The others switch at once.
pub(super) const fn region_animates(region: usize) -> bool {
    region == REGION_TABS
        || region == REGION_MAC
        || region == REGION_PANEL0 + ShellPanelKindV1::Frame.index()
        || region == REGION_PANEL0 + ShellPanelKindV1::Services.index()
        || region == REGION_PANEL0 + ShellPanelKindV1::Leases.index()
        || region == REGION_PANEL0 + ShellPanelKindV1::Counters.index()
        || (region >= REGION_PANEL0 + ShellPanelKindV1::Custom(0).index() && region < REGION_COUNT)
}

// ---- services ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServiceClass {
    Ok,
    /// Not in use here and not a problem (no network card, CPU rendering).
    Idle,
    Starting,
    Attention,
}

impl ServiceClass {
    /// `live` is the accent of the light the shell stands in.
    pub(super) const fn dot(self, th: &ShellThemeV1, live: Rgb) -> Rgb {
        match self {
            Self::Ok => th.ok,
            Self::Idle => th.ink_dim,
            Self::Starting => live,
            Self::Attention => th.attention,
        }
    }

    pub(super) const fn detail(self, th: &ShellThemeV1, live: Rgb) -> Rgb {
        match self {
            Self::Ok | Self::Idle => th.ink_faint,
            Self::Starting => live,
            Self::Attention => th.attention,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ServiceRow {
    pub(super) name: &'static str,
    pub(super) class: ServiceClass,
    pub(super) detail: ShellText,
    /// What the person can not use while this row is as it is, in the words
    /// the summary lists it with.
    pub(super) off: Option<&'static str>,
}

const SERVICE_NAMES: [&str; SERVICE_COUNT] = [
    "Orchestrator",
    "ストレージ",
    "ネットワーク",
    "診断",
    "Linux プログラム",
    "描画",
    "入力",
    "アプリの窓",
];

/// How long ago something was heard: "たった今", "4 秒前".
fn heard(age_ms: u64) -> ShellText {
    if age_ms < AGE_NOW_MS {
        format::plain("たった今")
    } else {
        format::text(format_args!("{} 秒前", age_ms / 1000))
    }
}

/// The words a service's state is shown in. The snapshot keeps the labels
/// its producers write, which the rules above match on; only what is drawn
/// is in these words. A label without one is shown as it is.
pub(super) fn say(label: &str) -> &str {
    match label {
        "run" | "runtime" => "稼働",
        "waiting" => "待機",
        "waits for storage" => "ストレージ待ち",
        "busy" => "処理中",
        "refused" => "拒否",
        "degraded" => "低下",
        "no answer" => "応答なし",
        "mounted" => "マウント済み",
        "full" => "満杯",
        "error" => "エラー",
        "starting" => "起動中",
        "not attached" => "未接続",
        "no disk" => "ディスクなし",
        "running" => "稼働中",
        "no network card" => "NIC なし",
        "not running" => "停止",
        "not known" => "不明",
        "ready" => "準備完了",
        "no server" => "サーバーなし",
        "down" => "停止",
        "focused" => "選択中",
        "hidden" => "隠れている",
        "shell" => "シェル",
        "app" => "アプリ",
        other => other,
    }
}

pub(super) fn service_rows(s: &ShellSnapshotV1) -> [ServiceRow; SERVICE_COUNT] {
    let row = |i: usize, class: ServiceClass, detail: ShellText| ServiceRow {
        name: SERVICE_NAMES[i],
        class,
        detail,
        off: None,
    };
    if !s.live {
        return core::array::from_fn(|i| row(i, ServiceClass::Idle, format::plain("--")));
    }
    let booting = s.since_boot_ms() < BOOT_GRACE_MS;
    let missing = if booting {
        ServiceClass::Starting
    } else {
        ServiceClass::Attention
    };
    // The orchestrator is up once it answers; it runs once it accepted the
    // report that this boot reached runtime, which it can only be after
    // storage has settled. Up and waiting for storage, or for its answer to
    // the report while that is not overdue, is no fault of its own: storage
    // has its row. A refusal or a failure needs attention at once; any other
    // state (no answer) is starting during the boot and needs attention
    // after it.
    // `busy` is an orchestrator that has not answered for a while and is
    // known to work on a program's start: it does one thing at a time.
    let orch = match s.orch_label {
        "run" | "runtime" | "waiting" | "waits for storage" | "busy" => ServiceClass::Ok,
        "--" => ServiceClass::Idle,
        "refused" | "degraded" => ServiceClass::Attention,
        _ => missing,
    };
    let orch_detail = match s.orch_age_ms {
        Some(age) if matches!(s.orch_label, "run" | "busy" | "no answer") => format::text(
            format_args!("{} \u{b7} {}", say(s.orch_label), heard(age).as_str()),
        ),
        _ => format::plain(say(s.orch_label)),
    };
    // The disk StorageOS answers from is ok; a run without one is idle. A
    // disk that is full or failed needs attention, and so does a channel
    // StorageOS never attached. Anything on its way is starting during the
    // boot. The legacy bootstrap's states (a boot without the channel) are
    // idle once the boot is over, failed or not.
    let storage = match s.storage_label {
        "mounted" => (ServiceClass::Ok, s.storage_label),
        "full" | "error" => (ServiceClass::Attention, s.storage_label),
        "starting" | "waiting" | "cold" | "wait_ns" | "grant_queues" | "detect_device"
        | "mount_root"
            if booting =>
        {
            (ServiceClass::Starting, s.storage_label)
        }
        "starting" => (ServiceClass::Attention, "not attached"),
        _ => (ServiceClass::Idle, s.storage_label),
    };
    let network = match s.net {
        ShellNetV1::Running => (ServiceClass::Ok, "running", None),
        ShellNetV1::RunningCardUnknown => (ServiceClass::Ok, "稼働・NIC 未確認", None),
        ShellNetV1::NoCard => (ServiceClass::Idle, "no network card", Some("ネットワーク")),
        ShellNetV1::Stopped if booting => (ServiceClass::Starting, "starting", None),
        ShellNetV1::Stopped => (ServiceClass::Idle, "not running", Some("ネットワーク")),
        ShellNetV1::Unknown => (ServiceClass::Idle, "not known", None),
    };
    let diagnostics = match s.diagnostics {
        ShellPulseV1::Heard(age) if age < PULSE_LOST_MS => (
            ServiceClass::Ok,
            format::text(format_args!("応答 {}", heard(age).as_str())),
        ),
        ShellPulseV1::Heard(age) => (
            missing,
            format::text(format_args!("{} s 応答なし", age / 1000)),
        ),
        ShellPulseV1::Silent if booting => (missing, format::plain("起動中")),
        ShellPulseV1::Silent => (missing, format::plain("応答なし")),
        ShellPulseV1::Absent => (ServiceClass::Idle, format::plain("この構成には無い")),
    };
    let linux = match s.linux {
        ShellLinuxV1::Bound => (ServiceClass::Ok, "ready", None),
        ShellLinuxV1::Unbound if booting => (ServiceClass::Starting, "starting", None),
        ShellLinuxV1::Unbound => (ServiceClass::Idle, "no server", Some("Linux プログラム")),
        ShellLinuxV1::Unknown => (ServiceClass::Idle, "not known", None),
    };
    let renderer = (
        if s.gpu_active {
            ServiceClass::Ok
        } else {
            ServiceClass::Idle
        },
        format::text(format_args!("{} \u{b7} {} fps", present_path(s), s.fps)),
    );
    // Typed commands wait while the gate is closed, which it is until
    // storage has settled.
    let input = if s.input_devices > 0 && !s.gate_open {
        (
            ServiceClass::Starting,
            format::plain("コマンドはストレージ待ち"),
        )
    } else if s.input_devices > 0 {
        (
            ServiceClass::Ok,
            format::text(format_args!("{} 台", s.input_devices)),
        )
    } else if booting {
        (missing, format::plain("起動中"))
    } else {
        (missing, format::plain("装置なし"))
    };
    let apps = if s.wayland_listener_ready {
        let detail = if s.wayland_clients == 0 {
            format::plain("準備完了")
        } else {
            format::text(format_args!("{} 個", s.wayland_clients))
        };
        (ServiceClass::Ok, detail)
    } else if booting {
        (missing, format::plain("起動中"))
    } else {
        (missing, format::plain("停止"))
    };
    let with_off = |row: ServiceRow, off: Option<&'static str>| ServiceRow { off, ..row };
    [
        row(0, orch, orch_detail),
        with_off(
            row(1, storage.0, format::plain(say(storage.1))),
            (storage.1 == "no disk").then_some("ディスク"),
        ),
        with_off(row(2, network.0, format::plain(say(network.1))), network.2),
        row(3, diagnostics.0, diagnostics.1),
        with_off(row(4, linux.0, format::plain(say(linux.1))), linux.2),
        row(5, renderer.0, renderer.1),
        row(6, input.0, input.1),
        row(7, apps.0, apps.1),
    ]
}

/// How frames reach the screen. Drawing is done on the CPU either way, so
/// this names the path the finished frame takes and not who drew it.
fn present_path(s: &ShellSnapshotV1) -> &'static str {
    if let Some(label) = s.renderer_label {
        return label;
    }
    if s.gpu_active {
        "virtio-gpu"
    } else {
        "framebuffer"
    }
}

/// Overall state in one line: the top bar tag and the status bar message.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Summary {
    pub(super) class: ServiceClass,
    pub(super) tag: ShellText,
    pub(super) message: ShellText,
}

pub(super) fn summary(s: &ShellSnapshotV1) -> Summary {
    if !s.live {
        return Summary {
            class: ServiceClass::Starting,
            tag: format::plain("起動中"),
            message: format::plain("起動中"),
        };
    }
    let rows = service_rows(s);
    let count = |class: ServiceClass| rows.iter().filter(|r| r.class == class).count() as u32;
    let first = |class: ServiceClass| rows.iter().find(|r| r.class == class);
    if let Some(row) = first(ServiceClass::Attention) {
        let n = count(ServiceClass::Attention);
        let tag = if n == 1 {
            format::plain("要対応 1")
        } else {
            format::text(format_args!("要対応 {n}"))
        };
        return Summary {
            class: ServiceClass::Attention,
            tag,
            message: format::text(format_args!("{} {}", row.name, row.detail.as_str())),
        };
    }
    if let Some(row) = first(ServiceClass::Starting) {
        return Summary {
            class: ServiceClass::Starting,
            tag: format::text(format_args!(
                "起動中 \u{b7} 準備完了 {}",
                count(ServiceClass::Ok)
            )),
            message: format::text(format_args!("{}を起動中", format::Named(row.name))),
        };
    }
    // What runs needs no names; what a person would miss does.
    let mut message = ShellText::EMPTY;
    let mut off = rows.iter().filter_map(|row| row.off);
    let _ = match (off.next(), off.next(), off.count()) {
        (None, ..) => write!(message, "すべて動いています"),
        (Some(a), None, _) => write!(message, "{a}なしで動いています"),
        (Some(a), Some(b), 0) => write!(message, "{a}と{b}なしで動いています"),
        (Some(a), Some(b), more) => write!(message, "{a}・{b}ほか {more} つなしで動いています"),
    };
    Summary {
        class: ServiceClass::Ok,
        tag: format::plain("準備完了"),
        message,
    }
}

// ---- regions ----------------------------------------------------------------

pub(super) fn region_rect(layout: &ShellLayoutV1, region: usize) -> ShellRect {
    if layout.cinema {
        return if region == REGION_VIEW {
            ShellRect {
                x: 0,
                y: 0,
                w: layout.w,
                h: layout.h,
            }
        } else {
            ShellRect::EMPTY
        };
    }
    if layout.desk.is_some()
        && let Some(r) = desk_region_rect(layout, region)
    {
        return r;
    }
    let tools = pointer::tools_rect(layout);
    let clock_x = tools.x - 12 - CLOCK_W;
    match region {
        REGION_TOOLS => ShellRect {
            x: tools.x,
            y: 4,
            w: tools.w,
            h: TOP_H - 8,
        },
        // Leave the top bar to the tabs, clock and tools on a narrow screen.
        // tabs_rect also uses this region's left edge as its boundary.
        REGION_STATE if layout.w < 760 => ShellRect {
            x: clock_x,
            ..ShellRect::EMPTY
        },
        REGION_STATE => ShellRect {
            x: clock_x - 12 - STATE_W,
            y: 4,
            w: STATE_W,
            h: TOP_H - 8,
        },
        REGION_CLOCK => ShellRect {
            x: clock_x,
            y: 4,
            w: CLOCK_W + 2,
            h: TOP_H - 8,
        },
        REGION_STATUS => ShellRect {
            x: 0,
            y: layout.status.y + 1,
            w: layout.w,
            h: layout.status.h - 1,
        },
        // One pixel short of the rail's edge, which is the hairline of the
        // static layer.
        REGION_RAIL if !layout.rail.is_empty() => ShellRect {
            w: layout.rail.w - 1,
            ..layout.rail
        },
        // A desk has no rail: there the terminal's page has the sign that
        // closes it, which every other page draws itself.
        REGION_RAIL if layout.view == ShellViewV1::Terminal => {
            views::leave_rect(layout).unwrap_or(ShellRect::EMPTY)
        }
        REGION_RAIL => ShellRect::EMPTY,
        REGION_TABS => views::tabs_region(layout),
        REGION_VIEW if layout.view == ShellViewV1::Home => home::values_rect(layout),
        // Only another view than the terminal draws in the work area. In
        // the terminal view this region is empty, so no refresh ever
        // touches the terminal's text.
        REGION_VIEW if layout.view != ShellViewV1::Terminal => ShellRect {
            x: layout.main.x + 1,
            y: layout.main.y + 1,
            w: layout.main.w - 2,
            h: layout.main.h - 2,
        },
        REGION_VIEW => ShellRect::EMPTY,
        // The whole pane: its border follows the keyboard like a window's.
        // The terminal draws its text again over what a refresh repaints,
        // and this one happens only when the keyboard changes hands.
        REGION_TERMINAL => layout.terminal_frame(),
        // Beside the text, never over it.
        REGION_SCROLL => layout.term_scroll(),
        REGION_MAC => mac::lamp_rect(layout),
        REGION_SEA if layout.desk.is_some() && layout.view == ShellViewV1::Home => {
            home::sea_rect(layout)
        }
        REGION_SEA => ShellRect::EMPTY,
        REGION_MARK => ShellRect {
            x: MARK_CX - MARK_SIZE / 2 - 2,
            y: TOP_H / 2 - MARK_SIZE / 2 - 2,
            w: MARK_SIZE + 4,
            h: MARK_SIZE + 4,
        },
        _ => ShellPanelKindV1::ALL
            .get(region - REGION_PANEL0)
            .and_then(|kind| layout.panel_rect(*kind))
            .unwrap_or(ShellRect::EMPTY),
    }
}

/// `region_rect` for what stands in a desk's bar.
fn desk_region_rect(layout: &ShellLayoutV1, region: usize) -> Option<ShellRect> {
    let in_bar = |x: i32, w: i32| ShellRect {
        x,
        y: 4,
        w: w.max(0),
        h: TOP_H - 8,
    };
    let strip = bar::strip_rect(layout);
    Some(match region {
        REGION_TOOLS => in_bar(strip.x, layout.w - strip.x),
        // The time is one of the signs.
        REGION_CLOCK => ShellRect::EMPTY,
        REGION_STATE if layout.w < 760 => ShellRect {
            x: strip.x,
            ..ShellRect::EMPTY
        },
        // The tag stands there only while it has something to say
        // (`draw_region_values`), and the news keeps the middle of the bar.
        REGION_STATE => in_bar(strip.x - 12 - DESK_STATE_W, DESK_STATE_W),
        REGION_STATUS => {
            let left = views::tabs_region(layout).right() + 12;
            in_bar(left, region_rect(layout, REGION_MAC).x - 12 - left)
        }
        // The light behind the mark is there too.
        REGION_MARK => in_bar(bar::MARK_SEAT.x - 1, bar::MARK_SEAT.w + 2),
        _ => return None,
    })
}

/// Which regions render differently between two snapshots. Each entry
/// compares exactly what that region's value layer reads; for a custom panel
/// that is what its definition in `layout` names.
pub(super) fn region_changes(
    layout: &ShellLayoutV1,
    a: &ShellSnapshotV1,
    b: &ShellSnapshotV1,
) -> [bool; REGION_COUNT] {
    if a.live != b.live {
        return [true; REGION_COUNT];
    }
    let mut out = [false; REGION_COUNT];
    let (sum_a, sum_b) = (summary(a), summary(b));
    out[REGION_STATE] = sum_a.class != sum_b.class || sum_a.tag != sum_b.tag;
    out[REGION_CLOCK] = a.wall_clock_s / 60 != b.wall_clock_s / 60;
    out[REGION_STATUS] = sum_a != sum_b
        || a.uptime_ms / 1000 != b.uptime_ms / 1000
        || a.notices != b.notices
        || a.input != b.input
        || mac::status_state(a) != mac::status_state(b)
        || a.ui.tray() != b.ui.tray()
        || a.ui.touch(ShellHitV1::Notices) != b.ui.touch(ShellHitV1::Notices)
        || views::carry_state(a) != views::carry_state(b);
    out[REGION_TOOLS] = a.ui.tools() != b.ui.tools();
    out[REGION_RAIL] = views::rail_state(a) != views::rail_state(b);
    out[REGION_TABS] = views::tabs_state(a) != views::tabs_state(b);
    // The frame says who has the keyboard, like a window's.
    out[REGION_TERMINAL] = !layout.terminal_frame().is_empty()
        && views::terminal_has_keyboard(a) != views::terminal_has_keyboard(b);
    out[REGION_SCROLL] = scroll_state(layout, a) != scroll_state(layout, b)
        || a.term_lines.found != b.term_lines.found;
    out[REGION_MAC] = layout.mac && mac::lamp_state(a) != mac::lamp_state(b);
    if layout.desk.is_some() {
        out[REGION_RAIL] = a.ui.touch(ShellHitV1::Leave) != b.ui.touch(ShellHitV1::Leave);
        out[REGION_TABS] = views::desk_title(a) != views::desk_title(b)
            || a.ui.touch(HOME_PRESS) != b.ui.touch(HOME_PRESS);
        // Not the seconds since the start: they are nowhere on a desk.
        out[REGION_STATUS] = a.input != b.input;
        out[REGION_TOOLS] = bar::state(layout, a) != bar::state(layout, b);
        out[REGION_MARK] = bar::mark_state(layout, a) != bar::mark_state(layout, b);
    }
    out[REGION_VIEW] = match layout.view {
        ShellViewV1::Home => home::state(layout, a) != home::state(layout, b),
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellViewV1::Reader => a.reader != b.reader || views::view_state(a) != views::view_state(b),
        ShellViewV1::Terminal | ShellViewV1::Tile => false,
        ShellViewV1::City => {
            a.ui.spatial != b.ui.spatial
                || a.process_list != b.process_list
                || a.updates != b.updates
                || (a.uptime_ms / 1000 != b.uptime_ms / 1000
                    && super::updates::shell_updates_stir(b))
                || views::view_state(a) != views::view_state(b)
                || (a.live, a.fps, a.frame_us, a.process_count)
                    != (b.live, b.fps, b.frame_us, b.process_count)
        }
        ShellViewV1::Windows => {
            a.window_count != b.window_count
                || a.windows != b.windows
                || views::view_state(a) != views::view_state(b)
        }
        ShellViewV1::System | ShellViewV1::Processes => super::system::changes(a, b),
        ShellViewV1::Task => {
            a.ui.task != b.ui.task
                || a.mac.facts != b.mac.facts
                || a.mac.lane != b.mac.lane
                || a.mac.hidden != b.mac.hidden
                || a.mac.shown != b.mac.shown
        }
        ShellViewV1::Settings => {
            a.ui.settings != b.ui.settings
                || views::view_state(a) != views::view_state(b)
                || a.wall_clock_s / 60 != b.wall_clock_s / 60
                || a.storage_label != b.storage_label
        }
        // Without motion the seconds of a trial still count.
        ShellViewV1::Updates => {
            a.updates != b.updates
                || a.ui.updates != b.ui.updates
                || views::view_state(a) != views::view_state(b)
                || (a.uptime_ms / 1000 != b.uptime_ms / 1000
                    && super::updates::shell_updates_stir(b))
        }
        // What moves in the parts view by the motion clock alone is drawn
        // again cell by cell (`shell_redraw_parts`), not as a region.
        // So is a sample under a pointer that only moved.
        ShellViewV1::Parts => {
            super::parts::without_pointer(a.ui.parts) != super::parts::without_pointer(b.ui.parts)
                || views::view_state(a) != views::view_state(b)
        }
    };
    let panel = |kind: ShellPanelKindV1| match kind {
        ShellPanelKindV1::Frame => {
            a.fps != b.fps
                || a.frame_us != b.frame_us
                || a.gpu_active != b.gpu_active
                || a.renderer_label != b.renderer_label
                || a.renderer_fallback != b.renderer_fallback
                || a.refresh_us != b.refresh_us
                || a.refresh_permille != b.refresh_permille
                || a.input_latency != b.input_latency
                || a.history(&a.frame_us_hist) != b.history(&b.frame_us_hist)
        }
        ShellPanelKindV1::Services => service_rows(a) != service_rows(b),
        ShellPanelKindV1::Leases => {
            a.lease_known != b.lease_known
                || a.lease_active != b.lease_active
                || a.lease_revoking != b.lease_revoking
                || a.lease_revoked != b.lease_revoked
        }
        ShellPanelKindV1::Windows => {
            a.window_count != b.window_count
                || a.windows != b.windows
                || terminal_row_state(a) != terminal_row_state(b)
        }
        ShellPanelKindV1::Startup => {
            a.startup != b.startup || a.event_count != b.event_count || a.events != b.events
        }
        ShellPanelKindV1::Counters => {
            a.process_count != b.process_count
                || a.caps_total != b.caps_total
                || a.page_faults != b.page_faults
                || a.doorbell_total != b.doorbell_total
        }
        ShellPanelKindV1::Start => {
            start::rows(layout, a) != start::rows(layout, b) || start::state(a) != start::state(b)
        }
        ShellPanelKindV1::Keys => false,
        ShellPanelKindV1::Custom(_) => layout.custom_panel(kind).is_some_and(|panel| {
            let (pa, pb) = (custom_program(kind, a), custom_program(kind, b));
            let tried = tried_by(layout, kind);
            custom_values(panel, a, pa) != custom_values(panel, b, pb)
                || custom_tag(panel, a, pa, tried) != custom_tag(panel, b, pb, tried)
                || panel
                    .chart
                    .is_some_and(|series| series.read(a) != series.read(b))
        }),
    };
    for kind in ShellPanelKindV1::ALL {
        out[REGION_PANEL0 + kind.index()] = panel(kind)
            || a.ui.card(kind) != b.ui.card(kind)
            || grip_moment(a, kind) != grip_moment(b, kind);
    }
    // What moves by itself is drawn again when the motion clock moved on.
    if a.anim_ms != b.anim_ms {
        for (region, flag) in out.iter_mut().enumerate() {
            *flag |= region_stirs(layout, region, a) || region_stirs(layout, region, b);
        }
    }
    out
}

pub(super) fn draw_region_values(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    region: usize,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let r = region_rect(layout, region);
    if r.is_empty() {
        return;
    }
    let live = layout.accent;
    if let Some(desk) = layout.desk
        && region < REGION_PANEL0
    {
        // What stands on the sky itself is drawn in the sky's inks.
        let look = surface.th;
        let on_sky = region != REGION_VIEW || layout.view == ShellViewV1::Home;
        if on_sky {
            surface.th = home::over_sky(&look);
        }
        let drawn = match region {
            REGION_VIEW if on_sky => {
                home::draw(surface, layout, desk, snap);
                true
            }
            REGION_SEA => {
                home::draw_wave(surface, layout, desk, snap);
                true
            }
            REGION_TABS => {
                views::draw_desk_title(surface, r, snap);
                true
            }
            REGION_STATE => {
                if summary(snap).class != ServiceClass::Ok {
                    draw_state(surface, r, snap, live);
                }
                true
            }
            REGION_TOOLS => {
                bar::draw(surface, layout, snap, live);
                true
            }
            REGION_MARK => {
                bar::draw_mark_seat(surface, layout, snap);
                false
            }
            REGION_STATUS => {
                draw_desk_news(surface, r, snap, live);
                true
            }
            REGION_RAIL => {
                surface.th = look;
                views::draw_leave(surface, r, snap.ui.touch(ShellHitV1::Leave));
                true
            }
            // These stand on the sheet and keep its look.
            REGION_TERMINAL | REGION_SCROLL => {
                surface.th = look;
                false
            }
            _ => false,
        };
        if !drawn {
            draw_region(surface, layout, region, (r, snap), motion);
        }
        surface.th = look;
        return;
    }
    draw_region(surface, layout, region, (r, snap), motion);
}

/// What `region`, which stands at `r`, shows of a snapshot.
fn draw_region(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    region: usize,
    (r, snap): (ShellRect, &ShellSnapshotV1),
    motion: Motion<'_>,
) {
    let live = layout.accent;
    match region {
        REGION_STATE => draw_state(surface, r, snap, live),
        REGION_CLOCK => draw_clock(surface, r, snap, layout.utc_offset_min),
        REGION_STATUS if views::carry_state(snap).is_some() => draw_close_band(surface, r, snap),
        REGION_STATUS if snap.ui.edit && !layout.is_compact() && !snap.input.speaks() => {
            draw_tray(surface, layout, r, snap, live)
        }
        REGION_STATUS => draw_status(
            surface,
            r,
            super::layout::shell_status_host_slot(layout),
            status_parts(layout, snap),
            snap,
            live,
        ),
        REGION_TOOLS => draw_tools(surface, layout, snap, live),
        REGION_RAIL => views::draw_rail(surface, layout, snap, live),
        REGION_TABS => views::draw_tabs(surface, layout, snap, motion),
        REGION_TERMINAL => draw_terminal_frame(surface, layout, r, snap),
        REGION_SCROLL => draw_term_scroll(surface, layout, snap),
        REGION_MAC => mac::draw_lamp(surface, layout, r, snap, motion),
        REGION_VIEW => views::draw_view(surface, layout, snap, live),
        REGION_MARK => dots::mark(
            surface,
            (MARK_CX as f32, (TOP_H / 2) as f32),
            MARK_SIZE as f32,
            if layout.desk.is_some() {
                0
            } else {
                snap.anim_ms
            },
            layout.mark,
            1.0,
        ),
        _ => {
            let kind = ShellPanelKindV1::ALL[region - REGION_PANEL0];
            match kind {
                ShellPanelKindV1::Custom(_) => {
                    if let Some(panel) = layout.custom_panel(kind) {
                        let tried = tried_by(layout, kind);
                        draw_custom_values(surface, r, (kind, panel, tried), snap, motion);
                        if tried.is_some() {
                            draw_trial_buttons(surface, layout, snap.ui.card(kind).trial);
                        }
                    }
                }
                ShellPanelKindV1::Frame => draw_frame_values(surface, r, snap, motion),
                ShellPanelKindV1::Services => draw_services_values(surface, r, snap, motion, live),
                ShellPanelKindV1::Leases => draw_leases_values(surface, r, snap, motion),
                ShellPanelKindV1::Windows => draw_windows_values(surface, r, snap),
                ShellPanelKindV1::Startup => draw_startup_values(surface, r, snap),
                ShellPanelKindV1::Counters => draw_counters_values(surface, r, snap, motion),
                ShellPanelKindV1::Start => start::draw_start(surface, layout, r, snap),
                ShellPanelKindV1::Keys => {}
            }
            draw_card_pointer(surface, r, kind, snap, live);
        }
    }
}

// ---- static layer -------------------------------------------------------------

pub(super) fn draw_base(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    backdrop: Option<(usize, &[u8])>,
) {
    let th = surface.th;
    let full = ShellRect {
        x: 0,
        y: 0,
        w: layout.w,
        h: layout.h,
    };
    if layout.cinema {
        // The city paints every pixel even on the software renderer.
        // No hidden chrome, wallpaper samples or glyphs in the GPU list.
        return;
    }
    if let Some(desk) = layout.desk {
        home::draw_sky(surface, layout, desk);
        if !layout.sea_lies_open() {
            draw_sheet(surface, layout);
        }
        return;
    }
    if let Some((side, pixels)) = backdrop.filter(|(side, pixels)| {
        layout.takes_dawn_backdrop()
            && *side > 0
            && side.checked_mul(*side).and_then(|n| n.checked_mul(4)) == Some(pixels.len())
    }) {
        let mirror = !layout.side.is_empty() && layout.side.x < layout.main.x;
        if let Some(scene) = surface.scene.as_mut() {
            scene.backdrop(side, pixels, mirror);
        } else {
            // The picture is stretched over the surface's own pixels.
            let (px_w, px_h) = surface.pixels();
            for (y, row) in surface.buf.chunks_exact_mut(px_w).enumerate() {
                let v = y * side / px_h;
                for (x, pixel) in row.iter_mut().enumerate() {
                    let x = if mirror { px_w - 1 - x } else { x };
                    let offset = (v * side + x * side / px_w) * 4;
                    *pixel = u32::from_le_bytes(pixels[offset..offset + 4].try_into().unwrap());
                }
            }
        }
    } else {
        paint::fill_rect(surface, full, th.ground);
        draw_dawn_light(surface, layout);
    }

    // The bars and the rail stand on the ground itself: the light goes on
    // under them, and the cards are the only surfaces there are.
    if th.outlined() {
        hairline(surface, layout.top.x, layout.top.bottom() - 1, layout.top.w);
    }
    // The mark at the left end is a value layer: its light moves.
    draw_sheet(surface, layout);
    if !layout.rail.is_empty() && th.outlined() {
        paint::blend_rect(
            surface,
            ShellRect {
                x: layout.rail.right() - 1,
                y: layout.rail.y,
                w: 1,
                h: layout.rail.h,
            },
            th.line,
            th.line_alpha,
        );
    }

    draw_cards(surface, layout);

    if th.outlined() {
        hairline(surface, layout.status.x, layout.status.y, layout.status.w);
    }
}

/// The surface of the work area: the terminal's card, the panes, or the
/// ground of the view that is shown.
fn draw_sheet(surface: &mut Surface<'_>, layout: &ShellLayoutV1) {
    let th = surface.th;
    // Split into panes, the work area is one tile for each: a window fills
    // its own, and the terminal's is drawn below as `main`.
    for place in layout.panes.iter().flatten() {
        if place.shows != super::panes::ShellPaneV1::Terminal {
            paint::fill_round_rect(surface, place.rect, th.radius(), th.tile, 255);
            widgets::outline(surface, place.rect, th.radius());
        }
    }
    // The terminal stands in the work area as a card like the panels, and
    // keeps its text on the card's own color. Framed like a window among
    // windows instead, its pane gets its border and title band from the
    // value layer, which knows who has the keyboard.
    if let Some(grid) = layout.term {
        if layout.terminal_frame().is_empty() {
            draw_terminal_card(surface, layout, grid);
        } else {
            paint::fill_round_rect(surface, layout.main, th.radius(), th.card, 255);
        }
    } else {
        paint::fill_round_rect(surface, layout.main, th.radius(), th.tile, 255);
        if layout.terminal_frame().is_empty() {
            widgets::outline(surface, layout.main, th.radius());
        }
    }
    if layout.term.is_none() && layout.view == ShellViewV1::Terminal {
        let _ = paint::text(
            surface,
            layout.main.x + 16,
            layout.main.y + 14,
            th.text(13, th.ink_faint),
            "端末は隠れているか、別の窓で開いています",
            layout.main.w - 32,
        );
    }
}

/// The terminal's card around its text `grid`: the panels' outline and
/// header, its title where theirs stand and a tag with the shell's name and
/// the size of the grid in characters. On a desk the sign that closes the
/// page stands there instead.
fn draw_terminal_card(surface: &mut Surface<'_>, layout: &ShellLayoutV1, grid: ShellRect) {
    let (r, cell) = (layout.main, layout.cell);
    let th = surface.th;
    widgets::solid_card(surface, r);
    let _ = paint::text(
        surface,
        widgets::title_x(&th, r),
        th.text_top(r.y + CARD_HEAD_H / 2, 12),
        th.text(12, th.ink_soft),
        super::SHELL_TERMINAL_TITLE,
        r.w / 2,
    );
    if layout.desk.is_some() {
        return;
    }
    let mut tag = ShellText::EMPTY;
    let _ = write!(tag, "kagi-sh · {}×{}", grid.w / cell.0, grid.h / cell.1);
    widgets::tag(surface, r, tag.as_str(), th.ink_soft);
}

/// The static parts of the panels: frame, title and captions. Drawn over
/// the ground the rest of the static layer leaves for them.
pub(super) fn draw_cards(surface: &mut Surface<'_>, layout: &ShellLayoutV1) {
    let th = surface.th;
    // Client panels: the card and its title are the shell's; the picture
    // in the body is the client's window, or the last one it showed.
    for dock in layout.dock.iter().flatten() {
        widgets::card(surface, dock.rect);
        let _ = paint::text(
            surface,
            widgets::title_x(&th, dock.rect),
            th.text_top(dock.rect.y + CARD_HEAD_H / 2, 12),
            th.text(12, th.ink_soft),
            dock.title.as_str(),
            dock.rect.w / 2,
        );
        if dock.held {
            widgets::tag(surface, dock.rect, "止まっています", th.attention);
        }
    }
    for placement in layout.panels.iter().flatten() {
        let r = placement.rect;
        // Every panel in the column can be picked up by its header (see
        // `pointer::hit_at`): its title stands right of the grip's seat,
        // and the value layer draws the grip.
        widgets::card(surface, r);
        let title = layout.panel_title(placement.kind);
        let title_x = widgets::movable_title_x(&th, r);
        let _ = paint::text(
            surface,
            title_x,
            th.text_top(r.y + CARD_HEAD_H / 2, 12),
            th.text(12, th.ink_soft),
            title,
            r.w / 2,
        );
        match placement.kind {
            ShellPanelKindV1::Frame => {
                columns(surface, r, r.y + 143, &["入力から描画", "最悪", "標本"]);
            }
            ShellPanelKindV1::Services => {
                for (i, name) in SERVICE_NAMES.iter().enumerate() {
                    let cy = r.y + CARD_HEAD_H + i as i32 * SERVICE_ROW_H + SERVICE_ROW_H / 2;
                    let _ = paint::text(
                        surface,
                        r.x + 30,
                        th.text_top(cy, 13),
                        th.text(13, th.ink),
                        name,
                        120,
                    );
                }
            }
            ShellPanelKindV1::Leases => {
                columns(
                    surface,
                    r,
                    r.y + 45,
                    &["有効", "取り消し中", "取り消し済み"],
                );
            }
            ShellPanelKindV1::Counters => {
                columns(
                    surface,
                    r,
                    r.y + 45,
                    &["プロセス", "自身の権限", "フォールト", "ドアベル"],
                );
            }
            ShellPanelKindV1::Custom(_) => {
                if let Some(panel) = layout.custom_panel(placement.kind) {
                    let cols = panel.columns();
                    for (i, value) in panel.values().iter().enumerate() {
                        let _ = paint::text(
                            surface,
                            column_x(&th, r, cols, i % cols),
                            th.text_top(custom_row_y(r, i / cols) + 9, 12),
                            th.text(12, th.ink_faint),
                            value.label.as_str(),
                            (r.w - th.card_pad() * 2) / cols as i32 - 4,
                        );
                    }
                }
            }
            ShellPanelKindV1::Keys => keys::draw_panel(surface, r),
            ShellPanelKindV1::Windows | ShellPanelKindV1::Startup | ShellPanelKindV1::Start => {}
        }
    }
}

/// The light of dawn: three soft glows low on the horizon behind the side
/// column. Static, so it costs nothing after the base is cached.
fn draw_dawn_light(surface: &mut Surface<'_>, layout: &ShellLayoutV1) {
    let Some([low, outer_glow, high]) = layout.glows else {
        return;
    };
    let (w, h) = (layout.w as f32, layout.h as f32);
    // Mirrors with the column; without one the light stays bottom right.
    let column = if layout.side.is_empty() {
        ShellRect {
            x: layout.w - 340,
            y: 0,
            w: 340,
            h: layout.h,
        }
    } else {
        layout.side
    };
    let toward_center = if column.x * 2 + column.w < layout.w {
        1.0
    } else {
        -1.0
    };
    let outer = if toward_center > 0.0 { 0.0 } else { w };
    let inner = (column.x + column.w / 2) as f32 + toward_center * column.w as f32 * 0.5;
    let reach = h * 0.62;
    // Over the whole surface, so that it ends nowhere but in the dark.
    let clip = ShellRect {
        x: 0,
        y: 0,
        w: layout.w,
        h: layout.h,
    };
    paint::radial_glow(
        surface,
        clip,
        inner,
        h + reach * 0.30,
        reach,
        low,
        60,
        (0.0, 0.0),
    );
    paint::radial_glow(
        surface,
        clip,
        outer - toward_center * 40.0,
        h + reach * 0.12,
        reach * 0.95,
        outer_glow,
        72,
        (0.0, 0.0),
    );
    paint::radial_glow(
        surface,
        clip,
        outer + toward_center * 30.0,
        h * 0.42,
        reach * 1.05,
        high,
        76,
        (0.0, 0.0),
    );
}

fn hairline(surface: &mut Surface<'_>, x: i32, y: i32, w: i32) {
    let th = surface.th;
    paint::blend_rect(surface, ShellRect { x, y, w, h: 1 }, th.line, th.line_alpha);
}

fn column_x(th: &ShellThemeV1, card: ShellRect, count: usize, i: usize) -> i32 {
    card.x + th.card_pad() + (card.w - th.card_pad() * 2) * i as i32 / count.max(1) as i32
}

/// Small captions of an evenly split row, centered on `cy`.
fn columns(surface: &mut Surface<'_>, card: ShellRect, cy: i32, labels: &[&str]) {
    let th = surface.th;
    for (i, label) in labels.iter().enumerate() {
        let _ = paint::text(
            surface,
            column_x(&th, card, labels.len(), i),
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            label,
            (card.w - th.card_pad() * 2) / labels.len() as i32 - 4,
        );
    }
}

/// Value under the caption of column `i`, centered on `cy`. `was` is the
/// value it is changing from and `t` how far the change has come.
fn column_value(
    surface: &mut Surface<'_>,
    card: ShellRect,
    cy: i32,
    (count, i): (usize, usize),
    (px, color): (u16, Rgb),
    value: &str,
    (was, t): (&str, f32),
) -> i32 {
    let th = surface.th;
    paint::text_roll(
        surface,
        column_x(&th, card, count, i),
        th.text_top(cy, px),
        th.text(px, color).semibold(),
        was,
        value,
        t,
        (card.w - th.card_pad() * 2) / count as i32 - 4,
        th.card,
    )
}

/// The tag at the right end of a card header. While the panels are edited
/// the hide button stands there instead.
fn header_tag(
    surface: &mut Surface<'_>,
    card: ShellRect,
    snap: &ShellSnapshotV1,
    label: &str,
    color: Rgb,
) {
    if !snap.ui.edit {
        widgets::tag(surface, card, label, color);
    }
}

// ---- pointer ------------------------------------------------------------------

/// The sign on a tool, in the state the tool changes.
fn tool_icon(tool: ShellToolV1, layout: &ShellLayoutV1) -> Icon {
    match tool {
        ShellToolV1::Light => Icon::Light(layout.glows.map(|_| layout.accent)),
        ShellToolV1::Side => {
            Icon::Side((!layout.side.is_empty()).then_some(layout.side.x < layout.main.x))
        }
        ShellToolV1::Edit => Icon::Tiles,
        ShellToolV1::Motion => Icon::Motion(layout.motion),
        ShellToolV1::Theme => Icon::Look,
        ShellToolV1::Palette => Icon::Search,
    }
}

/// The tools at the right end of the top bar. Each icon shows the state its
/// button changes: the light in use, the side the column is on, editing.
fn draw_tools(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    for (tool, r) in pointer::tool_rects(layout) {
        let touch = snap.ui.touch(ShellHitV1::Tool(tool));
        let on = match tool {
            ShellToolV1::Edit => snap.ui.edit,
            ShellToolV1::Palette => snap.ui.palette.is_some(),
            _ => false,
        };
        let active = on.then_some(live);
        let (ink, cx, cy) = widgets::tool_button(surface, r, touch, active);
        widgets::icon(surface, tool_icon(tool, layout), cx, cy, ink);
    }
}

/// How far below a carried header the accent's light falls.
pub(super) const CARRY_GLOW_H: i32 = 12;

/// The header of a carried panel as it follows the pointer, at `r` (the
/// card's width, the header's height): the card's ground, an outline in the
/// accent and the accent's light falling below it (`CARRY_GLOW_H` under
/// `r`), its title, and the grip as it shows while the panel is held.
pub(super) fn draw_header_ghost(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    kind: ShellPanelKindV1,
    r: ShellRect,
) {
    let th = surface.th;
    let live = layout.accent;
    // Opaquer than the card in the column: it passes over windows, not
    // over the light the column stands in.
    paint::fill_round_rect(surface, r, th.radius(), th.card, th.card_alpha.max(235));
    paint::stroke_round_rect(surface, r, th.radius(), live, 230);
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + th.radius(),
            y: r.y + 1,
            w: r.w - th.radius() * 2,
            h: 1,
        },
        th.line,
        th.edge_alpha,
    );
    widgets::grip(
        surface,
        r,
        GripLook::even(live, 255, widgets::GRIP_GAP_CARRY),
    );
    let _ = paint::text(
        surface,
        widgets::movable_title_x(&th, r),
        th.text_top(r.y + CARD_HEAD_H / 2, 12),
        th.text(12, th.ink_soft),
        layout.panel_title(kind),
        r.w / 2,
    );
    // The light it casts: rows of the accent, fainter the farther down,
    // inside the card's rounded ends.
    for row in 0..CARRY_GLOW_H {
        let fade = (CARRY_GLOW_H - row) as u32;
        let alpha = (fade * fade * 70 / (CARRY_GLOW_H * CARRY_GLOW_H) as u32) as u8;
        let inset = th.radius() + row / 2;
        paint::blend_rect(
            surface,
            ShellRect {
                x: r.x + inset,
                y: r.bottom() + row,
                w: r.w - inset * 2,
                h: 1,
            },
            live,
            alpha,
        );
    }
}

/// The grip's moment for panel `kind` and how long ago it began, while it
/// runs on the motion clock of `snap`; `None` with motion off or once it is
/// over.
fn grip_moment(snap: &ShellSnapshotV1, kind: ShellPanelKindV1) -> Option<(ShellGripPhaseV1, u64)> {
    let moment = snap.ui.grip.filter(|g| g.kind == kind)?;
    if snap.anim_ms == 0 || snap.anim_ms < moment.at_ms {
        return None;
    }
    let age = snap.anim_ms - moment.at_ms;
    (age < moment.phase.length_ms()).then_some((moment.phase, age))
}

/// How the grip of a card shows in pointer state `ui`, `moment` into what
/// last happened to it: at rest the faintest ink; near, a step brighter and
/// parted; carried, closed and in the accent; let go, its rows lighting in
/// the accent one after another. Without a moment, the final look.
fn grip_look(
    th: &ShellThemeV1,
    ui: CardUi,
    moment: Option<(ShellGripPhaseV1, u64)>,
    live: Rgb,
) -> GripLook {
    let rest = (th.ink_faint, 160u8);
    let near = (th.ink_soft, 255u8);
    let carry = (live, 255u8);
    let between = |a: (Rgb, u8), b: (Rgb, u8), k: f32| {
        let alpha = f32::from(a.1) + (f32::from(b.1) - f32::from(a.1)) * k;
        (paint::mix(a.0, b.0, k), (alpha + 0.5) as u8)
    };
    let (look, gap) = if ui.carried {
        (carry, widgets::GRIP_GAP_CARRY)
    } else if ui.grip {
        (near, widgets::GRIP_GAP_NEAR)
    } else if ui.edit {
        ((th.ink_soft, 220), widgets::GRIP_GAP_REST)
    } else {
        (rest, widgets::GRIP_GAP_REST)
    };
    let Some((phase, age)) = moment else {
        return GripLook::even(look.0, look.1, gap);
    };
    match phase {
        // The look and the gap ease from where they were; the gap moves by
        // whole pixels, half way through.
        ShellGripPhaseV1::Near if ui.grip => {
            let k = motion::ease_out(motion::progress(age, motion::TOUCH_MS));
            let (color, alpha) = between(rest, near, k);
            let gap = if k < 0.5 { widgets::GRIP_GAP_REST } else { gap };
            GripLook::even(color, alpha, gap)
        }
        ShellGripPhaseV1::Carry if ui.carried => {
            let k = motion::ease_out(motion::progress(age, motion::TOUCH_MS));
            let (color, alpha) = between(near, carry, k);
            let gap = if k < 0.5 { widgets::GRIP_GAP_NEAR } else { gap };
            GripLook::even(color, alpha, gap)
        }
        // Each row lights once, a little after the row above it, peaking
        // a third of the way through.
        ShellGripPhaseV1::Landed if !ui.carried => {
            let rows = core::array::from_fn(|row| {
                let delay = row as u64 * widgets::GRIP_ROW_DELAY_MS;
                if age < delay {
                    return look;
                }
                let p = motion::progress(age - delay, motion::SHOW_MS);
                if p >= 1.0 {
                    return look;
                }
                let k = if p < 0.3 {
                    motion::ease_out(p / 0.3)
                } else {
                    1.0 - motion::ease_out((p - 0.3) / 0.7)
                };
                between(look, carry, k)
            });
            GripLook { rows, gap }
        }
        _ => GripLook::even(look.0, look.1, gap),
    }
}

/// What a card that can be picked up shows of the pointer, over its
/// values: its grip, the outline of where a carried panel would land or
/// of the panel in hand, and the outline of a panel settling where it was
/// let go.
fn draw_card_pointer(
    surface: &mut Surface<'_>,
    card: ShellRect,
    kind: ShellPanelKindV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let ui = snap.ui.card(kind);
    let moment = grip_moment(snap, kind);
    if ui.target {
        // The carried panel would land here: the seat it would take, an
        // outline of dots. The column takes its new order when the panel
        // is let go, so the seat is shown where it is.
        widgets::seat(surface, card, live);
    } else if ui.carried {
        // Picked up: its outline takes the accent.
        paint::stroke_round_rect(surface, card, th.radius(), live, 150);
    } else if let Some((ShellGripPhaseV1::Landed, age)) = moment {
        // Let go: the accent leaves its outline as it settles, on a spring.
        let settle = motion::ease_spring(motion::progress(age, motion::SHOW_MS));
        let lift = (1.0 - settle).max(0.0);
        let alpha = (lift * 180.0) as u8;
        if alpha > 0 {
            paint::stroke_round_rect(surface, card, th.radius(), live, alpha);
        }
    }
    widgets::grip(surface, card, grip_look(&th, ui, moment, live));
    if ui.edit {
        let button = pointer::hide_rect(card);
        let ink = widgets::round_button(surface, button, ui.hide);
        widgets::icon(
            surface,
            Icon::Minus,
            button.x + button.w / 2,
            button.y + button.h / 2,
            ink,
        );
    }
}

/// The status bar while the panels are being edited: the hidden panels,
/// each a button that brings it back.
fn draw_tray(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    paint::fill_circle(surface, (EDGE + 3) as f32, cy as f32, 3.0, live, 255);
    let label_w = paint::text(
        surface,
        pointer::TRAY_LABEL_X,
        th.text_top(cy, pointer::TRAY_LABEL_PX),
        th.text(pointer::TRAY_LABEL_PX, th.ink),
        pointer::TRAY_LABEL,
        r.w / 3,
    );
    let mut any = false;
    for (kind, chip) in pointer::tray_chips(layout).into_iter().flatten() {
        any = true;
        let ink = widgets::chip(surface, chip, snap.ui.touch(ShellHitV1::Show(kind)));
        let py = chip.y + chip.h / 2;
        widgets::icon(surface, Icon::Plus, chip.x + 13, py, ink);
        let _ = paint::text(
            surface,
            chip.x + pointer::TRAY_CHIP_LEAD,
            th.text_top(py, pointer::TRAY_CHIP_PX),
            th.text(pointer::TRAY_CHIP_PX, ink),
            layout.panel_title(kind),
            chip.w - pointer::TRAY_CHIP_LEAD,
        );
    }
    if !any {
        let _ = paint::text(
            surface,
            pointer::TRAY_LABEL_X + label_w + 16,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            if layout.tray.iter().any(Option::is_some) {
                "隠れたパネルを並べる場所がありません"
            } else {
                "パネルはすべて出ています"
            },
            r.w / 3,
        );
    }
    let _ = paint::text_right(
        surface,
        r.right() - EDGE,
        th.text_top(cy, 12),
        th.text(12, th.ink_faint),
        pointer::TRAY_HINT,
        180,
    );
}

// ---- value layers -------------------------------------------------------------

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1, live: Rgb) {
    let th = surface.th;
    let sum = summary(snap);
    let color = match sum.class {
        ServiceClass::Ok | ServiceClass::Idle => th.ok,
        ServiceClass::Starting => live,
        ServiceClass::Attention => th.attention,
    };
    #[cfg(feature = "live-sentence-trial")]
    if let Some(mark) = crate::runtime::live_trial::marked() {
        widgets::pill(surface, r, &mark, live);
        return;
    }
    widgets::pill(surface, r, sum.tag.as_str(), color);
}

/// What a desk's bar says between its title and its signs: what is being
/// typed. What arrived, and how the keys are read, is among the signs.
fn draw_desk_news(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1, live: Rgb) {
    let right = r.right() - 4;
    if snap.input.speaks() {
        input_line::draw(surface, r, r.x + 4, right - 12, &snap.input, live);
        return;
    }
    let _ = input_line::draw_hint(surface, r, right, (right - r.x) / 2, &snap.input);
}

fn draw_clock(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1, offset: i16) {
    let th = surface.th;
    // Without a realtime clock there is nothing true to show here; uptime
    // lives in the status bar.
    if snap.wall_clock_s == 0 {
        return;
    }
    let clock = format::clock_hm(format::local_seconds(snap.wall_clock_s, offset));
    let cy = r.y + r.h / 2;
    let zone_w = paint::text_right(
        surface,
        r.x + CLOCK_W,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        format::zone(offset).as_str(),
        40,
    );
    let _ = paint::text_right(
        surface,
        r.x + CLOCK_W - zone_w - 5,
        th.text_top(cy, 13),
        th.text(13, th.ink_soft),
        clock.as_str(),
        CLOCK_W - zone_w - 5,
    );
}

/// The frame of the terminal's pane while the work area is split, as the
/// window manager draws a window's: the title in the middle of a flat band
/// with rounded top corners, a hairline under it, and a border that follows
/// the corners all the way round. Brighter while the terminal has the
/// keyboard.
fn draw_terminal_frame(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    r: ShellRect,
    snap: &ShellSnapshotV1,
) {
    let chrome = layout.chrome;
    let radius = surface.th.radius();
    let on = usize::from(views::terminal_has_keyboard(snap));
    let band = ShellRect {
        h: i32::from(chrome.title_h) + 1,
        ..r
    };
    paint::fill_round_top(surface, band, radius, chrome.title_bg[on]);
    paint::fill_rect(
        surface,
        ShellRect {
            y: band.bottom() - 1,
            h: 1,
            ..band
        },
        chrome.hairline,
    );
    paint::stroke_round_rect(surface, r, radius, chrome.border[on], 255);
    // A refresh of the frame repaints the margin the scrollbar stands in.
    draw_term_scroll(surface, layout, snap);
    let th = surface.th;
    let style = th.text(13, chrome.title_ink[on]);
    let title = super::SHELL_TERMINAL_TITLE;
    let w = paint::measure(title, style);
    let _ = paint::text(
        surface,
        band.x + (band.w - w) / 2,
        th.text_top(band.y + 1 + (band.h - 1) / 2, 13),
        style,
        title,
        band.w - 20,
    );
}

/// What the terminal's scrollbar shows: the kept lines, how far back the
/// grid is shown (where the bar is held while it is held) and whether the
/// pointer is on it. `None` while there is nothing to scroll.
fn scroll_state(layout: &ShellLayoutV1, s: &ShellSnapshotV1) -> Option<(u16, u16, bool)> {
    let lines = s.term_lines;
    if lines.kept == 0 || layout.term_scroll().is_empty() {
        return None;
    }
    let held = s.ui.pressed == ShellHitV1::Scroll;
    let back = match s.ui.hover {
        ShellHitV1::ScrollTo(back) if held => back,
        _ => lines.back,
    };
    let touched = held || s.ui.hover == ShellHitV1::Scroll;
    Some((lines.kept, back.min(lines.kept), touched))
}

/// The terminal's scrollbar: a column of dots as tall as its text, shown
/// while lines are kept above the grid. Each dot is a square of
/// `SCROLL_DOT` pixels on a `SCROLL_PITCH` grid, at whole pixels. The dots
/// beside the lines in view are lit, in the live color while the view is
/// not at the newest line, and brighter while the pointer is on the bar or
/// holds it. While the terminal is searched (Ctrl+F) the dots beside its
/// matches are lit in the accent.
fn draw_term_scroll(surface: &mut Surface<'_>, layout: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    let Some((kept, back, touched)) = scroll_state(layout, snap) else {
        return;
    };
    let th = surface.th;
    let track = layout.term_scroll();
    let rows = layout.term_rows().max(1) as f32;
    let total = f32::from(kept) + rows;
    let h = track.h as f32;
    // The lines in view, as a span of the track.
    let top = f32::from(kept - back) / total * h;
    let len = (rows / total * h).max(14.0);
    let pool = dots::Pool::still((track.y as f32 + top + len / 2.0, len / 2.0));
    let (color, strength) = match (back > 0, touched) {
        (true, _) => (layout.accent, 1.0),
        (false, true) => (th.ink, 0.95),
        (false, false) => (th.ink_soft, 0.75),
    };
    let base = if touched { 0.55 } else { 0.3 };
    let x = track.x + (track.w - SCROLL_DOT) / 2;
    for y in scroll_dot_rows(track) {
        let dot = ShellRect {
            x,
            y,
            w: SCROLL_DOT,
            h: SCROLL_DOT,
        };
        let span = (
            (y - track.y) as f32 / h,
            (y - track.y + SCROLL_PITCH) as f32 / h,
        );
        if snap.term_lines.found_between(span.0, span.1) {
            paint::blend_rect(surface, dot, layout.accent, 255);
            continue;
        }
        paint::blend_rect(surface, dot, th.ink_dim, alpha(base));
        let v = pool.at(y as f32 + SCROLL_DOT as f32 / 2.0);
        if v > 0.015 {
            paint::blend_rect(surface, dot, color, alpha(strength * v));
        }
    }
}

/// A dot of the terminal's scrollbar, and the distance between two.
pub(super) const SCROLL_DOT: i32 = 2;
pub(super) const SCROLL_PITCH: i32 = 4;

/// The top of each dot of the scrollbar in `track`, at whole pixels.
pub(super) fn scroll_dot_rows(track: ShellRect) -> impl Iterator<Item = i32> {
    let first = track.y + (track.h % SCROLL_PITCH) / 2 + (SCROLL_PITCH - SCROLL_DOT) / 2;
    (first..track.bottom() - SCROLL_DOT + 1).step_by(SCROLL_PITCH as usize)
}

/// A strength from 0 to 1 as the alpha of a fill.
fn alpha(strength: f32) -> u8 {
    (strength.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// The status bar while a tab or a boundary is carried. It is the place to
/// let a tab go to close its window, and it says what letting go would do
/// wherever the pointer is: the work area may be covered by a window, the
/// bar never is.
fn draw_close_band(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1) {
    use super::panes::ShellSplitSideV1 as Side;
    use views::{Carry, Landing};
    let th = surface.th;
    let Some(carry) = views::carry_state(snap) else {
        return;
    };
    let closes = matches!(carry, Carry::Tab(Some(_), _));
    let over = matches!(carry, Carry::Tab(_, Landing::Close));
    if closes {
        let (radius, alpha) = if over { (1.25, 0.95) } else { (0.9, 0.4) };
        let mut x = EDGE;
        while x < r.right() - EDGE {
            dots::dot(
                surface,
                x as f32 + 0.5,
                (r.y + 3) as f32 + 0.5,
                radius,
                th.brand_low,
                alpha,
            );
            x += dots::BAR_PITCH;
        }
    }
    let mut text = ShellText::EMPTY;
    // What is lit in the small picture: the part that is taken, as columns
    // and rows of a 6 x 4 field of dots.
    let mut picture: Option<(i32, i32, i32, i32)> = None;
    let ink = match carry {
        Carry::Tab(tab, landing) => {
            let title = match tab {
                None => super::SHELL_TERMINAL_TITLE,
                Some(id) => snap.windows[..(snap.window_count as usize).min(snap.windows.len())]
                    .iter()
                    .find(|window| window.id == id)
                    .map_or("", |window| window.title),
            };
            // The title comes last: a long one is cut, what would happen is not.
            let _ = match landing {
                Landing::Close => write!(text, "離すと閉じる: {title}"),
                Landing::Pane(Some(side)) => {
                    let half = match side {
                        Side::Left => "左半分",
                        Side::Right => "右半分",
                        Side::Top => "上半分",
                        Side::Bottom => "下半分",
                    };
                    write!(text, "離すと{half}に置く: {title}")
                }
                Landing::Pane(None) => write!(text, "離すとここに置く: {title}"),
                Landing::Elsewhere if tab.is_some() => {
                    write!(text, "端で分割、ここで離すと閉じる: {title}")
                }
                Landing::Elsewhere => write!(text, "区画の端で離すと分割する: {title}"),
            };
            if let Landing::Pane(side) = landing {
                picture = Some(match side {
                    None => (0, 6, 0, 4),
                    Some(Side::Left) => (0, 3, 0, 4),
                    Some(Side::Right) => (3, 6, 0, 4),
                    Some(Side::Top) => (0, 6, 0, 2),
                    Some(Side::Bottom) => (0, 6, 2, 4),
                });
            }
            match landing {
                Landing::Close => th.brand_low,
                Landing::Pane(_) => th.warm(),
                Landing::Elsewhere => th.ink_soft,
            }
        }
        Carry::Boundary(share) => {
            let _ = match share {
                Some(share) => {
                    let first = (share as u32 + 5) / 10;
                    write!(text, "離すと {first} : {}", 100 - first)
                }
                None => write!(text, "境目を動かすと区画の大きさが変わる"),
            };
            if let Some(share) = share {
                picture = Some((0, ((share as i32 * 6 + 500) / 1000).clamp(1, 5), 0, 4));
            }
            th.warm()
        }
    };
    let style = th.text(12, ink);
    let w = paint::measure(text.as_str(), style);
    let cy = r.y + r.h / 2 + 2;
    let x = r.x + (r.w - w) / 2;
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 12),
        style,
        text.as_str(),
        r.w - EDGE * 2,
    );
    if let Some((c0, c1, r0, r1)) = picture {
        let left = x - 16 - 6 * 4;
        for row in 0..4 {
            for col in 0..6 {
                let lit = col >= c0 && col < c1 && row >= r0 && row < r1;
                dots::dot(
                    surface,
                    (left + col * 4) as f32 + 0.5,
                    (cy - 6 + row * 4) as f32 + 0.5,
                    1.0,
                    if lit { th.warm() } else { th.ink },
                    if lit { 0.95 } else { 0.18 },
                );
            }
        }
    }
}

/// Space between the uptime and the tag of the Japanese mode.
const GAP_MODE: i32 = 14;
/// Space between the hint of the keys at the line and what stands right of
/// it (the uptime, the host or the tag of the Japanese mode): without it
/// "閉じる" and "稼働" read as one word.
pub(super) const SHELL_STATUS_HINT_GAP: i32 = 16;
/// The status bar's end towards the messages: everything right of what it
/// says about the system. A click there opens the messages; a click on what
/// it says about the system shows the System view. A desk has signs for both.
pub(super) fn status_parts(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> [ShellRect; 2] {
    let r = region_rect(layout, REGION_STATUS);
    if layout.desk.is_some() {
        return [ShellRect::EMPTY; 2];
    }
    let host = super::layout::shell_status_host_slot(layout);
    let style = layout.theme.text(12, [0; 3]);
    let message_w = paint::measure(summary(snap).message.as_str(), style).min(r.w / 3);
    let split = EDGE + 14 + message_w + 14;
    let end = if host.is_empty() {
        r.right() - EDGE - 110
    } else {
        host.x - 8
    };
    [
        ShellRect {
            x: EDGE - 6,
            y: r.y + 3,
            w: split - EDGE,
            h: r.h - 6,
        },
        ShellRect {
            x: split + 6,
            y: r.y + 3,
            w: (end - split - 6).max(0),
            h: r.h - 6,
        },
    ]
}

fn draw_status(
    surface: &mut Surface<'_>,
    r: ShellRect,
    host: ShellRect,
    [_, messages]: [ShellRect; 2],
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let touch = snap.ui.touch(ShellHitV1::Notices);
    if touch != pointer::Touch::Rest && !messages.is_empty() {
        paint::fill_round_rect(surface, messages, 6, th.line, touch.wash());
    }
    let cy = r.y + r.h / 2;
    let top = th.text_top(cy, 12);
    let sum = summary(snap);
    let (dot, message_color) = match sum.class {
        ServiceClass::Attention => (th.attention, th.attention),
        ServiceClass::Starting => (live, th.ink_soft),
        ServiceClass::Ok | ServiceClass::Idle => (th.ok, th.ink_faint),
    };
    // While the desktop's own services have nothing to say, the left end
    // says what waits for the owner on the Mac.
    let mac_says = mac_sentence(snap);
    let message_w = match &mac_says {
        Some((mark, sentence)) => {
            mac::draw_mark(surface, *mark, EDGE + 3, cy, th.attention);
            let style = th.text(12, th.attention);
            let sentence = mac::fit(sentence.as_str(), style, r.w / 3);
            paint::text(surface, EDGE + 14, top, style, sentence.as_str(), r.w / 3)
        }
        None => {
            paint::fill_circle(surface, (EDGE + 3) as f32, cy as f32, 3.0, dot, 255);
            paint::text(
                surface,
                EDGE + 14,
                top,
                th.text(12, message_color),
                sum.message.as_str(),
                r.w / 3,
            )
        }
    };

    let mut right = r.right() - EDGE;
    if !host.is_empty() {
        // The right end is the host's: the bar's own words end before it.
        right = host.x;
    } else if snap.live {
        let up = format::uptime(snap.since_boot_ms());
        let up_style = th.text(12, th.ink_faint);
        right -= paint::text_right(surface, right, top, up_style, up.as_str(), 90);
        right -= 5 + paint::text_right(surface, right - 5, top, up_style, "稼働", 30);
    }
    if snap.input.kana {
        right -= GAP_MODE + input_line::draw_mode(surface, r, right - GAP_MODE, &snap.input, live);
    }
    // How to go on with what the shell offers at the line: at the right,
    // so that a notice keeps the middle beside it.
    let x = EDGE + 14 + message_w + 28;
    let gap = if right < r.right() - EDGE {
        SHELL_STATUS_HINT_GAP
    } else {
        0
    };
    let hint = input_line::draw_hint(surface, r, right - gap, (right - gap - x) / 2, &snap.input);
    if hint > 0 {
        right -= gap + hint;
    }

    let limit = right - 28;
    let x = x;
    if snap.input.speaks() {
        // What is being typed is what the user looks at: it takes the place
        // of the news.
        input_line::draw(surface, r, x, limit, &snap.input, live);
        return;
    }
    // What the Mac recorded last, while it is newer than the desktop's own
    // newest notice. It has one place and no history here.
    if let Some(notice) = mac::shown_notice(snap) {
        draw_mac_notice(surface, (x, cy), limit, &notice, snap);
        return;
    }
    // The newest notice takes the middle of the bar: full ink while it is
    // fresh, dimmer with its age afterwards, and a count of the ones behind.
    if let Some(notice) = snap.notices.newest() {
        let fresh = notice.is_fresh(snap.uptime_ms);
        let dot = match notice.kind {
            ShellNoticeKindV1::Info => live,
            ShellNoticeKindV1::Ok => th.ok,
            ShellNoticeKindV1::Attention => th.attention,
        };
        let age = notices::age(snap.uptime_ms.saturating_sub(notice.at_ms));
        let behind = snap.notices.as_slice().len() - 1;
        let mut tail = ShellText::EMPTY;
        let _ = if behind > 0 {
            write!(tail, "{}  +{behind}", age.as_str())
        } else {
            write!(tail, "{}", age.as_str())
        };
        let tail_style = th.text(12, th.ink_faint);
        let tail_w = paint::measure(tail.as_str(), tail_style);
        let room = limit - x - 12 - 10 - tail_w;
        if room > 40 {
            // A notice arrives as a run of dots behind a bright head; its
            // words rise into place as the run fades. At rest, and once it
            // has arrived, it simply stands there.
            let arrive = if snap.anim_ms == 0 {
                1.0
            } else {
                snap.anim_ms.saturating_sub(notice.at_ms) as f32 / NOTICE_ARRIVE_MS as f32
            };
            let settle = dots::seg(arrive, 0.57, 1.0);
            if arrive < 1.0 {
                let reach = (room as f32).min(150.0) * dots::out_expo(dots::seg(arrive, 0.0, 0.78));
                let mut along = 0.0f32;
                while along < reach {
                    dots::dot(
                        surface,
                        x as f32 + along,
                        cy as f32,
                        1.3,
                        dot,
                        dots::clamp01(1.0 - (reach - along) / 60.0) * (1.0 - settle),
                    );
                    along += dots::PITCH as f32;
                }
                // The head of the run: a small light and a bright dot.
                dots::glow(
                    surface,
                    r,
                    x as f32 + reach,
                    cy as f32,
                    8.0,
                    dot,
                    0.5 * (1.0 - settle),
                );
                dots::dot(
                    surface,
                    x as f32 + reach,
                    cy as f32,
                    1.6,
                    th.hot(),
                    1.0 - settle,
                );
            }
            paint::fill_circle(
                surface,
                (x + 3) as f32,
                cy as f32,
                3.0,
                dot,
                (settle * 255.0) as u8,
            );
            if settle <= 0.02 {
                // Nothing of its words shows yet.
                return;
            }
            let ink = if fresh { th.ink } else { th.ink_soft };
            let rise = ((1.0 - settle) * 4.0) as i32;
            let text_w = paint::text(
                surface,
                x + 12,
                top + rise,
                th.text(12, paint::mix(th.bar, ink, settle)),
                notice.text.as_str(),
                room,
            );
            let _ = paint::text(
                surface,
                x + 12 + text_w + 10,
                top + rise,
                th.text(12, paint::mix(th.bar, th.ink_faint, settle)),
                tail.as_str(),
                tail_w + 1,
            );
        }
        return;
    }
}

/// What waits for the owner on the Mac, when the desktop's own services
/// have nothing to say in its place.
fn mac_sentence(snap: &ShellSnapshotV1) -> Option<(mac::Mark, mac::MacText<192>)> {
    (summary(snap).class == ServiceClass::Ok)
        .then(|| mac::shell_mac_sentence(&snap.mac))
        .flatten()
}

/// The part of the bottom bar that speaks of the Mac in this snapshot: a
/// press there opens the copy. Empty while nothing there does.
pub(super) fn mac_status_rect(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> ShellRect {
    if layout.desk.is_some() {
        return ShellRect::EMPTY;
    }
    let th = &layout.theme;
    let status = region_rect(layout, REGION_STATUS);
    let sentence = mac_sentence(snap);
    let message_w = match &sentence {
        Some((_, text)) => paint::measure(text.as_str(), th.text(12, th.ink)).min(status.w / 3),
        None => {
            paint::measure(summary(snap).message.as_str(), th.text(12, th.ink)).min(status.w / 3)
        }
    };
    let left = match sentence {
        Some(_) => 0,
        None => EDGE + 14 + message_w + 20,
    };
    let right = match mac::shown_notice(snap) {
        Some(notice) => {
            let text_w = paint::measure(notice.text.as_str(), th.text(12, th.ink));
            EDGE + 14 + message_w + 28 + 14 + text_w + 10
        }
        None if sentence.is_some() => EDGE + 14 + message_w + 8,
        None => return ShellRect::EMPTY,
    };
    ShellRect {
        x: left,
        w: right.min(status.right()) - left,
        ..status
    }
}

/// A change the Mac recorded, in the middle of the bottom bar.
fn draw_mac_notice(
    surface: &mut Surface<'_>,
    (x, cy): (i32, i32),
    limit: i32,
    notice: &mac::ShellMacNoticeV1,
    snap: &ShellSnapshotV1,
) {
    let th = surface.th;
    let top = th.text_top(cy, 12);
    let age_ms = snap.uptime_ms.saturating_sub(notice.at_ms);
    let age = notices::age(age_ms);
    let age_style = th.text(12, th.ink_faint);
    let age_w = paint::measure(age.as_str(), age_style);
    let room = limit - x - 14 - 10 - age_w;
    if room <= 40 {
        return;
    }
    let fresh = age_ms < notices::SHELL_NOTICE_FRESH_MS;
    let color = if notice.attention {
        th.attention
    } else {
        th.ink_soft
    };
    mac::draw_mark(surface, notice.mark, x + 3, cy, color);
    let style = th.text(12, if fresh { th.ink } else { th.ink_soft });
    let text = mac::fit(notice.text.as_str(), style, room);
    let text_w = paint::text(surface, x + 14, top, style, text.as_str(), room);
    let _ = paint::text(
        surface,
        x + 14 + text_w + 10,
        top,
        age_style,
        age.as_str(),
        age_w + 1,
    );
}

fn last_of(values: &[u16]) -> ShellText {
    match values.last() {
        Some(v) => format::text(format_args!("{v}")),
        None => format::plain("--"),
    }
}

pub(super) fn frame_cost(snap: &ShellSnapshotV1) -> (ShellText, &'static str) {
    if snap.live {
        format::duration_us(snap.frame_us)
    } else {
        (format::plain("--"), "ms")
    }
}

/// Page faults and doorbells a second, as last sampled.
pub(super) fn rates(snap: &ShellSnapshotV1) -> [ShellText; 2] {
    [
        last_of(snap.history(&snap.faults_per_s)),
        last_of(snap.history(&snap.doorbells_per_s)),
    ]
}

/// How long input took to show: the 95th percentile, the worst, and of how
/// many measurements. "--" until something was measured.
pub(super) fn input_latency(snap: &ShellSnapshotV1) -> [(ShellText, &'static str); 3] {
    let latency = snap.input_latency;
    if !snap.live || latency.window == 0 {
        return [(format::plain("--"), ""); 3];
    }
    [
        format::duration_us(latency.p95_us),
        format::duration_us(latency.worst_us),
        (format::text(format_args!("{}", latency.window)), ""),
    ]
}

pub(super) fn frame_scale(history: &[u16]) -> u32 {
    let peak = history.iter().copied().max().unwrap_or(0) as u32;
    peak.max(INPUT_BUDGET_US * 5 / 4)
}

/// Scale of a chart and, while a new sample enters, the sample it pushed out
/// and how much of the way is left. When the history moved on by one sample
/// the curve slides to its new place and the scale follows; any other change
/// switches at once.
fn chart_motion(
    before: Option<(&[u16], f32)>,
    history: &[u16],
    scale_of: fn(&[u16]) -> u32,
) -> (u32, Option<(u16, f32)>) {
    let slide = before.and_then(|(before, t)| {
        let shifted = before.len() == history.len()
            && history.len() >= 2
            && before[1..] == history[..history.len() - 1];
        shifted.then(|| (before[0], scale_of(before), t))
    });
    match slide {
        Some((dropped, scale_before, t)) => {
            let now = scale_of(history) as f32;
            let before = scale_before as f32;
            (
                (before + (now - before) * t) as u32,
                Some((dropped, 1.0 - t)),
            )
        }
        None => (scale_of(history), None),
    }
}

fn draw_frame_values(
    surface: &mut Surface<'_>,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let th = surface.th;
    let moving = motion.moving();
    let t = moving.map_or(1.0, |(_, t)| t);
    if snap.live {
        let tag = if let Some(reason) = snap.renderer_fallback {
            format::text(format_args!("{} · {}", present_path(snap), reason))
        } else {
            format::text(format_args!(
                "{} \u{b7} {} fps",
                present_path(snap),
                snap.fps
            ))
        };
        header_tag(surface, r, snap, tag.as_str(), th.ink_soft);
    }

    let cy = r.y + 58;
    let (value, unit) = frame_cost(snap);
    let cells = value.as_str().chars().count();
    // The cost in dots: only the digits that changed arrive anew, on the
    // motion's own clock; the number slides to its new width on the eased
    // one, and the unit follows its end.
    let from = motion.raw().map(|(prev, raw)| (frame_cost(prev), raw));
    let mut value_w = dots::digits_width(cells, DIGIT_PITCH);
    let mut unit = unit;
    if let Some(((was, was_unit), _)) = &from {
        let was_w = dots::digits_width(was.as_str().chars().count(), DIGIT_PITCH);
        value_w = (dots::lerp(was_w as f32, value_w as f32, t) + 0.5) as i32;
        if t < 0.5 {
            unit = *was_unit;
        }
    }
    dots::digits(
        surface,
        (
            r.x + th.card_pad(),
            cy - dots::digits_height(DIGIT_PITCH) / 2,
        ),
        DIGIT_PITCH,
        (value.as_str(), cells),
        from.as_ref().map(|((was, _), raw)| dots::DigitsFrom {
            text: was.as_str(),
            cells: was.as_str().chars().count(),
            t: *raw,
            eased: t,
        }),
        th.ink,
        1.0,
    );
    let _ = paint::text(
        surface,
        r.x + th.card_pad() + value_w + 8,
        th.text_top(cy + 5, 13),
        th.text(13, th.ink_faint),
        unit,
        40,
    );
    if snap.live && snap.refresh_us > 0 {
        let (cost, cost_unit) = format::duration_us(snap.refresh_us);
        let caption = format::text(format_args!(
            "更新 {} {cost_unit} \u{b7} {}.{}%",
            cost.as_str(),
            snap.refresh_permille / 10,
            snap.refresh_permille % 10
        ));
        let _ = paint::text_right(
            surface,
            r.right() - th.card_pad(),
            th.text_top(cy + 5, 11),
            th.text(11, th.ink_faint),
            caption.as_str(),
            r.w / 2 - th.card_pad(),
        );
    }

    let history = snap.history(&snap.frame_us_hist);
    let chart = ShellRect {
        x: r.x + th.card_pad(),
        y: r.y + 84,
        w: r.w - th.card_pad() * 2,
        h: 46,
    };
    let (scale, enter) = chart_motion(
        moving.map(|(prev, t)| (prev.history(&prev.frame_us_hist), t)),
        history,
        frame_scale,
    );
    // The level's caption stands just above its row of dots, at the left,
    // where the oldest samples are. It is drawn first: a column that rises
    // through it shows in front.
    let caption_style = th.text(11, th.attention);
    let caption_text = "入力の目安 4.0 ms";
    let caption_top = dots::chart_level_y(chart, INPUT_BUDGET_US, scale) - 16;
    let _ = paint::text(
        surface,
        chart.x,
        caption_top,
        caption_style,
        caption_text,
        chart.w / 2,
    );
    let caption = ShellRect {
        x: chart.x - 2,
        y: caption_top,
        w: paint::measure(caption_text, caption_style).min(chart.w / 2) + 6,
        h: 14,
    };
    dots::chart(
        surface,
        chart,
        history,
        scale,
        th.cool(),
        Some((INPUT_BUDGET_US, th.attention)),
        enter.map(|(dropped, remaining)| (dropped, 1.0 - remaining)),
        stir(snap, 1.0),
        caption,
    );

    // Of the measurements: what one in twenty was slower than, the slowest,
    // and how many there are.
    let now = input_latency(snap);
    let before = moving.map_or(now, |(prev, _)| input_latency(prev));
    for (i, (value, unit)) in now.iter().enumerate() {
        let w = column_value(
            surface,
            r,
            r.y + 160,
            (3, i),
            (15, th.ink),
            value.as_str(),
            (before[i].0.as_str(), t),
        );
        let unit = if i == 0 && !unit.is_empty() {
            format::text(format_args!("{unit} p95"))
        } else {
            format::plain(unit)
        };
        let _ = paint::text(
            surface,
            column_x(&th, r, 3, i) + w + 4,
            th.text_top(r.y + 161, 11),
            th.text(11, th.ink_faint),
            unit.as_str(),
            50,
        );
    }
}

fn draw_services_values(
    surface: &mut Surface<'_>,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
    live: Rgb,
) {
    let th = surface.th;
    let moving = motion.moving();
    let t = moving.map_or(1.0, |(_, t)| t);
    let rows = service_rows(snap);
    let before = moving.map_or(rows, |(prev, _)| service_rows(prev));
    if snap.live {
        let ready = rows.iter().filter(|x| x.class == ServiceClass::Ok).count();
        let tag = format::text(format_args!("準備完了 {ready}"));
        header_tag(surface, r, snap, tag.as_str(), th.ink_soft);
    }
    for (i, row) in rows.iter().enumerate() {
        let cy = r.y + CARD_HEAD_H + i as i32 * SERVICE_ROW_H + SERVICE_ROW_H / 2;
        let was = &before[i];
        paint::fill_circle(
            surface,
            (r.x + th.card_pad() + 3) as f32,
            cy as f32,
            3.0,
            paint::mix(was.class.dot(&th, live), row.class.dot(&th, live), t),
            255,
        );
        // What is still starting sends out a ring, again and again.
        if row.class == ServiceClass::Starting && snap.anim_ms != 0 {
            let p = (snap.anim_ms % 1_400) as f32 / 1_400.0;
            paint::ring(
                surface,
                (r.x + th.card_pad() + 3) as f32,
                cy as f32,
                3.0 + 5.0 * dots::out_expo(p),
                1.2,
                live,
                ((1.0 - p) * 150.0) as u8,
            );
        }
        // A row that changes class fades from the old line to the new one;
        // a detail that only counts (fps, an age) switches without fading.
        let fade = if was.class == row.class { 1.0 } else { t };
        let _ = paint::text_right_fade(
            surface,
            r.right() - th.card_pad(),
            th.text_top(cy, 12),
            th.text(12, row.class.detail(&th, live)),
            was.detail.as_str(),
            row.detail.as_str(),
            fade,
            r.w - 150,
            th.card,
        );
    }
}

fn lease_values(snap: &ShellSnapshotV1) -> [ShellText; 3] {
    [snap.lease_active, snap.lease_revoking, snap.lease_revoked].map(|value| {
        if snap.live && snap.lease_known {
            format::compact(u64::from(value))
        } else {
            format::plain("--")
        }
    })
}

fn draw_leases_values(
    surface: &mut Surface<'_>,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let th = surface.th;
    let moving = motion.moving();
    let t = moving.map_or(1.0, |(_, t)| t);
    if snap.live {
        let tag = if snap.lease_known {
            format::text(format_args!("有効 {}", snap.lease_active))
        } else {
            format::plain("ここでは測らない")
        };
        header_tag(surface, r, snap, tag.as_str(), th.ink_soft);
    }
    let now = lease_values(snap);
    let before = moving.map_or(now, |(prev, _)| lease_values(prev));
    for (i, value) in now.iter().enumerate() {
        let color = if i == 1 && snap.lease_known && snap.lease_revoking > 0 {
            th.attention
        } else {
            th.ink
        };
        let _ = column_value(
            surface,
            r,
            r.y + 65,
            (3, i),
            (20, color),
            value.as_str(),
            (before[i].as_str(), t),
        );
    }
    // The leases as a field of dots: what is held, what is being taken
    // back and what was taken back, each in its share. When they change, a
    // bright edge crosses the field and leaves the new shares behind it.
    let shares = |s: &ShellSnapshotV1| {
        let parts = [
            Share {
                value: s.lease_active,
                color: th.ok,
            },
            Share {
                value: s.lease_revoking,
                color: th.attention,
            },
            Share {
                value: s.lease_revoked,
                color: th.ink_faint,
            },
        ];
        let total = if s.live && s.lease_known {
            s.lease_active + s.lease_revoking + s.lease_revoked
        } else {
            0
        };
        (parts, total)
    };
    let (parts, total) = shares(snap);
    let before = moving.map(|(prev, _)| shares(prev));
    let changed = before.is_some_and(|old| old != (parts, total));
    dots::meter(
        surface,
        meter_rect(&th, r),
        Shares {
            parts: &parts,
            total,
        },
        before
            .as_ref()
            .filter(|_| changed)
            .map(|(parts, total)| Shares {
                parts,
                total: *total,
            }),
        stir(snap, if changed { dots::in_out(t) } else { 1.0 }),
    );
}

/// The strip of dots at the foot of a card of values.
fn meter_rect(th: &ShellThemeV1, card: ShellRect) -> ShellRect {
    ShellRect {
        x: card.x + th.card_pad(),
        y: card.bottom() - 9 - METER_ROWS * dots::PITCH,
        w: card.w - th.card_pad() * 2,
        h: METER_ROWS * dots::PITCH,
    }
}

fn counter_values(snap: &ShellSnapshotV1) -> [ShellText; 4] {
    [
        u64::from(snap.process_count),
        u64::from(snap.caps_total),
        snap.page_faults,
        snap.doorbell_total,
    ]
    .map(|value| {
        if snap.live {
            format::compact(value)
        } else {
            format::plain("--")
        }
    })
}

fn draw_counters_values(
    surface: &mut Surface<'_>,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let th = surface.th;
    let moving = motion.moving();
    let t = moving.map_or(1.0, |(_, t)| t);
    let now = counter_values(snap);
    let before = moving.map_or(now, |(prev, _)| counter_values(prev));
    for (i, value) in now.iter().enumerate() {
        let _ = column_value(
            surface,
            r,
            r.y + 65,
            (4, i),
            (17, th.ink),
            value.as_str(),
            (before[i].as_str(), t),
        );
    }
    // One dot for every process.
    let tally = |s: &ShellSnapshotV1| if s.live { (s.process_count, 0) } else { (0, 0) };
    let now_tally = tally(snap);
    let old_tally = moving
        .map(|(prev, _)| tally(prev))
        .filter(|old| *old != now_tally);
    dots::tally(
        surface,
        meter_rect(&th, r),
        now_tally,
        old_tally,
        th.cool(),
        stir(snap, if old_tally.is_some() { t } else { 1.0 }),
    );
}

/// What the Windows panel says of the terminal, in the words it uses for a
/// window: it has the keyboard, the work area shows something else, or it
/// is there as a part of the shell.
fn terminal_row_state(snap: &ShellSnapshotV1) -> &'static str {
    if views::terminal_has_keyboard(snap) {
        "focused"
    } else if snap.ui.view != ShellViewV1::Terminal {
        "hidden"
    } else {
        "shell"
    }
}

/// The terminal first, as in the row of tabs, then the windows.
fn draw_windows_values(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1) {
    let th = surface.th;
    let count = (snap.window_count as usize).min(snap.windows.len());
    let row_cy = |i: usize| r.y + CARD_HEAD_H + i as i32 * ROW_H + ROW_H / 2;
    if !snap.live {
        let _ = paint::text(
            surface,
            r.x + th.card_pad(),
            th.text_top(row_cy(0), 13),
            th.text(13, th.ink_faint),
            "--",
            r.w - th.card_pad() * 2,
        );
        return;
    }
    let tag = format::text(format_args!("{} 個", views::open_count(snap)));
    header_tag(surface, r, snap, tag.as_str(), th.ink_soft);
    // The last row turns into a count when the list is longer than the card.
    let listed = if count + 1 > WINDOW_ROWS {
        WINDOW_ROWS - 2
    } else {
        count
    };
    let terminal = (super::SHELL_TERMINAL_TITLE, terminal_row_state(snap));
    let rows = core::iter::once(terminal).chain(snap.windows[..listed].iter().map(|win| {
        let state = if win.focused {
            "focused"
        } else if !win.visible {
            "hidden"
        } else if win.external {
            "app"
        } else {
            "shell"
        };
        (win.title, state)
    }));
    for (i, (title, state)) in rows.enumerate() {
        let cy = row_cy(i);
        let focused = state == "focused";
        let state_w = paint::text_right(
            surface,
            r.right() - th.card_pad(),
            th.text_top(cy, 12),
            th.text(12, if focused { th.ink_soft } else { th.ink_faint }),
            say(state),
            80,
        );
        let _ = paint::text(
            surface,
            r.x + th.card_pad(),
            th.text_top(cy, 13),
            th.text(13, th.ink),
            title,
            r.w - th.card_pad() * 2 - state_w - 12,
        );
    }
    if count > listed {
        let more = format::text(format_args!("ほか {} 個", count - listed));
        let _ = paint::text(
            surface,
            r.x + th.card_pad(),
            th.text_top(row_cy(listed + 1), 13),
            th.text(13, th.ink_faint),
            more.as_str(),
            r.w - th.card_pad() * 2,
        );
    }
}

fn draw_startup_values(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1) {
    let th = surface.th;
    // The boot as a timetable: every step the display can time is a bar on
    // one time axis, as long as the step took.
    if let Some(ready) = snap.startup.ready_ms() {
        header_tag(
            surface,
            r,
            snap,
            format::seconds(ready).as_str(),
            th.ink_soft,
        );
    }
    let now = snap.uptime_ms.max(snap.anim_ms);
    let span = boot::span_ms(&snap.startup, now);
    let steps = boot::steps(&snap.startup, now, span);
    let table = startup_table(&th, r);
    for (i, label) in ShellStartupV1::LABELS.iter().enumerate() {
        let time = boot::row_time(&snap.startup, i, steps[i], now);
        boot::row(
            surface,
            &table,
            table.y + i as i32 * STARTUP_ROW_H,
            (*label, steps[i], time.as_ref().map(|time| time.as_str())),
            snap.anim_ms,
            (0.0, 1.0),
            th.card,
        );
    } // When the desktop, the Wayland server and the first client and
    // window were up, oldest first, for as many as fit.
    let y = table.y + STARTUP_ROWS as i32 * STARTUP_ROW_H + 2;
    let top = th.text_top(y + STARTUP_EVENTS_H / 2, 11);
    let limit = r.right() - th.card_pad();
    let mut x = r.x + th.card_pad();
    let events = &snap.events[..(snap.event_count as usize).min(snap.events.len())];
    for event in events {
        let time = format::seconds(event.at_ms);
        let label_style = th.text(11, th.ink_soft);
        let time_style = th.text(11, th.ink);
        let label_w = paint::measure(event.label, label_style);
        let time_w = paint::measure(time.as_str(), time_style);
        if x + label_w + 5 + time_w > limit {
            break;
        }
        let _ = paint::text(surface, x, top, label_style, event.label, label_w + 1);
        let _ = paint::text(
            surface,
            x + label_w + 5,
            top,
            time_style,
            time.as_str(),
            time_w + 1,
        );
        x += label_w + 5 + time_w + 14;
    }
}

/// Where the parts of the startup panel's timetable stand in its card.
pub(super) fn startup_table(th: &ShellThemeV1, card: ShellRect) -> boot::Table {
    let left = card.x + th.card_pad();
    let right = card.right() - th.card_pad();
    boot::Table {
        sign_x: left + 5,
        label_x: left + 18,
        label_w: 52,
        track: (left + 18 + 52 + 8, right - 58),
        time_right: right,
        y: card.y + CARD_HEAD_H,
        row_h: STARTUP_ROW_H,
        px: 12,
    }
}

// ---- custom panels ------------------------------------------------------------

/// Top of row `row` of a custom panel's values.
fn custom_row_y(card: ShellRect, row: usize) -> i32 {
    card.y + CARD_HEAD_H + row as i32 * VALUE_ROW_H
}

/// What the program behind a custom panel put out in this snapshot.
fn custom_program(kind: ShellPanelKindV1, snap: &ShellSnapshotV1) -> &ShellProgramV1 {
    kind.custom_slot()
        .map_or(&ShellProgramV1::OFF, |slot| &snap.programs[slot])
}

/// What a custom panel prints for each of its values: the value and its unit.
fn custom_values(
    panel: &ShellCustomPanelV1,
    snap: &ShellSnapshotV1,
    program: &ShellProgramV1,
) -> [(ShellText, &'static str); SHELL_CUSTOM_VALUES] {
    core::array::from_fn(|i| match panel.values().get(i) {
        Some(value) => value.read(snap, program),
        None => (ShellText::EMPTY, ""),
    })
}

/// Whether a custom panel is only being tried out: the program that asked
/// for it, empty when the person did.
fn tried_by(layout: &ShellLayoutV1, kind: ShellPanelKindV1) -> Option<&str> {
    (layout.trial.is_some() && layout.trial == kind.custom_slot()).then(|| layout.trial_by.as_str())
}

/// The header tag of a custom panel and whether it reports a problem: what
/// the definition says (`custom_own_tag`), and before it that the panel is
/// only being tried out, and which program asked for that.
fn custom_tag(
    panel: &ShellCustomPanelV1,
    snap: &ShellSnapshotV1,
    program: &ShellProgramV1,
    tried: Option<&str>,
) -> Option<(ShellText, bool)> {
    let own = custom_own_tag(panel, snap, program);
    let Some(by) = tried else {
        return own;
    };
    let (own, problem) = own.unwrap_or((ShellText::EMPTY, false));
    let gap = |part: &str| if part.is_empty() { "" } else { " · " };
    let text = format::text(format_args!(
        "試用中{}{by}{}{}",
        gap(by),
        gap(own.as_str()),
        own.as_str()
    ));
    Some((text, problem))
}

/// What the definition puts in the header. A program that is not running
/// takes the tag's place, so that values reading "--" come with their
/// reason; otherwise it is the value, unit and text the user gave it.
/// Nothing before the first sample.
fn custom_own_tag(
    panel: &ShellCustomPanelV1,
    snap: &ShellSnapshotV1,
    program: &ShellProgramV1,
) -> Option<(ShellText, bool)> {
    if !snap.live {
        return None;
    }
    let problem = match program.state {
        _ if panel.program.is_empty() => None,
        ShellProgramStateV1::Off | ShellProgramStateV1::Ok => None,
        ShellProgramStateV1::Missing => Some("計算ファイルなし"),
        ShellProgramStateV1::Refused => Some("計算を読めません"),
        ShellProgramStateV1::Failed => Some("計算が止まりました"),
        ShellProgramStateV1::Unavailable => Some("計算の部品なし"),
    };
    if let Some(problem) = problem {
        return Some((format::plain(problem), true));
    }
    let tag = panel.tag?;
    let (value, unit) = tag.read(snap, program);
    // A rate's unit belongs to the number ("120/s"); a word stands apart.
    let unit_gap = if unit.is_empty() || unit.starts_with('/') {
        ""
    } else {
        " "
    };
    let label_gap = if tag.label.is_empty() { "" } else { " " };
    let text = format::text(format_args!(
        "{}{unit_gap}{unit}{label_gap}{}",
        value.as_str(),
        tag.label.as_str()
    ));
    Some((text, false))
}

/// The buttons that answer a trial, where its card has room for them.
fn draw_trial_buttons(surface: &mut Surface<'_>, layout: &ShellLayoutV1, touch: [Touch; 3]) {
    use widgets::ButtonLevel::{Normal, Primary};
    let Some(seats) = super::layout::trial_buttons(layout) else {
        return;
    };
    for (at, level) in [Primary, Normal, Normal].into_iter().enumerate() {
        if seats[at].w == 0 {
            continue;
        }
        let lit = widgets::touch_amount(touch[at], None, false);
        let pressed = touch[at] == Touch::Pressed;
        let words = super::layout::TRIAL_WORDS[at];
        widgets::button(surface, seats[at], words, level, lit, pressed);
    }
}

fn custom_scale(history: &[u16]) -> u32 {
    let peak = history.iter().copied().max().unwrap_or(0) as u32;
    (peak * 5 / 4).max(4)
}

fn draw_custom_values(
    surface: &mut Surface<'_>,
    r: ShellRect,
    (kind, panel, tried): (ShellPanelKindV1, &ShellCustomPanelV1, Option<&str>),
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let th = surface.th;
    let moving = motion.moving();
    let t = moving.map_or(1.0, |(_, t)| t);
    let program = custom_program(kind, snap);
    if let Some((tag, problem)) = custom_tag(panel, snap, program, tried) {
        header_tag(
            surface,
            r,
            snap,
            tag.as_str(),
            if problem { th.attention } else { th.ink_soft },
        );
    }
    let now = custom_values(panel, snap, program);
    let before = moving.map_or(now, |(prev, _)| {
        custom_values(panel, prev, custom_program(kind, prev))
    });
    let cols = panel.columns();
    let px = if cols <= 3 { 20 } else { 17 };
    for (i, (value, unit)) in now.iter().enumerate().take(panel.values().len()) {
        let cy = custom_row_y(r, i / cols) + 29;
        let w = column_value(
            surface,
            r,
            cy,
            (cols, i % cols),
            (px, th.ink),
            value.as_str(),
            (before[i].0.as_str(), t),
        );
        if !unit.is_empty() {
            let _ = paint::text(
                surface,
                column_x(&th, r, cols, i % cols) + w + 4,
                th.text_top(cy + 1, 11),
                th.text(11, th.ink_faint),
                unit,
                30,
            );
        }
    }
    if let Some(series) = panel.chart {
        let history = series.read(snap);
        let chart = ShellRect {
            x: r.x + th.card_pad(),
            y: custom_row_y(r, panel.rows()) + 2,
            w: r.w - th.card_pad() * 2,
            h: CUSTOM_CHART_H - 14,
        };
        let (scale, enter) = chart_motion(
            moving.map(|(prev, t)| (series.read(prev), t)),
            history,
            custom_scale,
        );
        dots::chart(
            surface,
            chart,
            history,
            scale,
            th.cool(),
            None,
            enter.map(|(dropped, remaining)| (dropped, 1.0 - remaining)),
            stir(snap, 1.0),
            ShellRect::EMPTY,
        );
    }
}
