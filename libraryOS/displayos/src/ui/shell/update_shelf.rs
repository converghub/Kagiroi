//! The shelf, the other page of the updates view: what lies on the disk to be
//! chosen from. The one that is chosen stands on a stage, large, with what it
//! is for, how far it reaches and what can be done with it. Under the stage
//! lies everything there is, lit in its own colors where it is in use, and
//! under that are the save points the choice can be taken back to.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::dots;
use super::super::layout::ShellRect;
use super::super::motion;
use super::super::paint::{self, Rgb, Surface};
use super::super::theme::ShellThemeV1;
use super::super::update_art::{self as art, Face, Show, Way};
use super::super::update_board::{
    ShellReachV1, ShellShelfItemV1, ShellShelfStandV1, ShellUpdatesV1,
};
use super::super::widgets::{self, ButtonLevel, Touch};
use super::{Look, PAD, PLACES, ShellUpdatesPressV1, ShellUpdatesUiV1, points};

const GAP: i32 = 18;
/// The cards of what there is.
const CARD_MIN_W: i32 = 92;
const CARD_MAX_W: i32 = 236;
const CARD_GAP: i32 = 10;
const CARD_RADIUS: i32 = 12;
const CARD_FOOT: i32 = 36;
/// The line over the cards: how many are in use, and the keys.
const HEAD_H: i32 = 34;
const STAGE_MIN_H: i32 = 190;
const BUTTON_H: i32 = 40;
/// How far the light around the main button reaches, and how much lower
/// than the button it lies.
const HALO: i32 = 16;
const HALO_DROP: i32 = 5;
const REACH_H: i32 = 52;
/// Room of a grain, on the stage and on a card.
const STAGE_PITCH: f32 = 2.4;
const CARD_PITCH: f32 = 2.2;

