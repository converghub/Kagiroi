//! dropdown-menu（開く一覧）: a button that opens the list of what can be
//! done with a thing — here an installed package. The list comes out of
//! the button on the spring and its chevron turns over; the row the keys
//! stand on is washed in the accent and slides to the next one that can be
//! chosen, past a row that cannot. A choice slides the wash onto it, the
//! list goes back into the button, and a line says what came of it; the
//! words it changed (the version, the generation) make way for the new
//! ones. Esc, or a press beside it, sends it back from wherever it is.
//!
//! This file also holds the menu the overlay group's lists share: its rows
//! (as the shell's menu draws them, `menu.rs`), the wash that slides from
//! where it was drawn, the next row the keys go to, and the chevron.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging,
};

// ---- the menu the lists share ------------------------------------------------------

/// One row of a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Item<'a> {
    pub label: &'a str,
    /// The key that does the same, at the row's right end.
    pub key: Option<&'a str>,
    /// False for a row that has nothing to act on now: shown, so that the
    /// menu keeps its shape, and passed over by the keys.
    pub enabled: bool,
    /// It takes something away: its words are in the color that asks for
    /// care.
    pub danger: bool,
    /// A line above it parts it from the rows before.
    pub parted: bool,
}

impl<'a> Item<'a> {
    pub(in super::super) const fn new(label: &'a str) -> Self {
        Self {
            label,
            key: None,
            enabled: true,
            danger: false,
            parted: false,
        }
    }
}

/// A row's height, the room above the first and below the last, from a
/// row's ends to its words, and the room a line between rows takes: as the
/// shell's menu (`menu.rs`).
const ROW_H: i32 = 28;
const PAD: i32 = 6;
const INSET: i32 = 12;
const LINE_H: i32 = 9;
const MIN_W: i32 = 168;
const KEY_GAP: i32 = 16;

/// How large a menu of `items` is.
pub(in super::super) fn menu_size(th: &ShellThemeV1, items: &[Item<'_>]) -> (i32, i32) {
    let style = th.text(13, [0; 3]);
    let widest = items
        .iter()
        .map(|item| {
            paint::measure(item.label, style)
                + item.key.map_or(0, |k| {
                    scaled(th, KEY_GAP) + widgets::key_cap_width_in(th, k)
                })
        })
        .max()
        .unwrap_or(0);
    let lines = items.iter().filter(|item| item.parted).count() as i32;
    (
        (widest + scaled(th, PAD + INSET) * 2).max(scaled(th, MIN_W)),
        items.len() as i32 * scaled(th, ROW_H) + lines * scaled(th, LINE_H) + scaled(th, PAD) * 2,
    )
}

/// Where row `at` of a menu of `items` is in `sheet`.
pub(in super::super) fn row_rect(
    th: &ShellThemeV1,
    sheet: ShellRect,
    items: &[Item<'_>],
    at: usize,
) -> ShellRect {
    let lines = items[..=at.min(items.len().saturating_sub(1))]
        .iter()
        .filter(|item| item.parted)
        .count() as i32;
    let pad = scaled(th, PAD);
    ShellRect {
        x: sheet.x + pad,
        y: sheet.y + pad + at as i32 * scaled(th, ROW_H) + lines * scaled(th, LINE_H),
        w: sheet.w - pad * 2,
        h: scaled(th, ROW_H),
    }
}

/// Where the wash stands when it is `at` rows down (between two rows on
/// its way).
pub(in super::super) fn wash_rect(
    th: &ShellThemeV1,
    sheet: ShellRect,
    items: &[Item<'_>],
    at: f32,
) -> ShellRect {
    let last = items.len().saturating_sub(1);
    let lo = (libm::floorf(at).max(0.0) as usize).min(last);
    let hi = (lo + 1).min(last);
    let t = (at - lo as f32).clamp(0.0, 1.0);
    let (a, b) = (
        row_rect(th, sheet, items, lo),
        row_rect(th, sheet, items, hi),
    );
    ShellRect {
        y: a.y + libm::roundf((b.y - a.y) as f32 * t) as i32,
        ..a
    }
}

/// The next row the keys go to from `from`, `by` rows on (up when
/// negative), past rows that cannot be chosen, round at the ends; from
/// none, the first (or the last, going up).
pub(in super::super) fn moved(items: &[Item<'_>], from: Option<usize>, by: i32) -> Option<usize> {
    let count = items.len() as i32;
    if count == 0 {
        return None;
    }
    let mut at = match from {
        Some(at) => at as i32,
        None if by > 0 => -1,
        None => count,
    };
    for _ in 0..count {
        at = (at + by.signum()).rem_euclid(count);
        if items[at as usize].enabled {
            return Some(at as usize);
        }
    }
    None
}

/// The rows that can be chosen, in order: what the pointer presses.
pub(in super::super) fn enabled_rows<'a>(
    items: &'a [Item<'a>],
) -> impl Iterator<Item = usize> + 'a {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.enabled)
        .map(|(at, _)| at)
}

/// A wash that slides from where it was drawn: from `from` rows down to
/// row `to`, `since_ms` after it set off, over `TOUCH_MS` eased out (the
/// shell's chosen row, `widgets::chosen_slide`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Slide {
    pub from: Option<f32>,
    pub to: Option<usize>,
    pub since_ms: u64,
}

