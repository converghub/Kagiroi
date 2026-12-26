//! Host tests of what the shell says about the keys: the sheet that `?`
//! opens, when a `?` asks for it, the Keys panel that reads the same table,
//! and the keys a right press's menu names. Included by
//! `shell_workbench_tests.rs`, whose helpers they use. They run the
//! production functions on plain values; they are not a guest scanout or
//! input witness.

use super::shell::{
    self, ShellActionV1, ShellConfigV1, ShellHitV1, ShellKeysAskV1, ShellLayoutV1, ShellMacV1,
    ShellPaletteKeyV1 as Key, ShellSheetV1, ShellUiV1, ShellViewV1,
};
use super::{
    CELL, MEASURING, hit_ui, layout_with, palette_entries, palette_open, render, sample_snapshot,
    ui,
};

/// The pointer state with the list of keys open over the work area.
fn keys_open(cfg: ShellConfigV1) -> ShellUiV1 {
    let rest = ui(ShellHitV1::None, ShellHitV1::None, false);
    let opened = shell::shell_keys_toggled(cfg, rest);
    assert_eq!(opened.cfg, cfg);
    let state = opened.ui;
    assert_eq!(
        state.palette.map(|open| open.sheet()),
        Some(ShellSheetV1::Keys)
    );
    state
}

/// The desktop with the open sheet over it.
fn drawn(l: &ShellLayoutV1, state: ShellUiV1) -> Vec<u32> {
    let mut snap = sample_snapshot();
    snap.ui = state;
    let mut buf = render(l, &snap);
    shell::render_shell_palette(&mut buf, l, &snap);
    buf
}

// ---- the sheet ----------------------------------------------------------------

#[test]
fn the_key_sheet_moves_only_where_its_lines_do_not_fit() {
    let cfg = ShellConfigV1::DEFAULT;
    let mac = ShellMacV1::OFF;
    let pressed = |l: &ShellLayoutV1, times: usize, key: Key| -> ShellUiV1 {
        let mut state = keys_open(cfg);
        for _ in 0..times {
            let outcome = shell::shell_palette_key(cfg, state, key);
            assert_eq!(outcome.cfg, cfg);
            assert_eq!((outcome.run, outcome.io), (None, None));
            state = outcome.ui;
            state.palette = state.palette.map(|open| open.held(l, &mac));
        }
        state
    };
    let small = shell::shell_viewport_layout(640, 400, &cfg, true, CELL.0, CELL.1).unwrap();
    let start = drawn(&small, keys_open(cfg));
    let one = pressed(&small, 1, Key::Down);
    assert_eq!(one.palette.unwrap().selected, 1);
    assert!(drawn(&small, one) != start, "a line further down");
    // It stops where its last line is in view, and comes back from there
    // at once.
    let bottom = pressed(&small, 40, Key::Down);
    let last = bottom.palette.unwrap().selected;
    assert!(last > 1);
    assert_eq!(pressed(&small, 41, Key::Down), bottom);
    let mut back = bottom;
    back = shell::shell_palette_key(cfg, back, Key::Up).ui;
    assert_eq!(back.palette.unwrap().selected, last - 1);
    assert_eq!(pressed(&small, 3, Key::Up), keys_open(cfg));
    // Where everything is in view nothing moves.
    let wide = layout_with(1920, 1080, &cfg, true).unwrap();
    let still = pressed(&wide, 5, Key::Down);
    assert_eq!(still.palette.unwrap().selected, 0);
    assert!(drawn(&wide, still) == drawn(&wide, keys_open(cfg)));
    // Two columns that do not fit move through together.
    let two = layout_with(1280, 720, &cfg, true).unwrap();
    let moved = pressed(&two, 40, Key::Down);
    let last = moved.palette.unwrap().selected as usize;
    assert!(last > 0, "1280x720 moves its two columns");
    assert!(drawn(&two, moved) != drawn(&two, keys_open(cfg)));
    assert_eq!(pressed(&two, 41, Key::Down), moved);
}

