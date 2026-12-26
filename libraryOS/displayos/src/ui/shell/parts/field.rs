//! A field to type in, as several parts draw it (a line, several lines,
//! tags, a number, a code, a field with its name and note, a select's box,
//! a search): its box with the pointer's touch, the keyboard's focus and
//! what came of it; the words with the selection, what is being composed
//! in Japanese and the caret; the input's tag, what shows while it is
//! empty and the mark of what came of it.
//!
//! The field draws text it is given; it does not edit. The text, the caret,
//! the selection and what is composed come from the text's owner: its
//! editing goes by the shell's rule of a line (`settings::shell_text_edited`)
//! and its composing by the bottom bar's model of the line
//! (`input_line::ShellInputV1`, which `Edit::of_input` reads). In the parts
//! view the owner is the view itself (`Controls::push_text`).
//!
//! Made for the base group's text-field and moved here so that every group
//! draws its fields alike.

use super::super::input_line::ShellInputV1;
use super::super::layout::ShellRect;
use super::super::paint::{self, Rgb, Surface};
use super::super::theme::ShellThemeV1;
use super::super::widgets::{self, Touch};
use super::{PartLook, kit, scaled};

/// What a field's outline says besides the pointer and the focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tone {
    Plain,
    /// What was typed was taken, this strong (0.0 to 1.0).
    Good(f32),
    /// What was typed was not taken, this strong.
    Wrong(f32),
}

/// How a field's box shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    /// How far the pointer's touch has come, 0.0 to 1.0.
    pub lit: f32,
    pub pressed: bool,
    /// How far the keyboard's focus has come, 0.0 to 1.0.
    pub focus: f32,
    pub tone: Tone,
    pub dim: bool,
}

impl Frame {
    pub(super) const REST: Self = Self {
        lit: 0.0,
        pressed: false,
        focus: 0.0,
        tone: Tone::Plain,
        dim: false,
    };
}

/// The text of a field as its owner has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Edit<'a> {
    pub text: &'a str,
    /// Where the caret stands, in characters.
    pub caret: usize,
    /// What is selected, in characters from and to.
    pub selection: Option<(usize, usize)>,
    /// What is composed at the caret and not typed yet.
    pub preedit: &'a str,
    /// Japanese is composed in the text: the input's tag shows.
    pub kana: bool,
}

impl<'a> Edit<'a> {
    /// `text` with the caret at its end.
    pub(super) fn plain(text: &'a str) -> Self {
        Self {
            text,
            caret: text.chars().count(),
            selection: None,
            preedit: "",
            kana: false,
        }
    }

    /// The line of the bottom bar's model (`ShellInputV1`): its text with
    /// the caret at its end, what is composed behind it and the mode.
    #[allow(dead_code)]
    pub(super) fn of_input(input: &'a ShellInputV1) -> Self {
        let (_, text, preedit) = input.line();
        Self {
            preedit,
            kana: input.kana,
            ..Self::plain(text)
        }
    }

    /// What was typed into a sample to try in the parts view, as its look
    /// carries it: the text, the caret, and what is composed there while
    /// the keyboard types into it.
    #[allow(dead_code)]
    pub(super) fn of_look(look: &'a PartLook) -> Self {
        let typing = look.typing;
        Self {
            text: look.text.as_str(),
            caret: usize::from(look.caret),
            selection: None,
            preedit: if typing { look.preedit.as_str() } else { "" },
            kana: typing && look.kana,
        }
    }
}

/// How high a field is.
pub(super) fn height(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// Corner radius of a field: a button's.
pub(super) const RADIUS: i32 = widgets::BUTTON_RADIUS;

/// Size of a field's text.
pub(super) const PX: u16 = 13;

/// Room between a field's outline and its words.
pub(super) fn pad(th: &ShellThemeV1) -> i32 {
    scaled(th, 10)
}

/// A field's box in `r`: its ground, its outline as `frame` says, and the
/// focus's ring round it.
pub(super) fn draw_frame(surface: &mut Surface<'_>, r: ShellRect, frame: Frame, accent: Rgb) {
    let th = surface.th;
    let fill = if frame.dim { th.tile } else { th.card };
    paint::fill_round_rect(surface, r, RADIUS, fill, 255);
    if frame.pressed && !frame.dim {
        paint::fill_round_rect(surface, r, RADIUS, th.line, Touch::Hover.wash());
    }
    let (tone_color, tone) = match frame.tone {
        Tone::Plain => (accent, 0.0),
        Tone::Good(s) => (th.ok, s.clamp(0.0, 1.0)),
        Tone::Wrong(s) => (th.attention, s.clamp(0.0, 1.0)),
    };
    let lit = if frame.dim {
        0.0
    } else {
        frame.lit.clamp(0.0, 1.0)
    };
    let focus = if frame.dim {
        0.0
    } else {
        frame.focus.clamp(0.0, 1.0)
    };
    let rest = f32::from(th.line_alpha.max(40)) * if frame.dim { 0.6 } else { 1.0 };
    let over = lit.max(focus).max(tone);
    if over < 1.0 {
        paint::stroke_round_rect(surface, r, RADIUS, th.line, (rest * (1.0 - over)) as u8);
    }
    if lit > 0.0 {
        let a = 170.0 * lit * (1.0 - focus.max(tone));
        paint::stroke_round_rect(surface, r, RADIUS, th.ink_faint, a as u8);
    }
    // The ring of the focus or of a value not taken grows out of the
    // outline as it comes.
    let ring = |surface: &mut Surface<'_>, color: Rgb, strength: f32| {
        paint::stroke_round_rect(surface, r, RADIUS, color, (255.0 * strength) as u8);
        let out = libm::roundf(2.0 * strength) as i32;
        if out > 0 {
            paint::stroke_round_rect(
                surface,
                kit::grown(r, out),
                RADIUS + out,
                color,
                (70.0 * strength) as u8,
            );
        }
    };
    if focus > 0.0 {
        ring(surface, accent, focus * (1.0 - tone));
    }
    if tone > 0.0 {
        match frame.tone {
            Tone::Wrong(_) => ring(surface, tone_color, tone),
            _ => paint::stroke_round_rect(surface, r, RADIUS, tone_color, (255.0 * tone) as u8),
        }
    }
}

