//! combobox（探して選ぶ）: a field whose words narrow a list under it, as
//! the names of packages. The letters that match are marked in each name.
//! As the words change, names that no longer match go and the others close
//! up in place; names that match again come back where they belong. One
//! chosen folds the list away and stands in the field with its mark.
//!
//! The open list is drawn here, under the field, inside the part, as
//! `select`'s; the menu over everything else is the overlay group's.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::settings::{ShellSettingsKeyV1, shell_text_edited};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::field::{self, Edit, Frame, Tone};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::select::draw_chevron;

extern crate alloc;

/// The names of the sample, with where each comes from.
const PACKAGES: [(&str, &str); 10] = [
    ("claude-code", "static"),
    ("chromium", "deb"),
    ("codex", "static"),
    ("coreutils", "deb"),
    ("diffutils", "deb"),
    ("findutils", "deb"),
    ("grep", "deb"),
    ("patch", "deb"),
    ("ripgrep", "nix"),
    ("sed", "deb"),
];

/// Rows the open list shows at most.
const SHOWN: usize = 5;

/// The names that match `query`, those that start with it first, each with
/// where the match begins.
pub(in super::super) fn matching(query: &str) -> alloc::vec::Vec<(usize, usize)> {
    let mut first = alloc::vec::Vec::new();
    let mut rest = alloc::vec::Vec::new();
    for (k, (name, _)) in PACKAGES.iter().enumerate() {
        match name.find(query) {
            Some(0) => first.push((k, 0)),
            Some(at) => rest.push((k, at)),
            None => {}
        }
    }
    first.extend(rest);
    first
}

fn row_h(th: &ShellThemeV1) -> i32 {
    super::select::row_h(th)
}

fn list_h(th: &ShellThemeV1) -> i32 {
    super::select::list_h(th, SHOWN)
}

/// A name with the letters from `at` for `len` marked in `accent`.
fn name_marked(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    name: &str,
    at: usize,
    len: usize,
    strength: f32,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let plain = kit::digits(th.text(12, kit::faded(ground, th.ink, strength)));
    let marked = kit::digits(th.text(12, kit::faded(ground, accent, strength))).semibold();
    let top = th.text_top(cy, 12);
    let end = (at + len).min(name.len());
    let mut x = x;
    for (part, style) in [
        (&name[..at], plain),
        (&name[at..end], marked),
        (&name[end..], plain),
    ] {
        x += kit::text_in(surface, clip, x, top, style, part);
    }
}

// ---- the sample -------------------------------------------------------------------

const QUERY: &str = "co";
const PLACEHOLDER: &str = "パッケージの名前";

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 240)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th) + scaled(th, 8),
        field::height(th) + list_h(th) + scaled(th, 12),
    )
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 4),
        w: width(th),
        h: field::height(th),
    }
}

fn list_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = field_rect(th, r);
    ShellRect {
        y: f.bottom() + scaled(th, 4),
        h: list_h(th),
        ..f
    }
}

