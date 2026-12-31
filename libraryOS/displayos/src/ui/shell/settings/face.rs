//! Where everything of the settings view stands, and how it is drawn.
//!
//! One plan (`plan`) says where each part is. The pointer is looked up in it
//! and the drawing goes through it, so what is pressed is what is seen.

use core::fmt::Write as _;
use core::ops::Range;

use super::super::config::ShellConfigV1;
use super::super::dots;
use super::super::format::{self, ShellText};
use super::super::home;
use super::super::keys;
use super::super::layout::{ShellLayoutV1, ShellRect};
use super::super::motion;
use super::super::paint::{self, Rgb, Surface};
use super::super::palette::ShellOutcomeV1;
use super::super::parts::segments::{self, Segments};
use super::super::parts::switch::{self, Knob};
use super::super::pointer::{self, ShellHitV1, ShellUiV1};
use super::super::scale::to_units;
use super::super::snapshot::ShellSnapshotV1;
use super::super::theme::{SHELL_TEXT_NOTE, ShellThemeV1};
use super::super::widgets::{self, ButtonLevel, Icon, Touch};
use super::alloc::vec::Vec;
use super::{
    ShellLightV1, ShellSettingKindV1, ShellSettingV1, ShellSettingsButtonV1,
    ShellSettingsSectionV1, ShellSettingsV1, ShellSettingsValuesV1, changed, stage, world,
};
use crate::ui::text::vector::{VectorFace, VectorTextStyle};

// ---- the plan ---------------------------------------------------------------------

/// Room at the right of the page and around the list.
const PAD: i32 = 28;
const NAV_PAD: i32 = 16;
const NAV_W: i32 = 204;
/// Between the list and the page.
const NAV_GAP: i32 = 28;
/// The widest the page gets: a row stays one glance long.
const PAGE_W: i32 = 716;
const SEARCH_H: i32 = 34;
/// The line that parts what is set every day from the rest.
const DEEP_H: i32 = 30;
/// The words at the foot of the list.
const NOTE_H: i32 = 40;
const FOUND_H: i32 = 46;
const HEAD_H: i32 = 64;
/// Room on a desk for the sign that closes the page (`views::leave_rect`).
const CLOSE_W: i32 = 40;
/// Around the page's parts, for the ring that lies outside a tile.
const RING: i32 = 5;
/// Between two parts of the page, and below the last.
const GAP: i32 = 16;
const END: i32 = 28;
const RADIUS: i32 = 12;
/// A page narrower than this puts a wide control under its name.
const NARROW: i32 = 560;
const ROW_H: i32 = 46;
const ROW_NOTE_H: i32 = 58;
const TILE_NAME_H: i32 = 28;
const KEY_H: i32 = 30;
/// Where the keys of a row begin, and how high the words beside them are.
const KEYS_X: i32 = 16;
const KEYS_PX: u16 = 12;
const BUTTON_H: i32 = 30;
const FIELD_W: i32 = 230;
const TRACK_W: i32 = 200;

/// The sheet the view stands on at its largest: on a desk the sea shows
/// around it.
pub(in super::super) const SHEET: (i32, i32) = (NAV_PAD + NAV_W + NAV_GAP + PAGE_W + PAD, 760);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The ground under a group of rows or a picture.
    Card,
    /// A small heading between two groups.
    Caption(&'static str),
    Row(u8, ShellSettingV1),
    /// An option shown as a picture, its name under it.
    Tile(u8, ShellSettingV1, u8),
    /// The desk with its dock.
    Desk,
    /// The world: a press on it chooses the row's place.
    World(u8),
    Keyboard,
    Prompt,
    /// Keys and what they do, which begins this far from its left edge.
    Keys(&'static [&'static str], &'static str, i16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placed {
    r: ShellRect,
    part: Part,
}

/// Where everything stands.
struct Plan {
    nav: ShellRect,
    search: ShellRect,
    /// Lets go of what is typed to find a setting.
    clear: ShellRect,
    /// Where the list begins.
    list: i32,
    sections: [ShellRect; ShellSettingsSectionV1::ALL.len()],
    deep: ShellRect,
    note: ShellRect,
    head: ShellRect,
    /// Puts back what was changed.
    back: ShellRect,
    /// The page's window; its parts lie in it moved up by `scroll`, which is
    /// at most `most`.
    page: ShellRect,
    parts: Vec<Placed>,
    scroll: i32,
    most: i32,
}

/// The page as it is put together, from the top down.
struct Flow {
    x: i32,
    w: i32,
    y: i32,
    parts: Vec<Placed>,
}

impl Flow {
    fn put(&mut self, x: i32, y: i32, w: i32, h: i32, part: Part) {
        let r = ShellRect {
            x: self.x + x,
            y: self.y + y,
            w,
            h,
        };
        self.parts.push(Placed { r, part });
    }

    /// Room before the next part, unless it is the first.
    fn part(&mut self) {
        if self.y > 0 {
            self.y += GAP;
        }
    }

    fn caption(&mut self, words: &'static str) {
        self.part();
        self.put(0, 0, self.w, 20, Part::Caption(words));
        self.y += 20 + 8 - GAP;
    }

    /// Rows of the section `open` shows, on a card.
    fn card(&mut self, open: &ShellSettingsV1, rows: Range<usize>) {
        const INSET: i32 = 4;
        self.part();
        let narrow = self.w < NARROW;
        let own = open.section.rows();
        let list: Vec<_> = rows
            .filter(|row| open.shows(open.section, *row))
            .map(|row| (row, own[row], row_h(own[row], narrow)))
            .collect();
        let all: i32 = list.iter().map(|(.., h)| h).sum();
        self.put(0, 0, self.w, all + INSET * 2, Part::Card);
        self.y += INSET;
        for (row, setting, h) in list {
            self.put(0, 0, self.w, h, Part::Row(row as u8, setting));
            self.y += h;
        }
        self.y += INSET;
    }

    /// The `count` options of a row, `columns` of them side by side (`None`:
    /// all of them), each picture as `shape` makes it of the width there is
    /// for it.
    fn tiles(
        &mut self,
        row: usize,
        setting: ShellSettingV1,
        (count, columns): (usize, Option<i32>),
        shape: impl Fn(i32) -> (i32, i32),
    ) {
        const BETWEEN: i32 = 14;
        self.part();
        let n = count.max(1) as i32;
        let columns = columns.unwrap_or(if self.w < NARROW && n > 3 { 2 } else { n });
        let (w, h) = shape((self.w - BETWEEN * (columns - 1)) / columns);
        for at in 0..n {
            let (column, line) = (at % columns, at / columns);
            self.put(
                column * (w + BETWEEN),
                line * (h + TILE_NAME_H + 8),
                w,
                h + TILE_NAME_H,
                Part::Tile(row as u8, setting, at as u8),
            );
        }
        let lines = (n + columns - 1) / columns;
        self.y += lines * (h + TILE_NAME_H + 8) - 8;
    }

    /// A picture `w` wide and `h` high on a card, with `pad` around it.
    fn stage(&mut self, w: i32, h: i32, pad: i32, part: Part) {
        self.part();
        self.put(0, 0, self.w, h + pad * 2, Part::Card);
        self.put((self.w - w) / 2, pad, w, h, part);
        self.y += h + pad * 2;
    }

