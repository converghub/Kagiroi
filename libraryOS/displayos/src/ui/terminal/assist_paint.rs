//! How the list of words Tab opens is drawn over the terminal's rows, and
//! where it stands. Pure: the guest hands over the pixels and a way to
//! draw a glyph, and host tests include it by path.
//!
//! The list takes whole rows of the grid next to the edit line: above it
//! when there is room, else below it, else on the side with more room and
//! as many rows as fit. Its rows are painted on a lifted ground with a
//! line at its top and bottom edges; the chosen row has a wash of the
//! accent that can stand between rows while it slides. A list longer than
//! its rows has a column of dots at its right edge for where its rows
//! stand. While it opens or closes it is shown from the edit line's side
//! for a part of its height and mixed over what it covers.

/// Where the list stands: its first row of the grid, how many rows it
/// takes, and whether it is below the edit line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuPlace {
    pub top: usize,
    pub rows: usize,
    pub below: bool,
}

/// Where a list of `wanted` rows stands next to an edit line on rows
/// `edit_row..edit_row + edit_rows` of a grid `rows` high. `None` when no
/// row is free on either side.
pub fn menu_place(
    edit_row: usize,
    edit_rows: usize,
    rows: usize,
    wanted: usize,
) -> Option<MenuPlace> {
    let above = edit_row.min(rows);
    let below_from = (edit_row + edit_rows.max(1)).min(rows);
    let below = rows - below_from;
    let wanted = wanted.max(1);
    let (rows_taken, under) = if above >= wanted {
        (wanted, false)
    } else if below >= wanted {
        (wanted, true)
    } else if above >= below {
        (above, false)
    } else {
        (below, true)
    };
    if rows_taken == 0 {
        return None;
    }
    Some(MenuPlace {
        top: if under {
            below_from
        } else {
            above - rows_taken
        },
        rows: rows_taken,
        below: under,
    })
}

/// One row of the list: the word, and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuRow<'a> {
    pub word: &'a str,
    pub about: &'a str,
}

/// What a frame of the list shows.
#[derive(Clone, Copy, Debug)]
pub struct MenuFrame<'a> {
    /// The rows in view, top to bottom.
    pub rows: &'a [MenuRow<'a>],
    /// The chosen row among them.
    pub chosen: usize,
    /// Where the chosen row's wash stands, in rows from the top: between
    /// two rows while it slides.
    pub wash_at: f32,
    /// The widest word of the whole list, in cells: the words' column
    /// stays put while the list scrolls.
    pub word_cols: usize,
    /// The first row in view among all, and how many there are.
    pub first: usize,
    pub total: usize,
}

/// The colors a list is painted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuLook {
    pub ground: [u8; 3],
    pub edge: [u8; 3],
    pub accent: [u8; 3],
    pub word: [u8; 3],
    pub chosen: [u8; 3],
    pub about: [u8; 3],
    pub dots: [u8; 3],
}

/// Sixteenths of the accent the chosen row is washed in (`--dawn-low`).
pub const CHOSEN_WASH: u32 = 3;
/// Columns before the word, and between the word and what it does.
pub const WORD_COL: usize = 2;
const GAP_COLS: usize = 2;

