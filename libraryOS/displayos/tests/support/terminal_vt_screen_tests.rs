//! The screen of a program that draws: bytes written in a fixed order and
//! the cells expected after them.

use crate::ansi::{Faces, Pen};
use crate::lines::{Lines, Visit};
use crate::screen::{MAX_COLS, MAX_ROWS, REPLY_MAX, Screen, TITLE_MAX, commit_row};
use crate::vt::Parser;

fn width(ch: char) -> usize {
    crate::unicode::char_display_width(ch, false)
}

struct Term {
    screen: Screen,
    parser: Parser,
}

impl Term {
    fn new(cols: usize, rows: usize) -> Self {
        Self::below(cols, rows, 0)
    }

    /// A screen whose first `foreign` rows are not the program's.
    fn below(cols: usize, rows: usize, foreign: usize) -> Self {
        Self {
            screen: Screen::new(cols, rows, foreign, width).unwrap(),
            parser: Parser::new(),
        }
    }

    fn write(&mut self, bytes: impl AsRef<[u8]>) -> &mut Self {
        self.parser.advance(&mut self.screen, bytes.as_ref());
        self
    }

    fn text(&self) -> Vec<String> {
        self.screen.text()
    }

    fn cursor(&self) -> (usize, usize) {
        self.screen.cursor()
    }

    fn cell(&self, row: usize, col: usize) -> crate::screen::GridCell {
        self.screen.row(row).cells()[col]
    }

    fn replies(&mut self) -> String {
        String::from_utf8(self.screen.take_replies()).unwrap()
    }
}

fn rows(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| row.to_string()).collect()
}

#[test]
fn text_wraps_at_the_right_edge_on_the_next_character() {
    let mut t = Term::new(5, 3);
    t.write("abcde");
    // The cursor stays on the last column until something follows.
    assert_eq!(t.cursor(), (0, 4));
    assert!(!t.screen.row(0).wrapped);
    t.write("f");
    assert_eq!(t.text(), rows(&["abcde", "f", ""]));
    assert!(t.screen.row(0).wrapped);
    assert_eq!(t.cursor(), (1, 1));
    // A carriage return at the edge does not wrap.
    let mut t = Term::new(5, 3);
    t.write("abcde\r\nx");
    assert_eq!(t.text(), rows(&["abcde", "x", ""]));
    assert!(!t.screen.row(0).wrapped);
}

#[test]
fn without_autowrap_the_last_column_is_written_over() {
    let mut t = Term::new(5, 2);
    t.write("\x1b[?7labcdefg");
    assert_eq!(t.text(), rows(&["abcdg", ""]));
    t.write("\x1b[?7h\rxy");
    assert_eq!(t.text(), rows(&["xycdg", ""]));
}

#[test]
fn a_wide_character_takes_two_cells_and_wraps_whole() {
    let mut t = Term::new(5, 3);
    t.write("ab日本");
    assert_eq!(t.text(), rows(&["ab日", "本", ""]));
    assert!(t.cell(0, 2).wide());
    assert!(t.cell(0, 3).spacer());
    // The last column was left blank and the row goes on in the next.
    assert_eq!(t.cell(0, 4).ch, ' ');
    assert!(t.screen.row(0).wrapped);
    assert_eq!(t.cursor(), (1, 2));
}

#[test]
fn writing_over_half_of_a_wide_character_erases_the_other_half() {
    let mut t = Term::new(6, 1);
    t.write("日本語");
    t.write("\x1b[2Gx");
    // The left half of 日 is erased; 本 stays.
    assert_eq!(t.text(), rows(&[" x本語"]));
    t.write("\x1b[3Gy");
    // y covers the left half of 本: its right half goes too.
    assert_eq!(t.text(), rows(&[" xy 語"]));
    assert!(!t.cell(0, 4).spacer());
}

#[test]
fn combining_characters_join_the_character_before_them() {
    let mut t = Term::new(6, 2);
    t.write("e\u{301}x");
    assert_eq!(t.text(), rows(&["e\u{301}x", ""]));
    assert_eq!(t.cursor(), (0, 2));
    // On a wide character, at the edge: still the character before.
    let mut t = Term::new(4, 2);
    t.write("ab日\u{308}");
    assert_eq!(t.text()[0], "ab日\u{308}");
    // At the start of a row there is nothing to join: it is left out.
    let mut t = Term::new(4, 2);
    t.write("\u{301}a");
    assert_eq!(t.text()[0], "a");
}

