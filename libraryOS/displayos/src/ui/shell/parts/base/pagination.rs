//! pagination（ページ送り）: a long record shown a page at a time, as the
//! records of KLog2. The page in view stands on a pill; going to another,
//! the pill slides there when its number is in view, and when the numbers
//! around it move on instead, they roll to their new values under it. The
//! range of records in view rolls with them.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS, TICKER_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// Places for pages between the arrows.
const SLOTS: usize = 7;

/// What stands in a place: a page, or the mark of pages left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Slot {
    Page(u16),
    Gap,
}

/// The places for `pages` pages with `at` in view: all of them when they
/// fit, else the first, the last, `at` with its neighbours and gaps
/// between.
pub(in super::super) fn slots(at: u16, pages: u16) -> [Slot; SLOTS] {
    let n = SLOTS as u16;
    if pages <= n {
        return core::array::from_fn(|k| {
            if (k as u16) < pages {
                Slot::Page(k as u16 + 1)
            } else {
                Slot::Gap
            }
        });
    }
    if at <= 4 {
        [
            Slot::Page(1),
            Slot::Page(2),
            Slot::Page(3),
            Slot::Page(4),
            Slot::Page(5),
            Slot::Gap,
            Slot::Page(pages),
        ]
    } else if at >= pages - 3 {
        [
            Slot::Page(1),
            Slot::Gap,
            Slot::Page(pages - 4),
            Slot::Page(pages - 3),
            Slot::Page(pages - 2),
            Slot::Page(pages - 1),
            Slot::Page(pages),
        ]
    } else {
        [
            Slot::Page(1),
            Slot::Gap,
            Slot::Page(at - 1),
            Slot::Page(at),
            Slot::Page(at + 1),
            Slot::Gap,
            Slot::Page(pages),
        ]
    }
}

fn slot_of(at: u16, pages: u16) -> usize {
    slots(at, pages)
        .iter()
        .position(|s| *s == Slot::Page(at))
        .unwrap_or(0)
}

fn slot_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn bar_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 28)
}

/// The rectangle of place `k` (0 the arrow back, 1 to `SLOTS` the pages,
/// `SLOTS + 1` the arrow on) of a bar from `x`.
pub(in super::super) fn place(th: &ShellThemeV1, x: i32, y: i32, k: usize) -> ShellRect {
    let w = slot_w(th);
    let gap = scaled(th, 2);
    ShellRect {
        x: x + k as i32 * (w + gap),
        y,
        w,
        h: bar_h(th),
    }
}

/// How a bar shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Pages {
    pub pages: u16,
    pub at: u16,
    pub was: u16,
    /// How long ago it went from `was` to `at` (`None`: long ago).
    pub since_ms: Option<u64>,
    /// The place the pointer is on, as `place` counts, and whether held.
    pub lit: Option<(usize, bool)>,
    pub dim: bool,
}

