//! ai-answer（答え）: what Claude Code answered, set as it came: a head
//! with who answered, then its paragraphs, items and lines of code in the
//! order their records arrived. A block comes up into its place when its
//! record arrives; nothing is shown before it has. While records keep
//! coming a ring turns at the foot; when none came for a while it stands
//! still and says it waits. When the answer ends the foot says how long it
//! took, and a long answer can be folded under a line that says how much
//! more there is. When it stops short the foot says so, and what arrived
//! stays.
//!
//! The first half of this file is drawing the chat group shares: who says
//! something, words with code in them wrapped as Japanese is, a block of
//! an answer, words cut with an ellipsis, and seconds as they are written.

extern crate alloc;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::avatar::{self, Face, Kind};
use super::super::base::select;
use super::super::base::spinner::{self, Spin};
use super::super::motion::{progress, stagger};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use crate::ui::text::vector::VectorTextStyle;

// ---- who says it ---------------------------------------------------------------------

/// Who says something in the conversations on Kagiroi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Who {
    /// The person at the machine.
    Person,
    /// Claude Code in the guest.
    Guest,
    /// Claude on the host, reached through MCP.
    Host,
    /// Codex in the guest.
    Codex,
}

impl Who {
    pub(in super::super) const fn name(self) -> &'static str {
        match self {
            Self::Person => "本人",
            Self::Guest => "Claude",
            Self::Host => "ホスト側の Claude",
            Self::Codex => "Codex",
        }
    }

    /// The short name where room is scarce.
    pub(in super::super) const fn short(self) -> &'static str {
        match self {
            Self::Person => "本人",
            Self::Guest => "ゲスト",
            Self::Host => "ホスト",
            Self::Codex => "Codex",
        }
    }

    const fn initials(self) -> &'static str {
        match self {
            Self::Person => "本",
            Self::Guest => "Cl",
            Self::Host => "H",
            Self::Codex => "Cx",
        }
    }

    /// Its color: the person in plain ink, the agents of the guest in the
    /// warm colors of the look (as `avatar`), Claude on the host in the
    /// "in order" color, so that it stands apart from the one in the guest
    /// in every look.
    pub(in super::super) fn hue(self, th: &ShellThemeV1, _accent: Rgb) -> Rgb {
        match self {
            Self::Person => th.ink,
            Self::Guest => th.brand,
            Self::Host => th.ok,
            Self::Codex => th.brand_low,
        }
    }
}

/// How large the disc of who said something is.
pub(in super::super) fn who_d(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// Who said something, at `x` with its middle at `cy`: the disc, the name
/// and, fainter, `meta` after it, cut at `right`. `strength` fades it in
/// from `ground`. Returns where the words end.
pub(in super::super) fn draw_who(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    right: i32,
    who: Who,
    meta: &str,
    accent: Rgb,
    ground: Rgb,
    strength: f32,
) -> i32 {
    let th = surface.th;
    let d = who_d(&th);
    if strength <= 0.0 {
        return x;
    }
    let hue = kit::faded(ground, who.hue(&th, accent), strength);
    avatar::draw_avatar(
        surface,
        x + d / 2,
        cy,
        d,
        who.initials(),
        if who == Who::Person {
            Kind::Person
        } else {
            Kind::Agent
        },
        hue,
        Face::REST,
        ground,
    );
    let name_x = x + d + scaled(&th, 7);
    let name = th.text(12, kit::faded(ground, th.ink, strength)).semibold();
    let w = paint::text(
        surface,
        name_x,
        th.text_top(cy, 12),
        name,
        who.name(),
        (right - name_x).max(0),
    );
    let meta_x = name_x + w + scaled(&th, 7);
    if meta.is_empty() || meta_x >= right {
        return name_x + w;
    }
    let style = th.text(11, kit::faded(ground, th.ink_faint, strength));
    meta_x
        + paint::text(
            surface,
            meta_x,
            th.text_top(cy, 11),
            style,
            meta,
            right - meta_x,
        )
}

// ---- words with code in them ----------------------------------------------------------

/// The text size of an answer's words.
pub(in super::super) const PX: u16 = 13;

/// How high a line of an answer's words is.
pub(in super::super) fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

/// A line of words cut from a longer text by `wrap_rich`: its words, and
/// whether it starts inside a piece of code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct RichLine<'a> {
    pub text: &'a str,
    pub code: bool,
}