impl Slide {
    /// Where it stands, in rows; `None` for no wash.
    pub(in super::super) fn at(&self) -> Option<f32> {
        let to = self.to? as f32;
        let Some(from) = self.from else {
            return Some(to);
        };
        if self.since_ms == REST {
            return Some(to);
        }
        let t = ease_out(super::super::motion::progress(self.since_ms, TOUCH_MS));
        Some(from + (to - from) * t)
    }

    pub(in super::super) fn moving(&self) -> bool {
        self.from.is_some() && self.since_ms != REST && self.since_ms < TOUCH_MS
    }

    /// The place it is drawn at, kept in a sample's `was`: in sixty-fourths
    /// of a row, plus one (0: it did not slide).
    pub(in super::super) fn packed(at: Option<f32>) -> u16 {
        at.map_or(0, |at| {
            (libm::roundf(at.max(0.0) * 64.0) as u16).saturating_add(1)
        })
    }

    pub(in super::super) fn unpacked(was: u16) -> Option<f32> {
        (was != 0).then(|| f32::from(was - 1) / 64.0)
    }
}

/// Draws a menu of `items` in `sheet`: the wash where `wash` (rows down)
/// stands, then every row's words, its key and, between parts, a line.
/// `touch` says how the pointer touches row `at`.
pub(in super::super) fn draw_menu(
    surface: &mut Surface<'_>,
    sheet: ShellRect,
    items: &[Item<'_>],
    wash: Option<f32>,
    accent: Rgb,
    touch: impl Fn(usize) -> Touch,
) {
    let th = surface.th;
    let lit = wash.map(|at| libm::roundf(at) as usize);
    if let Some(at) = wash {
        let r = wash_rect(&th, sheet, items, at);
        widgets::chosen_row(surface, r, accent, Touch::Rest);
    }
    for (at, item) in items.iter().enumerate() {
        let r = row_rect(&th, sheet, items, at);
        if item.parted {
            let y = r.y - scaled(&th, LINE_H) / 2 - 1;
            paint::blend_rect(
                surface,
                ShellRect {
                    x: r.x + scaled(&th, 6),
                    y,
                    w: r.w - scaled(&th, 12),
                    h: 1,
                },
                th.line,
                th.line_alpha.max(28),
            );
        }
        let key_w = item.key.map_or(0, |k| {
            scaled(&th, KEY_GAP) + widgets::key_cap_width_in(&th, k)
        });
        let cy = r.y + r.h / 2;
        if item.enabled {
            let row_touch = touch(at);
            let chosen = lit == Some(at);
            if !chosen && row_touch != Touch::Rest {
                paint::fill_round_rect(surface, r, 7, th.line, row_touch.wash());
            }
            let ink = match (item.danger, chosen || row_touch != Touch::Rest) {
                (true, _) => th.attention,
                (false, true) => th.ink,
                (false, false) => th.ink_soft,
            };
            let _ = paint::text(
                surface,
                r.x + scaled(&th, INSET),
                th.text_top(cy, 13),
                th.text(13, ink),
                item.label,
                r.w - scaled(&th, INSET) * 2 - key_w,
            );
        } else {
            let _ = paint::text(
                surface,
                r.x + scaled(&th, INSET),
                th.text_top(cy, 13),
                th.text(13, th.ink_dim),
                item.label,
                r.w - scaled(&th, INSET) * 2 - key_w,
            );
        }
        if let Some(key) = item.key {
            let _ = widgets::key_cap(surface, r.right() - scaled(&th, INSET), cy, key);
        }
    }
}

/// The chevron of a button that opens a list, centered on (`cx`, `cy`):
/// pointing down while the list is shut and up once it is open, `t` of the
/// way over.
pub(in super::super) fn chevron(surface: &mut Surface<'_>, cx: f32, cy: f32, t: f32, color: Rgb) {
    let th = surface.th;
    let half = scaled(&th, 4) as f32;
    let t = super::popover::settled(t);
    let rise = half / 2.0 * (1.0 - 2.0 * t);
    let thick = (th.font_scale as f32 / 100.0 * 1.4).max(1.0);
    paint::line(
        surface,
        (cx - half, cy - rise),
        (cx, cy + rise),
        thick,
        color,
        255,
    );
    paint::line(
        surface,
        (cx, cy + rise),
        (cx + half, cy - rise),
        thick,
        color,
        255,
    );
}

/// A button that opens a list: its words and the chevron after them, lit
/// as `lit`, pressed as `pressed`; the list `t` open.
pub(in super::super) fn opener(
    surface: &mut Surface<'_>,
    r: ShellRect,
    label: &str,
    lit: f32,
    pressed: bool,
    enabled: bool,
    t: f32,
) {
    let th = surface.th;
    let chevron_w = scaled(&th, 14);
    let inner = ShellRect {
        w: r.w - chevron_w,
        ..r
    };
    popover::small_button(surface, r, "", ButtonLevel::Normal, lit, pressed, enabled);
    let ink = if !enabled {
        th.ink_dim
    } else {
        paint::mix(th.ink_soft, th.ink, lit.max(super::popover::settled(t)))
    };
    let style = th.text(widgets::BUTTON_TEXT_PX, ink);
    let w = paint::measure(label, style);
    let x = inner.x + (inner.w - w) / 2 + scaled(&th, 3);
    let cy = r.y + r.h / 2 + i32::from(pressed);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, widgets::BUTTON_TEXT_PX),
        style,
        label,
        w + 1,
    );
    chevron(
        surface,
        (r.right() - chevron_w + scaled(&th, 1)) as f32,
        cy as f32,
        t,
        ink,
    );
}

