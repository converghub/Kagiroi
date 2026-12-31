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
use super::format::Named;
use super::layout::{ShellLayoutV1, ShellRect};
use super::motion;
use super::paint::{self, Rgb, Surface};
use super::palette::{ShellFocusV1, ShellIoV1, ShellOutcomeV1};
use super::pointer::{ShellHitV1, ShellUiV1, ShellViewV1};
use super::snapshot::ShellSnapshotV1;
use super::theme::ShellThemeV1;
use super::update_board::{
    ShellPackageStateV1, ShellPackageV1, ShellReachV1, ShellShelfItemV1, ShellShelfStandV1,
    ShellStoreyV1, ShellUpdateChangeV1, ShellUpdateMakingV1, ShellUpdateWaitingV1,
    ShellUpdateWayV1, ShellUpdatesV1,
};
use super::widgets::{self, ButtonLevel, Icon, Touch};

#[path = "update_points.rs"]
mod points;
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
            Self::Programs => Icon::App,
            Self::Services => Icon::Processes,
            Self::Desktop => Icon::Windows,
            Self::Kernel => Icon::Core,
        }
    }
}

struct Kept {
    board: ShellUpdatesV1,
    number: u32,
    /// The one of the shelf that went in or out last, and when that was
    /// first seen, on the motion clock.
    turned: Option<(String, u64)>,
}

static UPDATES: spin::Mutex<Kept> = spin::Mutex::new(Kept {
    board: ShellUpdatesV1::EMPTY,
    number: 0,
    turned: None,
});

/// Puts `board` in place, which was read at `now_ms` of the motion clock.
/// Gives its number, which goes into `ShellSnapshotV1::updates`, when it
/// shows anything new.
pub fn set_shell_updates(board: ShellUpdatesV1, now_ms: u64) -> Option<u32> {
    let mut kept = UPDATES.lock();
    if kept.number != 0 && kept.board == board {
        return None;
    }
    let turned = board.shelf.iter().find(|offer| {
        let before = kept.board.shelf.iter().find(|old| old.name == offer.name);
        before.is_some_and(|old| old.here() != offer.here())
    });
    if let Some(offer) = turned {
        kept.turned = Some((offer.name.clone(), now_ms));
    }
    kept.board = board;
    kept.number = kept.number.wrapping_add(1).max(1);
    Some(kept.number)
}

pub(super) fn with_board<R>(read: impl FnOnce(&ShellUpdatesV1) -> R) -> R {
    read(&UPDATES.lock().board)
}

/// How long the view goes on being drawn after a motion of it ended, so that
/// the last frame shows it at rest.
const SETTLE_MS: u64 = 120;

/// True while something of the board moves by itself, in this view or in the
/// city, which shows it too.
pub fn shell_updates_stir(snap: &ShellSnapshotV1) -> bool {
    let shelf = snap.ui.view == ShellViewV1::Updates && snap.ui.updates.shelf;
    let stirs = |board: &ShellUpdatesV1| if shelf { board.working } else { board.stirs() };
    snap.ui.palette.is_none() && (shell_updates_moving(snap) || with_board(stirs))
}

/// True while the view answers to what was chosen, or to what went in or
/// out: it is drawn every frame then.
pub fn shell_updates_moving(snap: &ShellSnapshotV1) -> bool {
    if snap.anim_ms == 0 || snap.ui.view != ShellViewV1::Updates {
        return false;
    }
    let runs = |since: u64, length: u64| {
        since != 0 && snap.anim_ms.saturating_sub(since) < length + SETTLE_MS
    };
    runs(snap.ui.updates.moved_ms, motion::PICTURE_MS)
        || UPDATES
            .lock()
            .turned
            .as_ref()
            .is_some_and(|(_, at)| runs(*at, motion::TURN_MS))
}