    /// The keys of the whole desktop, group after group.
    fn keys(&mut self, th: &ShellThemeV1, desk: bool) {
        const INSET: i32 = 8;
        let columns = if self.w < NARROW { 1 } else { 2 };
        let room = self.w / columns as i32 - KEYS_X - 8;
        let words = (KEYS_X + keys::words_x(th, desk, KEYS_PX, room, 128)) as i16;
        let mut rows = keys::shell_key_rows(desk).peekable();
        while let Some(&(title, ..)) = rows.peek() {
            let mut group = Vec::new();
            while let Some((_, caps, what)) = rows.next_if(|row| row.0 == title) {
                group.push((caps, what));
            }
            self.caption(title);
            self.part();
            let lines = group.len().div_ceil(columns) as i32;
            self.put(0, 0, self.w, lines * KEY_H + INSET * 2, Part::Card);
            let w = self.w / columns as i32;
            for (at, (caps, what)) in group.into_iter().enumerate() {
                let (column, line) = (at as i32 / lines, at as i32 % lines);
                self.put(
                    column * w,
                    INSET + line * KEY_H,
                    w,
                    KEY_H,
                    Part::Keys(caps, what, words),
                );
            }
            self.y += lines * KEY_H + INSET * 2;
        }
    }
}

/// A control that takes a line of its own on a narrow page.
fn is_wide(setting: ShellSettingV1) -> bool {
    setting.kind() == ShellSettingKindV1::Choice
}

fn row_h(setting: ShellSettingV1, narrow: bool) -> i32 {
    let own = if setting.kind() == ShellSettingKindV1::Entry {
        ROW_NOTE_H - 4
    } else if setting.note().is_empty() {
        ROW_H
    } else {
        ROW_NOTE_H
    };
    own + if narrow && is_wide(setting) { 36 } else { 0 }
}

/// How many tiles a row of pictures shows: a light of one's own has one
/// too, while it is in use.
fn tiles_of(setting: ShellSettingV1, v: &ShellSettingsValuesV1) -> usize {
    setting.options() + usize::from(setting == ShellSettingV1::Light && v.light == OWN_LIGHT)
}

const OWN_LIGHT: ShellLightV1 = ShellLightV1::Custom;

fn page_of(open: &ShellSettingsV1, th: &ShellThemeV1, x: i32, w: i32) -> Flow {
    use ShellSettingV1 as S;
    use ShellSettingsSectionV1 as At;
    let mut flow = Flow {
        x,
        w,
        y: 0,
        parts: Vec::new(),
    };
    let rows = open.section.rows().len();
    let v = &open.now;
    match open.section {
        At::Look => {
            let four = (tiles_of(S::Theme, v), Some(2));
            flow.tiles(0, S::Theme, four, |w| (w, w * 9 / 16));
            flow.card(open, 1..rows);
        }
        At::Light => {
            let all = (tiles_of(S::Light, v), None);
            flow.tiles(0, S::Light, all, |w| (w.min(240), 100));
            flow.caption("上のバーの印");
            let all = (tiles_of(S::Mark, v), None);
            flow.tiles(1, S::Mark, all, |w| (w.min(112), 76));
            flow.card(open, 2..rows);
        }
        At::Home => {
            let picture = (w - 56).min(368);
            flow.stage(picture, picture * 9 / 16, 18, Part::Desk);
            flow.card(open, 0..rows - 1);
            flow.caption("デスクトップの形");
            flow.card(open, rows - 1..rows);
        }
        At::Clock => {
            let wide = w - 32;
            flow.stage(wide, world::height(wide), 16, Part::World(0));
            flow.card(open, 0..rows);
        }
        At::Keyboard => {
            let wide = (w - 40).min(620);
            flow.stage(wide, stage::keys_height(wide), 20, Part::Keyboard);
            flow.card(open, 0..rows);
            flow.keys(th, open.desk);
        }
        At::Terminal => {
            flow.stage(w, stage::PROMPT_H, 0, Part::Prompt);
            flow.card(open, 0..4);
            flow.card(open, 4..6);
            flow.card(open, 6..rows);
        }
        At::Place => {
            flow.card(open, 0..3);
            flow.caption("上のバーのボタン");
            flow.card(open, 3..rows);
        }
        _ => flow.card(open, 0..rows),
    }
    flow
}

/// Where everything stands, in the shell's units.
fn plan(layout: &ShellLayoutV1, open: &ShellSettingsV1) -> Plan {
    let main = layout.main;
    let nav = ShellRect {
        x: main.x + NAV_PAD,
        y: main.y + NAV_PAD,
        w: NAV_W.min(main.w * 3 / 10),
        h: (main.h - NAV_PAD * 2).max(0),
    };
    let search = ShellRect { h: SEARCH_H, ..nav };
    let list = search.bottom() + 12;
    let count = ShellSettingsSectionV1::ALL.len() as i32;
    let step = ((nav.bottom() - NOTE_H - list - DEEP_H) / count).clamp(21, 34);
    let mut sections = [ShellRect::EMPTY; ShellSettingsSectionV1::ALL.len()];
    let mut deep = ShellRect::EMPTY;
    let mut y = list;
    for (section, r) in ShellSettingsSectionV1::ALL.into_iter().zip(&mut sections) {
        if section.is_deep() && deep.is_empty() {
            deep = ShellRect {
                y,
                h: DEEP_H,
                ..nav
            };
            y += DEEP_H;
        }
        // One that has no room is left to the keyboard.
        if y + step - 2 <= nav.bottom() {
            *r = ShellRect {
                y,
                h: step - 2,
                ..nav
            };
        }
        y += step;
    }
    let note = ShellRect {
        y: nav.bottom() - NOTE_H + 4,
        h: if y + NOTE_H <= nav.bottom() + 4 {
            NOTE_H - 4
        } else {
            0
        },
        ..nav
    };
    let x = nav.right() + NAV_GAP;
    let w = (main.right() - PAD - x).min(PAGE_W).max(0);
    let head = ShellRect {
        x,
        y: main.y + NAV_PAD,
        w: if layout.desk.is_some() {
            w - CLOSE_W
        } else {
            w
        },
        h: HEAD_H,
    };
    let back = if open.changed() > 0 {
        let wide = widgets::button_width(&layout.theme, BACK);
        ShellRect {
            x: head.right() - wide,
            y: head.y + 2,
            w: wide,
            h: BUTTON_H,
        }
    } else {
        ShellRect::EMPTY
    };
    let page = ShellRect {
        x: x - RING * 2,
        y: head.bottom(),
        w: w + RING * 4,
        h: (main.bottom() - 1 - head.bottom()).max(0),
    };
    let flow = page_of(open, &layout.theme, x, w);
    let most = (RING + flow.y + END - page.h).max(0);
    let scroll = i32::from(open.scroll).clamp(0, most);
    let mut parts = flow.parts;
    for placed in &mut parts {
        placed.r.y += page.y + RING - scroll;
    }
    Plan {
        nav,
        search,
        clear: if open.query.is_empty() {
            ShellRect::EMPTY
        } else {
            ShellRect {
                x: search.right() - SEARCH_H,
                w: SEARCH_H,
                ..search
            }
        },
        list,
        sections,
        deep,
        note,
        head,
        back,
        page,
        parts,
        scroll,
        most,
    }
}

const BACK: &str = "元に戻す";

impl Plan {
    /// Where the `at`th setting stands that what is typed names; empty when
    /// there is no room for it.
    fn found(&self, at: usize) -> ShellRect {
        let y = self.list + at as i32 * FOUND_H;
        if y + FOUND_H > self.nav.bottom() {
            return ShellRect::EMPTY;
        }
        ShellRect {
            y,
            h: FOUND_H - 2,
            ..self.nav
        }
    }

