//! Where the cards of a folder lie. They fill the window: a few pictures are
//! made larger when places would stay empty, and where there are none the
//! cards of a row share its width. Measured in the window's own units.

use alloc::vec;
use alloc::vec::Vec;

pub const PAD: f32 = 8.0;
pub const GAP: f32 = 8.0;
/// The name and the line below it.
pub const CAPTION: f32 = 45.0;
const TOP: f32 = 8.0;
const LEAST: f32 = 164.0;
const LEAST_NARROW: f32 = 148.0;
/// A pane narrower than this has smaller cards, and more below its edge.
const NARROW: f32 = 520.0;

/// What a card shows, as far as its place depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    Folder,
    /// A picture, which may be made larger.
    Picture,
    Other,
}

/// Where a card lies, and how much of its height its picture takes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Card {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub art: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mosaic {
    pub cards: Vec<Card>,
    pub height: f32,
}

pub fn lay(shows: &[Shows], w: f32, h: f32) -> Mosaic {
    let n = shows.len();
    if n == 0 || w <= 2.0 * PAD {
        return Mosaic::default();
    }
    let narrow = w < NARROW;
    let least = if narrow { LEAST_NARROW } else { LEAST };
    let wide = |columns: usize| (w - 2.0 * PAD - GAP * (columns - 1) as f32) / columns as f32;
    let mut columns = (((w - 2.0 * PAD + GAP) / (least + GAP)) as usize).max(2);
    // Few of them are shown as large as the window lets them be.
    while !narrow
        && columns > 2
        && TOP + n.div_ceil(columns - 1) as f32 * (wide(columns - 1) / 1.5 + CAPTION + GAP) <= h
    {
        columns -= 1;
    }
    if !narrow && n == 1 {
        columns = 1;
    }
    let card = wide(columns);
    let first_large = !narrow && n == 3 && columns == 3 && shows[0] != Shows::Folder;
    let rows = if first_large { 2 } else { n.div_ceil(columns) };
    // What is left of the height goes to the pictures; when a little is
    // missing they give it, so that all of them are seen.
    let want = card / 1.5;
    let room = (h - TOP) / rows as f32 - GAP - CAPTION;
    let folders = shows.iter().all(|one| *one == Shows::Folder);
    let art = if !narrow && room > want * 0.8 {
        let most = match rows {
            _ if folders => 0.94,
            1 => 1.6,
            _ => 1.3,
        };
        room.min(card * most)
    } else {
        want
    };
    let pitch = (card + GAP, art + CAPTION + GAP);
    let at =
        |column: usize, row: usize| (PAD + column as f32 * pitch.0, TOP + row as f32 * pitch.1);
    let cards = match filled(shows, columns, rows, first_large) {
        Some(places) => places
            .into_iter()
            .map(|(column, row, across, down)| {
                let (x, y) = at(column, row);
                let h = down as f32 * pitch.1 - GAP;
                Card {
                    x,
                    y,
                    w: across as f32 * pitch.0 - GAP,
                    h,
                    art: h - CAPTION,
                }
            })
            .collect(),
        None => {
            let (each, more) = (n / rows, n % rows);
            let mut cards = Vec::with_capacity(n);
            for row in 0..rows {
                let here = each + usize::from(row < more);
                let w = wide(here.max(1));
                for column in 0..here {
                    cards.push(Card {
                        x: PAD + column as f32 * (w + GAP),
                        y: at(0, row).1,
                        w,
                        h: art + CAPTION,
                        art,
                    });
                }
            }
            cards
        }
    };
    Mosaic {
        cards,
        height: TOP + rows as f32 * pitch.1,
    }
}

/// Column, row and size in cells of every card, so that no cell is empty;
/// `None` when there are too few pictures to make larger for that.
fn filled(
    shows: &[Shows],
    columns: usize,
    rows: usize,
    first: bool,
) -> Option<Vec<(usize, usize, usize, usize)>> {
    let n = shows.len();
    let empty = columns * rows - n;
    if empty == 0 {
        return Some((0..n).map(|i| (i % columns, i / columns, 1, 1)).collect());
    }
    let pictures: Vec<usize> = if first {
        vec![0]
    } else {
        (0..n).filter(|&i| shows[i] == Shows::Picture).collect()
    };
    // Four cells for one card fill three, two fill one.
    let squares = if first || (columns > 2 && rows > 1) {
        empty / 3
    } else {
        0
    };
    let large = empty - 2 * squares;
    if pictures.len() < large {
        return None;
    }
    // They are spread over the folder; packed closer when that does not fit.
    for spread in [1.0, 0.6, 0.3, 0.0] {
        let mut size = vec![(1, 1); n];
        for k in 0..large {
            let at = if spread > 0.0 {
                (k as f32 * pictures.len() as f32 / large as f32 * spread) as usize
            } else {
                k
            };
            size[pictures[at.min(pictures.len() - 1)]] = if k < squares { (2, 2) } else { (2, 1) };
        }
        if size.iter().filter(|size| size.0 > 1).count() < large {
            continue;
        }
        if let Some(places) = packed(&size, columns, rows) {
            return Some(places);
        }
    }
    None
}

/// Each card in the first cells it fits, in their order.
fn packed(
    size: &[(usize, usize)],
    columns: usize,
    rows: usize,
) -> Option<Vec<(usize, usize, usize, usize)>> {
    let mut taken = vec![false; columns * rows];
    let mut open = 0;
    let mut places = Vec::with_capacity(size.len());
    for &(w, h) in size {
        while *taken.get(open)? {
            open += 1;
        }
        let cells = |at: usize| (0..h).flat_map(move |y| (0..w).map(move |x| at + y * columns + x));
        let at = (open..columns * rows).find(|&at| {
            at % columns + w <= columns
                && at / columns + h <= rows
                && cells(at).all(|cell| !taken[cell])
        })?;
        for cell in cells(at) {
            taken[cell] = true;
        }
        places.push((at % columns, at / columns, w, h));
    }
    Some(places)
}
