//! The open sheet over the windows of a desk (`palette::search`) and the
//! glass it stands on (`glass`).

use super::SIZES;
use super::render;
use super::shell::{
    self, Image, ShellActionV1, ShellConfigV1, ShellDockFaceV1, ShellDockKeyV1, ShellEntrySignV1,
    ShellHitV1, ShellLayoutV1, ShellPaletteKeyV1, ShellSnapshotV1, ShellThemePresetV1, ShellViewV1,
    ShellWindowV1,
};
use super::shell_app_dock_tests::sign;
use super::shell_home_tests::{desk, offers, on_desk};
use std::sync::Arc;

/// A desk whose search is open with `typed` in it.
pub(super) fn open(cfg: &ShellConfigV1, typed: &str) -> ShellSnapshotV1 {
    let mut snap = on_desk(ShellViewV1::Home);
    let windows = [
        ShellWindowV1 {
            id: 90,
            title: "メモ",
            visible: true,
            ..ShellWindowV1::EMPTY
        },
        ShellWindowV1 {
            id: 91,
            title: "Assemblium",
            focused: true,
            visible: true,
            ..ShellWindowV1::EMPTY
        },
    ];
    let mut ui = shell::shell_palette_toggled(*cfg, snap.ui).ui;
    ui.palette = ui.palette.map(|open| {
        open.with_windows(cfg, &ui, &windows)
            .with_programs(cfg, &ui, offers())
    });
    for ch in typed.chars() {
        ui = shell::shell_palette_key(*cfg, ui, ShellPaletteKeyV1::Char(ch)).ui;
    }
    snap.ui = ui;
    snap
}

/// The sheet at its full height, and where it goes.
pub(super) fn sheet(
    layout: &ShellLayoutV1,
    cfg: &ShellConfigV1,
    snap: &ShellSnapshotV1,
) -> (Image, (i32, i32)) {
    let high = shell::shell_search_rect(layout, snap).expect("a desk").h;
    at_height(layout, cfg, snap, high)
}

fn at_height(
    layout: &ShellLayoutV1,
    cfg: &ShellConfigV1,
    snap: &ShellSnapshotV1,
    high: i32,
) -> (Image, (i32, i32)) {
    let palette = snap.ui.palette.expect("open");
    let faces = shell::shell_search_signs(cfg, &palette).map(|found| match found? {
        ShellEntrySignV1::Dock(ShellDockKeyV1::Program(name)) => Some(sign(name.as_str())),
        ShellEntrySignV1::Dock(ShellDockKeyV1::Files) => Some(sign("files")),
        ShellEntrySignV1::Dock(ShellDockKeyV1::Shelf) => Some(sign("shelf")),
        ShellEntrySignV1::Dock(ShellDockKeyV1::Terminal) => Some(sign("terminal")),
        ShellEntrySignV1::Dock(ShellDockKeyV1::Settings) => Some(sign("settings")),
        ShellEntrySignV1::Dock(ShellDockKeyV1::Notes) => Some(sign("note")),
        ShellEntrySignV1::Window(90) => Some(sign("memo")),
        _ => None::<Arc<ShellDockFaceV1>>,
    });
    let (mut glass, mut out) = (None, Image::default());
    let at = shell::shell_search_image(layout, snap, &faces, high, &mut glass, &mut out)
        .expect("a sheet");
    (out, at)
}

#[test]
fn what_can_be_opened_is_called_by_its_name_on_a_desk() {
    let cfg = ShellConfigV1::DEFAULT;
    let snap = open(&cfg, "");
    let titles: Vec<String> = snap
        .ui
        .palette
        .unwrap()
        .rows
        .iter()
        .flatten()
        .map(|row| row.title().to_string())
        .collect();
    assert!(titles.iter().any(|t| t == "電卓"), "{titles:?}");
    // The programs, the windows and the places come first, by their names.
    assert!(titles[..6].iter().all(|t| !t.contains(':')), "{titles:?}");
    // Those of the store before the places, and the image's own after them.
    let all: Vec<ShellActionV1> = shell::shell_palette_entries(&cfg, &snap.ui)
        .iter()
        .map(|(action, _)| *action)
        .collect();
    let at = |wanted: ShellActionV1| all.iter().position(|action| *action == wanted).unwrap();
    let shelf = at(ShellActionV1::Shelf);
    for (slot, offer) in offers().iter().enumerate() {
        let of_store = offer.command.as_str().starts_with("pkg run ");
        let own = match offer.command.as_str() {
            shell::ShellFileSearchV1::PROGRAM => at(ShellActionV1::Files),
            _ => at(ShellActionV1::Program(slot as u8)),
        };
        assert_eq!(own < shelf, of_store, "{}", offer.title.as_str());
    }
    assert!(shelf < at(ShellActionV1::View(ShellViewV1::Settings)));
    // The words before the name still find it, and so does its package.
    for typed in ["電卓", "開く 電卓", "open", "sums"] {
        let found = open(&cfg, typed).ui.palette.unwrap();
        let first = found.rows[0].expect(typed);
        assert!(
            matches!(first.action, ShellActionV1::Program(_)),
            "{typed}: {}",
            first.title()
        );
    }
    // What only the bench has is not offered there.
    for typed in ["右に分ける", "左の列", "パネルを隠す", "タイル"] {
        let found = open(&cfg, typed).ui.palette.unwrap();
        assert!(
            found
                .rows
                .iter()
                .flatten()
                .all(|row| row.action == ShellActionV1::FindFiles),
            "{typed}"
        );
    }
}

