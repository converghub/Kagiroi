//! form-field（入力欄の枠）: a field with its name above it and a line
//! under it that says what to write, or what came of it. The name takes the
//! accent while the field has the keyboard. While what was written is
//! checked a ring turns at the field's end; then the line under it makes
//! way for what was found, with its mark, or for why it was not.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::field::{self, Edit, Frame, Tone};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// What a field says about itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Labels<'a> {
    pub name: &'a str,
    /// Must be written: a small word after the name says so.
    pub required: bool,
}

/// What the line under a field says: its words, their color, and a ring or
/// a mark before them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Note<'a> {
    pub words: &'a str,
    pub color: Rgb,
    pub lead: Lead,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Lead {
    None,
    /// A mark, drawn this far.
    Mark(kit::Mark, f32),
    /// Something is checked: a ring turning on the motion clock.
    Ring(Option<u64>),
}

/// How high the name above a field is.
fn name_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// How high the line under a field is.
fn note_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// The field's box inside a whole of `r`.
pub(in super::super) fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y + name_h(th),
        w: r.w,
        h: field::height(th),
    }
}

/// How high a whole field is.
pub(in super::super) fn height(th: &ShellThemeV1) -> i32 {
    name_h(th) + field::height(th) + note_h(th)
}

/// A whole field in `r`: its name (in the accent `focus` of the way), its
/// box with `edit` in it, and the line under it, which makes way for `note`
/// from `before` `swap` of the way.
pub(in super::super) fn draw_form_field(
    surface: &mut Surface<'_>,
    r: ShellRect,
    labels: &Labels<'_>,
    frame: Frame,
    edit: &Edit<'_>,
    caret: f32,
    note: &Note<'_>,
    before: Option<&Note<'_>>,
    swap: f32,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let name_cy = r.y + name_h(&th) / 2 - scaled(&th, 2);
    let name_ink = if frame.dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_soft, accent, frame.focus)
    };
    let w = kit::text_in(
        surface,
        r,
        r.x + scaled(&th, 2),
        th.text_top(name_cy, 12),
        th.text(12, name_ink),
        labels.name,
    );
    if labels.required {
        let _ = kit::text_in(
            surface,
            r,
            r.x + scaled(&th, 2) + w + scaled(&th, 6),
            th.text_top(name_cy, 11),
            th.text(11, if frame.dim { th.ink_dim } else { th.attention }),
            "必須",
        );
    }
    let field = field_rect(&th, r);
    field::draw_frame(surface, field, frame, accent);
    let pad = field::pad(&th);
    let cy = field.y + field.h / 2;
    let mut end = 0;
    if let Lead::Ring(clock) = note.lead {
        let size = scaled(&th, 14);
        kit::ring(
            surface,
            (field.right() - pad - size / 2) as f32,
            cy as f32,
            size as f32 / 2.0 - 1.0,
            (size as f32 * 1.5 / 14.0).max(1.0),
            (th.line, th.line_alpha.saturating_mul(2).clamp(40, 90)),
            th.brand,
            clock,
            1.0,
        );
        end = size + scaled(&th, 6);
    }
    let clip = ShellRect {
        x: field.x + pad,
        y: field.y + 1,
        w: field.w - pad * 2 - end,
        h: field.h - 2,
    };
    let ink = if frame.dim { th.ink_dim } else { th.ink };
    let _ = field::draw_edit(surface, clip, cy, edit, caret, ink, accent);
    // The line under it.
    let line = ShellRect {
        x: r.x,
        y: field.bottom(),
        w: r.w,
        h: r.bottom() - field.bottom(),
    };
    let note_cy = field.bottom() + note_h(&th) / 2 + scaled(&th, 2);
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.6;
    let one = |surface: &mut Surface<'_>, n: &Note<'_>, strength: f32, dy: f32| {
        if strength <= 0.0 {
            return;
        }
        let cy = note_cy + libm::roundf(dy) as i32;
        let mut x = r.x + scaled(&th, 2);
        if let Lead::Mark(mark, drawn) = n.lead {
            let size = scaled(&th, 12);
            let color = kit::faded(
                ground,
                match mark {
                    kit::Mark::Check => th.ok,
                    kit::Mark::Cross => th.attention,
                },
                strength,
            );
            kit::mark(
                surface,
                x as f32,
                (cy - size / 2) as f32,
                size as f32,
                mark,
                drawn,
                color,
            );
            x += size + scaled(&th, 6);
        }
        let _ = kit::text_in(
            surface,
            line,
            x,
            th.text_top(cy, 11),
            th.text(11, kit::faded(ground, n.color, strength)),
            n.words,
        );
    };
    match before.filter(|b| b.words != note.words && swap < 1.0) {
        Some(old) => {
            let place = super::super::motion::swap::swap(swap, travel);
            one(surface, old, place.old_strength, place.old_dy);
            one(surface, note, place.new_strength, place.new_dy);
        }
        None => one(surface, note, 1.0, 0.0),
    }
}

