//! segmented-control（区切られた選択）: one face cut into a few, one of
//! which is chosen: how a list is shown. The chosen one stands on a raised
//! piece that moves to another on the parts' spring and takes its width on
//! the way; chosen again on its way, it turns from where it is at the
//! speed it has.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How the face shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super::super) struct Segments<'a> {
    pub labels: &'a [&'a str],
    /// Where the raised piece stands, in segments from the left; between
    /// two while it moves, and a little past one on its spring.
    pub at: f32,
    /// The chosen one: its words are strongest.
    pub chosen: usize,
    /// The segment the pointer is on, and how far its touch has come, and
    /// whether it is held down.
    pub lit: Option<(usize, f32, bool)>,
    pub dim: bool,
}

/// How high the face is.
pub(in super::super::super) fn height(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// Where each segment of `labels` lies in a face starting at `x`. One that
/// says a single sign takes less room than one with words.
pub(in super::super::super) fn spans(
    th: &ShellThemeV1,
    labels: &[&str],
    x: i32,
) -> [(i32, i32); 8] {
    let mut out = [(0, 0); 8];
    let inset = scaled(th, 3);
    let mut at = x + inset;
    for (slot, label) in out.iter_mut().zip(labels) {
        let least = scaled(th, if label.chars().count() == 1 { 40 } else { 56 });
        let w = (paint::measure(label, th.text(12, [0; 3])) + scaled(th, 28)).max(least);
        *slot = (at, w);
        at += w;
    }
    out
}

/// How wide a face of `labels` is.
pub(in super::super::super) fn width(th: &ShellThemeV1, labels: &[&str]) -> i32 {
    let s = spans(th, labels, 0);
    let last = s[labels.len().saturating_sub(1)];
    last.0 + last.1 + scaled(th, 3)
}

/// The face in `r` as `seg` says.
pub(in super::super::super) fn draw_segments(
    surface: &mut Surface<'_>,
    r: ShellRect,
    seg: &Segments<'_>,
) {
    let th = surface.th;
    let radius = scaled(&th, 8);
    paint::fill_round_rect(surface, r, radius, th.line, if th.dark() { 14 } else { 16 });
    let s = spans(&th, seg.labels, r.x);
    let n = seg.labels.len();
    if n == 0 {
        return;
    }
    // The raised piece, between the two segments it stands between.
    let at = seg.at.clamp(-0.3, n as f32 - 0.7);
    let i = (libm::floorf(at).max(0.0) as usize).min(n - 1);
    let j = (i + 1).min(n - 1);
    let f = at - i as f32;
    let lerp = |a: i32, b: i32| a as f32 + (b - a) as f32 * f;
    let x = lerp(s[i].0, s[j].0);
    let w = lerp(s[i].1, s[j].1);
    let inset = scaled(&th, 3);
    let piece = ShellRect {
        x: libm::roundf(x) as i32,
        y: r.y + inset,
        w: libm::roundf(w) as i32,
        h: r.h - inset * 2,
    };
    let raised = if th.dark() {
        paint::mix(th.card, th.ink, 0.12)
    } else {
        th.card
    };
    if seg.dim {
        paint::fill_round_rect(surface, piece, radius - 2, th.line, 18);
    } else {
        paint::fill_round_rect(surface, piece, radius - 2, raised, 255);
        paint::stroke_round_rect(surface, piece, radius - 2, th.line, th.line_alpha.max(30));
    }
    let cy = r.y + r.h / 2;
    for (k, label) in seg.labels.iter().enumerate() {
        let (sx, sw) = s[k];
        let cell = ShellRect {
            x: sx,
            y: r.y + inset,
            w: sw,
            h: r.h - inset * 2,
        };
        let (lit, held) = match seg.lit {
            Some((on, amount, held)) if on == k && !seg.dim => (amount, held),
            _ => (0.0, false),
        };
        if lit > 0.0 && k != seg.chosen {
            paint::fill_round_rect(
                surface,
                cell,
                radius - 2,
                th.line,
                (f32::from(if held {
                    Touch::Pressed.wash()
                } else {
                    Touch::Hover.wash()
                }) * lit
                    * 0.5) as u8,
            );
        }
        // The words over the piece are strongest. Past the first and the
        // last segment the piece is still over their words.
        let over = (1.0 - libm::fabsf(at.clamp(0.0, (n - 1) as f32) - k as f32)).clamp(0.0, 1.0);
        let ink = if seg.dim {
            th.ink_dim
        } else {
            paint::mix(paint::mix(th.ink_faint, th.ink_soft, lit), th.ink, over)
        };
        let style = th.text(12, ink);
        let lw = paint::measure(label, style);
        let _ = kit::text_in(
            surface,
            cell,
            sx + (sw - lw) / 2,
            th.text_top(cy + i32::from(held), 12),
            style,
            label,
        );
    }
}

/// The pixels a segment is across at the look's normal text size: the
/// spring moves in segments and rests by the pixels they are drawn as.
const SEGMENT_PX: f32 = 56.0;

fn rest_at(spring: &Spring) -> u64 {
    kit::spring_rest_ms(spring, SEGMENT_PX)
}

/// Where a spring stands at `now_ms`: exactly where it went once it rests.
fn spring_at(spring: &Spring, now_ms: u64) -> f32 {
    kit::spring_settled(spring, now_ms, SEGMENT_PX).0
}

// ---- the sample: how the processes are shown ------------------------------------------

const LABELS: [&str; 3] = ["一覧", "表", "木"];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th, &LABELS) + scaled(th, 8),
        height(th) + scaled(th, 8),
    )
}

