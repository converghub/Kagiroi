//! The `ansi` command's sample and the check that the terminal kept it
//! (`ui/terminal/sample.rs`).

use crate::ansi::{Pen, Sgr};
use crate::lines::{Cell, Lines, Role};
use crate::sample::{SAMPLE, SampleCheck, check_sample, sample_lines};

/// The pen `SGR m` leaves after plain text.
fn pen_of(sgr: &[u8]) -> Pen {
    let mut parser = Sgr::new();
    for &byte in sgr {
        assert!(parser.take(byte));
    }
    parser.pen
}

fn text(line: &[(char, Pen)]) -> String {
    line.iter().map(|(ch, _)| *ch).collect()
}

/// The pen of the `nth` occurrence of `word` in `line` after `marker`,
/// checked to cover the whole word.
fn pen_after(line: &[(char, Pen)], marker: &str, word: &str, nth: usize) -> Pen {
    let s = text(line);
    let from = s.find(marker).expect(marker) + marker.len();
    let at = from + s[from..].match_indices(word).nth(nth).expect(word).0;
    let pen = line[at].1;
    assert!(
        line[at..at + word.len()].iter().all(|(_, p)| *p == pen),
        "{word}"
    );
    pen
}

fn word_pen(line: &[(char, Pen)], word: &str, nth: usize) -> Pen {
    pen_after(line, "", word, nth)
}

/// Lines as the terminal keeps output: each character in its pen.
fn kept_as_output(lines: &[Vec<(char, Pen)>]) -> Vec<Vec<Cell>> {
    lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|(ch, pen)| Cell::written(*ch, false, *pen))
                .collect()
        })
        .collect()
}

#[test]
fn the_check_finds_the_newest_sample_and_compares_every_cell() {
    let sample = sample_lines();
    let cells: usize = sample.iter().map(Vec::len).sum();
    let mut kept = kept_as_output(&[vec![('$', Pen::PLAIN)]]);
    kept.extend(kept_as_output(&sample));
    kept.extend(kept_as_output(&[vec![('>', Pen::PLAIN)]]));
    let view: Vec<&[Cell]> = kept.iter().map(Vec::as_slice).collect();
    assert_eq!(check_sample(&view), SampleCheck::Kept(cells));

    // A cell in the wrong color is named, at its place in the sample.
    let mut wrong = kept.clone();
    wrong[2][8] = Cell::written(wrong[2][8].ch, false, Pen::PLAIN);
    let view: Vec<&[Cell]> = wrong.iter().map(Vec::as_slice).collect();
    assert_eq!(
        check_sample(&view),
        SampleCheck::Differs {
            line: 1,
            col: 8,
            want: sample[1][8],
            got: Some(('b', Pen::PLAIN)),
        }
    );

    // A cell on the wrong ground of the cube is named too.
    let mut wrong = kept.clone();
    wrong[8][9] = Cell::written(' ', false, pen_of(b"\x1b[48;5;18m"));
    let view: Vec<&[Cell]> = wrong.iter().map(Vec::as_slice).collect();
    assert!(matches!(
        check_sample(&view),
        SampleCheck::Differs {
            line: 7,
            col: 9,
            ..
        }
    ));

    // A line cut short, or text left where a sequence was taken out.
    let last = sample.len();
    let mut short = kept.clone();
    short[last].truncate(8);
    let view: Vec<&[Cell]> = short.iter().map(Vec::as_slice).collect();
    assert_eq!(
        check_sample(&view),
        SampleCheck::Differs {
            line: last - 1,
            col: 8,
            want: sample[last - 1][8],
            got: None,
        }
    );
    let mut extra = kept.clone();
    extra[last].push(Cell::new('K', false, Role::Ink));
    let view: Vec<&[Cell]> = extra.iter().map(Vec::as_slice).collect();
    assert_eq!(
        check_sample(&view),
        SampleCheck::Differs {
            line: last - 1,
            col: 10,
            want: ('\n', Pen::PLAIN),
            got: Some(('K', Pen::PLAIN)),
        }
    );

    // Without the sample's first line there is nothing to compare.
    let view: Vec<&[Cell]> = kept[2..].iter().map(Vec::as_slice).collect();
    assert_eq!(check_sample(&view), SampleCheck::NotFound);
}

#[test]
fn the_sample_written_as_output_is_kept_as_it_asks() {
    // The terminal's path: each byte through SGR, text into the lines.
    let mut sgr = Sgr::new();
    let mut lines = Lines::new();
    lines.cols = 92;
    for byte in SAMPLE.bytes() {
        if sgr.take(byte) {
            continue;
        }
        if byte == b'\n' {
            lines.newline();
        } else {
            lines.put(Cell::written(char::from(byte), false, sgr.pen));
        }
    }
    let kept: Vec<&[Cell]> = lines.kept().collect();
    let cells: usize = sample_lines().iter().map(Vec::len).sum();
    assert_eq!(check_sample(&kept), SampleCheck::Kept(cells));
}

#[test]
fn underline_reverse_through_and_faint_are_kept_in_the_cell_and_drawn() {
    let pen = pen_of(b"\x1b[1;4;7;9;2m");
    assert!(pen.bold() && pen.underline() && pen.reverse() && pen.strike() && pen.dim());
    // Each is put back by its own code, and `22` by bold's.
    let off = |seq: &[u8]| {
        let mut parser = Sgr::new();
        for &byte in b"\x1b[1;4;7;9;2m".iter().chain(seq) {
            assert!(parser.take(byte));
        }
        parser.pen
    };
    assert!(!off(b"\x1b[24m").underline());
    assert!(!off(b"\x1b[4:0m").underline());
    assert!(off(b"\x1b[4:3m").underline());
    assert!(!off(b"\x1b[27m").reverse());
    assert!(!off(b"\x1b[29m").strike());
    let normal = off(b"\x1b[22m");
    assert!(!normal.dim() && !normal.bold() && normal.underline());
    assert_eq!(off(b"\x1b[0m"), Pen::PLAIN);
    // Italic is read and leaves the pen as it was.
    assert_eq!(pen_of(b"\x1b[3m"), Pen::PLAIN);
    // A cell of 8 bytes keeps them.
    let cell = Cell::written('x', false, pen);
    assert_eq!(cell.pen(), pen);
    assert_eq!(core::mem::size_of::<Cell>(), 8);
    // Reverse swaps ink and ground; faint is halfway to the ground.
    let palette = crate::ansi::Palette::new([0, 0, 0], [200, 200, 200]);
    let (ink, ground) = palette.colors(Pen::PLAIN);
    assert_eq!(palette.colors(pen_of(b"\x1b[7m")), (ground, ink));
    assert_eq!(palette.colors(pen_of(b"\x1b[2m")).0, [100, 100, 100]);
    // The sample has a line of them.
    let lines = sample_lines();
    let marks = lines
        .iter()
        .find(|line| text(line).starts_with("marks"))
        .expect("the marks line");
    assert!(word_pen(marks, "under", 0).underline());
    assert!(word_pen(marks, "reverse", 0).reverse());
    assert!(word_pen(marks, "through", 0).strike());
    assert!(word_pen(marks, "faint", 0).dim());
    // Drawn as one pixel of the ink under and through the cell.
    let layout = include_str!("../../src/ui/terminal/layout.rs");
    assert!(layout.contains("(fb::GLYPH_H - 2, fb::GLYPH_H / 2)"));
    assert!(layout.contains("draw_cell_lines(buf, stride, col, row, cell, fg);"));
}
