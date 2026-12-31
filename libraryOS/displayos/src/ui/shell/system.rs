//! The machine as a person meets it: the system and the process view, which
//! are pages of one sheet.
//!
//! `Overview` says in plain words what runs and how busy the machine is,
//! `Programs` lists what runs, and `Numbers` has what both are made of, for
//! who looks for it. Nothing here is filled in: what was not measured says
//! so and has no curve.
//!
//! The dial of the overview is a minute: a tick for every second, each as
//! long as the processors were busy in it. The newest stands where the
//! second hand would, and those behind it fade.

use core::f32::consts::{FRAC_PI_2, TAU};

use super::boot;
use super::dots;
use super::format::{self, ShellText};
use super::layout::{ShellLayoutV1, ShellRect};
use super::motion::{BAR_MS, MOVE_MS};
use super::paint::{self, Rgb, Surface};
use super::palette::ShellOutcomeV1;
use super::panels::{self, SERVICE_COUNT, ServiceClass};
use super::parts::segments::{self, Segments};
use super::pointer::{ShellHitV1, ShellUiV1, ShellViewV1, Touch};
use super::processes::{self, ShellProcessKindV1, ShellProcessListV1, ShellProcessV1};
use super::snapshot::{
    SHELL_HISTORY_LEN, ShellLinuxV1, ShellNetV1, ShellPulseV1, ShellSnapshotV1, ShellStartupV1,
    ShellWorkV1,
};
use super::widgets::{self, Icon};

const PAD: i32 = 28;
const GAP: i32 = 16;
const RADIUS: i32 = 12;
/// Between the edge of a card and what stands in it.
const INSET: i32 = 20;
const HEAD_H: i32 = 64;
/// No wider than this, however wide the work area is.
const PAGE_W: i32 = 1080;
/// Narrower than this the cards that can be missed are.
const WIDE: i32 = 760;
const HERO_H: i32 = 248;
const GAUGE_H: i32 = 148;
/// The least the last card is worth drawing at: its head and one row.
const WORK_H: i32 = 92;
const WORK_ROW_H: i32 = 38;
const ROW_H: i32 = 36;
const CAPTION_H: i32 = 44;
const GROUP_PAD: i32 = CAPTION_H + 12;
const HEAD_TOP: i32 = 16;

/// What the sheet takes of a desk: the pages have the same place and size.
pub(super) const SHEET: (i32, i32) = (PAGE_W + PAD * 2, 744);

/// Ticks of the dial: the seconds of a minute.
pub(super) const DIAL: usize = 60;
const DIAL_IN: f32 = 66.0;
const DIAL_TICK: f32 = 6.0;
const DIAL_REACH: f32 = 30.0;
/// The dial draws itself in this time when its page comes.
const COME_MS: u64 = BAR_MS;

/// The pages of the sheet, as its head lists them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellSystemPageV1 {
    #[default]
    Overview,
    Programs,
    Numbers,
}

impl ShellSystemPageV1 {
    pub const ALL: [Self; 3] = [Self::Overview, Self::Programs, Self::Numbers];
    const NAMES: [&'static str; 3] = ["ようす", "動いているもの", "くわしい数値"];

    const fn at(self) -> usize {
        self as usize
    }

    /// The page `ui` shows, when it shows one of them.
    pub fn of(ui: &ShellUiV1) -> Option<Self> {
        match ui.view {
            ShellViewV1::Processes => Some(Self::Programs),
            ShellViewV1::System if ui.system.numbers => Some(Self::Numbers),
            ShellViewV1::System => Some(Self::Overview),
            _ => None,
        }
    }

    /// The view that shows it.
    pub(super) const fn view(self) -> ShellViewV1 {
        match self {
            Self::Programs => ShellViewV1::Processes,
            Self::Overview | Self::Numbers => ShellViewV1::System,
        }
    }
}

/// What the sheet keeps beside the view that is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellSystemUiV1 {
    /// The numbers stand in the overview's place.
    pub numbers: bool,
    /// The page before this one, and when this one came; zero once nothing
    /// is known of it.
    from: ShellSystemPageV1,
    came_ms: u64,
}

impl ShellSystemUiV1 {
    pub const NEW: Self = Self {
        numbers: false,
        from: ShellSystemPageV1::Overview,
        came_ms: 0,
    };

    /// How long ago the page came.
    fn gone(&self, now_ms: u64) -> u64 {
        match self.came_ms {
            0 => u64::MAX,
            at => now_ms.saturating_sub(at),
        }
    }
}

/// Notes in `ui` when the page it shows came, if it is another than in
/// `before`: its parts draw themselves from then on. Away from the sheet
/// nothing is kept, so that it opens at its first page.
pub fn shell_system_came(before: &ShellUiV1, ui: &mut ShellUiV1, now_ms: u64) {
    let (was, is) = (ShellSystemPageV1::of(before), ShellSystemPageV1::of(ui));
    match is {
        None => ui.system = ShellSystemUiV1::NEW,
        Some(is) if was != Some(is) => {
            ui.system.from = was.unwrap_or(is);
            ui.system.came_ms = now_ms.max(1);
        }
        Some(_) => {}
    }
}

/// True while the parts of the page are on their way.
pub fn shell_system_moving(snap: &ShellSnapshotV1) -> bool {
    snap.anim_ms > 0
        && ShellSystemPageV1::of(&snap.ui).is_some()
        && snap.ui.system.gone(snap.anim_ms) < COME_MS
}

/// The sheet turned to `page`.
pub(super) fn turned(mut ui: ShellUiV1, page: ShellSystemPageV1) -> ShellUiV1 {
    ui.view = page.view();
    ui.system.numbers = page == ShellSystemPageV1::Numbers;
    ui
}

/// Turns the sheet by one page, to the right (`dir` 1) or the left; `round`
/// goes on at the other end. `None` when it is not shown.
pub fn shell_system_key(
    cfg: super::config::ShellConfigV1,
    ui: ShellUiV1,
    dir: i8,
    round: bool,
) -> Option<ShellOutcomeV1> {
    let count = ShellSystemPageV1::ALL.len() as i32;
    let at = ShellSystemPageV1::of(&ui)?.at() as i32 + i32::from(dir);
    let at = if round {
        at.rem_euclid(count)
    } else {
        at.clamp(0, count - 1)
    };
    Some(ShellOutcomeV1::of(
        cfg,
        turned(ui, ShellSystemPageV1::ALL[at as usize]),
    ))
}