impl RichLine<'_> {
    pub(in super::super) const EMPTY: Self = Self {
        text: "",
        code: false,
    };
}

/// The style a character is set in: the fixed face inside code.
fn styled(style: VectorTextStyle, code: bool) -> VectorTextStyle {
    if code {
        VectorTextStyle {
            px: style.px.saturating_sub(1).max(1),
            ..kit::digits(style)
        }
    } else {
        style
    }
}

/// How wide `s` is, its pieces between backquotes set as code; `code`:
/// it starts inside one. The backquotes take no room.
pub(in super::super) fn rich_w(s: &str, style: VectorTextStyle, code: bool) -> i32 {
    let mut code = code;
    let mut w = 0;
    for (at, piece) in s.split('`').enumerate() {
        if at > 0 {
            code = !code;
        }
        if !piece.is_empty() {
            w += paint::measure(piece, styled(style, code)) + if code { 4 } else { 0 };
        }
    }
    w
}

/// Characters a line should not start with: they stay at the end of the
/// line before, a little past its room.
fn closes(ch: char) -> bool {
    matches!(
        ch,
        '。' | '、' | '，' | '．' | '）' | '」' | '』' | ')' | ',' | '.'
    )
}

fn wide(ch: char) -> bool {
    u32::from(ch) >= 0x2E80
}

/// Splits `s` into lines of at most `width` in `style`, its pieces between
/// backquotes set as code: between any two Japanese characters, after a
/// space, or anywhere in a long word; never before a closing mark. At most
/// `out.len()` lines; the last one keeps the rest. Returns how many.
pub(in super::super) fn wrap_rich<'a>(
    s: &'a str,
    style: VectorTextStyle,
    width: i32,
    out: &mut [RichLine<'a>],
) -> usize {
    if out.is_empty() {
        return 0;
    }
    let mut n = 0;
    let mut start = 0;
    let mut start_code = false;
    let mut code = false;
    let mut x = 0;
    // The last place a line may end, with what is inside code there.
    let mut fit: Option<(usize, bool)> = None;
    let mut prev: Option<char> = None;
    let mut prev2: Option<char> = None;
    for (at, ch) in s.char_indices() {
        if ch == '`' {
            code = !code;
            continue;
        }
        let mut buf = [0u8; 4];
        let cw = paint::measure(ch.encode_utf8(&mut buf), styled(style, code));
        // A line may end before a Japanese character or after a space,
        // but a number keeps the word it counts ("5,000 回", "0.9 コア").
        let counted = prev == Some(' ') && prev2.is_some_and(|p| p.is_ascii_digit());
        if at > start && !counted && (wide(ch) || prev.is_some_and(|p| p == ' ' || wide(p))) {
            fit = Some((at, code));
        }
        if x + cw > width && at > start && !closes(ch) && n + 1 < out.len() {
            let (end, end_code) = fit.filter(|(end, _)| *end > start).unwrap_or((at, code));
            out[n] = RichLine {
                text: s[start..end].trim_end_matches(' '),
                code: start_code,
            };
            n += 1;
            start = end;
            start_code = end_code;
            while s[start..].starts_with(' ') {
                start += 1;
            }
            x = rich_w(&s[start..at], style, start_code) + cw;
            fit = None;
        } else {
            x += cw;
        }
        prev2 = prev;
        prev = Some(ch);
    }
    if start < s.len() || n == 0 {
        out[n] = RichLine {
            text: &s[start..],
            code: start_code,
        };
        n += 1;
    }
    n
}

