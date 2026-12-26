//! tag-input（札の入力）: words held as tags in a field, as the permissions
//! a package asks for (`[caps]` of its manifest). A tag that is added grows
//! out to its width as its words come, and the ones after it make room; one
//! that is taken out closes up and the others close in. Words that cannot be
//! a tag stay typed, marked, with why under the field.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::field::{self, Edit, Frame, Tone};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How high a tag is.
pub(in super::super) fn tag_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

fn tag_style(th: &ShellThemeV1, color: Rgb) -> crate::ui::text::vector::VectorTextStyle {
    kit::digits(th.text(11, color))
}

/// How wide the tag of `words` is, with its button that takes it out.
pub(in super::super) fn tag_w(th: &ShellThemeV1, words: &str) -> i32 {
    paint::measure(words, tag_style(th, [0; 3])) + scaled(th, 8) + scaled(th, 18)
}

/// A tag with its left end at `x` and its middle at `cy`, `grown` (0.0 to
/// 1.0, a little past on its way) of its width and `strength` of the way
/// in; the button at its right end lit `lit`. Returns how wide it is now.
pub(in super::super) fn draw_tag(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    words: &str,
    grown: f32,
    strength: f32,
    lit: f32,
    dim: bool,
    ground: Rgb,
) -> i32 {
    let th = surface.th;
    let full = tag_w(&th, words);
    let w = libm::roundf(full as f32 * grown.max(0.0)) as i32;
    if w <= 0 || strength <= 0.0 {
        return w.max(0);
    }
    let h = tag_h(&th);
    let r = ShellRect {
        x,
        y: cy - h / 2,
        w,
        h,
    };
    let radius = scaled(&th, 5);
    let strength = strength.clamp(0.0, 1.0);
    paint::fill_round_rect(surface, r, radius, th.line, (20.0 * strength) as u8);
    paint::stroke_round_rect(surface, r, radius, th.line, (44.0 * strength) as u8);
    let ink = if dim { th.ink_dim } else { th.ink_soft };
    let style = tag_style(&th, kit::faded(ground, ink, strength));
    let _ = kit::text_in(
        surface,
        r,
        x + scaled(&th, 8),
        th.text_top(cy, 11),
        style,
        words,
    );
    if !dim {
        let bx = r.right() - scaled(&th, 16);
        let b = ShellRect {
            x: bx,
            y: cy - scaled(&th, 7),
            w: scaled(&th, 14),
            h: scaled(&th, 14),
        };
        if lit > 0.0 {
            paint::fill_round_rect(
                surface,
                kit::intersect(b, r),
                scaled(&th, 4),
                th.line,
                (f32::from(Touch::Pressed.wash()) * lit) as u8,
            );
        }
        let ink = kit::faded(ground, paint::mix(th.ink_faint, th.ink, lit), strength);
        let arm = scaled(&th, 3) as f32;
        let (cx, cyy) = ((b.x + b.w / 2) as f32, (b.y + b.h / 2) as f32);
        kit::inside(surface, r, |surface, at| {
            let (dx, dy) = ((at.x - r.x) as f32, (at.y - r.y) as f32);
            for (a, z) in [((-arm, -arm), (arm, arm)), ((arm, -arm), (-arm, arm))] {
                paint::line(
                    surface,
                    (cx + dx + a.0, cyy + dy + a.1),
                    (cx + dx + z.0, cyy + dy + z.1),
                    1.2,
                    ink,
                    255,
                );
            }
        });
    }
    w
}

/// Where tags `widths` wide stand in a field's room from `x`, `w` wide,
/// lines `line_h` apart from `y`: a line holds as many as fit. Returns the
/// left end and the line of each, and where typing goes after them.
fn flow(
    th: &ShellThemeV1,
    x: i32,
    w: i32,
    widths: &[i32],
    typing_w: i32,
) -> (alloc::vec::Vec<(i32, usize)>, (i32, usize)) {
    let gap = scaled(th, 4);
    let mut out = alloc::vec::Vec::with_capacity(widths.len());
    let (mut at, mut line) = (x, 0);
    for tw in widths {
        if at > x && at + tw > x + w {
            at = x;
            line += 1;
        }
        out.push((at, line));
        if *tw > 0 {
            at += tw + gap;
        }
    }
    if at > x && at + typing_w > x + w {
        at = x;
        line += 1;
    }
    (out, (at, line))
}