/// How wide a button that opens a list and says `label` is.
pub(in super::super) fn opener_width(th: &ShellThemeV1, label: &str) -> i32 {
    widgets::button_width(th, label) + scaled(th, 14)
}

// ---- the sample: what can be done with a package --------------------------------

/// The rows of the sample's menu. The third says the way back to the
/// version the package came from once it went back.
fn items(back: bool) -> [Item<'static>; 4] {
    [
        Item::new("説明書きを開く"),
        Item {
            enabled: false,
            ..Item::new("照合する（済み）")
        },
        Item::new(if back {
            "14.1.1 に戻す"
        } else {
            "前の版に戻す"
        }),
        Item {
            danger: true,
            parted: true,
            ..Item::new("外す")
        },
    ]
}

/// What a choice of row `at` comes to: the line's words, and whether it
/// went well.
fn outcome(
    at: usize,
    back: bool,
    generation: u16,
) -> (super::super::super::format::ShellText, bool) {
    use super::super::super::format::{plain, text};
    match at {
        0 => (plain("ripgrep の説明書きを開きました"), true),
        2 => (
            text(format_args!(
                "{} にしました。世代 {generation} です",
                if back { "14.1.0" } else { "14.1.1" }
            )),
            true,
        ),
        _ => (plain("外せません。claude-code が使っています"), false),
    }
}

const KEYS: [&str; 4] = ["↑", "↓", "Enter", "Esc"];

/// The sample's own value: the row the keys stand on, the row last chosen,
/// whether the package went back, and how many changes made generations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    active: Option<usize>,
    chosen: Option<usize>,
    back: bool,
    changes: u16,
}

impl Value {
    fn of(v: u16) -> Self {
        let nib = |n: u16| if n == 15 { None } else { Some(n as usize) };
        if v == 0 {
            return Self {
                active: None,
                chosen: None,
                back: false,
                changes: 0,
            };
        }
        Self {
            active: nib(v & 0xF),
            chosen: nib((v >> 4) & 0xF),
            back: (v >> 8) & 1 == 1,
            changes: (v >> 9) & 0x1F,
        }
    }