fn face_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = height(th);
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + (r.h - h) / 2,
        w: width(th, &LABELS),
        h,
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let (at, chosen, lit) = match look.state {
        ShellPartStateV1::Hover => (0.0, 0, Some((1, kit::eased(since, 0, TOUCH_MS), false))),
        ShellPartStateV1::Pressed => (0.0, 0, Some((1, 1.0, true))),
        // Chosen: the piece goes to the table on its spring.
        ShellPartStateV1::Done => {
            let spring = Spring {
                from: 0.0,
                speed: 0.0,
                to: 1.0,
                at_ms: 0,
            };
            (since.map_or(1.0, |t| spring_at(&spring, t)), 1, None)
        }
        _ => (0.0, 0, None),
    };
    draw_segments(
        surface,
        face_rect(&th, r),
        &Segments {
            labels: &LABELS,
            at,
            chosen,
            lit,
            dim: look.state == ShellPartStateV1::Disabled,
        },
    );
}

/// When the piece of a state shown on its own rests.
fn done_rest_ms() -> u64 {
    rest_at(&Spring {
        from: 0.0,
        speed: 0.0,
        to: 1.0,
        at_ms: 0,
    })
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.clock_ms != 0 && look.clock_ms < rest_at(&look.spring);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(done_rest_ms()),
        _ => false,
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let (at, _) = look.spring_settled(SEGMENT_PX);
    let lit = (0..LABELS.len()).find_map(|k| match look.touch_of(k as u8) {
        Touch::Rest => None,
        touch => Some((k, 1.0, touch == Touch::Pressed)),
    });
    draw_segments(
        surface,
        face_rect(&th, r),
        &Segments {
            labels: &LABELS,
            at,
            chosen: usize::from(look.value),
            lit,
            dim: false,
        },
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
        let face = face_rect(th, r);
        for (x, w) in spans(th, &LABELS, face.x).iter().take(LABELS.len()) {
            out.push(ShellRect {
                x: *x,
                y: face.y,
                w: *w,
                h: face.h,
            });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= LABELS.len() {
        return None;
    }
    let spring = tried.spring().retarget(SPRING, f32::from(control), now_ms);
    Some(tried.valued(u16::from(control), now_ms).with_spring(spring))
}

pub(in super::super::super) const PART: PartV1 = PartV1 {
    id: "segmented-control",
    group: ShellPartGroupV1::Base,
    name: "区切られた選択",
    role: "一つの面を区切って、表示の形（一覧・表）を選ぶ",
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
    play_ms: SHOW_MS * 4,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