/// True when the page `b` shows does not look as `a` left it.
pub(super) fn changes(a: &ShellSnapshotV1, b: &ShellSnapshotV1) -> bool {
    let page = ShellSystemPageV1::of(&b.ui);
    let services = || panels::service_rows(a) != panels::service_rows(b);
    let drawn =
        || a.frame_us != b.frame_us || a.history(&a.frame_us_hist) != b.history(&b.frame_us_hist);
    page != ShellSystemPageV1::of(&a.ui)
        || a.ui.system != b.ui.system
        || super::views::view_state(a) != super::views::view_state(b)
        || a.live != b.live
        || match page {
            None => false,
            Some(ShellSystemPageV1::Overview) => {
                services()
                    || drawn()
                    || a.work != b.work
                    || a.process_list != b.process_list
                    || a.since_boot_ms() / 60_000 != b.since_boot_ms() / 60_000
                    || (a.gpu_active, a.refresh_us) != (b.gpu_active, b.refresh_us)
            }
            Some(ShellSystemPageV1::Programs) => {
                a.process_list != b.process_list || a.process_count != b.process_count
            }
            Some(ShellSystemPageV1::Numbers) => {
                services()
                    || drawn()
                    || a.input_latency != b.input_latency
                    || panels::rates(a) != panels::rates(b)
                    || (a.fps, a.process_count, a.caps_total)
                        != (b.fps, b.process_count, b.caps_total)
                    || a.startup != b.startup
                    || (b.startup.ready_ms().is_none() && a.uptime_ms / 100 != b.uptime_ms / 100)
            }
        }
}

// ---- words ------------------------------------------------------------------

/// What a service does for a person and the sign it has, in the order of
/// `panels::service_rows`.
const SERVICES: [(&str, Icon); SERVICE_COUNT] = [
    ("アプリの起動", Icon::Launch),
    ("ディスク", Icon::Disk),
    ("ネットワーク", Icon::Net),
    ("見守り", Icon::Watch),
    ("Linux プログラム", Icon::Terminal),
    ("画面", Icon::Display),
    ("キーボードとマウス", Icon::Keys),
    ("アプリの窓", Icon::Windows),
];

/// How a service is, for somebody who does not know its name. The detail the
/// bench shows (`panels::service_rows`) stays with the numbers.
fn told(snap: &ShellSnapshotV1, at: usize, class: ServiceClass) -> ShellText {
    if !snap.live {
        return format::plain("--");
    }
    if class == ServiceClass::Starting {
        return format::plain("準備しています");
    }
    let fine = class == ServiceClass::Ok;
    format::plain(match at {
        0 if fine && snap.orch_label == "busy" => "仕事をしています",
        0 if fine => "動いています",
        0 if snap.orch_label == "--" => "まだ分かりません",
        0 => "応答がありません",
        1 if fine => "保存できます",
        1 => match snap.storage_label {
            "full" => "いっぱいです",
            "error" => "読み書きに失敗しました",
            "no disk" => "つながっていません",
            _ => "使えません",
        },
        2 => match snap.net {
            ShellNetV1::Running => "動いています",
            ShellNetV1::RunningCardUnknown => "動いています（カードは未確認）",
            ShellNetV1::NoCard => "カードがありません",
            ShellNetV1::Stopped => "止まっています",
            ShellNetV1::Unknown => "まだ分かりません",
        },
        3 if fine => "動いています",
        3 if snap.diagnostics == ShellPulseV1::Absent => "この構成にはありません",
        3 => "応答がありません",
        4 => match snap.linux {
            ShellLinuxV1::Bound => "使えます",
            ShellLinuxV1::Unbound => "使えません",
            ShellLinuxV1::Unknown => "まだ分かりません",
        },
        5 => return format::text(format_args!("毎秒 {} 回", snap.fps)),
        6 if fine => return format::text(format_args!("{} 台", snap.input_devices)),
        6 => "見つかりません",
        7 if fine && snap.wayland_clients > 0 => {
            return format::text(format_args!("{} 個", snap.wayland_clients));
        }
        7 if fine => "開けます",
        _ => "開けません",
    })
}

/// How the machine is, in one sentence.
pub(super) fn sentence(snap: &ShellSnapshotV1) -> (ServiceClass, ShellText) {
    let sum = panels::summary(snap);
    let rows = panels::service_rows(snap);
    let first = |class| rows.iter().position(|row| row.class == class);
    let words = match sum.class {
        ServiceClass::Attention => first(ServiceClass::Attention).map(|at| {
            format::text(format_args!(
                "{}: {}",
                SERVICES[at].0,
                told(snap, at, ServiceClass::Attention).as_str()
            ))
        }),
        ServiceClass::Starting if snap.live => first(ServiceClass::Starting)
            .map(|at| format::text(format_args!("{}を準備しています", SERVICES[at].0))),
        _ => None,
    };
    (sum.class, words.unwrap_or(sum.message))
}

/// "2 時間 14 分".
pub(super) fn lasting(ms: u64) -> ShellText {
    let minutes = ms / 60_000;
    let (days, hours) = (minutes / 1_440, minutes / 60 % 24);
    match (days, hours) {
        (0, 0) if minutes == 0 => format::text(format_args!("{} 秒", ms / 1000)),
        (0, 0) => format::text(format_args!("{minutes} 分")),
        (0, _) => format::text(format_args!("{hours} 時間 {} 分", minutes % 60)),
        _ => format::text(format_args!("{days} 日 {hours} 時間")),
    }
}

/// "3.1 GB", "640 MB".
pub(super) fn memory(mib: u32) -> (ShellText, &'static str) {
    if mib < 1000 {
        return (format::text(format_args!("{mib}")), "MB");
    }
    let tenths = (u64::from(mib) * 10 + 512) / 1024;
    (
        format::text(format_args!("{}.{}", tenths / 10, tenths % 10)),
        "GB",
    )
}

/// What a program is to a person: the services by what they do.
pub(super) fn program_name(row: &ShellProcessV1) -> (&str, Icon) {
    const KNOWN: [(&str, usize); 6] = [
        ("OrchestratorOS", 0),
        ("StorageOS", 1),
        ("NetworkOS", 2),
        ("DiagnosticsOS", 3),
        ("LinuxCompat", 4),
        ("DisplayOS", 5),
    ];
    let own = row.name.as_str();
    if let Some((_, at)) = KNOWN.iter().find(|(name, _)| own.starts_with(name)) {
        return SERVICES[*at];
    }
    let icon = if row.kind == ShellProcessKindV1::Service {
        Icon::Core
    } else {
        row.stamp.map_or(Icon::App, Icon::Program)
    };
    (
        if own.is_empty() {
            "名前のないプログラム"
        } else {
            own
        },
        icon,
    )
}

/// "3.4%", with two digits from ten on.
pub(super) fn share(permille: u16) -> ShellText {
    if permille >= 100 {
        format::text(format_args!("{}%", (permille + 5) / 10))
    } else {
        format::text(format_args!("{}.{}%", permille / 10, permille % 10))
    }
}

// ---- where the parts stand ------------------------------------------------------