/// The window of the files is one entry, by whatever name it is looked for:
/// the store's program for them is not listed beside it.
#[test]
fn the_window_of_the_files_is_found_by_its_names_and_stands_there_once() {
    let cfg = ShellConfigV1::DEFAULT;
    let all = shell::shell_palette_entries(&cfg, &open(&cfg, "").ui);
    assert_eq!(all[0], (ShellActionV1::Files, "ファイル".to_string()));
    assert_eq!(
        all.iter().filter(|(_, title)| title == "ファイル").count(),
        1
    );
    let program = offers()
        .iter()
        .position(|offer| offer.command.as_str() == shell::ShellFileSearchV1::PROGRAM)
        .unwrap();
    let program = ShellActionV1::Program(program as u8);
    assert!(all.iter().all(|(action, _)| *action != program));
    for typed in [
        "ファイル",
        "フォルダー",
        "フォルダ",
        "files",
        "Finder",
        "explorer",
    ] {
        let ui = open(&cfg, typed).ui;
        let palette = ui.palette.unwrap();
        assert_eq!(palette.chosen(), Some(ShellActionV1::Files), "{typed}");
        assert_eq!(
            shell::shell_search_signs(&cfg, &palette)[0],
            Some(ShellEntrySignV1::Dock(ShellDockKeyV1::Files))
        );
        let opened = shell::shell_palette_key(cfg, ui, ShellPaletteKeyV1::Enter);
        assert_eq!(opened.io, Some(shell::ShellIoV1::Files));
        assert_eq!((opened.run, opened.focus), (None, None));
        assert_eq!(
            (opened.ui.palette, opened.ui.view),
            (None, ShellViewV1::Home)
        );
    }
}

#[test]
fn files_search_keeps_the_desk_and_passes_one_literal_argument() {
    let cfg = ShellConfigV1::DEFAULT;
    let full = "あ".repeat(32);
    for typed in [
        "旅の  記録 '2026' #1",
        r#"a"; b | c & $d \e > f"#,
        "--json --confirm --window",
        full.as_str(),
    ] {
        let mut ui = open(&cfg, typed).ui;
        assert_eq!(ui.palette.unwrap().chosen(), Some(ShellActionV1::FindFiles));
        let enter = shell::shell_palette_key(cfg, ui, ShellPaletteKeyV1::Enter);
        let hit = ShellHitV1::PaletteRow(0);
        ui.pressed = hit;
        let click = shell::shell_release(cfg, ui, hit);
        for outcome in [enter, click] {
            let Some(shell::ShellIoV1::FindFiles(search)) = outcome.io else {
                panic!("expected a Files search for {typed}");
            };
            assert_eq!(search.args(), ["--find", typed]);
            assert_eq!(outcome.ui.view, ShellViewV1::Home);
            assert_eq!(outcome.ui.palette, None);
            assert_eq!((outcome.run, outcome.focus), (None, None));
            assert!(!outcome.open);
        }
    }
}

#[test]
fn each_entry_has_the_sign_of_what_it_opens() {
    let cfg = ShellConfigV1::DEFAULT;
    let palette = open(&cfg, "").ui.palette.unwrap();
    let signs = shell::shell_search_signs(&cfg, &palette);
    let mut programs = 0;
    for (row, sign) in palette.rows.iter().zip(signs) {
        match row.unwrap().action {
            ShellActionV1::Program(slot) => {
                programs += 1;
                let line = offers()[usize::from(slot)].command;
                let Some(ShellEntrySignV1::Dock(key)) = sign else {
                    panic!("{sign:?}");
                };
                assert_eq!(line.as_str(), format!("pkg run {}", key.word().unwrap()));
            }
            ShellActionV1::Window(id) => assert_eq!(sign, Some(ShellEntrySignV1::Window(id))),
            _ => {}
        }
    }
    assert!(programs >= 3);
}