/// The words of `edit` in `clip`, their middle at `cy`: the selection
/// behind them, what is composed at the caret underlined, and the caret,
/// `caret` (0.0 to 1.0) strong, where typing goes. A text longer than the
/// room moves left so that the caret stays in view. Returns where the caret
/// stands.
pub(super) fn draw_edit(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    cy: i32,
    edit: &Edit<'_>,
    caret: f32,
    ink: Rgb,
    accent: Rgb,
) -> i32 {
    let th = surface.th;
    let style = th.text(PX, ink);
    let composing = th.text(PX, accent);
    let split = edit
        .text
        .char_indices()
        .nth(edit.caret)
        .map_or(edit.text.len(), |(at, _)| at);
    let (before, after) = edit.text.split_at(split);
    let pre_w = paint::measure(edit.preedit, composing);
    let to_caret = paint::measure(before, style) + pre_w;
    let x = clip.x - (to_caret + 2 - clip.w).max(0);
    let top = th.text_top(cy, PX);
    let lh = kit::line_h(style);
    if let Some((from, to)) = edit.selection {
        let (from, to) = (from.min(to), from.max(to));
        let x0 = x + crate::ui::text::vector::pen_offset(edit.text, style, from);
        let x1 = x + crate::ui::text::vector::pen_offset(edit.text, style, to);
        if x1 > x0 {
            kit::inside(surface, clip, |surface, at| {
                let dx = at.x - clip.x;
                let dy = at.y - clip.y;
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: x0 + dx,
                        y: cy - lh / 2 + dy,
                        w: x1 - x0,
                        h: lh,
                    },
                    scaled(&th, 3),
                    accent,
                    64,
                );
            });
        }
    }
    let mut at = x + kit::text_in(surface, clip, x, top, style, before);
    if !edit.preedit.is_empty() {
        let w = kit::text_in(surface, clip, at, top, composing, edit.preedit);
        let line = kit::intersect(
            ShellRect {
                x: at,
                y: cy + lh / 2 - 1,
                w,
                h: 1,
            },
            clip,
        );
        if !line.is_empty() {
            paint::fill_rect(surface, line, accent);
        }
        at += w;
    }
    let caret_x = at;
    let _ = kit::text_in(surface, clip, at, top, style, after);
    if caret > 0.0 {
        let bar = kit::intersect(
            ShellRect {
                x: caret_x,
                y: cy - lh / 2,
                w: 1,
                h: lh,
            },
            clip,
        );
        if !bar.is_empty() {
            paint::blend_rect(surface, bar, accent, (255.0 * caret.min(1.0)) as u8);
        }
    }
    caret_x
}

/// The input's tag at the right end of a field, ending at `right`, `strength`
/// of the way in: Japanese is composed here. Returns its width with the
/// room before it.
pub(super) fn draw_kana(
    surface: &mut Surface<'_>,
    right: i32,
    cy: i32,
    strength: f32,
    accent: Rgb,
    ground: Rgb,
) -> i32 {
    if strength <= 0.0 {
        return 0;
    }
    let th = surface.th;
    let (w, h) = (scaled(&th, 22), scaled(&th, 18));
    let tag = ShellRect {
        x: right - w,
        y: cy - h / 2,
        w,
        h,
    };
    paint::fill_round_rect(
        surface,
        tag,
        scaled(&th, 5),
        accent,
        (46.0 * strength) as u8,
    );
    let style = th.text(12, kit::faded(ground, th.ink, strength));
    let kana = "\u{3042}";
    let kw = paint::measure(kana, style);
    let _ = paint::text(
        surface,
        tag.x + (w - kw) / 2,
        th.text_top(cy, 12),
        style,
        kana,
        w,
    );
    w + scaled(&th, 6)
}

/// What a field shows while it is empty, `strength` of the way in.
pub(super) fn draw_placeholder(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    cy: i32,
    words: &str,
    strength: f32,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let style = th.text(PX, kit::faded(ground, th.ink_faint, strength));
    let _ = kit::text_in(surface, clip, clip.x, th.text_top(cy, PX), style, words);
}

/// The mark at the right end of a field that says what came of it, its
/// box ending at `right`, drawn `drawn` of the way. Returns its width with
/// the room before it.
pub(super) fn draw_result(
    surface: &mut Surface<'_>,
    right: i32,
    cy: i32,
    mark: kit::Mark,
    drawn: f32,
) -> i32 {
    let th = surface.th;
    let size = scaled(&th, 14);
    let color = match mark {
        kit::Mark::Check => th.ok,
        kit::Mark::Cross => th.attention,
    };
    kit::mark(
        surface,
        (right - size) as f32,
        (cy - size / 2) as f32,
        size as f32,
        mark,
        drawn,
        color,
    );
    size + scaled(&th, 6)
}