/// Where everything stands. A part without room is empty.
struct Plan {
    head: ShellRect,
    tabs: ShellRect,
    page: ShellRect,
    hero: ShellRect,
    gauges: [ShellRect; 3],
    work: ShellRect,
    /// Leads from the busiest programs to all of them.
    all: ShellRect,
}

const ALL: &str = "すべて見る";

/// The desk already centers the sheet. On a large bench the work area can
/// be much larger. Keep a long program list's room for every row it could
/// show, including the empty group when there are only services or apps.
fn sheet(layout: &ShellLayoutV1, page: ShellSystemPageV1) -> ShellRect {
    let area = layout.main;
    let w = area.w.min(SHEET.0);
    let mut h = SHEET.1;
    if page == ShellSystemPageV1::Numbers && w - 2 * PAD < BESIDE {
        // One extra row of cards when the drawing goes below the services.
        h += SERVICES_H + GAP;
    } else if area.h > h && page == ShellSystemPageV1::Programs {
        let rows = processes::with_processes(|list| list.len() as i32 + 1);
        let groups = 2 * GROUP_PAD + GAP + rows * ROW_H;
        h = h.max(HEAD_TOP + HEAD_H + groups + PAD);
    }
    let h = area.h.min(h);
    ShellRect {
        x: area.x + (area.w - w) / 2,
        y: area.y + (area.h - h) / 2,
        w,
        h,
    }
}

fn plan(layout: &ShellLayoutV1, page: ShellSystemPageV1) -> Plan {
    let main = sheet(layout, page);
    let th = &layout.theme;
    let end = super::views::leave_rect(layout).map_or(main.right() - PAD, |r| r.x - 12);
    let x = main.x + PAD;
    let w = (main.w - PAD * 2).clamp(0, PAGE_W);
    let head = ShellRect {
        x,
        y: main.y + HEAD_TOP,
        w: (end - x).clamp(0, w),
        h: HEAD_H,
    };
    let tabs_w = segments::width(th, &ShellSystemPageV1::NAMES);
    let tabs = ShellRect {
        x: head.right() - tabs_w,
        y: head.y,
        w: tabs_w,
        h: segments::height(th),
    };
    let page = ShellRect {
        x,
        y: head.bottom(),
        w,
        h: (main.bottom() - PAD - head.bottom()).max(0),
    };
    let mut y = page.y;
    let mut take = |h: i32| {
        let r = ShellRect { x, y, w, h };
        if r.bottom() > page.bottom() {
            return ShellRect::EMPTY;
        }
        y += h + GAP;
        r
    };
    let hero = take(HERO_H);
    let row = take(GAUGE_H);
    let count = if w >= WIDE { 3 } else { 2 };
    let each = (w - GAP * (count - 1)) / count;
    let gauges = core::array::from_fn(|at| {
        let at = at as i32;
        if row.is_empty() || at >= count {
            return ShellRect::EMPTY;
        }
        ShellRect {
            x: x + at * (each + GAP),
            w: if at == count - 1 {
                w - at * (each + GAP)
            } else {
                each
            },
            ..row
        }
    });
    let rest = page.bottom() - y;
    let work = if row.is_empty() || rest < WORK_H {
        ShellRect::EMPTY
    } else {
        // Whole rows only.
        let rows = ((rest - CAPTION_H - 12) / WORK_ROW_H).clamp(1, 4);
        ShellRect {
            x,
            y,
            w,
            h: CAPTION_H + rows * WORK_ROW_H + 12,
        }
    };
    let all_w = widgets::button_width(th, ALL);
    Plan {
        head,
        tabs,
        page,
        hero,
        gauges,
        work,
        all: if work.is_empty() {
            ShellRect::EMPTY
        } else {
            ShellRect {
                // Its words end where the numbers under it do.
                x: work.right() - INSET + widgets::BUTTON_PAD - all_w,
                y: work.y + 9,
                w: all_w,
                h: 28,
            }
        },
    }
}

/// The middle of the dial.
fn dial_of(hero: ShellRect) -> (f32, f32) {
    let half = hero.h as f32 / 2.0;
    (hero.x as f32 + half, hero.y as f32 + half)
}

/// Which way the tick of second `at` points.
fn toward(at: usize) -> (f32, f32) {
    let angle = at as f32 / DIAL as f32 * TAU - FRAC_PI_2;
    (libm::cosf(angle), libm::sinf(angle))
}

/// The tick under (`x`, `y`).
fn dial_hit(hero: ShellRect, x: i32, y: i32) -> Option<u8> {
    let (cx, cy) = dial_of(hero);
    let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
    let far = libm::sqrtf(dx * dx + dy * dy);
    if !(DIAL_IN - 8.0..DIAL_IN + DIAL_TICK + DIAL_REACH + 6.0).contains(&far) {
        return None;
    }
    let turn = (libm::atan2f(dy, dx) + FRAC_PI_2) / TAU;
    let at = libm::roundf(turn * DIAL as f32) as i32;
    Some(at.rem_euclid(DIAL as i32) as u8)
}

/// What of the sheet is under (`x`, `y`).
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let page = ShellSystemPageV1::of(&snap.ui)?;
    let plan = plan(layout, page);
    if plan.tabs.contains(x, y) {
        let spans = segments::spans(&layout.theme, &ShellSystemPageV1::NAMES, plan.tabs.x);
        return ShellSystemPageV1::ALL
            .into_iter()
            .zip(spans)
            .find(|(_, (left, w))| (*left..left + w).contains(&x))
            .map(|(page, _)| ShellHitV1::SystemPage(page));
    }
    if page != ShellSystemPageV1::Overview {
        return None;
    }
    if plan.all.contains(x, y) {
        return Some(ShellHitV1::SystemPage(ShellSystemPageV1::Programs));
    }
    if plan.hero.contains(x, y) {
        return dial_hit(plan.hero, x, y)
            .filter(|at| snap.work.at(usize::from(*at)).is_some())
            .map(ShellHitV1::SystemSecond);
    }
    None
}

// ---- drawing ----------------------------------------------------------------

/// The ground of a part.
pub(super) fn card(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, RADIUS, th.card, 255);
    if th.outlined() {
        widgets::outline(surface, r, RADIUS);
    }
}

/// A part with its name, and what is to say beside it at the right.
fn named_card(surface: &mut Surface<'_>, r: ShellRect, name: &str, beside: &str) {
    let th = surface.th;
    card(surface, r);
    let cy = r.y + CAPTION_H / 2 + 1;
    let w = paint::text(
        surface,
        r.x + INSET,
        th.text_top(cy, 12),
        th.text(12, th.ink_soft),
        name,
        r.w - INSET * 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - INSET,
        th.text_top(cy, 12),
        th.text(12, th.ink_faint),
        beside,
        r.w - INSET * 2 - w - 12,
    );
}

