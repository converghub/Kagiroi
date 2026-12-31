//! The sheet of what is open (`overview`): how it is laid out for any number
//! of windows, what lies where, and how it is drawn.

use super::SIZES;
use super::render;
use super::shell::{
    self, Image, ShellActionV1, ShellConfigV1, ShellIoV1, ShellOverviewAtV1, ShellOverviewHitV1,
    ShellOverviewV1, ShellRect, ShellThemePresetV1, ShellViewV1, ShellViewedV1,
};
use super::shell_app_dock_tests::sign;
use super::shell_home_tests::{desk, on_desk};
use std::sync::Arc;

/// What the bar and a dock at the bottom leave of 1280 x 720.
const SCREEN: ShellRect = ShellRect {
    x: 18,
    y: 40,
    w: 1244,
    h: 588,
};

/// What a window of `w` x `h` units might show, no larger than the sheet
/// wants it: a part of a page.
fn picture(layout: &ShellOverviewV1, view: ShellViewV1, w: i32, h: i32) -> Arc<Image> {
    let cfg = ShellConfigV1::DEFAULT;
    let snap = on_desk(view);
    let px = |units: i32| shell::shell_scale().px(units) as usize;
    let own = desk(px(1280), px(720), &cfg, view, snap.wall_clock_s);
    let (stride, w, h) = (px(1280), px(w), px(h));
    let px = render(&own, &snap);
    let most = layout.picture();
    let (sw, sh) = if w * most.1 > h * most.0 {
        (w.min(most.0), h * w.min(most.0) / w)
    } else {
        (w * h.min(most.1) / h, h.min(most.1))
    };
    Arc::new(shell::reduced(&px, stride, (w, h), (sw, sh)))
}

/// `count` windows, the last of them put away.
fn viewed(layout: &ShellOverviewV1, count: usize) -> Vec<ShellViewedV1> {
    let kinds = [
        ("メモ", "memo", ShellViewV1::Settings, 960, 640),
        ("電卓", "sums", ShellViewV1::Home, 420, 560),
        ("端末 2", "terminal", ShellViewV1::Terminal, 1100, 660),
        ("ファイル", "files", ShellViewV1::System, 900, 620),
        ("Assemblium", "assemblium", ShellViewV1::Updates, 1280, 720),
    ];
    let pictures: Vec<Arc<Image>> = kinds
        .iter()
        .map(|(.., view, w, h)| picture(layout, *view, *w, *h))
        .collect();
    (0..count)
        .map(|at| {
            let (title, name, ..) = kinds[at % kinds.len()];
            ShellViewedV1 {
                window: Some(40 + at as u16),
                title,
                away: at + 1 == count && count > 2,
                sign: Some(sign(name)),
                picture: Some(pictures[at % kinds.len()].clone()),
            }
        })
        .collect()
}

pub(super) fn sheet(
    preset: ShellThemePresetV1,
    layout: &ShellOverviewV1,
    viewed: &[ShellViewedV1],
    at: ShellOverviewAtV1,
) -> (Image, (i32, i32)) {
    let (mut glass, mut out) = (None, Image::default());
    let cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
    let place = shell::shell_overview_image(
        cfg.theme,
        cfg.accent(),
        layout,
        viewed,
        at,
        &mut glass,
        &mut out,
    );
    (out, place.expect("a sheet"))
}