/// Notes in `ui` what the view showed in `before`, and that it goes over from
/// there at `now_ms`, when something else was chosen.
pub fn shell_updates_chosen(before: &ShellUiV1, ui: &mut ShellUiV1, now_ms: u64) {
    let shown = |of: &ShellUpdatesUiV1| Shown {
        pick: of.pick,
        leaf: of.leaf,
        at: of.at,
    };
    let (was, is) = (&before.updates, &mut ui.updates);
    if was.shelf == is.shelf && shown(was) != shown(is) {
        is.was = shown(was);
        is.moved_ms = now_ms.max(1);
    }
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
    /// Puts the one at this place of the shelf on the stage.
    Pick(u16),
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
    pub shelf: bool,
    leaf: u8,
    /// The one of the shelf that was chosen.
    pick: Option<u16>,
    /// What was shown before, and since when it goes over from there.
    was: Shown,
    moved_ms: u64,
}

/// What of the person's choices the pictures of the view show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Shown {
    pick: Option<u16>,
    leaf: u8,
    at: Option<(bool, u64)>,
}

impl ShellUpdatesUiV1 {
    pub(super) const NEW: Self = Self {
        at: None,
        focus: None,
        shelf: false,
        leaf: 0,
        pick: None,
        was: Shown {
            pick: None,
            leaf: 0,
            at: None,
        },
        moved_ms: 0,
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
    use ShellUpdatesPressV1::{Go, Leaf, Moment, Open, Page, Pick, Put, Start, Take};
    if let Open(at) | Start(at) = press {
        let run = with_board(|board| {
            let at = usize::from(at);
            let opens = match press {
                Open(_) => &board.packages.get(at)?.opens,
                _ => &board.shelf.get(at).filter(|offer| offer.here())?.opens,
            };
            ShellCommandV1::new(opens.as_ref()?)
        });
        if let Some(command) = &run {
            ui.view = ui.stage_of(command);
        }
        return ShellOutcomeV1 {
            run,
            // On a desk the window that opens takes the keyboard.
            focus: run
                .filter(|_| ui.view == ShellViewV1::Terminal)
                .map(|_| ShellFocusV1::Terminal),
            ..ShellOutcomeV1::of(cfg, ui)
        };
    }
    if let Page(_) | Leaf(_) | Pick(_) = press {
        ui.updates.at = None;
        match press {
            // The shelf is found again as it was left.
            Page(shelf) => ui.updates.shelf = shelf,
            Leaf(leaf) => (ui.updates.leaf, ui.updates.pick) = (leaf, None),
            Pick(at) => ui.updates.pick = Some(at),
            _ => {}
        }
        return ShellOutcomeV1::of(cfg, ui);
    }
    if let Moment(own, number) = press {
        ui.updates.at = (ui.updates.at != Some((own, number))).then_some((own, number));
        return ShellOutcomeV1::of(cfg, ui);
    }
    match press {
        Go(..) => {
            ui.updates.at = None;
            ui.updates.focus = ui.updates.focus.map(|_| Moment(true, 0));
        }
        // The button goes with what it did: the keyboard stays with the one
        // it did it to.
        Put(mark) | Take(mark) => {
            let of = |offer: &ShellShelfItemV1| {
                let here = match &offer.stands {
                    ShellShelfStandV1::Offered => None,
                    ShellShelfStandV1::InUse(mark) => Some(*mark),
                    ShellShelfStandV1::Other { mark, .. } => Some(*mark),
                };
                offer.mark == mark || here == Some(mark)
            };
            let at = with_board(|board| board.shelf.iter().position(of));
            if let Some(at) = at.map(|at| at as u16) {
                ui.updates.pick = Some(at);
                ui.updates.focus = ui.updates.focus.map(|_| Pick(at));
            }
        }
        _ => {}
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
        ui.view = ui.stage();
        return ShellOutcomeV1 {
            focus: Some(ShellFocusV1::Terminal),
            ..ShellOutcomeV1::of(cfg, ui)
        };
    }
    let (parts, on_stage) = with_board(|board| {
        let chosen = ui
            .updates
            .shelf
            .then(|| shelf::chosen(&layout.theme, layout.main, board, &ui.updates));
        (
            presses(layout, board, &ui.updates, 0),
            chosen.flatten().map(|at| P::Pick(at as u16)),
        )
    });
    let mut at = ui
        .updates
        .focus
        .and_then(|focus| parts.iter().position(|(_, press)| *press == focus));
    // On the shelf the keys start from the one on the stage; Enter shows
    // first that they do.
    if at.is_none()
        && let Some(stands) = on_stage
        && !matches!(key, K::Next | K::Back)
    {
        at = parts.iter().position(|(_, press)| *press == stands);
        if key == K::Enter {
            ui.updates.focus = Some(stands);
            return ShellOutcomeV1::of(cfg, ui);
        }
    }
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
                Some(P::Pick(at)) => with_board(|b| shelf::foremost(b, usize::from(at))),
                press => press.filter(|press| !matches!(press, P::Moment(..))),
            };
            return match press {
                Some(press) => pressed(cfg, ui, press),
                None => ShellOutcomeV1::of(cfg, ui),
            };
        }
        (_, None) => parts
            .iter()
            .position(|(_, press)| Some(*press) == on_stage)
            .or((!parts.is_empty()).then_some(0)),
        // The cards of the shelf are one stop, the arrows go along them: Tab
        // leads on to what can be done with the chosen one.
        (K::Next | K::Back, Some(at)) => {
            let count = parts.len();
            let stop = |at: &usize| {
                let press = parts[*at].1;
                !matches!(press, P::Pick(_)) || Some(press) == on_stage
            };
            let on = |by: usize| {
                if key == K::Next {
                    at + by
                } else {
                    at + count - by
                }
            };
            (1..=count).map(|by| on(by) % count).find(stop)
        }
        (key, Some(at)) => beside(&parts, at, key).or_else(|| {
            // Past the last card of a leaf lies the next leaf.
            let turn = |(_, press): &(ShellRect, P)| match (key, press) {
                (K::Right, P::Leaf(leaf)) => *leaf > ui.updates.leaf,
                (K::Left, P::Leaf(leaf)) => *leaf < ui.updates.leaf,
                _ => false,
            };
            matches!(parts[at].1, P::Pick(_))
                .then(|| parts.iter().position(turn))
                .flatten()
                .or(Some(at))
        }),
    };
    let next = next.map(|at| parts[at].1);
    ui.updates.focus = next;
    match next {
        Some(P::Moment(own, number)) => ui.updates.at = Some((own, number)),
        Some(P::Pick(at)) => (ui.updates.pick, ui.updates.at) = (Some(at), None),
        // Turned with an arrow, the next leaf begins with its first card.
        Some(P::Leaf(_)) if matches!(key, K::Left | K::Right) => {
            let from = at.map(|at| parts[at].1);
            if matches!(from, Some(P::Pick(_))) {
                ui = pressed(cfg, ui, P::Leaf(leaf_of(next))).ui;
                ui.updates.focus = with_board(|board| {
                    shelf::chosen(&layout.theme, layout.main, board, &ui.updates)
                })
                .map(|at| P::Pick(at as u16));
            }
        }
        _ => {}
    }
    ShellOutcomeV1::of(cfg, ui)
}

