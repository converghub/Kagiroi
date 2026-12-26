//! The updates view: what arrived for this desktop, what runs on it now, and
//! the moments it can go back to.
//!
//! Top to bottom: a card with the one thing there is to know or to press; the
//! system as a building, the Kernel at its foot and the programs on top, with
//! every package in its storey, so that where an update goes is seen before it
//! goes in; and the generations of the package store as two lines of dots. A
//! press on a dot says what would change on the way there, and a button goes.
//!
//! A second page is the shelf (`update_shelf.rs`): what can be put in.
//!
//! What the view shows is the caller's ([`set_shell_updates`]). It is kept
//! beside the snapshot, which carries only its number
//! (`ShellSnapshotV1::updates`), like the list of processes. What a press asks
//! for is the caller's too (`ShellIoV1::Update`).

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString as _};
use alloc::vec::Vec;

use super::apps::ShellCommandV1;
use super::config::ShellConfigV1;
use super::dots;
use super::layout::{ShellLayoutV1, ShellRect};
use super::paint::{self, Rgb, Surface};
use super::palette::{ShellFocusV1, ShellIoV1, ShellOutcomeV1};
use super::pointer::{ShellHitV1, ShellUiV1, ShellViewV1};
use super::snapshot::ShellSnapshotV1;
use super::theme::ShellThemeV1;
use super::update_board::{
    ShellPackageStateV1, ShellPackageV1, ShellReachV1, ShellStoreyV1, ShellUpdateChangeV1,
    ShellUpdateMakingV1, ShellUpdateWaitingV1, ShellUpdateWayV1, ShellUpdatesV1,
};
use super::widgets::{self, ButtonLevel, Icon, Touch};

#[path = "update_shelf.rs"]
mod shelf;

// ---- what the view shows ----------------------------------------------------

impl ShellStoreyV1 {
    const ALL: [Self; 4] = [Self::Programs, Self::Services, Self::Desktop, Self::Kernel];

    const fn name(self) -> &'static str {
        match self {
            Self::Programs => "アプリ",
            Self::Services => "サービス",
            Self::Desktop => "デスクトップ",
            Self::Kernel => "カーネル",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Programs => Icon::Launch,
            Self::Services => Icon::Processes,
            Self::Desktop => Icon::Windows,
            Self::Kernel => Icon::Core,
        }
    }
}

struct Kept {
    board: ShellUpdatesV1,
    number: u32,
}

static UPDATES: spin::Mutex<Kept> = spin::Mutex::new(Kept {
    board: ShellUpdatesV1::EMPTY,
    number: 0,
});

/// Puts `board` in place. Gives its number, which goes into
/// `ShellSnapshotV1::updates`, when it shows anything new.
pub fn set_shell_updates(board: ShellUpdatesV1) -> Option<u32> {
    let mut kept = UPDATES.lock();
    if kept.number != 0 && kept.board == board {
        return None;
    }
    kept.board = board;
    kept.number = kept.number.wrapping_add(1).max(1);
    Some(kept.number)
}

pub(super) fn with_board<R>(read: impl FnOnce(&ShellUpdatesV1) -> R) -> R {
    read(&UPDATES.lock().board)
}

/// True while something of the board moves by itself, in this view or in the
/// city, which shows it too.
pub fn shell_updates_stir(snap: &ShellSnapshotV1) -> bool {
    snap.ui.palette.is_none() && with_board(ShellUpdatesV1::stirs)
}

// ---- presses ------------------------------------------------------------------

/// A part of the view that acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellUpdatesPressV1 {
    /// The update of this mark goes in.
    Apply(u64),
    /// One step back.
    Undo,
    /// Updates go in without asking, or not.
    Auto(bool),
    /// Looks at a generation: of one's own programs or of the system.
    Moment(bool, u64),
    /// Goes to it.
    Go(bool, u64),
    /// Opens the program at this place of the board's packages.
    Open(u16),
    /// Shows the shelf, or what is in use.
    Page(bool),
    /// Turns to this leaf of the shelf.
    Leaf(u8),
    /// The package of the shelf that this names goes in.
    Put(u64),
    /// The package in use that this names goes out.
    Take(u64),
    /// Opens the program at this place of the shelf.
    Start(u16),
}

/// What the view keeps of the person's doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellUpdatesUiV1 {
    /// The generation looked at.
    at: Option<(bool, u64)>,
    /// Where the keyboard is, once a key was used.
    focus: Option<ShellUpdatesPressV1>,
    /// The shelf is shown, and this leaf of it.
    shelf: bool,
    leaf: u8,
}

impl ShellUpdatesUiV1 {
    pub(super) const NEW: Self = Self {
        at: None,
        focus: None,
        shelf: false,
        leaf: 0,
    };

    /// Whether the shelf is shown, and not what is in use now.
    pub(super) const fn on_shelf(&self) -> bool {
        self.shelf
    }
}

/// A key the view takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellUpdatesKeyV1 {
    Left,
    Right,
    Up,
    Down,
    Next,
    Back,
    Enter,
    Esc,
}

pub(super) const fn is_own(hit: ShellHitV1) -> bool {
    matches!(hit, ShellHitV1::Updates(_))
}

/// Does what stands behind `press`.
pub(super) fn pressed(
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    press: ShellUpdatesPressV1,
) -> ShellOutcomeV1 {
    use ShellUpdatesPressV1::{Go, Leaf, Moment, Open, Page, Start};
    if let Open(at) | Start(at) = press {
        let run = with_board(|board| {
            let at = usize::from(at);
            let opens = match press {
                Open(_) => &board.packages.get(at)?.opens,
                _ => &board.shelf.get(at).filter(|offer| offer.here())?.opens,
            };
            ShellCommandV1::new(opens.as_ref()?)
        });
        if run.is_some() {
            ui.view = ShellViewV1::Terminal;
        }
        return ShellOutcomeV1 {
            run,
            focus: run.map(|_| ShellFocusV1::Terminal),
            ..ShellOutcomeV1::of(cfg, ui)
        };
    }
    if let Page(_) | Leaf(_) = press {
        ui.updates.at = None;
        match press {
            Page(shelf) => (ui.updates.shelf, ui.updates.leaf) = (shelf, 0),
            Leaf(leaf) => ui.updates.leaf = leaf,
            _ => {}
        }
        return ShellOutcomeV1::of(cfg, ui);
    }
    if let Moment(own, number) = press {
        ui.updates.at = (ui.updates.at != Some((own, number))).then_some((own, number));
        return ShellOutcomeV1::of(cfg, ui);
    }
    if matches!(press, Go(..)) {
        ui.updates.at = None;
        ui.updates.focus = ui.updates.focus.map(|_| Moment(true, 0));
    }
    ShellOutcomeV1 {
        io: Some(ShellIoV1::Update(press)),
        ..ShellOutcomeV1::of(cfg, ui)
    }
}

/// A key while the view is shown.
pub fn shell_updates_key(
    layout: &ShellLayoutV1,
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    key: ShellUpdatesKeyV1,
) -> ShellOutcomeV1 {
    use ShellUpdatesKeyV1 as K;
    use ShellUpdatesPressV1 as P;
    let layout = &layout.in_units();
    if key == K::Esc {
        if ui.updates.at.take().is_some() {
            return ShellOutcomeV1::of(cfg, ui);
        }
        ui.view = ShellViewV1::Terminal;
        return ShellOutcomeV1 {
            focus: Some(ShellFocusV1::Terminal),
            ..ShellOutcomeV1::of(cfg, ui)
        };
    }
    let parts = with_board(|board| presses(layout, board, &ui.updates, 0));
    let at = ui
        .updates
        .focus
        .and_then(|focus| parts.iter().position(|(_, press)| *press == focus));
    let next = match (key, at) {
        (K::Enter, at) => {
            let press = match at.map(|at| parts[at].1) {
                // Without a choice of its own Enter is the card's button.
                None => parts
                    .iter()
                    .map(|(_, press)| *press)
                    .find(|press| matches!(press, P::Apply(_))),
                Some(P::Moment(own, number))
                    if with_board(|b| b.moment(own, number).is_some_and(|m| !m.now)) =>
                {
                    Some(P::Go(own, number))
                }
                press => press.filter(|press| !matches!(press, P::Moment(..))),
            };
            return match press {
                Some(press) => pressed(cfg, ui, press),
                None => ShellOutcomeV1::of(cfg, ui),
            };
        }
        (_, None) => (!parts.is_empty()).then_some(0),
        (K::Next, Some(at)) => Some((at + 1) % parts.len()),
        (K::Back, Some(at)) => Some((at + parts.len() - 1) % parts.len()),
        (key, Some(at)) => beside(&parts, at, key).or(Some(at)),
    };
    ui.updates.focus = next.map(|at| parts[at].1);
    if let Some(P::Moment(own, number)) = ui.updates.focus {
        ui.updates.at = Some((own, number));
    }
    ShellOutcomeV1::of(cfg, ui)
}