#[test]
fn any_number_of_windows_is_in_view_and_answers_where_it_stands() {
    for (w, h) in SIZES {
        // Between a bar at the top and a dock at the left.
        let area = ShellRect {
            x: 92,
            y: 40,
            w: w as i32 - 92 - 18,
            h: h as i32 - 40 - 18,
        };
        for stays in [true, false] {
            for count in 0..=24usize {
                let layout = ShellOverviewV1::of(count, area, stays);
                let place = layout.place;
                let what = format!("{w}x{h} {count} {stays}");
                assert!(place.x > area.x && place.y > area.y, "{what}: {place:?}");
                assert!(
                    place.right() < area.right() && place.bottom() < area.bottom(),
                    "{what}"
                );
                // In the middle of what is free.
                assert!(
                    (2 * place.x + place.w - 2 * area.x - area.w).abs() <= 1,
                    "{what}"
                );
                // Every one of them has a part of the sheet, and only they.
                let mut seen = vec![0usize; count];
                for y in (place.y..place.bottom()).step_by(4) {
                    for x in (place.x..place.right()).step_by(4) {
                        match layout.hit(x, y).expect("on the sheet") {
                            ShellOverviewHitV1::One(at) => seen[at] += 1,
                            ShellOverviewHitV1::Close(at) => {
                                assert!(stays, "{what}");
                                seen[at] += 1;
                            }
                            ShellOverviewHitV1::Sheet => {}
                        }
                    }
                }
                assert!(seen.iter().all(|seen| *seen > 40), "{what}: {seen:?}");
                assert!(
                    seen.iter().all(|other| *other == seen[0]) || count == 0 || {
                        // The same room for each, but for the grid it is probed on.
                        let (least, most) = (seen.iter().min(), seen.iter().max());
                        most.unwrap() - least.unwrap() < most.unwrap() / 3 + 8
                    }
                );
                assert_eq!(layout.hit(place.x - 1, place.y + 5), None);
                assert_eq!(layout.hit(place.x + 5, place.bottom()), None);
            }
        }
    }
}

#[test]
fn few_windows_are_shown_large_and_many_smaller() {
    let screen = SCREEN;
    let wide = |count| ShellOverviewV1::of(count, screen, true).picture().0;
    assert!(wide(1) >= wide(4) && wide(4) > wide(12) && wide(12) >= wide(24));
    assert!(wide(1) >= 280, "{}", wide(1));
    // A lap of Alt+Tab is a smaller sheet than one that stays.
    let of = |stays| ShellOverviewV1::of(4, screen, stays).place;
    assert!(of(false).w < of(true).w && of(false).h < of(true).h);
    // A few stand in one row, and the rows of more are as full as can be.
    let rows = |count| {
        let layout = ShellOverviewV1::of(count, screen, true);
        let place = layout.place;
        let one = |x: i32, y: i32| matches!(layout.hit(x, y), Some(ShellOverviewHitV1::One(_)));
        let hits: Vec<bool> = (0..720)
            .map(|y| (place.x..place.right()).step_by(8).any(|x| one(x, y)))
            .collect();
        hits.windows(2).filter(|pair| !pair[0] && pair[1]).count()
    };
    assert_eq!((rows(3), rows(5), rows(12)), (1, 2, 2));
}

#[test]
fn the_arrow_keys_go_along_and_from_row_to_row() {
    // Seven on a wide screen: more than one row, the last one not full.
    let layout = ShellOverviewV1::of(7, SCREEN, true);
    for from in 0..7usize {
        assert_eq!(layout.stepped(from, 1, 0), (from + 1) % 7);
        assert_eq!(layout.stepped(from, -1, 0), (from + 6) % 7);
        let below = layout.stepped(from, 0, 1);
        let above = layout.stepped(from, 0, -1);
        assert!(below >= from && above <= from && below < 7);
        if below > from && below != 6 {
            assert_eq!(layout.stepped(below, 0, -1), from);
        }
    }
    let none = ShellOverviewV1::of(0, SCREEN, true);
    assert_eq!(none.stepped(0, 1, 0), 0);
    assert_eq!(none.stepped(0, 0, 1), 0);
    let one = ShellOverviewV1::of(1, SCREEN, true);
    assert_eq!((one.stepped(0, 1, 0), one.stepped(0, 0, 1)), (0, 0));
}