/// How far `color` has come from `ground` toward `full`, 0.0 to 1.0: how
/// strong faded words are.
fn ink_strength(ground: Rgb, color: Rgb, full: Rgb) -> f32 {
    let (mut num, mut den) = (0.0, 0.0);
    for i in 0..3 {
        let span = f32::from(full[i]) - f32::from(ground[i]);
        num += (f32::from(color[i]) - f32::from(ground[i])) * span;
        den += span * span;
    }
    if den <= 0.0 {
        1.0
    } else {
        (num / den).clamp(0.0, 1.0)
    }
}

/// A line of words at `x`, its middle at `cy`, cut to `clip`: code in the
/// fixed face on a faint ground. Returns where it ends.
pub(in super::super) fn draw_rich(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    line: RichLine<'_>,
    style: VectorTextStyle,
    ground: Rgb,
) -> i32 {
    draw_rich_from(
        surface,
        clip,
        x,
        cy,
        line,
        style,
        ground,
        usize::MAX,
        style.color,
    )
}

/// As `draw_rich`, the words from byte `from` of the line on in `later`:
/// what arrived last, fading in.
pub(in super::super) fn draw_rich_from(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    line: RichLine<'_>,
    style: VectorTextStyle,
    ground: Rgb,
    from: usize,
    later: Rgb,
) -> i32 {
    let th = surface.th;
    let mut code = line.code;
    let mut at = x;
    let mut offset = 0;
    for (k, piece) in line.text.split('`').enumerate() {
        if k > 0 {
            code = !code;
            offset += 1;
        }
        let start = offset;
        offset += piece.len();
        if piece.is_empty() {
            continue;
        }
        let st = styled(style, code);
        let cut = from.clamp(start, start + piece.len()) - start;
        let (old, new) = piece.split_at(cut);
        let color_of = |color: Rgb| {
            if code {
                paint::mix(ground, color, 0.92)
            } else {
                color
            }
        };
        let top = th.text_top(cy, st.px);
        let mut pen = at;
        if code {
            let w = paint::measure(piece, st) + 4;
            let lh = kit::line_h(st);
            let tile = kit::intersect(
                ShellRect {
                    x: at,
                    y: cy - lh / 2,
                    w,
                    h: lh,
                },
                clip,
            );
            if !tile.is_empty() {
                // The tile fades with the words: as strong as their ink is
                // far from the ground.
                let ink = if old.is_empty() { later } else { style.color };
                let strength = ink_strength(ground, ink, th.ink);
                paint::fill_round_rect(
                    surface,
                    tile,
                    scaled(&th, 3),
                    th.line,
                    (16.0 * strength) as u8,
                );
            }
            pen += 2;
        }
        if !old.is_empty() {
            let ink = VectorTextStyle {
                color: color_of(style.color),
                ..st
            };
            pen += kit::text_in(surface, clip, pen, top, ink, old);
        }
        if !new.is_empty() {
            let ink = VectorTextStyle {
                color: color_of(later),
                ..st
            };
            pen += kit::text_in(surface, clip, pen, top, ink, new);
        }
        at = if code {
            at + paint::measure(piece, st) + 4
        } else {
            pen
        };
    }
    at
}

// ---- blocks of an answer --------------------------------------------------------------

/// A block of an answer, as one record of Claude Code brings it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Block<'a> {
    /// A paragraph.
    Para(&'a str),
    /// An item of a list.
    Item(&'a str),
    /// Lines of code or of a command, in the fixed face.
    Code(&'a [&'a str]),
}

/// Most lines a block is cut into.
const BLOCK_LINES: usize = 6;

/// How far an item's words stand in from the left.
fn item_in(th: &ShellThemeV1) -> i32 {
    scaled(th, 13)
}

/// How high a line of code is in a block.
fn code_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// The room between two blocks.
pub(in super::super) fn block_gap(th: &ShellThemeV1) -> i32 {
    scaled(th, 4)
}

