//! Host tests for ANSI escape sequences in terminal output: SGR colors and
//! bold, the 256 colors and colors of their own (with semicolons and with
//! colons), sequences split across writes, the sequences that are only
//! taken out, the bounds on what is kept, the palette fitted to the theme,
//! the cell that keeps a pen in 8 bytes, and colors kept through wrapping
//! again.

use crate::ansi::{MIN_CONTRAST, Palette, Pen, Sgr, lightness, nearest, xterm};
use crate::lines::{Cell, Lines, MAX_CELLS, Pos, Role, Tone, Visit};

/// Feeds `bytes` and returns what passes as text.
fn feed(sgr: &mut Sgr, bytes: &[u8]) -> String {
    let text: Vec<u8> = bytes.iter().copied().filter(|b| !sgr.take(*b)).collect();
    String::from_utf8(text).unwrap()
}

fn pen(sgr: &Sgr) -> (Option<u8>, Option<u8>, bool) {
    (sgr.pen.fg(), sgr.pen.bg(), sgr.pen.bold())
}

/// The pen after `seq` from a plain one.
fn pen_of(seq: &str) -> (Option<u8>, Option<u8>, bool) {
    let mut sgr = Sgr::new();
    assert_eq!(feed(&mut sgr, seq.as_bytes()), "", "{seq:?}");
    pen(&sgr)
}

#[test]
fn sgr_is_taken_out_of_the_text_and_colors_what_follows() {
    let mut sgr = Sgr::new();
    // Colors are xterm's, from black: 31 (red) is color 1.
    assert_eq!(feed(&mut sgr, b"a \x1b[31mRED"), "a RED");
    assert_eq!(pen(&sgr), (Some(1), None, false));
    assert_eq!(feed(&mut sgr, b"\x1b[0m b"), " b");
    assert_eq!(sgr.pen, Pen::PLAIN);
    // The line the shell's `ansi` command printed before its sample.
    let mut sgr = Sgr::new();
    let demo = b"ANSI colors: \x1b[31mRED\x1b[0m \x1b[32mGREEN\x1b[0m \x1b[34mBLUE\x1b[0m\n";
    assert_eq!(feed(&mut sgr, demo), "ANSI colors: RED GREEN BLUE\n");
}

#[test]
fn a_sequence_split_across_writes_still_applies() {
    let mut sgr = Sgr::new();
    assert_eq!(feed(&mut sgr, b"x\x1b"), "x");
    assert_eq!(feed(&mut sgr, b"[3"), "");
    assert_eq!(feed(&mut sgr, b"1;1"), "");
    assert_eq!(feed(&mut sgr, b"mY"), "Y");
    assert_eq!(pen(&sgr), (Some(1), None, true));
}

#[test]
fn sgr_sets_and_resets_colors_and_bold() {
    let cases: [(&[u8], (Option<u8>, Option<u8>, bool)); 12] = [
        (b"\x1b[m", (None, None, false)),
        (b"\x1b[1m", (None, None, true)),
        (b"\x1b[1;34m", (Some(4), None, true)),
        (b"\x1b[1;34;22m", (Some(4), None, false)),
        (b"\x1b[37m", (Some(7), None, false)),
        (b"\x1b[90m", (Some(8), None, false)),
        (b"\x1b[97m", (Some(15), None, false)),
        (b"\x1b[31;39m", (None, None, false)),
        (b"\x1b[40m", (None, Some(0), false)),
        (b"\x1b[107m", (None, Some(15), false)),
        (b"\x1b[44;49m", (None, None, false)),
        (b"\x1b[1;31;42;0m", (None, None, false)),
    ];
    for (bytes, want) in cases {
        let mut sgr = Sgr::new();
        assert_eq!(feed(&mut sgr, bytes), "", "{bytes:?}");
        assert_eq!(pen(&sgr), want, "{bytes:?}");
    }
    // Attributes the terminal does not draw leave the pen as it is.
    let mut sgr = Sgr::new();
    feed(&mut sgr, b"\x1b[32m\x1b[3;4;7m");
    assert_eq!(pen(&sgr), (Some(2), None, false));
}

