//! What can be pressed: a table of keys in groups, the sheet that shows all
//! of it (`?` at an empty prompt, F1 on a desk, or 「キーの一覧」 in the
//! palette), and the Keys panel, which shows the rows marked for it. Both
//! read the same table, so they never say different things. A desk has one
//! of its own: there the keys of the terminal are not the first thing a
//! person looks for, and some do another thing.
//!
//! Everything here is a pure function of the layout and of how far the
//! sheet was moved down. Whether a `?` asks for the sheet is one too
//! (`shell_keys_asked`): the terminal hands over what it knows.

use super::layout::{CARD_HEAD_H, ShellLayoutV1, ShellRect};
use super::paint::{self, Surface};
use super::pointer::ShellViewV1;
use super::theme::ShellThemeV1;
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

const JAPANESE: KeyGroup = KeyGroup {
    title: "日本語",
    rows: &[
        row(&["Alt+I", "かな", "英数"], "入力の切り替え・入・切", false),
        row(&["変換", "無変換", "F7"], "変換・カタカナ", false),
    ],
};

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
    JAPANESE,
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
            row(&["Alt+Tab"], "窓を切り替える", true),
            row(&["F3"], "開いている窓の一覧", false),
            row(&["Alt+1…9"], "n番目の印・タブ", false),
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
/// The keys of a desk: first what works on every page and in every window,
/// then what the terminal takes, which is a place of its own there.
const DESK_GROUPS: [KeyGroup; 6] = [
    KeyGroup {
        title: "どこでも",
        rows: &[
            row(&["Ctrl+P"], "アプリ・窓・設定を探す", true),
            row(&["Alt+Tab"], "窓を切り替える", true),
            row(&["F3"], "開いている窓を並べる", false),
            row(&["Alt+1…9"], "ドックの n 番目を開く", false),
            row(&["PrtSc", "Alt+PrtSc"], "画面・窓を写す", false),
            row(&["Ctrl+F5"], "見た目を変える", false),
        ],
    },
    KeyGroup {
        title: "ホーム",
        rows: &[
            row(&["文字"], "打てば、そのまま探す", false),
            row(&["Tab", "↓"], "ドックへ移る", false),
            row(&["Esc"], "戻る・知らせを片づける", false),
            row(&["F1"], "このキーの一覧", false),
        ],
    },
    KeyGroup {
        title: "窓",
        rows: &[
            row(&["F6"], "動かす・大きさを変える", false),
            row(&["Alt+F4"], "閉じる", false),
        ],
    },
    JAPANESE,
    KeyGroup {
        title: "端末",
        rows: &[
            row(&["Tab"], "補完・候補を選ぶ", false),
            row(&["→", "End"], "薄い字の続きを使う", false),
            row(&["↑", "↓"], "前のコマンド", false),
            row(&["Ctrl+R"], "履歴を探す", false),
            row(&["Ctrl+F"], "出力を探す", false),
            row(&["PgUp", "PgDn"], "出力をさかのぼる", false),
            row(&["Shift+Enter"], "次の行へ続ける", false),
            row(&["Ctrl+C", "Ctrl+V"], "コピーと貼り付け", false),
            row(&["Ctrl+Z", "Ctrl+Shift+Z"], "取り消し・やり直し", false),
            row(&["Ctrl+L"], "端末を消す", false),
            row(&["?"], "空の行で、この一覧", false),
        ],
    },
    KeyGroup {
        title: "端末のブロック",
        rows: &[
            row(&["Ctrl+↑", "Ctrl+↓"], "前後のブロックを選ぶ", false),
            row(&["Enter"], "開く・たたむ", false),
            row(&["r"], "コマンドを入力に戻す", false),
            row(&["c", "y"], "出力・コマンドをコピー", false),
        ],
    },
];

/// The rows of a sheet, and how they stand in one column or in two.
struct KeyTable {
    groups: &'static [KeyGroup],
    /// Lines in one column: a heading for each group, then its rows.
    lines: usize,
    /// Groups in the left column of two, in the reading order: as many as
    /// make the taller column the shortest.
    left: usize,
    /// The taller of the two columns.
    tall: usize,
}

impl KeyTable {
    const fn of(groups: &'static [KeyGroup]) -> Self {
        let lines = lines_of(groups, 0, groups.len());
        let (mut left, mut tall) = (0, lines);
        let mut at = 1;
        while at < groups.len() {
            let (one, other) = (lines_of(groups, 0, at), lines_of(groups, at, groups.len()));
            let taller = if one > other { one } else { other };
            if taller < tall {
                (left, tall) = (at, taller);
            }
            at += 1;
        }
        Self {
            groups,
            lines,
            left,
            tall,
        }
    }

    /// The one that says what the keys do there.
    fn shown(desk: bool) -> &'static Self {
        if desk { &DESK } else { &BENCH }
    }

    /// The lines of the taller column: all of them in one column.
    const fn column(&self, two: bool) -> usize {
        if two { self.tall } else { self.lines }
    }
}

static BENCH: KeyTable = KeyTable::of(&GROUPS);
static DESK: KeyTable = KeyTable::of(&DESK_GROUPS);