/// How much of a whole: a row of small bars, the used ones lit. `t` is how
/// far they have lit up.
pub(super) fn meter(surface: &mut Surface<'_>, r: ShellRect, permille: u32, color: Rgb, t: f32) {
    const PITCH: i32 = 6;
    let th = surface.th;
    let count = ((r.w + 3) / PITCH).max(1);
    // Something is never nothing, and not everything is never all.
    let lit = (permille.min(1000) as i32 * count + 500) / 1000;
    let lit = match permille {
        0 => 0,
        1..=999 => lit.clamp(1, (count - 1).max(1)),
        _ => count,
    };
    let lit = libm::roundf(lit as f32 * t) as i32;
    for at in 0..count {
        let bar = ShellRect {
            x: r.x + at * PITCH,
            y: r.y,
            w: 3,
            h: r.h,
        };
        if at < lit {
            let along = at as f32 / count as f32;
            paint::fill_round_rect(
                surface,
                bar,
                1,
                paint::mix(color, th.ink, along * 0.25),
                255,
            );
        } else {
            paint::fill_round_rect(surface, bar, 1, th.line, if th.dark() { 24 } else { 34 });
        }
    }
}

/// A large number with its unit, its middle at `cy`. Says how far it reached.
pub(super) fn figure(
    surface: &mut Surface<'_>,
    (x, cy): (i32, i32),
    px: u16,
    (value, unit): (&str, &str),
    max_w: i32,
) -> i32 {
    let th = surface.th;
    let w = paint::text(
        surface,
        x,
        th.text_top(cy, px),
        th.text(px, th.ink).semibold(),
        value,
        max_w,
    );
    let small = if px >= 20 { 13 } else { 12 };
    let more = paint::text(
        surface,
        x + w + 5,
        th.text_top(cy + i32::from(px) / 5 - 1, small),
        th.text(small, th.ink_soft),
        unit,
        (max_w - w - 5).max(0),
    );
    x + w + 5 + more
}

/// The dial: a minute of the processors, the newest second brightest.
pub(super) fn dial(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    scale: f32,
    work: &ShellWorkV1,
    looked_at: Option<usize>,
    live: Rgb,
    t: f32,
) {
    let th = surface.th;
    let hot = th.hot();
    let from = DIAL_IN * scale;
    let newest = work.newest();
    for at in 0..DIAL {
        let (dx, dy) = toward(at);
        let along = |far: f32| (cx + dx * far, cy + dy * far);
        let five = at % 5 == 0;
        paint::line(
            surface,
            along(from),
            along(from + DIAL_TICK * scale),
            2.0 * scale,
            th.line,
            match (th.dark(), five) {
                (true, true) => 58,
                (true, false) => 30,
                (false, true) => 76,
                (false, false) => 44,
            },
        );
        let Some((age, busy)) = work.at(at) else {
            continue;
        };
        // The ticks come in one after another, the newest first.
        let age = age as f32 / SHELL_HISTORY_LEN as f32;
        let grown = dots::clamp01(t * 1.7 - age * 0.7);
        if grown <= 0.0 {
            continue;
        }
        // Little work is to be seen too: the reach grows with the root.
        let reach = libm::sqrtf(f32::from(busy.min(1000)) / 1000.0) * DIAL_REACH;
        let lit = Some(at) == looked_at;
        let left = (1.0 - age) * (1.0 - age);
        let color = if lit {
            hot
        } else {
            paint::mix(live, hot, if at == newest { 0.65 } else { left * 0.18 })
        };
        let alpha = if lit { 1.0 } else { 0.2 + left * 0.8 };
        paint::line(
            surface,
            along(from),
            along(from + (DIAL_TICK + reach * grown) * scale),
            (if lit { 3.0 } else { 2.4 }) * scale,
            color,
            (alpha * grown * 255.0) as u8,
        );
    }
}

/// Everything a page is drawn from.
struct Face<'a> {
    layout: &'a ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
    plan: Plan,
    live: Rgb,
    /// How far the page has come.
    t: f32,
}