/// `a` with `cover` sixteenths of `b` over it.
pub fn mix(a: [u8; 3], b: [u8; 3], cover: u32) -> [u8; 3] {
    let cover = cover.min(16);
    let m = |x: u8, y: u8| ((u32::from(x) * (16 - cover) + u32::from(y) * cover) / 16) as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

fn px(rgb: [u8; 3]) -> u32 {
    u32::from_be_bytes([255, rgb[0], rgb[1], rgb[2]])
}

fn rgb(px: u32) -> [u8; 3] {
    let [_, r, g, b] = px.to_be_bytes();
    [r, g, b]
}

/// The column what a word does starts at, for words `word_cols` wide in a
/// list `cols` wide; `None` when there is no room for it.
pub fn about_col(cols: usize, word_cols: usize) -> Option<usize> {
    let at = WORD_COL + word_cols + GAP_COLS;
    (at + 4 < cols.saturating_sub(2)).then_some(at)
}

/// Paints `frame` into `buf`, rows of `cell.1` pixels and `cols` cells of
/// `cell.0`, `stride` pixels apart. `width` gives a character's cells and
/// `glyph(buf, col, row, cells, fg, bg, ch)` draws one. The words of the
/// chosen row are in its ink, the others softer; what a word does is cut
/// with an ellipsis where the list ends.
#[allow(clippy::too_many_arguments)]
pub fn paint_menu(
    buf: &mut [u32],
    stride: usize,
    cols: usize,
    cell: (usize, usize),
    frame: &MenuFrame<'_>,
    look: &MenuLook,
    width: impl Fn(char) -> usize,
    mut glyph: impl FnMut(&mut [u32], usize, usize, usize, [u8; 3], [u8; 3], char),
) {
    let (gw, gh) = cell;
    let w = (cols * gw).min(stride);
    let h = frame.rows.len() * gh;
    if w == 0 || h == 0 || buf.len() < h * stride {
        return;
    }
    let ground = px(look.ground);
    for y in 0..h {
        buf[y * stride..y * stride + w].fill(ground);
    }
    // The text, by cells.
    let about_at = about_col(cols, frame.word_cols);
    let text_end = cols.saturating_sub(2);
    for (row, item) in frame.rows.iter().enumerate() {
        let ink = if row == frame.chosen {
            look.chosen
        } else {
            look.word
        };
        let mut col = WORD_COL;
        for ch in item.word.chars() {
            let cells = width(ch).max(1);
            if col + cells > text_end {
                break;
            }
            glyph(buf, col, row, cells, ink, look.ground, ch);
            col += cells;
        }
        let Some(mut col) = about_at else {
            continue;
        };
        let chars: alloc::vec::Vec<char> = item.about.chars().collect();
        for (at, &ch) in chars.iter().enumerate() {
            let cells = width(ch).max(1);
            // The last character that fits leaves its place to an
            // ellipsis when more follow.
            let more = at + 1 < chars.len();
            if col + cells > text_end || (more && col + cells + 1 > text_end) {
                if col < text_end {
                    glyph(buf, col, row, 1, look.about, look.ground, '…');
                }
                break;
            }
            glyph(buf, col, row, cells, look.about, look.ground, ch);
            col += cells;
        }
    }
    // The chosen row's wash, 4 pixels in from either side.
    let wash_top = (frame.wash_at.max(0.0) * gh as f32 + 0.5) as i32;
    for y in wash_top.max(0)..(wash_top + gh as i32).min(h as i32) {
        let line = &mut buf[y as usize * stride..y as usize * stride + w];
        for slot in line.iter_mut().take(w.saturating_sub(4)).skip(4) {
            *slot = px(mix(rgb(*slot), look.accent, CHOSEN_WASH));
        }
    }
    // A line at the top and the bottom edges.
    let edge = px(look.edge);
    buf[..w].fill(edge);
    buf[(h - 1) * stride..(h - 1) * stride + w].fill(edge);
    // Where the rows stand among all: dots of 2 pixels, 4 apart, at the
    // right edge, as long as the rows in view are of all.
    if frame.total > frame.rows.len() && w >= 8 {
        let track = h.saturating_sub(8);
        let from = 4 + track * frame.first / frame.total;
        let to = 4 + track * (frame.first + frame.rows.len()) / frame.total;
        let x = w - 6;
        let dot = px(look.dots);
        let mut y = from / 4 * 4;
        while y + 2 <= to.max(from + 2) {
            for dy in 0..2 {
                buf[(y + dy) * stride + x..(y + dy) * stride + x + 2].fill(dot);
            }
            y += 4;
        }
    }
}

/// Mixes the list `over` into what it covers, `under`, as a frame of its
/// opening or closing shows it: `shown` of its `height` pixel rows, from
/// its bottom when it is above the edit line (`from_bottom`) and else from
/// its top, each `alpha` sixteenths over what it covers; the other rows
/// are what they cover.
#[allow(clippy::too_many_arguments)]
pub fn reveal(
    under: &[u32],
    over: &[u32],
    out: &mut [u32],
    stride: usize,
    width: usize,
    height: usize,
    shown: usize,
    alpha: u32,
    from_bottom: bool,
) {
    let shown = shown.min(height);
    let first_shown = if from_bottom { height - shown } else { 0 };
    for y in 0..height {
        let range = y * stride..y * stride + width.min(stride);
        if range.end > under.len() || range.end > over.len() || range.end > out.len() {
            return;
        }
        let in_view = y >= first_shown && y < first_shown + shown;
        for x in range {
            out[x] = if !in_view {
                under[x]
            } else if alpha >= 16 {
                over[x]
            } else {
                px(mix(rgb(under[x]), rgb(over[x]), alpha))
            };
        }
    }
}