#[test]
fn extended_colors_do_not_spill_into_other_parameters() {
    // A color of its own: its three values are not read as SGR codes. It
    // is kept as the nearest of the 256: (31, 32, 33) is the gray 28.
    assert_eq!(pen_of("\x1b[38;2;31;32;33;1m"), (Some(234), None, true));
    assert_eq!(xterm(234), [28; 3]);
    assert_eq!(
        pen_of("\x1b[38;5;9m\x1b[48;5;4m"),
        (Some(9), Some(4), false)
    );
    assert_eq!(pen_of("\x1b[38;5;200;44m"), (Some(200), Some(4), false));
    assert_eq!(pen_of("\x1b[48;2;0;0;0;31m"), (Some(1), Some(16), false));
}

#[test]
fn any_of_the_256_is_picked_with_semicolons_or_colons() {
    for n in [0, 7, 8, 15, 16, 100, 196, 231, 232, 244, 255] {
        assert_eq!(pen_of(&format!("\x1b[38;5;{n}m")), (Some(n), None, false));
        assert_eq!(pen_of(&format!("\x1b[48;5;{n}m")), (None, Some(n), false));
        assert_eq!(pen_of(&format!("\x1b[38:5:{n}m")), (Some(n), None, false));
        assert_eq!(pen_of(&format!("\x1b[48:5:{n}m")), (None, Some(n), false));
    }
    // The sixteen of the 256 are the ANSI colors: 38;5;1 is 31, and bold
    // turns it bright the same way.
    assert_eq!(pen_of("\x1b[38;5;1m"), pen_of("\x1b[31m"));
    assert_eq!(pen_of("\x1b[48;5;12m"), pen_of("\x1b[104m"));
    // Both forms in one sequence, among other codes.
    assert_eq!(
        pen_of("\x1b[1;38:5:208;48;5;17m"),
        (Some(208), Some(17), true)
    );
    assert_eq!(
        pen_of("\x1b[48:5:17;38;5;208;1m"),
        (Some(208), Some(17), true)
    );
    // Later codes still apply, and 39 and 49 give the terminal's own back.
    assert_eq!(pen_of("\x1b[38;5;208;48;5;17;39m"), (None, Some(17), false));
    assert_eq!(
        pen_of("\x1b[38:5:208;48:5:17;49m"),
        (Some(208), None, false)
    );
}

#[test]
fn a_color_of_its_own_is_kept_as_the_nearest_of_the_cube_and_the_grays() {
    // Orange (255, 135, 0) is 208 of the cube, written each way: with
    // semicolons, with colons and an empty color space or one of its own
    // (ITU T.416), and with colons and no color space.
    for seq in [
        "\x1b[38;2;255;135;0m",
        "\x1b[38:2::255:135:0m",
        "\x1b[38:2:1:255:135:0m",
        "\x1b[38:2:255:135:0m",
    ] {
        assert_eq!(pen_of(seq), (Some(208), None, false), "{seq:?}");
    }
    for seq in [
        "\x1b[48;2;255;135;0m",
        "\x1b[48:2::255:135:0m",
        "\x1b[48:2:255:135:0m",
    ] {
        assert_eq!(pen_of(seq), (None, Some(208), false), "{seq:?}");
    }
    // Black and white are the cube's corners, a gray is a gray.
    assert_eq!(pen_of("\x1b[38;2;0;0;0m").0, Some(16));
    assert_eq!(pen_of("\x1b[38;2;255;255;255m").0, Some(231));
    assert_eq!(pen_of("\x1b[38;2;128;128;128m").0, Some(244));
    assert_eq!(pen_of("\x1b[38:2::8:8:8m").0, Some(232));
    assert_eq!(pen_of("\x1b[38:2::240:240:240m").0, Some(255));
    // The colors after it still apply.
    assert_eq!(
        pen_of("\x1b[38;2;255;135;0;48;2;0;95;135;1m"),
        (Some(208), Some(24), true)
    );
}

