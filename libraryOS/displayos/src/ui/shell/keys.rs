//! What can be pressed: one table of keys in three groups, the sheet over
//! the work area that shows all of it (`?` at an empty prompt, or 「キーの
//! 一覧」 in the palette), and the Keys panel, which shows the rows marked
//! for it. Both read the same table, so they never say different things.
//!
//! Everything here is a pure function of the layout and of how far the
//! sheet was moved down. Whether a `?` asks for the sheet is one too
//! (`shell_keys_asked`): the terminal hands over what it knows.

use super::layout::{CARD_HEAD_H, ShellLayoutV1, ShellRect};
use super::paint::{self, Surface};
use super::pointer::ShellViewV1;
use super::widgets;

/// One row of the table: the keys, and what they do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyRow {
    keys: &'static [&'static str],
    what: &'static str,
    /// The Keys panel shows it too.
    panel: bool,
}

/// Rows under a heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyGroup {
    title: &'static str,
    rows: &'static [KeyRow],
}

const fn row(keys: &'static [&'static str], what: &'static str, panel: bool) -> KeyRow {
    KeyRow { keys, what, panel }
}

/// Every key the sheet names, and only those that work as it says (a host
/// test finds the handling of each). The groups stand in two columns where
/// they fit: input, history and Japanese on the left, blocks and the screen
/// on the right.
const GROUPS: [KeyGroup; 5] = [
    KeyGroup {
        title: "入力",
        rows: &[
            row(&["Tab", "Shift+Tab"], "補完・候補を選ぶ", true),
            row(&["Shift+Enter"], "次の行へ続ける", false),
            row(&["→", "End"], "薄い字の続きを受け入れる", false),
            row(&["Ctrl+A", "Ctrl+E"], "行頭・行末へ", false),
            row(&["Ctrl+←", "Ctrl+→"], "前後の語の頭へ", false),
            row(&["Alt+B", "Alt+F"], "語の頭・語の終わりへ", false),
            row(&["Ctrl+W", "Alt+D"], "前の語・次の語を消す", false),
            row(&["Ctrl+U", "Ctrl+K", "Ctrl+Y"], "前・後を消す・戻す", false),
            row(&["Ctrl+Z", "Ctrl+Shift+Z"], "取り消し・やり直し", false),
            row(&["Ctrl+C", "Ctrl+V"], "コピーと貼り付け", true),
            row(&["中ボタン"], "選んだ文字を貼る", false),
            row(&["Ctrl+D"], "空の行で端末を閉じる", false),
        ],
    },
    KeyGroup {
        title: "履歴",
        rows: &[
            row(&["↑", "↓"], "前のコマンド", true),
            row(&["Ctrl+R"], "履歴を探す", true),
            row(&["Ctrl+F"], "出力を探す", false),
            row(&["!"], "行頭に置くとシェルへ", false),
        ],
    },
    KeyGroup {
        title: "日本語",
        rows: &[
            row(&["Alt+I", "かな", "英数"], "入力の切り替え・入・切", false),
            row(&["変換", "無変換", "F7"], "変換・カタカナ", false),
        ],
    },
    KeyGroup {
        title: "ブロック",
        rows: &[
            row(&["Ctrl+↑", "Ctrl+↓"], "前後のブロックを選ぶ", false),
            row(
                &["Ctrl+Shift+↑", "Ctrl+Shift+↓"],
                "失敗したブロックへ",
                false,
            ),
            row(&["Enter"], "開く・たたむ", false),
            row(&["r"], "コマンドを入力に戻す", false),
            row(&["c", "y"], "出力・コマンドをコピー", false),
            row(&["Esc"], "入力に戻る", false),
            row(&["PgUp", "PgDn"], "出力をさかのぼる", false),
        ],
    },
    KeyGroup {
        title: "画面",
        rows: &[
            row(&["?"], "このキーの一覧", false),
            row(&["F1"], "コマンドの一覧", false),
            row(&["Ctrl+P"], "探して実行", true),
            row(&["Ctrl+L"], "端末を消す", false),
            row(&["Alt+Tab"], "次の窓", true),
            row(&["Alt+1…9"], "n番目のタブ", false),
            row(&["F6"], "窓を動かす", false),
            row(&["Alt+F4"], "閉じる", false),
            row(&["PrtSc"], "画面を写す", false),
            row(&["Ctrl+F5"], "見た目を変える", false),
            row(&["F2"], "計器を重ねる", false),
            row(&["F7"], "ポインタの大きさ", false),
            row(&["F8"], "背景の動き", false),
        ],
    },
];
/// The table where it is read at run time.
static TABLE: [KeyGroup; 5] = GROUPS;

