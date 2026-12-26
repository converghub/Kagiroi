//! What reaches the system, and what lives in it, seen from the city.
//!
//! An update that waits is a shaft of light that comes down on the tower it
//! is for. One that goes in climbs the tower in rings, and while it is on
//! trial one ring closes with the time that is left. What did not work burns
//! red at the foot. A plate says it in words and leads to the updates view.
//! A visited tower hangs out what lives in it, and a press opens it.
//!
//! All of it is read from the board of that view (`updates.rs`). Nothing here
//! puts an update in: that takes the view, where its rights are listed.
extern crate alloc;

use super::super::super::{
    ShellHitV1, ShellRect, ShellSnapshotV1,
    paint::{self, Rgb, Surface},
    update_board::{
        ShellPackageStateV1 as State, ShellPackageV1, ShellStoreyV1 as Storey, ShellUpdatesV1,
    },
    updates::with_board,
};
use super::super::{
    Action, Navigation, World,
    camera::Camera,
    hud::Hud,
    mesh::{Mesh, V3},
};
use super::{CYAN, GOLD, LIGHT};
use alloc::{format, string::String, vec::Vec};
use core::f32::consts::TAU;

const ROSE: Rgb = [255, 104, 116];

/// The districts of the Nexus that stand for the storeys of the updates view:
/// the Kernel, DisplayOS, and LinuxLibOS, which runs programs and services.
const fn tower(storey: Storey) -> u8 {
    match storey {
        Storey::Kernel => 0,
        Storey::Desktop => 2,
        Storey::Programs | Storey::Services => 8,
    }
}
const TOWERS: [u8; 3] = [0, 2, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Light {
    /// It waits for the person's word.
    Waits,
    /// It goes in: so many thousandths of it, when that is known.
    Enters(Option<u16>),
    /// So many milliseconds until it stays; 0 when that is not known.
    Trial(u64),
    /// Something did not work, or can not go in.
    Dark,
}

impl Light {
    const fn color(self) -> Rgb {
        match self {
            Self::Waits => GOLD,
            Self::Enters(_) | Self::Trial(_) => CYAN,
            Self::Dark => ROSE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Sign {
    tower: u8,
    light: Light,
    title: String,
    /// What it is about: "メモ 1.2".
    of: String,
}

/// What there is to say at `at`: the thing under way before the thing that
/// waits, and both before what went wrong some time ago.
fn sign(board: &ShellUpdatesV1, now_ms: u64, at: u8) -> Option<Sign> {
    let of = |package: &ShellPackageV1| format!("{} {}", package.name, package.version);
    let mut dark = None;
    let mut trial = None;
    for package in board.packages.iter().filter(|p| tower(p.storey) == at) {
        let say = |light, title: String| {
            Some(Sign {
                tower: at,
                light,
                title,
                of: of(package),
            })
        };
        match &package.state {
            State::Arrives(done) => {
                return say(
                    Light::Enters(Some((*done).min(1000))),
                    format!("入れています {}%", (*done).min(1000) / 10),
                );
            }
            State::Trial(until) if trial.is_none() => {
                let left = until.saturating_sub(now_ms);
                trial = say(
                    Light::Trial(left),
                    match left.div_ceil(1000) {
                        0 => String::from("試しています"),
                        n => format!("試しています  あと {n} 秒"),
                    },
                );
            }
            State::Refused { .. } if dark.is_none() => {
                dark = say(Light::Dark, String::from("入らなかった"));
            }
            State::Stopped(_) if dark.is_none() => {
                dark = say(Light::Dark, String::from("止まっている"));
            }
            State::Fell(_) if dark.is_none() => {
                dark = say(Light::Dark, String::from("前回は止まった"));
            }
            _ => {}
        }
    }
    let waiting = board.waiting.as_ref().and_then(|waiting| {
        let mut changes = waiting.changes.iter().filter(|c| tower(c.storey) == at);
        let first = changes.next()?;
        let more = changes.count();
        let mut of = first.name.clone();
        if let Some(version) = first.to.as_ref().or(first.from.as_ref()) {
            of = format!("{of} {version}");
        }
        if more > 0 {
            of = format!("{of}  ほか {more} つ");
        }
        let (light, title) = match (waiting.mark, board.working) {
            (Some(_), true) => (Light::Enters(None), "入れています"),
            (Some(_), false) if first.to.is_none() => (Light::Waits, "外す更新が届いた"),
            (Some(_), false) => (Light::Waits, "更新が届いた"),
            (None, _) => (Light::Dark, "入れられない更新"),
        };
        Some(Sign {
            tower: at,
            light,
            title: String::from(title),
            of,
        })
    });
    trial.or(waiting).or(dark)
}

fn signs(board: &ShellUpdatesV1, now_ms: u64) -> impl Iterator<Item = Sign> + '_ {
    TOWERS
        .into_iter()
        .filter_map(move |at| sign(board, now_ms, at))
}

/// Whether a board was read, and the view is not another instrument's.
fn shows(snap: &ShellSnapshotV1) -> bool {
    let nav = &snap.ui.spatial;
    snap.updates != 0 && nav.world == World::Nexus && !nav.history.open() && !nav.orbiting()
}

// ---- the light in the scene ----------------------------------------------------

/// Half the width of a shaft, and how far up it is drawn, in metres.
const BEAM: f32 = 1.15;
const SKY: f32 = 84.;
const LAYERS: usize = 7;

fn above([x, y, z]: V3, h: f32) -> V3 {
    [x, y + h, z]
}

/// A level ring around the axis of a tower.
fn hoop(s: &mut Surface<'_>, cam: &Camera, at: V3, radius: f32, color: Rgb, alpha: u8) {
    const SIDES: usize = 36;
    let point = |i: usize| {
        let (sn, cs) = libm::sincosf(TAU * i as f32 / SIDES as f32);
        let q = cam.local([at[0] + cs * radius, at[1], at[2] + sn * radius]);
        (q[2] > 1.).then(|| (cam.screen(q), cam.focal * 0.09 / q[2]))
    };
    let mut last = point(0);
    for i in 1..=SIDES {
        let next = point(i);
        if let (Some(([x, y], _)), Some(([u, v], w))) = (last, next) {
            paint::line(s, (x, y), (u, v), w.clamp(1., 4.), color, alpha);
        }
        last = next;
    }
}

/// A shaft of light. It is laid over itself, each layer a little shorter, so
/// that it is brightest at the foot and thins out toward the sky it comes from
/// with no seam in it.
fn shaft(s: &mut Surface<'_>, cam: &Camera, foot: V3, color: Rgb, strength: f32) {
    let q = cam.local(foot);
    if q[2] <= 1. {
        return;
    }
    let from = cam.screen(q);
    let width = (cam.focal * BEAM / q[2]).clamp(1.5, 46.);
    for i in 1..=LAYERS {
        let t = i as f32 / LAYERS as f32;
        // From inside the city its far end can be behind the eye.
        let mut top = cam.local(above(foot, SKY * t * t));
        if top[2] <= 1. {
            let k = (q[2] - 1.) / (q[2] - top[2]);
            top = core::array::from_fn(|n| q[n] + (top[n] - q[n]) * k);
        }
        let to = cam.screen(top);
        for (wide, share, white) in [
            (3.6, 5., 0.),
            (2.3, 8., 0.),
            (1.3, 13., 0.1),
            (0.62, 24., 0.34),
            (0.2, 66., 0.8),
        ] {
            paint::line(
                s,
                (from[0], from[1]),
                (to[0], to[1]),
                (width * wide * (1. - 0.3 * t)).max(1.),
                paint::mix(color, [255, 255, 255], white),
                (share * strength) as u8,
            );
        }
    }
}

fn spark(s: &mut Surface<'_>, cam: &Camera, at: V3, color: Rgb, alpha: f32) {
    let q = cam.local(at);
    if q[2] <= 1. {
        return;
    }
    let [x, y] = cam.screen(q);
    let r = (cam.focal * 0.2 / q[2]).clamp(1.1, 5.);
    paint::fill_circle(s, x, y, r * 2.7, color, (52. * alpha) as u8);
    let core = paint::mix(color, [255, 255, 255], 0.72);
    paint::fill_circle(s, x, y, r, core, (244. * alpha) as u8);
}

fn glow(s: &mut Surface<'_>, cam: &Camera, foot: V3, light: Light, clock: f32) {
    let color = light.color();
    let part = |i: usize, n: usize, speed: f32| {
        let k = clock * speed + i as f32 / n as f32;
        k - libm::floorf(k)
    };
    match light {
        Light::Waits => {
            shaft(s, cam, foot, color, 0.86 + 0.14 * libm::sinf(clock * 2.2));
            for i in 0..9 {
                let t = part(i, 9, 0.17);
                let (sn, cs) = libm::sincosf(i as f32 * 2.4);
                let mut at = above(foot, 46. * (1. - t));
                at[0] += cs * BEAM;
                at[2] += sn * BEAM;
                spark(s, cam, at, color, (t * 5.).min(1.));
            }
            // It lands without going in: the ring opens and fades.
            let t = part(0, 1, 0.42);
            hoop(s, cam, foot, 1.6 + 5.2 * t, color, (208. * (1. - t)) as u8);
            hoop(s, cam, foot, 1.6, color, 214);
        }
        Light::Enters(done) => {
            shaft(s, cam, foot, color, 0.4);
            for i in 0..5 {
                let t = part(i, 5, 0.5);
                hoop(
                    s,
                    cam,
                    above(foot, 15. * t - 3.),
                    3.4,
                    color,
                    (232. * (1. - t) * (t * 6.).min(1.)) as u8,
                );
            }
            if let Some(done) = done {
                hoop(
                    s,
                    cam,
                    foot,
                    1.6 + 5.2 * f32::from(done) / 1000.,
                    LIGHT,
                    224,
                );
            }
        }
        Light::Trial(left) => {
            let share = (left as f32 / 20_000.).min(1.);
            hoop(s, cam, foot, 1.6, color, 232);
            hoop(s, cam, foot, 1.6 + 5.2 * share, LIGHT, 224);
            shaft(s, cam, foot, color, 0.24);
        }
        Light::Dark => {
            let a = 0.62 + 0.38 * libm::sinf(clock * 3.1);
            hoop(s, cam, foot, 2.2, color, (232. * a) as u8);
            hoop(s, cam, foot, 3.1, color, (118. * a) as u8);
            spark(s, cam, foot, color, a);
        }
    }
}

/// What the scene itself shows, with the instruments hidden or not.
pub(super) fn light(
    s: &mut Surface<'_>,
    snap: &ShellSnapshotV1,
    mesh: &Mesh<'_>,
    cam: &Camera,
    clock: f32,
) {
    if !shows(snap) {
        return;
    }
    with_board(|board| {
        for sign in signs(board, snap.uptime_ms) {
            if let Some(foot) = mesh.site(usize::from(sign.tower)) {
                glow(s, cam, foot, sign.light, clock);
            }
        }
    });
}

// ---- the words -------------------------------------------------------------------

const PLATE_H: i32 = 44;
/// The status strip above, and the row of keys below.
const TOP: i32 = 72;
const FOOT: i32 = 52;

/// The room `text` takes at 13 px, a little more than it needs in any face.
fn room(text: &str) -> i32 {
    text.chars()
        .map(|c| if c.is_ascii() { 8 } else { 14 })
        .sum()
}

/// A plate for each sign, over its tower. A tower out of view keeps its
/// plate at the edge toward it.
fn plates(
    area: ShellRect,
    mesh: &Mesh<'_>,
    cam: &Camera,
    signs: &[Sign],
    row: &[Card],
) -> Vec<ShellRect> {
    let mut out: Vec<ShellRect> = Vec::new();
    // The cards of a visited tower stand below, with their count over them.
    let floor = row
        .first()
        .map_or(area.bottom() - FOOT, |card| card.r.y - 28);
    let (top, bottom) = (area.y + TOP, floor - PLATE_H);
    if area.w < 190 || bottom < top {
        return out;
    }
    for sign in signs {
        let w = (room(&sign.title).max(room(&sign.of)) + 40).min(area.w - 24);
        let site = mesh.site(usize::from(sign.tower));
        let [x, y] = site
            .and_then(|p| cam.project(p))
            .unwrap_or([area.x as f32, area.y as f32]);
        let own = ShellRect {
            x: (x as i32 - w / 2).clamp(area.x + 12, area.right() - 12 - w),
            // Over the name of the district, whose plate ends 36 px above.
            y: (y as i32 - 44 - PLATE_H).clamp(top, bottom),
            w,
            h: PLATE_H,
        };
        // Beside a tower that already has one, under or over that plate.
        let beside = out
            .iter()
            .flat_map(|other| [other.bottom() + 6, other.y - 6 - PLATE_H]);
        let free = core::iter::once(own.y)
            .chain(beside)
            .filter(|y| (top..=bottom).contains(y))
            .map(|y| ShellRect { y, ..own })
            .filter(|r| out.iter().all(|other| !other.intersects(*r)))
            .min_by_key(|r| (r.y - own.y).abs());
        let Some(r) = free else {
            continue;
        };
        out.push(r);
    }
    out
}

const CARD: [i32; 2] = [136, 50];

struct Card {
    /// Its place among the board's packages.
    at: u16,
    r: ShellRect,
}

/// What lives in the visited tower, in a row over the keys. The last card
/// stands for those that have no room.
fn cards(area: ShellRect, nav: &Navigation, board: &ShellUpdatesV1) -> (Vec<Card>, usize) {
    let [w, h] = CARD;
    let fits = ((area.w - 18) / (w + 6)).clamp(0, 8) as usize;
    let Some(at) = nav.selected.filter(|at| TOWERS.contains(at)) else {
        return (Vec::new(), 0);
    };
    if area.h < 300 || fits == 0 {
        return (Vec::new(), 0);
    }
    let mine = || {
        (0u16..)
            .zip(&board.packages)
            .filter(|(_, p)| tower(p.storey) == at)
    };
    let all = mine().count();
    let shown = all.min(fits);
    let x = area.x + (area.w - shown as i32 * (w + 6) + 6) / 2;
    let y = area.bottom() - FOOT - h;
    let row = (0..).zip(mine().take(shown)).map(|(i, (at, _))| Card {
        at,
        r: ShellRect {
            x: x + i * (w + 6),
            y,
            w,
            h,
        },
    });
    (row.collect(), all - shown)
}

fn press(board: &ShellUpdatesV1, at: u16) -> Action {
    match board.packages.get(usize::from(at)) {
        Some(package) if package.opens.is_some() => Action::Launch(at),
        _ => Action::Updates,
    }
}

const fn stands(state: &State, opens: bool) -> (&'static str, Option<Rgb>) {
    match state {
        State::Runs => ("動いている", Some(CYAN)),
        State::Rests if opens => ("押すと開く", None),
        State::Rests => ("動いていない", None),
        State::Arrives(_) => ("入れています", Some(GOLD)),
        State::Trial(_) => ("試しています", Some(GOLD)),
        State::Other(_) => ("前の版が動いている", Some(GOLD)),
        State::Refused { .. } => ("入らなかった", Some(ROSE)),
        State::Stopped(_) => ("止まっている", Some(ROSE)),
        State::Fell(_) => ("前回は止まった", Some(ROSE)),
    }
}

/// The places the words take, for the names of the districts to leave free.
pub(super) fn taken(
    area: ShellRect,
    snap: &ShellSnapshotV1,
    mesh: &Mesh<'_>,
    cam: &Camera,
) -> Vec<ShellRect> {
    if !shows(snap) {
        return Vec::new();
    }
    with_board(|board| {
        let signs: Vec<Sign> = signs(board, snap.uptime_ms).collect();
        let (row, _) = cards(area, &snap.ui.spatial, board);
        let mut out = plates(area, mesh, cam, &signs, &row);
        out.extend(row.iter().map(|card| card.r));
        out
    })
}

pub(super) fn hit(
    area: ShellRect,
    snap: &ShellSnapshotV1,
    mesh: &Mesh<'_>,
    cam: &Camera,
    x: i32,
    y: i32,
) -> Option<Action> {
    if !shows(snap) {
        return None;
    }
    with_board(|board| {
        let (row, _) = cards(area, &snap.ui.spatial, board);
        if let Some(card) = row.iter().find(|card| card.r.contains(x, y)) {
            return Some(press(board, card.at));
        }
        let signs: Vec<Sign> = signs(board, snap.uptime_ms).collect();
        plates(area, mesh, cam, &signs, &row)
            .iter()
            .any(|r| r.contains(x, y))
            .then_some(Action::Updates)
    })
}

/// Two lines beside a lamp.
fn words(s: &mut Surface<'_>, hud: &Hud, r: ShellRect, lamp: Rgb, lines: [(&str, Rgb, bool); 2]) {
    let (x, y) = ((r.x + 16) as f32, (r.y + r.h / 2) as f32);
    paint::fill_circle(s, x, y, 8.5, lamp, 62);
    paint::fill_circle(s, x, y, 4.2, lamp, 255);
    for (i, (text, ink, strong)) in lines.into_iter().enumerate() {
        let style = s.th.text(if i == 0 { 13 } else { 12 }, ink);
        let style = if strong { style.semibold() } else { style };
        let line = r.y + r.h / 2 - 10 + 19 * i as i32;
        paint::text(
            s,
            r.x + 32,
            paint::text_top(line, if i == 0 { 13 } else { 12 }),
            style,
            text,
            r.w - 32 - hud.radius.max(6),
        );
    }
}

pub(super) fn draw(
    s: &mut Surface<'_>,
    area: ShellRect,
    snap: &ShellSnapshotV1,
    mesh: &Mesh<'_>,
    cam: &Camera,
) {
    if !shows(snap) {
        return;
    }
    let hud = Hud::of(&s.th);
    let hot = |action| {
        let hit = ShellHitV1::Spatial(action);
        snap.ui.hover == hit || snap.ui.pressed == hit
    };
    with_board(|board| {
        let (row, more) = cards(area, &snap.ui.spatial, board);
        let top = snap
            .ui
            .spatial
            .selected
            .and_then(|at| mesh.site(usize::from(at)))
            .and_then(|p| cam.project(p));
        for card in &row {
            let Some(package) = board.packages.get(usize::from(card.at)) else {
                continue;
            };
            let (state, lamp) = stands(&package.state, package.opens.is_some());
            let lamp = lamp.unwrap_or(hud.soft);
            // A thread of light ties it to its tower.
            if let Some([x, y]) = top.filter(|p| p[1] < card.r.y as f32) {
                let from = ((card.r.x + card.r.w / 2) as f32, card.r.y as f32);
                paint::line(s, from, (x, y), 1.2, lamp, 96);
            }
            let on = hot(press(board, card.at)) && package.opens.is_some();
            hud.plate(s, card.r, if on { hud.mark } else { hud.line });
            words(
                s,
                &hud,
                card.r,
                lamp,
                [(&package.name, hud.ink, true), (state, hud.soft, false)],
            );
        }
        if let Some(last) = row.last().filter(|_| more > 0) {
            let r = ShellRect {
                x: last.r.right() - 74,
                y: last.r.y - 22,
                w: 74,
                h: 18,
            };
            hud.plate(s, r, hud.line);
            super::text(s, r, &format!("ほか {more} つ"), hud.soft, 11);
        }
        let signs: Vec<Sign> = signs(board, snap.uptime_ms).collect();
        for (r, sign) in plates(area, mesh, cam, &signs, &row)
            .into_iter()
            .zip(&signs)
        {
            let color = sign.light.color();
            if let Some([x, y]) = mesh
                .site(usize::from(sign.tower))
                .and_then(|p| cam.project(p))
                .filter(|p| p[1] > r.bottom() as f32)
            {
                paint::line(s, (x, r.bottom() as f32), (x, y), 1.4, color, 150);
            }
            hud.plate(
                s,
                r,
                if hot(Action::Updates) {
                    hud.mark
                } else {
                    color
                },
            );
            words(
                s,
                &hud,
                r,
                color,
                [(&sign.title, hud.ink, true), (&sign.of, hud.soft, false)],
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::super::super::update_board::{
        ShellUpdateChangeV1, ShellUpdateWaitingV1, ShellUpdateWayV1,
    };
    use super::*;

    fn package(storey: Storey, name: &str, state: State) -> ShellPackageV1 {
        ShellPackageV1 {
            storey,
            name: name.into(),
            version: "1.0".into(),
            state,
            reach: None,
            opens: (storey == Storey::Programs).then(|| format!("pkg run {name}")),
        }
    }

    fn change(storey: Storey, name: &str) -> ShellUpdateChangeV1 {
        ShellUpdateChangeV1 {
            storey,
            name: name.into(),
            from: Some("1.0".into()),
            to: Some("1.1".into()),
            news: None,
            way: ShellUpdateWayV1::NextOpen,
        }
    }

    fn waiting(mark: Option<u64>, changes: &[(Storey, &str)]) -> Option<ShellUpdateWaitingV1> {
        Some(ShellUpdateWaitingV1 {
            mark,
            changes: changes.iter().map(|(s, name)| change(*s, name)).collect(),
            cautions: Vec::new(),
            untested: false,
        })
    }

    fn area(w: i32, h: i32) -> ShellRect {
        ShellRect { x: 48, y: 36, w, h }
    }

    #[test]
    fn each_tower_says_the_one_thing_that_matters_there_now() {
        let mut board = ShellUpdatesV1 {
            packages: Vec::from([
                package(Storey::Kernel, "カーネル", State::Runs),
                package(Storey::Desktop, "デスクトップ", State::Runs),
                package(Storey::Programs, "メモ", State::Fell("落ちた".into())),
                package(Storey::Services, "時計", State::Runs),
            ]),
            ..ShellUpdatesV1::default()
        };
        let say = |board: &ShellUpdatesV1| {
            signs(board, 5_000)
                .map(|s| (s.tower, s.light, s.title, s.of))
                .collect::<Vec<_>>()
        };
        let one = |tower, light, title: &str, of: &str| (tower, light, title.into(), of.into());
        assert_eq!(
            say(&board),
            [one(8, Light::Dark, "前回は止まった", "メモ 1.0")]
        );
        // What arrived goes before what happened some time ago.
        board.waiting = waiting(
            Some(7),
            &[
                (Storey::Desktop, "デスクトップ"),
                (Storey::Programs, "メモ"),
                (Storey::Services, "時計"),
            ],
        );
        assert_eq!(
            say(&board),
            [
                one(2, Light::Waits, "更新が届いた", "デスクトップ 1.1"),
                one(8, Light::Waits, "更新が届いた", "メモ 1.1  ほか 1 つ"),
            ]
        );
        board.working = true;
        assert_eq!(say(&board)[0].1, Light::Enters(None));
        // The part under way tells how far it is, then how long it is tried.
        board.packages[1].state = State::Arrives(450);
        assert_eq!(
            say(&board)[0],
            one(
                2,
                Light::Enters(Some(450)),
                "入れています 45%",
                "デスクトップ 1.0"
            )
        );
        board.waiting = None;
        board.working = false;
        board.packages[1].state = State::Trial(16_200);
        assert_eq!(
            say(&board)[0],
            one(
                2,
                Light::Trial(11_200),
                "試しています  あと 12 秒",
                "デスクトップ 1.0"
            )
        );
        // What can not go in does not shine like something to press.
        board.waiting = waiting(None, &[(Storey::Kernel, "カーネル")]);
        assert_eq!(
            say(&board)[0],
            one(0, Light::Dark, "入れられない更新", "カーネル 1.1")
        );
    }

    #[test]
    fn plates_and_cards_stay_apart_and_inside_in_every_view_of_the_nexus() {
        let mesh = World::Nexus.mesh().unwrap();
        let board = ShellUpdatesV1 {
            waiting: waiting(
                Some(1),
                &[
                    (Storey::Kernel, "カーネル"),
                    (Storey::Desktop, "デスクトップ"),
                    (Storey::Programs, "とても長い名前のプログラム"),
                ],
            ),
            packages: (0..12)
                .map(|i| package(Storey::Programs, &format!("app{i}"), State::Rests))
                .collect(),
            ..ShellUpdatesV1::default()
        };
        let signs: Vec<Sign> = signs(&board, 0).collect();
        assert_eq!(signs.len(), 3);
        for (w, h) in [
            (150, 180),
            (196, 190),
            (350, 630),
            (861, 634),
            (1440, 860),
            (3500, 2036),
        ] {
            let area = area(w, h);
            for selected in [None, Some(0), Some(2), Some(5), Some(8)] {
                let mut nav = Navigation::REST;
                nav.selected = selected;
                let cam = Camera::new(area, &mesh, &nav, 0);
                let (row, more) = cards(area, &nav, &board);
                let plates = plates(area, &mesh, &cam, &signs, &row);
                if w >= 350 {
                    assert_eq!(plates.len(), 3, "{w}x{h} {selected:?}");
                }
                assert_eq!(row.is_empty(), selected != Some(8) || w < 350);
                assert!(row.is_empty() || row.len() + more == 12);
                for (i, r) in plates.iter().enumerate() {
                    assert!(plates[..i].iter().all(|other| !other.intersects(*r)));
                }
                for r in plates.iter().chain(row.iter().map(|card| &card.r)) {
                    assert!(r.x >= area.x && r.right() <= area.right());
                    assert!(r.y >= area.y + TOP && r.bottom() <= area.bottom() - FOOT);
                }
                for (i, card) in row.iter().enumerate() {
                    assert!(plates.iter().all(|plate| !plate.intersects(card.r)));
                    assert!(row[..i].iter().all(|other| !other.r.intersects(card.r)));
                    assert_eq!(press(&board, card.at), Action::Launch(card.at));
                }
            }
        }
    }

    #[test]
    fn only_something_to_open_is_opened_from_the_city() {
        let board = ShellUpdatesV1 {
            packages: Vec::from([
                package(Storey::Kernel, "カーネル", State::Runs),
                package(Storey::Programs, "メモ", State::Rests),
            ]),
            ..ShellUpdatesV1::default()
        };
        assert_eq!(press(&board, 0), Action::Updates);
        assert_eq!(press(&board, 1), Action::Launch(1));
        // The board can have changed since the row was drawn.
        assert_eq!(press(&board, 9), Action::Updates);
    }
}