/// How high `block` is `w` wide.
pub(in super::super) fn block_h(th: &ShellThemeV1, block: &Block<'_>, w: i32) -> i32 {
    let style = th.text(PX, [0; 3]);
    let mut lines = [RichLine::EMPTY; BLOCK_LINES];
    match block {
        Block::Para(s) => wrap_rich(s, style, w, &mut lines) as i32 * line_h(th),
        Block::Item(s) => wrap_rich(s, style, w - item_in(th), &mut lines) as i32 * line_h(th),
        Block::Code(code) => code.len() as i32 * code_h(th) + scaled(th, 6),
    }
}

/// `block` with its top at `y` from `x`, `w` wide, cut to `clip`, `strength`
/// of the way in from `ground`.
pub(in super::super) fn draw_block(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    w: i32,
    block: &Block<'_>,
    ground: Rgb,
    strength: f32,
) {
    let th = surface.th;
    let ink = kit::faded(ground, th.ink, strength);
    let style = th.text(PX, ink);
    let lh = line_h(&th);
    let mut lines = [RichLine::EMPTY; BLOCK_LINES];
    match block {
        Block::Para(s) => {
            let n = wrap_rich(s, style, w, &mut lines);
            for (k, line) in lines[..n].iter().enumerate() {
                let _ = draw_rich(
                    surface,
                    clip,
                    x,
                    y + k as i32 * lh + lh / 2,
                    *line,
                    style,
                    ground,
                );
            }
        }
        Block::Item(s) => {
            let inset = item_in(&th);
            let n = wrap_rich(s, style, w - inset, &mut lines);
            let dot = kit::faded(ground, th.ink_faint, strength);
            let (dx, dy) = ((x + inset / 2 - 1) as f32, (y + lh / 2) as f32);
            if clip.contains(dx as i32, dy as i32) {
                paint::fill_circle(surface, dx, dy, 1.6, dot, 255);
            }
            for (k, line) in lines[..n].iter().enumerate() {
                let _ = draw_rich(
                    surface,
                    clip,
                    x + inset,
                    y + k as i32 * lh + lh / 2,
                    *line,
                    style,
                    ground,
                );
            }
        }
        Block::Code(code) => {
            let h = code.len() as i32 * code_h(&th) + scaled(&th, 6);
            let tile = kit::intersect(ShellRect { x, y, w, h }, clip);
            if !tile.is_empty() {
                paint::fill_round_rect(
                    surface,
                    tile,
                    scaled(&th, 5),
                    th.line,
                    (12.0 * strength) as u8,
                );
            }
            for (k, line) in code.iter().enumerate() {
                let cy = y + scaled(&th, 3) + k as i32 * code_h(&th) + code_h(&th) / 2;
                super::code_block::draw_code_text(
                    surface,
                    clip,
                    x + scaled(&th, 8),
                    cy,
                    line,
                    super::code_block::Tint::Plain,
                    ground,
                    strength,
                );
            }
        }
    }
}

// ---- small things the group writes ----------------------------------------------------

/// `s` cut with an ellipsis where it no longer fits `w` in `style`.
pub(in super::super) fn fit(s: &str, style: VectorTextStyle, w: i32) -> alloc::string::String {
    if paint::measure(s, style) <= w {
        return alloc::string::String::from(s);
    }
    #[cfg(test)]
    paint::note_short(s);
    let mut end = 0;
    for (at, ch) in s.char_indices() {
        let next = at + ch.len_utf8();
        let mut cut = alloc::string::String::from(&s[..next]);
        cut.push('…');
        if paint::measure(&cut, style) > w {
            break;
        }
        end = next;
    }
    let mut cut = alloc::string::String::from(&s[..end]);
    cut.push('…');
    cut
}

/// `ms` as seconds with a tenth: "14.2 秒".
pub(in super::super) fn secs(ms: u64) -> ShellText {
    format::text(format_args!("{}.{} 秒", ms / 1000, ms % 1000 / 100))
}