/// The part next to part `at` in the direction of an arrow key.
fn beside(
    parts: &[(ShellRect, ShellUpdatesPressV1)],
    at: usize,
    key: ShellUpdatesKeyV1,
) -> Option<usize> {
    let center = |r: ShellRect| (r.x + r.w / 2, r.y + r.h / 2);
    let (x, y) = center(parts[at].0);
    let far = |r: ShellRect| {
        let (dx, dy) = (center(r).0 - x, center(r).1 - y);
        let (along, across) = match key {
            ShellUpdatesKeyV1::Left => (-dx, dy.abs()),
            ShellUpdatesKeyV1::Right => (dx, dy.abs()),
            ShellUpdatesKeyV1::Up => (-dy, dx.abs()),
            _ => (dy, dx.abs()),
        };
        let level = matches!(key, ShellUpdatesKeyV1::Left | ShellUpdatesKeyV1::Right);
        (along > 6 && !(level && across > 20)).then_some(along * if level { 1 } else { 8 } + across)
    };
    (0..parts.len())
        .filter_map(|other| Some((far(parts[other].0)?, other)))
        .min()
        .map(|(_, other)| other)
}

/// The part of the view at a point.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    with_board(|board| presses(layout, board, &snap.ui.updates, snap.uptime_ms))
        .into_iter()
        .find(|(r, _)| r.contains(x, y))
        .map(|(_, press)| ShellHitV1::Updates(press))
}

// ---- geometry -------------------------------------------------------------------

const PAD: i32 = 22;
const GAP: i32 = 12;
/// The card at the top, and the room of its sign.
const CARD_H: i32 = 104;
const SIGN_W: i32 = 88;
const BUTTON_H: i32 = 32;
/// The storeys, and their names at the left.
const STOREY_H: i32 = 42;
const STOREY_GAP: i32 = 3;
const NAME_W: i32 = 132;
const CHIP_H: i32 = 28;
/// The generations.
const HEAD_H: i32 = 40;
const LANE_H: i32 = 46;
const STEP_MIN: i32 = 92;
const STEP_MAX: i32 = 190;
const LINE_H: i32 = 20;

struct Places {
    auto: ShellRect,
    card: ShellRect,
    building: ShellRect,
    moments: ShellRect,
    past: ShellRect,
}

/// Where the parts stand in the work area. One that has no room is empty.
fn places(th: &ShellThemeV1, main: ShellRect) -> Places {
    let (x, w) = (main.x + PAD, main.w - PAD * 2);
    let bottom = main.bottom() - 14;
    let mut y = main.y + 62;
    let mut take = |h: i32| {
        let r = ShellRect { x, y, w, h };
        if h <= 0 || r.bottom() > bottom {
            return ShellRect::EMPTY;
        }
        y += h + GAP;
        r
    };
    let card = take(CARD_H);
    let building = take(STOREY_H * 4 + STOREY_GAP * 3);
    let moments = take(HEAD_H + LANE_H * 2 + 6);
    // The rest is the past's, when a few lines have room.
    let past = ShellRect {
        x,
        y,
        w,
        h: (bottom - y).min(HEAD_H + LINE_H * 8),
    };
    let auto_w = paint::measure(AUTO, th.text(13, th.ink)) + 46;
    Places {
        auto: ShellRect {
            x: x + w - auto_w,
            y: main.y + 22,
            w: auto_w,
            h: 26,
        },
        card,
        building,
        moments,
        past: if past.h < HEAD_H + LINE_H {
            ShellRect::EMPTY
        } else {
            past
        },
    }
}

fn storey(building: ShellRect, at: usize) -> ShellRect {
    ShellRect {
        y: building.y + at as i32 * (STOREY_H + STOREY_GAP),
        h: STOREY_H,
        ..building
    }
}

fn lane(moments: ShellRect, own: bool) -> ShellRect {
    ShellRect {
        x: moments.x + NAME_W,
        y: moments.y + HEAD_H + if own { 0 } else { LANE_H },
        w: moments.w - NAME_W - 14,
        h: LANE_H,
    }
}

/// The generations of a lane that have room, oldest first, and where each
/// stands. The newest ones and the one in use are always among them.
fn lane_moments(r: ShellRect, board: &ShellUpdatesV1, own: bool) -> Vec<(ShellRect, usize)> {
    let of_lane: Vec<usize> = (0..board.moments.len())
        .filter(|at| board.moments[*at].own == own)
        .collect();
    let room = (r.w / STEP_MIN).max(1) as usize;
    let now = of_lane.iter().position(|at| board.moments[*at].now);
    let first = of_lane.len().saturating_sub(room).min(now.unwrap_or(0));
    let shown = &of_lane[first..(first + room).min(of_lane.len())];
    let step = (r.w / shown.len().max(1) as i32).clamp(STEP_MIN, STEP_MAX);
    shown
        .iter()
        .enumerate()
        .map(|(place, at)| {
            let x = r.x + place as i32 * step;
            (ShellRect { x, w: step, ..r }, *at)
        })
        .collect()
}

/// Every part that acts at `now_ms`, in the order of the Tab key.
fn presses(
    layout: &ShellLayoutV1,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
    now_ms: u64,
) -> Vec<(ShellRect, ShellUpdatesPressV1)> {
    let th = &layout.theme;
    let mut out = Vec::new();
    if !board.store {
        return out;
    }
    let pages = pages(th, layout.main, board).map(|(r, press, _)| (r, press));
    if ui.shelf {
        out.extend(shelf::presses(th, layout.main, board, ui));
        out.extend(pages);
        return out;
    }
    let places = places(th, layout.main);
    if !places.card.is_empty() {
        out.extend(
            card_buttons(th, places.card, &headline(board, 0))
                .into_iter()
                .map(|(r, press, ..)| (r, press)),
        );
    }
    let programs = storey(places.building, 0);
    if !places.building.is_empty() {
        let row = placed(th, programs, ShellStoreyV1::ALL[0], board, now_ms);
        out.extend(
            row.chips
                .iter()
                .filter_map(|(r, chip, ..)| Some((*r, chip.press()?))),
        );
    }
    if !places.moments.is_empty() {
        if let Some((r, press, _)) = go_button(th, places.moments, board, ui) {
            out.push((r, press));
        }
        for own in [true, false] {
            for (r, at) in lane_moments(lane(places.moments, own), board, own) {
                let moment = &board.moments[at];
                out.push((r, ShellUpdatesPressV1::Moment(own, moment.number)));
            }
        }
    }
    out.push((places.auto, ShellUpdatesPressV1::Auto(!board.auto)));
    out.extend(pages);
    out
}

/// The two pages, beside the title.
fn pages(
    th: &ShellThemeV1,
    main: ShellRect,
    board: &ShellUpdatesV1,
) -> [(ShellRect, ShellUpdatesPressV1, String); 2] {
    let shelf = match board.shelf.len() {
        0 => "棚".to_string(),
        count => format!("棚 {count}"),
    };
    let mut x = main.x + PAD + paint::measure(TITLE, th.text(18, th.ink).semibold()) + 16;
    [("いま".to_string(), false), (shelf, true)].map(|(label, page)| {
        // As wide chosen as not.
        let w = paint::measure(&label, th.text(13, th.ink).semibold()) + 28;
        let r = ShellRect {
            x,
            y: main.y + 21,
            w,
            h: 28,
        };
        x += w;
        (r, ShellUpdatesPressV1::Page(page), label)
    })
}

