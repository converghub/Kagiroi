//! What the bottom bar says about the text that has the keyboard: whether
//! Japanese is composed there, the candidates of a conversion, and a line of
//! its own such as the history search or the pager's.
//!
//! The text's owner says it (`ui::shell_feed::set_input`); it is part of the
//! snapshot and drawn with the bar. While it has words or candidates they
//! take the bar's middle; the mode alone is a small tag at its right.

use core::fmt;

use super::layout::ShellRect;
use super::paint::{self, Rgb, Surface};
use super::theme::ShellThemeV1;

/// Candidates the bar shows at once, as many as the digit keys choose from.
pub const SHELL_INPUT_CANDIDATES: usize = 9;

const LINE_CAPACITY: usize = 192;
const CANDIDATE_CAPACITY: usize = 48;

/// Text of fixed capacity. What does not fit is left out whole, at a
/// character's end.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellInputTextV1<const N: usize> {
    len: u8,
    bytes: [u8; N],
}

impl<const N: usize> ShellInputTextV1<N> {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; N],
    };

    pub fn new(chars: impl IntoIterator<Item = char>) -> Self {
        let mut out = Self::EMPTY;
        for ch in chars {
            let mut utf8 = [0u8; 4];
            let encoded = ch.encode_utf8(&mut utf8).as_bytes();
            let used = out.len as usize;
            if used + encoded.len() > N.min(u8::MAX as usize) {
                break;
            }
            out.bytes[used..used + encoded.len()].copy_from_slice(encoded);
            out.len += encoded.len() as u8;
        }
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> fmt::Debug for ShellInputTextV1<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellInputV1 {
    /// Japanese is composed in the text.
    pub kana: bool,
    /// What the line is, empty without one: "履歴を探す".
    label: &'static str,
    text: ShellInputTextV1<LINE_CAPACITY>,
    /// What is composed behind `text`.
    preedit: ShellInputTextV1<LINE_CAPACITY>,
    candidates: [ShellInputTextV1<CANDIDATE_CAPACITY>; SHELL_INPUT_CANDIDATES],
    count: u8,
    selected: u8,
    /// Where the shown candidates stand among all: from this one, of so many.
    from: u16,
    total: u16,
    /// How to go on with what the shell offers at the line, said quietly at
    /// the bar's right: "→ 受け入れる". Empty without an offer.
    hint: &'static str,
    /// Where a search stands, at the line's right: "3 / 17".
    tally: ShellInputTextV1<TALLY_CAPACITY>,
    /// The line says something and takes no typing: no caret after it.
    asks: bool,
}

const TALLY_CAPACITY: usize = 32;

impl ShellInputV1 {
    pub const EMPTY: Self = Self {
        kana: false,
        label: "",
        text: ShellInputTextV1::EMPTY,
        preedit: ShellInputTextV1::EMPTY,
        candidates: [ShellInputTextV1::EMPTY; SHELL_INPUT_CANDIDATES],
        count: 0,
        selected: 0,
        from: 0,
        total: 0,
        hint: "",
        tally: ShellInputTextV1::EMPTY,
        asks: false,
    };

    /// With a line of its own: what it is, what stands in it and what is
    /// composed behind that. Of a line too long to keep, the end is kept.
    pub fn with_line(mut self, label: &'static str, text: &[char], preedit: &[char]) -> Self {
        let bytes = |chars: &[char]| chars.iter().map(|ch| ch.len_utf8()).sum::<usize>();
        let mut text = text;
        while bytes(text) > LINE_CAPACITY {
            text = &text[1..];
        }
        self.label = label;
        self.text = ShellInputTextV1::new(text.iter().copied());
        self.preedit = ShellInputTextV1::new(preedit.iter().copied());
        self
    }

    /// With a line that says something and takes no typing (a question
    /// the next key answers): no caret is drawn after it.
    pub fn with_said(self, label: &'static str, text: &[char]) -> Self {
        Self {
            asks: true,
            ..self.with_line(label, text, &[])
        }
    }

    /// With where a search stands, at the line's right: "3 / 17".
    pub fn with_tally(mut self, tally: &str) -> Self {
        self.tally = ShellInputTextV1::new(tally.chars());
        self
    }

    /// Where a search stands, empty without one.
    pub fn tally(&self) -> &str {
        self.tally.as_str()
    }

    /// Whether the line takes no typing.
    pub fn asks(&self) -> bool {
        self.asks
    }

    /// With the candidates of a conversion: the page in view, of how many in
    /// all, how many come before it and which of the page is the chosen one.
    pub fn with_candidates<T: AsRef<[char]>>(
        mut self,
        page: &[T],
        first: usize,
        selected: usize,
        total: usize,
    ) -> Self {
        // The chosen one is always among the shown.
        let start = selected / SHELL_INPUT_CANDIDATES * SHELL_INPUT_CANDIDATES;
        self.count = 0;
        for (slot, item) in self
            .candidates
            .iter_mut()
            .zip(page.get(start..).unwrap_or(&[]))
        {
            *slot = ShellInputTextV1::new(item.as_ref().iter().copied());
            self.count += 1;
        }
        self.selected = (selected - start) as u8;
        self.from = (first + start).min(u16::MAX as usize) as u16;
        self.total = total.min(u16::MAX as usize) as u16;
        self
    }

    /// With `hint` said of how to go on (`hint`).
    pub fn with_hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    /// How to go on with what the shell offers at the line; empty for
    /// nothing.
    pub fn hint(&self) -> &'static str {
        self.hint
    }

    /// The candidates shown, and the place of the chosen one among them.
    pub fn candidates(&self) -> (impl Iterator<Item = &str>, usize) {
        (
            self.candidates[..self.count as usize]
                .iter()
                .map(|text| text.as_str()),
            self.selected as usize,
        )
    }

    /// What its line says, in one piece; empty without a line.
    pub fn line(&self) -> (&'static str, &str, &str) {
        (self.label, self.text.as_str(), self.preedit.as_str())
    }

    /// It has words or candidates to show, beyond the mode's tag.
    pub fn speaks(&self) -> bool {
        self.count > 0 || !self.label.is_empty()
    }
}