/// A record that arrived this long ago keeps the work's ring turning; when
/// none came for longer the ring stands still and the part says it waits.
/// (A length of the chat group's own, to go into `motion.rs`.)
pub(in super::super) const QUIET_MS: u64 = 2_000;

/// How many of the things that arrive at `times` (from the start, in order)
/// have arrived `t` in, and how long ago the last of them did.
pub(in super::super) fn arrived(times: &[u64], t: u64) -> (usize, u64) {
    let n = times.iter().take_while(|at| **at <= t).count();
    let since = n.checked_sub(1).map_or(t, |last| t - times[last]);
    (n, since)
}

/// How a thing that arrived `since` ago comes up into its place: how far
/// below it is, and how strong.
pub(in super::super) fn coming(th: &ShellThemeV1, since: Option<u64>) -> (i32, f32) {
    match since {
        None => (0, 1.0),
        Some(since) => {
            let rise = RISE_PX * th.font_scale as f32 / 100.0;
            let (dy, strength) = stagger::rise(ease_out(progress(since, SHOW_MS)), rise);
            (libm::roundf(dy) as i32, strength)
        }
    }
}

/// The ring of work that goes on, at (`cx`, `cy`): turning on the motion
/// clock while records come (`quiet_ms` under `QUIET_MS`), still when
/// they do not.
pub(in super::super) fn draw_live(
    surface: &mut Surface<'_>,
    cx: i32,
    cy: i32,
    look: &PartLook,
    quiet_ms: u64,
) {
    let th = surface.th;
    let turning = look.clock_ms != 0 && !look.at_rest_now() && quiet_ms < QUIET_MS;
    spinner::draw_ring(
        surface,
        cx as f32,
        cy as f32,
        scaled(&th, 12) as f32,
        if turning {
            Spin::Turning(Some(look.clock_ms))
        } else if quiet_ms < QUIET_MS {
            // Motion is off: one still frame of the ring.
            Spin::Turning(None)
        } else {
            // Nothing came for a while: the ring's track alone.
            Spin::Waiting
        },
    );
}

// ---- the answer -----------------------------------------------------------------------

/// How an answer ends, or that it has not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum End<'a> {
    /// Nothing has arrived yet.
    Waiting,
    /// Records come; the last one this long ago.
    Open { quiet_ms: u64 },
    /// It ended: what the foot says, how long ago.
    Done(&'a str, Option<u64>),
    /// It stopped short: why, how long ago.
    Stopped(&'a str, Option<u64>),
}

/// An answer as it shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Shown<'a> {
    pub who: Who,
    pub meta: &'a str,
    /// The blocks that have arrived, and how long ago each did (`None`:
    /// long ago).
    pub blocks: &'a [Block<'a>],
    pub since: &'a [Option<u64>],
    pub end: End<'a>,
    /// How far it is open past `fold_h` (0.0 folded to 1.0 open), when it
    /// folds; and how much more there is when folded.
    pub fold: Option<(i32, f32)>,
}

/// The height an answer folds to.
fn fold_h_of(shown: &Shown<'_>) -> i32 {
    shown.fold.map_or(0, |(h, _)| h)
}

/// How high the head of an answer is.
fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

/// How high its foot is.
fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn pad(th: &ShellThemeV1) -> i32 {
    scaled(th, 10)
}

