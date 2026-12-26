//! The shelf, the other page of the updates view: what lies on the disk to be
//! chosen from. A card for each, with its sign, what it is for, which of the
//! person's places it reaches, and the one press there is to make: put it
//! in, make it newer, or open it.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::layout::ShellRect;
use super::super::paint::{self, Rgb, Surface};
use super::super::theme::ShellThemeV1;
use super::super::update_board::{ShellShelfItemV1, ShellShelfStandV1, ShellUpdatesV1};
use super::super::widgets::{self, ButtonLevel, Touch};
use super::{Look, PAD, PLACES, REACH_W, ShellUpdatesPressV1, ShellUpdatesUiV1, draw_reach};

const GAP: i32 = 12;
const CARD_MIN_W: i32 = 252;
const CARD_H: i32 = 150;
const INSET: i32 = 14;
const TILE: i32 = 40;
const BUTTON_H: i32 = 28;
/// The row that turns the leaf, when there is more than one.
const TURN_H: i32 = 30;

/// The colors of the signs. Each is only a tint of the look's own ground.
const TONES: [Rgb; 8] = [
    [0x5B, 0x8D, 0xEF],
    [0x2F, 0xA8, 0x8A],
    [0xE0, 0x7A, 0x3F],
    [0xC2, 0x5B, 0xC9],
    [0xD9, 0x9A, 0x1E],
    [0xE0, 0x5A, 0x78],
    [0x3E, 0xA6, 0xC8],
    [0x86, 0x78, 0xE8],
];