extern crate alloc;

// ---- the sample: the permissions a package asks for -----------------------------------

/// The tags of the sample, in the order they stand: what claude-code asks
/// for, then what can be added, the last of which is not taken.
const TAGS: [&str; 5] = [
    "net:api.anthropic.com",
    "fs:home:rw",
    "fs:tmp",
    "net:claude.ai",
    "fs:/",
];
/// The tags there as the sample starts.
const AT_START: u16 = 0b00011;
/// The tag typed last was not taken.
const REFUSED: u16 = 0x80;
const WHY: &str = "根（/）全体は渡せません";

fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn field_h(th: &ShellThemeV1, lines: usize) -> i32 {
    line_h(th) * lines as i32 + scaled(th, 6)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), field_h(th, 1) + scaled(th, 26))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), field_h(th, 2) + scaled(th, 26))
}

/// One state of the field: the tags there and how far each has come, what
/// is typed, and how it looks.
struct Field<'a> {
    tags: [(f32, f32); 5],
    typed: &'a str,
    caret: f32,
    frame: Frame,
    lit: Option<usize>,
    note: Option<(&'a str, Rgb, f32)>,
    placeholder: bool,
    wrong: bool,
}

/// Where everything of a field stands: its box, each tag's left end, line
/// and width, each tag's button and where typing goes.
struct Placed {
    box_r: ShellRect,
    tags: [(i32, i32, i32); 5],
    buttons: [Option<ShellRect>; 5],
    typing: ShellRect,
}

fn place(th: &ShellThemeV1, r: ShellRect, field: &Field<'_>, lines: usize) -> Placed {
    let pad = field::pad(th);
    let style = th.text(field::PX, th.ink);
    // Typing needs the room of what is typed, or of what shows while
    // nothing is, or of the caret alone.
    let typing_w = if !field.typed.is_empty() {
        paint::measure(field.typed, style)
    } else if field.placeholder {
        paint::measure("権限を足す", style)
    } else {
        scaled(th, 12)
    };
    let widths: [i32; 5] = core::array::from_fn(|k| {
        let (grown, _) = field.tags[k];
        libm::roundf(tag_w(th, TAGS[k]) as f32 * grown.max(0.0)) as i32
    });
    let inner_w = r.w - pad * 2 + scaled(th, 4);
    let (places, (tx, tline)) = flow(th, r.x + pad - scaled(th, 4), inner_w, &widths, typing_w);
    let used = places
        .iter()
        .zip(widths)
        .filter(|(_, w)| *w > 0)
        .map(|((_, line), _)| line + 1)
        .max()
        .unwrap_or(1)
        .max(tline + 1)
        .min(lines);
    let box_r = ShellRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: field_h(th, used),
    };
    let lh = line_h(th);
    let cy_of = |line: usize| box_r.y + scaled(th, 3) + line as i32 * lh + lh / 2;
    let mut tags = [(0, 0, 0); 5];
    let mut buttons = [None; 5];
    for (k, ((x, line), w)) in places.iter().zip(widths).enumerate() {
        if w <= 0 || *line >= lines {
            continue;
        }
        let cy = cy_of(*line);
        tags[k] = (*x, cy, w);
        if field.tags[k].0 >= 1.0 {
            buttons[k] = Some(ShellRect {
                x: x + w - scaled(th, 18),
                y: cy - scaled(th, 9),
                w: scaled(th, 18),
                h: scaled(th, 18),
            });
        }
    }
    let cy = cy_of(tline.min(lines - 1));
    let typing = ShellRect {
        x: tx,
        y: cy - lh / 2,
        w: (box_r.right() - pad - tx).max(0),
        h: lh,
    };
    Placed {
        box_r,
        tags,
        buttons,
        typing,
    }
}