pub(super) type Button = (ShellRect, ShellUpdatesPressV1, &'static str, ButtonLevel);

/// Where the parts of the page stand.
struct Plan {
    /// The sheet everything lies on.
    page: ShellRect,
    stage: ShellRect,
    head: ShellRect,
    /// The cards of the leaf, and which of the shelf each is.
    cards: Vec<(ShellRect, usize)>,
    turns: Vec<Button>,
    points: ShellRect,
    /// The one on the stage.
    chosen: usize,
}

/// The part of the work area under the title.
fn ground(main: ShellRect) -> ShellRect {
    let y = main.y + 58;
    ShellRect {
        x: main.x + PAD,
        y,
        w: main.w - PAD * 2,
        h: main.bottom() - PAD - y,
    }
}

const fn card_h(w: i32) -> i32 {
    w * 9 / 16 + CARD_FOOT + 6
}

/// The one shown before a person has chosen: what has a new version, or the
/// first there is.
fn first_choice(board: &ShellUpdatesV1, among: core::ops::Range<usize>) -> usize {
    let newer = |at: &usize| is_newer(&board.shelf[*at]);
    among.clone().find(newer).unwrap_or(among.start)
}

const fn is_newer(offer: &ShellShelfItemV1) -> bool {
    matches!(offer.stands, ShellShelfStandV1::Other { newer: true, .. })
}

/// Lays the page out. The shelf is not empty.
fn plan(th: &ShellThemeV1, main: ShellRect, board: &ShellUpdatesV1, ui: &ShellUpdatesUiV1) -> Plan {
    let r = ground(main);
    let count = board.shelf.len();
    let fits = ((r.w + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).max(1);
    let across = fits.min(count.max(1) as i32);
    let w = ((r.w - CARD_GAP * (across - 1)) / across).min(CARD_MAX_W);
    let h = card_h(w);
    // The save points go first where there is no room for everything.
    let points_h = points::height(false);
    let least = STAGE_MIN_H + HEAD_H + h + GAP * 2;
    let with_points = r.h >= least + points_h + GAP;
    let foot = if with_points { points_h + GAP } else { 0 };
    let room = (r.h - foot - HEAD_H - GAP - STAGE_MIN_H).min((r.h - foot) * 46 / 100);
    let rows = ((room + CARD_GAP) / (h + CARD_GAP)).max(1);
    let rows = rows.min((count as i32 + across - 1) / across).max(1);
    let each = (across * rows) as usize;
    let leaves = count.div_ceil(each).max(1);
    let leaf = usize::from(ui.leaf).min(leaves - 1);
    let shown = leaf * each..count.min((leaf + 1) * each);
    let cards_h = rows * (h + CARD_GAP) - CARD_GAP;
    let cards_y = r.bottom() - foot - cards_h;
    let cards = shown
        .clone()
        .zip(0..)
        .map(|(offer, place)| {
            let card = ShellRect {
                x: r.x + place % across * (w + CARD_GAP),
                y: cards_y + place / across * (h + CARD_GAP),
                w,
                h,
            };
            (card, offer)
        })
        .collect();
    let head = ShellRect {
        y: cards_y - HEAD_H,
        h: HEAD_H,
        ..r
    };
    let mut turns = Vec::new();
    let mut right = r.right();
    for (to, label) in [(leaf + 1, "次へ"), (leaf.wrapping_sub(1), "前へ")] {
        if to < leaves && leaves > 1 {
            let w = widgets::button_width(th, label);
            let place = ShellRect {
                x: right - w,
                y: head.y,
                w,
                h: HEAD_H - 6,
            };
            let press = ShellUpdatesPressV1::Leaf(to as u8);
            turns.push((place, press, label, ButtonLevel::Normal));
            right -= w + 8;
        }
    }
    turns.reverse();
    let picked = ui.pick.map(usize::from).filter(|at| shown.contains(at));
    Plan {
        page: main,
        stage: ShellRect {
            h: head.y - GAP - r.y,
            ..r
        },
        head,
        cards,
        turns,
        points: if with_points {
            ShellRect {
                y: r.bottom() - points_h,
                h: points_h,
                ..r
            }
        } else {
            ShellRect::EMPTY
        },
        chosen: picked.unwrap_or_else(|| first_choice(board, shown)),
    }
}

/// The one on the stage; none while the shelf is empty.
pub(super) fn chosen(
    th: &ShellThemeV1,
    main: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Option<usize> {
    (!board.shelf.is_empty()).then(|| plan(th, main, board, ui).chosen)
}

/// What can be done with one of the shelf, the foremost first.
fn deeds(
    offer: &ShellShelfItemV1,
    at: usize,
) -> Vec<(ShellUpdatesPressV1, &'static str, ButtonLevel)> {
    use ButtonLevel::{Normal, Primary, Quiet};
    use ShellUpdatesPressV1::{Put, Start, Take};
    let open = |level| {
        let start = (Start(at as u16), "開く", level);
        offer.opens.as_ref().map(|_| start)
    };
    let mut out = Vec::new();
    match &offer.stands {
        ShellShelfStandV1::Offered => out.push((Put(offer.mark), "入れる", Primary)),
        ShellShelfStandV1::InUse(mark) => {
            out.extend(open(Primary));
            out.push((Take(*mark), "外す", Quiet));
        }
        ShellShelfStandV1::Other {
            newer: true, mark, ..
        } => {
            out.push((Put(offer.mark), "新しくする", Primary));
            out.extend(open(Normal));
            out.push((Take(*mark), "外す", Quiet));
        }
        ShellShelfStandV1::Other { mark, .. } => {
            out.extend(open(Primary));
            out.push((Put(offer.mark), "棚の版にする", Normal));
            out.push((Take(*mark), "外す", Quiet));
        }
    }
    out
}

/// The foremost thing to do with one of the shelf: its Enter key.
pub(super) fn foremost(board: &ShellUpdatesV1, at: usize) -> Option<ShellUpdatesPressV1> {
    let offer = board.shelf.get(at)?;
    deeds(offer, at).first().map(|(press, ..)| *press)
}

/// The words of the stage: how large, and where each line stands.
struct Words {
    art: ShellRect,
    x: i32,
    w: i32,
    state_y: i32,
    name_y: i32,
    name_px: u16,
    about: [String; 2],
    about_y: i32,
    reach: Option<ShellRect>,
    buttons: Vec<Button>,
}

fn words(th: &ShellThemeV1, stage: ShellRect, offer: &ShellShelfItemV1, at: usize) -> Words {
    let wide = stage.w >= 620;
    let art_w = if wide {
        (stage.w * 48 / 100).min(stage.h * 19 / 10)
    } else {
        stage.w * 40 / 100
    };
    let art = ShellRect {
        x: stage.x,
        y: stage.y,
        w: art_w,
        h: stage.h,
    };
    let x = art.right() + if wide { 18 } else { 8 };
    let w = (stage.right() - 28 - x).min(620);
    let tall = stage.h >= 300;
    let name_px = if tall && w >= 380 { 40 } else { 26 };
    // What it does is known of one that is in use: there, what is new.
    let told = offer.news.as_ref().filter(|_| is_newer(offer));
    let style = th.text(15, th.ink_soft);
    let (one, two) = lines(told.unwrap_or(&offer.about), w, |text| {
        paint::measure(text, style)
    });
    let about = [String::from(one), String::from(two)];
    let about_h = if about[1].is_empty() { 22 } else { 44 };
    let gaps = if tall { [20, 16, 24] } else { [8, 8, 12] };
    let reach_h = if offer.reach.is_some() && stage.h >= 236 {
        REACH_H
    } else {
        0
    };
    let name_h = i32::from(name_px) + 8;
    let whole = 24
        + gaps[0] / 2
        + name_h
        + gaps[1] / 2
        + about_h
        + if reach_h > 0 { gaps[1] + reach_h } else { 0 }
        + gaps[2]
        + BUTTON_H;
    let mut y = stage.y + (stage.h - whole) / 2;
    let state_y = y + 12;
    y += 24 + gaps[0] / 2;
    let name_y = y + name_h / 2;
    y += name_h + gaps[1] / 2;
    let about_y = y + 11;
    y += about_h;
    let reach = (reach_h > 0).then(|| {
        y += gaps[1];
        let r = ShellRect {
            x,
            y,
            w: w.min(456),
            h: reach_h,
        };
        y += reach_h;
        r
    });
    y += gaps[2];
    let mut left = x;
    let buttons = deeds(offer, at)
        .into_iter()
        .map(|(press, label, level)| {
            let least = if level == ButtonLevel::Primary {
                132
            } else {
                0
            };
            let w = (paint::measure(label, th.text(15, th.ink)) + 36).max(least);
            let r = ShellRect {
                x: left,
                y,
                w,
                h: BUTTON_H,
            };
            left += w + 8;
            (r, press, label, level)
        })
        .filter(|(r, ..)| r.right() <= stage.right() - 10)
        .collect();
    Words {
        art,
        x,
        w,
        state_y,
        name_y,
        name_px,
        about,
        about_y,
        reach,
        buttons,
    }
}

/// Every part of the page that acts, in the order of the Tab key.
pub(super) fn presses(
    th: &ShellThemeV1,
    main: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Vec<(ShellRect, ShellUpdatesPressV1)> {
    if board.shelf.is_empty() {
        return Vec::new();
    }
    let plan = plan(th, main, board, ui);
    let mut out: Vec<(ShellRect, ShellUpdatesPressV1)> = plan
        .cards
        .iter()
        .map(|(r, at)| (*r, ShellUpdatesPressV1::Pick(*at as u16)))
        .collect();
    // While another state is looked at, the stage shows it and does nothing.
    if ui.at.is_none() {
        let words = words(th, plan.stage, &board.shelf[plan.chosen], plan.chosen);
        out.extend(words.buttons.iter().map(|(r, press, ..)| (*r, *press)));
    }
    out.extend(plan.turns.iter().map(|(r, press, ..)| (*r, *press)));
    out.extend(points::presses(th, plan.points, board, ui));
    out
}

// ---- drawing ----------------------------------------------------------------------

/// Whether one of the shelf is lit: in use now, or in the state looked at.
fn lit(board: &ShellUpdatesV1, at: Option<(bool, u64)>, offer: &ShellShelfItemV1) -> bool {
    match at.and_then(|(own, number)| board.moment(own, number)) {
        Some(moment) if moment.own && !moment.now => {
            moment.holds.iter().any(|name| *name == offer.name)
        }
        _ => offer.here(),
    }
}

fn face<'a>(look: &Look<'a>, looked: Option<(bool, u64)>, at: usize) -> Option<Face<'a>> {
    let offer = look.board.shelf.get(at)?;
    Some(Face {
        picture: &offer.picture,
        light: if lit(look.board, looked, offer) {
            1.0
        } else {
            0.0
        },
    })
}

/// How the light of one of the shelf changes just now.
fn change<'a>(look: &Look<'a>, at: usize) -> Option<(Face<'a>, Way, f32)> {
    let ui = &look.snap.ui.updates;
    let now = face(look, ui.at, at)?;
    if let Some((name, t)) = look.turned
        && name == look.board.shelf[at].name
    {
        let before = Face {
            light: 1.0 - now.light,
            ..now
        };
        return Some((before, Way::Rise, t));
    }
    let before = face(look, ui.was.at, at)?;
    (look.moved < 1.0 && before.light != now.light).then_some((before, Way::Rise, look.moved))
}

pub(super) fn draw(surface: &mut Surface<'_>, main: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    if look.board.shelf.is_empty() {
        return draw_empty(surface, ground(main), look);
    }
    let ui = &look.snap.ui.updates;
    let plan = plan(&th, main, look.board, ui);
    let center = draw_stage(surface, &plan, look);
    draw_head(surface, &plan, look);
    for (card, at) in &plan.cards {
        draw_card(surface, *card, *at, *at == plan.chosen, look);
    }
    points::draw(surface, plan.points, look);
    draw_arrival(surface, &plan, center, look);
}