/// How high the blocks of `blocks` are `w` wide, with the room between.
pub(in super::super) fn blocks_h(th: &ShellThemeV1, blocks: &[Block<'_>], w: i32) -> i32 {
    let gap = block_gap(th);
    blocks.iter().map(|b| block_h(th, b, w) + gap).sum::<i32>()
        - if blocks.is_empty() { 0 } else { gap }
}

/// The answer in `r`: its card, head, blocks and foot. Returns where the
/// fold's line is, when it shows one.
pub(in super::super) fn draw_answer(
    surface: &mut Surface<'_>,
    r: ShellRect,
    shown: &Shown<'_>,
    look: &PartLook,
) -> Option<ShellRect> {
    let th = surface.th;
    let ground = th.card;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha.max(24));
    let pad = pad(&th);
    let head_cy = r.y + head_h(&th) / 2 + scaled(&th, 2);
    let _ = draw_who(
        surface,
        r.x + pad,
        head_cy,
        r.right() - pad,
        shown.who,
        shown.meta,
        look.live,
        ground,
        1.0,
    );
    let w = r.w - pad * 2;
    let body = ShellRect {
        x: r.x + pad,
        y: r.y + head_h(&th) + scaled(&th, 2),
        w,
        h: r.h - head_h(&th) - foot_h(&th) - scaled(&th, 2),
    };
    // How much of the blocks shows: all of the room, or down to the fold.
    let full = blocks_h(&th, shown.blocks, w);
    let (shown_h, fold_line) = match shown.fold {
        Some((fold_h, open)) if full > fold_h => {
            let h = fold_h + libm::roundf((full - fold_h) as f32 * open.clamp(0.0, 1.0)) as i32;
            (h.min(body.h - foot_h(&th)), true)
        }
        _ => (body.h, false),
    };
    let room = ShellRect {
        h: shown_h.min(body.h),
        ..body
    };
    if shown.blocks.is_empty() {
        let words = match shown.end {
            End::Stopped(..) => "何も届かないまま止まりました",
            _ => "まだ何も届いていません",
        };
        let _ = paint::text(
            surface,
            body.x,
            th.text_top(body.y + line_h(&th) / 2, 12),
            th.text(12, th.ink_faint),
            words,
            w,
        );
    }
    let mut y = body.y;
    for (k, block) in shown.blocks.iter().enumerate() {
        let (dy, strength) = coming(&th, shown.since.get(k).copied().flatten());
        draw_block(surface, room, body.x, y + dy, w, block, ground, strength);
        y += block_h(&th, block, w) + block_gap(&th);
    }
    // What is under the fold fades out above its line.
    let mut fold_at = None;
    if fold_line {
        let line_y = room.bottom() + scaled(&th, 2);
        let fade = scaled(&th, 14);
        for k in 0..fade {
            paint::blend_rect(
                surface,
                ShellRect {
                    x: room.x,
                    y: room.bottom() - fade + k,
                    w: room.w,
                    h: 1,
                },
                ground,
                (255 * k / fade) as u8,
            );
        }
        if let Some((_, open)) = shown.fold {
            let more = (full - fold_h_of(shown)).max(0);
            let lines = (more + line_h(&th) - 1) / line_h(&th);
            let words = if open >= 0.5 {
                format::plain("たたむ")
            } else {
                format::text(format_args!("続き {lines} 行を読む"))
            };
            let style = th.text(11, th.ink_soft);
            let tw = paint::measure(words.as_str(), style);
            let bar = ShellRect {
                x: room.x,
                y: line_y,
                w: tw + scaled(&th, 22),
                h: scaled(&th, 18),
            };
            let lit = look.lit(0);
            if lit > 0.0 {
                paint::fill_round_rect(surface, bar, scaled(&th, 5), th.line, (20.0 * lit) as u8);
            }
            let _ = paint::text(
                surface,
                bar.x + scaled(&th, 4),
                th.text_top(bar.y + bar.h / 2, 11),
                style,
                words.as_str(),
                tw + 1,
            );
            select::draw_chevron(
                surface,
                bar.x + scaled(&th, 4) + tw + scaled(&th, 8),
                bar.y + bar.h / 2,
                open,
                th.ink_faint,
            );
            fold_at = Some(bar);
        }
    }
    // The foot.
    let foot_cy = r.bottom() - foot_h(&th) / 2 - scaled(&th, 2);
    let note = th.text(11, th.ink_faint);
    match shown.end {
        End::Waiting => {
            let _ = paint::text(
                surface,
                body.x,
                th.text_top(foot_cy, 11),
                note,
                "頼みを受け取りました",
                w,
            );
        }
        End::Open { quiet_ms } => {
            let ring = scaled(&th, 12);
            draw_live(surface, body.x + ring / 2, foot_cy, look, quiet_ms);
            let words = if quiet_ms < QUIET_MS {
                "受け取っています"
            } else {
                "次の記録を待っています"
            };
            let _ = paint::text(
                surface,
                body.x + ring + scaled(&th, 7),
                th.text_top(foot_cy, 11),
                note,
                words,
                w - ring,
            );
        }
        End::Done(words, since) | End::Stopped(words, since) => {
            let done = matches!(shown.end, End::Done(..));
            let strength = super::super::base::text_field::eased(since, 0, SHOW_MS);
            let mark = if done {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            let color = if done { th.ok } else { th.attention };
            let size = scaled(&th, 11) as f32;
            kit::mark(
                surface,
                body.x as f32,
                foot_cy as f32 - size / 2.0,
                size,
                mark,
                super::super::base::text_field::landed(since),
                color,
            );
            let ink = if done { th.ink_faint } else { th.attention };
            let _ = paint::text(
                surface,
                body.x + scaled(&th, 16),
                th.text_top(foot_cy, 11),
                th.text(11, kit::faded(ground, ink, strength)),
                words,
                w - scaled(&th, 16),
            );
        }
    }
    fold_at
}

// ---- the sample: why displayos used the CPU while it waited ---------------------------------

const META: &str = "ゲスト · 12:06";

const BLOCKS: [Block<'static>; 5] = [
    Block::Para("displayos が `accept4` を待たずに呼び続けていました。"),
    Block::Item("毎秒 約 5,000 回、戻り値はすべて `EAGAIN`"),
    Block::Item("接続が来るまで待つ形の版を作りました"),
    Block::Para("入れても再起動は要りません。"),
    Block::Code(&["pkg undo   # 前の版に戻す"]),
];

/// When each block's record arrives in the sample, from the start.
const ARRIVALS: [u64; 5] = [300, 1_000, 1_700, 2_600, 3_100];
/// When the sample's answer ends.
const END_MS: u64 = 3_500;
/// How many blocks the running state on its own has.
const RUNNING_BLOCKS: usize = 2;
const DONE: &str = "5 段 · 14.2 秒";
const STOPPED: &str = "接続が切れました。届いた分は残しています";

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + 4 * line_h(th) + foot_h(th) + scaled(th, 26),
    )
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let w = width(th);
    (
        w,
        head_h(th) + blocks_h(th, &BLOCKS, w - pad(th) * 2) + foot_h(th) + scaled(th, 30),
    )
}