const fn leaf_of(press: Option<ShellUpdatesPressV1>) -> u8 {
    match press {
        Some(ShellUpdatesPressV1::Leaf(leaf)) => leaf,
        _ => 0,
    }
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

const PAD: i32 = 24;
const GAP: i32 = 18;
/// Where the tabs beside the title end, from the top of the work area.
const TABS_BOTTOM: i32 = 49;
/// The card at the top, as low and as high as it gets.
const CARD_H: i32 = 104;
const CARD_MAX_H: i32 = 156;
const BUTTON_H: i32 = 40;
/// The storeys, as low and as high as they get.
const STOREY_H: i32 = 42;
const STOREY_MAX_H: i32 = 108;
/// Above the uppermost storey and below the lowest, inside their sheet.
const STOREYS_PAD: i32 = 10;
/// The name of a storey, beside its slab.
const NAME_W: i32 = 92;
const CHIP_H: i32 = 28;
/// What happened: its heading, and a line of it.
const HEAD_H: i32 = 40;
const LINE_H: i32 = 20;

struct Places {
    auto: ShellRect,
    card: ShellRect,
    building: ShellRect,
    moments: ShellRect,
    past: ShellRect,
}

/// Where the parts stand in the work area. One that has no room is empty.
/// Where the head ends at the right: before the sign that closes the page on a
/// desk.
fn head_right(layout: &ShellLayoutV1) -> i32 {
    super::views::leave_rect(layout).map_or(layout.main.right() - PAD, |r| r.x - 12)
}

fn places(th: &ShellThemeV1, layout: &ShellLayoutV1) -> Places {
    let main = layout.main;
    let (x, w) = (main.x + PAD, main.w - PAD * 2);
    let bottom = main.bottom() - PAD;
    // As far below the tabs as the parts are apart.
    let mut y = main.y + TABS_BOTTOM + GAP;
    // What is left over goes to the card and the storeys, once the past has
    // its lines.
    let least = CARD_H + STOREY_H * 4 + STOREYS_PAD * 2 + points::height(true) + GAP * 3;
    let spare = (bottom - y - least - HEAD_H - LINE_H * 5).max(0);
    let card_h = (CARD_H + spare * 26 / 100).min(CARD_MAX_H);
    let storey_h = (STOREY_H + (spare - (card_h - CARD_H)) / 4).min(STOREY_MAX_H);
    let mut take = |h: i32| {
        let r = ShellRect { x, y, w, h };
        if h <= 0 || r.bottom() > bottom {
            return ShellRect::EMPTY;
        }
        y += h + GAP;
        r
    };
    let card = take(card_h);
    let building = take(storey_h * 4 + STOREYS_PAD * 2);
    let moments = take(points::height(true));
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
            x: head_right(layout) - auto_w,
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
    let h = (building.h - STOREYS_PAD * 2) / 4;
    ShellRect {
        y: building.y + STOREYS_PAD + at as i32 * h,
        h,
        ..building
    }
}

/// The room of a storey's slab at the left of its row.
fn slab_w(row: ShellRect) -> i32 {
    (row.h * 21 / 10).min(row.w * 16 / 100).max(76)
}

/// The room of the sign at the left of the card.
fn sign_w(card: ShellRect) -> i32 {
    card.h * 88 / CARD_H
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
    let places = places(th, layout);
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
    out.extend(points::presses(th, places.moments, board, ui));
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
        0 => "アプリ".to_string(),
        count => format!("アプリ {count}"),
    };
    let mut x = main.x + PAD + paint::measure(TITLE, th.text(18, th.ink).semibold()) + 16;
    [(shelf, true), ("更新".to_string(), false)].map(|(label, page)| {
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

// ---- the card -------------------------------------------------------------------

const TITLE: &str = "棚";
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

pub(super) struct Headline {
    sign: Sign,
    pub(super) title: String,
    /// The versions of the one package it is about.
    pub(super) versions: Option<(String, String)>,
    untested: bool,
    /// What is new, in the words of who made it.
    pub(super) news: Vec<String>,
    pub(super) lines: Vec<String>,
    pub(super) cautions: Vec<String>,
    pub(super) buttons: Vec<(ShellUpdatesPressV1, &'static str, ButtonLevel)>,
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
                format!("{}が止まっています", Named(&package.name)),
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

pub(super) fn waiting_headline(waiting: &ShellUpdateWaitingV1) -> Headline {
    let new = "新しい".to_string();
    let (title, versions, line) = match waiting.changes.as_slice() {
        [one] => {
            let title = match (&one.from, &one.to) {
                (_, None) => format!("{}を外す更新が届いています", Named(&one.name)),
                (None, Some(_)) => format!("{}を新しく入れられます", Named(&one.name)),
                (Some(_), Some(_)) => format!("{}を新しくできます", Named(&one.name)),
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
            let least = if *level == ButtonLevel::Primary {
                132
            } else {
                0
            };
            let w = (paint::measure(label, th.text(15, th.ink).semibold()) + 36).max(least);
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
    /// How far the pictures have come from what was shown before, 0 to 1.
    moved: f32,
    /// The one of the shelf that just went in or out, and how far that is.
    turned: Option<(&'a str, f32)>,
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

/// How far a motion that began at `since` has come; all of it without motion.
fn come(snap: &ShellSnapshotV1, since: u64, length: u64) -> f32 {
    if snap.anim_ms == 0 || since == 0 {
        return 1.0;
    }
    motion::progress(snap.anim_ms.saturating_sub(since), length)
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
        moved: come(snap, snap.ui.updates.moved_ms, motion::PICTURE_MS),
        turned: kept.turned.as_ref().and_then(|(name, at)| {
            let t = come(snap, *at, motion::TURN_MS);
            (t < 1.0).then_some((name.as_str(), t))
        }),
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
    let note = if ui.shelf && board.store {
        String::new()
    } else {
        notes.join("・")
    };
    let right = if ui.shelf {
        head_right(layout)
    } else {
        places(&th, layout).auto.x - 16
    };
    let _ = paint::text(
        surface,
        note_x,
        th.text_top(layout.main.y + 35, 12),
        th.text(12, th.ink_faint),
        &note,
        right - note_x,
    );
    if ui.shelf && board.store {
        shelf::draw(surface, layout.main, &look);
        return;
    }
    let places = places(&th, layout);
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
        // The storeys are one building, not four cards.
        paint::fill_round_rect(surface, places.building, th.radius(), th.card, 255);
        widgets::outline(surface, places.building, th.radius());
        for (at, which) in ShellStoreyV1::ALL.into_iter().enumerate() {
            draw_storey(surface, storey(places.building, at), which, &look);
        }
        draw_route(surface, places.card, places.building, &look);
    }
    points::draw(surface, places.moments, &look);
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
    paint::fill_round_rect(surface, whole, 9, th.line, 14);
    widgets::outline(surface, whole, 9);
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
            paint::fill_round_rect(surface, face, 7, th.line, 30);
            widgets::outline(surface, face, 7);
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
        paint::fill_round_rect(surface, track, 9, th.line, 46 + touch.wash());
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
    let tone = match headline.sign {
        Sign::Attention => th.attention,
        _ if calls => look.live,
        _ => th.ok,
    };
    let sign = ((r.x + sign_w(r) / 2) as f32, (r.y + r.h / 2) as f32);
    let shine = if th.dark() { 0.30 } else { 0.18 };
    let shine = if calls { shine } else { shine * 0.6 };
    // Gone out before it comes to a corner.
    let reach = libm::hypotf(sign.0 - r.x as f32, r.h as f32 / 2.0) - 3.0;
    dots::glow(surface, r, sign.0, sign.1, reach, tone, shine);
    widgets::outline(surface, r, th.radius());
    draw_sign(
        surface,
        sign,
        r.h as f32 / CARD_H as f32,
        headline.sign,
        look,
    );
    let buttons = card_buttons(&th, r, &headline);
    let x = r.x + sign_w(r);
    let right = buttons.last().map_or(r.right() - 18, |(b, ..)| b.x - 16);
    let rows = headline.news.len() + headline.lines.len() + headline.cautions.len().min(2);
    let rows = 1 + i32::from(headline.versions.is_some()) + rows as i32;
    // As far apart as the card has room for.
    let pitch = if rows > 3 && r.h < 130 { 21 } else { 24 };
    let mut title_px = if r.h >= 130 { 26 } else { 18 };
    while title_px > 18
        && paint::measure(&headline.title, th.text(title_px, th.ink).semibold()) > right - x
    {
        title_px -= 2;
    }
    let below = if title_px > 18 { 6 } else { 0 };
    let mut cy = r.y + r.h / 2 - ((rows - 1) * pitch + below) / 2;
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, title_px),
        th.text(title_px, th.ink).semibold(),
        &headline.title,
        right - x,
    );
    cy += below;
    if let Some((from, to)) = &headline.versions {
        cy += pitch.max(25);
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
    for button in &buttons {
        shelf::draw_button(surface, button, tone, look);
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
            paint::fill_round_rect(surface, r, 6, color, 52);
            widgets::outline(surface, r, 6);
        }
        None => {
            paint::fill_round_rect(surface, r, 6, th.line, 20);
            widgets::outline(surface, r, 6);
        }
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

/// The sign of the card, `k` times its usual size.
fn draw_sign(surface: &mut Surface<'_>, (cx, cy): (f32, f32), k: f32, sign: Sign, look: &Look<'_>) {
    let th = surface.th;
    match sign {
        Sign::Calm => {
            paint::ring(surface, cx, cy, 19.0 * k, 1.6 * k, th.ok, 210);
            for (a, b) in [((-8.0, 0.5), (-2.5, 6.0)), ((-2.5, 6.0), (8.5, -6.0))] {
                paint::line(
                    surface,
                    (cx + a.0 * k, cy + a.1 * k),
                    (cx + b.0 * k, cy + b.1 * k),
                    2.4 * k,
                    th.ok,
                    255,
                );
            }
        }
        Sign::Attention => {
            paint::ring(surface, cx, cy, 19.0 * k, 1.6 * k, th.attention, 230);
            let ends = ((cx, cy - 9.0 * k), (cx, cy + 3.0 * k));
            paint::line(surface, ends.0, ends.1, 2.6 * k, th.attention, 255);
            paint::fill_circle(surface, cx, cy + 9.0 * k, 1.8 * k, th.attention, 255);
        }
        Sign::Ring(share) => {
            const DOTS: i32 = 30;
            let lit = i32::from(share) * DOTS / 1000;
            // Without a share to show, a light goes round.
            let turn = (look.ms % 1_200) as i32 * DOTS / 1_200;
            for at in 0..DOTS {
                let angle = at as f32 / DOTS as f32 * core::f32::consts::TAU;
                let far = 22.0 * k;
                let (x, y) = (cx + libm::sinf(angle) * far, cy - libm::cosf(angle) * far);
                let strength = if share == 0 {
                    1.0 - ((turn - at).rem_euclid(DOTS) as f32 / 10.0).min(0.85)
                } else if at < lit.max(1) {
                    1.0
                } else {
                    0.15
                };
                let color = paint::mix(th.ink_faint, look.live, strength);
                let show = ((0.3 + strength * 0.7) * 255.0) as u8;
                paint::fill_circle(surface, x, y, (1.1 + strength * 0.8) * k, color, show);
            }
        }
        Sign::Parcel(_) => {
            // A box seen from above its edge, and light falling into it.
            let p = |x: f32, y: f32| (cx + x * k, cy + (7.0 + y) * k);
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
                paint::line(surface, a, b, 1.7 * k, look.live, 245);
            }
            for at in 0..5 {
                let fall = ((look.ms / 2 + at * 260) % 1_300) as f32 / 1_300.0;
                let x = cx + [0.0, -7.0, 6.0, -3.0, 9.0][at as usize] * (1.0 - fall * 0.7) * k;
                let y = cy + (fall * 30.0 - 27.0) * k;
                let show =
                    (1.0 - (fall * 2.0 - 1.0).abs()).max(if look.ms == 0 { 0.6 } else { 0. });
                let show = (show.clamp(0.0, 1.0) * 255.0) as u8;
                paint::fill_circle(surface, x, y, 1.6 * k, look.live, show);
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
    widgets::icon_small(surface, icon, cx, cy - 1, ink);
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
        widgets::icon_small(surface, icon, x + 6, cy - 1, th.ink_faint);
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
        end: r.x + slab_w(r) + NAME_W,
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
    let own = |p: &&ShellPackageV1| p.storey == which;
    let troubled = look.board.packages.iter().filter(own).any(|p| {
        matches!(
            p.state,
            ShellPackageStateV1::Refused { .. }
                | ShellPackageStateV1::Stopped(_)
                | ShellPackageStateV1::Fell(_)
        )
    });
    let comes = look.board.packages.iter().filter(own).any(|p| {
        matches!(
            p.state,
            ShellPackageStateV1::Arrives(_) | ShellPackageStateV1::Trial(_)
        )
    });
    let there = look.board.packages.iter().any(|p| own(&p));
    let tone = match (troubled, lit || comes) {
        (true, _) => th.attention,
        (_, true) => look.live,
        _ if there => th.ok,
        _ => th.ink_faint,
    };
    let slab = ShellRect { w: slab_w(r), ..r };
    let glows = if th.dark() { 0.22 } else { 0.14 };
    let glows = if there { glows } else { 0.0 };
    let middle = ((slab.x + slab.w / 2) as f32, (r.y + r.h / 2) as f32);
    dots::glow(
        surface,
        r,
        middle.0,
        middle.1,
        r.h as f32 * 0.5,
        tone,
        glows,
    );
    if lit {
        let bright = shelf::inner(r, 5);
        paint::fill_round_rect(surface, bright, th.radius() - 5, look.live, 26);
    }
    draw_slab(surface, slab, tone, (there, lit || comes), look);
    let cy = r.y + r.h / 2;
    let _ = paint::text(
        surface,
        slab.right() + 6,
        th.text_top(cy, 13),
        th.text(13, if there { th.ink } else { th.ink_soft }),
        which.name(),
        NAME_W - 12,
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
            r.right() - 12 - row.end,
        );
    }
}

/// A storey as a slab of grains, seen from above one of its corners. While
/// something comes into it, a light runs across.
fn draw_slab(
    surface: &mut Surface<'_>,
    r: ShellRect,
    tone: Rgb,
    (there, comes): (bool, bool),
    look: &Look<'_>,
) {
    let th = surface.th;
    let (cx, cy) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
    let high = r.h as f32 * 0.10;
    let half_h = (r.h as f32 / 2.0 - 7.0 - high / 2.0).min((r.w as f32 / 2.0 - 10.0) / 2.0);
    let half_w = half_h * 2.0;
    let count = libm::roundf(half_w / 3.4).max(6.0) as i32;
    let top = cy - high / 2.0;
    let turn = (look.ms % 1_800) as f32 / 1_800.0 * 1.5 - 0.25;
    let base = if there { 0.34 } else { 0.16 };
    for row in 0..=count {
        for col in 0..=count {
            let (u, v) = (col as f32 / count as f32, row as f32 / count as f32);
            let (x, y) = (cx + (u - v) * half_w, top + (u + v - 1.0) * half_h);
            let edge = row == 0 || col == 0 || row == count || col == count;
            // The light falls on it from the left, behind.
            let mut light = base + (1.0 - (u + v) / 2.0) * 0.26;
            if edge {
                light += 0.34;
            }
            let mut near = 0.0;
            if comes && look.ms != 0 {
                near = (1.0 - libm::fabsf((u + v) / 2.0 - turn) * 6.0).max(0.0);
                light += near * 0.6;
            }
            let color = paint::mix(tone, th.hot(), near * 0.7);
            let color = if th.dark() {
                color
            } else {
                paint::mix(color, th.ink, 0.12)
            };
            let radius = 0.75 + light.min(1.0) * 0.65;
            let show = (light.clamp(0.0, 1.0) * 255.0) as u8;
            paint::fill_circle(surface, x, y, radius, color, show);
        }
    }
    // Its two faces towards the eye.
    let layers = (high / 2.6) as i32;
    for layer in 1..=layers {
        let down = high * layer as f32 / layers as f32;
        for at in 0..=count {
            let along = at as f32 / count as f32;
            for (side, light) in [(-1.0, 0.42), (1.0, 0.24)] {
                if side > 0.0 && at == 0 {
                    continue; // the corner belongs to the left face
                }
                let x = cx + side * along * half_w;
                let y = top + half_h * (1.0 - along) + down;
                let light = if there { light } else { light * 0.45 };
                paint::fill_circle(surface, x, y, 0.9, tone, (light * 255.0) as u8);
            }
        }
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
        .map(|(at, _)| storey(building, at))
        .map(|r| r.y + r.h / 2)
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
    paint::fill_round_rect(surface, r, 8, th.line, 16);
    if chip.package.is_none() {
        // Not there yet: a place that is kept for it.
        draw_kept(
            surface,
            r,
            color,
            if making == Some(true) { look.ms } else { 0 },
        );
    } else if chip.change.is_some() {
        paint::fill_round_rect(surface, r, 8, look.live, 56);
    }
    widgets::outline(surface, r, 8);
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

fn draw_past(surface: &mut Surface<'_>, r: ShellRect, board: &ShellUpdatesV1) {
    let th = surface.th;
    let _ = paint::text(
        surface,
        r.x,
        th.text_top(r.y + 14, 13),
        th.text(13, th.ink).semibold(),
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
            r.x,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            time,
            50,
        );
        let _ = paint::text(
            surface,
            r.x + 50,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            what,
            r.w - 50,
        );
    }
}