/// The stage. Gives the middle of the picture on it.
fn draw_stage(surface: &mut Surface<'_>, plan: &Plan, look: &Look<'_>) -> (f32, f32) {
    let th = surface.th;
    let r = plan.stage;
    let at = plan.chosen;
    let offer = &look.board.shelf[at];
    let ui = &look.snap.ui.updates;
    let words = words(&th, r, offer, at);
    let picture = ShellRect {
        x: words.art.x + 26,
        y: words.art.y + 20,
        w: words.art.w - 40,
        h: words.art.h - 40 - words.art.h / 12,
    };
    let now = Face {
        picture: &offer.picture,
        light: if lit(look.board, ui.at, offer) {
            1.0
        } else {
            0.0
        },
    };
    let before = change(look, at).or_else(|| {
        let was = ui.was.pick.map_or(at, usize::from);
        let before = face(look, ui.was.at, was)?;
        let side = if was < at { 1.0 } else { -1.0 };
        (look.moved < 1.0 && was != at).then_some((before, Way::Across(side), look.moved))
    });
    let mut tone = offer.picture.tone();
    if let Some((before, Way::Across(_), t)) = before {
        tone = paint::mix(before.picture.tone(), tone, t);
    }
    let (cx, cy) = (
        picture.x as f32 + picture.w as f32 / 2.0,
        picture.y as f32 + picture.h as f32 / 2.0,
    );
    let foot = r.bottom() as f32 - r.h as f32 * 0.15;
    let dark = th.dark();
    let light = now.light;

    let shine = if dark { 1.0 } else { 0.62 };
    // The stage is its light: it lies on the page itself, and has gone out
    // before it comes to a corner of it.
    let page = plan.page;
    let corner = libm::hypotf(cx - page.x as f32, cy - page.y as f32);
    surface.inside(page, |surface| {
        let wide = picture.w as f32;
        let strength = shine * (0.17 + 0.15 * light);
        let reach = f32::min(wide * 0.78, corner - 4.0);
        dots::glow(surface, page, cx, cy, reach, tone, strength);
        dots::glow(surface, page, cx, foot, wide * 0.5, tone, strength * 0.9);
        draw_podium(surface, (cx, foot), wide, tone, false, look);
        let show = Show {
            face: now,
            from: before,
            pitch: (picture.w as f32 / 196.0).max(STAGE_PITCH),
            strength: 1.0,
        };
        art::draw(surface, picture, &show);
        draw_podium(surface, (cx, foot), wide, tone, true, look);
    });
    draw_words(surface, page, &words, offer, look);
    (cx, cy)
}

