//! separator（区切り線）: the hairline between the rows of a list or the
//! parts of a form, and the one that marks where the records not read yet
//! begin. That one is drawn out from its middle in the accent with how many
//! are new, and once they are read it gives way to a plain hairline again.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::{progress, stagger};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// A plain hairline from `x`, `w` wide, at `y`.
pub(in super::super) fn draw_line(surface: &mut Surface<'_>, x: i32, y: i32, w: i32) {
    let th = surface.th;
    paint::blend_rect(
        surface,
        ShellRect { x, y, w, h: 1 },
        th.line,
        th.line_alpha.max(26),
    );
}

/// The line where what is new begins, across `r` at its middle: `words` in
/// a gap in its middle, `strength` of the way in, and the line drawn out
/// from them to both ends `drawn` (0.0 to 1.0) of the way in `color`. Where
/// it is not drawn yet, the plain hairline shows.
pub(in super::super) fn draw_marked(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    drawn: f32,
    strength: f32,
    color: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    let style = th.text(11, kit::faded(ground, color, strength.clamp(0.0, 1.0)));
    let words_w = paint::measure(words, style);
    let gap = scaled(&th, 8);
    let mid = r.x + r.w / 2;
    let hole = (mid - words_w / 2 - gap, mid + words_w / 2 + gap);
    // The mark is drawn out from the words to both ends.
    let drawn = drawn.clamp(0.0, 1.0);
    let left = hole.0 - libm::roundf((hole.0 - r.x) as f32 * drawn) as i32;
    let right = hole.1 + libm::roundf((r.right() - hole.1) as f32 * drawn) as i32;
    // The hairline where the mark has not come, and where the words stand
    // until they have.
    let plain = |surface: &mut Surface<'_>, x0: i32, x1: i32| {
        if x1 > x0 {
            draw_line(surface, x0, cy, x1 - x0);
        }
    };
    plain(surface, r.x, left);
    plain(surface, right, r.right());
    if strength < 1.0 && hole.1 > hole.0 {
        paint::blend_rect(
            surface,
            ShellRect {
                x: hole.0,
                y: cy,
                w: hole.1 - hole.0,
                h: 1,
            },
            th.line,
            (f32::from(th.line_alpha.max(26)) * (1.0 - strength.max(0.0))) as u8,
        );
    }
    for (x0, x1) in [(left, hole.0), (hole.1, right)] {
        if x1 > x0 {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: x0,
                    y: cy,
                    w: x1 - x0,
                    h: 1,
                },
                kit::faded(ground, color, 0.85),
            );
        }
    }
    if strength > 0.0 {
        let _ = kit::text_in(
            surface,
            r,
            mid - words_w / 2,
            th.text_top(cy, 11),
            style,
            words,
        );
    }
}

/// One record of the sample: when, from where, what.
type Record = (&'static str, &'static str, &'static str);

const NEW: [Record; 2] = [
    ("12:43", "pkgd", "ripgrep 14.1.1 を入れた"),
    ("12:43", "displayos", "世代 43 にした"),
];
const OLD: [Record; 2] = [
    ("12:41", "claude-code", "accept4 の空回りを見つけた"),
    ("12:40", "pkgd", "照合に合格した"),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn sep_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// A record in the row at `y`, `strength` of the way in.
fn record(
    surface: &mut Surface<'_>,
    r: ShellRect,
    y: i32,
    rec: &Record,
    strength: f32,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let cy = y + row_h(&th) / 2;
    let pad = scaled(&th, 8);
    let time = kit::digits(th.text(11, kit::faded(ground, th.ink_faint, strength)));
    let x = r.x + pad;
    let _ = kit::text_in(surface, r, x, th.text_top(cy, 11), time, rec.0);
    let from_x = x + scaled(&th, 44);
    let from = kit::digits(th.text(11, kit::faded(ground, th.ink_soft, strength)));
    let _ = kit::text_in(surface, r, from_x, th.text_top(cy, 11), from, rec.1);
    let what_x = from_x + scaled(&th, 88);
    let what = th.text(12, kit::faded(ground, th.ink, strength));
    let _ = kit::text_in(
        surface,
        ShellRect {
            w: (r.right() - pad - r.x).max(0),
            ..r
        },
        what_x,
        th.text_top(cy, 12),
        what,
        rec.2,
    );
}

// ---- the sample ------------------------------------------------------------------

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), row_h(th) * 2 + sep_h(th))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let h = row_h(&th);
    record(surface, r, r.y, &NEW[1], 1.0, look.ground);
    let sep = ShellRect {
        x: r.x + scaled(&th, 4),
        y: r.y + h,
        w: r.w - scaled(&th, 8),
        h: sep_h(&th),
    };
    if look.state == ShellPartStateV1::Done {
        draw_marked(
            surface,
            sep,
            "ここから読んでいない 1 件",
            look.out(MOVE_MS / 2, SHOW_MS),
            look.out(0, SHOW_MS),
            look.live,
            look.ground,
        );
    } else {
        draw_line(surface, sep.x, sep.y + sep.h / 2, sep.w);
    }
    record(surface, r, sep.bottom(), &OLD[0], 1.0, look.ground);
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    look.state == ShellPartStateV1::Done && look.within(MOVE_MS / 2 + SHOW_MS)
}