/// Every row of the sheet: its group, its keys and what they do.
pub fn shell_key_rows()
-> impl Iterator<Item = (&'static str, &'static [&'static str], &'static str)> {
    TABLE.iter().flat_map(|group| {
        group
            .rows
            .iter()
            .map(move |row| (group.title, row.keys, row.what))
    })
}

/// Lines of the sheet in one column: a heading for each group, then its
/// rows.
pub(super) const LINES: usize = lines_of(0, GROUPS.len());
/// Groups in the left column of two, in the reading order: as many as make
/// the taller column the shortest.
const LEFT_GROUPS: usize = left_groups();
/// Lines a column has at least for two columns to be used: fewer, and one
/// column of every line is moved through instead.
const TWO_MIN_LINES: usize = 12;
/// The taller of the two columns.
const TALL_LINES: usize = {
    let (left, right) = (
        lines_of(0, LEFT_GROUPS),
        lines_of(LEFT_GROUPS, GROUPS.len()),
    );
    if left > right { left } else { right }
};

const fn lines_of(from: usize, to: usize) -> usize {
    let mut n = 0;
    let mut at = from;
    while at < to {
        n += 1 + GROUPS[at].rows.len();
        at += 1;
    }
    n
}

const fn left_groups() -> usize {
    let (mut best, mut tallest) = (0, LINES);
    let mut at = 1;
    while at < GROUPS.len() {
        let (left, right) = (lines_of(0, at), lines_of(at, GROUPS.len()));
        let tall = if left > right { left } else { right };
        if tall < tallest {
            (best, tallest) = (at, tall);
        }
        at += 1;
    }
    best
}

// ---- the panel ------------------------------------------------------------------

/// Rows of the Keys panel, and their height.
pub(super) const PANEL_ROWS: usize = panel_rows_counted();
pub(super) const PANEL_ROW_H: i32 = 24;
/// Where the words beside the keys start, from the card's left edge.
const PANEL_TEXT_X: i32 = 138;

const fn panel_rows_counted() -> usize {
    let mut n = 0;
    let mut group = 0;
    while group < GROUPS.len() {
        let rows = GROUPS[group].rows;
        let mut at = 0;
        while at < rows.len() {
            if rows[at].panel {
                n += 1;
            }
            at += 1;
        }
        group += 1;
    }
    n
}

/// The rows the panel shows, top to bottom.
fn panel_rows() -> impl Iterator<Item = &'static KeyRow> {
    TABLE
        .iter()
        .flat_map(|group| group.rows.iter())
        .filter(|row| row.panel)
}

/// Draws the keys at `x` left to right, centered on `cy`. Returns where the
/// last one ends.
fn draw_caps(surface: &mut Surface<'_>, mut x: i32, cy: i32, keys: &[&str]) -> i32 {
    for key in keys {
        let w = widgets::key_cap_width(surface, key);
        let _ = widgets::key_cap(surface, x + w, cy, key);
        x += w + 5;
    }
    x - 5
}

pub(super) fn draw_panel(surface: &mut Surface<'_>, card: ShellRect) {
    let th = surface.th;
    for (at, row) in panel_rows().enumerate() {
        let cy = card.y + CARD_HEAD_H + at as i32 * PANEL_ROW_H + PANEL_ROW_H / 2;
        let end = draw_caps(surface, card.x + th.card_pad(), cy, row.keys);
        let text_x = (card.x + PANEL_TEXT_X).max(end + 12);
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(cy, 13),
            th.text(13, th.ink_soft),
            row.what,
            card.right() - th.card_pad() - text_x,
        );
    }
}