/// The button that goes to the generation looked at.
fn go_button(
    th: &ShellThemeV1,
    moments: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Option<(ShellRect, ShellUpdatesPressV1, &'static str)> {
    let (own, number) = ui.at?;
    let moment = board.moment(own, number).filter(|moment| !moment.now)?;
    let now = board.moments.iter().find(|m| m.own == own && m.now)?;
    let label = if moment.number < now.number {
        "この時点に戻す"
    } else {
        "この時点に進む"
    };
    let w = widgets::button_width(th, label);
    let r = ShellRect {
        x: moments.right() - 14 - w,
        y: moments.y + (HEAD_H - 26) / 2,
        w,
        h: 26,
    };
    Some((r, ShellUpdatesPressV1::Go(own, number), label))
}

// ---- the card -------------------------------------------------------------------

const TITLE: &str = "更新";
const AUTO: &str = "届いたらそのまま入れる";
const UNDO: &str = "一つ前に戻す";

/// The picture at the left of the card.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sign {
    /// Nothing to do.
    Calm,
    /// A parcel; `true` while it can be opened.
    Parcel(bool),
    /// A ring of dots, so many thousandths of it lit.
    Ring(u16),
    Attention,
}

struct Headline {
    sign: Sign,
    title: String,
    /// The versions of the one package it is about.
    versions: Option<(String, String)>,
    untested: bool,
    /// What is new, in the words of who made it.
    news: Vec<String>,
    lines: Vec<String>,
    cautions: Vec<String>,
    buttons: Vec<(ShellUpdatesPressV1, &'static str, ButtonLevel)>,
}

impl Headline {
    fn of(sign: Sign, title: impl Into<String>, line: impl Into<String>) -> Self {
        Self {
            sign,
            title: title.into(),
            versions: None,
            untested: false,
            news: Vec::new(),
            lines: alloc::vec![line.into()],
            cautions: Vec::new(),
            buttons: Vec::new(),
        }
    }
}

/// How long until `until_ms`, in whole seconds, and as thousandths of the
/// trial.
fn left(until_ms: u64, now_ms: u64) -> (u64, u16) {
    let left = until_ms.saturating_sub(now_ms);
    (left.div_ceil(1000), (left / 20).min(1000) as u16)
}

/// The one thing there is to say. `now_ms` is on the clock of `uptime_ms`.
fn headline(board: &ShellUpdatesV1, now_ms: u64) -> Headline {
    use ShellPackageStateV1 as S;
    use ShellUpdatesPressV1 as P;
    if !board.store {
        return Headline::of(
            Sign::Calm,
            "更新を受け取るディスクがありません",
            "保存用のディスクを付けて起動すると、ここに更新が届きます。",
        );
    }
    if board.working {
        return Headline::of(
            Sign::Ring(0),
            "切り替えています",
            "開いている物はそのまま使えます。",
        );
    }
    if let Some(trouble) = &board.trouble {
        let (what, why) = trouble.split_once(": ").unwrap_or((trouble, ""));
        return Headline::of(Sign::Attention, what, why);
    }
    if let Some(waiting) = &board.waiting {
        return waiting_headline(waiting);
    }
    let undo = board.undo.then_some((P::Undo, UNDO, ButtonLevel::Normal));
    let find = |wanted: fn(&S) -> bool| board.packages.iter().find(|p| wanted(&p.state));
    if let Some(package) = find(|state| matches!(state, S::Arrives(_)))
        && let S::Arrives(done) = package.state
    {
        return Headline::of(
            Sign::Ring(done),
            format!("{} {} を読み込んでいます", package.name, package.version),
            format!("{}%。開いている物はそのまま使えます。", done / 10),
        );
    }
    if let Some(package) = find(|state| matches!(state, S::Trial(_)))
        && let S::Trial(until_ms) = package.state
    {
        let (secs, share) = left(until_ms, now_ms);
        let wait = if until_ms == 0 {
            String::new()
        } else {
            format!("あと {secs} 秒。")
        };
        let back = if package.storey == ShellStoreyV1::Kernel {
            "この間に別の版へ替えることもできます。"
        } else {
            "うまく動かなければ、自動で前の版に戻ります。"
        };
        return Headline {
            buttons: undo.into_iter().collect(),
            ..Headline::of(
                Sign::Ring(if until_ms == 0 { 0 } else { share }),
                format!("{} {} を試しています", package.name, package.version),
                format!("{wait}{back}"),
            )
        };
    }
    if let Some(mac) = &board.mac {
        return mac_headline(mac, now_ms);
    }
    if let Some(package) = find(|state| matches!(state, S::Refused { .. }))
        && let S::Refused { runs, why } = &package.state
    {
        let (what, more) = why.split_once(": ").unwrap_or((why, ""));
        return Headline {
            lines: [
                format!("{runs} がそのまま動いています。起動し直すと、もう一度試します。"),
                format!("{what}。"),
                more.to_string(),
            ]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect(),
            buttons: undo.into_iter().collect(),
            ..Headline::of(
                Sign::Attention,
                format!(
                    "{} {} は入れられませんでした",
                    package.name, package.version
                ),
                "",
            )
        };
    }
    if let Some(package) = find(|state| matches!(state, S::Stopped(_)))
        && let S::Stopped(why) = &package.state
    {
        return Headline {
            buttons: undo.into_iter().collect(),
            ..Headline::of(
                Sign::Attention,
                format!("{} が止まっています", package.name),
                format!("{why}。"),
            )
        };
    }
    let last = board.past.first().map_or_else(
        || "Mac から届くと、ここと通知でお知らせします。".to_string(),
        |line| format!("最後の動き: {line}"),
    );
    Headline {
        buttons: undo.into_iter().collect(),
        ..Headline::of(Sign::Calm, "届いている更新はありません", last)
    }
}

fn mac_headline(mac: &ShellUpdateMakingV1, now_ms: u64) -> Headline {
    let mut lines = mac.text.lines();
    let first = lines.next().unwrap_or_default();
    match mac.since_ms {
        Some(since_ms) => {
            let gone = since(since_ms, now_ms);
            let usual = mac.usual_ms / 1_000;
            let wait = match usual {
                0 => format!("Mac で {gone} 秒。できると、ここに届きます。"),
                _ if gone > usual => {
                    format!("Mac で {gone} 秒。前は {usual} 秒でした。まもなく届きます。")
                }
                _ => format!("Mac で {gone} 秒。前は {usual} 秒で届きました。"),
            };
            let mut out = Headline::of(
                Sign::Ring(mac_share(mac, now_ms)),
                format!("{} の新しい版を作っています", mac.name),
                wait,
            );
            if !first.is_empty() {
                out.lines.insert(0, format!("変わったファイル: {first}"));
            }
            out
        }
        None => {
            let mut out = Headline::of(
                Sign::Attention,
                format!("{} の新しい版を作れませんでした", mac.name),
                first,
            );
            // Where it is, and that what runs has not changed.
            out.lines.extend(lines.next().map(str::to_string));
            out.lines
                .push("いま動いている版は、そのままです。".to_string());
            out
        }
    }
}

/// How far the Mac is with a version, in thousandths, going by the time the
/// last one took; 0 when that says nothing.
fn mac_share(mac: &ShellUpdateMakingV1, now_ms: u64) -> u16 {
    let gone = now_ms.saturating_sub(mac.since_ms.unwrap_or(now_ms));
    if gone >= mac.usual_ms {
        return 0;
    }
    (gone * 1_000 / mac.usual_ms).max(1) as u16
}

/// Whole seconds from `since_ms`.
fn since(since_ms: u64, now_ms: u64) -> u64 {
    now_ms.saturating_sub(since_ms) / 1_000
}

fn waiting_headline(waiting: &ShellUpdateWaitingV1) -> Headline {
    let new = "新しい".to_string();
    let (title, versions, line) = match waiting.changes.as_slice() {
        [one] => {
            let title = match (&one.from, &one.to) {
                (_, None) => format!("{} を外す更新が届いています", one.name),
                (None, Some(_)) => format!("{} を新しく入れられます", one.name),
                (Some(_), Some(_)) => format!("{} を新しくできます", one.name),
            };
            let versions = one
                .to
                .clone()
                .map(|to| (one.from.clone().unwrap_or(new), to));
            let line = match (one.way, &one.to) {
                (_, None) => "外しても、あとで戻せます。",
                (ShellUpdateWayV1::InPlace, _) if one.storey == ShellStoreyV1::Kernel => {
                    "起動したまま替わります。開いている物はそのままです。"
                }
                (ShellUpdateWayV1::InPlace, _) => {
                    "動かしたまま替わります。だめなら自動で前の版に戻ります。"
                }
                (ShellUpdateWayV1::AtOnce, _) => "入れるとすぐに動き出します。",
                (ShellUpdateWayV1::NextOpen, _) => "次に開いたときから、この版になります。",
                (ShellUpdateWayV1::Restart, _) => "再起動のあとに、この版になります。",
            };
            (title, versions, line.to_string())
        }
        many => {
            let mut names: Vec<&str> = many.iter().map(|one| one.name.as_str()).collect();
            let more = names.len().saturating_sub(3);
            names.truncate(3);
            let mut line = names.join("、");
            if more > 0 {
                line.push_str(&format!(" ほか {more} 個"));
            }
            (format!("{} 個の更新が届いています", many.len()), None, line)
        }
    };
    // Cautions come first where there is no room for all.
    let mut news = Vec::new();
    let mut lines = alloc::vec![line];
    for one in waiting.changes.iter().filter(|one| one.news.is_some()) {
        let text = one.news.clone().unwrap_or_default();
        news.push(match waiting.changes.len() {
            1 => text,
            _ => format!("{}: {text}", one.name),
        });
    }
    if waiting.changes.len() > 1 {
        news.truncate(2usize.saturating_sub(waiting.cautions.len()));
    } else if !news.is_empty() && !waiting.cautions.is_empty() {
        lines.clear();
    }
    let mut out = Headline {
        versions,
        news,
        lines,
        untested: waiting.untested,
        cautions: waiting.cautions.clone(),
        ..Headline::of(Sign::Parcel(waiting.mark.is_some()), title, "")
    };
    match waiting.mark {
        Some(mark) => {
            let label = if waiting.cautions.is_empty() {
                "入れる"
            } else {
                "承知して入れる"
            };
            out.buttons.push((
                ShellUpdatesPressV1::Apply(mark),
                label,
                ButtonLevel::Primary,
            ));
        }
        None => {
            out.sign = Sign::Attention;
            out.title = "届いた更新は入れられません".to_string();
            out.versions = None;
            out.news.clear();
            out.lines.clear();
        }
    }
    out
}

fn card_buttons(
    th: &ShellThemeV1,
    card: ShellRect,
    headline: &Headline,
) -> Vec<(ShellRect, ShellUpdatesPressV1, &'static str, ButtonLevel)> {
    let mut right = card.right() - 18;
    headline
        .buttons
        .iter()
        .map(|(press, label, level)| {
            let w = (widgets::button_width(th, label) + 16).max(96);
            let r = ShellRect {
                x: right - w,
                y: card.y + (card.h - BUTTON_H) / 2,
                w,
                h: BUTTON_H,
            };
            right -= w + 10;
            (r, *press, *label, *level)
        })
        .collect()
}

// ---- drawing ----------------------------------------------------------------------

/// What every part is drawn with.
struct Look<'a> {
    snap: &'a ShellSnapshotV1,
    board: &'a ShellUpdatesV1,
    live: Rgb,
    /// The motion clock; 0 at rest.
    ms: u64,
    /// The clock of `ShellPackageStateV1::Trial`.
    now_ms: u64,
}