impl Face<'_> {
    fn head(&self, surface: &mut Surface<'_>, page: ShellSystemPageV1) {
        let th = surface.th;
        let head = self.plan.head;
        let room = self.plan.tabs.x - 16 - head.x;
        let _ = paint::text(
            surface,
            head.x,
            th.text_top(head.y + 15, 20),
            th.text(20, th.ink).semibold(),
            "システム",
            room,
        );
        let snap = self.snap;
        let note = match page {
            ShellSystemPageV1::Overview => format::plain("この機械のようすと、いまの忙しさ"),
            ShellSystemPageV1::Programs if snap.live && snap.process_list != 0 => format::text(
                format_args!("いま動いているプログラムは {} 個", snap.process_count),
            ),
            ShellSystemPageV1::Programs => format::plain("いま動いているプログラム"),
            ShellSystemPageV1::Numbers => format::plain("調べものをするときの、元の数値"),
        };
        let _ = paint::text(
            surface,
            head.x,
            th.text_top(head.y + 43, 12),
            th.text(12, th.ink_faint),
            note.as_str(),
            head.w,
        );
        let ui = &snap.ui;
        let lit = ShellSystemPageV1::ALL
            .iter()
            .position(|page| ui.touch(ShellHitV1::SystemPage(*page)) != Touch::Rest);
        let gone = ui.system.gone(snap.anim_ms);
        let way = super::motion::ease_out(super::motion::progress(gone, MOVE_MS));
        let (from, to) = (ui.system.from.at() as f32, page.at() as f32);
        segments::draw_segments(
            surface,
            self.plan.tabs,
            &Segments {
                labels: &ShellSystemPageV1::NAMES,
                at: from + (to - from) * way,
                chosen: page.at(),
                lit: lit.map(|at| {
                    let own = ShellHitV1::SystemPage(ShellSystemPageV1::ALL[at]);
                    (at, 1.0, ui.touch(own) == Touch::Pressed)
                }),
                dim: false,
            },
        );
    }

    /// What there is to say of the whole machine, beside its dial.
    fn hero(&self, surface: &mut Surface<'_>) {
        let r = self.plan.hero;
        if r.is_empty() {
            return;
        }
        let th = surface.th;
        let snap = self.snap;
        card(surface, r);
        let centre = dial_of(r);
        let looked_at = match snap.ui.hover {
            ShellHitV1::SystemSecond(at) => Some(usize::from(at)),
            _ => None,
        };
        dial(
            surface, centre, 1.0, &snap.work, looked_at, self.live, self.t,
        );
        let looked_at = looked_at.and_then(|at| snap.work.at(at));
        let shown = looked_at.map(|(_, busy)| busy).or(snap.work.busy());
        dial_words(surface, centre, shown, looked_at.map(|(age, _)| age));

        let x = r.x + r.h + 16;
        let w = r.right() - INSET - 8 - x;
        let (class, words) = sentence(snap);
        let color = class.dot(&th, self.live);
        let cy = r.y + 40;
        paint::radial_glow(
            surface,
            r,
            (x + 6) as f32,
            cy as f32,
            22.0,
            color,
            if th.dark() { 60 } else { 36 },
            (0.0, 0.0),
        );
        paint::fill_circle(surface, (x + 6) as f32, cy as f32, 5.0, color, 255);
        let _ = paint::text(
            surface,
            x + 24,
            th.text_top(cy, 20),
            th.text(20, th.ink).semibold(),
            words.as_str(),
            w - 24,
        );
        if snap.live {
            let since = format::text(format_args!(
                "起動してから {}",
                lasting(snap.since_boot_ms()).as_str()
            ));
            let _ = paint::text(
                surface,
                x + 24,
                th.text_top(cy + 26, 12),
                th.text(12, th.ink_faint),
                since.as_str(),
                w - 24,
            );
        }
        let columns = if w >= 480 { 2 } else { 1 };
        let lines = SERVICE_COUNT as i32 / columns;
        let top = r.y + 92;
        let step = (r.bottom() - 14 - top) / lines;
        let each = (w - 32 * (columns - 1)) / columns;
        for (at, row) in panels::service_rows(snap).iter().enumerate() {
            let (name, icon) = SERVICES[at];
            let at_i = at as i32;
            let (left, cy) = (
                x + at_i / lines * (each + 32),
                top + at_i % lines * step + step / 2,
            );
            let ink = match row.class {
                ServiceClass::Idle => th.ink_faint,
                _ => th.ink,
            };
            widgets::icon(
                surface,
                icon,
                left + 6,
                cy,
                paint::mix(
                    th.card,
                    ink,
                    if row.class == ServiceClass::Idle {
                        0.6
                    } else {
                        0.8
                    },
                ),
            );
            let name_w = paint::text(
                surface,
                left + 24,
                th.text_top(cy, 13),
                th.text(13, ink),
                name,
                each - 24,
            );
            paint::fill_circle(
                surface,
                (left + each - 4) as f32,
                cy as f32,
                3.0,
                row.class.dot(&th, self.live),
                255,
            );
            let _ = paint::text_right(
                surface,
                left + each - 16,
                th.text_top(cy, 12),
                th.text(12, row.class.detail(&th, self.live)),
                told(snap, at, row.class).as_str(),
                each - 24 - name_w - 28,
            );
        }
    }

    fn gauges(&self, surface: &mut Surface<'_>) {
        let th = surface.th;
        let snap = self.snap;
        let [room, screen, machine] = self.plan.gauges;
        if !room.is_empty() {
            let work = &snap.work;
            let (x, cy) = (room.x + INSET, room.y + 68);
            let bars = ShellRect {
                x,
                y: room.bottom() - 42,
                w: room.w - INSET * 2,
                h: 22,
            };
            if work.memory_mib == 0 {
                named_card(surface, room, "メモリ", "");
                figure(surface, (x, cy), 26, ("--", ""), bars.w);
                meter(surface, bars, 0, self.live, self.t);
            } else {
                let used = work.memory_mib.saturating_sub(work.free_mib);
                let permille = (u64::from(used) * 1000 / u64::from(work.memory_mib)) as u32;
                let (all, all_unit) = memory(work.memory_mib);
                let all = format::text(format_args!("全部で {} {all_unit}", all.as_str()));
                named_card(surface, room, "メモリ", all.as_str());
                let (value, unit) = memory(used);
                let unit = format::text(format_args!("{unit} 使っています"));
                figure(
                    surface,
                    (x, cy),
                    26,
                    (value.as_str(), unit.as_str()),
                    bars.w,
                );
                // Little is left: the next window may not open.
                let color = if permille >= 900 {
                    th.attention
                } else {
                    self.live
                };
                meter(
                    surface,
                    bars,
                    permille,
                    color,
                    super::motion::ease_out(self.t),
                );
            }
        }
        if !screen.is_empty() {
            let rate = if snap.refresh_us > 0 {
                let hz = (1_000_000 + snap.refresh_us / 2) / snap.refresh_us;
                format::text(format_args!("毎秒 {hz} 回まで"))
            } else {
                ShellText::EMPTY
            };
            named_card(surface, screen, "画面", rate.as_str());
            let (value, unit) = panels::frame_cost(snap);
            let unit = format::text(format_args!("{unit} で 1 枚を描きました"));
            let x = screen.x + INSET;
            let words = if snap.live { unit.as_str() } else { "" };
            figure(
                surface,
                (x, screen.y + 68),
                26,
                (value.as_str(), words),
                screen.w - INSET * 2,
            );
            let history = snap.history(&snap.frame_us_hist);
            paint::sparkline(
                surface,
                ShellRect {
                    x,
                    y: screen.bottom() - 50,
                    w: screen.w - INSET * 2,
                    h: 34,
                },
                history,
                panels::frame_scale(history),
                self.live,
                None,
                None,
            );
        }
        if !machine.is_empty() {
            named_card(surface, machine, "この機械", "");
            for (at, (name, value)) in self.facts(surface).iter().enumerate() {
                let cy = machine.y + CAPTION_H + 10 + at as i32 * 24;
                let w = paint::text(
                    surface,
                    machine.x + INSET,
                    th.text_top(cy, 12),
                    th.text(12, th.ink_faint),
                    name,
                    machine.w - INSET * 2,
                );
                let _ = paint::text_right(
                    surface,
                    machine.right() - INSET,
                    th.text_top(cy, 12),
                    th.text(12, th.ink),
                    value.as_str(),
                    machine.w - INSET * 2 - w - 12,
                );
            }
        }
    }

    /// What this machine is.
    fn facts(&self, surface: &Surface<'_>) -> [(&'static str, ShellText); 4] {
        let snap = self.snap;
        let (w, h) = surface.pixels();
        let cores = match snap.work.cores {
            0 => format::plain("--"),
            n => format::text(format_args!("{n} 個")),
        };
        let started = match snap.work.started_s {
            0 => format::plain("--"),
            at => {
                let local = format::local_seconds(at, self.layout.utc_offset_min);
                let (_, month, day) = format::civil(local / 86_400);
                format::text(format_args!(
                    "{month}月{day}日 {}",
                    format::clock_hm(local).as_str()
                ))
            }
        };
        [
            ("起動した時刻", started),
            ("CPU の数", cores),
            ("画面", format::text(format_args!("{w} \u{d7} {h}"))),
            (
                "絵を出す係",
                format::plain(if snap.gpu_active { "GPU" } else { "CPU" }),
            ),
        ]
    }

    /// The programs that work most now.
    fn work(&self, surface: &mut Surface<'_>) {
        let r = self.plan.work;
        if r.is_empty() {
            return;
        }
        let th = surface.th;
        named_card(surface, r, "いま働いているもの", "");
        let own = ShellHitV1::SystemPage(ShellSystemPageV1::Programs);
        let touch = self.snap.ui.touch(own);
        // The same press as the head's: only one of them is under the
        // pointer.
        widgets::button(
            surface,
            self.plan.all,
            ALL,
            widgets::ButtonLevel::Quiet,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
        let columns = if r.w >= WIDE { 2 } else { 1 };
        let lines = (r.h - CAPTION_H - 12) / WORK_ROW_H;
        let each = (r.w - INSET * 2 - 40 * (columns - 1)) / columns;
        let most = processes::with_processes(|list| busiest(list));
        let mut rows = most.iter().flatten().take((columns * lines) as usize);
        let mut none = true;
        for at in 0..columns * lines {
            let Some(row) = rows.next() else {
                break;
            };
            none = false;
            let left = r.x + INSET + at / lines * (each + 40);
            let cy = r.y + CAPTION_H + at % lines * WORK_ROW_H + WORK_ROW_H / 2;
            self.program(surface, (left, each, cy), row, false);
        }
        if none {
            let words = if self.snap.process_list == 0 || self.snap.work.busy().is_none() {
                "まだ測っていません"
            } else {
                "いまは、どれも休んでいます"
            };
            let _ = paint::text(
                surface,
                r.x + INSET,
                th.text_top(r.y + CAPTION_H + WORK_ROW_H / 2, 13),
                th.text(13, th.ink_faint),
                words,
                r.w - INSET * 2,
            );
        }
    }

    /// One program: its sign, its name, and how much of a processor it had.
    /// `whole` adds what the page of all programs has room for.
    fn program(
        &self,
        surface: &mut Surface<'_>,
        (x, w, cy): (i32, i32, i32),
        row: &ShellProcessV1,
        whole: bool,
    ) {
        const METER_W: i32 = 93;
        const SHARE_W: i32 = 52;
        let th = surface.th;
        let (name, icon) = program_name(row);
        widgets::icon(surface, icon, x + 7, cy, paint::mix(th.card, th.ink, 0.8));
        let meter_x = x + w - SHARE_W - METER_W;
        let words_end = if whole {
            x + w * 58 / 100
        } else {
            meter_x - 12
        };
        let name_w = paint::text(
            surface,
            x + 26,
            th.text_top(cy, 13),
            th.text(13, th.ink),
            name,
            words_end - x - 26,
        );
        let known = !row.name.is_empty();
        if whole {
            // The name it goes by in the numbers, for who meets it there.
            let own = if known && row.name.as_str() != name {
                format::text(format_args!("{} · {}", row.name.as_str(), row.pid))
            } else {
                format::text(format_args!("{}", row.pid))
            };
            let from = x + 26 + name_w + 10;
            let _ = paint::text(
                surface,
                from,
                th.text_top(cy, 12),
                th.text(12, th.ink_faint),
                own.as_str(),
                words_end - from,
            );
            let (state, ink) = if row.waiting {
                ("待っています", th.ink_faint)
            } else {
                ("動いています", th.ink_soft)
            };
            let _ = paint::text(
                surface,
                x + w * 60 / 100,
                th.text_top(cy, 12),
                th.text(12, ink),
                state,
                meter_x - 12 - x - w * 60 / 100,
            );
        }
        let bars = ShellRect {
            x: meter_x,
            y: cy - 6,
            w: METER_W,
            h: 12,
        };
        meter(
            surface,
            bars,
            u32::from(row.cpu_permille.unwrap_or(0)),
            self.live,
            super::motion::ease_out(self.t),
        );
        let _ = paint::text_right(
            surface,
            x + w,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            row.cpu_permille
                .map_or(format::plain("\u{2014}"), share)
                .as_str(),
            SHARE_W - 6,
        );
    }

    /// Everything that runs: what a person started, then the system's own.
    fn programs(&self, surface: &mut Surface<'_>) {
        let th = surface.th;
        let page = self.plan.page;
        if self.snap.process_list == 0 {
            let r = ShellRect {
                h: CAPTION_H + ROW_H,
                ..page
            };
            named_card(surface, r, "プログラム", "");
            let _ = paint::text(
                surface,
                r.x + INSET,
                th.text_top(r.y + CAPTION_H + ROW_H / 2 - 6, 13),
                th.text(13, th.ink_faint),
                "一覧はまだありません",
                r.w - INSET * 2,
            );
            return;
        }
        processes::with_processes(|list| {
            let own = |row: &&ShellProcessV1| row.kind != ShellProcessKindV1::Service;
            let count = list.rows().filter(own).count() as i32;
            let services = list.len() as i32 - count;
            // What a person opened comes first: the system's own are always
            // the same, and give way while there is more to show.
            let row_h = program_row_height(page.h, count, services);
            let tall = |rows: i32| GROUP_PAD + rows.max(1) * row_h;
            let room = (page.h - GAP - tall(services.min(3))).max(tall(1));
            let above = tall(count).min(room);
            let below = page.h - GAP - above;
            let mut hidden = list.more() as i32;
            let mut y = page.y;
            for (name, title, services_only, room) in [
                ("アプリ", "あなたが開いたもの", false, above),
                (
                    "システムの係",
                    "Kagiroi がいつも動かしているもの",
                    true,
                    below,
                ),
            ] {
                let rows = if services_only { services } else { count };
                let fit = ((room - GROUP_PAD) / row_h).max(1);
                let shown = rows.min(fit);
                let r = ShellRect {
                    y,
                    h: tall(shown),
                    ..page
                };
                if r.bottom() > page.bottom() {
                    hidden += rows;
                    continue;
                }
                y = r.bottom() + GAP;
                hidden += rows - shown;
                named_card(surface, r, name, title);
                let line = |at: i32| r.y + CAPTION_H + at * row_h + row_h / 2;
                if rows == 0 {
                    let _ = paint::text(
                        surface,
                        r.x + INSET,
                        th.text_top(line(0), 13),
                        th.text(13, th.ink_faint),
                        "開いているアプリはありません",
                        r.w - INSET * 2,
                    );
                }
                let mine = list.rows().filter(|row| own(row) != services_only);
                for (at, row) in mine.take(shown as usize).enumerate() {
                    self.program(
                        surface,
                        (r.x + INSET, r.w - INSET * 2, line(at as i32)),
                        row,
                        true,
                    );
                }
            }
            if hidden > 0 && y + 14 <= page.bottom() + PAD {
                let more = format::text(format_args!("ほかに {hidden} 個動いています"));
                let _ = paint::text(
                    surface,
                    page.x + 2,
                    th.text_top(y + 2, 12),
                    th.text(12, th.ink_faint),
                    more.as_str(),
                    page.w,
                );
            }
        });
    }
}