// ---- asking for the sheet -------------------------------------------------------

/// What the terminal is doing when a key is typed at its prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellKeysAskV1 {
    /// Nothing is typed on the edit line.
    pub line_empty: bool,
    /// Japanese input is on, or something is being composed: a `?` is
    /// part of the text then.
    pub composing: bool,
    /// A program running in the terminal reads the lines typed there.
    pub program_reads: bool,
    /// The pager or the history search has the keyboard.
    pub overlay: bool,
    /// What the work area shows.
    pub view: ShellViewV1,
}

/// True when `ch`, typed at the terminal's prompt, opens the list of keys
/// instead of being typed: a `?` on an empty line, with nothing composed, no
/// program reading the lines and nothing over the prompt, while the work
/// area shows the terminal. Anywhere else a `?` is typed like any letter.
pub fn shell_keys_asked(ch: char, ask: ShellKeysAskV1) -> bool {
    ch == '?'
        && ask.line_empty
        && !ask.composing
        && !ask.program_reads
        && !ask.overlay
        && ask.view == ShellViewV1::Terminal
}

// ---- the sheet ------------------------------------------------------------------

const SHEET_TOP: i32 = 28;
/// Below the sheet: the room it leaves above the work area's edge, its
/// shadow included (`shell_palette_sheet` covers 20 pixels below it).
const BELOW: i32 = 24;
const HEAD_H: i32 = 52;
const FOOT_H: i32 = 40;
/// Above the first line and below the last.
const BODY_PAD: i32 = 8;
const LINE_H: i32 = 24;
const PAD: i32 = 20;
const COL_W: i32 = 300;
const COL_GAP: i32 = 24;
/// Where the words start in a column, past the keys.
const WORDS_X: i32 = 124;
const ONE_W: i32 = COL_W + PAD * 2;
const TWO_W: i32 = COL_W * 2 + COL_GAP + PAD * 2;

/// The height of a sheet with `lines` lines in its tallest column.
const fn height(lines: usize) -> i32 {
    HEAD_H + BODY_PAD * 2 + lines as i32 * LINE_H + FOOT_H
}

/// The sheet and whether it has two columns. A small display gives it the
/// whole work area, as it does the copy of what the Mac recorded; a larger
/// one has it centered at the top, as tall as its lines and never past the
/// work area. Two columns when they fit, one otherwise, which may then be
/// moved through.
fn shape(layout: &ShellLayoutV1) -> (ShellRect, bool) {
    let main = layout.main;
    if layout.is_compact() {
        let two = main.w >= TWO_W && main.h >= height(TALL_LINES);
        return (main, two);
    }
    let (room_w, room_h) = (main.w - 48, main.h - SHEET_TOP - BELOW);
    // Two columns where they are wide enough and not too short; when
    // their lines do not all fit, both are moved through together.
    let two = room_w >= TWO_W && room_h >= height(TWO_MIN_LINES.min(TALL_LINES));
    let (w, lines) = if two {
        (TWO_W, TALL_LINES)
    } else {
        (ONE_W, LINES)
    };
    // Never taller than two full columns: one column of every line moves
    // through them instead of covering the work area.
    let tallest = height(TALL_LINES);
    let (w, h) = (
        w.min(room_w).max(0),
        height(lines).min(room_h).min(tallest).max(0),
    );
    let sheet = ShellRect {
        x: main.x + (main.w - w) / 2,
        y: main.y + SHEET_TOP,
        w,
        h,
    };
    (sheet, two)
}

/// The sheet's place in the work area.
pub(super) fn sheet_rect(layout: &ShellLayoutV1) -> ShellRect {
    shape(layout).0
}

/// Lines that fit between the head and the foot.
fn lines_fitting(sheet: ShellRect) -> usize {
    ((sheet.h - HEAD_H - FOOT_H - BODY_PAD * 2) / LINE_H).max(0) as usize
}

/// The first line the sheet can start with and still show the last one:
/// of the taller column, with two.
pub(super) fn last_first(layout: &ShellLayoutV1) -> usize {
    let (sheet, two) = shape(layout);
    column_lines(two).saturating_sub(lines_fitting(sheet))
}