    /// The place of a row: its line, or all of its tiles.
    fn row(&self, row: usize) -> Option<ShellRect> {
        let mut all: Option<ShellRect> = None;
        for placed in &self.parts {
            let own = match placed.part {
                Part::Row(at, _) => usize::from(at) == row,
                Part::Tile(at, ..) => usize::from(at) == row,
                _ => false,
            };
            if !own {
                continue;
            }
            all = Some(match all {
                None => placed.r,
                Some(r) => {
                    let (x, y) = (r.x.min(placed.r.x), r.y.min(placed.r.y));
                    ShellRect {
                        x,
                        y,
                        w: r.right().max(placed.r.right()) - x,
                        h: r.bottom().max(placed.r.bottom()) - y,
                    }
                }
            });
        }
        all
    }
}

// ---- what a row is changed with -------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Switch(ShellRect),
    /// Every option side by side.
    Segments(ShellRect),
    /// A number: the track its knob goes along, and where the number stands.
    Slider {
        track: ShellRect,
        value: ShellRect,
    },
    /// One of many, with an arrow at either side.
    Stepper {
        back: ShellRect,
        on: ShellRect,
        value: ShellRect,
    },
    Field(ShellRect),
    Button(ShellRect),
}

/// The words on the options of a choice that shows all of them.
fn labels(setting: ShellSettingV1) -> Vec<&'static str> {
    (0..setting.options())
        .map(|at| setting.option_label(at))
        .collect()
}

/// A number that has a small and a large sign at the ends of its track.
fn has_ends(setting: ShellSettingV1) -> bool {
    matches!(setting, ShellSettingV1::TextSize | ShellSettingV1::DockSize)
}

fn control(
    th: &ShellThemeV1,
    r: ShellRect,
    setting: ShellSettingV1,
    v: &ShellSettingsValuesV1,
) -> Control {
    let right = r.right() - 16;
    let cy = if r.w < NARROW && is_wide(setting) {
        r.bottom() - 24
    } else {
        r.y + r.h / 2
    };
    let place = |w: i32, h: i32| ShellRect {
        x: right - w,
        y: cy - h / 2,
        w,
        h,
    };
    match setting.kind() {
        ShellSettingKindV1::Toggle => {
            let (w, h) = switch::track(th);
            Control::Switch(place(w, h))
        }
        ShellSettingKindV1::Text => Control::Field(place(FIELD_W.min(r.w / 2), 30)),
        ShellSettingKindV1::Entry => {
            let from = (r.w / 4).min(136);
            Control::Field(place(r.w - 16 - from, 30))
        }
        ShellSettingKindV1::Action => Control::Button(place(
            widgets::button_width(th, setting.verb()).max(76),
            BUTTON_H,
        )),
        ShellSettingKindV1::Choice if setting.steps().is_some() => {
            let value = place(46, 24);
            let ends = if has_ends(setting) { 26 } else { 0 };
            Control::Slider {
                track: ShellRect {
                    x: value.x - 8 - ends - TRACK_W,
                    w: TRACK_W,
                    ..value
                },
                value,
            }
        }
        // One of a long list, or a value that is none of the options.
        ShellSettingKindV1::Choice
            if setting == ShellSettingV1::Clock || setting.option(v).is_none() =>
        {
            let on = place(28, 28);
            let value = ShellRect {
                x: on.x - 196,
                y: r.y,
                w: 196,
                h: r.h,
            };
            Control::Stepper {
                back: ShellRect {
                    x: value.x - 28,
                    ..on
                },
                on,
                value: if r.w < NARROW {
                    ShellRect {
                        y: cy - 18,
                        h: 36,
                        ..value
                    }
                } else {
                    value
                },
            }
        }
        ShellSettingKindV1::Choice => Control::Segments(place(
            segments::width(th, &labels(setting)),
            segments::height(th),
        )),
    }
}

/// Where a knob stands on `track` at stop `at` of `count`.
fn stop_x(track: ShellRect, count: usize, at: f32) -> f32 {
    let most = count.saturating_sub(1).max(1) as f32;
    track.x as f32 + 9.0 + (track.w - 18) as f32 * at / most
}

/// The stop of `count` closest to `x`.
fn stop_at(track: ShellRect, count: usize, x: i32) -> usize {
    let most = count.saturating_sub(1).max(1) as f32;
    let at = (x as f32 - track.x as f32 - 9.0) / (track.w - 18) as f32 * most;
    libm::roundf(at.clamp(0.0, most)) as usize
}

// ---- the pointer ------------------------------------------------------------------

/// The part of the view at a point.
pub(in super::super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let open = snap.ui.settings?;
    if !layout.main.contains(x, y) {
        return None;
    }
    let plan = plan(layout, &open);
    if plan.back.contains(x, y) {
        return Some(ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert));
    }
    if plan.clear.contains(x, y) {
        return Some(ShellHitV1::SettingsButton(ShellSettingsButtonV1::Clear));
    }
    if open.query.is_empty() {
        if let Some(at) = plan.sections.iter().position(|r| r.contains(x, y)) {
            return Some(ShellHitV1::SettingsSection(at as u8));
        }
    } else if let Some(at) = (0..open.found().len()).find(|at| plan.found(*at).contains(x, y)) {
        return Some(ShellHitV1::SettingsFound(at as u8));
    }
    if !plan.page.contains(x, y) {
        return None;
    }
    plan.parts
        .iter()
        .filter(|placed| placed.r.contains(x, y))
        .find_map(|placed| match placed.part {
            Part::Tile(row, _, option) => Some(ShellHitV1::SettingsPick(row, option)),
            Part::World(row) => {
                world::at(placed.r, x, y).map(|at| ShellHitV1::SettingsPick(row, at as u8))
            }
            Part::Row(row, setting) => Some(row_hit(
                &layout.theme,
                placed.r,
                (row, setting),
                &open.now,
                (x, y),
            )),
            _ => None,
        })
}

fn row_hit(
    th: &ShellThemeV1,
    r: ShellRect,
    (row, setting): (u8, ShellSettingV1),
    v: &ShellSettingsValuesV1,
    (x, y): (i32, i32),
) -> ShellHitV1 {
    let whole = ShellHitV1::SettingsRow(row);
    match control(th, r, setting, v) {
        Control::Segments(face) if face.contains(x, y) => {
            let labels = labels(setting);
            segments::spans(th, &labels, face.x)
                .iter()
                .take(labels.len())
                .position(|(left, wide)| x >= *left && x < left + wide)
                .map_or(whole, |at| ShellHitV1::SettingsPick(row, at as u8))
        }
        Control::Slider { track, .. } if track.contains(x, y) => {
            ShellHitV1::SettingsPick(row, stop_at(track, setting.options(), x) as u8)
        }
        Control::Stepper { back, .. } if back.contains(x, y) => {
            ShellHitV1::SettingsStep(row, false)
        }
        Control::Stepper { on, .. } if on.contains(x, y) => ShellHitV1::SettingsStep(row, true),
        Control::Button(face) if face.contains(x, y) => ShellHitV1::SettingsPick(row, 0),
        _ => whole,
    }
}

/// Whether a number follows the pointer while it is held. The width of the
/// side column does not: the page is laid out beside it, and the track would
/// move away under the hand.
pub(super) fn follows(setting: ShellSettingV1) -> bool {
    setting.steps().is_some() && setting != ShellSettingV1::SideWidth
}