/// Every row of the sheet: its group, its keys and what they do, on a desk
/// or on the bench.
pub fn shell_key_rows(
    desk: bool,
) -> impl Iterator<Item = (&'static str, &'static [&'static str], &'static str)> {
    KeyTable::shown(desk).groups.iter().flat_map(|group| {
        group
            .rows
            .iter()
            .map(move |row| (group.title, row.keys, row.what))
    })
}

/// Where the words begin in a column `w` wide, from its left edge, so that
/// they stand on one line: past the widest keys, unless the longest words
/// (`px` high) then had no room. Never less than `least`.
pub(super) fn words_x(th: &ShellThemeV1, desk: bool, px: u16, w: i32, least: i32) -> i32 {
    let (mut caps, mut words) = (0, 0);
    for (_, keys, what) in shell_key_rows(desk) {
        let all: i32 = keys
            .iter()
            .map(|key| widgets::key_cap_width_in(th, key))
            .sum();
        caps = caps.max(all + (keys.len() as i32 - 1) * CAP_GAP);
        words = words.max(paint::measure(what, th.text(px, [0; 3])));
    }
    (caps + WORDS_GAP).min(w - words).max(least)
}

/// The most lines a sheet has, in one column.
pub(super) const LINES: usize = {
    let (bench, desk) = (
        lines_of(&GROUPS, 0, GROUPS.len()),
        lines_of(&DESK_GROUPS, 0, DESK_GROUPS.len()),
    );
    if bench > desk { bench } else { desk }
};
/// Lines a column has at least for two columns to be used: fewer, and one
/// column of every line is moved through instead.
const TWO_MIN_LINES: usize = 12;

const fn lines_of(groups: &[KeyGroup], from: usize, to: usize) -> usize {
    let mut n = 0;
    let mut at = from;
    while at < to {
        n += 1 + groups[at].rows.len();
        at += 1;
    }
    n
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
    BENCH
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .filter(|row| row.panel)
}

/// Between two keys of a row, and from the last one to what they do.
const CAP_GAP: i32 = 5;
const WORDS_GAP: i32 = 12;

/// Draws the keys at `x` left to right, centered on `cy`. Returns where the
/// last one ends.
pub(super) fn draw_caps(surface: &mut Surface<'_>, mut x: i32, cy: i32, keys: &[&str]) -> i32 {
    for key in keys {
        let w = widgets::key_cap_width(surface, key);
        let _ = widgets::key_cap(surface, x + w, cy, key);
        x += w + CAP_GAP;
    }
    x - CAP_GAP
}

pub(super) fn draw_panel(surface: &mut Surface<'_>, card: ShellRect) {
    let th = surface.th;
    for (at, row) in panel_rows().enumerate() {
        let cy = card.y + CARD_HEAD_H + at as i32 * PANEL_ROW_H + PANEL_ROW_H / 2;
        let end = draw_caps(surface, card.x + th.card_pad(), cy, row.keys);
        let text_x = (card.x + PANEL_TEXT_X).max(end + WORDS_GAP);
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
/// shadow included (`shell_palette_sheet` covers 20 pixels below it). On a
/// desk it is a picture of its own over everything, and takes a line more.
const BELOW: i32 = 24;
const BELOW_ON_DESK: i32 = 18;
const HEAD_H: i32 = 52;
const FOOT_H: i32 = 40;
/// Above the first line and below the last.
const BODY_PAD: i32 = 8;
const LINE_H: i32 = 24;
const PAD: i32 = 20;
const COL_W: i32 = 300;
const COL_GAP: i32 = 24;
/// The least room for the keys in a column, before the words.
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
    let table = KeyTable::shown(layout.desk.is_some());
    if layout.is_compact() {
        let two = main.w >= TWO_W && main.h >= height(table.tall);
        return (main, two);
    }
    let below = if layout.desk.is_some() {
        BELOW_ON_DESK
    } else {
        BELOW
    };
    let (room_w, room_h) = (main.w - 48, main.h - SHEET_TOP - below);
    // Two columns where they are wide enough and not too short; when
    // their lines do not all fit, both are moved through together.
    let two = room_w >= TWO_W && room_h >= height(TWO_MIN_LINES.min(table.tall));
    let (w, lines) = (if two { TWO_W } else { ONE_W }, table.column(two));
    // Never taller than two full columns: one column of every line moves
    // through them instead of covering the work area.
    let tallest = height(table.tall);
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
    let table = KeyTable::shown(layout.desk.is_some());
    table.column(two).saturating_sub(lines_fitting(sheet))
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
    let desk = layout.desk.is_some();
    let table = KeyTable::shown(desk);
    let words = words_x(
        &th,
        desk,
        13,
        if two { COL_W } else { sheet.w - PAD * 2 },
        WORDS_X,
    );
    if !super::palette::floats(layout) {
        widgets::sheet(surface, sheet);
    }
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
        let shown = lines(&table.groups[..table.left]).skip(first).take(fitting);
        draw_lines(surface, left, top, COL_W, words, shown);
        let right = left + COL_W + COL_GAP;
        let shown = lines(&table.groups[table.left..]).skip(first).take(fitting);
        draw_lines(surface, right, top, COL_W, words, shown);
    } else {
        let shown = lines(table.groups).skip(first).take(fitting);
        draw_lines(surface, sheet.x + PAD, top, sheet.w - PAD * 2, words, shown);
    }

    let foot = sheet.bottom() - FOOT_H;
    rule(surface, sheet, foot);
    let foot_cy = foot + FOOT_H / 2;
    let moves = fitting < table.column(two);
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
        if desk {
            "F1 でいつでも開く・Esc で閉じる"
        } else {
            "? でいつでも開く・Esc で閉じる"
        },
        sheet.w - PAD * 2 - keys_w,
    );
}

fn rule(surface: &mut Surface<'_>, sheet: ShellRect, y: i32) {
    let r = ShellRect {
        x: sheet.x + 1,
        y,
        w: sheet.w - 2,
        h: 1,
    };
    widgets::rule(surface, r);
}

/// Draws `shown` one under the other in a column `w` wide, what the keys do
/// `words` from its left edge.
fn draw_lines(
    surface: &mut Surface<'_>,
    x: i32,
    top: i32,
    w: i32,
    words: i32,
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
                let words_x = (x + words).max(end + WORDS_GAP);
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