#[test]
fn what_is_chosen_put_away_or_under_the_pointer_shows() {
    for preset in ShellThemePresetV1::ALL {
        let layout = ShellOverviewV1::of(3, SCREEN, true);
        let mut windows = viewed(&layout, 3);
        let at = |chosen, hover| ShellOverviewAtV1 {
            chosen,
            hover,
            held: false,
        };
        let (first, place) = sheet(preset, &layout, &windows, at(0, None));
        assert!(place.0 < layout.place.x && place.1 < layout.place.y);
        let (second, _) = sheet(preset, &layout, &windows, at(1, None));
        assert!(first != second, "{preset:?}: the chosen one");
        let over = Some(ShellOverviewHitV1::One(1));
        let (hovered, _) = sheet(preset, &layout, &windows, at(0, over));
        let close = Some(ShellOverviewHitV1::Close(1));
        let (closing, _) = sheet(preset, &layout, &windows, at(0, close));
        assert!(hovered != first && closing != hovered, "{preset:?}");
        windows[2].away = false;
        let (back, _) = sheet(preset, &layout, &windows, at(0, None));
        assert!(back != first, "{preset:?}: one that was put away");
        // Without a picture its sign stands for it, and without either a mark.
        windows[0].picture = None;
        let (signed, _) = sheet(preset, &layout, &windows, at(0, None));
        windows[0].sign = None;
        let (marked, _) = sheet(preset, &layout, &windows, at(0, None));
        assert!(signed != back && marked != signed, "{preset:?}");
        // It is whole where it is, and a pixel is never brighter than it is
        // there.
        assert!(first.px.iter().all(|px| {
            let a = px >> 24;
            (px >> 16 & 255) <= a && (px >> 8 & 255) <= a && (px & 255) <= a
        }));
        let middle = first.px[first.h / 2 * first.w + first.w / 2];
        assert_eq!(middle >> 24, 255);
    }
}

#[test]
fn a_desk_offers_its_windows_as_pictures_and_no_page_about_them() {
    let cfg = ShellConfigV1::DEFAULT;
    let snap = on_desk(ShellViewV1::Home);
    let ui = shell::shell_palette_toggled(cfg, snap.ui).ui;
    let entries: Vec<ShellActionV1> = shell::shell_palette_entries(&cfg, &ui)
        .iter()
        .map(|(action, _)| *action)
        .collect();
    assert!(entries.contains(&ShellActionV1::Overview));
    assert!(!entries.contains(&ShellActionV1::View(ShellViewV1::Windows)));
    let out = shell::shell_act(cfg, ui, ShellActionV1::Overview);
    assert_eq!((out.io, out.ui.palette), (Some(ShellIoV1::Overview), None));
    assert_eq!(out.ui.view, ShellViewV1::Home);
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn overview_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = 540;
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    use ShellOverviewHitV1::{Close, One};
    let looks = [
        (
            "overview_5",
            ShellThemePresetV1::Midnight,
            5,
            true,
            0,
            Some(One(1)),
        ),
        ("overview_1", ShellThemePresetV1::Midnight, 1, true, 0, None),
        ("overview_0", ShellThemePresetV1::Midnight, 0, true, 0, None),
        (
            "overview_12",
            ShellThemePresetV1::Graphite,
            12,
            true,
            7,
            None,
        ),
        (
            "overview_pass",
            ShellThemePresetV1::Midnight,
            4,
            false,
            2,
            None,
        ),
        (
            "overview_paper",
            ShellThemePresetV1::Paper,
            3,
            true,
            1,
            Some(Close(0)),
        ),
        (
            "overview_contrast",
            ShellThemePresetV1::Contrast,
            3,
            true,
            1,
            Some(Close(0)),
        ),
    ];
    for (name, preset, count, stays, chosen, hover) in looks {
        let cfg = cfg.with_theme_kept(preset);
        let snap = on_desk(ShellViewV1::Home);
        let layout = desk(2560, 1440, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        let mut under = render(&layout, &snap);
        let own = ShellOverviewV1::of(count, SCREEN, stays);
        let at = ShellOverviewAtV1 {
            chosen,
            hover,
            held: false,
        };
        let (image, (x0, y0)) = sheet(preset, &own, &viewed(&own, count), at);
        for (at, top) in image.px.iter().enumerate() {
            let (x, y) = ((at % image.w) as i32 + x0, (at / image.w) as i32 + y0);
            if x < 0 || y < 0 || x >= layout.w || y >= layout.h {
                continue;
            }
            let under = &mut under[(y * layout.w + x) as usize];
            let left = 255 - (top >> 24);
            let part = |s: u32| ((top >> s) & 255) + ((*under >> s) & 255) * left / 255;
            *under = part(16) << 16 | part(8) << 8 | part(0);
        }
        let mut out = format!("P6\n{} {}\n255\n", layout.w, layout.h).into_bytes();
        for px in under {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    }
    shell::set_shell_scale_for_tests(None);
}