/// What the update that waits does in a storey.
fn changes(board: &ShellUpdatesV1, which: ShellStoreyV1) -> Vec<&ShellUpdateChangeV1> {
    board
        .waiting
        .iter()
        .filter(|waiting| waiting.mark.is_some())
        .flat_map(|waiting| &waiting.changes)
        .filter(|change| change.storey == which)
        .collect()
}

impl Look<'_> {
    fn touch(&self, press: ShellUpdatesPressV1) -> Touch {
        self.snap.ui.touch(ShellHitV1::Updates(press))
    }

    /// The outline of the part the keyboard is on.
    fn focus(&self, surface: &mut Surface<'_>, r: ShellRect, press: ShellUpdatesPressV1) {
        if self.snap.ui.updates.focus == Some(press) {
            let around = ShellRect {
                x: r.x - 3,
                y: r.y - 3,
                w: r.w + 6,
                h: r.h + 6,
            };
            paint::stroke_round_rect(surface, around, widgets::BUTTON_RADIUS + 3, self.live, 230);
        }
    }

    fn state_color(&self, th: &ShellThemeV1, state: &ShellPackageStateV1) -> Rgb {
        match state {
            ShellPackageStateV1::Rests => th.ink_faint,
            ShellPackageStateV1::Runs => th.ok,
            ShellPackageStateV1::Arrives(_) | ShellPackageStateV1::Trial(_) => self.live,
            ShellPackageStateV1::Other(_)
            | ShellPackageStateV1::Refused { .. }
            | ShellPackageStateV1::Stopped(_)
            | ShellPackageStateV1::Fell(_) => th.attention,
        }
    }
}

pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let kept = UPDATES.lock();
    let board = &kept.board;
    let look = Look {
        snap,
        board,
        live,
        ms: snap.anim_ms,
        now_ms: snap.anim_ms.max(snap.uptime_ms),
    };
    let th = surface.th;
    let mut notes = Vec::new();
    if let Some(waiting) = board.waiting.as_ref().filter(|w| w.mark.is_some()) {
        notes.push(format!("{} 個届いています", waiting.changes.len()));
        match &board.mac {
            Some(mac) if mac.since_ms.is_some() => notes.push("次の版を作っています".to_string()),
            Some(_) => notes.push("次の版は作れませんでした".to_string()),
            None => {}
        }
    }
    let ui = &snap.ui.updates;
    super::views::view_title(surface, layout, TITLE, "");
    if snap.updates == 0 && cfg!(target_os = "none") {
        return; // the store is read in a moment
    }
    let mut note_x = layout.main.x + PAD + 60;
    if board.store {
        note_x = draw_pages(surface, layout.main, &look) + 16;
    }
    let note = match (ui.shelf && board.store, board.working) {
        (false, _) => notes.join("・"),
        (true, true) => "切り替えています…".to_string(),
        (true, false) if board.shelf.is_empty() => String::new(),
        (true, false) => "選ぶとすぐに入ります。いつでも外せます".to_string(),
    };
    let right = if ui.shelf {
        layout.main.right() - PAD
    } else {
        places(&th, layout.main).auto.x - 16
    };
    let note_w = paint::text(
        surface,
        note_x,
        th.text_top(layout.main.y + 35, 12),
        th.text(12, th.ink_faint),
        &note,
        right - note_x,
    );
    if ui.shelf && board.store {
        if board.shelf.iter().any(|offer| offer.reach.is_some()) {
            draw_reach_key(surface, note_x + note_w, right, layout.main.y + 35);
        }
        shelf::draw(surface, layout.main, &look);
        return;
    }
    let places = places(&th, layout.main);
    if board.store {
        draw_auto(surface, places.auto, &look);
    }
    if !places.card.is_empty() {
        draw_card(surface, places.card, &look);
    }
    if !board.store {
        return;
    }
    if !places.building.is_empty() {
        for (at, which) in ShellStoreyV1::ALL.into_iter().enumerate() {
            draw_storey(surface, storey(places.building, at), which, &look);
        }
        draw_route(surface, places.card, places.building, &look);
    }
    if !places.moments.is_empty() {
        draw_moments(surface, places.moments, &look);
    }
    if !places.past.is_empty() && !board.past.is_empty() {
        draw_past(surface, places.past, board);
    }
}

/// The two pages as one part, the shown one raised. Gives where it ends.
fn draw_pages(surface: &mut Surface<'_>, main: ShellRect, look: &Look<'_>) -> i32 {
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    let pages = pages(&th, main, look.board);
    let whole = ShellRect {
        w: pages[1].0.right() - pages[0].0.x,
        ..pages[0].0
    };
    paint::fill_round_rect(surface, whole, 9, th.tile, 255);
    paint::stroke_round_rect(surface, whole, 9, th.line, th.line_alpha.max(28));
    let waits = look
        .board
        .waiting
        .as_ref()
        .is_some_and(|w| w.mark.is_some());
    for (r, press, label) in &pages {
        let shelf = *press == ShellUpdatesPressV1::Page(true);
        let chosen = ui.shelf == shelf;
        let touch = look.touch(*press);
        let face = ShellRect {
            x: r.x + 2,
            y: r.y + 2,
            w: r.w - 4,
            h: r.h - 4,
        };
        if chosen {
            paint::fill_round_rect(surface, face, 7, th.card, 255);
            paint::stroke_round_rect(surface, face, 7, look.live, 150);
        } else if touch != Touch::Rest {
            paint::fill_round_rect(surface, face, 7, th.line, touch.wash());
        }
        let style = th.text(13, if chosen { th.ink } else { th.ink_soft });
        let style = if chosen { style.semibold() } else { style };
        let w = paint::measure(label, style);
        let cy = r.y + r.h / 2;
        let x = r.x + (r.w - w) / 2;
        let _ = paint::text(surface, x, th.text_top(cy, 13), style, label, r.w);
        // An update that waits is on the other page.
        if waits && !shelf && !chosen {
            let (x, y) = ((r.right() - 8) as f32, (r.y + 8) as f32);
            paint::fill_circle(surface, x, y, 3.0, look.live, 255);
        }
        look.focus(surface, *r, *press);
    }
    whole.right()
}