pub(super) fn inner(r: ShellRect, by: i32) -> ShellRect {
    ShellRect {
        x: r.x + by,
        y: r.y + by,
        w: r.w - by * 2,
        h: r.h - by * 2,
    }
}

/// Rings of grains on the floor under the picture; `near` draws the half in
/// front of it. While something goes in or out, a light runs round them.
fn draw_podium(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    wide: f32,
    tone: Rgb,
    near: bool,
    look: &Look<'_>,
) {
    let th = surface.th;
    let hot = th.hot();
    let turn = look.ms % motion::BAND_MS;
    let turn = turn as f32 / motion::BAND_MS as f32;
    // A ring that runs outward when something came in.
    let ring = look
        .turned
        .map_or(-1.0, |(_, t)| dots::out_expo(t * 1.3) * 1.25);
    for (at, share) in (0..).zip([0.30_f32, 0.38, 0.46]) {
        let (rx, ry) = (wide * share, wide * share * 0.17);
        let count = (rx * core::f32::consts::TAU / 7.0) as i32;
        for dot in 0..count {
            let way = (dot as f32 + 0.5 * at as f32) / count as f32;
            let angle = way * core::f32::consts::TAU;
            let depth = libm::sinf(angle);
            if (depth >= 0.0) != near {
                continue;
            }
            let (x, y) = (cx + libm::cosf(angle) * rx, cy + depth * ry);
            let mut strength = 0.20 + 0.32 * (depth + 1.0) / 2.0 - at as f32 * 0.07;
            let mut radius = 0.9 + 0.5 * (depth + 1.0) / 2.0;
            let mut color = paint::mix(th.ink_faint, tone, 0.75);
            let mut warm = 0.0;
            if look.board.working {
                let behind = (turn * if at == 1 { -1.0 } else { 1.0 } - way).rem_euclid_one();
                warm = (1.0 - behind * 2.6).max(0.0);
            }
            if ring > 0.0 {
                warm = f32::max(warm, 1.0 - libm::fabsf(ring - share * 2.0) * 5.0);
            }
            if warm > 0.0 {
                color = paint::mix(color, hot, warm);
                strength += warm * 0.75;
                radius += warm * 0.9;
            }
            paint::fill_circle(
                surface,
                x,
                y,
                radius,
                color,
                (strength.clamp(0.0, 1.0) * 255.0) as u8,
            );
        }
    }
}