/// The fold of the sample: four lines' height.
fn fold_h(th: &ShellThemeV1) -> i32 {
    4 * line_h(th) - scaled(th, 4)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let moving = look.clock_ms != 0 && !look.at_rest_now();
        let mut since = [None; BLOCKS.len()];
        let (blocks, end, fold) = if look.trying {
            let t = if moving { look.since_ms } else { u64::MAX };
            let (n, last) = arrived(&ARRIVALS, t);
            for (k, slot) in since[..n].iter_mut().enumerate() {
                *slot = (moving && t - ARRIVALS[k] < SHOW_MS).then(|| t - ARRIVALS[k]);
            }
            if t >= END_MS {
                // Open as it ends; each press folds or opens it.
                let k = look.value_out(MOVE_MS);
                let open = if look.value == 0 { k } else { 1.0 - k };
                let done_since =
                    (moving && t - END_MS < SHOW_MS + kit::MARK_MS).then(|| t - END_MS);
                (
                    &BLOCKS[..],
                    End::Done(DONE, done_since),
                    Some((fold_h(&th), open)),
                )
            } else if n == 0 {
                (&BLOCKS[..0], End::Waiting, None)
            } else {
                (&BLOCKS[..n], End::Open { quiet_ms: last }, None)
            }
        } else {
            let in_state = moving.then_some(look.since_ms);
            match look.state {
                ShellPartStateV1::Idle => (&BLOCKS[..0], End::Waiting, None),
                ShellPartStateV1::Running => {
                    // On its own the running state shows two blocks come,
                    // then waits for the next.
                    let t = in_state.unwrap_or(u64::MAX);
                    let times = [0, ARRIVALS[1] - ARRIVALS[0]];
                    let (n, last) = arrived(&times, t);
                    for (k, slot) in since[..n].iter_mut().enumerate() {
                        *slot = in_state
                            .filter(|t| t - times[k] < SHOW_MS)
                            .map(|t| t - times[k]);
                    }
                    (
                        &BLOCKS[..n.max(1).min(RUNNING_BLOCKS)],
                        End::Open { quiet_ms: last },
                        None,
                    )
                }
                ShellPartStateV1::Done => {
                    // The blocks the running state did not have come up
                    // one after another, then the foot.
                    for (k, slot) in since.iter_mut().enumerate().skip(RUNNING_BLOCKS) {
                        let delay = (k - RUNNING_BLOCKS) as u64 * STAGGER_MS * 2;
                        // Not come yet (`Some(0)` is unseen), coming, or there.
                        *slot = in_state
                            .filter(|t| *t < delay + SHOW_MS)
                            .map(|t| t.saturating_sub(delay));
                    }
                    (
                        &BLOCKS[..],
                        End::Done(DONE, in_state.filter(|t| *t < done_ms())),
                        Some((fold_h(&th), 0.0)),
                    )
                }
                _ => (
                    &BLOCKS[..RUNNING_BLOCKS],
                    End::Stopped(STOPPED, in_state.filter(|t| *t < kit::MARK_MS + SHOW_MS)),
                    None,
                ),
            }
        };
        let shown = Shown {
            who: Who::Guest,
            meta: META,
            blocks,
            since: &since[..blocks.len()],
            end,
            fold,
        };
        let _ = draw_answer(surface, r, &shown, look);
    });
}