#[test]
fn the_256_are_the_sixteen_the_cube_and_the_grays() {
    assert_eq!(xterm(1), [0xCD, 0x31, 0x31]);
    assert_eq!(xterm(16), [0, 0, 0]);
    assert_eq!(xterm(21), [0, 0, 255]);
    assert_eq!(xterm(196), [255, 0, 0]);
    assert_eq!(xterm(208), [255, 135, 0]);
    assert_eq!(xterm(231), [255, 255, 255]);
    assert_eq!(xterm(232), [8, 8, 8]);
    assert_eq!(xterm(255), [238, 238, 238]);
    // Each color of the cube and the grays is its own nearest.
    for n in 16..=255 {
        assert_eq!(nearest(xterm(n)), n);
    }
    // And no color of the cube and the grays is nearer than the one picked.
    let distance = |a: [u8; 3], b: [u8; 3]| -> u32 {
        (0..3).map(|i| u32::from(a[i].abs_diff(b[i])).pow(2)).sum()
    };
    let values: Vec<u8> = (0..=255)
        .step_by(15)
        .chain([1, 47, 48, 114, 115, 254])
        .collect();
    for &r in &values {
        for &g in &values {
            for &b in &values {
                let rgb = [r, g, b];
                let picked = nearest(rgb);
                assert!(picked >= 16, "{rgb:?}");
                let best = (16..=255).map(|n| distance(xterm(n), rgb)).min().unwrap();
                assert_eq!(distance(xterm(picked), rgb), best, "{rgb:?} -> {picked}");
            }
        }
    }
}

#[test]
fn a_color_that_cannot_be_read_leaves_the_pen_as_it_is() {
    // Values past 255, missing values and unknown kinds change no color,
    // and the codes after them still apply.
    for seq in [
        "\x1b[38;5;256m",
        "\x1b[38;5;65535m",
        "\x1b[38;5m",
        "\x1b[38:5m",
        "\x1b[48;5;999m",
        "\x1b[38;2;10;20;256m",
        "\x1b[38;2;10;20m",
        "\x1b[38:2:10:20m",
        "\x1b[48:2::999:0:0m",
        "\x1b[38;3;1;2;3m",
        "\x1b[38m",
        "\x1b[48:9:1m",
    ] {
        let mut sgr = Sgr::new();
        feed(&mut sgr, b"\x1b[31;42m");
        assert_eq!(feed(&mut sgr, seq.as_bytes()), "", "{seq:?}");
        let (fg, bg, _) = pen(&sgr);
        assert_eq!((fg, bg), (Some(1), Some(2)), "{seq:?}");
    }
    assert_eq!(pen_of("\x1b[38;5;300;1m"), (None, None, true));
    assert_eq!(pen_of("\x1b[38;2;300;0;0;44m"), (None, Some(4), false));
    // A part after a colon is not a code of its own: 4:1 (an underline) is
    // not bold, and neither is 4:3;22.
    assert_eq!(pen_of("\x1b[4:1m"), (None, None, false));
    assert_eq!(pen_of("\x1b[1;4:3;22m"), (None, None, false));
    // The underline's color is not drawn, and its values are not codes:
    // 58;2;1;0;0 neither sets bold nor resets the pen.
    let mut sgr = Sgr::new();
    feed(&mut sgr, b"\x1b[32m\x1b[58;2;1;0;0m\x1b[58:5:1m");
    assert_eq!(pen(&sgr), (Some(2), None, false));
    // More parameters than are kept: the color cut short is not read.
    let mut long = String::from("\x1b[31");
    for _ in 0..14 {
        long.push_str(";22");
    }
    long.push_str(";38;5;208m");
    assert_eq!(pen_of(&long), (Some(1), None, false));
}

#[test]
fn other_escape_sequences_are_taken_out_without_changing_the_pen() {
    let mut sgr = Sgr::new();
    feed(&mut sgr, b"\x1b[33m");
    let text = feed(
        &mut sgr,
        b"\x1b[2J\x1b[HA\x1b[?25lB\x1b]0;title\x07C\x1b]2;t\x1b\\D\x1b(BE\x1b7F\x1b[1 qG",
    );
    assert_eq!(text, "ABCDEFG");
    assert_eq!(pen(&sgr), (Some(3), None, false));
    // A private SGR-looking sequence is not SGR.
    feed(&mut sgr, b"\x1b[>4;1m");
    assert_eq!(pen(&sgr), (Some(3), None, false));
}

#[test]
fn a_control_or_text_byte_ends_an_unfinished_sequence() {
    let mut sgr = Sgr::new();
    assert_eq!(feed(&mut sgr, b"\x1b[31\nX"), "\nX");
    assert_eq!(sgr.pen, Pen::PLAIN);
    assert_eq!(feed(&mut sgr, "\x1b[3日".as_bytes()), "日");
    assert_eq!(feed(&mut sgr, b"\x1b\rY"), "\rY");
}