/// Draws the field in `r` with its tags.
fn draw_field(
    surface: &mut Surface<'_>,
    r: ShellRect,
    field: &Field<'_>,
    accent: Rgb,
    ground: Rgb,
    lines: usize,
) {
    let th = surface.th;
    let placed = place(&th, r, field, lines);
    field::draw_frame(surface, placed.box_r, field.frame, accent);
    for (k, (x, cy, w)) in placed.tags.iter().enumerate() {
        if *w <= 0 {
            continue;
        }
        let (grown, strength) = field.tags[k];
        let lit = if field.lit == Some(k) { 1.0 } else { 0.0 };
        let _ = draw_tag(
            surface,
            *x,
            *cy,
            TAGS[k],
            grown,
            strength,
            lit,
            field.frame.dim,
            th.card,
        );
    }
    let clip = placed.typing;
    let cy = clip.y + clip.h / 2;
    if field.placeholder && field.typed.is_empty() {
        field::draw_placeholder(surface, clip, cy, "権限を足す", 1.0, th.card);
    }
    if !field.typed.is_empty() || field.caret > 0.0 {
        let ink = if field.frame.dim { th.ink_dim } else { th.ink };
        let room = ShellRect {
            x: clip.x + scaled(&th, 2),
            w: clip.w - scaled(&th, 2),
            ..clip
        };
        let _ = field::draw_edit(
            surface,
            room,
            cy,
            &Edit::plain(field.typed),
            field.caret,
            ink,
            accent,
        );
        if field.wrong {
            let w = paint::measure(field.typed, th.text(field::PX, ink));
            paint::fill_rect(
                surface,
                kit::intersect(
                    ShellRect {
                        x: room.x,
                        y: cy + scaled(&th, 8),
                        w,
                        h: scaled(&th, 2),
                    },
                    clip,
                ),
                th.attention,
            );
        }
    }
    if let Some((words, color, strength)) = field.note {
        let style = th.text(11, kit::faded(ground, color, strength));
        let _ = kit::text_in(
            surface,
            r,
            r.x + scaled(&th, 4),
            placed.box_r.bottom() + scaled(&th, 6),
            style,
            words,
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let state = look.state;
    let mut tags = [(0.0f32, 0.0f32); 5];
    tags[0] = (1.0, 1.0);
    tags[1] = (1.0, 1.0);
    let mut field = Field {
        tags,
        typed: "",
        caret: 0.0,
        frame: Frame::REST,
        lit: None,
        note: None,
        placeholder: true,
        wrong: false,
    };
    match state {
        ShellPartStateV1::Hover => field.frame.lit = kit::eased(since, 0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            field.frame.lit = 1.0;
            field.frame.pressed = true;
            field.frame.focus = kit::eased(since, 0, TOUCH_MS);
            field.caret = field.frame.focus;
            field.placeholder = false;
        }
        ShellPartStateV1::Running => {
            field.frame.focus = 1.0;
            field.typed = "fs:tmp";
            field.caret = 1.0;
        }
        ShellPartStateV1::Done => {
            field.frame.focus = 1.0;
            field.caret = 1.0;
            field.placeholder = false;
            field.tags[2] = (grow(since), kit::eased(since, TOUCH_MS / 2, SHOW_MS));
        }
        ShellPartStateV1::Failed => {
            field.frame.focus = 1.0;
            field.frame.tone = Tone::Wrong(kit::eased(since, 0, TOUCH_MS));
            field.typed = "fs:/";
            field.caret = 1.0;
            field.wrong = true;
            field.note = Some((WHY, th.attention, kit::eased(since, 0, SHOW_MS)));
        }
        ShellPartStateV1::Disabled => {
            field.frame.dim = true;
            field.placeholder = false;
            field.note = Some((
                "署名されたパッケージの権限は変えられません",
                th.ink_faint,
                1.0,
            ));
        }
        ShellPartStateV1::Idle => {}
    }
    draw_field(surface, r, &field, look.live, look.ground, 1);
}

/// How far a tag that is added has grown `since` after: a little past its
/// width and back.
fn grow(since: Option<u64>) -> f32 {
    since.map_or(1.0, |t| ease_spring(progress(t, SHOW_MS)))
}

/// How far a tag that is taken out is still there.
fn shrink(since: Option<u64>) -> f32 {
    since.map_or(0.0, |t| 1.0 - ease_out(progress(t, MOVE_MS)))
}

const CHANGE_MS: u64 = SHOW_MS + TOUCH_MS / 2;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(CHANGE_MS),
        ShellPartStateV1::Failed => look.within(SHOW_MS),
        _ => false,
    }
}