/// The list as it changes from `old` words to `new` ones, `t` of the way,
/// unfolded `open` of its height: each name stands between its place
/// among the old matches and among the new ones.
fn draw_list(
    surface: &mut Surface<'_>,
    r: ShellRect,
    old: &str,
    new: &str,
    t: f32,
    open: f32,
    lit: Option<usize>,
    chosen: Option<usize>,
    accent: Rgb,
) {
    let th = surface.th;
    let h = libm::roundf(r.h as f32 * open.clamp(0.0, 1.0)) as i32;
    if h <= 0 {
        return;
    }
    let (was, now) = (matching(old), matching(new));
    let shown = ShellRect { h, ..r };
    kit::inside(surface, shown, |surface, at| {
        let list = ShellRect { h: r.h, ..at };
        paint::fill_round_rect(surface, list, th.radius(), th.card, 255);
        paint::stroke_round_rect(surface, list, th.radius(), th.line, th.line_alpha.max(40));
        let rh = row_h(&th) as f32;
        let inset = scaled(&th, 4);
        let rows = ShellRect {
            x: list.x + inset,
            y: list.y + inset,
            w: list.w - inset * 2,
            h: list.h - inset * 2,
        };
        if now.is_empty() {
            let words = super::super::super::format::text(format_args!(
                "「{new}」に合うパッケージはありません"
            ));
            let cy = rows.y + row_h(&th) / 2;
            let style = th.text(12, kit::faded(th.card, th.ink_soft, t));
            let _ = kit::text_in(
                surface,
                rows,
                rows.x + scaled(&th, 8),
                th.text_top(cy, 12),
                style,
                words.as_str(),
            );
            let _ = kit::text_in(
                surface,
                rows,
                rows.x + scaled(&th, 8),
                th.text_top(cy + row_h(&th), 11),
                th.text(11, kit::faded(th.card, th.ink_faint, t)),
                "名前の綴りを確かめてください",
            );
        }
        for (k, (name, from)) in PACKAGES.iter().enumerate() {
            let before = was.iter().position(|(p, _)| *p == k);
            let after = now.iter().position(|(p, _)| *p == k);
            let (place, strength) = match (before, after) {
                (Some(b), Some(a)) => (b as f32 + (a as f32 - b as f32) * t, 1.0),
                (None, Some(a)) => (a as f32, t),
                (Some(b), None) => (b as f32, 1.0 - t),
                (None, None) => continue,
            };
            if strength <= 0.0 || place >= SHOWN as f32 {
                continue;
            }
            let y = rows.y + libm::roundf(place * rh) as i32;
            let line = ShellRect {
                x: rows.x,
                y,
                w: rows.w,
                h: row_h(&th),
            };
            let ordinal = after.unwrap_or(usize::MAX);
            if lit == Some(ordinal) && after.is_some() {
                paint::fill_round_rect(
                    surface,
                    line,
                    scaled(&th, 5),
                    accent,
                    (f32::from(widgets::CHOSEN_WASH) * strength) as u8,
                );
            }
            let cy = y + row_h(&th) / 2;
            let at = now
                .iter()
                .chain(was.iter())
                .find(|(p, _)| *p == k)
                .map_or(0, |(_, at)| *at);
            let len = if after.is_some() {
                new.len()
            } else {
                old.len()
            };
            name_marked(
                surface,
                line,
                line.x + scaled(&th, 8),
                cy,
                name,
                at,
                len,
                strength,
                accent,
                th.card,
            );
            let from_style = th.text(11, kit::faded(th.card, th.ink_faint, strength));
            let fw = paint::measure(from, from_style);
            let right = line.right() - scaled(&th, 8);
            let _ = kit::text_in(
                surface,
                line,
                right - fw,
                th.text_top(cy, 11),
                from_style,
                from,
            );
            if chosen == Some(k) {
                let size = scaled(&th, 12);
                kit::mark(
                    surface,
                    (right - fw - scaled(&th, 8) - size) as f32,
                    (cy - size / 2) as f32,
                    size as f32,
                    kit::Mark::Check,
                    strength,
                    accent,
                );
            }
        }
    });
}