/// The switch at the right of the title.
fn draw_auto(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    let press = ShellUpdatesPressV1::Auto(!look.board.auto);
    let touch = look.touch(press);
    let on = look.board.auto;
    let ink = if touch == Touch::Rest {
        th.ink_soft
    } else {
        th.ink
    };
    let _ = paint::text(
        surface,
        r.x,
        th.text_top(r.y + r.h / 2, 13),
        th.text(13, ink),
        AUTO,
        r.w - 40,
    );
    let track = ShellRect {
        x: r.right() - 34,
        y: r.y + (r.h - 18) / 2,
        w: 34,
        h: 18,
    };
    if on {
        paint::fill_round_rect(surface, track, 9, look.live, 235);
    } else {
        paint::fill_round_rect(surface, track, 9, th.line, 22 + touch.wash());
        paint::stroke_round_rect(surface, track, 9, th.ink_faint, 160);
    }
    let knob = if on { track.right() - 9 } else { track.x + 9 };
    paint::fill_circle(
        surface,
        knob as f32,
        (track.y + 9) as f32,
        5.5,
        if on { th.card } else { th.ink_soft },
        255,
    );
    look.focus(surface, r, press);
}

fn draw_card(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    let headline = headline(look.board, look.now_ms);
    let calls = matches!(headline.sign, Sign::Parcel(true) | Sign::Ring(_));
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    let (edge, alpha) = match headline.sign {
        Sign::Attention => (th.attention, 170),
        _ if calls => (look.live, 150),
        _ => (th.line, th.line_alpha.max(28)),
    };
    paint::stroke_round_rect(surface, r, th.radius(), edge, alpha);
    draw_sign(
        surface,
        ((r.x + SIGN_W / 2) as f32, (r.y + r.h / 2) as f32),
        headline.sign,
        look,
    );
    let buttons = card_buttons(&th, r, &headline);
    let x = r.x + SIGN_W;
    let right = buttons.last().map_or(r.right() - 18, |(b, ..)| b.x - 16);
    let rows = headline.news.len() + headline.lines.len() + headline.cautions.len().min(2);
    let rows = 1 + i32::from(headline.versions.is_some()) + rows as i32;
    // As far apart as the card has room for.
    let pitch = if rows > 3 { 21 } else { 24 };
    let mut cy = r.y + r.h / 2 - (rows - 1) * pitch / 2;
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 18),
        th.text(18, th.ink).semibold(),
        &headline.title,
        right - x,
    );
    if let Some((from, to)) = &headline.versions {
        cy += 25;
        let from_w = version(surface, x, cy, from, th.ink_soft, None);
        let end = arrow(surface, x + from_w + 8, cy, 58, look);
        let to_w = version(surface, end + 8, cy, to, th.ink, Some(look.live));
        if headline.untested {
            let _ = paint::text(
                surface,
                end + 8 + to_w + 12,
                th.text_top(cy, 12),
                th.text(12, th.ink_faint),
                "検査の記録なし",
                right - end - to_w - 20,
            );
        }
    }
    let news = headline.news.iter().map(|text| (text, th.ink));
    let lines = headline.lines.iter().map(|text| (text, th.ink_soft));
    let cautions = headline.cautions.iter().take(2);
    let cautions = cautions.map(|text| (text, th.attention));
    for (text, ink) in news.chain(lines).chain(cautions) {
        cy += pitch;
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 13),
            th.text(13, ink),
            text,
            right - x,
        );
    }
    for (b, press, label, level) in buttons {
        let touch = look.touch(press);
        widgets::button(
            surface,
            b,
            label,
            level,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
        look.focus(surface, b, press);
    }
}

/// A version in a frame of its own; gives its width.
fn version(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    text: &str,
    ink: Rgb,
    glow: Option<Rgb>,
) -> i32 {
    let th = surface.th;
    let style = th.text(13, ink);
    let w = paint::measure(text, style) + 18;
    let r = ShellRect {
        x,
        y: cy - 10,
        w,
        h: 20,
    };
    match glow {
        Some(color) => {
            paint::fill_round_rect(surface, r, 6, color, 34);
            paint::stroke_round_rect(surface, r, 6, color, 190);
        }
        None => paint::stroke_round_rect(surface, r, 6, th.line, th.line_alpha.max(44)),
    }
    let _ = paint::text(surface, x + 9, th.text_top(cy, 13), style, text, w - 16);
    w
}

/// Dots that run from left to right, and the head they run to. Gives where
/// it ends.
fn arrow(surface: &mut Surface<'_>, x: i32, cy: i32, w: i32, look: &Look<'_>) -> i32 {
    let th = surface.th;
    let count = (w - 8) / 6;
    let front = (look.ms % 1_200) as f32 / 1_200.0 * (count + 5) as f32;
    for at in 0..count {
        let near = if look.ms == 0 {
            0.5
        } else {
            (1.0 - (front - at as f32 - 2.0).abs() / 3.0).clamp(0.0, 1.0)
        };
        dots::dot(
            surface,
            (x + at * 6) as f32 + 2.0,
            cy as f32,
            1.2 + near * 0.8,
            paint::mix(th.ink_faint, look.live, near),
            0.45 + near * 0.55,
        );
    }
    let tip = ((x + w) as f32, cy as f32);
    for up in [-4.0, 4.0] {
        paint::line(surface, (tip.0 - 5.0, tip.1 + up), tip, 1.6, look.live, 235);
    }
    x + w
}

fn draw_sign(surface: &mut Surface<'_>, (cx, cy): (f32, f32), sign: Sign, look: &Look<'_>) {
    let th = surface.th;
    match sign {
        Sign::Calm => {
            paint::ring(surface, cx, cy, 19.0, 1.6, th.ok, 210);
            for (a, b) in [((-8.0, 0.5), (-2.5, 6.0)), ((-2.5, 6.0), (8.5, -6.0))] {
                paint::line(
                    surface,
                    (cx + a.0, cy + a.1),
                    (cx + b.0, cy + b.1),
                    2.4,
                    th.ok,
                    255,
                );
            }
        }
        Sign::Attention => {
            paint::ring(surface, cx, cy, 19.0, 1.6, th.attention, 230);
            paint::line(
                surface,
                (cx, cy - 9.0),
                (cx, cy + 3.0),
                2.6,
                th.attention,
                255,
            );
            paint::fill_circle(surface, cx, cy + 9.0, 1.8, th.attention, 255);
        }
        Sign::Ring(share) => {
            const DOTS: i32 = 24;
            let lit = i32::from(share) * DOTS / 1000;
            // Without a share to show, a light goes round.
            let turn = (look.ms % 1_200) as i32 * DOTS / 1_200;
            for at in 0..DOTS {
                let angle = at as f32 / DOTS as f32 * core::f32::consts::TAU;
                let (x, y) = (cx + libm::sinf(angle) * 20.0, cy - libm::cosf(angle) * 20.0);
                let strength = if share == 0 {
                    1.0 - ((turn - at).rem_euclid(DOTS) as f32 / 10.0).min(0.85)
                } else if at < lit.max(1) {
                    1.0
                } else {
                    0.15
                };
                dots::dot(
                    surface,
                    x,
                    y,
                    1.3 + strength,
                    paint::mix(th.ink_faint, look.live, strength),
                    0.3 + strength * 0.7,
                );
            }
        }
        Sign::Parcel(_) => {
            // A box seen from above its edge, and light falling into it.
            let p = |x: f32, y: f32| (cx + x, cy + 7.0 + y);
            for (a, b) in [
                (p(-17.0, -7.0), p(0.0, 1.0)),
                (p(17.0, -7.0), p(0.0, 1.0)),
                (p(-17.0, -7.0), p(-17.0, 8.0)),
                (p(17.0, -7.0), p(17.0, 8.0)),
                (p(-17.0, 8.0), p(0.0, 17.0)),
                (p(17.0, 8.0), p(0.0, 17.0)),
                (p(0.0, 1.0), p(0.0, 17.0)),
                (p(-17.0, -7.0), p(-25.0, -12.0)),
                (p(17.0, -7.0), p(25.0, -12.0)),
            ] {
                paint::line(surface, a, b, 1.7, look.live, 245);
            }
            for at in 0..5 {
                let fall = ((look.ms / 2 + at * 260) % 1_300) as f32 / 1_300.0;
                let x = cx + [0.0, -7.0, 6.0, -3.0, 9.0][at as usize] * (1.0 - fall * 0.7);
                let y = cy - 27.0 + fall * 30.0;
                let show =
                    (1.0 - (fall * 2.0 - 1.0).abs()).max(if look.ms == 0 { 0.6 } else { 0. });
                dots::dot(surface, x, y, 1.8, look.live, show);
            }
        }
    }
}