/// When the done state on its own has come to rest.
fn done_ms() -> u64 {
    (BLOCKS.len() - RUNNING_BLOCKS) as u64 * STAGGER_MS * 2 + SHOW_MS + kit::MARK_MS
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(END_MS + SHOW_MS + kit::MARK_MS) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.within(ARRIVALS[1] - ARRIVALS[0] + QUIET_MS.max(SHOW_MS)),
        ShellPartStateV1::Done => look.within(done_ms()),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS + SHOW_MS),
        _ => false,
    }
}

/// Where the fold's line of the sample is when it shows one.
fn fold_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let pad = pad(th);
    let body_y = r.y + head_h(th) + scaled(th, 2);
    ShellRect {
        x: r.x + pad,
        y: body_y + fold_h(th) + scaled(th, 2),
        w: r.w - pad * 2,
        h: scaled(th, 18),
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let ended = look.at_rest_now() || look.since_ms >= END_MS;
    if look.trying && ended {
        // Folded, its line is under the fold; open, at the end of it all.
        let folded = fold_rect(th, r);
        let w = width(th) - pad(th) * 2;
        let open_y = r.y + head_h(th) + scaled(th, 2) + blocks_h(th, &BLOCKS, w) + scaled(th, 2);
        let y = if look.value == 0 { open_y } else { folded.y };
        out.push(ShellRect {
            y: y.min(r.bottom() - folded.h),
            ..folded
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if now_ms.saturating_sub(tried.at_ms) < END_MS {
        return None;
    }
    Some(tried.valued(tried.value ^ 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "ai-answer",
    group: ShellPartGroupV1::Chat,
    name: "答え",
    role: "Claude の答えの本文（段落、箇条、コード）を、記録が届いた順に組む。長い答えはたためる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
