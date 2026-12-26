//! The instruments in front of the city, in the look the shell is drawn in.
//! A plate, its words and its keys are parts of Dawn and follow its theme.
//! What stands in the scene itself (carriers, spheres, guide lines) keeps
//! the light of the scene and is never read from here.
use super::super::{
    ShellRect,
    paint::{self, Rgb, Surface},
    theme::ShellThemeV1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Hud {
    /// The ground of a plate, and how much of the scene it hides.
    pub ground: Rgb,
    pub alpha: u8,
    /// A plate's outline, already mixed with its ground.
    pub line: Rgb,
    pub ink: Rgb,
    pub soft: Rgb,
    /// What is live, what is settled, what needs attention, and a fourth
    /// color to tell owners apart. All four can carry words on a plate.
    pub live: Rgb,
    pub ok: Rgb,
    pub warm: Rgb,
    pub rose: Rgb,
    /// The mark of the chosen one: a fill, with the ink that is read on it.
    pub mark: Rgb,
    pub on_mark: Rgb,
    /// A key at rest and under the pointer.
    pub key: Rgb,
    pub key_hot: Rgb,
    /// The dark side of a small solid drawn on a plate.
    pub shade: Rgb,
    pub radius: i32,
}

fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|v| {
        let v = f32::from(v) / 255.;
        v * v
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

impl Hud {
    pub(super) fn of(th: &ShellThemeV1) -> Self {
        let strength = f32::from(th.line_alpha) / 255.;
        // Words are read by the ratio of the two lights, not their distance.
        let far = |a, b| {
            let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
            if a > b { a / b } else { b / a }
        };
        let mark = th.brand;
        Self {
            ground: th.card,
            // The scene is brighter than the light behind a panel.
            alpha: th.card_alpha.max(236),
            line: paint::mix(th.card, th.line, (strength * 1.5).clamp(0.16, 0.7)),
            ink: th.ink,
            soft: th.ink_soft,
            live: th.accent.unwrap_or(th.ink),
            ok: th.ok,
            warm: th.attention,
            rose: th.brand_low,
            mark,
            on_mark: if far(th.ink, mark) >= far(th.ground, mark) {
                th.ink
            } else {
                th.ground
            },
            key: paint::mix(th.card, th.line, 0.06 + 0.06 * strength),
            key_hot: paint::mix(th.card, th.line, 0.15 + 0.1 * strength),
            shade: if th.dark() { th.ground } else { th.ink },
            radius: th.radius(),
        }
    }

    /// The ground of a plate, with its outline in `edge`.
    pub(super) fn plate(&self, s: &mut Surface<'_>, r: ShellRect, edge: Rgb) {
        paint::fill_round_rect(s, r, self.radius, self.ground, self.alpha);
        paint::stroke_round_rect(s, r, self.radius, edge, 255);
    }

    /// A key. The current one of a row keeps its words in the strongest ink
    /// and stands on a warm line, as the shell's own tabs do.
    pub(super) fn key(
        &self,
        s: &mut Surface<'_>,
        r: ShellRect,
        current: bool,
        hot: bool,
        pressed: bool,
    ) {
        let fill = if hot || pressed || current {
            self.key_hot
        } else {
            self.key
        };
        paint::fill_round_rect(
            s,
            r,
            self.radius,
            fill,
            if current { 255 } else { self.alpha },
        );
        paint::stroke_round_rect(
            s,
            r,
            self.radius,
            if hot || pressed { self.live } else { self.line },
            255,
        );
        if current {
            let w = (r.w - 16).clamp(4, 34);
            paint::fill_rect(
                s,
                ShellRect {
                    x: r.x + (r.w - w) / 2,
                    y: r.bottom() - 4,
                    w,
                    h: 2,
                },
                self.mark,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::theme::ShellThemePresetV1;
    use super::*;

    /// The contrast WCAG measures, from the exact sRGB curve.
    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let light = |color: Rgb| {
            let [r, g, b] = color.map(|v| {
                let v = f32::from(v) / 255.;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    libm::powf((v + 0.055) / 1.055, 2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_look_keeps_the_words_on_plates_and_keys_readable() {
        for preset in ShellThemePresetV1::ALL {
            let mut th = preset.theme();
            th.accent.get_or_insert([0x7A, 0xA7, 0xFF]);
            let hud = Hud::of(&th);
            assert_eq!(hud.ground, th.card, "{}", preset.name());
            for color in [hud.ink, hud.soft, hud.live, hud.ok, hud.warm] {
                assert!(contrast(color, hud.ground) >= 4.5, "{}", preset.name());
            }
            assert!(contrast(hud.rose, hud.ground) >= 4., "{}", preset.name());
            for key in [hud.key, hud.key_hot] {
                assert!(contrast(hud.ink, key) >= 4.5, "{}", preset.name());
            }
            assert!(contrast(hud.on_mark, hud.mark) >= 4.5, "{}", preset.name());
        }
    }
}