/// What a held number becomes with the pointer at `x`, on the surface of
/// `layout`. `None` while nothing of the kind is held, or it is there
/// already.
pub fn shell_settings_dragged(
    layout: &ShellLayoutV1,
    cfg: ShellConfigV1,
    ui: ShellUiV1,
    x: i32,
) -> Option<ShellOutcomeV1> {
    let ShellHitV1::SettingsPick(row, _) = ui.pressed else {
        return None;
    };
    let open = ui.settings?;
    let setting = *open.section.rows().get(usize::from(row))?;
    if !follows(setting) {
        return None;
    }
    let layout = layout.in_units();
    let placed = plan(&layout, &open)
        .parts
        .into_iter()
        .find(|placed| placed.part == Part::Row(row, setting))?;
    let now = ShellSettingsValuesV1::of(&cfg);
    let Control::Slider { track, .. } = control(&layout.theme, placed.r, setting, &now) else {
        return None;
    };
    let at = stop_at(track, setting.options(), to_units(x));
    if setting.option(&now) == Some(at) {
        return None;
    }
    let mut ui = ui;
    if let Some(open) = ui.settings.as_mut() {
        *open = open.at(open.section, usize::from(row));
        open.keyed = false;
    }
    Some(changed(cfg, ui, setting.picked(cfg, at)))
}

/// `ui` with the page moved by the wheel: `lines` up (more than zero) or
/// down.
pub fn shell_settings_wheel(layout: &ShellLayoutV1, mut ui: ShellUiV1, lines: i32) -> ShellUiV1 {
    const LINE: i32 = 28;
    if let Some(open) = ui.settings.as_mut() {
        let plan = plan(&layout.in_units(), open);
        open.scroll = (plan.scroll - lines.saturating_mul(LINE)).clamp(0, plan.most) as i16;
    }
    ui
}

/// `ui` with the page moved so far that the row the keyboard stands on can
/// be seen.
pub fn shell_settings_in_view(layout: &ShellLayoutV1, mut ui: ShellUiV1) -> ShellUiV1 {
    /// What is seen of the rows around it.
    const AROUND: i32 = 30;
    let Some(open) = ui.settings.as_mut() else {
        return ui;
    };
    let plan = plan(&layout.in_units(), open);
    open.scroll = plan.scroll as i16;
    if !open.is_marked() {
        return ui;
    }
    if let Some(r) = plan.row(usize::from(open.row)) {
        let top = r.y - plan.page.y + plan.scroll;
        let (above, below) = (top - AROUND, top + r.h + AROUND);
        let mut scroll = plan.scroll;
        if below > scroll + plan.page.h {
            scroll = below - plan.page.h;
        }
        if above < scroll {
            // What stands over the first row is seen again with it.
            scroll = if open.row == 0 { 0 } else { above };
        }
        open.scroll = scroll.clamp(0, plan.most) as i16;
    }
    ui
}

impl ShellSettingsV1 {
    /// The row that is chosen is marked: the keyboard stands on it, or it is
    /// the one that what is typed names.
    fn is_marked(&self) -> bool {
        self.keyed || self.is_editing() || !self.query.is_empty() && !self.not_found()
    }
}

/// Where the row the keyboard is on stands in the view.
pub(in super::super) fn chosen_rect(
    layout: &ShellLayoutV1,
    open: &ShellSettingsV1,
) -> Option<ShellRect> {
    if !open.is_marked() {
        return None;
    }
    let plan = plan(layout, open);
    let r = plan.row(usize::from(open.row))?;
    let tiles = plan
        .parts
        .iter()
        .any(|placed| matches!(placed.part, Part::Tile(row, ..) if row == open.row));
    let r = if tiles {
        grown(r, RING * 2 - 1)
    } else {
        ShellRect {
            x: r.x + 4,
            w: r.w - 8,
            ..r
        }
    };
    (r.y >= plan.page.y - RING && r.bottom() <= plan.page.bottom() + RING).then_some(r)
}

const fn grown(r: ShellRect, by: i32) -> ShellRect {
    ShellRect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2,
        h: r.h + by * 2,
    }
}

// ---- drawing ------------------------------------------------------------------------

/// What is typed into a field: the text, where the caret stands in it (in
/// characters), and what is composed there and not typed yet.
struct Typed<'a> {
    text: &'a str,
    caret: usize,
    preedit: &'a str,
    mono: bool,
}

fn words(th: &ShellThemeV1, mono: bool, color: Rgb) -> VectorTextStyle {
    let style = th.text(13, color);
    if mono {
        style.face(VectorFace::FiraMono)
    } else {
        style
    }
}

/// The words of a field being typed in `field`: what is composed underlined
/// in `live`, and the caret as a line. A text longer than the field moves
/// left so that the caret stays in view.
fn draw_typed(surface: &mut Surface<'_>, field: ShellRect, typed: &Typed<'_>, live: Rgb) {
    const CARET_W: i32 = 1;
    let th = surface.th;
    let cy = field.y + field.h / 2;
    let style = words(&th, typed.mono, th.ink);
    let composing = words(&th, typed.mono, live);
    let split = typed
        .text
        .char_indices()
        .nth(typed.caret)
        .map_or(typed.text.len(), |(at, _)| at);
    let (before, after) = typed.text.split_at(split);
    let pre_w = paint::measure(typed.preedit, composing);
    let to_caret = paint::measure(before, style) + pre_w;
    let (left, right) = (field.x + 10, field.right() - 10);
    let x = left - (to_caret + CARET_W + 2 - (right - left)).max(0);
    let top = th.text_top(cy, 13);
    surface.inside(
        ShellRect {
            x: left - 1,
            w: right - left + 2,
            ..field
        },
        |surface| {
            let mut at = x + paint::text(surface, x, top, style, before, (right - x).max(0));
            if !typed.preedit.is_empty() {
                let w = paint::text(
                    surface,
                    at,
                    top,
                    composing,
                    typed.preedit,
                    (right - at).max(0),
                );
                let under = ShellRect {
                    x: at,
                    y: cy + 9,
                    w,
                    h: 1,
                };
                paint::fill_rect(surface, under, live);
                at += w;
            }
            let _ = paint::text(surface, at, top, style, after, (right - at).max(0));
            let caret = ShellRect {
                x: at.min(right),
                y: cy - 8,
                w: CARET_W,
                h: 16,
            };
            paint::fill_rect(surface, caret, live);
        },
    );
}

/// The sign of a section in the list.
fn sign(section: ShellSettingsSectionV1, ink: Rgb) -> Icon {
    use ShellSettingsSectionV1 as At;
    match section {
        At::Look => Icon::Look,
        At::Light => Icon::Light(Some(ink)),
        At::Home => Icon::Home,
        At::Clock => Icon::Clock,
        At::Keyboard => Icon::Keys,
        At::Terminal => Icon::Terminal,
        At::Place => Icon::Side(Some(false)),
        At::Panels => Icon::Tiles,
        At::Custom => Icon::Note,
        At::Apps => Icon::App,
        At::Aliases => Icon::Processes,
        At::Ai => Icon::Messages,
        At::Save => Icon::Back,
    }
}

/// How far the page has come since its section was chosen.
fn came(open: &ShellSettingsV1, now_ms: u64) -> f32 {
    if now_ms == 0 || open.came_ms == 0 {
        return 1.0;
    }
    let since = now_ms.saturating_sub(open.came_ms);
    motion::ease_out(motion::progress(since, motion::SHOW_MS))
}