// ---- the sample: a command of the launcher ---------------------------------------------

const LABELS: Labels<'static> = Labels {
    name: "起動項目のコマンド",
    required: true,
};
const COMMAND: &str = "rg --files";
const MISTYPED: &str = "rgg --files";

fn help(th: &ShellThemeV1) -> Note<'static> {
    Note {
        words: "端末で打つのと同じ形で書きます",
        color: th.ink_faint,
        lead: Lead::None,
    }
}

fn checking(th: &ShellThemeV1) -> Note<'static> {
    Note {
        words: "コマンドがあるか確かめています",
        color: th.ink_soft,
        lead: Lead::None,
    }
}

fn found(th: &ShellThemeV1, drawn: f32) -> Note<'static> {
    Note {
        words: "/usr/bin/rg がありました（ripgrep 14.1.1）",
        color: th.ink_soft,
        lead: Lead::Mark(kit::Mark::Check, drawn),
    }
}

fn not_found(th: &ShellThemeV1, drawn: f32) -> Note<'static> {
    Note {
        words: "rgg というコマンドはありません",
        color: th.attention,
        lead: Lead::Mark(kit::Mark::Cross, drawn),
    }
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 280)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th) + scaled(th, 8), height(th) + scaled(th, 4))
}

fn whole(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 2),
        w: width(th),
        h: height(th),
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let clock = (look.clock_ms != 0).then_some(look.clock_ms);
    let frame = match state {
        ShellPartStateV1::Hover => Frame {
            lit: kit::eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Pressed => Frame {
            lit: 1.0,
            pressed: true,
            focus: kit::eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Running => Frame::REST,
        ShellPartStateV1::Done => Frame {
            tone: Tone::Good(1.0 - kit::eased(since, MOVE_MS + SHOW_MS, SHOW_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Failed => Frame {
            tone: Tone::Wrong(kit::eased(since, 0, TOUCH_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Disabled => Frame {
            dim: true,
            ..Frame::REST
        },
        ShellPartStateV1::Idle => Frame::REST,
    };
    let text = if state == ShellPartStateV1::Failed {
        MISTYPED
    } else {
        COMMAND
    };
    let (note, before) = match state {
        ShellPartStateV1::Running => (
            Note {
                lead: Lead::Ring(clock),
                ..checking(&th)
            },
            Some(help(&th)),
        ),
        ShellPartStateV1::Done => (found(&th, kit::landed(since)), Some(checking(&th))),
        ShellPartStateV1::Failed => (not_found(&th, kit::landed(since)), Some(checking(&th))),
        ShellPartStateV1::Disabled => (
            Note {
                words: "パッケージが決めるので、ここでは直せません",
                ..help(&th)
            },
            None,
        ),
        _ => (help(&th), None),
    };
    draw_form_field(
        surface,
        whole(&th, r),
        &LABELS,
        frame,
        &Edit::plain(text),
        if state == ShellPartStateV1::Pressed {
            kit::eased(since, 0, TOUCH_MS)
        } else {
            0.0
        },
        &note,
        before.as_ref(),
        kit::eased(since, 0, MOVE_MS),
        look.live,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        // The ring turns while what was written is checked.
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS + SHOW_MS * 2),
        ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => look.trying && look.value_within(TOUCH_MS),
    }
}

// ---- the sample to try: check what was written -----------------------------------------

/// How long the sample takes to look for the command.
const CHECK_MS: u64 = 900;
/// The sample's value: the field has the keyboard, and the mistyped
/// command is written.
const FOCUS: u16 = 1;
const MISTAKE: u16 = 2;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 34))
}

fn try_buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 2] {
    let h = scaled(th, 26);
    let y = r.bottom() - h - scaled(th, 2);
    let first = widgets::button_width(th, "確かめる");
    let second = widgets::button_width(th, "誤った例で確かめる");
    [
        (
            ShellRect {
                x: r.x + scaled(th, 4),
                y,
                w: first,
                h,
            },
            "確かめる",
        ),
        (
            ShellRect {
                x: r.x + scaled(th, 4) + first + scaled(th, 6),
                y,
                w: second,
                h,
            },
            "誤った例で確かめる",
        ),
    ]
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && (look.at_rest_now() || look.since_ms >= CHECK_MS)
    {
        look.state = if tried.value & MISTAKE != 0 {
            ShellPartStateV1::Failed
        } else {
            ShellPartStateV1::Done
        };
        look.from = Some(ShellPartStateV1::Running);
        if !look.at_rest_now() {
            look.since_ms -= CHECK_MS;
        }
    }
    look
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let clock = (look.clock_ms != 0).then_some(look.clock_ms);
    let focus = look.value & FOCUS != 0;
    let touch = look.touch_of(0);
    let focus_t = if look.value != look.was && look.value_since_ms != super::super::REST {
        let t = kit::eased(
            Some(look.value_since_ms).filter(|_| look.clock_ms != 0),
            0,
            TOUCH_MS,
        );
        if focus { t } else { 1.0 - t }
    } else {
        f32::from(u8::from(focus))
    };
    let frame = Frame {
        lit: widgets::touch_amount(touch, None, false),
        pressed: touch == Touch::Pressed,
        focus: focus_t,
        tone: match state {
            ShellPartStateV1::Done => {
                Tone::Good(1.0 - kit::eased(since, MOVE_MS + SHOW_MS, SHOW_MS))
            }
            ShellPartStateV1::Failed => Tone::Wrong(kit::eased(since, 0, TOUCH_MS)),
            _ => Tone::Plain,
        },
        dim: false,
    };
    let text = if look.value & MISTAKE != 0 {
        MISTYPED
    } else {
        COMMAND
    };
    let (note, before) = match state {
        ShellPartStateV1::Running => (
            Note {
                lead: Lead::Ring(clock),
                ..checking(&th)
            },
            None,
        ),
        ShellPartStateV1::Done => (found(&th, kit::landed(since)), Some(checking(&th))),
        ShellPartStateV1::Failed => (not_found(&th, kit::landed(since)), Some(checking(&th))),
        _ => (help(&th), None),
    };
    draw_form_field(
        surface,
        whole(&th, r),
        &LABELS,
        frame,
        &Edit::plain(text),
        focus_t,
        &note,
        before.as_ref(),
        kit::eased(since, 0, MOVE_MS),
        look.live,
        look.ground,
    );
    let checking = state == ShellPartStateV1::Running;
    for (at, (b, words)) in try_buttons(&th, r).iter().enumerate() {
        if checking {
            kit::disabled_button(surface, *b, words);
        } else {
            let touch = look.touch_of(at as u8 + 1);
            widgets::button(
                surface,
                *b,
                words,
                ButtonLevel::Normal,
                widgets::touch_amount(touch, None, false),
                touch == Touch::Pressed,
            );
        }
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
    if look.trying && look.state != ShellPartStateV1::Running {
        out.push(field_rect(th, whole(th, r)));
        for (b, _) in try_buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    if look.state == ShellPartStateV1::Running {
        return None;
    }
    let idle = ShellPartsTryV1 {
        state: ShellPartStateV1::Idle,
        from: None,
        at_ms: now_ms,
        ..*tried
    };
    Some(match control {
        // The field takes the keyboard, or lets it go; what came of the
        // last check is put away.
        0 => idle.valued(tried.value ^ FOCUS, now_ms),
        1 => idle
            .valued(tried.value & !(MISTAKE | FOCUS), now_ms)
            .going(ShellPartStateV1::Running, now_ms),
        2 => idle
            .valued((tried.value | MISTAKE) & !FOCUS, now_ms)
            .going(ShellPartStateV1::Running, now_ms),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "form-field",
    group: ShellPartGroupV1::Base,
    name: "入力欄の枠",
    role: "名前・入力・説明・誤りの文言をひとまとめにする",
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
    play_ms: CHECK_MS + MOVE_MS + SHOW_MS * 2,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};