/// Share spare space between rows only when both groups fit in full.
fn program_row_height(height: i32, apps: i32, services: i32) -> i32 {
    let lines = apps.max(1) + services.max(1);
    ((height - GAP - 2 * GROUP_PAD) / lines).clamp(ROW_H, 52)
}

// ---- the numbers ------------------------------------------------------------------

const LINE_H: i32 = 24;
const SERVICES_H: i32 = CAPTION_H + SERVICE_COUNT as i32 * LINE_H + 12;
const COUNTS_H: i32 = 112;
/// Narrower than this the services and the drawing stand one under the other.
const BESIDE: i32 = 620;

/// Where the parts of the numbers stand: the services and the drawing, the
/// counts, the boot. One that does not fit is empty and not drawn.
fn number_parts(page: ShellRect) -> [ShellRect; 4] {
    let beside = page.w >= BESIDE;
    let left_w = if beside {
        (page.w - GAP) * 45 / 100
    } else {
        page.w
    };
    let mut y = page.y;
    let services = ShellRect {
        w: left_w,
        h: SERVICES_H,
        ..page
    };
    let screen = if beside {
        ShellRect {
            x: page.x + left_w + GAP,
            w: page.w - left_w - GAP,
            h: SERVICES_H,
            ..page
        }
    } else {
        y += SERVICES_H + GAP;
        ShellRect {
            y,
            h: SERVICES_H,
            ..page
        }
    };
    y += SERVICES_H + GAP;
    let counts = ShellRect {
        y,
        h: COUNTS_H,
        ..page
    };
    let boot_y = counts.bottom() + GAP;
    let rows = panels::STARTUP_ROWS as i32;
    let row_h = ((page.bottom() - boot_y - CAPTION_H - 14) / rows).clamp(panels::STARTUP_ROW_H, 28);
    let boot = ShellRect {
        y: boot_y,
        h: CAPTION_H + rows * row_h + 14,
        ..page
    };
    [services, screen, counts, boot].map(|part| {
        if part.bottom() <= page.bottom() {
            part
        } else {
            ShellRect::EMPTY
        }
    })
}