trait Turns {
    fn rem_euclid_one(self) -> Self;
}

impl Turns for f32 {
    /// The part of a turn after its whole ones.
    fn rem_euclid_one(self) -> Self {
        self - libm::floorf(self)
    }
}

fn draw_words(
    surface: &mut Surface<'_>,
    stage: ShellRect,
    words: &Words,
    offer: &ShellShelfItemV1,
    look: &Look<'_>,
) {
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    let newer = is_newer(offer);
    let looked = ui
        .at
        .and_then(|(own, number)| look.board.moment(own, number));
    let looked = looked.filter(|moment| moment.own && !moment.now);
    let lit = lit(look.board, ui.at, offer);
    let (state, color) = match (&offer.stands, looked) {
        (_, Some(_)) if lit => (String::from("この時点では入っています"), look.live),
        (_, Some(_)) => (String::from("この時点では入っていません"), th.ink_faint),
        _ if look.board.working => (String::from("切り替えています"), look.live),
        (ShellShelfStandV1::Offered, _) => (
            format!("{}  まだ入っていません", offer.version),
            th.ink_soft,
        ),
        (ShellShelfStandV1::InUse(_), _) => (format!("{}  入っています", offer.version), th.ok),
        (ShellShelfStandV1::Other { version, .. }, _) if newer => (
            format!("{version} → {}  新しい版", offer.version),
            look.live,
        ),
        (ShellShelfStandV1::Other { version, .. }, _) => (
            format!("{version}  入っています（棚は {}）", offer.version),
            th.ok,
        ),
    };
    let style = th.text(13, color);
    let r = ShellRect {
        x: words.x,
        y: words.state_y - 12,
        w: (paint::measure(&state, style) + 34).min(words.w),
        h: 24,
    };
    paint::fill_round_rect(surface, r, 12, color, 34);
    widgets::outline(surface, r, 12);
    draw_state(
        surface,
        ((r.x + 14) as f32, words.state_y as f32),
        color,
        lit,
        newer && looked.is_none(),
    );
    let top = th.text_top(words.state_y, 13);
    let _ = paint::text(surface, r.x + 24, top, style, &state, r.w - 30);

    let mut px = words.name_px;
    while px > 18 && paint::measure(&offer.name, th.text(px, th.ink).semibold()) > words.w {
        px -= 2;
    }
    let _ = paint::text(
        surface,
        words.x - 1,
        th.text_top(words.name_y, px),
        th.text(px, th.ink).semibold(),
        &offer.name,
        words.w,
    );
    for (line, y) in words.about.iter().zip([words.about_y, words.about_y + 22]) {
        let top = th.text_top(y, 15);
        let _ = paint::text(
            surface,
            words.x,
            top,
            th.text(15, th.ink_soft),
            line,
            words.w,
        );
    }
    if let (Some(r), Some(reach)) = (words.reach, offer.reach) {
        draw_reach(surface, r, reach, look.live);
    }
    if looked.is_some() {
        return;
    }
    for button in &words.buttons {
        draw_button(surface, button, offer.picture.tone(), look);
    }
    // What stands behind every one of them.
    let last = words.buttons.last().map_or(words.x, |(b, ..)| b.right());
    if let Some((b, ..)) = words.buttons.first() {
        let y = b.bottom() + 22;
        if y + 8 < stage.bottom() - 12 && last > words.x {
            let top = th.text_top(y, 12);
            let said = "あとから前のセーブポイントに戻せます";
            let _ = paint::text(
                surface,
                words.x,
                top,
                th.text(12, th.ink_faint),
                said,
                words.w,
            );
        }
    }
}