#[test]
fn the_cursor_moves_and_stays_on_the_screen() {
    let mut t = Term::new(10, 5);
    t.write("\x1b[3;4HX");
    assert_eq!(t.cursor(), (2, 4));
    t.write("\x1b[2AY\x1b[10CZ\x1b[3DW\x1b[5BV");
    assert_eq!(t.text(), rows(&["    Y W  Z", "", "   X", "", "       V"]));
    // Far past the edges: stopped at them.
    t.write("\x1b[65535;65535H*");
    assert_eq!(t.cursor(), (4, 9));
    assert_eq!(t.cell(4, 9).ch, '*');
    t.write("\x1b[999A\x1b[999D#");
    assert_eq!(t.cell(0, 0).ch, '#');
    // A move of 0 moves 1; column and row on their own.
    t.write("\x1b[0B\x1b[5G@\x1b[3d!");
    assert_eq!(t.cell(1, 4).ch, '@');
    assert_eq!(t.cell(2, 5).ch, '!');
    // Next and previous line go to the first column.
    t.write("\x1b[2E1\x1b[3F2");
    assert_eq!(t.cell(4, 0).ch, '1');
    assert_eq!(t.cell(1, 0).ch, '2');
}

#[test]
fn erasing_takes_the_ground_of_the_pen() {
    let mut t = Term::new(6, 3);
    t.write("abcdef\r\nghijkl\r\nmnopqr");
    t.write("\x1b[2;3H\x1b[44m\x1b[K");
    // The erased cells have the blue ground, as xterm erases: they show.
    assert_eq!(t.text(), rows(&["abcdef", "gh    ", "mnopqr"]));
    assert_eq!(t.cell(1, 4).pen().bg(), Some(4));
    assert_eq!(t.cell(1, 4).pen().fg(), None);
    // Erasing to the cursor leaves the blue cells after it.
    t.write("\x1b[0m\x1b[1K");
    assert_eq!(t.text()[1], "      ");
    assert_eq!(t.cell(1, 2).pen(), Pen::PLAIN);
    t.write("\x1b[2K");
    assert_eq!(t.text()[1], "");
    t.write("\x1b[1;4H\x1b[1J");
    assert_eq!(t.text(), rows(&["    ef", "", "mnopqr"]));
    t.write("\x1b[3;2H\x1b[J");
    assert_eq!(t.text(), rows(&["    ef", "", "m"]));
    t.write("\x1b[2J");
    assert_eq!(t.text(), rows(&["", "", ""]));
    // ED 2 leaves the cursor where it was.
    assert_eq!(t.cursor(), (2, 1));
}

#[test]
fn characters_and_lines_are_inserted_and_deleted() {
    let mut t = Term::new(6, 4);
    t.write("abcdef\r\n123456\r\nABCDEF\r\nuvwxyz");
    t.write("\x1b[1;3H\x1b[2@");
    assert_eq!(t.text()[0], "ab  cd");
    t.write("\x1b[3P");
    assert_eq!(t.text()[0], "abd");
    t.write("\x1b[2;2H\x1b[2X");
    assert_eq!(t.text()[1], "1  456");
    t.write("\x1b[3;1H\x1b[L");
    assert_eq!(t.text(), rows(&["abd", "1  456", "", "ABCDEF"]));
    t.write("\x1b[1;1H\x1b[2M");
    assert_eq!(t.text(), rows(&["", "ABCDEF", "", ""]));
    // Insert mode pushes what stands at the cursor.
    t.write("\x1b[2;1H\x1b[4hXY\x1b[4l");
    assert_eq!(t.text()[1], "XYABCD");
}

