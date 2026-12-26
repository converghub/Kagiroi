//! card（カード）: a panel's card (`widgets::card`) holding one thing: a
//! title and a few lines of what it is. Its outline brightens when the
//! pointer comes, and a short band runs along its top while the work it
//! stands for goes on.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAND_MS, SHOW_MS, STAGGER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets;
use super::super::motion::stagger;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

/// Lines of what a card holds: a key and its value, each a line.
pub(in super::super) fn draw_pairs(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    w: i32,
    pairs: &[(&str, &str)],
    dim: bool,
    arriving: Option<u64>,
    ground: Rgb,
) {
    let th = surface.th;
    let keys = th.text(12, [0; 3]);
    let key_w = pairs
        .iter()
        .map(|(key, _)| paint::measure(key, keys))
        .max()
        .unwrap_or(0);
    let gap = scaled(&th, 12);
    let rise = super::super::super::motion::RISE_PX * th.font_scale as f32 / 100.0 * 0.7;
    for (at, (key, value)) in pairs.iter().enumerate() {
        // Lines that arrive come up one after another.
        let (dy, strength) = match arriving {
            Some(since) => {
                let t = ease_out(stagger::stagger(since, at, STAGGER_MS, SHOW_MS));
                stagger::rise(t, rise)
            }
            None => (0.0, 1.0),
        };
        let line_y = y + at as i32 * pair_h(&th) + libm::roundf(dy) as i32;
        let (key_ink, value_ink) = if dim {
            (th.ink_dim, th.ink_dim)
        } else {
            (th.ink_faint, th.ink_soft)
        };
        let _ = paint::text(
            surface,
            x,
            line_y,
            th.text(12, kit::faded(ground, key_ink, strength)),
            key,
            key_w + 1,
        );
        let _ = paint::text(
            surface,
            x + key_w + gap,
            line_y,
            th.text(12, kit::faded(ground, value_ink, strength)),
            value,
            (w - key_w - gap).max(0),
        );
    }
}

/// How high a line of `draw_pairs` is.
pub(in super::super) fn pair_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// True while lines that arrive `since` ago still move.
pub(in super::super) fn pairs_arriving(count: usize, since_ms: u64) -> bool {
    since_ms < stagger::stagger_total(count, STAGGER_MS, SHOW_MS)
}

/// The band that runs along the top of `card` while its work goes on,
/// `elapsed_ms` into the running.
pub(in super::super) fn draw_band(surface: &mut Surface<'_>, card: ShellRect, elapsed_ms: u64) {
    let th = surface.th;
    let t = (elapsed_ms % BAND_MS) as f32 / BAND_MS as f32;
    kit::band(surface, card, scaled(&th, 2), t, th.brand, th.brand_low);
}

/// A card's outline lit `lit` of the way by the pointer.
pub(in super::super) fn draw_lit(surface: &mut Surface<'_>, card: ShellRect, lit: f32) {
    let th = surface.th;
    if lit > 0.0 {
        paint::stroke_round_rect(
            surface,
            card,
            th.radius(),
            th.ink_faint,
            (110.0 * lit.clamp(0.0, 1.0)) as u8,
        );
    }
}

// ---- the sample -------------------------------------------------------------------

const PAIRS: [(&str, &str); 2] = [("変更", "displayos の 1 ファイル"), ("複製した VM", "合格")];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 260), scaled(th, 84))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    widgets::card(surface, r);
    let dim = look.state == ShellPartStateV1::Disabled;
    match look.state {
        ShellPartStateV1::Hover => draw_lit(surface, r, look.out(0, TOUCH_MS)),
        ShellPartStateV1::Running if look.clock_ms != 0 => draw_band(surface, r, look.clock_ms),
        ShellPartStateV1::Running => draw_band(surface, r, BAND_MS / 2),
        _ => {}
    }
    let pad = scaled(&th, 12);
    let title = th
        .text(13, if dim { th.ink_dim } else { th.ink })
        .semibold();
    let _ = paint::text(
        surface,
        r.x + pad,
        r.y + pad,
        title,
        "接続待ちの accept4 を止める",
        r.w - pad * 2,
    );
    draw_pairs(
        surface,
        r.x + pad,
        r.y + pad + scaled(&th, 26),
        r.w - pad * 2,
        &PAIRS,
        dim,
        None,
        th.card,
    );
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0,
        _ => false,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "card",
    group: ShellPartGroupV1::Base,
    name: "カード",
    role: "一つのことをまとめて見せる面。指が来ると縁が明るくなり、作業中は上の縁を帯が走る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: BAND_MS * 3,
    ..PartV1::BASE
};