/// The field that finds a setting, and the list under it.
fn draw_list(
    surface: &mut Surface<'_>,
    plan: &Plan,
    open: &ShellSettingsV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let composing = !open.is_editing() && !open.preedit.as_str().is_empty();
    let finding = !open.query.is_empty() || composing;
    let search = plan.search;
    let cy = search.y + search.h / 2;
    widgets::field(surface, search, 9, finding.then_some((live, 190)));
    let ink = if finding { th.ink_soft } else { th.ink_faint };
    widgets::icon(surface, Icon::Search, search.x + 17, cy, ink);
    if finding {
        let typed = Typed {
            text: open.query.as_str(),
            caret: usize::MAX,
            preedit: open.preedit.as_str(),
            mono: false,
        };
        let field = ShellRect {
            x: search.x + 21,
            w: search.w - 21 - if plan.clear.is_empty() { 0 } else { 22 },
            ..search
        };
        draw_typed(surface, field, &typed, live);
    } else {
        let _ = paint::text(
            surface,
            search.x + 32,
            th.text_top(cy, 13),
            th.text(13, th.ink_faint),
            "設定を探す",
            search.w - 40,
        );
    }
    if !plan.clear.is_empty() {
        let clear = ShellHitV1::SettingsButton(ShellSettingsButtonV1::Clear);
        let ink = if snap.ui.touch(clear) == Touch::Rest {
            th.ink_faint
        } else {
            th.ink
        };
        cross(
            surface,
            (plan.clear.x + plan.clear.w / 2) as f32,
            cy as f32,
            3.6,
            ink,
        );
    }
    if !open.query.is_empty() {
        draw_found(surface, plan, open, snap, live);
        return;
    }
    // The wash slides from the section that was shown to the one that is.
    let there = plan.sections[open.section.index()];
    if !there.is_empty() {
        let from = plan.sections[open.before.index()];
        let t = came(open, snap.anim_ms);
        let y = if from.is_empty() {
            there.y
        } else {
            libm::roundf(dots::lerp(from.y as f32, there.y as f32, t)) as i32
        };
        let wash = ShellRect { y, ..there };
        paint::fill_round_rect(surface, wash, 8, th.line, if th.dark() { 24 } else { 18 });
        let band = ShellRect {
            x: wash.x,
            y: wash.y + 8,
            w: 3,
            h: wash.h - 16,
        };
        paint::fill_round_rect(surface, band, 1, live, 255);
    }
    for (at, section) in ShellSettingsSectionV1::ALL.into_iter().enumerate() {
        let r = plan.sections[at];
        if r.is_empty() {
            continue;
        }
        let shown = open.section == section;
        let touch = snap.ui.touch(ShellHitV1::SettingsSection(at as u8));
        if touch != Touch::Rest && !shown {
            paint::fill_round_rect(surface, r, 8, th.line, touch.wash());
        }
        let ink = if shown {
            th.ink
        } else if touch == Touch::Rest {
            th.ink_soft
        } else {
            paint::mix(th.ink_soft, th.ink, 0.6)
        };
        let cy = r.y + r.h / 2;
        widgets::icon(surface, sign(section, ink), r.x + 20, cy, ink);
        let _ = paint::text(
            surface,
            r.x + 38,
            th.text_top(cy, 13),
            th.text(13, ink),
            section.title(),
            r.w - 38 - 16,
        );
        // Something in it was changed since the view opened.
        if section
            .rows()
            .iter()
            .any(|setting| setting.differs(&open.now, &open.kept))
        {
            paint::fill_circle(surface, (r.right() - 11) as f32, cy as f32, 2.5, live, 230);
        }
    }
    if !plan.deep.is_empty() {
        let _ = paint::text(
            surface,
            plan.deep.x + 11,
            th.text_top(plan.deep.bottom() - 11, SHELL_TEXT_NOTE),
            th.text(SHELL_TEXT_NOTE, th.ink_faint),
            "くわしく",
            plan.deep.w - 20,
        );
    }
    if plan.note.is_empty() {
        return;
    }
    // What becomes of a change; at the keyboard, what the keys do.
    let (lines, ink) = if open.keyed {
        (["↑↓ 選ぶ　←→ 変える", "Tab 次へ　Esc 閉じる"], th.ink_faint)
    } else {
        match snap.storage_label {
            _ if !snap.keeps => (
                ["Ctrl+S で保存すると、", "次の起動にも残ります"],
                th.ink_faint,
            ),
            "no disk" => (
                ["保存先がないので、この起動の", "間だけの変更になります"],
                th.ink_faint,
            ),
            "full" | "error" => (
                [
                    "ディスクに保存できていません。",
                    "変更はこの起動の間だけです",
                ],
                th.attention,
            ),
            _ => (["変えたことは、自動で残ります", ""], th.ink_faint),
        }
    };
    for (at, line) in lines.into_iter().enumerate() {
        let _ = paint::text(
            surface,
            plan.note.x + 11,
            th.text_top(plan.note.y + 9 + at as i32 * 17, SHELL_TEXT_NOTE),
            th.text(SHELL_TEXT_NOTE, ink),
            line,
            plan.note.w - 12,
        );
    }
}

/// The settings that what is typed names, or that there is none.
fn draw_found(
    surface: &mut Surface<'_>,
    plan: &Plan,
    open: &ShellSettingsV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let found = open.found();
    for (at, (section, row, setting)) in found.iter().enumerate() {
        let r = plan.found(at);
        if r.is_empty() {
            break;
        }
        let shown = open.section == *section && usize::from(open.row) == *row;
        let touch = snap.ui.touch(ShellHitV1::SettingsFound(at as u8));
        if shown {
            paint::fill_round_rect(surface, r, 8, live, widgets::CHOSEN_WASH);
        } else if touch != Touch::Rest {
            paint::fill_round_rect(surface, r, 8, th.line, touch.wash());
        }
        let cy = r.y + r.h / 2;
        let ink = if shown { th.ink } else { th.ink_soft };
        widgets::icon(surface, sign(*section, ink), r.x + 20, cy, ink);
        for (dy, px, color, line) in [
            (-8, 13, ink, setting.label()),
            (9, SHELL_TEXT_NOTE, th.ink_faint, section.title()),
        ] {
            let _ = paint::text(
                surface,
                r.x + 38,
                th.text_top(cy + dy, px),
                th.text(px, color),
                line,
                r.w - 46,
            );
        }
    }
    if found.is_empty() {
        for (at, (line, ink)) in [
            ("見つかりません", th.ink_soft),
            ("別の言葉で探すか、", th.ink_faint),
            ("Esc で一覧に戻れます", th.ink_faint),
        ]
        .into_iter()
        .enumerate()
        {
            let px = if at == 0 { 13 } else { SHELL_TEXT_NOTE };
            let _ = paint::text(
                surface,
                plan.nav.x + 11,
                th.text_top(plan.list + 14 + at as i32 * 19, px),
                th.text(px, ink),
                line,
                plan.nav.w - 20,
            );
        }
    }
}

/// Two strokes across each other.
fn cross(surface: &mut Surface<'_>, cx: f32, cy: f32, reach: f32, ink: Rgb) {
    for up in [-1.0, 1.0] {
        paint::line(
            surface,
            (cx - reach, cy - reach * up),
            (cx + reach, cy + reach * up),
            1.4,
            ink,
            255,
        );
    }
}

/// What the page is about and, once something was changed, the button that
/// puts all of it back.
fn draw_head(
    surface: &mut Surface<'_>,
    plan: &Plan,
    open: &ShellSettingsV1,
    snap: &ShellSnapshotV1,
) {
    let th = surface.th;
    let head = plan.head;
    let mut room = head.w;
    if !plan.back.is_empty() {
        let what = ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert);
        let touch = snap.ui.touch(what);
        widgets::button(
            surface,
            plan.back,
            BACK,
            ButtonLevel::Normal,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
        let mut count = ShellText::EMPTY;
        let _ = write!(count, "{} 件変えました", open.changed());
        let style = th.text(12, th.ink_faint);
        let w = paint::measure(count.as_str(), style);
        let x = plan.back.x - 12 - w;
        let cy = plan.back.y + plan.back.h / 2;
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            style,
            count.as_str(),
            w + 2,
        );
        room = x - 12 - head.x;
    }
    let _ = paint::text(
        surface,
        head.x,
        th.text_top(head.y + 15, 20),
        th.text(20, th.ink).semibold(),
        open.section.title(),
        room,
    );
    let _ = paint::text(
        surface,
        head.x,
        th.text_top(head.y + 43, 12),
        th.text(12, th.ink_faint),
        open.section.note(),
        head.w,
    );
}