#[test]
fn endless_parameters_and_commands_are_bounded() {
    let mut sgr = Sgr::new();
    let mut long = b"\x1b[".to_vec();
    for _ in 0..1000 {
        long.extend_from_slice(b"99999999;");
    }
    long.extend_from_slice(b"31mZ");
    assert_eq!(feed(&mut sgr, &long), "Z");
    // An operating system command that never ends gives the text back.
    let mut sgr = Sgr::new();
    let mut osc = b"\x1b]0;".to_vec();
    osc.extend(core::iter::repeat_n(b'x', 2000));
    let text = feed(&mut sgr, &osc);
    assert!(text.len() > 1000 && text.chars().all(|c| c == 'x'));
}

const DARK: ([u8; 3], [u8; 3]) = ([0x0C, 0x0C, 0x0F], [0xE3, 0xE6, 0xEA]);
const PAPER: ([u8; 3], [u8; 3]) = ([0xFB, 0xFA, 0xF7], [0x22, 0x24, 0x2B]);
/// Ground (`theme.card`) and ink (`theme.term_ink`) of each preset in
/// `ui/shell/theme.rs`, with the two above.
const THEMES: [(&str, ([u8; 3], [u8; 3])); 6] = [
    ("dark", DARK),
    ("paper", PAPER),
    ("midnight", ([0x15, 0x15, 0x1A], [0xE3, 0xE6, 0xEA])),
    ("graphite", ([0x1F, 0x22, 0x26], [0xE3, 0xE6, 0xEA])),
    ("paper preset", ([0xFF, 0xFF, 0xFF], [0x22, 0x24, 0x2B])),
    ("contrast", ([0x00, 0x00, 0x00], [0xFF, 0xFF, 0xFF])),
];

/// The pen of `fg` and `bg` (`None`: the terminal's own) and bold, written
/// as programs write it: the sixteen with their own codes, the rest picked
/// from the 256.
fn written(fg: Option<u8>, bg: Option<u8>, bold: bool) -> Pen {
    let code = |n: u8, base: u8| match n {
        0..=7 => format!("{}", base + n),
        8..=15 => format!("{}", base + 60 + n - 8),
        n => format!("{};5;{n}", base + 8),
    };
    let mut params = Vec::new();
    if bold {
        params.push("1".to_string());
    }
    params.extend(fg.map(|n| code(n, 30)));
    params.extend(bg.map(|n| code(n, 40)));
    let seq = format!("\x1b[{}m", params.join(";"));
    let mut sgr = Sgr::new();
    feed(&mut sgr, seq.as_bytes());
    assert_eq!(pen(&sgr), (fg, bg, bold), "{seq:?}");
    sgr.pen
}

fn reads(ink: [u8; 3], ground: [u8; 3]) -> bool {
    lightness(ink).abs_diff(lightness(ground)) >= MIN_CONTRAST
}

#[test]
fn every_color_of_the_256_reads_on_every_theme() {
    let theirs = |n: u8| n >= 16;
    for (name, (ground, ink)) in THEMES {
        let palette = Palette::new(ground, ink);
        let colors = (0..=255u8).map(Some);
        for fg in core::iter::once(None).chain(colors.clone()) {
            for bg in core::iter::once(None).chain(colors.clone()) {
                // Ink and ground both of the program's are drawn as asked.
                if fg.is_some_and(theirs) && bg.is_some_and(theirs) {
                    continue;
                }
                for bold in [false, true] {
                    let (f, b) = palette.colors(written_fast(fg, bg, bold));
                    assert!(
                        reads(f, b),
                        "{name}: {fg:?} on {bg:?} (bold {bold}) is {f:?} on {b:?}"
                    );
                }
            }
        }
    }
}

/// `written` without the sequence: the pen SGR leaves for `fg`, `bg` and
/// bold, picked from the 256 (the same pen: `written` checks the codes).
fn written_fast(fg: Option<u8>, bg: Option<u8>, bold: bool) -> Pen {
    let mut sgr = Sgr::new();
    let mut seq = String::from("\x1b[0");
    if bold {
        seq.push_str(";1");
    }
    if let Some(n) = fg {
        seq.push_str(&format!(";38;5;{n}"));
    }
    if let Some(n) = bg {
        seq.push_str(&format!(";48;5;{n}"));
    }
    seq.push('m');
    feed(&mut sgr, seq.as_bytes());
    sgr.pen
}