#[test]
fn the_scroll_region_scrolls_on_its_own() {
    let mut t = Term::new(4, 5);
    t.write("0\r\n1\r\n2\r\n3\r\n4");
    t.write("\x1b[2;4r");
    // DECSTBM sends the cursor home.
    assert_eq!(t.cursor(), (0, 0));
    t.write("\x1b[4;1H\nA\r\nB");
    assert_eq!(t.text(), rows(&["0", "3", "A", "B", "4"]));
    // Reverse index at the region's top scrolls it down.
    t.write("\x1b[2;1H\x1bMtop");
    assert_eq!(t.text(), rows(&["0", "top", "3", "A", "4"]));
    // Scroll up and down by count, inside the region only.
    t.write("\x1b[2S");
    assert_eq!(t.text(), rows(&["0", "A", "", "", "4"]));
    t.write("\x1b[1T");
    assert_eq!(t.text(), rows(&["0", "", "A", "", "4"]));
    // Rows that leave a region are not handed on to the lines.
    assert_eq!(t.screen.take_scrolls().count(), 0);
    // Below the region the cursor goes down without scrolling.
    t.write("\x1b[5;1H\n\nZ");
    assert_eq!(t.text()[4], "Z");
}

#[test]
fn origin_mode_counts_rows_from_the_region() {
    let mut t = Term::new(4, 5);
    t.write("\x1b[2;4r\x1b[?6h\x1b[1;1HA\x1b[9;1HB\x1b[6n");
    assert_eq!(t.text(), rows(&["", "A", "", "B", ""]));
    assert_eq!(t.replies(), "\x1b[3;2R");
}

#[test]
fn rows_that_scroll_off_the_main_screen_are_handed_on_in_order() {
    let mut t = Term::new(4, 2);
    t.write("abcdefg\r\nh\r\ni");
    let scrolls = t.screen.take_scrolls();
    assert_eq!(scrolls.foreign, 0);
    let gone: Vec<(String, bool)> = scrolls
        .rows
        .iter()
        .map(|row| (row.text(), row.wrapped))
        .collect();
    assert_eq!(
        gone,
        [("abcd".to_string(), true), ("efg".to_string(), false)]
    );
    assert_eq!(t.text(), rows(&["h", "i"]));
    // They join the lines as written: the wrapped row and the one after it
    // are one line.
    let mut lines = Lines::new();
    lines.cols = 80;
    for row in &scrolls.rows {
        commit_row(&mut lines, row);
    }
    let kept: Vec<String> = lines
        .kept()
        .map(|cells| cells.iter().map(|cell| cell.ch).collect())
        .collect();
    assert_eq!(kept, ["abcdefg", ""]);
}

#[test]
fn rows_above_the_program_scroll_away_first() {
    let mut t = Term::below(4, 4, 2);
    assert_eq!(t.cursor(), (2, 0));
    t.write("a\r\nb\r\nc");
    let scrolls = t.screen.take_scrolls();
    assert_eq!((scrolls.foreign, scrolls.rows.len()), (1, 0));
    assert_eq!(t.screen.foreign(), 1);
    t.write("\r\nd\r\ne");
    let scrolls = t.screen.take_scrolls();
    assert_eq!(scrolls.foreign, 1);
    assert_eq!(scrolls.rows.len(), 1);
    assert_eq!(scrolls.rows[0].text(), "a");
    assert_eq!(t.text(), rows(&["b", "c", "d", "e"]));
}

#[test]
fn moving_into_the_rows_above_the_program_gives_it_the_whole_screen() {
    // A program that goes up within what it wrote stays where it is.
    let mut t = Term::below(6, 5, 3);
    t.write("ab\r\ncd\x1b[1Ax");
    assert_eq!(t.screen.foreign(), 3);
    assert_eq!(t.text(), rows(&["", "", "", "abx", "cd"]));
    assert_eq!(t.screen.take_scrolls().foreign, 0);
    // Home takes the rows above: they scroll away, and what it wrote
    // moves up with the cursor.
    t.write("\x1b[HZ");
    let scrolls = t.screen.take_scrolls();
    assert_eq!(scrolls.foreign, 3);
    assert_eq!(t.screen.foreign(), 0);
    assert_eq!(t.text(), rows(&["Zbx", "cd", "", "", ""]));
    // Clearing the screen claims too.
    let mut t = Term::below(6, 5, 2);
    t.write("q\x1b[2J");
    assert_eq!(t.screen.take_scrolls().foreign, 2);
    assert_eq!(t.cursor(), (0, 1));
}