#[test]
fn the_sheet_is_as_high_as_what_it_lists_and_answers_where_it_shows() {
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in SIZES {
        let whole = open(&cfg, "");
        let layout = desk(w, h, &cfg, ShellViewV1::Home, whole.wall_clock_s);
        let few = open(&cfg, "電卓");
        let (all, one) = (
            shell::shell_search_rect(&layout, &whole).unwrap(),
            shell::shell_search_rect(&layout, &few).unwrap(),
        );
        assert!(one.h < all.h && (one.x, one.y, one.w) == (all.x, all.y, all.w));
        assert!(all.x >= 0 && all.y > 0 && all.right() <= w as i32 && all.bottom() <= h as i32);
        let x = one.x + one.w / 2;
        let hits = |snap: &ShellSnapshotV1, y: i32| shell::shell_hit(&layout, snap, x, y);
        assert_eq!(hits(&few, one.y - 2), ShellHitV1::Scrim);
        assert_eq!(hits(&few, one.bottom() + 2), ShellHitV1::Scrim);
        assert_ne!(hits(&whole, one.bottom() + 2), ShellHitV1::Scrim);
        let rows: Vec<ShellHitV1> = (one.y..one.bottom()).map(|y| hits(&few, y)).collect();
        assert!(rows.contains(&ShellHitV1::PaletteRow(0)));
        assert!(!rows.contains(&ShellHitV1::Scrim));
        // Nothing of it is drawn on the shell's own surface; only the tool
        // that opens it is lit in the bar.
        let mut closed = few;
        closed.ui.palette = None;
        let under = w * shell::SHELL_TOP_BAR_H as usize;
        let (with, without) = (render(&layout, &few), render(&layout, &closed));
        assert!(with[under..] == without[under..], "{w}x{h}");
        assert!(with[..under] != without[..under], "{w}x{h}");
    }
}

#[test]
fn the_sheet_keeps_its_corners_and_its_ground_at_every_height() {
    for preset in ShellThemePresetV1::ALL {
        let cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
        let snap = open(&cfg, "");
        let layout = desk(1280, 720, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        let full = shell::shell_search_rect(&layout, &snap).unwrap();
        for high in [full.h, full.h - 97, 170] {
            let (image, at) = at_height(&layout, &cfg, &snap, high);
            let px = |x: i32, y: i32| image.px[((y - at.1) * image.w as i32 + x - at.0) as usize];
            let (l, t, r, b) = (full.x, full.y, full.right() - 1, full.y + high - 1);
            // Whole inside, and round at its corners.
            for (x, y) in [
                (l + 40, t + 3),
                (r - 40, b - 3),
                (l + 3, t + 60),
                (r - 3, t + high / 2),
            ] {
                assert_eq!(px(x, y) >> 24, 255, "{preset:?} {high}: {x},{y}");
            }
            for (x, y) in [(l, t), (r, t), (l, b), (r, b)] {
                assert!(px(x, y) >> 24 < 200, "{preset:?} {high}: {x},{y}");
            }
            // A premultiplied pixel is never brighter than it is there.
            assert!(image.px.iter().all(|px| {
                let a = px >> 24;
                (px >> 16 & 255) <= a && (px >> 8 & 255) <= a && (px & 255) <= a
            }));
            // Its shadow ends inside the image.
            let (w, h) = (image.w, image.h);
            assert!((0..w).all(|x| image.px[x] >> 24 < 3 && image.px[(h - 1) * w + x] >> 24 < 3));
        }
    }
}

#[test]
fn what_is_shown_in_part_is_the_same_only_fainter() {
    assert_eq!(shell::thinner(0xFF80_4020, 256), 0xFF80_4020);
    assert_eq!(shell::thinner(0xFF80_4020, 0), 0);
    let half = shell::thinner(0xFF80_4020, 128);
    assert_eq!(half, 0x7F40_2010);
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn search_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = 540;
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    let looks = [
        ("search_all", ShellThemePresetV1::Midnight, "", 0),
        ("search_typed", ShellThemePresetV1::Midnight, "メモ", 0),
        ("search_down", ShellThemePresetV1::Midnight, "", 2),
        ("search_paper", ShellThemePresetV1::Paper, "", 1),
        ("search_contrast", ShellThemePresetV1::Contrast, "te", 1),
        ("search_graphite", ShellThemePresetV1::Graphite, "窓", 0),
    ];
    let write = |name: &str, cfg: ShellConfigV1, snap: ShellSnapshotV1| {
        let layout = desk(2560, 1440, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        let mut under = render(&layout, &snap);
        let (image, (x0, y0)) = sheet(&layout, &cfg, &snap);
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
    };
    for (name, preset, typed, down) in looks {
        let cfg = cfg.with_theme_kept(preset);
        let mut snap = open(&cfg, typed);
        for _ in 0..down {
            snap.ui = shell::shell_palette_key(cfg, snap.ui, ShellPaletteKeyV1::Down).ui;
        }
        write(name, cfg, snap);
    }
    // The list of keys is a sheet of the same kind.
    for preset in ShellThemePresetV1::ALL {
        let cfg = cfg.with_theme_kept(preset);
        let mut snap = on_desk(ShellViewV1::Home);
        snap.ui = shell::shell_keys_toggled(cfg, snap.ui).ui;
        write(&format!("keys_{}", preset.name()), cfg, snap);
    }
    shell::set_shell_scale_for_tests(None);
}
