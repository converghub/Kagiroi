//! The look of the shell as data: every color, every translucency and the
//! shape of its parts. Drawing reads only this value, so another look needs
//! no drawing code.
//!
//! A theme starts from a preset and may override any token:
//!
//! ```text
//! theme = paper
//! theme.card = ffffff
//! theme.radius = 6
//! theme.accent = auto
//! ```
//!
//! A color is six hex digits. `auto` is allowed where a token can follow
//! something else (the accent follows the light, the caret the accent).
//! `theme.font` names one of the typefaces the shell carries, and
//! `theme.font_scale` sets the size of all text in percent.

use core::fmt;

use crate::ui::text::vector::{self as vtext, VectorFace, VectorTextStyle};

pub type ShellRgbV1 = [u8; 3];

/// The value of one token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellThemeValueV1 {
    Color(ShellRgbV1),
    /// Follows something else; only for the tokens that say so.
    Auto,
    Number(u8),
    Font(ShellFontV1),
}

/// A typeface the shell's text can be set in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFontV1 {
    /// Cantarell: humanist, the face the shell was drawn for.
    Cantarell,
    /// Inter: a neutral grotesque made for screens.
    Inter,
    /// Fira Mono: every glyph the same width.
    Mono,
}

impl ShellFontV1 {
    pub const ALL: [Self; 3] = [Self::Cantarell, Self::Inter, Self::Mono];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Cantarell => "cantarell",
            Self::Inter => "inter",
            Self::Mono => "mono",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|font| font.name() == name)
    }

    const fn face(self) -> VectorFace {
        match self {
            Self::Cantarell => VectorFace::Cantarell,
            Self::Inter => VectorFace::Inter,
            Self::Mono => VectorFace::FiraMono,
        }
    }
}

impl fmt::Display for ShellThemeValueV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Color([r, g, b]) => write!(f, "{r:02x}{g:02x}{b:02x}"),
            Self::Auto => f.write_str("auto"),
            Self::Number(n) => write!(f, "{n}"),
            Self::Font(font) => f.write_str(font.name()),
        }
    }
}