fn draw_field(
    surface: &mut Surface<'_>,
    f: ShellRect,
    frame: Frame,
    query: &str,
    chosen: Option<(usize, f32)>,
    open: f32,
    caret: f32,
    accent: Rgb,
) {
    let th = surface.th;
    field::draw_frame(surface, f, frame, accent);
    let pad = field::pad(&th);
    let cy = f.y + f.h / 2;
    let chevron_ink = if frame.dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_faint, th.ink, frame.lit.max(open))
    };
    draw_chevron(
        surface,
        f.right() - pad - scaled(&th, 4),
        cy,
        open,
        chevron_ink,
    );
    let mut end = scaled(&th, 18);
    let clip = |end: i32| ShellRect {
        x: f.x + pad,
        y: f.y + 1,
        w: f.w - pad * 2 - end,
        h: f.h - 2,
    };
    match chosen {
        Some((k, drawn)) => {
            end += field::draw_result(
                surface,
                f.right() - pad - scaled(&th, 18),
                cy,
                kit::Mark::Check,
                drawn,
            );
            let (name, from) = PACKAGES[k];
            let w = kit::text_in(
                surface,
                clip(end),
                f.x + pad,
                th.text_top(cy, 12),
                kit::digits(th.text(12, th.ink)),
                name,
            );
            let _ = kit::text_in(
                surface,
                clip(end),
                f.x + pad + w + scaled(&th, 8),
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                from,
            );
        }
        None if query.is_empty() && caret <= 0.0 => {
            field::draw_placeholder(surface, clip(end), cy, PLACEHOLDER, 1.0, th.card);
        }
        None => {
            let ink = if frame.dim { th.ink_dim } else { th.ink };
            let _ = field::draw_edit(
                surface,
                clip(end),
                cy,
                &Edit::plain(query),
                caret,
                ink,
                accent,
            );
        }
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let f = field_rect(&th, r);
    let t = kit::eased(since, 0, MOVE_MS);
    let (frame, query, old, open, chosen, list_t, caret) = match state {
        ShellPartStateV1::Hover => (
            Frame {
                lit: kit::eased(since, 0, TOUCH_MS),
                ..Frame::REST
            },
            "",
            "",
            0.0,
            None,
            1.0,
            0.0,
        ),
        // Pressed, it opens with every name.
        ShellPartStateV1::Pressed => (
            Frame {
                lit: 1.0,
                pressed: true,
                focus: 1.0,
                ..Frame::REST
            },
            "",
            "",
            t,
            None,
            1.0,
            1.0,
        ),
        // Two letters narrow it.
        ShellPartStateV1::Running => (
            Frame {
                focus: 1.0,
                ..Frame::REST
            },
            QUERY,
            "",
            1.0,
            None,
            t,
            1.0,
        ),
        ShellPartStateV1::Done => (
            Frame::REST,
            QUERY,
            QUERY,
            1.0 - t,
            Some((3, kit::landed(since))),
            1.0,
            0.0,
        ),
        ShellPartStateV1::Failed => (
            Frame {
                focus: 1.0,
                tone: Tone::Wrong(kit::eased(since, 0, TOUCH_MS)),
                ..Frame::REST
            },
            "xz",
            "x",
            1.0,
            None,
            t,
            1.0,
        ),
        ShellPartStateV1::Disabled => (
            Frame {
                dim: true,
                ..Frame::REST
            },
            "",
            "",
            0.0,
            None,
            1.0,
            0.0,
        ),
        ShellPartStateV1::Idle => (Frame::REST, "", "", 0.0, None, 1.0, 0.0),
    };
    draw_field(surface, f, frame, query, chosen, open, caret, look.live);
    if open > 0.0 {
        draw_list(
            surface,
            list_rect(&th, r),
            old,
            query,
            list_t,
            open,
            (state != ShellPartStateV1::Failed).then_some(0),
            (state == ShellPartStateV1::Done).then_some(3),
            look.live,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed | ShellPartStateV1::Running | ShellPartStateV1::Failed => {
            look.within(MOVE_MS)
        }
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

// ---- the sample to try: open, take a letter back, choose ---------------------------------

/// The sample's value: open, how many letters of `QUERY` are typed (two
/// bits), and the name chosen, from 1 (four bits).
const OPEN: u16 = 1;

fn typed(value: u16) -> usize {
    usize::from((value >> 1) & 3).min(QUERY.len())
}

fn chosen(value: u16) -> Option<usize> {
    match (value >> 3) & 0xF {
        0 => None,
        k => Some(usize::from(k) - 1),
    }
}

/// The words typed: `QUERY` as far as typed, by the shell's rule of a line
/// when a letter is taken back.
fn query_of(value: u16) -> alloc::string::String {
    let mut text = alloc::string::String::from(QUERY);
    let mut caret = text.len();
    while caret > typed(value) {
        match shell_text_edited(&text, caret, ShellSettingsKeyV1::Backspace) {
            Some((next, at)) => {
                text = next;
                caret = at;
            }
            None => break,
        }
    }
    text
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w + scaled(th, 70), h)
}

/// The button that takes a letter back, at the field's right.
fn back_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = field_rect(th, r);
    let w = widgets::button_width(th, "1 字消す");
    ShellRect {
        x: f.right() + scaled(th, 6),
        y: f.y,
        w,
        h: f.h,
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (now, was) = (look.value, look.was);
    let t = kit::eased(since, 0, MOVE_MS);
    let open = match (was & OPEN != 0, now & OPEN != 0) {
        (false, true) => t,
        (true, false) => 1.0 - t,
        (_, on) => f32::from(u8::from(on)),
    };
    let touch = look.touch_of(0);
    let f = field_rect(&th, r);
    let picked = chosen(now).filter(|_| now & OPEN == 0);
    let (query, old) = (query_of(now), query_of(was));
    draw_field(
        surface,
        f,
        Frame {
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            focus: open,
            ..Frame::REST
        },
        &query,
        picked.map(|k| (k, kit::landed(since.filter(|_| chosen(was) != chosen(now))))),
        open,
        open,
        look.live,
    );
    if open > 0.0 {
        let matches = matching(&query);
        let lit =
            (0..matches.len().min(SHOWN)).find(|at| look.touch_of(*at as u8 + 2) != Touch::Rest);
        draw_list(
            surface,
            list_rect(&th, r),
            if was & OPEN != 0 { &old } else { &query },
            &query,
            if since.is_some() { t } else { 1.0 },
            open,
            lit,
            chosen(now),
            look.live,
        );
    }
    let b = back_rect(&th, r);
    let usable = now & OPEN != 0 && typed(now) > 0;
    let btouch = look.touch_of(1);
    if usable {
        widgets::button(
            surface,
            b,
            "1 字消す",
            widgets::ButtonLevel::Normal,
            widgets::touch_amount(btouch, None, false),
            btouch == Touch::Pressed,
        );
    } else {
        kit::disabled_button(surface, b, "1 字消す");
    }
}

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
    if !look.trying {
        return out;
    }
    out.push(field_rect(th, r));
    out.push(back_rect(th, r));
    if look.value & OPEN != 0 {
        let list = list_rect(th, r);
        let rh = row_h(th);
        let inset = scaled(th, 4);
        let count = matching(&query_of(look.value)).len().min(SHOWN);
        for at in 0..count {
            out.push(ShellRect {
                x: list.x + inset,
                y: list.y + inset + at as i32 * rh,
                w: list.w - inset * 2,
                h: rh,
            });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let open = v & OPEN != 0;
    let next = match control {
        // Opened with the letters of the sample typed; closed as it was.
        0 if open => v & !OPEN,
        0 => (v & !(0x7F << 1)) | OPEN | ((QUERY.len() as u16) << 1),
        1 if open && typed(v) > 0 => (v & !(3 << 1)) | (((typed(v) - 1) as u16) << 1),
        1 => return None,
        _ if open => {
            let matches = matching(&query_of(v));
            let (k, _) = *matches
                .get(usize::from(control - 2))
                .filter(|_| usize::from(control - 2) < SHOWN)?;
            ((v & !OPEN) & !(0xF << 3)) | ((k as u16 + 1) << 3)
        }
        _ => return None,
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "combobox",
    group: ShellPartGroupV1::Base,
    name: "探して選ぶ",
    role: "打った言葉で候補を絞って選ぶ（コマンド、パッケージの名前）",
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
    play_ms: MOVE_MS + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