type Button = (ShellRect, ShellUpdatesPressV1, &'static str, ButtonLevel);

/// The cards of a leaf and what turns it.
pub(super) struct Leaf {
    cards: Vec<(ShellRect, usize)>,
    turns: Vec<Button>,
    /// Which it is, of how many, and where that is said.
    place: Option<(ShellRect, String)>,
}

/// The part of the work area under the title.
fn ground(main: ShellRect) -> ShellRect {
    let y = main.y + 62;
    ShellRect {
        x: main.x + PAD,
        y,
        w: main.w - PAD * 2,
        h: main.bottom() - 14 - y,
    }
}

pub(super) fn leaf(
    th: &ShellThemeV1,
    main: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Leaf {
    let r = ground(main);
    let across = ((r.w + GAP) / (CARD_MIN_W + GAP)).max(1);
    let w = (r.w - GAP * (across - 1)) / across;
    let down = |h: i32| ((h + GAP) / (CARD_H + GAP)).max(1);
    let count = board.shelf.len();
    let mut rows = down(r.h);
    if count > (across * rows) as usize {
        rows = down(r.h - TURN_H - GAP);
    }
    let each = (across * rows) as usize;
    let leaves = count.div_ceil(each).max(1);
    let at = usize::from(ui.leaf).min(leaves - 1);
    let cards = (at * each..count.min((at + 1) * each))
        .zip(0..)
        .map(|(offer, place)| {
            let card = ShellRect {
                x: r.x + place % across * (w + GAP),
                y: r.y + place / across * (CARD_H + GAP),
                w,
                h: CARD_H,
            };
            (card, offer)
        })
        .collect();
    let mut out = Leaf {
        cards,
        turns: Vec::new(),
        place: None,
    };
    if leaves == 1 {
        return out;
    }
    let y = r.y + rows * (CARD_H + GAP);
    let mut right = r.right();
    let mut button = |label: &'static str, to: usize| {
        let w = widgets::button_width(th, label);
        right -= w + 8;
        let place = ShellRect {
            x: right + 8,
            y,
            w,
            h: TURN_H - 2,
        };
        let press = ShellUpdatesPressV1::Leaf(to as u8);
        (place, press, label, ButtonLevel::Normal)
    };
    if at + 1 < leaves {
        out.turns.push(button("次へ", at + 1));
    }
    if at > 0 {
        out.turns.push(button("前へ", at - 1));
    }
    out.turns.reverse();
    let said = ShellRect {
        x: r.x,
        y,
        w: right - r.x,
        h: TURN_H - 2,
    };
    out.place = Some((said, format!("{} / {leaves}", at + 1)));
    out
}

/// The buttons at the foot of a card, from the right.
fn buttons(th: &ShellThemeV1, card: ShellRect, offer: &ShellShelfItemV1, at: usize) -> Vec<Button> {
    use ButtonLevel::{Normal, Primary, Quiet};
    use ShellUpdatesPressV1::{Put, Start, Take};
    let open = offer
        .opens
        .as_ref()
        .map(|_| (Start(at as u16), "開く", Normal));
    let mut wanted = Vec::new();
    match &offer.stands {
        ShellShelfStandV1::Offered => wanted.push((Put(offer.mark), "入れる", Normal)),
        ShellShelfStandV1::InUse(mark) => {
            wanted.extend(open);
            wanted.push((Take(*mark), "外す", Quiet));
        }
        ShellShelfStandV1::Other { newer: true, .. } => {
            wanted.push((Put(offer.mark), "新しくする", Primary));
            wanted.extend(open);
        }
        ShellShelfStandV1::Other { mark, .. } => {
            wanted.extend(open);
            wanted.push((Put(offer.mark), "この版にする", Quiet));
            wanted.push((Take(*mark), "外す", Quiet));
        }
    }
    let mut right = card.right() - INSET + 2;
    wanted
        .into_iter()
        .map(|(press, label, level)| {
            let w = widgets::button_width(th, label);
            right -= w;
            let r = ShellRect {
                x: right,
                y: card.bottom() - INSET + 2 - BUTTON_H,
                w,
                h: BUTTON_H,
            };
            right -= 6;
            (r, press, label, level)
        })
        .filter(|(r, ..)| r.x > card.x + INSET)
        .collect()
}

/// Every part of the page that acts, in the order of the Tab key.
pub(super) fn presses(
    th: &ShellThemeV1,
    main: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Vec<(ShellRect, ShellUpdatesPressV1)> {
    let leaf = leaf(th, main, board, ui);
    let of_card = |(card, at): &(ShellRect, usize)| buttons(th, *card, &board.shelf[*at], *at);
    let cards = leaf.cards.iter().flat_map(of_card);
    cards
        .chain(leaf.turns)
        .map(|(r, press, ..)| (r, press))
        .collect()
}

pub(super) fn draw(surface: &mut Surface<'_>, main: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    if look.board.shelf.is_empty() {
        return draw_empty(surface, ground(main), look);
    }
    let leaf = leaf(&th, main, look.board, &look.snap.ui.updates);
    for (card, at) in &leaf.cards {
        draw_card(surface, *card, *at, look);
    }
    for button in &leaf.turns {
        draw_button(surface, button, look);
    }
    if let Some((r, said)) = &leaf.place {
        let style = th.text(12, th.ink_faint);
        let top = th.text_top(r.y + r.h / 2, 12);
        let _ = paint::text(surface, r.x, top, style, said, r.w);
    }
}

fn draw_empty(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2 - 40);
    // Two boards with nothing on them.
    for y in [cy - 18, cy + 10] {
        for x in (cx - 48..=cx + 48).step_by(8) {
            super::dots::dot(surface, x as f32, y as f32, 1.6, look.live, 0.55);
        }
    }
    for (y, px, ink, text) in [
        (cy + 44, 16, th.ink, "棚にはまだ何もありません"),
        (
            cy + 70,
            13,
            th.ink_soft,
            "Mac の apps/shelf に置いたアプリが、デスクトップを開くとここに並びます。",
        ),
    ] {
        let style = th.text(px, ink);
        let w = paint::measure(text, style).min(r.w);
        let top = th.text_top(y, px);
        let _ = paint::text(surface, cx - w / 2, top, style, text, r.w);
    }
}

fn draw_button(surface: &mut Surface<'_>, (r, press, label, level): &Button, look: &Look<'_>) {
    let touch = look.touch(*press);
    widgets::button(
        surface,
        *r,
        label,
        *level,
        widgets::touch_amount(touch, None, false),
        touch == Touch::Pressed,
    );
    look.focus(surface, *r, *press);
}

