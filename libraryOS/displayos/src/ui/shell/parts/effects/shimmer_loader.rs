//! shimmer-loader（文字の上を通る光）: what is still being read, before
//! there is anything to show: a line of words and the lines still to come
//! as bars, with one light passing over all of them at once. The light
//! passes only while the reading goes on; when it ends, the words say how
//! it went and the bars make way for what was read, line after line.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::stagger;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

/// A bar that stands for a line still to come, with the light over it.
pub(in super::super) fn draw_bar(
    surface: &mut Surface<'_>,
    bar: ShellRect,
    sheen: Option<kit::Sheen>,
    strength: f32,
) {
    let th = surface.th;
    let radius = bar.h / 2;
    paint::fill_round_rect(surface, bar, radius, th.line, (26.0 * strength) as u8);
    let Some(sheen) = sheen.filter(kit::Sheen::shows) else {
        return;
    };
    // The light, column by column, inside the bar's rounded ends.
    let width = sheen.width.max(1) as f32;
    let center = super::super::motion::sheen::center(
        width,
        sheen.elapsed_ms,
        super::super::super::motion::SHEEN_MS,
    );
    for x in bar.x + radius..bar.right() - radius {
        let light =
            super::super::motion::sheen::strength((x - sheen.x0) as f32 + 0.5, center, width);
        if light > 0.0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    x,
                    y: bar.y,
                    w: 1,
                    h: bar.h,
                },
                th.line,
                (70.0 * light * strength) as u8,
            );
        }
    }
}

// ---- the sample -------------------------------------------------------------------

const READING: &str = "記録を読んでいます";
const READ: &str = "12 件を読み終わりました";
const WAITING: &str = "記録を読む前です";
/// What was read, as the bars' lines.
const LINES: [&str; 2] = ["accept4 が毎秒 約 5,000 回", "戻り値はすべて EAGAIN"];
/// How wide each bar is, as a part of the whole.
const BARS: [f32; 2] = [0.86, 0.58];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 70))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let ground = look.ground;
    let lh = scaled(&th, 22);
    let bar_h = scaled(&th, 8);
    let words_style = |color: Rgb| th.text(13, color);
    // The light is one band over the words and the bars alike.
    let sheen = (look.state == ShellPartStateV1::Running && look.clock_ms != 0)
        .then(|| kit::Sheen::over_words(r.x, r.w, look.clock_ms));
    let top = th.text_top(r.y + lh / 2, 13);
    match look.state {
        ShellPartStateV1::Running => {
            let _ = kit::text_sheen(
                surface,
                r,
                r.x,
                top,
                words_style(th.ink_soft),
                READING,
                th.ink,
                sheen,
            );
        }
        ShellPartStateV1::Done => {
            let travel = super::super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0;
            kit::text_swap(
                surface,
                ShellRect { h: lh, ..r },
                r.x,
                top,
                Some((READING, words_style(th.ink_soft))),
                (READ, words_style(th.ink)),
                look.out(0, MOVE_MS),
                travel,
                ground,
            );
        }
        _ => {
            let _ = paint::text(surface, r.x, top, words_style(th.ink_faint), WAITING, r.w);
        }
    }
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    for (at, part) in BARS.iter().enumerate() {
        let y = r.y + lh + scaled(&th, 6) + at as i32 * scaled(&th, 18);
        let bar = ShellRect {
            x: r.x,
            y: y + (scaled(&th, 16) - bar_h) / 2,
            w: libm::roundf(r.w as f32 * part) as i32,
            h: bar_h,
        };
        if look.state == ShellPartStateV1::Done {
            // The bars go as the lines come, one after another.
            let t = if look.at_rest_now() {
                1.0
            } else {
                ease_out(stagger::stagger(look.since_ms, at, STAGGER_MS * 2, SHOW_MS))
            };
            if t < 1.0 {
                draw_bar(surface, bar, None, 1.0 - t);
            }
            let (dy, strength) = stagger::rise(t, rise);
            let _ = paint::text(
                surface,
                r.x,
                th.text_top(y + scaled(&th, 8), 12) + libm::roundf(dy) as i32,
                th.text(12, kit::faded(ground, th.ink_soft, strength)),
                LINES[at],
                r.w,
            );
        } else {
            draw_bar(surface, bar, sheen, 1.0);
        }
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(SHOW_MS + STAGGER_MS * 2 + MOVE_MS),
        _ => false,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "shimmer-loader",
    group: ShellPartGroupV1::Effects,
    name: "文字の上を通る光",
    role: "まだ読み込み中の文字と、これから来る行の棒の上を、光が一つ通る。読み終わると光は止まり、棒が読んだ行に順に替わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 5_000,
    ..PartV1::BASE
};