/// The lines of the taller column: all of them in one column.
const fn column_lines(two: bool) -> usize {
    if two { TALL_LINES } else { LINES }
}

/// What a line of the sheet shows.
#[derive(Clone, Copy)]
enum Line {
    Head(&'static str),
    Row(&'static KeyRow),
}

/// The lines of `groups`, top to bottom.
fn lines(groups: &'static [KeyGroup]) -> impl Iterator<Item = Line> {
    groups.iter().flat_map(|group| {
        core::iter::once(Line::Head(group.title)).chain(group.rows.iter().map(Line::Row))
    })
}

/// Draws the sheet over the work area, its single column started at line
/// `first`.
pub(super) fn draw_sheet(surface: &mut Surface<'_>, layout: &ShellLayoutV1, first: usize) {
    let th = surface.th;
    let (sheet, two) = shape(layout);
    widgets::sheet(surface, sheet);
    let _ = paint::text(
        surface,
        sheet.x + PAD,
        th.text_top(sheet.y + HEAD_H / 2, 15),
        th.text(15, th.ink),
        "キー",
        sheet.w - PAD * 2,
    );
    rule(surface, sheet, sheet.y + HEAD_H - 1);

    let top = sheet.y + HEAD_H + BODY_PAD;
    let fitting = lines_fitting(sheet);
    let first = first.min(last_first(layout));
    if two {
        let left = sheet.x + PAD;
        let shown = lines(&TABLE[..LEFT_GROUPS]).skip(first).take(fitting);
        draw_lines(surface, left, top, COL_W, shown);
        let right = left + COL_W + COL_GAP;
        let shown = lines(&TABLE[LEFT_GROUPS..]).skip(first).take(fitting);
        draw_lines(surface, right, top, COL_W, shown);
    } else {
        let shown = lines(&TABLE).skip(first).take(fitting);
        draw_lines(surface, sheet.x + PAD, top, sheet.w - PAD * 2, shown);
    }

    let foot = sheet.bottom() - FOOT_H;
    rule(surface, sheet, foot);
    let foot_cy = foot + FOOT_H / 2;
    let moves = fitting < column_lines(two);
    let keys_w = if moves {
        paint::text_right(
            surface,
            sheet.right() - PAD,
            th.text_top(foot_cy, 12),
            th.text(12, th.ink_faint),
            "↑↓ 移動",
            120,
        ) + 16
    } else {
        0
    };
    let _ = paint::text(
        surface,
        sheet.x + PAD,
        th.text_top(foot_cy, 12),
        th.text(12, th.ink_faint),
        "? でいつでも開く・Esc で閉じる",
        sheet.w - PAD * 2 - keys_w,
    );
}

fn rule(surface: &mut Surface<'_>, sheet: ShellRect, y: i32) {
    let th = surface.th;
    let r = ShellRect {
        x: sheet.x + 1,
        y,
        w: sheet.w - 2,
        h: 1,
    };
    paint::blend_rect(surface, r, th.line, th.line_alpha.max(24));
}

/// Draws `shown` one under the other in a column `w` wide.
fn draw_lines(
    surface: &mut Surface<'_>,
    x: i32,
    top: i32,
    w: i32,
    shown: impl Iterator<Item = Line>,
) {
    let th = surface.th;
    for (at, line) in shown.enumerate() {
        let cy = top + at as i32 * LINE_H + LINE_H / 2;
        match line {
            // A heading sits low in its line, close to its rows.
            Line::Head(title) => {
                let _ = paint::text(
                    surface,
                    x,
                    th.text_top(cy + 2, 12),
                    th.text(12, th.ink_soft),
                    title,
                    w,
                );
            }
            Line::Row(row) => {
                let end = draw_caps(surface, x, cy, row.keys);
                let words_x = (x + WORDS_X).max(end + 12);
                let _ = paint::text(
                    surface,
                    words_x,
                    th.text_top(cy, 13),
                    th.text(13, th.ink),
                    row.what,
                    x + w - words_x,
                );
            }
        }
    }
}