/// A chip of a storey: a package, or what an update does there.
#[derive(Default)]
struct Chip<'a> {
    /// And its place in the board.
    package: Option<(u16, &'a ShellPackageV1)>,
    change: Option<&'a ShellUpdateChangeV1>,
    /// The version the Mac is making, or could not make.
    mac: Option<&'a ShellUpdateMakingV1>,
}

impl Chip<'_> {
    fn name(&self) -> &str {
        match (self.package, self.change, self.mac) {
            (Some((_, package)), ..) => &package.name,
            (None, Some(change), _) => &change.name,
            // Of the two that are one of a kind, everybody knows whose.
            (None, None, Some(mac)) => match mac.storey {
                ShellStoreyV1::Desktop | ShellStoreyV1::Kernel => "次の版",
                _ => &mac.name,
            },
            (None, None, None) => "",
        }
    }

    /// What the program reaches, when it is one that is held to it.
    fn reach(&self) -> Option<[ShellReachV1; 3]> {
        self.package.filter(|_| self.change.is_none())?.1.reach
    }

    /// Opens the program.
    fn press(&self) -> Option<ShellUpdatesPressV1> {
        let (at, package) = self.package?;
        package
            .opens
            .as_ref()
            .map(|_| ShellUpdatesPressV1::Open(at))
    }

    /// What stands after the name, and whether it asks to be read.
    fn words(&self, now_ms: u64) -> (String, bool) {
        if let Some(change) = self.change {
            let way = match change.way {
                ShellUpdateWayV1::InPlace => "動かしたまま",
                ShellUpdateWayV1::AtOnce => "新しい",
                ShellUpdateWayV1::NextOpen if change.from.is_none() => "新しい",
                ShellUpdateWayV1::NextOpen => "次に開くと",
                ShellUpdateWayV1::Restart => "再起動のあと",
            };
            return match (&change.from, &change.to) {
                (Some(from), Some(to)) => (format!("{from} → {to}  {way}"), true),
                (None, Some(to)) => (format!("{to}  {way}"), true),
                (_, None) => ("外す".to_string(), true),
            };
        }
        if let Some(mac) = self.mac {
            let words = match mac.since_ms {
                Some(since_ms) => format!("作っています {} 秒", since(since_ms, now_ms)),
                None => "作れませんでした".to_string(),
            };
            return (words, true);
        }
        let Some((_, package)) = self.package else {
            return (String::new(), false);
        };
        let version = &package.version;
        match &package.state {
            ShellPackageStateV1::Rests | ShellPackageStateV1::Runs => (version.clone(), false),
            ShellPackageStateV1::Arrives(done) => (format!("{version}  {}%", done / 10), true),
            ShellPackageStateV1::Trial(0) => (format!("{version}  試している"), true),
            ShellPackageStateV1::Trial(until_ms) => (
                format!("{version}  試している {} 秒", left(*until_ms, now_ms).0),
                true,
            ),
            ShellPackageStateV1::Other(runs) => (format!("いまは {runs}"), true),
            ShellPackageStateV1::Refused { runs, .. } => {
                (format!("{version} は入らず、いまは {runs}"), true)
            }
            ShellPackageStateV1::Stopped(_) => (format!("{version}  止まっている"), true),
            ShellPackageStateV1::Fell(why) => (format!("{version}  前回は止まった（{why}）"), true),
        }
    }
}

/// The places of [`ShellPackageV1::reach`].
const PLACES: [(Icon, &str); 3] = [
    (Icon::Home, "自分のファイル"),
    (Icon::Folder, "作業"),
    (Icon::Clock, "一時"),
];
/// The room of a place's sign.
const REACH_W: i32 = 17;

/// A place's sign: struck out when a program is not shown it, with half a bar
/// under it when it may only look, and a whole one when it may change it.
fn draw_reach(
    surface: &mut Surface<'_>,
    icon: Icon,
    cx: i32,
    cy: i32,
    reach: ShellReachV1,
    live: Rgb,
) {
    let th = surface.th;
    let (ink, bar) = match reach {
        ShellReachV1::Hidden => (paint::mix(th.tile, th.ink_faint, 0.6), 0),
        ShellReachV1::Look => (th.ink_soft, 5),
        ShellReachV1::Change => (th.ink, 11),
    };
    widgets::icon(surface, icon, cx, cy - 1, ink);
    let (fx, fy) = (cx as f32, cy as f32);
    if bar == 0 {
        paint::line(
            surface,
            (fx - 5., fy + 5.),
            (fx + 5., fy - 7.),
            1.3,
            ink,
            255,
        );
    } else {
        let foot = ShellRect {
            x: cx - 5,
            y: cy + 7,
            w: bar,
            h: 2,
        };
        paint::fill_rect(surface, foot, live);
    }
}

/// What the signs of [`draw_reach`] stand for, right-aligned, when it has
/// room from `x` on.
fn draw_reach_key(surface: &mut Surface<'_>, x: i32, right: i32, cy: i32) {
    let th = surface.th;
    let style = th.text(12, th.ink_faint);
    let widths = PLACES.map(|(_, name)| paint::measure(name, style));
    let whole: i32 = widths.iter().map(|w| REACH_W + w + 12).sum();
    if right - whole < x + 16 {
        return;
    }
    let mut x = right - whole + 12;
    for ((icon, name), w) in PLACES.into_iter().zip(widths) {
        widgets::icon(surface, icon, x + 6, cy - 1, th.ink_faint);
        let _ = paint::text(
            surface,
            x + REACH_W,
            th.text_top(cy, 12),
            style,
            name,
            w + 4,
        );
        x += REACH_W + w + 12;
    }
}

/// The chips of a storey that have room, and where each stands.
struct Row<'a> {
    /// With its words and the width of its name.
    chips: Vec<(ShellRect, Chip<'a>, String, i32)>,
    /// How many have none.
    more: usize,
    /// Where the next would stand.
    end: i32,
}

fn placed<'a>(
    th: &ShellThemeV1,
    r: ShellRect,
    which: ShellStoreyV1,
    board: &'a ShellUpdatesV1,
    now_ms: u64,
) -> Row<'a> {
    let changes = changes(board, which);
    let mut chips: Vec<Chip<'a>> = (0..)
        .zip(&board.packages)
        .filter(|(_, package)| package.storey == which)
        .map(|(at, package)| Chip {
            package: Some((at, package)),
            change: changes
                .iter()
                .find(|change| change.name == package.name)
                .copied(),
            mac: None,
        })
        .collect();
    let new: Vec<Chip<'a>> = changes
        .iter()
        .filter(|change| !chips.iter().any(|c| c.name() == change.name))
        .map(|change| Chip {
            change: Some(change),
            ..Chip::default()
        })
        .collect();
    chips.extend(new);
    // What changes or asks to be read stands first.
    chips.sort_by_key(|chip| !chip.words(now_ms).1);
    if let Some(mac) = board.mac.as_ref().filter(|mac| mac.storey == which) {
        // Behind the package it is a version of.
        let own = chips.iter().position(|chip| chip.name() == mac.name);
        let chip = Chip {
            mac: Some(mac),
            ..Chip::default()
        };
        chips.insert(own.map_or(0, |at| at + 1), chip);
    }
    let mut row = Row {
        chips: Vec::new(),
        more: 0,
        end: r.x + NAME_W,
    };
    let count = chips.len();
    for (at, chip) in chips.into_iter().enumerate() {
        let rest = count - at;
        let room = r.right() - 12 - row.end - if rest > 1 { 44 } else { 0 };
        let (words, _) = chip.words(now_ms);
        let name_w = paint::measure(chip.name(), th.text(13, th.ink));
        let words_w = paint::measure(&words, th.text(12, th.ink));
        let reach_w = chip.reach().map_or(0, |_| REACH_W * 3 + 4);
        let w = 24 + name_w + 8 + words_w + 12 + reach_w;
        if w > room && at > 0 {
            row.more = rest;
            break;
        }
        let place = ShellRect {
            x: row.end,
            y: r.y + r.h / 2 - CHIP_H / 2,
            w: w.min(room.max(60)),
            h: CHIP_H,
        };
        row.end += place.w + 8;
        row.chips.push((place, chip, words, name_w));
    }
    row
}