#[test]
fn the_alternate_screen_keeps_the_main_one_as_it_was() {
    let mut t = Term::new(5, 3);
    t.write("main\r\ntext\x1b[1;2H");
    t.write("\x1b[?1049h");
    assert!(t.screen.alt_active());
    assert!(t.screen.take_switched());
    assert_eq!(t.text(), rows(&["", "", ""]));
    t.write("\x1b[HALT\x1b[3;3Hx");
    // Scrolling on the alternate screen hands nothing on.
    t.write("\n\n\n");
    assert_eq!(t.screen.take_scrolls().count(), 0);
    t.write("\x1b[?1049l");
    assert!(!t.screen.alt_active());
    assert!(t.screen.take_switched());
    assert_eq!(t.text(), rows(&["main", "text", ""]));
    assert_eq!(t.cursor(), (0, 1));
    // Back on it, it starts clear.
    t.write("\x1b[?1049h");
    assert_eq!(t.text(), rows(&["", "", ""]));
    t.write("\x1b[?1049l");
    // 47 switches without saving the cursor or clearing.
    t.write("\x1b[?47hkeep\x1b[?47l\x1b[?47h");
    assert_eq!(t.text()[0], " keep");
}

#[test]
fn sgr_colors_and_faces_reach_the_cells() {
    let mut t = Term::new(20, 1);
    t.write("\x1b[1;31ma\x1b[22;2;4;7;9mb\x1b[0;38;5;196;48;5;21mc");
    t.write("\x1b[38;2;255;255;255;48;2;0;0;0md\x1b[38:2::0:255:0me");
    t.write("\x1b[0;3;5;8mf\x1b[23;25;28mg\x1b[0;97;100mh\x1b[39;49mi");
    let pen = |col| t.cell(0, col).pen();
    assert_eq!((pen(0).fg(), pen(0).bold()), (Some(1), true));
    let b = pen(1);
    assert!(!b.bold() && b.dim() && b.underline() && b.reverse() && b.strike());
    assert_eq!((pen(2).fg(), pen(2).bg()), (Some(196), Some(21)));
    // A color of its own is kept as the nearest of the cube and the grays.
    assert_eq!((pen(3).fg(), pen(3).bg()), (Some(231), Some(16)));
    assert_eq!(pen(4).fg(), Some(46));
    let faces = t.cell(0, 5).faces();
    assert!(faces.has(Faces::ITALIC) && faces.has(Faces::BLINK) && faces.has(Faces::CONCEAL));
    assert_eq!(t.cell(0, 6).faces(), Faces::NONE);
    assert_eq!((pen(7).fg(), pen(7).bg()), (Some(15), Some(8)));
    assert_eq!(pen(8), Pen::PLAIN);
}

#[test]
fn sgr_values_at_and_past_their_edges() {
    let mut t = Term::new(10, 1);
    // 255 is the last of the 256; 256 is none of them and changes nothing.
    t.write("\x1b[38;5;255ma\x1b[38;5;256mb\x1b[38;2;256;0;0mc");
    assert_eq!(t.cell(0, 0).pen().fg(), Some(255));
    assert_eq!(t.cell(0, 1).pen().fg(), Some(255));
    assert_eq!(t.cell(0, 2).pen().fg(), Some(255));
    // A color cut short takes no other code with it.
    t.write("\x1b[0;38;5md\x1b[38;2;1;2me\x1b[0;38m;f");
    assert_eq!(t.cell(0, 3).pen(), Pen::PLAIN);
    // Codes it does not know change nothing.
    t.write("\x1b[0;31;1234;50mg");
    assert_eq!(t.cell(0, 7).pen().fg(), Some(1));
    // An empty SGR resets.
    t.write("\x1b[mh");
    assert_eq!(t.cell(0, 8).pen(), Pen::PLAIN);
}