/// A number in a row of `count`: what it is, the number, and the name it has
/// elsewhere.
fn number(
    surface: &mut Surface<'_>,
    r: ShellRect,
    top: i32,
    (count, at): (usize, usize),
    (label, value, unit, known_as): (&str, &str, &str, &str),
) {
    let th = surface.th;
    let w = (r.w - INSET * 2) / count as i32;
    let x = r.x + INSET + at as i32 * w;
    for (y, words) in [(top, label), (top + 46, known_as)] {
        let _ = paint::text(
            surface,
            x,
            th.text_top(y, 12),
            th.text(12, th.ink_faint),
            words,
            w - 8,
        );
    }
    let unit = if value == "--" { "" } else { unit };
    figure(surface, (x, top + 23), 18, (value, unit), w - 8);
}

impl Face<'_> {
    /// What the other pages are made of.
    fn numbers(&self, surface: &mut Surface<'_>) {
        let th = surface.th;
        let snap = self.snap;
        let [services, screen, counts, startup] = number_parts(self.plan.page);
        if !services.is_empty() {
            named_card(surface, services, "サービス", "");
            for (at, row) in panels::service_rows(snap).iter().enumerate() {
                let cy = services.y + CAPTION_H + at as i32 * LINE_H + LINE_H / 2;
                paint::fill_circle(
                    surface,
                    (services.x + INSET + 3) as f32,
                    cy as f32,
                    3.0,
                    row.class.dot(&th, self.live),
                    255,
                );
                let name_w = paint::text(
                    surface,
                    services.x + INSET + 16,
                    th.text_top(cy, 13),
                    th.text(13, th.ink),
                    row.name,
                    150,
                );
                let _ = paint::text_right(
                    surface,
                    services.right() - INSET,
                    th.text_top(cy, 12),
                    th.text(12, row.class.detail(&th, self.live)),
                    row.detail.as_str(),
                    services.w - INSET * 2 - 16 - name_w - 12,
                );
            }
        }
        if !screen.is_empty() {
            self.drawing(surface, screen);
        }
        if !counts.is_empty() {
            named_card(surface, counts, "数えているもの", "");
            let [faults, doorbells] = panels::rates(snap);
            let value = |v: u64| {
                if snap.live {
                    format::compact(v)
                } else {
                    format::plain("--")
                }
            };
            let cells = [
                (
                    "プログラム",
                    value(u64::from(snap.process_count)),
                    "個",
                    "プロセス",
                ),
                ("画面の描き直し", value(u64::from(snap.fps)), "/ 秒", "fps"),
                ("メモリの割り当て", faults, "/ 秒", "ページフォールト"),
                ("GPU への合図", doorbells, "/ 秒", "ドアベル"),
                (
                    "持っている権限",
                    value(u64::from(snap.caps_total)),
                    "個",
                    "capability",
                ),
            ];
            for (at, (label, value, unit, known_as)) in cells.iter().enumerate() {
                number(
                    surface,
                    counts,
                    counts.y + CAPTION_H + 6,
                    (cells.len(), at),
                    (label, value.as_str(), unit, known_as),
                );
            }
        }
        if !startup.is_empty() {
            let took = snap.startup.ready_ms().map_or(ShellText::EMPTY, |ready| {
                format::text(format_args!("電源から {}", format::seconds(ready).as_str()))
            });
            named_card(surface, startup, "起動にかかった時間", took.as_str());
            let now = snap.uptime_ms;
            let span = boot::span_ms(&snap.startup, now);
            let steps = boot::steps(&snap.startup, now, span);
            let rows = startup.y + CAPTION_H;
            // In line with the words above it.
            let aside = INSET - th.card_pad();
            let within = ShellRect {
                x: startup.x + aside,
                w: startup.w - aside * 2,
                ..startup
            };
            let table = boot::Table {
                y: rows,
                row_h: (startup.h - CAPTION_H - 14) / panels::STARTUP_ROWS as i32,
                ..panels::startup_table(&th, within)
            };
            for (at, label) in ShellStartupV1::LABELS.iter().enumerate() {
                let time = boot::row_time(&snap.startup, at, steps[at], now);
                boot::row(
                    surface,
                    &table,
                    rows + at as i32 * table.row_h,
                    (*label, steps[at], time.as_ref().map(|time| time.as_str())),
                    0,
                    (0.0, 1.0),
                    th.card,
                );
            }
        }
    }

    /// What a picture costs, over everything the history holds, and how long
    /// a press or a key took to show in one.
    fn drawing(&self, surface: &mut Surface<'_>, r: ShellRect) {
        let th = surface.th;
        let snap = self.snap;
        named_card(surface, r, "画面の描画", "点線は目安の 4.0 ms");
        let (value, unit) = panels::frame_cost(snap);
        let unit = format::text(format_args!("{unit} 直前の 1 枚"));
        let x = r.x + INSET;
        let words = if snap.live { unit.as_str() } else { "" };
        figure(
            surface,
            (x, r.y + CAPTION_H + 14),
            26,
            (value.as_str(), words),
            r.w - INSET * 2,
        );
        let history = snap.history(&snap.frame_us_hist);
        let values = r.bottom() - 74;
        let top = r.y + CAPTION_H + 36;
        paint::sparkline(
            surface,
            ShellRect {
                x,
                y: top,
                w: r.w - INSET * 2,
                h: (values - 14 - top).max(20),
            },
            history,
            panels::frame_scale(history),
            self.live,
            Some((panels::INPUT_BUDGET_US, th.attention, "")),
            None,
        );
        let [most, worst, count] = panels::input_latency(snap);
        let cells = [
            ("操作から表示まで", most.0, most.1, "95% がこれ以内"),
            ("いちばん遅い", worst.0, worst.1, "同じ期間の中で"),
            ("測った操作", count.0, "回", "いちばん新しい分"),
        ];
        for (at, (label, value, unit, note)) in cells.iter().enumerate() {
            number(
                surface,
                r,
                values + 8,
                (cells.len(), at),
                (label, value.as_str(), unit, note),
            );
        }
    }
}