fn draw_storey(surface: &mut Surface<'_>, r: ShellRect, which: ShellStoreyV1, look: &Look<'_>) {
    let th = surface.th;
    let row = placed(&th, r, which, look.board, look.now_ms);
    // A storey an update goes to is lit.
    let lit = !changes(look.board, which).is_empty();
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    if lit {
        paint::fill_round_rect(surface, r, th.radius(), look.live, 14);
    }
    let (edge, alpha) = if lit {
        (look.live, 110)
    } else {
        (th.line, th.line_alpha)
    };
    paint::stroke_round_rect(surface, r, th.radius(), edge, alpha);
    let cy = r.y + r.h / 2;
    widgets::icon(surface, which.icon(), r.x + 22, cy, th.ink_soft);
    let _ = paint::text(
        surface,
        r.x + 40,
        th.text_top(cy, 13),
        th.text(13, th.ink_soft),
        which.name(),
        NAME_W - 46,
    );
    for (place, chip, words, name_w) in &row.chips {
        draw_chip(surface, *place, chip, words, *name_w, look);
    }
    if row.more > 0 {
        let _ = paint::text(
            surface,
            row.end,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            &format!("+{}", row.more),
            40,
        );
    } else if row.chips.iter().any(|(_, chip, ..)| chip.reach().is_some()) {
        draw_reach_key(surface, row.end, r.right() - 12, cy);
    }
    if row.chips.is_empty() {
        let _ = paint::text(
            surface,
            row.end,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            if which == ShellStoreyV1::Programs && !look.board.shelf.is_empty() {
                "まだありません。上の「棚」から選べます"
            } else {
                "まだありません"
            },
            r.w - NAME_W,
        );
    }
}

/// The dotted edge of a place that is kept for a version. While it is made
/// (`ms` of the motion clock), a light goes round.
fn draw_kept(surface: &mut Surface<'_>, r: ShellRect, color: Rgb, ms: u64) {
    let (left, right, top, foot) = (r.x + 1, r.right() - 1, r.y, r.bottom() - 1);
    let across = (r.x + 6..r.right() - 4).step_by(5);
    let down = (r.y + 5..r.bottom() - 3).step_by(5);
    let round: Vec<(i32, i32)> = across
        .clone()
        .map(|x| (x, top))
        .chain(down.clone().map(|y| (right, y)))
        .chain(across.rev().map(|x| (x, foot)))
        .chain(down.rev().map(|y| (left, y)))
        .collect();
    let front = (ms % 1_600) as f32 / 1_600.0;
    for (at, &(x, y)) in round.iter().enumerate() {
        // How far behind the light this dot is, of the whole way round.
        let behind = front - at as f32 / round.len() as f32;
        let behind: f32 = if behind < 0.0 { behind + 1.0 } else { behind };
        let light = if ms == 0 {
            0.95
        } else {
            0.3 + 0.7 * (1.0 - behind * 2.5).max(0.0)
        };
        dots::dot(surface, x as f32, y as f32, 1.1, color, light);
    }
}

/// Light that runs from the parcel to the storeys it goes to, along the
/// left of both.
fn draw_route(surface: &mut Surface<'_>, card: ShellRect, building: ShellRect, look: &Look<'_>) {
    const OUT: i32 = 11;
    let ends: Vec<i32> = (0..)
        .zip(ShellStoreyV1::ALL)
        .filter(|(_, which)| !changes(look.board, *which).is_empty())
        .map(|(at, _)| storey(building, at).y + STOREY_H / 2)
        .collect();
    let Some(last) = ends.last() else {
        return;
    };
    let th = surface.th;
    let (x, top) = (card.x - OUT, card.y + card.h / 2);
    let whole = OUT * 2 + last - top;
    let front = (look.ms % 1_800) as f32 / 1_800.0 * (whole + 60) as f32 - 10.0;
    let mut dot = |x: i32, y: i32, far: i32| {
        let near = if look.ms == 0 {
            0.5
        } else {
            (1.0 - (front - far as f32).abs() / 26.0).max(0.0)
        };
        dots::dot(
            surface,
            x as f32,
            y as f32,
            1.1 + near * 0.8,
            paint::mix(th.ink_faint, look.live, 0.35 + near * 0.65),
            0.45 + near * 0.55,
        );
    };
    for far in (3..OUT).step_by(6) {
        dot(card.x - far, top, far);
    }
    for far in (0..=last - top).step_by(6) {
        dot(x, top + far, OUT + far);
    }
    for end in &ends {
        dot(x + 5, *end, OUT + end - top + 5);
    }
    for end in ends {
        let tip = ((card.x - 1) as f32, end as f32);
        for up in [-3.5, 3.5] {
            let from = (tip.0 - 4.0, tip.1 + up);
            paint::line(surface, from, tip, 1.5, look.live, 235);
        }
    }
}