/// The ground of a group.
fn draw_card(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, RADIUS, th.card, 255);
    if th.outlined() {
        widgets::outline(surface, r, RADIUS);
    }
}

/// Everything a part of the page is drawn from.
struct Face<'a> {
    layout: &'a ShellLayoutV1,
    open: &'a ShellSettingsV1,
    snap: &'a ShellSnapshotV1,
    live: Rgb,
}

impl Face<'_> {
    /// How the pointer touches any option of a row.
    fn pick_touch(&self, row: u8) -> Touch {
        let own = |hit: ShellHitV1| matches!(hit, ShellHitV1::SettingsPick(at, _) if at == row);
        if own(self.snap.ui.pressed) {
            Touch::Pressed
        } else if own(self.snap.ui.hover) {
            Touch::Hover
        } else {
            Touch::Rest
        }
    }

    fn stands(&self, row: u8) -> f32 {
        self.open.stands(usize::from(row), self.snap.anim_ms)
    }

    fn draw_part(&self, surface: &mut Surface<'_>, placed: Placed) {
        let th = surface.th;
        let r = placed.r;
        let v = &self.open.now;
        match placed.part {
            Part::Card => {}
            Part::Caption(words) => {
                let _ = paint::text(
                    surface,
                    r.x + 2,
                    th.text_top(r.y + 11, 12),
                    th.text(12, th.ink_soft),
                    words,
                    r.w,
                );
            }
            Part::Row(row, setting) => self.draw_row(surface, r, row, setting),
            Part::Tile(row, setting, option) => {
                self.draw_tile(surface, r, row, setting, usize::from(option));
            }
            Part::Desk => {
                let frame = grown(r, 5);
                paint::fill_round_rect(surface, frame, 13, paint::mix(th.card, th.line, 0.12), 255);
                let around = paint::mix(th.card, th.line, 0.12);
                let scene = stage::Scene::of(self.layout);
                let now = self.time();
                stage::rounded(surface, r, 9, around, |surface| {
                    stage::desk(surface, r, scene, &v.dock, now.as_str(), self.live);
                });
            }
            Part::World(row) => self.draw_world(surface, r, row),
            Part::Keyboard => stage::keys(surface, r, v.keyboard, self.live, None),
            Part::Prompt => stage::prompt(surface, r, &v.prompt, v.cursor, self.live),
            Part::Keys(caps, what, words) => {
                let cy = r.y + r.h / 2;
                let end = keys::draw_caps(surface, r.x + KEYS_X, cy, caps);
                let x = (r.x + i32::from(words)).max(end + 12);
                let _ = paint::text(
                    surface,
                    x,
                    th.text_top(cy, KEYS_PX),
                    th.text(KEYS_PX, th.ink_soft),
                    what,
                    r.right() - 8 - x,
                );
            }
        }
    }

    /// The time at the place that is chosen; empty while it is not known.
    fn time(&self) -> ShellText {
        match self.snap.wall_clock_s {
            0 => ShellText::EMPTY,
            at => format::clock_hm(format::local_seconds(at, self.open.now.utc_offset_min)),
        }
    }

    fn draw_world(&self, surface: &mut Surface<'_>, r: ShellRect, row: u8) {
        let th = surface.th;
        let minutes = self.open.now.utc_offset_min;
        let gone = self.open.gone(self.snap.anim_ms);
        let from = f32::from(self.open.from[usize::from(row)]) / 64.0 * 60.0;
        let picture = world::World {
            wall_s: self.snap.wall_clock_s,
            minutes,
            before: if gone >= 1.0 {
                minutes
            } else {
                libm::roundf(from) as i16
            },
            gone,
            under: match self.snap.ui.hover {
                ShellHitV1::SettingsPick(at, place) if at == row => Some(usize::from(place)),
                _ => None,
            },
            live: self.live,
            city: None,
        };
        world::draw(surface, r, &picture);
        // The time there, on the empty sea at the lower left.
        let now = self.time();
        if now.as_str().is_empty() {
            return;
        }
        let pitch = (r.w as f32 / 128.0).clamp(3.0, 5.4);
        let high = dots::digits_height(pitch);
        let y = r.bottom() - 24 - high;
        dots::digits(
            surface,
            (r.x + 4, y),
            pitch,
            (now.as_str(), 5),
            None,
            th.ink,
            1.0,
        );
        let local = format::local_seconds(self.snap.wall_clock_s, minutes);
        let _ = paint::text(
            surface,
            r.x + 4,
            th.text_top(r.bottom() - 8, 12),
            th.text(12, th.ink_soft),
            home::date_line(local).as_str(),
            r.w / 3,
        );
    }

    fn draw_tile(
        &self,
        surface: &mut Surface<'_>,
        r: ShellRect,
        row: u8,
        setting: ShellSettingV1,
        option: usize,
    ) {
        let th = surface.th;
        let v = &self.open.now;
        let picture = ShellRect {
            h: r.h - TILE_NAME_H,
            ..r
        };
        let scene = stage::Scene::of(self.layout);
        let own = option >= setting.options();
        stage::rounded(surface, picture, 10, th.tile, |surface| match setting {
            ShellSettingV1::Theme => {
                let preset = super::ShellThemePresetV1::ALL[option];
                stage::look(surface, picture, preset, scene, self.layout.accent);
            }
            ShellSettingV1::Light => {
                let light = if own {
                    OWN_LIGHT
                } else {
                    ShellLightV1::ALL[option]
                };
                let (scene, live) = scene.lit(light, self.layout);
                stage::sky(surface, picture, scene, live);
            }
            _ => stage::mark(surface, picture, super::ShellMarkV1::ALL[option]),
        });
        if th.outlined() {
            widgets::outline(surface, picture, 10);
        }
        let chosen = setting.option(v).unwrap_or(setting.options()) == option;
        let touch = self
            .snap
            .ui
            .touch(ShellHitV1::SettingsPick(row, option as u8));
        if touch != Touch::Rest && !chosen {
            let alpha = if touch == Touch::Hover { 70 } else { 130 };
            paint::stroke_round_rect(surface, grown(picture, 3), 13, th.line, alpha);
        }
        let name = if own {
            OWN_LIGHT.said()
        } else {
            setting.option_label(option)
        };
        let ink = if chosen {
            th.ink
        } else if touch == Touch::Rest {
            th.ink_soft
        } else {
            paint::mix(th.ink_soft, th.ink, 0.6)
        };
        let style = th.text(12, ink);
        let w = paint::measure(name, style).min(r.w);
        let _ = paint::text(
            surface,
            r.x + (r.w - w) / 2,
            th.text_top(r.bottom() - 10, 12),
            style,
            name,
            r.w,
        );
    }

    /// The ring around the chosen one of a row's tiles: it glides from tile
    /// to tile.
    fn draw_ring(&self, surface: &mut Surface<'_>, plan: &Plan, row: u8) {
        let tile = |at: usize| {
            plan.parts.iter().find_map(|placed| match placed.part {
                Part::Tile(own, _, option) if own == row && usize::from(option) == at => {
                    Some(placed.r)
                }
                _ => None,
            })
        };
        let at = self.stands(row).max(0.0);
        let low = libm::floorf(at);
        let (Some(from), Some(to)) = (
            tile(low as usize),
            tile(low as usize + 1).or(tile(low as usize)),
        ) else {
            return;
        };
        let t = at - low;
        let between = |a: i32, b: i32| libm::roundf(dots::lerp(a as f32, b as f32, t)) as i32;
        let r = ShellRect {
            x: between(from.x, to.x),
            y: between(from.y, to.y),
            w: from.w,
            h: from.h - TILE_NAME_H,
        };
        paint::stroke_round_band(surface, grown(r, 4), 14, 2, self.live, 255);
    }

    fn draw_row(&self, surface: &mut Surface<'_>, r: ShellRect, row: u8, setting: ShellSettingV1) {
        let th = surface.th;
        let (open, v) = (self.open, &self.open.now);
        let focused = open.row == row;
        let kind = setting.kind();
        let control = control(&th, r, setting, v);
        // A row that acts as a whole answers to the pointer as one.
        let touch = self.snap.ui.touch(ShellHitV1::SettingsRow(row));
        let whole = !matches!(
            kind,
            ShellSettingKindV1::Choice | ShellSettingKindV1::Action
        );
        if whole && touch != Touch::Rest {
            let wash = ShellRect {
                x: r.x + 4,
                w: r.w - 8,
                ..r
            };
            paint::fill_round_rect(surface, wash, 9, th.line, touch.wash() * 2 / 3);
        }
        // Under each other on a narrow page: the names stand over the control.
        let own = if r.w < NARROW && is_wide(setting) {
            r.h - 36
        } else {
            r.h
        };
        let cy = r.y + own / 2;
        let left = match control {
            Control::Switch(face)
            | Control::Segments(face)
            | Control::Field(face)
            | Control::Button(face) => face.x,
            Control::Slider { track, .. } => track.x - if has_ends(setting) { 24 } else { 0 },
            Control::Stepper { back, .. } => back.x,
        };
        let room = if own == r.h {
            left - 14 - (r.x + 16)
        } else {
            r.w - 32
        };
        let note = if kind == ShellSettingKindV1::Entry {
            ""
        } else {
            setting.note()
        };
        let name_y = if note.is_empty() { cy } else { cy - 9 };
        let (label, ink) = if setting.is_free(v) {
            ("足す", th.ink_soft)
        } else {
            (setting.label(), th.ink)
        };
        let end = r.x
            + 16
            + paint::text(
                surface,
                r.x + 16,
                th.text_top(name_y, 13),
                th.text(13, ink),
                label,
                room,
            );
        // It was changed since the view opened.
        if setting.differs(&open.now, &open.kept) {
            paint::fill_circle(
                surface,
                (end + 9) as f32,
                name_y as f32,
                2.4,
                self.live,
                230,
            );
        }
        if !note.is_empty() {
            let _ = paint::text(
                surface,
                r.x + 16,
                th.text_top(cy + 10, SHELL_TEXT_NOTE),
                th.text(SHELL_TEXT_NOTE, th.ink_faint),
                note,
                room,
            );
        }
        match control {
            Control::Switch(track) => {
                let knob = Knob {
                    at: self.stands(row),
                    lit: if touch == Touch::Rest { 0.0 } else { 1.0 },
                    held: if touch == Touch::Pressed { 1.0 } else { 0.0 },
                    wrong: 0.0,
                    dim: false,
                };
                switch::draw_switch(surface, track, knob, self.live, th.card);
            }
            Control::Segments(face) => {
                let labels = labels(setting);
                let lit = (0..labels.len()).find_map(|at| {
                    match self.snap.ui.touch(ShellHitV1::SettingsPick(row, at as u8)) {
                        Touch::Rest => None,
                        touch => Some((at, 1.0, touch == Touch::Pressed)),
                    }
                });
                segments::draw_segments(
                    surface,
                    face,
                    &Segments {
                        labels: &labels,
                        at: self.stands(row),
                        chosen: setting.option(v).unwrap_or(usize::MAX),
                        lit,
                        dim: false,
                    },
                );
            }
            Control::Slider { track, value } => {
                self.draw_slider(surface, track, value, row, setting);
            }
            Control::Stepper { back, on, value } => {
                self.draw_stepper(surface, [back, on, value], row, setting);
            }
            Control::Field(field) => self.draw_field(surface, field, setting, focused),
            Control::Button(face) => {
                let touch = self.snap.ui.touch(ShellHitV1::SettingsPick(row, 0));
                // One that would do nothing now steps back.
                let idle = setting == ShellSettingV1::Revert && open.changed() == 0
                    || setting == ShellSettingV1::DockWhole
                        && v.dock.order.is_empty()
                        && v.dock.off.is_empty();
                if idle {
                    paint::fill_round_rect(surface, face, 7, th.line, 8);
                    let style = th.text(12, th.ink_faint);
                    let w = paint::measure(setting.verb(), style);
                    let _ = paint::text(
                        surface,
                        face.x + (face.w - w) / 2,
                        th.text_top(face.y + face.h / 2, 12),
                        style,
                        setting.verb(),
                        face.w,
                    );
                } else {
                    widgets::button(
                        surface,
                        face,
                        setting.verb(),
                        ButtonLevel::Normal,
                        widgets::touch_amount(touch, None, false),
                        touch == Touch::Pressed,
                    );
                }
            }
        }
    }

    fn draw_slider(
        &self,
        surface: &mut Surface<'_>,
        track: ShellRect,
        value: ShellRect,
        row: u8,
        setting: ShellSettingV1,
    ) {
        let th = surface.th;
        let count = setting.options();
        let cy = track.y + track.h / 2;
        // One that is taken only when it is let go shows what it would be.
        let held = match (self.snap.ui.pressed, self.snap.ui.hover) {
            (ShellHitV1::SettingsPick(from, _), ShellHitV1::SettingsPick(over, at))
                if from == row && over == row && !follows(setting) =>
            {
                Some(usize::from(at))
            }
            _ => None,
        };
        let x = stop_x(track, count, held.map_or(self.stands(row), |at| at as f32));
        let line = ShellRect {
            x: track.x + 4,
            y: cy - 2,
            w: track.w - 8,
            h: 4,
        };
        paint::fill_round_rect(surface, line, 2, th.line, if th.dark() { 34 } else { 40 });
        let full = ShellRect {
            w: (x as i32 - line.x).max(0),
            ..line
        };
        paint::fill_round_rect(surface, full, 2, self.live, 255);
        // Where it can stop, as long as the stops can be told apart.
        if count <= 12 {
            for stop in 0..count {
                let at = stop_x(track, count, stop as f32);
                if at > x + 9.0 {
                    paint::fill_circle(surface, at, cy as f32, 1.4, th.ink_faint, 230);
                }
            }
        }
        let y = cy as f32;
        let touch = self.pick_touch(row);
        if touch != Touch::Rest {
            let alpha = if touch == Touch::Pressed { 82 } else { 46 };
            paint::fill_circle(surface, x, y, 13.0, self.live, alpha);
        }
        paint::fill_circle(surface, x, y + 1.0, 8.8, [0; 3], 60);
        if th.dark() {
            paint::fill_circle(surface, x, y, 8.0, th.ink, 255);
        } else {
            paint::fill_circle(surface, x, y, 8.0, self.live, 255);
            paint::fill_circle(surface, x, y, 6.4, th.card, 255);
        }
        // How it looks at either end.
        let (small, large) = (track.x - 12, track.right() + 13);
        match setting {
            ShellSettingV1::TextSize => {
                for (x, px) in [(small, 10), (large, 16)] {
                    let style = th.text(px, th.ink_faint);
                    let w = paint::measure("あ", style);
                    let _ =
                        paint::text(surface, x - w / 2, th.text_top(cy, px), style, "あ", w + 2);
                }
            }
            ShellSettingV1::DockSize => {
                for (x, side) in [(small, 7), (large, 13)] {
                    let sign = ShellRect {
                        x: x - side / 2,
                        y: cy - side / 2,
                        w: side,
                        h: side,
                    };
                    paint::fill_round_rect(surface, sign, side / 4 + 1, th.ink_faint, 255);
                }
            }
            _ => {}
        }
        let _ = paint::text_right(
            surface,
            value.right(),
            th.text_top(cy, 13),
            th.text(13, th.ink_soft),
            held.and_then(|at| setting.stop(at))
                .unwrap_or_else(|| setting.value(&self.open.now))
                .as_str(),
            value.w,
        );
    }

    fn draw_stepper(
        &self,
        surface: &mut Surface<'_>,
        [back, on, value]: [ShellRect; 3],
        row: u8,
        setting: ShellSettingV1,
    ) {
        let th = surface.th;
        for (r, forward) in [(back, false), (on, true)] {
            let touch = self.snap.ui.touch(ShellHitV1::SettingsStep(row, forward));
            paint::fill_round_rect(surface, r, 8, th.line, 16 + touch.wash());
            if th.outlined() {
                widgets::outline(surface, r, 8);
            }
            let ink = if touch == Touch::Rest {
                th.ink_soft
            } else {
                th.ink
            };
            let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
            let side = if forward { 1.0 } else { -1.0 };
            for end in [-4.0, 4.0] {
                paint::line(
                    surface,
                    (cx - 1.8 * side, cy + end),
                    (cx + 2.2 * side, cy),
                    1.5,
                    ink,
                    255,
                );
            }
        }
        let v = &self.open.now;
        let cy = value.y + value.h / 2;
        let mut centered = |cy: i32, px: u16, color: Rgb, line: &str| {
            let style = th.text(px, color);
            let w = paint::measure(line, style).min(value.w - 12);
            let _ = paint::text(
                surface,
                value.x + (value.w - w) / 2,
                th.text_top(cy, px),
                style,
                line,
                value.w - 12,
            );
        };
        let name = setting.value(v);
        if setting == ShellSettingV1::Clock && world::of(v.utc_offset_min).is_some() {
            let mut apart = ShellText::EMPTY;
            let _ = write!(apart, "UTC{}", format::offset(v.utc_offset_min).as_str());
            centered(cy - 8, 13, th.ink, name.as_str());
            centered(cy + 9, SHELL_TEXT_NOTE, th.ink_faint, apart.as_str());
        } else {
            centered(cy, 13, th.ink, name.as_str());
        }
    }

    fn draw_field(
        &self,
        surface: &mut Surface<'_>,
        field: ShellRect,
        setting: ShellSettingV1,
        focused: bool,
    ) {
        let th = surface.th;
        let (open, v) = (self.open, &self.open.now);
        let refused = open.refused.filter(|_| focused);
        // Why an entry was not taken stands under it.
        let field = if refused.is_some() {
            ShellRect {
                y: field.y - 8,
                ..field
            }
        } else {
            field
        };
        let draft = open.draft.filter(|_| focused);
        let typing = focused && (open.editing.is_some() || draft.is_some());
        let ring = if refused.is_some() {
            Some((th.attention, 200))
        } else {
            typing.then_some((self.live, 200))
        };
        widgets::field(surface, field, 8, ring);
        let cy = field.y + field.h / 2;
        if typing {
            let typed = Typed {
                text: draft
                    .as_ref()
                    .map_or(v.prompt.name.as_str(), |draft| draft.as_str()),
                caret: open.caret(),
                preedit: open.preedit.as_str(),
                mono: true,
            };
            draw_typed(surface, field, &typed, self.live);
        } else {
            let value = setting.value(v);
            let empty = match setting.kind() {
                ShellSettingKindV1::Text => v.prompt.name.as_str().is_empty(),
                _ => setting.entry(v).is_none(),
            };
            let (line, ink) = match (empty, setting.kind()) {
                (true, ShellSettingKindV1::Text) => ("（なし）", th.ink_faint),
                (true, _) => (value.as_str(), th.ink_faint),
                _ => (value.as_str(), th.ink),
            };
            let _ = paint::text(
                surface,
                field.x + 10,
                th.text_top(cy, 13),
                words(&th, !empty, ink),
                line,
                field.w - 20,
            );
        }
        if let Some(why) = refused {
            let _ = paint::text(
                surface,
                field.x + 2,
                th.text_top(field.bottom() + 9, SHELL_TEXT_NOTE),
                th.text(SHELL_TEXT_NOTE, th.attention),
                why,
                field.w,
            );
        }
    }
}

