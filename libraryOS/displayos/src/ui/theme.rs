#![allow(dead_code)]

use crate::ui::visual_design::DAWN_COLOR_TOKENS_V3;

#[derive(Clone, Copy)]
pub struct UiTheme {
    pub bg0: [u8; 3],
    pub bg1: [u8; 3],
    pub bar_bg: [u8; 3],
    pub bar_text: [u8; 3],
    pub bar_accent: [u8; 3],
    pub panel_bg: [u8; 3],
    pub panel_border: [u8; 3],
    pub panel_title: [u8; 3],
    pub panel_text: [u8; 3],
    pub panel_muted: [u8; 3],
    pub dock_bg: [u8; 3],
    pub dock_border: [u8; 3],
    pub window_bg: [u8; 3],
    pub accent: [u8; 3],
}

#[inline]
pub fn tint(rgb: [u8; 3], delta: i16) -> [u8; 3] {
    let r = (rgb[0] as i16 + delta).clamp(0, 255) as u8;
    let g = (rgb[1] as i16 + delta).clamp(0, 255) as u8;
    let b = (rgb[2] as i16 + delta).clamp(0, 255) as u8;
    [r, g, b]
}

pub const THEME: UiTheme = UiTheme {
    bg0: DAWN_COLOR_TOKENS_V3.bg0,
    bg1: DAWN_COLOR_TOKENS_V3.bg1,
    bar_bg: DAWN_COLOR_TOKENS_V3.bar_bg,
    bar_text: DAWN_COLOR_TOKENS_V3.bar_text,
    bar_accent: DAWN_COLOR_TOKENS_V3.bar_accent,
    panel_bg: DAWN_COLOR_TOKENS_V3.panel_bg,
    panel_border: DAWN_COLOR_TOKENS_V3.panel_border,
    panel_title: DAWN_COLOR_TOKENS_V3.panel_title,
    panel_text: DAWN_COLOR_TOKENS_V3.panel_text,
    panel_muted: DAWN_COLOR_TOKENS_V3.panel_muted,
    dock_bg: DAWN_COLOR_TOKENS_V3.dock_bg,
    dock_border: DAWN_COLOR_TOKENS_V3.dock_border,
    window_bg: DAWN_COLOR_TOKENS_V3.window_bg,
    accent: DAWN_COLOR_TOKENS_V3.accent,
};

/// Height of a window's title band in device pixels: 22 units of the
/// display's scale.
pub const TITLE_BAR_H: i32 = crate::drivers::framebuffer::UI_SCALE.px(22);

/// The colors of the look the desktop is in now (`ui::shell::ShellThemeV1`,
/// its four presets and `shell theme`), for what is drawn outside the
/// shell's own surface: the background F8 shows and the grounds of the
/// sample windows. They follow a change of the look; `THEME` above does not,
/// and is kept for the parts still drawn in it (`compositor::scene`,
/// `compositor::damage`, `window::devpanel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveColors {
    /// Behind everything, and the ground one step up from it.
    pub ground: [u8; 3],
    pub tile: [u8; 3],
    /// A window's ground.
    pub card: [u8; 3],
    /// Hairlines over the ground.
    pub line: [u8; 3],
    /// What is live.
    pub accent: [u8; 3],
}

/// The colors of `cfg`'s look.
pub fn live_colors_of(cfg: &crate::ui::shell::ShellConfigV1) -> LiveColors {
    let th = cfg.theme;
    let line_share = u16::from(th.line_alpha.max(24));
    let mix = |a: [u8; 3], b: [u8; 3]| -> [u8; 3] {
        core::array::from_fn(|i| {
            ((u16::from(a[i]) * (255 - line_share) + u16::from(b[i]) * line_share) / 255) as u8
        })
    };
    LiveColors {
        ground: th.ground,
        tile: th.tile,
        card: th.card,
        line: mix(th.ground, th.line),
        accent: cfg.accent(),
    }
}

/// The colors of the look the desktop is in now.
pub fn live_colors() -> LiveColors {
    live_colors_of(&crate::ui::shell::shell_config())
}