fn draw_chip(
    surface: &mut Surface<'_>,
    r: ShellRect,
    chip: &Chip<'_>,
    words: &str,
    name_w: i32,
    look: &Look<'_>,
) {
    let th = surface.th;
    let state = chip.package.map(|(_, package)| &package.state);
    let press = chip.press();
    let touch = press.map_or(Touch::Rest, |press| look.touch(press));
    let making = chip.mac.map(|mac| mac.since_ms.is_some());
    let color = match (chip.change, state, making) {
        (Some(_), ..) | (.., Some(true)) => look.live,
        (.., Some(false)) => th.attention,
        (None, Some(state), None) => look.state_color(&th, state),
        (None, None, None) => th.ink_faint,
    };
    paint::fill_round_rect(surface, r, 8, th.tile, 255);
    if chip.package.is_none() {
        // Not there yet: a place that is kept for it.
        draw_kept(
            surface,
            r,
            color,
            if making == Some(true) { look.ms } else { 0 },
        );
    } else if chip.change.is_some() {
        paint::fill_round_rect(surface, r, 8, look.live, 26);
        paint::stroke_round_rect(surface, r, 8, look.live, 200);
    } else {
        let (edge, alpha) = match touch {
            Touch::Rest => (th.line, th.line_alpha.max(30)),
            _ => (look.live, 170),
        };
        paint::stroke_round_rect(surface, r, 8, edge, alpha);
    }
    if touch != Touch::Rest {
        paint::fill_round_rect(surface, r, 8, th.line, touch.wash());
    }
    if let Some(press) = press {
        look.focus(surface, r, press);
    }
    // How far a trial or a reading has come lies along the foot.
    let share = match state {
        Some(ShellPackageStateV1::Arrives(done)) => Some(*done),
        Some(ShellPackageStateV1::Trial(until)) if *until != 0 => Some(left(*until, look.now_ms).1),
        _ => None,
    };
    if let Some(share) = share {
        let w = (r.w - 16) * i32::from(share) / 1000;
        let foot = ShellRect {
            x: r.x + 8,
            y: r.bottom() - 3,
            w,
            h: 2,
        };
        paint::fill_rect(surface, foot, look.live);
    }
    let cy = r.y + r.h / 2;
    let (dot_x, dot_y) = ((r.x + 13) as f32, cy as f32);
    match state {
        // Something to open: the sign everybody knows for it.
        _ if press.is_some() => {
            let ink = match (touch, state) {
                (Touch::Rest, Some(ShellPackageStateV1::Fell(_))) => th.attention,
                (Touch::Rest, _) if chip.change.is_none() => th.ink_soft,
                _ => look.live,
            };
            for row in -4..=4_i32 {
                let bar = ShellRect {
                    x: r.x + 10,
                    y: cy + row,
                    w: (5 - row.abs()) * 3 / 2 + 1,
                    h: 1,
                };
                paint::fill_rect(surface, bar, ink);
            }
        }
        Some(ShellPackageStateV1::Rests) if chip.change.is_none() => {
            paint::ring(surface, dot_x, dot_y, 3.2, 1.4, color, 255);
        }
        _ if making == Some(false) => {
            for (dx, up) in [(-3.0, 3.0), (-3.0, -3.0)] {
                let ends = ((dot_x + dx, dot_y + up), (dot_x - dx, dot_y - up));
                paint::line(surface, ends.0, ends.1, 1.6, color, 255);
            }
        }
        Some(ShellPackageStateV1::Arrives(_) | ShellPackageStateV1::Trial(_)) => {
            let breath = dots::breath(look.ms.saturating_mul(3), 0, 0);
            paint::fill_circle(
                surface,
                dot_x,
                dot_y,
                3.0 + breath,
                color,
                170 + (breath * 80.0) as u8,
            );
        }
        _ => paint::fill_circle(surface, dot_x, dot_y, 3.4, color, 255),
    }
    let _ = paint::text(
        surface,
        r.x + 24,
        th.text_top(cy, 13),
        th.text(13, th.ink),
        chip.name(),
        r.w - 30,
    );
    let ink = match (chip.change, state) {
        _ if making == Some(false) => th.attention,
        (Some(_), _) => th.ink,
        _ if making == Some(true) => th.ink,
        (
            None,
            Some(
                ShellPackageStateV1::Other(_)
                | ShellPackageStateV1::Refused { .. }
                | ShellPackageStateV1::Stopped(_)
                | ShellPackageStateV1::Fell(_),
            ),
        ) => th.attention,
        (None, Some(ShellPackageStateV1::Arrives(_) | ShellPackageStateV1::Trial(_))) => th.ink,
        _ => th.ink_faint,
    };
    let x = r.x + 24 + name_w + 8;
    let mut right = r.right() - 8;
    if let Some(reach) = chip.reach() {
        right -= REACH_W * 3 + 2;
        for (at, ((icon, _), reach)) in (0..).zip(PLACES.into_iter().zip(reach)) {
            let cx = right + REACH_W * at + REACH_W / 2 + 2;
            draw_reach(surface, icon, cx, cy, reach, look.live);
        }
    }
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 12),
        th.text(12, ink),
        words,
        right - x,
    );
}

fn draw_moments(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha);
    let head_cy = r.y + HEAD_H / 2;
    let title_w = paint::text(
        surface,
        r.x + 14,
        th.text_top(head_cy, 13),
        th.text(13, th.ink_soft),
        "戻せる時点",
        NAME_W,
    );
    let go = go_button(&th, r, look.board, ui);
    let looked = ui
        .at
        .and_then(|(own, number)| look.board.moment(own, number));
    let (text, ink) = match looked {
        Some(moment) if moment.now => ("いまの状態です".to_string(), th.ink_faint),
        Some(moment) if moment.turns.is_empty() => ("いまと同じ中身です".to_string(), th.ink_faint),
        Some(moment) => {
            let failed = if moment.failed {
                "うまく動かなかった時点です。"
            } else {
                ""
            };
            (format!("{failed}{}", moment.turns.join("、")), th.ink)
        }
        None => (
            "点を選ぶと、戻したときに変わる物が出ます".to_string(),
            th.ink_faint,
        ),
    };
    let x = r.x + 14 + title_w + 16;
    let right = go.map_or(r.right() - 14, |(b, ..)| b.x - 12);
    let _ = paint::text(
        surface,
        x,
        th.text_top(head_cy, 12),
        th.text(12, ink),
        &text,
        right - x,
    );
    if let Some((b, press, label)) = go {
        let touch = look.touch(press);
        widgets::button(
            surface,
            b,
            label,
            ButtonLevel::Primary,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
        look.focus(surface, b, press);
    }
    for own in [true, false] {
        let row = lane(r, own);
        let _ = paint::text(
            surface,
            r.x + 14,
            th.text_top(row.y + 14, 13),
            th.text(13, th.ink_soft),
            if own { "アプリ" } else { "システム" },
            NAME_W - 20,
        );
        draw_lane(surface, row, own, look);
    }
}

fn draw_lane(surface: &mut Surface<'_>, r: ShellRect, own: bool, look: &Look<'_>) {
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    let shown = lane_moments(r, look.board, own);
    let y = r.y + 14;
    let center = |cell: ShellRect| cell.x + 8;
    let now = shown.iter().find(|(_, at)| look.board.moments[*at].now);
    if let (Some((first, _)), Some((last, _))) = (shown.first(), shown.last()) {
        // The way that was gone is drawn through; what lies ahead, after a
        // step back, is dotted.
        let split = now.map_or(center(*last), |(cell, _)| center(*cell));
        paint::fill_rect(
            surface,
            ShellRect {
                x: center(*first),
                y: y - 1,
                w: split - center(*first),
                h: 2,
            },
            paint::mix(th.card, th.ink_faint, 0.7),
        );
        for x in (split..center(*last)).step_by(6) {
            dots::dot(surface, x as f32, y as f32, 1.1, th.ink_faint, 0.7);
        }
    }
    for (cell, at) in &shown {
        let moment = &look.board.moments[*at];
        let press = ShellUpdatesPressV1::Moment(own, moment.number);
        let touch = look.touch(press);
        let looked = ui.at == Some((own, moment.number));
        let (cx, cy) = (center(*cell) as f32, y as f32);
        let color = if moment.failed {
            th.attention
        } else if moment.now {
            look.live
        } else {
            th.ink_soft
        };
        paint::fill_circle(surface, cx, cy, 8.5, th.card, 255);
        if moment.now {
            paint::fill_circle(surface, cx, cy, 5.5, color, 255);
        } else {
            paint::ring(surface, cx, cy, 4.2, 1.8, color, 255);
        }
        if looked || touch != Touch::Rest || ui.focus == Some(press) {
            let alpha = if looked || ui.focus == Some(press) {
                255
            } else {
                130
            };
            paint::ring(surface, cx, cy, 8.0, 1.4, look.live, alpha);
        }
        if moment.now {
            let style = th.text(11, look.live);
            let place = ShellRect {
                x: cell.x + 20,
                y: y - 7,
                w: paint::measure("いま", style) + 6,
                h: 14,
            };
            paint::fill_rect(surface, place, th.card);
            let _ = paint::text(
                surface,
                place.x + 2,
                th.text_top(y, 11),
                style,
                "いま",
                place.w,
            );
        }
        let ink = if looked || moment.now {
            th.ink
        } else {
            th.ink_faint
        };
        let (style, room) = (th.text(12, ink), cell.w - 10);
        let text = match &*moment.brought {
            "" => "はじめ",
            // What it is of can be left out sooner than which one it is.
            whole if paint::measure(whole, style) > room => {
                whole.split_once(' ').map_or(whole, |(_, version)| version)
            }
            whole => whole,
        };
        let _ = paint::text(surface, cell.x, th.text_top(y + 19, 12), style, text, room);
    }
    if shown.is_empty() {
        let _ = paint::text(
            surface,
            r.x,
            th.text_top(y, 12),
            th.text(12, th.ink_faint),
            "まだ何も入れていません",
            r.w,
        );
    }
}

fn draw_past(surface: &mut Surface<'_>, r: ShellRect, board: &ShellUpdatesV1) {
    let th = surface.th;
    let _ = paint::text(
        surface,
        r.x + 14,
        th.text_top(r.y + 14, 13),
        th.text(13, th.ink_soft),
        "起動してからの動き",
        r.w / 2,
    );
    let room = ((r.h - 30) / LINE_H).max(0) as usize;
    for (at, line) in board.past.iter().take(room).enumerate() {
        let cy = r.y + 38 + at as i32 * LINE_H;
        // The time stands in a column of its own.
        let (time, what) = line.split_once(' ').unwrap_or(("", line));
        let _ = paint::text(
            surface,
            r.x + 14,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            time,
            50,
        );
        let _ = paint::text(
            surface,
            r.x + 64,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            what,
            r.w - 78,
        );
    }
}