/// The page fades out where more of it lies above or below.
fn draw_ends(surface: &mut Surface<'_>, plan: &Plan) {
    const STEPS: i32 = 9;
    const STEP: i32 = 2;
    let th = surface.th;
    let page = plan.page;
    for (more, top) in [(plan.scroll > 0, true), (plan.scroll < plan.most, false)] {
        if !more {
            continue;
        }
        for at in 0..STEPS {
            let y = if top {
                page.y + at * STEP
            } else {
                page.bottom() - (at + 1) * STEP
            };
            let line = ShellRect { y, h: STEP, ..page };
            let left = (STEPS - at) as f32 / STEPS as f32;
            paint::blend_rect(surface, line, th.tile, (left * left * 235.0) as u8);
        }
    }
}

/// Draws the settings view in the work area.
pub(in super::super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let Some(open) = snap.ui.settings else {
        return;
    };
    let th = surface.th;
    let plan = plan(layout, &open);
    draw_list(surface, &plan, &open, snap, live);
    draw_head(surface, &plan, &open, snap);
    let face = Face {
        layout,
        open: &open,
        snap,
        live,
    };
    let t = came(&open, snap.anim_ms);
    surface.inside(plan.page, |surface| {
        let seen = |r: ShellRect| r.intersects(grown(plan.page, RING));
        for placed in plan.parts.iter().filter(|placed| seen(placed.r)) {
            if placed.part == Part::Card {
                draw_card(surface, placed.r);
            }
        }
        // The wash of the row the keyboard is on, under the rows: it slides
        // over those between.
        if let Some(r) = chosen_rect(layout, &open) {
            let touch = snap.ui.touch(ShellHitV1::SettingsRow(open.row));
            widgets::chosen_row(surface, pointer::chosen_drawn(&snap.ui, r), live, touch);
        }
        let mut tiled = None;
        for placed in plan.parts.iter().filter(|placed| seen(placed.r)) {
            face.draw_part(surface, *placed);
            if let Part::Tile(row, ..) = placed.part {
                tiled = Some(row);
            } else if let Some(row) = tiled.take() {
                face.draw_ring(surface, &plan, row);
            }
        }
        if let Some(row) = tiled {
            face.draw_ring(surface, &plan, row);
        }
        draw_ends(surface, &plan);
        // A page that was just chosen comes out of the sheet.
        if t < 1.0 {
            paint::blend_rect(surface, plan.page, th.tile, ((1.0 - t) * 255.0) as u8);
        }
    });
    if plan.most > 0 {
        let page = plan.page;
        let all = page.h + plan.most;
        let long = (page.h * page.h / all).clamp(28, page.h);
        let bar = ShellRect {
            x: layout.main.right() - 9,
            y: page.y + (page.h - 12 - long) * plan.scroll / plan.most,
            w: 3,
            h: long,
        };
        paint::fill_round_rect(surface, bar, 1, th.line, if th.dark() { 46 } else { 60 });
    }
}