#[test]
fn tab_stops_are_kept_set_and_cleared() {
    let mut t = Term::new(20, 1);
    t.write("a\tb\tc");
    assert_eq!(t.text()[0], "a       b       c");
    t.write("\r\x1b[3g\x1b[5G\x1bH\x1b[12G\x1bH\r\tx\ty\tz");
    // Past the last stop a tab goes to the last column.
    assert_eq!(t.text()[0], "a   x   b  y    c  z");
    t.write("\x1b[Zw\x1b[3Zv");
    assert_eq!(t.cell(0, 11).ch, 'w');
    assert_eq!(t.cell(0, 0).ch, 'v');
}

#[test]
fn answers_to_what_the_program_asks() {
    let mut t = Term::new(80, 24);
    t.write("\x1b[5;10H\x1b[6n\x1b[5n\x1b[c\x1b[>c\x1b[?6n");
    assert_eq!(
        t.replies(),
        "\x1b[5;10R\x1b[0n\x1b[?62;22c\x1b[>1;10;0c\x1b[?5;10R"
    );
    t.write("\x1b[18t\x1b[14t\x1b[16t");
    assert_eq!(t.replies(), "\x1b[8;24;80t\x1b[4;384;640t\x1b[6;16;8t");
    t.write("\x1b[?2004h\x1b[?2004$p\x1b[?1000$p\x1b[4$p\x1b[?2026$p\x1b[?2027$p");
    assert_eq!(
        t.replies(),
        "\x1b[?2004;1$y\x1b[?1000;2$y\x1b[4;2$y\x1b[?2026;2$y\x1b[?2027;0$y"
    );
    t.screen.set_colors([0x12, 0x34, 0x56], [0xFF, 0xEE, 0x00]);
    t.write("\x1b]11;?\x07\x1b]10;?\x1b\\");
    assert_eq!(
        t.replies(),
        "\x1b]11;rgb:ffff/eeee/0000\x1b\\\x1b]10;rgb:1212/3434/5656\x1b\\"
    );
    // A program that asks without end does not fill memory.
    for _ in 0..REPLY_MAX {
        t.write("\x1b[5n");
    }
    assert!(t.screen.take_replies().len() <= REPLY_MAX);
    assert!(t.screen.stats().replies_dropped > 0);
}

#[test]
fn modes_the_program_sets_are_kept() {
    let mut t = Term::new(10, 3);
    let m = t.screen.modes();
    assert!(m.autowrap && m.cursor_visible && !m.app_cursor && !m.bracketed_paste);
    t.write("\x1b[?1h\x1b=\x1b[?25l\x1b[?2004h\x1b[?2026h\x1b[?1004h\x1b[4 q");
    let m = t.screen.modes();
    assert!(m.app_cursor && m.app_keypad && !m.cursor_visible && m.bracketed_paste);
    assert!(m.synchronized && m.focus_events);
    assert_eq!(m.cursor_shape, 4);
    t.write("\x1b[?1l\x1b>\x1b[?25h\x1b[?2026l");
    let m = t.screen.modes();
    assert!(!m.app_cursor && !m.app_keypad && m.cursor_visible && !m.synchronized);
    // A soft reset puts the modes back and leaves the text.
    t.write("x\x1b[?7l\x1b[4h\x1b[!p");
    let m = t.screen.modes();
    assert!(m.autowrap && !m.insert);
    assert_eq!(t.text()[0], "x");
    // A full reset clears the screen too.
    t.write("\x1bc");
    assert_eq!(t.text()[0], "");
    assert_eq!(t.cursor(), (0, 0));
}

#[test]
fn the_title_is_kept_bounded_and_without_controls() {
    let mut t = Term::new(10, 2);
    t.write("\x1b]0;first\x07");
    assert_eq!(t.screen.take_title(), Some("first"));
    assert_eq!(t.screen.take_title(), None);
    t.write("\x1b]2;日本語\x1b\\");
    assert_eq!(t.screen.take_title(), Some("日本語"));
    let long = format!("\x1b]2;{}\x07", "t".repeat(TITLE_MAX * 3));
    t.write(long);
    assert_eq!(t.screen.take_title().unwrap().chars().count(), TITLE_MAX);
}