    fn packed(self) -> u16 {
        let nib = |n: Option<usize>| match n {
            Some(n) => n as u16,
            None => 15,
        };
        0x8000
            | nib(self.active)
            | (nib(self.chosen) << 4)
            | ((self.back as u16) << 8)
            | ((self.changes & 0x1F) << 9)
    }

    const fn generation(self) -> u16 {
        43 + self.changes
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 226))
}

/// The package's card at the top of the sample.
fn card(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: scaled(th, 52),
        ..r
    }
}

fn button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let c = card(th, r);
    let w = opener_width(th, "操作");
    let h = scaled(th, 26);
    ShellRect {
        x: c.right() - scaled(th, 12) - w,
        y: c.y + (c.h - h) / 2,
        w,
        h,
    }
}

fn menu_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let size = menu_size(th, &items(false));
    let wider = menu_size(th, &items(true));
    place(
        button(th, r),
        (size.0.max(wider.0), size.1),
        r,
        Side::Below,
        Align::End,
        scaled(th, 6),
    )
    .0
}

fn key_line(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.bottom() - scaled(th, 11)
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    key_rects(th, r.x + scaled(th, 2), key_line(th, r), r.right(), KEYS)
}

/// What the sample shows in `look`.
struct Shown {
    value: Value,
    /// How far the menu is open; whether it is open or opening.
    open: f32,
    opened: bool,
    /// The wash.
    slide: Slide,
    /// The line: what came of the last choice, the words before, and how
    /// long ago it changed.
    result: Option<usize>,
    result_since: u64,
    /// The words of the card before the last change, while they make way.
    was_back: bool,
    disabled: bool,
    touch: (f32, bool),
}

fn shown(look: &PartLook) -> Shown {
    let none = Value::of(0);
    if look.trying {
        let value = Value::of(look.value);
        let chosen_now = matches!(
            look.state,
            ShellPartStateV1::Done | ShellPartStateV1::Failed
        );
        let result_since = if chosen_now && look.clock_ms != 0 {
            look.since_ms
        } else {
            REST
        };
        let was_back = if chosen_now && value.chosen == Some(2) {
            !value.back
        } else {
            value.back
        };
        return Shown {
            value,
            open: open_at(look.spring, look.clock_ms),
            opened: look.spring.to > 0.0,
            slide: Slide {
                from: Slide::unpacked(look.was),
                to: value.active,
                since_ms: if look.clock_ms == 0 {
                    REST
                } else {
                    look.value_since_ms
                },
            },
            result: value.chosen,
            result_since,
            was_back,
            disabled: false,
            touch: (0.0, false),
        };
    }
    let since = if look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    let base = Shown {
        value: none,
        open: 0.0,
        opened: false,
        slide: Slide {
            from: None,
            to: None,
            since_ms: REST,
        },
        result: None,
        result_since: REST,
        was_back: false,
        disabled: false,
        touch: (0.0, false),
    };
    // A choice: the wash goes from the first row to the chosen one, then
    // the menu shuts and the line comes.
    let chose = |row: usize| {
        let slid = since.saturating_sub(CHOICE_MS);
        // What the choice changes shows once the menu has gone.
        let landed = since == REST || since >= CHOICE_MS + TOUCH_MS;
        Shown {
            value: Value {
                active: Some(row),
                chosen: Some(row),
                back: row == 2 && landed,
                changes: u16::from(row == 2 && landed),
            },
            open: swing(look, false, CHOICE_MS + TOUCH_MS),
            slide: Slide {
                from: Some(0.0),
                to: Some(row),
                since_ms: if since < CHOICE_MS { 0 } else { slid },
            },
            result: (since >= CHOICE_MS + TOUCH_MS || since == REST).then_some(row),
            result_since: if since == REST {
                REST
            } else {
                since.saturating_sub(CHOICE_MS + TOUCH_MS)
            },
            was_back: false,
            ..base
        }
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            touch: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            touch: (1.0, true),
            ..base
        },
        // It opens on the first row; a moment later the keys go down,
        // past the row that cannot be chosen.
        ShellPartStateV1::Running => {
            let moved_at = since != REST && since >= STEP_MS;
            Shown {
                open: swing(look, true, 0),
                opened: true,
                slide: Slide {
                    from: Some(0.0),
                    to: Some(if since == REST || moved_at { 2 } else { 0 }),
                    since_ms: if since == REST {
                        REST
                    } else {
                        since.saturating_sub(STEP_MS)
                    },
                },
                ..base
            }
        }
        ShellPartStateV1::Done => chose(2),
        ShellPartStateV1::Failed => chose(3),
        ShellPartStateV1::Disabled => Shown {
            disabled: true,
            ..base
        },
        _ => base,
    }
}

