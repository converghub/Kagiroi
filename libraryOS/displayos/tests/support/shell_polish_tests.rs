//! Host test of the words the shell's faces are drawn with: how far they
//! stand out from what they stand on, in every look. Included by
//! `shell_workbench_tests.rs`. It reads the production theme; it is not a
//! guest scanout witness.

use super::shell::{self, ShellConfigV1};

/// How far apart two colors are to the eye, 1 to 21 (WCAG 2).
fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let luminance = |c: [u8; 3]| -> f64 {
        let [r, g, b] = c.map(|v| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

#[test]
fn the_words_of_the_new_parts_read_at_four_and_a_half_to_one_in_every_look() {
    assert_eq!(
        (
            shell::SHELL_TEXT_NOTE,
            shell::SHELL_TEXT_BODY,
            shell::SHELL_TEXT_STRONG,
            shell::SHELL_TEXT_TITLE
        ),
        (11, 13, 15, 20)
    );
    for preset in shell::ShellThemePresetV1::ALL {
        let th = ShellConfigV1::DEFAULT.with_theme(preset).theme;
        let name = preset.name();
        // (what, the words, what they stand on)
        let pairs = [
            ("a card's words", th.ink, th.card),
            ("a primary button", th.card, th.ink),
            ("a button at rest", th.ink_soft, th.card),
            ("a button touched", th.ink, th.card),
            ("a tab not chosen, on the ground", th.ink_faint, th.ground),
            ("a tab not chosen, on a card", th.ink_faint, th.card),
            ("a tab not chosen, on a tile", th.ink_faint, th.tile),
            ("the key under a setting", th.ink_faint, th.card),
            ("a refused entry", th.attention, th.card),
        ];
        for (what, ink, under) in pairs {
            let got = ratio(ink, under);
            assert!(got >= 4.5, "{name}: {what} is {got:.2}:1");
        }
        // The chosen row: its words on the wash of the accent over a card.
        let accent = ShellConfigV1::DEFAULT.with_theme(preset).accent();
        let wash: [u8; 3] = core::array::from_fn(|i| {
            ((u16::from(th.card[i]) * (255 - 40) + u16::from(accent[i]) * 40) / 255) as u8
        });
        let got = ratio(th.ink, wash);
        assert!(got >= 4.5, "{name}: a chosen row is {got:.2}:1");
    }
}
