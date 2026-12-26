//! badge（札）: what something is waiting for, doing or has come to, in a
//! word or two in a small outlined tag. When it changes, the old word goes
//! up and the new one comes up into its place; a tag that says the work
//! went well or not draws its mark stroke by stroke.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit};
use crate::ui::text::vector::VectorTextStyle;

/// What a tag says and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Tag<'a> {
    pub words: &'a str,
    pub color: Rgb,
    /// The mark before the words, if any.
    pub mark: Option<kit::Mark>,
}

/// The tag's size of text.
const PX: u16 = 11;

fn style(th: &ShellThemeV1, color: Rgb) -> VectorTextStyle {
    th.text(PX, color)
}

/// How high a tag is.
pub(in super::super) fn height(th: &ShellThemeV1) -> i32 {
    super::super::scaled(th, 18)
}

/// How wide `tag` is.
pub(in super::super) fn width(th: &ShellThemeV1, tag: &Tag<'_>) -> i32 {
    let mark = if tag.mark.is_some() {
        super::super::scaled(th, 14)
    } else {
        0
    };
    paint::measure(tag.words, style(th, tag.color)) + super::super::scaled(th, 14) + mark
}

/// One tag, its right end at `right` and its middle at `cy`, `strength` of
/// the way in from `ground`, moved `dy` down, its mark drawn `drawn` of the
/// way.
fn one(
    surface: &mut Surface<'_>,
    right: i32,
    cy: i32,
    tag: &Tag<'_>,
    strength: f32,
    dy: i32,
    drawn: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let h = height(&th);
    let w = width(&th, tag);
    let r = ShellRect {
        x: right - w,
        y: cy - h / 2 + dy,
        w,
        h,
    };
    outline_and_words(surface, r, tag, strength, drawn, ground);
}

fn outline_and_words(
    surface: &mut Surface<'_>,
    r: ShellRect,
    tag: &Tag<'_>,
    strength: f32,
    drawn: f32,
    ground: Rgb,
) {
    let th = surface.th;
    paint::stroke_round_rect(
        surface,
        r,
        super::super::scaled(&th, 4),
        tag.color,
        (130.0 * strength) as u8,
    );
    let mut x = r.x + super::super::scaled(&th, 7);
    if let Some(mark) = tag.mark {
        let size = super::super::scaled(&th, 10) as f32;
        let color = kit::faded(ground, tag.color, strength);
        kit::mark(
            surface,
            x as f32,
            (r.y + r.h / 2) as f32 - size / 2.0,
            size,
            mark,
            drawn,
            color,
        );
        x += super::super::scaled(&th, 14);
    }
    let words = style(&th, kit::faded(ground, tag.color, strength));
    let _ = paint::text(
        surface,
        x,
        th.text_top(r.y + r.h / 2, PX),
        words,
        tag.words,
        r.right() - x,
    );
}

/// A tag at `now`, its right end at `right` and its middle at `cy`,
/// changing from `before` (if it changed) `t` (eased) of the way: the old
/// one goes up and fades, the new one comes up into its place. Its mark is
/// drawn `drawn` of the way.
pub(in super::super) fn draw_tag(
    surface: &mut Surface<'_>,
    right: i32,
    cy: i32,
    now: &Tag<'_>,
    before: Option<&Tag<'_>>,
    t: f32,
    drawn: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.9;
    match before.filter(|_| t < 1.0) {
        Some(old) => {
            let place = super::super::motion::swap::swap(t, travel);
            one(
                surface,
                right,
                cy,
                old,
                place.old_strength,
                libm::roundf(place.old_dy) as i32,
                1.0,
                ground,
            );
            one(
                surface,
                right,
                cy,
                now,
                place.new_strength,
                libm::roundf(place.new_dy) as i32,
                drawn,
                ground,
            );
        }
        None => one(surface, right, cy, now, 1.0, 0, drawn, ground),
    }
}

/// The tags of the sample: waiting, at work, in, not in, left alone.
fn sample(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    match state {
        ShellPartStateV1::Running => Tag {
            words: "入れ替え中",
            color: th.brand_low,
            mark: None,
        },
        ShellPartStateV1::Done => Tag {
            words: "入れた",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        },
        ShellPartStateV1::Failed => Tag {
            words: "入れられない",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        },
        ShellPartStateV1::Disabled => Tag {
            words: "見送った",
            color: th.ink_faint,
            mark: None,
        },
        _ => Tag {
            words: "確認待ち",
            color: th.attention,
            mark: None,
        },
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    // Room above and below for the words that make way and come.
    (super::super::scaled(th, 120), super::super::scaled(th, 44))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = sample(&th, look.state);
    let before = look.from.map(|from| sample(&th, from));
    let t = look.out(0, MOVE_MS);
    let w = width(&th, &now);
    draw_tag(
        surface,
        r.x + (r.w + w) / 2,
        r.y + r.h / 2,
        &now,
        before.as_ref().filter(|b| b.words != now.words),
        t,
        kit::mark_drawn(look),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    look.within(MOVE_MS.max(kit::MARK_MS))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "badge",
    group: ShellPartGroupV1::Base,
    name: "札",
    role: "待っている・入れ替え中・入れた、のように今の段階を短い言葉で示す。変わると言葉が上へ抜けて入れ替わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + kit::MARK_MS,
    ..PartV1::BASE
};