/// The sign of how one of the shelf stands: in use, newer, or not in use.
fn draw_state(surface: &mut Surface<'_>, (x, y): (f32, f32), color: Rgb, here: bool, newer: bool) {
    let strokes: &[[(f32, f32); 2]] = if newer {
        &[
            [(0.0, 4.0), (0.0, -4.0)],
            [(-3.5, -0.5), (0.0, -4.0)],
            [(3.5, -0.5), (0.0, -4.0)],
        ]
    } else if here {
        &[[(-4.0, 0.0), (-1.0, 3.0)], [(-1.0, 3.0), (4.5, -3.5)]]
    } else {
        paint::ring(surface, x, y, 3.4, 1.4, color, 255);
        return;
    };
    for [a, b] in strokes {
        let ends = ((x + a.0, y + a.1), (x + b.0, y + b.1));
        paint::line(surface, ends.0, ends.1, 1.7, color, 255);
    }
}

/// How far it reaches into each place: a word, and a meter of two.
fn draw_reach(surface: &mut Surface<'_>, r: ShellRect, reach: [ShellReachV1; 3], live: Rgb) {
    let th = surface.th;
    let w = (r.w - 16) / 3;
    for (at, ((icon, name), reach)) in (0..).zip(PLACES.into_iter().zip(reach)) {
        let (word, level) = match reach {
            ShellReachV1::Hidden => ("見えない", 0),
            ShellReachV1::Look => ("読むだけ", 1),
            ShellReachV1::Change => ("読み書き", 2),
        };
        let cell = ShellRect {
            x: r.x + at * (w + 8),
            w,
            ..r
        };
        let ink = if level == 0 { th.ink_faint } else { th.ink };
        paint::fill_round_rect(surface, cell, 10, th.line, if level == 0 { 10 } else { 20 });
        widgets::outline(surface, cell, 10);
        let wide = w >= 118;
        let x = cell.x + if wide { 36 } else { 10 };
        if wide {
            widgets::icon(surface, icon, cell.x + 20, cell.y + 20, ink);
        }
        let room = cell.right() - 8 - x;
        let top = th.text_top(cell.y + 14, 11);
        let _ = paint::text(surface, x, top, th.text(11, th.ink_faint), name, room);
        let top = th.text_top(cell.y + 31, 13);
        let _ = paint::text(surface, x, top, th.text(13, ink), word, room);
        for part in 0..2 {
            let half = (w - 20 - 4) / 2;
            let bar = ShellRect {
                x: cell.x + 10 + part * (half + 4),
                y: cell.bottom() - 6,
                w: half,
                h: 2,
            };
            if part < level {
                paint::fill_rect(surface, bar, live);
            } else {
                paint::blend_rect(surface, bar, th.line, 26);
            }
        }
    }
}

/// A button of the stage; the main one lies in light of the color `tone`.
pub(super) fn draw_button(
    surface: &mut Surface<'_>,
    (r, press, label, level): &Button,
    tone: Rgb,
    look: &Look<'_>,
) {
    let th = surface.th;
    let touch = look.touch(*press);
    let pressed = touch == Touch::Pressed;
    let near = touch != Touch::Rest || look.snap.ui.updates.focus == Some(*press);
    let r = ShellRect {
        y: r.y + i32::from(pressed),
        ..*r
    };
    let style = |ink| th.text(15, ink).semibold();
    let ink = if *level == ButtonLevel::Primary {
        // Its own light lies around it, a little lower than it stands, and
        // is gone out at the end of its reach.
        let layer = if near { 15 } else { 9 };
        for grow in (1..=HALO / 2).rev().map(|at| at * 2) {
            let around = ShellRect {
                x: r.x - grow,
                y: r.y - grow + HALO_DROP,
                w: r.w + grow * 2,
                h: r.h + grow * 2,
            };
            paint::fill_round_rect(surface, around, 10 + grow, tone, layer);
        }
        let face = if near {
            th.ink
        } else {
            paint::mix(th.ink, tone, 0.10)
        };
        paint::fill_round_rect(surface, r, 10, face, 255);
        th.card
    } else {
        if *level == ButtonLevel::Normal || near {
            let face = if near { 34 } else { 22 };
            paint::fill_round_rect(surface, r, 10, th.line, face + touch.wash());
            widgets::outline(surface, r, 10);
        }
        if near { th.ink } else { th.ink_soft }
    };
    let w = paint::measure(label, style(ink));
    let top = th.text_top(r.y + r.h / 2, 15);
    let _ = paint::text(surface, r.x + (r.w - w) / 2, top, style(ink), label, r.w);
    look.focus(surface, r, *press);
}