/// A bar of pages from (`x`, `y`).
pub(in super::super) fn draw_pages(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    p: &Pages,
    accent: Rgb,
) {
    let th = surface.th;
    let (now, before) = (slots(p.at, p.pages), slots(p.was, p.pages));
    let t = p.since_ms.map_or(1.0, |s| ease_out(progress(s, MOVE_MS)));
    // The pill: from the old page's place to the new one's.
    let (from, to) = (slot_of(p.was, p.pages) + 1, slot_of(p.at, p.pages) + 1);
    let a = place(&th, x, y, from);
    let b = place(&th, x, y, to);
    let pill = ShellRect {
        x: a.x + libm::roundf((b.x - a.x) as f32 * t) as i32,
        ..b
    };
    let color = if p.dim { th.ink_dim } else { accent };
    paint::fill_round_rect(
        surface,
        pill,
        scaled(&th, 7),
        color,
        if p.dim { 20 } else { 46 },
    );
    paint::stroke_round_rect(
        surface,
        pill,
        scaled(&th, 7),
        color,
        if p.dim { 40 } else { 120 },
    );
    for k in 0..SLOTS + 2 {
        let r = place(&th, x, y, k);
        let cy = r.y + r.h / 2;
        let (lit, held) = match p.lit {
            Some((on, held)) if on == k && !p.dim => (1.0, held),
            _ => (0.0, false),
        };
        if lit > 0.0 {
            paint::fill_round_rect(
                surface,
                r,
                scaled(&th, 7),
                th.line,
                if held {
                    Touch::Pressed.wash()
                } else {
                    Touch::Hover.wash()
                },
            );
        }
        if k == 0 || k == SLOTS + 1 {
            let usable = !p.dim && if k == 0 { p.at > 1 } else { p.at < p.pages };
            let ink = if usable {
                paint::mix(th.ink_soft, th.ink, lit)
            } else {
                th.ink_dim
            };
            let arm = scaled(&th, 4) as f32;
            let (cx, cyf) = (
                (r.x + r.w / 2) as f32,
                cy as f32 + f32::from(u8::from(held)),
            );
            let dir = if k == 0 { 1.0 } else { -1.0 };
            paint::line(
                surface,
                (cx + dir * arm * 0.5, cyf - arm),
                (cx - dir * arm * 0.5, cyf),
                1.4,
                ink,
                255,
            );
            paint::line(
                surface,
                (cx - dir * arm * 0.5, cyf),
                (cx + dir * arm * 0.5, cyf + arm),
                1.4,
                ink,
                255,
            );
            continue;
        }
        let here = now[k - 1] == Slot::Page(p.at);
        let ink = if p.dim {
            th.ink_dim
        } else if here {
            th.ink
        } else {
            paint::mix(th.ink_soft, th.ink, lit)
        };
        let style = kit::digits(th.text(12, ink));
        match (before[k - 1], now[k - 1]) {
            (_, Slot::Gap) => {
                let gw = paint::measure("…", style);
                let _ = kit::text_in(
                    surface,
                    r,
                    r.x + (r.w - gw) / 2,
                    th.text_top(cy, 12),
                    style,
                    "…",
                );
            }
            (old, Slot::Page(n)) => {
                let new = super::super::super::format::text(format_args!("{n}"));
                let old = match old {
                    Slot::Page(o) => super::super::super::format::text(format_args!("{o}")),
                    Slot::Gap => super::super::super::format::text(format_args!("{n}")),
                };
                let cols = new.as_str().len().max(old.as_str().len()).max(1);
                let w = kit::ticker_width(style, cols);
                let right = r.x + (r.w + w) / 2;
                kit::inside(surface, r, |surface, at| {
                    let (dx, dy) = (at.x - r.x, at.y - r.y);
                    kit::ticker(
                        surface,
                        right + dx,
                        th.text_top(cy, 12) + dy,
                        style,
                        old.as_str(),
                        new.as_str(),
                        cols,
                        p.since_ms,
                        TICKER_MS,
                    );
                });
            }
        }
    }
}

/// How long a change of page takes: the pill, and the digits that roll.
pub(in super::super) const CHANGE_MS: u64 = STAGGER_MS * 2 + TICKER_MS;

// ---- the sample: the records of KLog2 -----------------------------------------------------

const RECORDS: u32 = 1_240;
const PER_PAGE: u32 = 40;
const PAGES: u16 = 31;
const AT_START: u16 = 5;

fn width(th: &ShellThemeV1) -> i32 {
    place(th, 0, 0, SLOTS + 1).right()
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th) + scaled(th, 8), bar_h(th) + scaled(th, 30))
}