// ---- the sample to try -----------------------------------------------------------------

fn present(value: u16, k: usize) -> bool {
    ((value ^ AT_START) >> k) & 1 == 1
}

/// The next tag the place of typing adds: the first one not there after
/// the two the package asks for.
fn next_tag(value: u16) -> Option<usize> {
    (2..TAGS.len()).find(|k| !present(value, *k))
}

fn try_field(th: &ShellThemeV1, look: &PartLook) -> Field<'static> {
    let since = look.value_since();
    let (now, was) = (look.value, look.was);
    let tags: [(f32, f32); 5] =
        core::array::from_fn(|k| match (present(was, k), present(now, k)) {
            (false, true) => (grow(since), kit::eased(since, TOUCH_MS / 2, SHOW_MS)),
            (true, false) => {
                let left = shrink(since);
                (left, left)
            }
            (_, there) => {
                let v = f32::from(u8::from(there));
                (v, v)
            }
        });
    let refused = now & REFUSED != 0;
    let lit = (0..TAGS.len()).find(|k| look.touch_of(*k as u8) != Touch::Rest && present(now, *k));
    Field {
        tags,
        typed: if refused { TAGS[4] } else { "" },
        caret: 1.0,
        frame: Frame {
            focus: 1.0,
            tone: if refused {
                Tone::Wrong(if was & REFUSED == 0 {
                    kit::eased(since, 0, TOUCH_MS)
                } else {
                    1.0
                })
            } else {
                Tone::Plain
            },
            ..Frame::REST
        },
        lit,
        note: refused.then_some((WHY, th.attention, 1.0)),
        placeholder: true,
        wrong: refused,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            let field = try_field(&th, look);
            draw_field(surface, r, &field, look.live, look.ground, 2);
        } else {
            draw_state(surface, r, look);
        }
    });
}

/// The controls of the sample to try, laid out as `draw` lays them: the
/// buttons of the tags there, then the place typing goes.
fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    // Lay the field out at rest, where it stands once the change is over.
    let mut rest = *look;
    rest.value_since_ms = super::super::REST;
    let placed = place(th, r, &try_field(th, &rest), 2);
    for b in placed.buttons.iter().flatten() {
        out.push(*b);
    }
    let typing = placed.typing;
    if next_tag(look.value).is_some() || look.value & REFUSED != 0 {
        out.push(ShellRect {
            w: typing.w.max(scaled(th, 40)).min(r.right() - typing.x),
            ..typing
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let there: alloc::vec::Vec<usize> = (0..TAGS.len()).filter(|k| present(v, *k)).collect();
    let control = usize::from(control);
    let next = if let Some(k) = there.get(control) {
        // Take the tag out.
        (v ^ (1 << k)) & !REFUSED
    } else if control == there.len() {
        if v & REFUSED != 0 {
            // What was refused is let go.
            v & !REFUSED
        } else {
            match next_tag(v) {
                // The root is not taken: it stays typed, marked.
                Some(4) => v | REFUSED,
                Some(k) => v ^ (1 << k),
                None => return None,
            }
        }
    } else {
        return None;
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tag-input",
    group: ShellPartGroupV1::Base,
    name: "札の入力",
    role: "絞り込みの言葉や権限の名前を、札として足し外しする",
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
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