/// The line over the cards: how much of the shelf is in use, and the keys.
fn draw_head(surface: &mut Surface<'_>, plan: &Plan, look: &Look<'_>) {
    let th = surface.th;
    let r = plan.head;
    let cy = r.y + (HEAD_H - 6) / 2;
    let ui = &look.snap.ui.updates;
    let shelf = &look.board.shelf;
    let here = shelf.iter().filter(|o| lit(look.board, ui.at, o)).count();
    let mut x = r.x;
    x += paint::text(
        surface,
        x,
        th.text_top(cy, 13),
        th.text(13, th.ink).semibold(),
        "もちもの",
        r.w,
    ) + 14;
    let style = th.text(20, th.ink).semibold();
    x += paint::text(
        surface,
        x,
        th.text_top(cy, 20),
        style,
        &format!("{here}"),
        60,
    ) + 6;
    let count = format!("/ {}", shelf.len());
    let style = th.text(13, th.ink_faint);
    x += paint::text(surface, x, th.text_top(cy + 2, 13), style, &count, 60) + 16;
    // A bar with a part for each, lit where it is in use.
    let keys = keys_width(&th);
    let right = plan.turns.first().map_or(r.right(), |(b, ..)| b.x - 12);
    let room = (right - keys - 24 - x).min(260);
    let each = room / shelf.len().max(1) as i32;
    if each >= 5 {
        for (at, offer) in (0..).zip(shelf) {
            let part = ShellRect {
                x: x + at * each,
                y: cy - 2,
                w: each - 3,
                h: 4,
            };
            if lit(look.board, ui.at, offer) {
                let color = paint::mix(offer.picture.tone(), th.ink, 0.12);
                paint::fill_round_rect(surface, part, 2, color, 255);
            } else {
                paint::fill_round_rect(surface, part, 2, th.line, 34);
            }
        }
    }
    for button in &plan.turns {
        let (b, press, label, level) = button;
        let touch = look.touch(*press);
        let lit = widgets::touch_amount(touch, None, false);
        widgets::button(surface, *b, label, *level, lit, touch == Touch::Pressed);
        look.focus(surface, *b, *press);
    }
    if right - keys > x {
        draw_keys(surface, right, cy);
    }
}

/// The keys of the page, as they are printed on a keyboard.
const KEYS: [(&str, &str); 3] = [("← →", "えらぶ"), ("Enter", "きめる"), ("Esc", "もどる")];

fn keys_width(th: &ShellThemeV1) -> i32 {
    let one = |(key, word): (&str, &str)| {
        widgets::key_cap_width_in(th, key) + 6 + paint::measure(word, th.text(12, th.ink)) + 16
    };
    KEYS.into_iter().map(one).sum::<i32>() - 16
}

fn draw_keys(surface: &mut Surface<'_>, mut right: i32, cy: i32) {
    let th = surface.th;
    let style = th.text(12, th.ink_faint);
    for (key, word) in KEYS.into_iter().rev() {
        let w = paint::measure(word, style);
        right -= w;
        let _ = paint::text(surface, right, th.text_top(cy, 12), style, word, w + 4);
        right -= 6;
        right -= widgets::key_cap(surface, right, cy, key) + 16;
    }
}