#[test]
fn line_drawing_characters_come_from_the_graphics_set() {
    let mut t = Term::new(10, 2);
    t.write("\x1b(0lqqk\x1b(B lqk\r\n\x1b)0\x0exj\x0fx");
    assert_eq!(t.text(), rows(&["┌──┐ lqk", "│┘x"]));
}

#[test]
fn what_is_not_taken_is_counted_by_kind() {
    let mut t = Term::new(10, 2);
    t.write("\x1b[?1000h\x1b[?1006h\x1b[?1016h\x1b[?2031h\x1b[5i\x1bP+q544e\x1b\\\x1b]52;c;aGk=\x07\x1b_x\x1b\\\x1bn");
    let stats = *t.screen.stats();
    // The mouse in SGR's form is taken; its form in pixels and the notes
    // of a changed palette are not.
    assert_eq!(stats.modes, 2);
    assert_eq!(stats.csi, 1);
    assert_eq!(
        (stats.dcs, stats.strings, stats.osc, stats.esc),
        (1, 1, 1, 1)
    );
    assert_eq!(t.screen.modes().mouse, 1000);
    assert!(t.screen.modes().mouse_sgr);
    let seen: Vec<String> = stats
        .seen
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(s, n)| format!("{} x{n}", s.describe()))
        .collect();
    assert!(seen.contains(&"CSI ?1016h x1".to_string()), "{seen:?}");
    assert!(seen.contains(&"CSI 5i x1".to_string()), "{seen:?}");
    assert!(seen.contains(&"OSC 52 x1".to_string()), "{seen:?}");
    // Nothing of what was skipped reached the screen.
    assert_eq!(t.text(), rows(&["", ""]));
}

#[test]
fn only_what_changed_is_handed_out_to_be_drawn_within_a_budget() {
    let mut t = Term::new(10, 3);
    let mut spans = Vec::new();
    t.screen
        .take_dirty(usize::MAX, |r, a, b| spans.push((r, a, b)));
    assert!(spans.is_empty());
    t.write("\x1b[2;3Habc\x1b[3;8Hz");
    t.screen
        .take_dirty(usize::MAX, |r, a, b| spans.push((r, a, b)));
    assert_eq!(spans, [(1, 2, 4), (2, 7, 7)]);
    assert!(!t.screen.is_dirty());
    // A budget leaves the rest for the next time.
    spans.clear();
    t.write("\x1b[1;1H0123456789\x1b[3;1Hxy");
    let given = t.screen.take_dirty(4, |r, a, b| spans.push((r, a, b)));
    assert_eq!((given, spans.clone()), (4, vec![(0, 0, 3)]));
    spans.clear();
    t.screen
        .take_dirty(usize::MAX, |r, a, b| spans.push((r, a, b)));
    assert_eq!(spans, [(0, 4, 9), (2, 0, 1)]);
    // A wide character is not cut in two.
    spans.clear();
    t.write("\x1b[1;1H日本");
    t.screen.take_dirty(1, |r, a, b| spans.push((r, a, b)));
    assert_eq!(spans, [(0, 0, 1)]);
}

#[test]
fn a_full_screen_scroll_moves_what_is_to_be_drawn_with_the_rows() {
    let mut t = Term::new(4, 3);
    t.write("a\r\nb\r\nc");
    t.screen.take_dirty(usize::MAX, |_, _, _| {});
    t.write("\x1b[1;2Hx\x1b[3;1H\n");
    let mut spans = Vec::new();
    t.screen
        .take_dirty(usize::MAX, |r, a, b| spans.push((r, a, b)));
    // Row 0 scrolled off with its mark; the new bottom row is drawn whole.
    assert_eq!(spans, [(2, 0, 3)]);
    assert_eq!(t.screen.take_scrolls().rows[0].text(), "ax");
}

#[test]
fn sizes_and_counts_are_capped() {
    let t = Term::new(100_000, 100_000);
    assert_eq!(t.screen.size(), (MAX_COLS, MAX_ROWS));
    let t = Term::new(0, 0);
    assert_eq!(t.screen.size(), (1, 1));
    // A one-column screen still takes everything.
    let mut t = Term::new(1, 2);
    t.write("日本\x1b[65535@\x1b[65535P\x1b[65535L\x1b[65535M\x1b[65535b\x1b[65535X");
    assert_eq!(t.screen.size(), (1, 2));
    // Repeating is bounded by the screen.
    // 20 more at most: the screen full and one row scrolled.
    let mut t = Term::new(10, 2);
    t.write("a\x1b[65535b");
    assert_eq!(t.text(), rows(&["aaaaaaaaaa", "a"]));
}