/// In a state's cell: how long the menu waits before the wash moves to the
/// chosen row, and before the keys step down in the open one.
const CHOICE_MS: u64 = 260;
const STEP_MS: u64 = 640;

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let c = card(&th, r);
    widgets::card(surface, c);
    let pad = scaled(&th, 12);
    let _ = paint::text(
        surface,
        c.x + pad,
        th.text_top(c.y + scaled(&th, 18), 13),
        th.text(13, if s.disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "ripgrep",
        c.w / 2,
    );
    // The version and the generation, which make way when they change.
    let words = |back: bool, generation: u16| {
        super::super::super::format::text(format_args!(
            "{} ・ 世代 {generation}",
            if back { "14.1.0" } else { "14.1.1" }
        ))
    };
    let now = words(s.value.back, s.value.generation());
    let before = words(s.was_back, s.value.generation().saturating_sub(1));
    let sub_y = th.text_top(c.y + scaled(&th, 36), 11);
    let b = button(&th, r);
    let sub_clip = ShellRect {
        x: c.x + pad,
        y: sub_y - 2,
        w: b.x - c.x - pad * 2,
        h: kit::line_h(th.text(11, th.ink)) + 4,
    };
    let changed = s.result == Some(2) && s.result_since != REST;
    let t = if changed {
        ease_out(super::super::motion::progress(
            s.result_since,
            super::super::super::motion::MOVE_MS,
        ))
    } else {
        1.0
    };
    kit::text_swap(
        surface,
        sub_clip,
        c.x + pad,
        sub_y,
        changed.then_some((before.as_str(), kit::digits(th.text(11, th.ink_faint)))),
        (now.as_str(), kit::digits(th.text(11, th.ink_faint))),
        t,
        super::super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0 * 0.7,
        th.card,
    );
    let (lit, pressed) = if look.trying {
        if s.opened {
            (0.0, false)
        } else {
            popover::touched(look, 0)
        }
    } else {
        s.touch
    };
    opener(surface, b, "操作", lit, pressed, !s.disabled, s.open);
    // What came of the last choice.
    let line_cy = c.bottom() + scaled(&th, 18);
    if let Some(row) = s.result {
        let (words, ok) = outcome(row, s.value.back, s.value.generation());
        let mark = if ok {
            kit::Mark::Check
        } else {
            kit::Mark::Cross
        };
        let mut moment = *look;
        moment.since_ms = s.result_since;
        let drawn = if s.result_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        popover::result_line(
            surface,
            ShellRect {
                x: r.x,
                y: line_cy - scaled(&th, 10),
                w: r.w,
                h: scaled(&th, 20),
            },
            r.x + scaled(&th, 4),
            line_cy,
            (words.as_str(), if ok { th.ink_soft } else { th.attention }),
            None,
            Some((mark, drawn)),
            s.result_since,
            look.ground,
        );
    } else if s.disabled {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(line_cy, 12),
            th.text(12, th.ink_faint),
            "入れ替えの最中は操作できません",
            r.w,
        );
    }
    // The keys.
    let cy = key_line(&th, r);
    let open_now = look.trying && s.opened;
    let live = |n: u8| open_now.then_some(n);
    let rows = enabled_rows(&items(s.value.back)).count() as u8;
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        cy,
        &KEYS,
        &keys_at(&th, r),
        &[live(rows), live(rows + 1), live(rows + 2), live(rows + 3)],
    );
    // The menu.
    if s.open <= 0.0 {
        return;
    }
    // The menu says what it said when it was opened.
    let rows = items(s.was_back);
    let rect = menu_rect(&th, r);
    let wash = s.slide.at();
    let accent = look.live;
    let enabled: [Option<usize>; 4] = {
        let mut out = [None; 4];
        for (n, at) in enabled_rows(&rows).enumerate() {
            out[n] = Some(at);
        }
        out
    };
    float(surface, rect, Side::Below, s.open, None, |surface, at| {
        draw_menu(surface, at, &rows, wash, accent, |row| {
            if !open_now {
                return Touch::Rest;
            }
            enabled
                .iter()
                .position(|e| *e == Some(row))
                .map_or(Touch::Rest, |n| look.touch_of(n as u8))
        });
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let s = shown(look);
        return swinging(look.spring, look.clock_ms)
            || s.slide.moving()
            || (s.result_since != REST
                && s.result_since < kit::MARK_MS.max(super::super::super::motion::MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0) || look.within(STEP_MS + TOUCH_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            swing_moving(look, false, CHOICE_MS + TOUCH_MS)
                || look.within(
                    CHOICE_MS + TOUCH_MS + kit::MARK_MS.max(super::super::super::motion::MOVE_MS),
                )
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The sample keeps its own state: open, or what the last choice came
    // to, or waiting.
    look.state = tried.state;
    look
}

/// What a control of the open menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Row(usize),
    Up,
    Down,
    Enter,
    Esc,
    Outside,
}

/// The controls of the open menu, in order: the rows that can be chosen,
/// the keys, the press beside it.
fn open_list(value: Value) -> ([Open; 8], usize) {
    let rows = items(value.back);
    let mut out = [Open::Outside; 8];
    let mut n = 0;
    for at in enabled_rows(&rows) {
        out[n] = Open::Row(at);
        n += 1;
    }
    for key in [Open::Up, Open::Down, Open::Enter, Open::Esc, Open::Outside] {
        out[n] = key;
        n += 1;
    }
    (out, n)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shown(look);
    if !look.trying || !s.opened {
        if !s.disabled {
            out.push(button(th, r));
        }
        return out;
    }
    let rows = items(s.value.back);
    let rect = menu_rect(th, r);
    let keys = keys_at(th, r);
    let (list, n) = open_list(s.value);
    for control in &list[..n] {
        out.push(match control {
            Open::Row(at) => row_rect(th, rect, &rows, *at),
            Open::Up => keys[0],
            Open::Down => keys[1],
            Open::Enter => keys[2],
            Open::Esc => keys[3],
            Open::Outside => outside(r),
        });
    }
    out
}

/// Where the wash stands at `now_ms` in a sample left as `tried`, in rows.
fn wash_now(tried: &ShellPartsTryV1, now_ms: u64) -> Option<f32> {
    let value = Value::of(tried.value);
    Slide {
        from: Slide::unpacked(tried.was),
        to: value.active,
        since_ms: if tried.changed_ms == 0 {
            REST
        } else {
            now_ms.saturating_sub(tried.changed_ms)
        },
    }
    .at()
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spring: Spring = tried.spring();
    let rows = items(value.back);
    if tried.spring_to <= 0 {
        // Shut: it opens with the keys on the row last chosen, or the first.
        let active = value
            .chosen
            .filter(|at| rows[*at].enabled)
            .or_else(|| moved(&rows, None, 1));
        let next = Value { active, ..value };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: 0,
                changed_ms: now_ms,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let (list, n) = open_list(value);
    let did = *list[..n].get(usize::from(control))?;
    // The wash moves from where it is drawn now.
    let slide_to = |active: Option<usize>, tried: &ShellPartsTryV1| ShellPartsTryV1 {
        value: Value { active, ..value }.packed(),
        was: Slide::packed(wash_now(tried, now_ms)),
        changed_ms: now_ms,
        ..*tried
    };
    let choose = |at: usize| {
        let mut next = slide_to(Some(at), tried);
        let (_, ok) = outcome(at, value.back, value.generation());
        let mut v = Value::of(next.value);
        v.chosen = Some(at);
        if at == 2 {
            v.back = !value.back;
            v.changes = value.changes + 1;
        }
        next.value = v.packed();
        // The menu shuts once the wash is there.
        let shut = sent(spring, false, now_ms + TOUCH_MS);
        ShellPartsTryV1 {
            state: if ok {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Failed
            },
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms + TOUCH_MS,
            ..next
        }
        .with_spring(shut)
    };
    Some(match did {
        Open::Row(at) => choose(at),
        Open::Up | Open::Down => {
            let by = if did == Open::Up { -1 } else { 1 };
            slide_to(moved(&rows, value.active, by), tried)
        }
        Open::Enter => choose(value.active?),
        Open::Esc | Open::Outside => ShellPartsTryV1 {
            state: ShellPartStateV1::Idle,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms)),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "dropdown-menu",
    group: ShellPartGroupV1::Overlay,
    name: "開く一覧",
    role: "ボタンから、そのものにできる操作の一覧を開く。キーで選ぶ行が移り、選べない行は飛ばす。選ぶと一覧は戻り、結果を一行で示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_500,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
