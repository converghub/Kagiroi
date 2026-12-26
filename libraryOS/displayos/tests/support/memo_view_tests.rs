include!("../../src/ui/memo/view.rs");

mod damage_tests {
    use super::*;

    #[test]
    fn damage_is_the_least_containing_rectangle_for_every_three_by_three_mask() {
        let area = Rect::new(1, 1, 3, 3);
        for mask in 0..512 {
            let mut pixels = [7; 25];
            let s = Surface {
                buf: &mut pixels,
                w: 5,
                h: 5,
            };
            let damage = Damage::capture(&s, area);
            let mut changes = Vec::new();
            for i in 0..9 {
                if mask & (1 << i) != 0 {
                    let (x, y) = (1 + i % 3, 1 + i / 3);
                    s.buf[(5 * y + x) as usize] = 0;
                    changes.push((x, y));
                }
            }
            let mut out = Vec::new();
            damage.finish(&s, &mut out);
            if changes.is_empty() {
                assert!(out.is_empty());
                continue;
            }
            assert_eq!(out.len(), 1);
            let r = out[0];
            assert!(changes.iter().all(|&(x, y)| r.holds(x, y)));
            for edge in [r.x, r.x + r.w - 1] {
                assert!(changes.iter().any(|&(x, _)| x == edge));
            }
            for edge in [r.y, r.y + r.h - 1] {
                assert!(changes.iter().any(|&(_, y)| y == edge));
            }
        }
    }
}

mod label_tests {
    use super::*;

    /// The labels that stand in a place of a fixed size are drawn whole at
    /// every text size of the theme and every scale of the display.
    #[test]
    fn every_label_fits_its_place() {
        for scale in [85, 100, 120, 150, 180, 200, 240] {
            for face in [
                VectorFace::Cantarell,
                VectorFace::Inter,
                VectorFace::FiraMono,
            ] {
                let look = Look {
                    paper: [0; 3],
                    side: [0; 3],
                    ink: [255; 3],
                    soft: [200; 3],
                    faint: [150; 3],
                    line: [255; 3],
                    line_alpha: 19,
                    accent: [255; 3],
                    caret: [255; 3],
                    ok: [255; 3],
                    attention: [255; 3],
                    face,
                    scale,
                };
                let width =
                    |size: i32, text: &str| vector::measure(text, look.style(size, look.ink));
                // The list as it is, and in a window so narrow that it
                // takes less.
                for wide in [800, 480] {
                    let g = geometry(look.px(wide), look.px(440), &look, true, true, false);
                    let (sheet, find) = (g.sheet.unwrap(), g.find.unwrap());
                    let what = |label: &str| format!("{label} at {scale}, {wide} wide, {face:?}");
                    let pad = look.px(6);
                    let new = new_button(sheet, &look);
                    assert!(
                        width(16, NEW_LABEL) + 2 * pad <= new.w,
                        "{}",
                        what(NEW_LABEL)
                    );
                    let title = look.style(20, look.ink).semibold();
                    assert!(
                        sheet.x + look.px(18) + vector::measure(LIST_TITLE, title) + pad <= new.x,
                        "{}",
                        what(LIST_TITLE)
                    );
                    for trashed in [false, true] {
                        let (one, two) = foot_labels(trashed);
                        for (label, r) in [one, two].iter().zip(foot_buttons(sheet, &look)) {
                            assert!(width(16, label) + 2 * pad <= r.w, "{}", what(label));
                        }
                    }
                    let row = sheet_row(sheet, &look, 0);
                    assert!(
                        width(15, NAMING_HINT) <= row.w - look.px(20),
                        "{}",
                        what(NAMING_HINT)
                    );
                    // The field of the search keeps room for some words.
                    let field = find.w - find.h - width(16, FIND_HINT) - look.px(56);
                    if wide == 800 {
                        assert!(
                            field - width(16, FIND_LABEL) >= look.px(120),
                            "{}",
                            what(FIND_HINT)
                        );
                    }
                }
            }
        }
    }
}