/// Size of the bar's text.
const PX: u16 = 13;
const GAP: i32 = 14;

/// Draws the mode's tag so that it ends at `right`; its width with the space
/// before it, nothing while no Japanese is composed.
pub(super) fn draw_mode(
    surface: &mut Surface<'_>,
    bar: ShellRect,
    right: i32,
    input: &ShellInputV1,
    live: Rgb,
) -> i32 {
    const TAG_W: i32 = 26;
    if !input.kana {
        return 0;
    }
    let th = surface.th;
    let tag = ShellRect {
        x: right - TAG_W,
        y: bar.y + (bar.h - 18) / 2,
        w: TAG_W,
        h: 18,
    };
    paint::fill_round_rect(surface, tag, 5, live, 46);
    let style = th.text(PX, th.ink);
    let x = tag.x + (TAG_W - paint::measure("\u{3042}", style)) / 2;
    let _ = paint::text(
        surface,
        x,
        th.text_top(bar.y + bar.h / 2, PX),
        style,
        "\u{3042}",
        TAG_W,
    );
    TAG_W + GAP
}

/// Draws the hint so that it ends at `right`, in the bar's faint words;
/// its width with the space before it, nothing without one or without room
/// for it beside `room` pixels left for the rest.
pub(super) fn draw_hint(
    surface: &mut Surface<'_>,
    bar: ShellRect,
    right: i32,
    room: i32,
    input: &ShellInputV1,
) -> i32 {
    if input.hint.is_empty() {
        return 0;
    }
    let th = surface.th;
    let style = th.text(12, th.ink_faint);
    let w = paint::measure(input.hint, style);
    if w + GAP > room {
        return 0;
    }
    paint::text_right(
        surface,
        right,
        th.text_top(bar.y + bar.h / 2, 12),
        style,
        input.hint,
        w + 2,
    );
    w + GAP
}

/// Draws the line and the candidates between `x` and `limit`.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    bar: ShellRect,
    mut x: i32,
    limit: i32,
    input: &ShellInputV1,
    live: Rgb,
) {
    let th = surface.th;
    let top = th.text_top(bar.y + bar.h / 2, PX);
    let (label, text, preedit) = input.line();
    let mut limit = limit;
    if !input.tally().is_empty() {
        limit -= paint::text_right(
            surface,
            limit,
            top,
            th.text(PX, th.ink_soft),
            input.tally(),
            120,
        ) + GAP;
    }
    if !label.is_empty() {
        x += paint::text(surface, x, top, th.text(PX, th.ink_faint), label, limit - x) + 8;
        x += tail(surface, &th, (x, top), limit, text, th.ink);
        x += tail(surface, &th, (x, top), limit, preedit, th.attention);
        // Where typing goes.
        if !input.asks {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: x + 1,
                    y: bar.y + (bar.h - 14) / 2,
                    w: 2,
                    h: 14,
                },
                live,
            );
        }
        x += GAP;
    }
    let total = input.total as usize;
    if total > input.count as usize && input.count > 0 {
        let at = super::format::text(format_args!(
            "{}/{total}",
            input.from as usize + input.selected as usize + 1
        ));
        limit -= paint::text_right(
            surface,
            limit,
            top,
            th.text(PX, th.ink_faint),
            at.as_str(),
            90,
        ) + 8;
    }
    let (candidates, selected) = input.candidates();
    for (at, candidate) in candidates.enumerate() {
        let number = super::format::text(format_args!("{}", at + 1));
        let number_style = th.text(11, th.ink_faint);
        let style = th.text(PX, if at == selected { th.ink } else { th.ink_soft });
        let number_w = paint::measure(number.as_str(), number_style);
        let w = number_w + 4 + paint::measure(candidate, style);
        if x + w > limit {
            break;
        }
        if at == selected {
            let mark = ShellRect {
                x: x - 5,
                y: bar.y + 4,
                w: w + 10,
                h: bar.h - 8,
            };
            paint::fill_round_rect(surface, mark, 5, live, 58);
        }
        let number_top = th.text_top(bar.y + bar.h / 2, 11);
        let _ = paint::text(
            surface,
            x,
            number_top,
            number_style,
            number.as_str(),
            number_w + 1,
        );
        let _ = paint::text(surface, x + number_w + 4, top, style, candidate, w);
        x += w + GAP;
    }
}

/// Draws the end of `text` that fits before `limit`; its width.
fn tail(
    surface: &mut Surface<'_>,
    th: &ShellThemeV1,
    (x, top): (i32, i32),
    limit: i32,
    text: &str,
    color: Rgb,
) -> i32 {
    let style = th.text(PX, color);
    let mut shown = text;
    while paint::measure(shown, style) > limit - x - GAP {
        let Some(first) = shown.chars().next() else {
            return 0;
        };
        shown = &shown[first.len_utf8()..];
    }
    paint::text(surface, x, top, style, shown, limit - x)
}