/// The number in the middle of the dial, in grains, and what it is of.
fn dial_words(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    busy: Option<u16>,
    ago: Option<usize>,
) {
    const PITCH: f32 = 4.4;
    let th = surface.th;
    let value = busy.map_or(format::plain("--"), |busy| {
        format::text(format_args!("{}", (busy.min(1000) + 5) / 10))
    });
    let cells = value.as_str().chars().count();
    let (w, h) = (dots::digits_width(cells, PITCH), dots::digits_height(PITCH));
    let sign = th.text(14, th.ink_soft);
    let sign_w = if busy.is_some() {
        paint::measure("%", sign) + 5
    } else {
        0
    };
    let x = cx as i32 - (w + sign_w) / 2;
    let y = cy as i32 - h / 2 - 8;
    dots::digits(
        surface,
        (x, y),
        PITCH,
        (value.as_str(), cells),
        None,
        th.ink,
        1.0,
    );
    if busy.is_some() {
        let _ = paint::text(
            surface,
            x + w + 5,
            th.text_top(y + h - 6, 14),
            sign,
            "%",
            sign_w,
        );
    }
    let under = match ago {
        None if busy.is_none() => format::plain("まだ測っていません"),
        None => format::plain("CPU"),
        Some(0) => format::plain("いま"),
        Some(age) => format::text(format_args!("{age} 秒前")),
    };
    let style = th.text(12, th.ink_faint);
    let under_w = paint::measure(under.as_str(), style);
    let _ = paint::text(
        surface,
        cx as i32 - under_w / 2,
        th.text_top(y + h + 17, 12),
        style,
        under.as_str(),
        under_w + 2,
    );
}

/// The programs with the largest shares, those that had none left out.
pub(super) fn busiest(list: &ShellProcessListV1) -> [Option<ShellProcessV1>; 8] {
    let mut most = [None::<ShellProcessV1>; 8];
    for row in list.rows() {
        let Some(own) = row.cpu_permille.filter(|own| *own > 0) else {
            continue;
        };
        let at = most
            .iter()
            .position(|kept| kept.is_none_or(|kept| kept.cpu_permille.unwrap_or(0) < own));
        if let Some(at) = at {
            most[at..].rotate_right(1);
            most[at] = Some(*row);
        }
    }
    most
}

/// Draws the page in the work area.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let Some(page) = ShellSystemPageV1::of(&snap.ui) else {
        return;
    };
    let face = Face {
        layout,
        snap,
        plan: plan(layout, page),
        live,
        t: super::motion::progress(snap.ui.system.gone(snap.anim_ms), COME_MS),
    };
    face.head(surface, page);
    match page {
        ShellSystemPageV1::Overview => {
            face.hero(surface);
            face.gauges(surface);
            face.work(surface);
        }
        ShellSystemPageV1::Programs => face.programs(surface),
        ShellSystemPageV1::Numbers => face.numbers(surface),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ShellConfigV1, ShellNameV1, ShellProcessSeenV1, shell_layout};
    use super::*;

    #[test]
    fn a_large_bench_centers_the_system_and_keeps_long_lists_readable() {
        let layout = shell_layout(2560, 1440, &ShellConfigV1::DEFAULT, true, 9, 16)
            .unwrap()
            .with_view(ShellViewV1::System);
        let area = layout.main;
        let p = plan(&layout, ShellSystemPageV1::Overview);
        assert!(p.work.bottom() <= area.bottom());
        assert!(((p.hero.x - area.x) - (area.right() - p.hero.right())).abs() <= 1);
        let top = p.head.y - HEAD_TOP - area.y;
        let bottom = area.bottom() - p.work.bottom() - PAD;
        assert!(top > 0 && (top - bottom).abs() <= 1);
        for width in [area.w, BESIDE + 2 * PAD - 1] {
            let mut bench = layout;
            bench.main.w = width;
            let page = plan(&bench, ShellSystemPageV1::Numbers).page;
            let parts = number_parts(page);
            assert!(parts.iter().all(|part| !part.is_empty()));
            let bottom = page.bottom() - parts[3].bottom();
            assert!((0..panels::STARTUP_ROWS as i32).contains(&bottom));
        }

        let compact = program_row_height(p.page.h, 4, 6);
        assert!(compact > ROW_H);
        assert!(2 * GROUP_PAD + GAP + 10 * compact <= p.page.h);
        let list: [ShellProcessSeenV1; 24] = core::array::from_fn(|at| ShellProcessSeenV1 {
            pid: at as u32 + 1,
            group: 0,
            waiting: true,
            kind: ShellProcessKindV1::Program,
            name: ShellNameV1::EMPTY,
            stamp: None,
            cpu_permille: None,
        });
        processes::set_shell_processes(ShellProcessListV1::of(&list, 0));
        let page = plan(
            &layout.with_view(ShellViewV1::Processes),
            ShellSystemPageV1::Programs,
        )
        .page;
        assert!(page.h >= 2 * GROUP_PAD + GAP + 25 * ROW_H);
        assert!(page.bottom() <= area.bottom() - PAD);
        assert_eq!(program_row_height(page.h, 24, 0), ROW_H);
    }
}