fn draw_card(surface: &mut Surface<'_>, r: ShellRect, at: usize, chosen: bool, look: &Look<'_>) {
    let th = surface.th;
    let offer = &look.board.shelf[at];
    let ui = &look.snap.ui.updates;
    let press = ShellUpdatesPressV1::Pick(at as u16);
    let touch = look.touch(press);
    let newer = is_newer(offer) && ui.at.is_none();
    let tone = offer.picture.tone();
    let light = lit(look.board, ui.at, offer);
    let shine = if th.dark() { 1.0 } else { 0.6 };
    paint::fill_round_rect(surface, r, CARD_RADIUS, th.card, 255);
    if touch != Touch::Rest {
        paint::fill_round_rect(surface, r, CARD_RADIUS, th.line, touch.wash() / 2);
    }
    let picture = ShellRect {
        x: r.x + 10,
        y: r.y + 10,
        w: r.w - 20,
        h: r.h - CARD_FOOT - 12,
    };
    surface.inside(inner(r, 1), |surface| {
        let (cx, cy) = (
            (picture.x + picture.w / 2) as f32,
            (picture.y + picture.h / 2) as f32,
        );
        let strength = match (light, chosen || touch != Touch::Rest) {
            (true, true) => 0.34,
            (true, false) => 0.20,
            (false, true) => 0.16,
            (false, false) => 0.0,
        };
        dots::glow(
            surface,
            r,
            cx,
            cy,
            r.w as f32 * 0.62,
            tone,
            strength * shine,
        );
        let show = Show {
            face: Face {
                picture: &offer.picture,
                light: if light { 1.0 } else { 0.0 },
            },
            from: change(look, at),
            pitch: CARD_PITCH,
            strength: if light || chosen || touch != Touch::Rest {
                1.0
            } else {
                0.8
            },
        };
        art::draw(surface, picture, &show);
    });
    if chosen {
        // The light goes over from the card that was chosen before.
        let arrived = if ui.was.pick == ui.pick {
            1.0
        } else {
            motion::ease_out(look.moved)
        };
        // One line of light, brighter while the keyboard is here.
        let color = if ui.focus == Some(press) {
            paint::mix(tone, th.ink, 0.6)
        } else {
            paint::mix(tone, th.ink, if th.dark() { 0.0 } else { 0.3 })
        };
        let alpha = (60.0 + 195.0 * arrived) as u8;
        paint::stroke_round_rect(surface, r, CARD_RADIUS, color, alpha);
        paint::stroke_round_rect(surface, inner(r, 1), CARD_RADIUS - 1, color, alpha);
    } else {
        widgets::outline(surface, r, CARD_RADIUS);
    }
    let cy = r.bottom() - CARD_FOOT / 2 + 1;
    let ink = if chosen || light { th.ink } else { th.ink_soft };
    let style = th.text(13, ink);
    let style = if chosen { style.semibold() } else { style };
    let top = th.text_top(cy, 13);
    let _ = paint::text(surface, r.x + 12, top, style, &offer.name, r.w - 40);
    let color = if newer {
        look.live
    } else if light {
        th.ok
    } else {
        th.ink_faint
    };
    let sign = ((r.right() - 16) as f32, cy as f32);
    draw_state(surface, sign, color, light, newer);
}

/// What came in leaves the stage as grains, which make the new save point.
fn draw_arrival(surface: &mut Surface<'_>, plan: &Plan, (cx, cy): (f32, f32), look: &Look<'_>) {
    const GRAINS: i32 = 180;
    let Some((name, t)) = look.turned else {
        return;
    };
    let offer = &look.board.shelf[plan.chosen];
    let Some(to) = points::now_spot(plan.points, look.board) else {
        return;
    };
    if plan.points.is_empty() || offer.name != name || !offer.here() {
        return;
    }
    let hot = surface.th.hot();
    let tone = offer.picture.tone();
    let wide = plan.stage.h as f32 * 0.34;
    for at in 0..GRAINS {
        let (a, b) = (dots::hash(at, 11), dots::hash(at, 23));
        let own = dots::seg(t, 0.18 + a * 0.36, 0.58 + a * 0.36);
        if own <= 0.0 || own >= 1.0 {
            continue;
        }
        let angle = b * core::f32::consts::TAU;
        let from = (
            cx + libm::cosf(angle) * wide * (0.4 + a),
            cy + libm::sinf(angle) * wide * 0.6 * (0.4 + a),
        );
        let bend = ((b - 0.5) * 260.0, -60.0 - a * 90.0);
        let e = dots::in_out(own);
        let (x, y) = dots::flight(from, to, bend, e);
        let show = dots::seg(own, 0.0, 0.12) * (1.0 - dots::seg(own, 0.94, 1.0));
        let color = paint::mix(tone, hot, 0.25 + e * 0.6);
        paint::fill_circle(surface, x, y, 2.3 - e * 1.1, color, (show * 255.0) as u8);
    }
}

fn draw_empty(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    let th = surface.th;
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2 - 40);
    // Two boards with nothing on them.
    for y in [cy - 18, cy + 10] {
        for x in (cx - 48..=cx + 48).step_by(8) {
            dots::dot(surface, x as f32, y as f32, 1.6, look.live, 0.55);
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