/// The sign of a program: the beginning of its name on a color of its own.
fn draw_tile(surface: &mut Surface<'_>, r: ShellRect, name: &str) {
    let th = surface.th;
    let sum = name.bytes().fold(2_166_136_261_u32, |sum, byte| {
        (sum ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    let sum = (sum ^ sum >> 15).wrapping_mul(0x2C1B_3C6D);
    let tone = TONES[(sum >> 13) as usize % TONES.len()];
    paint::fill_round_rect(surface, r, 10, paint::mix(th.card, tone, 0.26), 255);
    paint::stroke_round_rect(surface, r, 10, tone, 120);
    let mut buffer = [0; 4];
    let letter = name.chars().next().unwrap_or('?').encode_utf8(&mut buffer);
    let style = th.text(20, paint::mix(th.ink, tone, 0.35)).semibold();
    let x = r.x + (r.w - paint::measure(letter, style)) / 2;
    let top = th.text_top(r.y + r.h / 2, 20);
    let _ = paint::text(surface, x, top, style, letter, r.w);
}

/// `text` in at most two lines of width `w`.
fn lines(text: &str, w: i32, measure: impl Fn(&str) -> i32) -> (&str, &str) {
    let mut cut = text.len();
    if measure(text) > w {
        let fits = |at: &usize| measure(&text[..*at]) <= w;
        let ends = text.char_indices().map(|(at, _)| at);
        cut = ends.take_while(fits).last().unwrap_or(0);
        // A line does not begin with what closes the one before it.
        if text[cut..].starts_with(['、', '。', '」', '）', 'ー', 'っ', 'ゃ', 'ゅ', 'ょ'])
        {
            cut = text[..cut].char_indices().last().map_or(cut, |(at, _)| at);
        }
    }
    (&text[..cut], text[cut..].trim_start())
}

fn draw_card(surface: &mut Surface<'_>, r: ShellRect, at: usize, look: &Look<'_>) {
    let th = surface.th;
    let offer = &look.board.shelf[at];
    let here = offer.here();
    let newer = matches!(offer.stands, ShellShelfStandV1::Other { newer: true, .. });
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    let (edge, alpha) = if newer {
        (look.live, 150)
    } else {
        (th.line, th.line_alpha.max(28))
    };
    paint::stroke_round_rect(surface, r, th.radius(), edge, alpha);
    let tile = ShellRect {
        x: r.x + INSET,
        y: r.y + INSET,
        w: TILE,
        h: TILE,
    };
    draw_tile(surface, tile, &offer.name);

    let x = tile.right() + 12;
    let mut put = |y: i32, px: u16, ink: Rgb, bold: bool, x: i32, text: &str| {
        let style = th.text(px, ink);
        let style = if bold { style.semibold() } else { style };
        let top = th.text_top(y, px);
        paint::text(surface, x, top, style, text, r.right() - INSET - x)
    };
    put(tile.y + 11, 15, th.ink, true, x, &offer.name);
    let state = match &offer.stands {
        ShellShelfStandV1::Offered => offer.version.clone(),
        ShellShelfStandV1::InUse(_) => format!("{}  入っています", offer.version),
        ShellShelfStandV1::Other { version, .. } if newer => {
            format!("{version} → {}", offer.version)
        }
        ShellShelfStandV1::Other { version, .. } => {
            format!("{version}  入っています（棚は {}）", offer.version)
        }
    };
    let ink = if newer { look.live } else { th.ink_faint };
    let state_x = x + if here && !newer { 16 } else { 0 };
    put(tile.y + 31, 12, ink, false, state_x, &state);
    let style = th.text(13, th.ink_soft);
    // What it does is known of one that is in use: there, what is new.
    let told = offer.news.as_ref().filter(|_| newer);
    let (one, two) = lines(told.unwrap_or(&offer.about), r.w - INSET * 2, |text| {
        paint::measure(text, style)
    });
    put(tile.bottom() + 17, 13, th.ink_soft, false, r.x + INSET, one);
    put(tile.bottom() + 35, 13, th.ink_soft, false, r.x + INSET, two);
    if here && !newer {
        let (cx, cy) = (x as f32 + 5.0, (tile.y + 31) as f32);
        for (a, b) in [((-4.0, 0.0), (-1.0, 3.0)), ((-1.0, 3.0), (4.5, -3.5))] {
            let ends = ((cx + a.0, cy + a.1), (cx + b.0, cy + b.1));
            paint::line(surface, ends.0, ends.1, 1.7, th.ok, 255);
        }
    }
    let buttons = buttons(&th, r, offer, at);
    let left = buttons.last().map_or(r.right(), |(b, ..)| b.x) - 8;
    // All of the signs, or none: two of the three would say something else.
    if let Some(reach) = offer.reach
        && r.x + INSET + REACH_W * PLACES.len() as i32 <= left
    {
        let cy = r.bottom() - INSET + 2 - BUTTON_H / 2;
        for (at, ((icon, _), reach)) in (0..).zip(PLACES.into_iter().zip(reach)) {
            let cx = r.x + INSET + REACH_W * at + REACH_W / 2;
            draw_reach(surface, icon, cx, cy, reach, look.live);
        }
    }
    for button in &buttons {
        draw_button(surface, button, look);
    }
}