#[test]
fn whatever_is_written_the_screen_keeps_its_shape() {
    let mut seed = 0x9e37_79b9u32;
    let mut t = Term::below(13, 7, 3);
    let pieces: [&[u8]; 24] = [
        b"\x1b[",
        b"\x1b[?",
        b";",
        b"H",
        b"A",
        b"B",
        b"J",
        b"K",
        b"L",
        b"M",
        b"P",
        b"@",
        b"r",
        b"m",
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        "日本".as_bytes(),
        b"\n",
        b"\r",
        b"\t",
        b"\x1bM",
        b"\x1b7",
        b"\x1b8",
        "e\u{301}".as_bytes(),
    ];
    for _ in 0..20_000 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let pick = (seed >> 16) as usize;
        if pick % 3 == 0 {
            let number = format!("{}", pick % 40);
            t.write(number.as_bytes());
        } else {
            t.write(pieces[pick % pieces.len()]);
        }
        let (row, col) = t.cursor();
        assert!(row < 7 && col < 13);
    }
    for row in 0..7 {
        assert_eq!(t.screen.row(row).cells().len(), 13);
        // Every right half follows a left half.
        let cells = t.screen.row(row).cells();
        for col in 0..13 {
            if cells[col].spacer() {
                assert!(col > 0 && cells[col - 1].wide(), "row {row} col {col}");
            }
        }
    }
}

#[test]
fn the_rows_a_program_wrote_are_those_up_to_the_last_used() {
    let mut t = Term::below(10, 6, 2);
    t.write("one\r\n\r\nthree\r\n");
    let written: Vec<String> = t
        .screen
        .written_rows()
        .iter()
        .map(|row| row.text())
        .collect();
    assert_eq!(written, ["one", "", "three"]);
    // Something before the cursor makes its row one of them.
    t.write("x");
    assert_eq!(t.screen.written_rows().len(), 4);
}

#[test]
fn a_committed_row_keeps_wide_and_hidden_characters_as_the_lines_do() {
    let mut t = Term::new(8, 2);
    t.write("日a\x1b[8mpw\x1b[0m  ");
    let mut lines = Lines::new();
    lines.cols = 80;
    commit_row(&mut lines, t.screen.row(0));
    let mut cells = Vec::new();
    lines.visit(80, 0, 1, |seen| {
        if let Visit::Cell(_, cell) = seen {
            cells.push((cell.ch, cell.wide()));
        }
    });
    // Blanks at the end are not kept; hidden characters are blanks.
    assert_eq!(
        cells,
        [('日', true), ('a', false), (' ', false), (' ', false)]
    );
}