/// The line under the bar: which records are in view, rolling as the page
/// changes.
fn range(
    surface: &mut Surface<'_>,
    r: ShellRect,
    at: u16,
    was: u16,
    since: Option<u64>,
    words: Option<(&str, Rgb)>,
    ground: Rgb,
) {
    let th = surface.th;
    let y = r.y + bar_h(&th) + scaled(&th, 10);
    let x = r.x + scaled(&th, 6);
    if let Some((words, color)) = words {
        let _ = kit::text_in(
            surface,
            r,
            x,
            y,
            th.text(11, kit::faded(ground, color, 1.0)),
            words,
        );
        return;
    }
    let style = th.text(11, th.ink_faint);
    let first = |page: u16| u32::from(page - 1) * PER_PAGE + 1;
    let last = |page: u16| (u32::from(page) * PER_PAGE).min(RECORDS);
    let text = |n: u32| super::super::super::format::text(format_args!("{n}"));
    let digits = |n: u32| text(n).as_str().len();
    let cols = digits(first(at))
        .max(digits(first(was)))
        .max(digits(last(at)))
        .max(digits(last(was)));
    let w = kit::ticker_width(style, cols);
    kit::ticker(
        surface,
        x + w,
        y,
        style,
        text(first(was)).as_str(),
        text(first(at)).as_str(),
        cols,
        since,
        TICKER_MS,
    );
    let mid = x + w + paint::text(surface, x + w, y, style, "〜", scaled(&th, 20));
    kit::ticker(
        surface,
        mid + w,
        y,
        style,
        text(last(was)).as_str(),
        text(last(at)).as_str(),
        cols,
        since,
        TICKER_MS,
    );
    let _ = kit::text_in(
        surface,
        r,
        mid + w + scaled(&th, 2),
        y,
        style,
        "件目（KLog2 の記録 1,240 件）",
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let (at, was) = if state == ShellPartStateV1::Done {
        (AT_START + 1, AT_START)
    } else {
        (AT_START, AT_START)
    };
    // The pointer is on the next page, where it stands now.
    let next = slots(AT_START, PAGES)
        .iter()
        .position(|slot| *slot == Slot::Page(AT_START + 1))
        .map_or(0, |k| k + 1);
    let lit = match state {
        ShellPartStateV1::Hover => Some((next, false)),
        ShellPartStateV1::Pressed => Some((next, true)),
        _ => None,
    };
    let dim = state == ShellPartStateV1::Disabled;
    draw_pages(
        surface,
        r.x + scaled(&th, 4),
        r.y + scaled(&th, 2),
        &Pages {
            pages: PAGES,
            at,
            was,
            since_ms: since.filter(|_| state == ShellPartStateV1::Done),
            lit,
            dim,
        },
        look.live,
    );
    range(
        surface,
        r,
        at,
        was,
        since.filter(|_| state == ShellPartStateV1::Done),
        dim.then_some(("記録を読み込んでいる間は送れません", th.ink_faint)),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    look.state == ShellPartStateV1::Done && look.within(CHANGE_MS)
}

// ---- the sample to try: send the pages --------------------------------------------------

/// The page in view: the sample's value, kept so that 0 is `AT_START`.
fn page_of(value: u16) -> u16 {
    ((AT_START - 1 + value) % PAGES) + 1
}

fn value_of(page: u16) -> u16 {
    (page + PAGES - AT_START) % PAGES
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (at, was) = (page_of(look.value), page_of(look.was));
    let places = try_places(at);
    let lit = places
        .iter()
        .enumerate()
        .find_map(|(c, (k, _))| match look.touch_of(c as u8) {
            Touch::Rest => None,
            touch => Some((*k, touch == Touch::Pressed)),
        });
    draw_pages(
        surface,
        r.x + scaled(&th, 4),
        r.y + scaled(&th, 2),
        &Pages {
            pages: PAGES,
            at,
            was,
            since_ms: since.filter(|_| at != was),
            lit,
            dim: false,
        },
        look.live,
    );
    range(
        surface,
        r,
        at,
        was,
        since.filter(|_| at != was),
        None,
        look.ground,
    );
}

/// The places that can be pressed with `at` in view, as `place` counts,
/// with the page each leads to.
fn try_places(at: u16) -> alloc::vec::Vec<(usize, u16)> {
    let mut out = alloc::vec::Vec::new();
    if at > 1 {
        out.push((0, at - 1));
    }
    for (k, s) in slots(at, PAGES).iter().enumerate() {
        if let Slot::Page(n) = s
            && *n != at
        {
            out.push((k + 1, *n));
        }
    }
    if at < PAGES {
        out.push((SLOTS + 1, at + 1));
    }
    out
}

extern crate alloc;

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let at = page_of(look.value);
        for (k, _) in try_places(at) {
            out.push(place(th, r.x + scaled(th, 4), r.y + scaled(th, 2), k));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = page_of(tried.value);
    let (_, page) = *try_places(at).get(usize::from(control))?;
    Some(tried.valued(value_of(page), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "pagination",
    group: ShellPartGroupV1::Base,
    name: "ページ送り",
    role: "長い記録（KLog2、プロセス）をページで送る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