#[test]
fn a_cell_keeps_its_character_width_role_and_pen_in_8_bytes() {
    assert_eq!(core::mem::size_of::<Cell>(), 8);
    assert_eq!(core::mem::size_of::<Pen>(), 3);
    assert_eq!(MAX_CELLS * core::mem::size_of::<Cell>(), 1 << 20);
    let pens = [
        Pen::PLAIN,
        written(Some(0), None, false),
        written(None, Some(0), true),
        written(Some(255), Some(255), true),
        written(Some(208), Some(17), false),
        written(None, None, true),
    ];
    for pen in pens {
        for wide in [false, true] {
            let cell = Cell::written('日', wide, pen);
            assert_eq!(
                (cell.ch, cell.wide(), cell.width(), cell.role, cell.pen()),
                ('日', wide, 1 + usize::from(wide), Role::Ink, pen)
            );
            // Pens are equal as the colors they are, whatever the width.
            assert_eq!(Cell::written('x', wide, pen).pen(), pen);
        }
        assert_eq!(Pen::from_bytes(pen.to_bytes()), pen);
        // The flag bits a cell keeps for itself are not the pen's.
        let [flags, fg, bg] = pen.to_bytes();
        assert_eq!(Pen::from_bytes([flags | !Pen::FLAGS, fg, bg]), pen);
    }
    // A prompt cell keeps its tone beside its width and plain pen.
    let prompt = Cell::new('a', true, Role::Prompt(Tone::Attention));
    assert_eq!(prompt.pen(), Pen::PLAIN);
    assert!(prompt.wide());
    assert_eq!(prompt.role, Role::Prompt(Tone::Attention));
    // Selected, a cell keeps its width and pen.
    let pen = written(Some(208), Some(24), true);
    let mut lines = Lines::new();
    lines.cols = 10;
    lines.put(Cell::written('日', true, pen));
    lines.put(Cell::written('x', false, pen));
    let at = Pos { line: 0, index: 0 };
    let mut seen = Vec::new();
    lines.visit_marked(10, 0, 1, Some((at, at)), |v| {
        if let Visit::Cell(col, cell) = v {
            seen.push((col, cell.ch, cell.role, cell.wide(), cell.pen()));
        }
    });
    assert_eq!(
        seen,
        [
            (0, '日', Role::Selected, true, pen),
            (2, 'x', Role::Ink, false, pen)
        ]
    );
}

#[test]
fn colors_written_stay_with_their_text_when_it_wraps_again() {
    let mut sgr = Sgr::new();
    let mut lines = Lines::new();
    lines.cols = 10;
    for b in b"plain \x1b[32mgreen\x1b[0m \x1b[1;41mbold on red\x1b[0m \x1b[38;5;208;48:2::0:95:135mx\x1b[0m end\n" {
        if !sgr.take(*b) {
            match b {
                b'\n' => lines.newline(),
                b => lines.put(Cell::written(char::from(*b), false, sgr.pen)),
            }
        }
    }
    let pens = |cols: usize| {
        let mut seen = Vec::new();
        lines.visit(cols, 0, lines.shape(cols).rows, |v| {
            if let Visit::Cell(_, cell) = v {
                seen.push((cell.ch, cell.pen().fg(), cell.pen().bg(), cell.pen().bold()));
            }
        });
        seen
    };
    let narrow = pens(10);
    assert_eq!(narrow, pens(4));
    assert_eq!(narrow, pens(80));
    // The first p, g and b are in "plain", "green" and "bold"; x is in
    // orange of the 256 on a ground of its own (the cube's 24).
    let first = |ch: char| *narrow.iter().find(|c| c.0 == ch).unwrap();
    assert_eq!(first('p'), ('p', None, None, false));
    assert_eq!(first('g'), ('g', Some(2), None, false));
    assert_eq!(first('b'), ('b', None, Some(1), true));
    assert_eq!(first('x'), ('x', Some(208), Some(24), false));
    assert_eq!(*narrow.last().unwrap(), ('d', None, None, false));
}