/// Reads a color: six hex digits, with or without a leading `#`.
pub fn parse_shell_color(text: &str) -> Option<ShellRgbV1> {
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

macro_rules! shell_theme {
    (
        colors { $( $(#[$cdoc:meta])* $color:ident, )* }
        autos { $( $(#[$adoc:meta])* $auto:ident, )* }
        numbers { $( $(#[$ndoc:meta])* $number:ident [$lo:literal, $hi:literal], )* }
        fonts { $( $(#[$fdoc:meta])* $font:ident, )* }
    ) => {
        /// The look of the shell. Every field is a token with the same name
        /// in the text form (`theme.<field>`).
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct ShellThemeV1 {
            /// The preset this look started from.
            pub preset: ShellThemePresetV1,
            $( $(#[$cdoc])* pub $color: ShellRgbV1, )*
            $( $(#[$adoc])* pub $auto: Option<ShellRgbV1>, )*
            $( $(#[$ndoc])* pub $number: u8, )*
            $( $(#[$fdoc])* pub $font: ShellFontV1, )*
        }

        /// One named part of the look.
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum ShellThemeTokenV1 {
            $( $color, )*
            $( $auto, )*
            $( $number, )*
            $( $font, )*
        }

        impl ShellThemeTokenV1 {
            pub const ALL: &'static [Self] = &[
                $( Self::$color, )*
                $( Self::$auto, )*
                $( Self::$number, )*
                $( Self::$font, )*
            ];

            pub const fn name(self) -> &'static str {
                match self {
                    $( Self::$color => stringify!($color), )*
                    $( Self::$auto => stringify!($auto), )*
                    $( Self::$number => stringify!($number), )*
                    $( Self::$font => stringify!($font), )*
                }
            }

            /// What a value of this token may be, for a message.
            pub const fn expects(self) -> &'static str {
                match self {
                    $( Self::$color => "色は 16 進の 6 桁です", )*
                    $( Self::$auto => "auto か 16 進の 6 桁です", )*
                    $( Self::$number => concat!(
                        stringify!($lo), " から ", stringify!($hi), " までの数です"
                    ), )*
                    $( Self::$font => "字体は cantarell、inter、mono です", )*
                }
            }

            pub fn get(self, theme: &ShellThemeV1) -> ShellThemeValueV1 {
                match self {
                    $( Self::$color => ShellThemeValueV1::Color(theme.$color), )*
                    $( Self::$auto => match theme.$auto {
                        Some(color) => ShellThemeValueV1::Color(color),
                        None => ShellThemeValueV1::Auto,
                    }, )*
                    $( Self::$number => ShellThemeValueV1::Number(theme.$number), )*
                    $( Self::$font => ShellThemeValueV1::Font(theme.$font), )*
                }
            }

            /// Reads a value of this token from text; `None` when it is not
            /// one (a number out of range included).
            pub fn parse(self, text: &str) -> Option<ShellThemeValueV1> {
                match self {
                    $( Self::$color => parse_shell_color(text).map(ShellThemeValueV1::Color), )*
                    $( Self::$auto => if text == "auto" {
                        Some(ShellThemeValueV1::Auto)
                    } else {
                        parse_shell_color(text).map(ShellThemeValueV1::Color)
                    }, )*
                    $( Self::$number => text
                        .parse::<u8>()
                        .ok()
                        .filter(|n| ($lo..=$hi).contains(n))
                        .map(ShellThemeValueV1::Number), )*
                    $( Self::$font => ShellFontV1::from_name(text).map(ShellThemeValueV1::Font), )*
                }
            }

            /// Puts a value of the token's own kind into the theme; any
            /// other value changes nothing and returns false.
            pub fn set(self, theme: &mut ShellThemeV1, value: ShellThemeValueV1) -> bool {
                match (self, value) {
                    $( (Self::$color, ShellThemeValueV1::Color(color)) => theme.$color = color, )*
                    $( (Self::$auto, ShellThemeValueV1::Color(color)) => {
                        theme.$auto = Some(color)
                    } )*
                    $( (Self::$auto, ShellThemeValueV1::Auto) => theme.$auto = None, )*
                    $( (Self::$number, ShellThemeValueV1::Number(n)) if ($lo..=$hi).contains(&n) => {
                        theme.$number = n
                    } )*
                    $( (Self::$font, ShellThemeValueV1::Font(font)) => theme.$font = font, )*
                    _ => return false,
                }
                true
            }
        }
    };
}

shell_theme! {
    colors {
        /// Behind everything.
        ground,
        /// The top bar and the status bar.
        bar,
        /// The work area while it shows something else than the terminal.
        tile,
        /// A panel, and the terminal's card and the ground of its text.
        card,
        /// Hairlines, outlines and the wash a touched button gets.
        line,
        /// Text, strongest first. Every preset keeps all four readable
        /// (4.5:1, the level WCAG asks of small text) on every ground the
        /// shell writes on: the bars, the cards, the tiles and what is
        /// behind them.
        ink,
        ink_soft,
        ink_faint,
        ink_dim,
        /// What is in order, and what needs attention.
        ok,
        attention,
        /// The light of the mark in the top bar, and the warm color of
        /// everything that moves: a running bar, a grain in flight.
        brand,
        /// The horizon under the mark's light.
        brand_low,
        /// Terminal text and its prompt.
        term_ink,
        term_prompt,
    }
    autos {
        /// What is live or in progress; `auto` follows the light.
        accent,
        /// The terminal's caret; `auto` follows the accent.
        term_caret,
    }
    numbers {
        /// How opaque a panel and the status bar are over the light.
        card_alpha [0, 255],
        status_alpha [0, 255],
        /// Strength of hairlines and outlines.
        line_alpha [0, 255],
        /// Strength of the bright line along a panel's upper edge.
        edge_alpha [0, 255],
        /// Corner radius of the work area and the panels.
        radius [0, 20],
        /// Space between a panel's edge and its contents.
        card_pad [8, 24],
        /// Space at the edges that have no bar, and between the cards.
        pad [2, 24],
        gap [2, 24],
        /// Width of the panel column, in percent of the surface.
        side_percent [18, 40],
        /// Size of all text, in percent of the size it was drawn for.
        font_scale [85, 120],
    }
    fonts {
        /// The typeface of all text outside the terminal.
        font,
    }
}

/// The four sizes of text, at 100% of the look's scale (`font_scale`): a
/// note (units, small headings, the key of a setting, the words of a tag),
/// the body, what stands out, and a title. Sizes drawn elsewhere are the
/// ones not yet brought to these (12, 14, 18 and the clock's 30; see the
/// report of the text steps).
pub const SHELL_TEXT_NOTE: u16 = 11;
pub const SHELL_TEXT_BODY: u16 = 13;
pub const SHELL_TEXT_STRONG: u16 = 15;
pub const SHELL_TEXT_TITLE: u16 = 20;

/// A look the shell ships with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellThemePresetV1 {
    Midnight,
    Graphite,
    Paper,
    Contrast,
}

impl ShellThemePresetV1 {
    pub const ALL: [Self; 4] = [Self::Midnight, Self::Graphite, Self::Paper, Self::Contrast];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Midnight => "midnight",
            Self::Graphite => "graphite",
            Self::Paper => "paper",
            Self::Contrast => "contrast",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Midnight => "夜",
            Self::Graphite => "墨",
            Self::Paper => "紙",
            Self::Contrast => "くっきり",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.name() == name)
    }

    pub const fn theme(self) -> ShellThemeV1 {
        match self {
            Self::Midnight => ShellThemeV1::MIDNIGHT,
            Self::Graphite => ShellThemeV1::GRAPHITE,
            Self::Paper => ShellThemeV1::PAPER,
            Self::Contrast => ShellThemeV1::CONTRAST,
        }
    }
}

impl ShellThemeV1 {
    /// The look the shell starts in.
    pub const MIDNIGHT: Self = Self {
        preset: ShellThemePresetV1::Midnight,
        ground: [0x09, 0x09, 0x0B],
        bar: [0x0B, 0x0B, 0x0E],
        tile: [0x11, 0x11, 0x15],
        card: [0x18, 0x18, 0x1D],
        line: [0xFF, 0xFF, 0xFF],
        ink: [0xED, 0xED, 0xEF],
        ink_soft: [0xA1, 0xA1, 0xAC],
        ink_faint: [0x8E, 0x8E, 0x9A],
        ink_dim: [0x82, 0x82, 0x90],
        ok: [0x5B, 0xD6, 0xA0],
        attention: [0xF5, 0xB4, 0x54],
        brand: [0xF5, 0xB4, 0x54],
        brand_low: [0xEC, 0x78, 0x96],
        term_ink: [0xE3, 0xE6, 0xEA],
        term_prompt: [0xA1, 0xA1, 0xAC],
        accent: None,
        term_caret: None,
        card_alpha: 226,
        status_alpha: 205,
        line_alpha: 19,
        edge_alpha: 16,
        radius: 12,
        card_pad: 14,
        pad: 10,
        gap: 10,
        side_percent: 27,
        font_scale: 100,
        font: ShellFontV1::Cantarell,
    };

    /// Neutral grays, flatter and a little tighter.
    pub const GRAPHITE: Self = Self {
        preset: ShellThemePresetV1::Graphite,
        ground: [0x10, 0x11, 0x13],
        bar: [0x15, 0x17, 0x1A],
        tile: [0x17, 0x19, 0x1C],
        card: [0x1F, 0x22, 0x26],
        line: [0xFF, 0xFF, 0xFF],
        ink: [0xE8, 0xEA, 0xED],
        ink_soft: [0xA9, 0xAE, 0xB6],
        ink_faint: [0x94, 0x9A, 0xA3],
        ink_dim: [0x88, 0x8E, 0x97],
        ok: [0x6C, 0xCF, 0x9C],
        attention: [0xE8, 0xB4, 0x5A],
        brand: [0xE8, 0xB4, 0x5A],
        brand_low: [0xC9, 0x7A, 0x8C],
        term_ink: [0xE3, 0xE6, 0xEA],
        term_prompt: [0xA9, 0xAE, 0xB6],
        accent: None,
        term_caret: None,
        card_alpha: 240,
        status_alpha: 220,
        line_alpha: 22,
        edge_alpha: 10,
        radius: 10,
        card_pad: 14,
        pad: 10,
        gap: 10,
        side_percent: 27,
        font_scale: 100,
        font: ShellFontV1::Inter,
    };

    /// Dark text on light surfaces.
    pub const PAPER: Self = Self {
        preset: ShellThemePresetV1::Paper,
        ground: [0xE9, 0xE6, 0xDF],
        bar: [0xF4, 0xF2, 0xED],
        tile: [0xFB, 0xFA, 0xF7],
        card: [0xFF, 0xFF, 0xFF],
        line: [0x1A, 0x1A, 0x22],
        ink: [0x1B, 0x1B, 0x22],
        ink_soft: [0x4E, 0x4E, 0x5A],
        ink_faint: [0x5C, 0x5C, 0x69],
        ink_dim: [0x64, 0x64, 0x71],
        ok: [0x0F, 0x70, 0x48],
        attention: [0x92, 0x52, 0x00],
        brand: [0xD9, 0x8A, 0x1E],
        brand_low: [0xC2, 0x4E, 0x6E],
        term_ink: [0x22, 0x24, 0x2B],
        term_prompt: [0x6A, 0x6A, 0x78],
        accent: Some([0x2F, 0x5F, 0xD0]),
        term_caret: None,
        card_alpha: 232,
        status_alpha: 224,
        line_alpha: 30,
        edge_alpha: 0,
        radius: 12,
        card_pad: 14,
        pad: 10,
        gap: 10,
        side_percent: 27,
        font_scale: 100,
        font: ShellFontV1::Cantarell,
    };

    /// Black and white with nothing translucent.
    pub const CONTRAST: Self = Self {
        preset: ShellThemePresetV1::Contrast,
        ground: [0x00, 0x00, 0x00],
        bar: [0x00, 0x00, 0x00],
        tile: [0x00, 0x00, 0x00],
        card: [0x00, 0x00, 0x00],
        line: [0xFF, 0xFF, 0xFF],
        ink: [0xFF, 0xFF, 0xFF],
        ink_soft: [0xE6, 0xE6, 0xE6],
        ink_faint: [0xC8, 0xC8, 0xC8],
        ink_dim: [0x8C, 0x8C, 0x8C],
        ok: [0x5C, 0xFF, 0xB0],
        attention: [0xFF, 0xD2, 0x3F],
        brand: [0xFF, 0xD2, 0x3F],
        brand_low: [0xFF, 0x7A, 0xA8],
        term_ink: [0xFF, 0xFF, 0xFF],
        term_prompt: [0xE6, 0xE6, 0xE6],
        accent: None,
        term_caret: None,
        card_alpha: 255,
        status_alpha: 255,
        line_alpha: 120,
        edge_alpha: 0,
        radius: 8,
        card_pad: 14,
        pad: 10,
        gap: 10,
        side_percent: 27,
        font_scale: 100,
        font: ShellFontV1::Cantarell,
    };

    /// The style of text drawn for `px` pixels in `color`: in the look's
    /// typeface, at the look's scale.
    pub(super) fn text(&self, px: u16, color: ShellRgbV1) -> VectorTextStyle {
        let scaled = (px as u32 * self.font_scale as u32 + 50) / 100;
        VectorTextStyle::new(scaled.clamp(1, u16::MAX as u32) as u16, color).face(self.font.face())
    }

    /// Line box top that centers text drawn for `px` pixels on `center_y`.
    pub(super) fn text_top(&self, center_y: i32, px: u16) -> i32 {
        let style = self.text(px, [0; 3]);
        if self.font == ShellFontV1::Cantarell {
            // The offsets the shell was drawn with, kept so that the default
            // look stays where it was to the pixel.
            super::paint::text_top(center_y, style.px)
        } else {
            center_y - vtext::cap_middle(style.face, style.px)
        }
    }

    /// The look as a desk shows it: the same, its text a quarter larger. The
    /// size of a text is the height from its highest to its lowest letters,
    /// so that 13 is an em of 10 at the bench, where much has to fit beside
    /// a terminal, and one of 12 on a desk: what menus and lists are read in
    /// elsewhere.
    pub const fn at_desk(mut self) -> Self {
        self.font_scale = self.font_scale.saturating_add(self.font_scale / 4);
        self
    }

    /// True for a look whose ground is dark: light arrives as brightness.
    pub(super) fn dark(&self) -> bool {
        u32::from(self.ground[0]) + u32::from(self.ground[1]) + u32::from(self.ground[2]) < 384
    }

    /// The warm color of what is moving.
    pub(super) const fn warm(&self) -> ShellRgbV1 {
        self.brand
    }

    /// The color of the moment something arrives: nearly white on a dark
    /// ground, the strongest ink on a light one.
    pub(super) fn hot(&self) -> ShellRgbV1 {
        let (toward, share) = if self.dark() {
            ([0xFF, 0xFA, 0xF0], 80)
        } else {
            (self.ink, 45)
        };
        core::array::from_fn(|i| {
            ((u32::from(self.brand[i]) * (100 - share) + u32::from(toward[i]) * share) / 100) as u8
        })
    }

    /// The quiet color of dots at rest and of what has settled.
    pub(super) fn cool(&self) -> ShellRgbV1 {
        if self.dark() {
            core::array::from_fn(|i| {
                ((u32::from(self.ink_faint[i]) + u32::from([0x94u8, 0xAA, 0xDC][i])) / 2) as u8
            })
        } else {
            self.ink_faint
        }
    }

    /// True for a look whose cards have the color of what they lie on: only
    /// there does a line tell where one ends. Elsewhere its own brightness
    /// does, and lines around everything would stand side by side.
    pub(super) fn outlined(&self) -> bool {
        self.card == self.ground
    }

    pub(super) const fn radius(&self) -> i32 {
        self.radius as i32
    }

    pub(super) const fn card_pad(&self) -> i32 {
        self.card_pad as i32
    }

    pub(super) const fn pad(&self) -> i32 {
        self.pad as i32
    }

    pub(super) const fn gap(&self) -> i32 {
        self.gap as i32
    }

    /// The tokens that differ from the preset this look started from.
    pub fn overrides(&self) -> impl Iterator<Item = (ShellThemeTokenV1, ShellThemeValueV1)> + '_ {
        let preset = self.preset.theme();
        ShellThemeTokenV1::ALL
            .iter()
            .map(move |token| (*token, token.get(self), token.get(&preset)))
            .filter(|(_, now, before)| now != before)
            .map(|(token, now, _)| (token, now))
    }
}

impl ShellThemeTokenV1 {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|token| token.name() == name)
    }
}

/// The light the shell stands in, as colors: three glows, low and outer
/// first, and the accent that goes with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellLightColorsV1 {
    pub glows: [ShellRgbV1; 3],
    pub accent: ShellRgbV1,
}

/// A part of a light of the user's own, by its name in the text form
/// (`light.<part>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellLightPartV1 {
    Low,
    Outer,
    High,
    Accent,
}

impl ShellLightPartV1 {
    pub const ALL: [Self; 4] = [Self::Low, Self::Outer, Self::High, Self::Accent];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Outer => "outer",
            Self::High => "high",
            Self::Accent => "accent",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.name() == name)
    }

    pub const fn get(self, colors: &ShellLightColorsV1) -> ShellRgbV1 {
        match self {
            Self::Low => colors.glows[0],
            Self::Outer => colors.glows[1],
            Self::High => colors.glows[2],
            Self::Accent => colors.accent,
        }
    }

    pub fn set(self, colors: &mut ShellLightColorsV1, color: ShellRgbV1) {
        match self {
            Self::Low => colors.glows[0] = color,
            Self::Outer => colors.glows[1] = color,
            Self::High => colors.glows[2] = color,
            Self::Accent => colors.accent = color,
        }
    }
}