// ---- the sample to try: records that arrive and are read ---------------------------

/// The steps of the sample: only what was read before, new records under
/// their mark, and the new ones read.
const BEFORE: u16 = 0;
const ARRIVED: u16 = 1;
const READ: u16 = 2;

/// How long a step takes: the new rows one after another, then the mark.
const CHANGE_MS: u64 = STAGGER_MS + SHOW_MS + MOVE_MS / 2;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 320),
        row_h(th) * 4 + sep_h(th) + scaled(th, 12) + widgets_button_h(th),
    )
}

fn widgets_button_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn try_button(th: &ShellThemeV1, r: ShellRect, value: u16) -> (ShellRect, &'static str) {
    let words = match value {
        ARRIVED => "既読にする",
        READ => "最初に戻す",
        _ => "新しい記録を受ける",
    };
    let w = widgets::button_width(th, words);
    let h = widgets_button_h(th);
    (
        ShellRect {
            x: r.x + scaled(th, 4),
            y: r.bottom() - h - scaled(th, 2),
            w,
            h,
        },
        words,
    )
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let h = row_h(&th);
    let sh = sep_h(&th);
    let since = (look.value_since_ms != REST && look.clock_ms != 0).then_some(look.value_since_ms);
    let t = |delay: u64, length: u64| match since {
        Some(s) => match s.checked_sub(delay) {
            Some(s) => ease_out(progress(s, length)),
            None => 0.0,
        },
        None => 1.0,
    };
    let new_now = look.value != BEFORE;
    let new_was = look.was != BEFORE;
    // How far the new rows have come into the list: they push the old
    // ones down as they come, and lift them as they go.
    let room = match (new_was, new_now) {
        (false, true) => t(0, MOVE_MS),
        (true, false) => 1.0 - t(0, MOVE_MS),
        (_, now) => f32::from(u8::from(now)),
    };
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    for (at, rec) in NEW.iter().enumerate() {
        let strength = match (new_was, new_now) {
            (false, true) => match since {
                Some(s) => ease_out(stagger::stagger(s, at, STAGGER_MS, SHOW_MS)),
                None => 1.0,
            },
            (true, false) => 1.0 - t(0, TOUCH_MS),
            (_, now) => f32::from(u8::from(now)),
        };
        let (dy, _) = stagger::rise(strength, rise);
        record(
            surface,
            r,
            r.y + at as i32 * h + libm::roundf(dy) as i32,
            rec,
            strength,
            look.ground,
        );
    }
    let top = r.y + libm::roundf((h * 2 + sh) as f32 * room) as i32;
    let sep = ShellRect {
        x: r.x + scaled(&th, 4),
        y: top - sh,
        w: r.w - scaled(&th, 8),
        h: sh,
    };
    // The mark between the new and the read: drawn out as they arrive, a
    // plain line again once they are read.
    let (drawn, strength) = match (look.was, look.value) {
        (BEFORE, ARRIVED) => (t(STAGGER_MS + MOVE_MS / 2, SHOW_MS), t(STAGGER_MS, SHOW_MS)),
        (ARRIVED, READ) => (1.0 - t(0, MOVE_MS), 1.0 - t(0, MOVE_MS)),
        (_, ARRIVED) => (1.0, 1.0),
        _ => (0.0, 0.0),
    };
    if room > 0.0 {
        if drawn > 0.0 || strength > 0.0 {
            draw_marked(
                surface,
                sep,
                "ここから読んでいない 2 件",
                drawn,
                strength,
                look.live,
                look.ground,
            );
        } else {
            draw_line(surface, sep.x, sep.y + sep.h / 2, sep.w);
        }
    }
    for (at, rec) in OLD.iter().enumerate() {
        let y = top + at as i32 * h;
        record(surface, r, y, rec, 1.0, look.ground);
        if at == 0 {
            draw_line(surface, r.x + scaled(&th, 8), y + h, r.w - scaled(&th, 16));
        }
    }
    let (b, words) = try_button(&th, r, look.value);
    let touch = look.touch_of(0);
    widgets::button(
        surface,
        b,
        words,
        ButtonLevel::Normal,
        widgets::touch_amount(touch, None, false),
        touch == Touch::Pressed,
    );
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
    if look.trying {
        out.push(try_button(th, r, look.value).0);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    (control == 0).then(|| tried.valued((tried.value + 1) % 3, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "separator",
    group: ShellPartGroupV1::Base,
    name: "区切り線",
    role: "一覧や欄の区切り。読んでいない記録の始まりは、色の付いた線が中ほどから引かれ、件数が出る",
    status: ShellPartStatusV1::Done,
    states: &[ShellPartStateV1::Idle, ShellPartStateV1::Done],
    size,
    draw,
    moving,
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
