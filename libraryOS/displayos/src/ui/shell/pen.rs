//! One pass that lays a sheet out, draws it and lists what can be pressed on
//! it: a card of the bar, a page of the first guide. Without a surface the
//! pass only measures, so what is drawn and what is hit can not come apart.

use super::alloc::vec::Vec;
use super::glass::Look;
use super::layout::ShellRect;
use super::paint::{self, Rgb, Surface};
use super::pointer::Touch;
use super::theme::ShellThemeV1;
use super::toasts;
use super::widgets::{self, ButtonLevel, Icon};

/// How round what lies on a sheet is.
pub(super) const TILE_R: i32 = 11;

/// The look on a sheet: its ground is the sheet's.
pub(super) fn on_sheet(layout: &ShellThemeV1) -> ShellThemeV1 {
    let ground = Look::of(layout).ground;
    ShellThemeV1 {
        card: ground,
        // Tiles are told from the ground by it alone.
        ground: if layout.outlined() {
            ground
        } else {
            layout.ground
        },
        ..*layout
    }
}

/// An opaque pixel of a color.
pub(super) fn solid([r, g, b]: Rgb) -> u32 {
    0xFF00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
}

/// `D` is what can be done on the sheet.
pub(super) struct Pen<'p, 's, D> {
    pub(super) surface: Option<&'p mut Surface<'s>>,
    pub(super) th: ShellThemeV1,
    pub(super) look: Look,
    pub(super) live: Rgb,
    pub(super) w: i32,
    /// How far down it has come.
    pub(super) y: i32,
    pub(super) hover: Option<D>,
    pub(super) pressed: bool,
    pub(super) parts: Vec<(D, ShellRect)>,
}

impl<'s, D: Copy + PartialEq> Pen<'_, 's, D> {
    pub(super) fn draw(&mut self, draw: impl FnOnce(&mut Surface<'s>)) {
        if let Some(surface) = self.surface.as_deref_mut() {
            draw(surface);
        }
    }

    /// `words` at `x`, their middle at `cy`; cut with "…" at `max_w`. Says
    /// how wide they are.
    pub(super) fn words(
        &mut self,
        (x, cy): (i32, i32),
        (px, ink, strong): (u16, Rgb, bool),
        words: &str,
        max_w: i32,
    ) -> i32 {
        let mut style = self.th.text(px, ink);
        if strong {
            style = style.semibold();
        }
        let top = self.th.text_top(cy, px);
        let w = paint::measure(words, style);
        if w <= max_w {
            self.draw(|surface| {
                let _ = paint::text(surface, x, top, style, words, w + 1);
            });
            return w;
        }
        let cut = toasts::ellipsized(words, style, max_w);
        self.draw(|surface| {
            let _ = paint::text(surface, x, top, style, &cut, max_w + 1);
        });
        paint::measure(&cut, style)
    }

    pub(super) fn at_right(
        &mut self,
        (right, cy): (i32, i32),
        (px, ink): (u16, Rgb),
        words: &str,
        max_w: i32,
    ) -> i32 {
        let w = paint::measure(words, self.th.text(px, ink)).min(max_w);
        self.words((right - w, cy), (px, ink, false), words, max_w)
    }

    pub(super) fn in_middle(
        &mut self,
        (cx, cy): (i32, i32),
        (px, ink, strong): (u16, Rgb, bool),
        words: &str,
        max_w: i32,
    ) {
        let mut style = self.th.text(px, ink);
        if strong {
            style = style.semibold();
        }
        let w = paint::measure(words, style).min(max_w);
        self.words((cx - w / 2, cy), (px, ink, strong), words, max_w);
    }

    /// `words` in at most `most` lines from the top `y`, `step` apart. Says
    /// how many there are.
    pub(super) fn lines(
        &mut self,
        (x, y): (i32, i32),
        (px, ink, strong): (u16, Rgb, bool),
        words: &str,
        (max_w, step, most): (i32, i32, i32),
    ) -> i32 {
        let mut rest = words;
        for line in 0..most {
            let cy = y + line * step + step / 2;
            // A line of semibold is a little wider than it was measured.
            let room = if strong { max_w * 24 / 25 } else { max_w };
            let (cut, count) = toasts::wrapped(&self.th, px, rest, room);
            if count == 1 || line + 1 == most {
                self.words((x, cy), (px, ink, strong), rest, max_w);
                return line + 1;
            }
            self.words((x, cy), (px, ink, strong), &rest[..cut], max_w);
            rest = rest[cut..].trim_start();
        }
        most
    }

    /// `r` can be pressed, or tells something of its own.
    pub(super) fn part(&mut self, does: D, r: ShellRect) -> Touch {
        self.parts.push((does, r));
        match (self.hover == Some(does), self.pressed) {
            (false, _) => Touch::Rest,
            (true, false) => Touch::Hover,
            (true, true) => Touch::Pressed,
        }
    }

    /// The ground of something that lies on the card.
    pub(super) fn tile(&mut self, r: ShellRect, wash: u8) {
        self.draw(|surface| {
            let th = surface.th;
            paint::fill_round_rect(surface, r, TILE_R, th.line, wash);
            if th.outlined() {
                widgets::outline(surface, r, TILE_R);
            }
        });
    }

    pub(super) fn icon(&mut self, icon: Icon, at: (i32, i32), ink: Rgb) {
        self.draw(|surface| widgets::icon(surface, icon, at.0, at.1, ink));
    }

    /// A button that ends at `right`. Says where it begins.
    pub(super) fn button(
        &mut self,
        (right, cy): (i32, i32),
        label: &str,
        level: ButtonLevel,
        does: D,
    ) -> i32 {
        const H: i32 = 28;
        let w = widgets::button_width(&self.th, label) + 4;
        let r = ShellRect {
            x: right - w,
            y: cy - H / 2,
            w,
            h: H,
        };
        self.button_in(r, label, level, does);
        r.x
    }

    pub(super) fn button_in(&mut self, r: ShellRect, label: &str, level: ButtonLevel, does: D) {
        let touch = self.part(does, r);
        self.draw(|surface| {
            let lit = widgets::touch_amount(touch, None, false);
            widgets::button(surface, r, label, level, lit, touch == Touch::Pressed);
        });
    }
}