#[test]
fn esc_enter_and_the_question_mark_close_the_key_sheet_and_nothing_is_typed_into_it() {
    let cfg = ShellConfigV1::DEFAULT;
    for key in [Key::Esc, Key::Enter, Key::Char('?')] {
        let closed = shell::shell_palette_key(cfg, keys_open(cfg), key);
        assert_eq!(closed.ui.palette, None, "{key:?}");
        assert_eq!(closed.cfg, cfg);
        assert_eq!((closed.run, closed.io, closed.focus), (None, None, None));
    }
    for key in [Key::Char('a'), Key::Char('>'), Key::Backspace] {
        let kept = shell::shell_palette_key(cfg, keys_open(cfg), key);
        assert_eq!(kept.ui, keys_open(cfg), "{key:?} is swallowed");
        assert_eq!(kept.cfg, cfg);
    }
    // The toggle closes it again, and opens it over any other sheet.
    let open = keys_open(cfg);
    assert_eq!(shell::shell_keys_toggled(cfg, open).ui.palette, None);
    let commands = palette_open(cfg, false);
    let swapped = shell::shell_keys_toggled(cfg, commands).ui;
    assert_eq!(
        swapped.palette.map(|open| open.sheet()),
        Some(ShellSheetV1::Keys)
    );
    // A press beside it closes it like any sheet.
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let mut pressing = open;
    pressing.pressed = ShellHitV1::Scrim;
    assert_eq!(
        shell::shell_release(cfg, pressing, ShellHitV1::Scrim)
            .ui
            .palette,
        None
    );
    assert_eq!(
        hit_ui(&l, &open, l.main.x + 2, l.main.bottom() - 2),
        ShellHitV1::Scrim
    );
}

#[test]
fn the_palette_lists_the_keys_and_opens_them_on_their_sheet() {
    for (cfg, edit) in [(ShellConfigV1::DEFAULT, false), (MEASURING, true)] {
        let entries = palette_entries(&cfg, edit);
        let found: Vec<_> = entries
            .iter()
            .filter(|(action, _)| *action == ShellActionV1::Keys)
            .map(|(_, title)| title.as_str())
            .collect();
        assert_eq!(found, ["キーの一覧"]);
        let outcome = shell::shell_act(cfg, palette_open(cfg, edit), ShellActionV1::Keys);
        assert_eq!(
            outcome.ui.palette.map(|open| open.sheet()),
            Some(ShellSheetV1::Keys)
        );
        assert_eq!(outcome.cfg, cfg);
    }
    // Typed into the palette, the words find it.
    let cfg = ShellConfigV1::DEFAULT;
    let mut state = palette_open(cfg, false);
    for ch in "キー".chars() {
        state = shell::shell_palette_key(cfg, state, Key::Char(ch)).ui;
    }
    assert_eq!(state.palette.unwrap().chosen(), Some(ShellActionV1::Keys));
}

// ---- asking for it ------------------------------------------------------------

#[test]
fn a_question_mark_asks_for_the_keys_only_at_an_empty_idle_prompt() {
    let idle = ShellKeysAskV1 {
        line_empty: true,
        composing: false,
        program_reads: false,
        overlay: false,
        view: ShellViewV1::Terminal,
    };
    assert!(shell::shell_keys_asked('?', idle));
    // Any other character is typed.
    for ch in ['/', 'h', '？', ' '] {
        assert!(!shell::shell_keys_asked(ch, idle), "{ch:?}");
    }
    // And so is a `?` in any other state.
    for (why, ask) in [
        (
            "something typed",
            ShellKeysAskV1 {
                line_empty: false,
                ..idle
            },
        ),
        (
            "Japanese input",
            ShellKeysAskV1 {
                composing: true,
                ..idle
            },
        ),
        (
            "a program reads",
            ShellKeysAskV1 {
                program_reads: true,
                ..idle
            },
        ),
        (
            "pager or search",
            ShellKeysAskV1 {
                overlay: true,
                ..idle
            },
        ),
    ] {
        assert!(!shell::shell_keys_asked('?', ask), "{why}");
    }
    for view in [
        ShellViewV1::Windows,
        ShellViewV1::System,
        ShellViewV1::Tile,
        ShellViewV1::Processes,
        ShellViewV1::Updates,
    ] {
        assert!(
            !shell::shell_keys_asked('?', ShellKeysAskV1 { view, ..idle }),
            "{view:?}"
        );
    }
}

// ---- the panel ----------------------------------------------------------------

// ---- the menu -----------------------------------------------------------------

// ---- the table and the keys' handling ----------------------------------------