#[test]
fn what_claude_code_writes_as_it_ends_puts_the_terminal_back_as_it_was() {
    // The sequence Claude Code 2.1 writes when it ends, as seen in the
    // guest: every part is taken or left out
    // whole, and the screen is as a terminal's own again.
    let mut t = Term::new(20, 5);
    t.write("\x1b[2;4r\x1b[?25l\x1b(0\x1b[?7l\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
    t.write("\x1b[?1016h\x1b[>4;2m\x1b[?1004h\x1b[?2031h\x1b[?2004h\x1b[>1u\x1b[3;3Hkept");
    let before = t.text();
    t.write(concat!(
        "\x1b7\x1b[r\x1b8\x1b[?25h\x1b(B\x1b[?1016l\x1b[?1006l\x1b[?1003l\x1b[?1002l",
        "\x1b[?1000l\x1b[>4m\x1b[?1004l\x1b[?2031l\x1b[?2004l\x1b[?7h\x1b[<u",
    ));
    assert_eq!(t.text(), before);
    let m = t.screen.modes();
    assert!(m.cursor_visible && m.autowrap && !m.bracketed_paste && !m.focus_events);
    assert_eq!((m.mouse, m.mouse_sgr), (0, false));
    // The cursor came back where it was saved, and the scroll region and
    // the character set are a terminal's own: line feeds at the bottom
    // scroll the whole screen, and q is a q.
    assert_eq!(t.cursor(), (2, 6));
    t.write("\x1b[5;1Hq\nz");
    assert_eq!(t.text()[3], "q");
    assert_eq!(t.screen.take_scrolls().count(), 1);
    // What it does not take is counted, not shown: the pixel mouse, the
    // palette notes, modifyOtherKeys and the kitty keyboard, on and off.
    let stats = t.screen.stats();
    assert_eq!((stats.modes, stats.csi), (4, 4), "{stats:?}");
}

#[test]
fn a_line_feed_returns_to_the_first_column_on_the_main_screen_only() {
    // As with the line discipline's defaults (ONLCR), which the system
    // does not keep for the program.
    let mut t = Term::new(10, 4);
    t.screen.set_onlcr(true);
    t.write("ab\ncd");
    assert_eq!(t.text(), rows(&["ab", "cd", "", ""]));
    // A program on the alternate screen sets its own modes: a line feed
    // goes down only.
    t.write("\x1b[?1049h\x1b[Hab\ncd");
    assert_eq!(t.text(), rows(&["ab", "  cd", "", ""]));
    // Vertical tab and form feed are line feeds without the return.
    t.write("\x1b[?1049l\x1b[3;1Hx\x0by");
    assert_eq!(t.text()[3], " y");
}

/// Output on the terminal's lines, as the grid's drain reads it
/// (`layout`): SGR and the moves and erases within the cursor's row
/// (`Sgr::take_action`) act, every other sequence is left out.
fn on_lines(bytes: &str, cols: usize) -> Vec<String> {
    let mut sgr = crate::ansi::Sgr::new();
    let mut lines = Lines::new();
    lines.cols = cols;
    let mut col = 0usize;
    for ch in bytes.chars() {
        let mut buf = [0u8; 4];
        let mut text = None;
        for &b in ch.encode_utf8(&mut buf).as_bytes() {
            if sgr.take(b) {
                if let Some((op, param)) = sgr.take_action() {
                    let n = usize::from(param.max(1));
                    match op {
                        b'G' => col = (n - 1).min(cols - 1),
                        b'C' => col = (col + n).min(cols - 1),
                        b'D' => col = col.saturating_sub(n),
                        b'K' => lines.erase_in_row(param),
                        b'X' => lines.erase_cells(n),
                        _ => {}
                    }
                    if matches!(op, b'G' | b'C' | b'D') {
                        lines.seek_col(col);
                    }
                }
            } else {
                text = Some(ch);
            }
        }
        match text {
            Some('\r') => {
                lines.carriage_return();
                col = 0;
            }
            Some('\n') => {
                lines.newline();
                col = 0;
            }
            Some(ch) => {
                lines.put(crate::lines::Cell::written(ch, false, Pen::PLAIN));
                col += 1;
            }
            None => {}
        }
    }
    lines
        .kept()
        .map(|cells| cells.iter().map(|cell| cell.ch).collect())
        .collect()
}

#[test]
fn the_lines_take_moves_and_erases_within_the_cursor_s_row() {
    // CHA lines up columns, as Claude Code does on a pipe too.
    assert_eq!(
        on_lines("name\x1b[10Gvalue\nid\x1b[10G42\n", 40),
        ["name     value", "id       42", ""]
    );
    // A progress line written again in place, shorter than before.
    assert_eq!(on_lines("progress 100% done\r\x1b[Kok\n", 40), ["ok", ""]);
    // Forward and back within the row, and erasing parts of it.
    assert_eq!(
        on_lines("abcdef\x1b[3D\x1b[1Kx\x1b[2Cy\x1b[1G\x1b[2X\n", 40),
        ["   xefy", ""]
    );
    assert_eq!(on_lines("abcdef\x1b[2D\x1b[2Kz\n", 40), ["    z", ""]);
    // A private or intermediate sequence with those finals is not one.
    assert_eq!(on_lines("ab\x1b[?2Kc\x1b[1 Gd\n", 40), ["abcd", ""]);
}
