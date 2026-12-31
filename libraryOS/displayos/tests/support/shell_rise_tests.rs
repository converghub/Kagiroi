//! How a window comes out of its sign in the dock and goes back into it
//! (`ui::shell::rise`).

use super::shell::{
    ShellDockBlockV1, ShellDockKeyV1, ShellRect, ShellRiseOfV1, ShellRiseSeenV1, ShellRiseStartV1,
    ShellRiseV1, ShellRisesV1, ShellStandsV1, ShellTrailV1, ShellWentV1, shell_went,
};

const WINDOW: ShellRect = ShellRect {
    x: 700,
    y: 300,
    w: 1600,
    h: 1000,
};
const SIGN: ShellRect = ShellRect {
    x: 1500,
    y: 1980,
    w: 112,
    h: 112,
};

fn way(back: bool) -> ShellRiseV1 {
    ShellRiseV1 {
        back,
        sign: Some(SIGN),
        flat: true,
        started_ms: 5_000,
    }
}

fn at(way: &ShellRiseV1, now_ms: u64) -> [f32; 4] {
    way.pose(WINDOW, now_ms).of(WINDOW)
}

#[track_caller]
fn lies(own: [f32; 4], r: ShellRect, by: f32) {
    let expected = [r.x as f32, r.y as f32, r.w as f32, r.h as f32];
    assert!(
        own.iter()
            .zip(expected)
            .all(|(own, expected)| (own - expected).abs() <= by),
        "{own:?} {expected:?}"
    );
}

#[test]
fn a_window_comes_out_of_its_sign_and_goes_back_into_it() {
    let out = way(false);
    lies(at(&out, 5_000), SIGN, 0.01);
    assert_eq!(out.pose(WINDOW, 5_000).strength, 0.0);
    assert!(!out.done(5_459) && out.done(5_460));
    lies(at(&out, 5_460), WINDOW, 0.01);
    assert_eq!(out.pose(WINDOW, 5_460).strength, 1.0);

    let back = way(true);
    lies(at(&back, 5_000), WINDOW, 0.01);
    assert_eq!(back.pose(WINDOW, 5_000).strength, 1.0);
    assert!(!back.done(5_429) && back.done(5_430));
    lies(at(&back, 5_430), SIGN, 0.01);
    assert_eq!(back.pose(WINDOW, 5_430).strength, 0.0);

    // Before its time it stands where it starts: a clock read a little
    // earlier never throws it about.
    lies(at(&out, 4_990), SIGN, 0.01);
    lies(at(&back, 4_990), WINDOW, 0.01);
}

/// It never turns on its way, and never leaves the way from the window to
/// the sign.
#[test]
fn it_goes_straight_on_and_draws_in_along_the_dock_first() {
    for back in [false, true] {
        let way = way(back);
        let mut before: Option<[f32; 4]> = None;
        for now in (5_000..=5_460).step_by(4) {
            let own = at(&way, now);
            if let Some(before) = before {
                let grows = |i: usize| {
                    if back {
                        before[i] - own[i]
                    } else {
                        own[i] - before[i]
                    }
                };
                assert!(
                    grows(2) > -0.01 && grows(3) > -0.01,
                    "{now}: {before:?} {own:?}"
                );
            }
            // Its width is never behind its height on the way in.
            let share =
                |own: f32, sign: i32, window: i32| (window as f32 - own) / (window - sign) as f32;
            let (across, down) = (
                share(own[2], SIGN.w, WINDOW.w),
                share(own[3], SIGN.h, WINDOW.h),
            );
            assert!(across >= down - 1e-4, "{now}: {across} {down}");
            before = Some(own);
        }
    }
    // At a side it is the other way round.
    let side = ShellRiseV1 {
        flat: false,
        sign: Some(ShellRect {
            x: 24,
            y: 900,
            ..SIGN
        }),
        ..way(true)
    };
    let pose = side.pose(WINDOW, 5_200);
    let share =
        |scale: f32, sign: i32, window: i32| (1.0 - scale) / (1.0 - sign as f32 / window as f32);
    assert!(share(pose.scale.1, SIGN.h, WINDOW.h) > share(pose.scale.0, SIGN.w, WINDOW.w) + 0.05);
}

/// Put away while it still comes, or called back while it goes: it turns
/// where it is.
#[test]
fn a_window_that_is_turned_goes_the_other_way_from_where_it_is() {
    for back in [false, true] {
        let way = way(back);
        for after in [0, 1, 40, 120, 215, 300, 429] {
            let now = 5_000 + after;
            let other = way.turned(now);
            assert_eq!(other.back, !back);
            let (from, to) = (at(&way, now), at(&other, now));
            // A millisecond more or less is all the clock can tell.
            let step = at(&way, now + 1);
            for i in 0..4 {
                let least = (step[i] - from[i]).abs().max(6.0);
                assert!((from[i] - to[i]).abs() <= least, "{after}: {from:?} {to:?}");
            }
            let left = other.duration_ms() - (now - other.started_ms).min(other.duration_ms());
            assert!(other.done(now + left));
        }
    }
}

/// The dock makes room for a window that is put away while the window is on
/// its way there: it goes along, and ends in the block where that stands.
#[test]
fn it_goes_along_with_a_sign_that_moves() {
    let mut way = way(true);
    let to = ShellRect {
        x: SIGN.x + 430,
        w: 152,
        h: 103,
        y: SIGN.y + 9,
    };
    // What a frame takes it along where the sign stood there all the time.
    let still = ShellRiseV1 {
        sign: Some(to),
        ..way
    };
    let most = (5_016..=5_430)
        .step_by(16)
        .map(|now| (at(&still, now)[0] - at(&still, now - 16)[0]).abs())
        .fold(0.0, f32::max);
    let mut before = at(&way, 5_000);
    for now in (5_016..=5_430).step_by(16) {
        way.follow(to, 16);
        let own = at(&way, now);
        // Nowhere a jump.
        let step = (own[0] - before[0]).abs();
        assert!(step < most * 1.1, "{now}: {step} {most}");
        before = own;
    }
    assert_eq!(way.sign, Some(to));
    lies(at(&way, 5_430), to, 0.01);
    // A sign that stands still is where it is, whatever the clock says.
    way.follow(to, 0);
    way.follow(to, 5_000);
    assert_eq!(way.sign, Some(to));
    let mut plain = ShellRiseV1 { sign: None, ..way };
    plain.follow(to, 16);
    assert_eq!(plain.sign, None);
}

#[test]
fn without_a_sign_a_window_only_grows_a_little_into_its_place() {
    for back in [false, true] {
        let way = ShellRiseV1 {
            sign: None,
            ..way(back)
        };
        let end = 5_000 + way.duration_ms();
        let (small, whole) = if back { (end, 5_000) } else { (5_000, end) };
        let pose = way.pose(WINDOW, small);
        assert_eq!((pose.shift, pose.strength), ((0.0, 0.0), 0.0));
        assert!((pose.scale.0 - 0.94).abs() < 1e-4 && pose.scale.0 == pose.scale.1);
        let pose = way.pose(WINDOW, whole);
        assert_eq!((pose.scale, pose.strength), ((1.0, 1.0), 1.0));
        assert!(way.done(end) && !way.done(end - 1));
    }
}

fn trail(back: bool) -> ShellTrailV1 {
    ShellTrailV1 {
        back,
        window: WINDOW,
        sign: SIGN,
        tone: [0x5A, 0xA8, 0xFF],
        scale: 2.0,
        started_ms: 5_000,
    }
}

/// The grains of a moment, each `[x, y, radius, alpha]`.
fn grains(trail: &ShellTrailV1, now_ms: u64) -> Vec<[f32; 4]> {
    let mut bytes = Vec::new();
    trail.draw(now_ms, (0, 0), &mut bytes);
    brushes(&bytes)
}

fn brushes(bytes: &[u8]) -> Vec<[f32; 4]> {
    assert_eq!(bytes.len() % 64, 0);
    bytes
        .chunks(64)
        .map(|own| {
            let v: Vec<f32> = own
                .chunks(4)
                .map(|b| f32::from_ne_bytes(b.try_into().unwrap()))
                .collect();
            assert!(v.iter().all(|v| v.is_finite()));
            // A round brush, whole in what it covers.
            assert_eq!((v[8], v[9], v[10], v[11]), (2.0, 0.0, 0.0, 0.0));
            let [x, y, r] = [v[4], v[5], v[6]];
            assert!((1.0..=3.2).contains(&r));
            for (from, long, own) in [(v[0], v[2], x), (v[1], v[3], y)] {
                assert!((from + r + 1.0 - own).abs() < 0.01);
                assert!((from + long - r - 1.0 - own).abs() < 0.01);
            }
            assert!(v[12..15].iter().all(|c| (0.0..=255.0).contains(c)));
            // Its light is the sign's, whitened.
            assert!(v[14] > v[12]);
            [x, y, r, v[15]]
        })
        .collect()
}

#[test]
fn the_grains_run_from_the_sign_to_the_window_s_edge_and_go_out() {
    let on_edge = |[x, y, ..]: [f32; 4]| {
        let (x0, y0) = (WINDOW.x as f32, WINDOW.y as f32);
        let (x1, y1) = (WINDOW.right() as f32, WINDOW.bottom() as f32);
        let near = |a: f32, b: f32| (a - b).abs() < 1.5;
        ((near(x, x0) || near(x, x1)) && y >= y0 - 1.0 && y <= y1 + 1.0)
            || ((near(y, y0) || near(y, y1)) && x >= x0 - 1.0 && x <= x1 + 1.0)
    };
    let in_sign = |[x, y, ..]: [f32; 4]| {
        x >= SIGN.x as f32 - 0.5
            && x <= SIGN.right() as f32 + 0.5
            && y >= SIGN.y as f32 - 0.5
            && y <= SIGN.bottom() as f32 + 0.5
    };
    for back in [false, true] {
        let trail = trail(back);
        assert!(grains(&trail, 4_990).is_empty(), "none before its time");
        let first = grains(&trail, 5_000);
        assert_eq!(first.len(), ShellTrailV1::GRAINS);
        let last = grains(&trail, 5_000 + trail.duration_ms() * 98 / 100);
        assert!(last.len() > ShellTrailV1::GRAINS / 2);
        let (sign, edge) = if back {
            (&last, &first)
        } else {
            (&first, &last)
        };
        assert!(sign.iter().all(|own| in_sign(*own)));
        assert!(edge.iter().all(|own| on_edge(*own)));
        assert!(first.iter().all(|own| own[3] == 255.0));
        assert!(last.iter().all(|own| own[3] < 40.0));
        assert!(!trail.done(5_000 + trail.duration_ms() - 1));
        let end = 5_000 + trail.duration_ms();
        assert!(trail.done(end) && grains(&trail, end).is_empty());
        // They swing a little on their way, no more.
        for now in (5_000..end).step_by(20) {
            for [x, y, ..] in grains(&trail, now) {
                let far = 82.0;
                assert!(x > WINDOW.x as f32 - far && x < WINDOW.right() as f32 + far);
                assert!(y > WINDOW.y as f32 - 1.0 && y < SIGN.bottom() as f32 + 1.0);
            }
        }
    }
}

/// They go around the whole of the window: no side is left out.
#[test]
fn the_grains_reach_every_side_of_the_window() {
    let trail = trail(false);
    let last = grains(&trail, 5_000 + trail.duration_ms() * 98 / 100);
    let count =
        |side: &dyn Fn([f32; 4]) -> f32| last.iter().filter(|own| side(**own).abs() < 1.5).count();
    let (w, h) = (WINDOW.w as usize, WINDOW.h as usize);
    for (own, long) in [
        (count(&|g| g[1] - WINDOW.y as f32), w),
        (count(&|g| g[1] - WINDOW.bottom() as f32), w),
        (count(&|g| g[0] - WINDOW.x as f32), h),
        (count(&|g| g[0] - WINDOW.right() as f32), h),
    ] {
        let share = ShellTrailV1::GRAINS * long / (2 * (w + h));
        assert!(own + 3 >= share && own <= share + 3, "{own} {share}");
    }
}

#[test]
fn only_what_the_person_did_with_a_window_sends_it_on_its_way() {
    use ShellStandsV1::{Aside, Away, Out};
    use ShellWentV1::{Came, Left, PutAway, Returned};
    let states = [None, Some(Out), Some(Away), Some(Aside)];
    for before in states {
        for now in states {
            let expected = match (before, now) {
                (None, Some(Out)) => Some(Came),
                (Some(Out), None) => Some(Left),
                (Some(Out), Some(Away)) => Some(PutAway),
                (Some(Away), Some(Out)) => Some(Returned),
                _ => None,
            };
            assert_eq!(shell_went(before, now), expected, "{before:?} {now:?}");
        }
    }
}

// ---- all windows on their way ---------------------------------------------------------------

const SMALL: ShellRect = ShellRect {
    x: 2300,
    y: 1989,
    w: 152,
    h: 103,
};

fn block(at: ShellRect, small: bool) -> Option<ShellDockBlockV1> {
    Some(ShellDockBlockV1 {
        at,
        tone: [0x5A, 0xA8, 0xFF],
        flat: true,
        small,
    })
}

fn start(window: u16, went: ShellWentV1) -> ShellRiseStartV1 {
    ShellRiseStartV1 {
        window,
        went,
        place: WINDOW,
        front: true,
        program: Some(ShellDockKeyV1::Terminal),
        block: block(SIGN, false),
        scale: 2.0,
    }
}

fn seen(window: u16, block: Option<ShellDockBlockV1>) -> [ShellRiseSeenV1; 1] {
    [ShellRiseSeenV1 {
        window,
        block,
        place: None,
    }]
}

fn drawn(rises: &ShellRisesV1, from: (i32, i32)) -> Vec<[f32; 4]> {
    let mut bytes = Vec::new();
    rises.draw(from, &mut bytes);
    brushes(&bytes)
}

fn strength(rises: &ShellRisesV1, id: u16) -> f32 {
    rises.pose(id, WINDOW).map_or(1.0, |pose| pose.strength)
}

#[test]
fn a_window_comes_with_its_grains_and_then_nothing_is_left_to_draw() {
    let mut rises = ShellRisesV1::new();
    assert!(!rises.step(900, &[]));
    rises.begin(start(7, ShellWentV1::Came), 1_000);
    let (mut now, mut frames, mut still) = (1_000, 0, 0);
    while rises.step(now, &seen(7, block(SIGN, false))) {
        frames += 1;
        if rises.is_empty() {
            assert_eq!(rises.pose(7, WINDOW), None);
            assert!(drawn(&rises, (0, 0)).is_empty());
        } else {
            still += usize::from(rises.window(7).is_none());
            assert!(!drawn(&rises, (0, 0)).is_empty(), "{now}");
        }
        now += 16;
    }
    // 760 ms, and one frame to draw it without anything.
    assert_eq!(frames, 49);
    // The grains are still on their way when the window stands.
    assert!((15..22).contains(&still), "{still}");
    assert!(!rises.step(now, &[]));
}

/// The first frame brings the picture of the window. However long that
/// takes, the window goes on from where that frame showed it.
#[test]
fn a_slow_first_frame_takes_nothing_from_the_way() {
    for slow in [16, 90, 700] {
        let mut rises = ShellRisesV1::new();
        rises.begin(start(7, ShellWentV1::Came), 1_000);
        rises.step(1_003, &seen(7, block(SIGN, false)));
        lies(rises.pose(7, WINDOW).unwrap().of(WINDOW), SIGN, 0.01);
        let next = 1_003 + slow;
        rises.step(next, &seen(7, block(SIGN, false)));
        let own = rises.pose(7, WINDOW).unwrap();
        let quick = way(false).pose(WINDOW, 5_016 + u64::from(slow > 16));
        assert_eq!(own, quick, "{slow}");
        assert_eq!(drawn(&rises, (0, 0)).len(), ShellTrailV1::GRAINS);
        // From there on the clock is the clock.
        rises.step(next + 200, &seen(7, block(SIGN, false)));
        let passed = 216 + u64::from(slow > 16);
        assert_eq!(
            rises.pose(7, WINDOW).unwrap(),
            way(false).pose(WINDOW, 5_000 + passed)
        );
    }
}

#[test]
fn a_window_that_is_put_away_goes_into_its_own_block_once_that_is_there() {
    let mut rises = ShellRisesV1::new();
    rises.begin(start(7, ShellWentV1::PutAway), 1_000);
    let own = rises.window(7).unwrap();
    assert_eq!((own.of, own.front), (ShellRiseOfV1::Away, true));
    let mut now = 1_000;
    // The dock has not made room for it yet.
    for _ in 0..3 {
        rises.step(now, &seen(7, block(SIGN, false)));
        now += 16;
    }
    let mut last = None;
    while {
        rises.step(now, &seen(7, block(SMALL, true)));
        rises.window(7).is_some()
    } {
        last = rises.window(7).copied();
        now += 16;
    }
    assert_eq!(last.unwrap().way.sign, Some(SMALL));
    // Its grains go there too, and are the last to arrive.
    let left = drawn(&rises, (0, 0));
    assert!(!left.is_empty());
    let mut at_last = left;
    while rises.step(now, &seen(7, None)) {
        let grains = drawn(&rises, (0, 0));
        if !grains.is_empty() {
            at_last = grains;
        }
        now += 16;
    }
    let reach = SMALL.x as f32 - 24.0..SMALL.right() as f32 + 24.0;
    let astray = at_last.iter().filter(|own| !reach.contains(&own[0]));
    assert_eq!(astray.count(), 0, "of {}", at_last.len());
}

/// Called back it comes out of the block it lay in, although that is gone at
/// once: its program's sign is somewhere else, and not where it was.
#[test]
fn a_window_that_returns_keeps_to_the_block_it_lay_in() {
    let mut rises = ShellRisesV1::new();
    rises.begin(
        ShellRiseStartV1 {
            block: block(SMALL, true),
            ..start(7, ShellWentV1::Returned)
        },
        1_000,
    );
    for now in (1_000..1_400).step_by(16) {
        rises.step(now, &seen(7, block(SIGN, false)));
        assert_eq!(rises.window(7).unwrap().way.sign, Some(SMALL));
    }
}

#[test]
fn a_window_that_is_called_back_on_its_way_turns_where_it_is() {
    let mut rises = ShellRisesV1::new();
    rises.begin(start(7, ShellWentV1::Came), 1_000);
    for now in (1_000..=1_112).step_by(16) {
        rises.step(now, &seen(7, block(SIGN, false)));
    }
    let before = rises.pose(7, WINDOW).unwrap().of(WINDOW);
    let grains = drawn(&rises, (0, 0)).len();
    rises.begin(start(7, ShellWentV1::PutAway), 1_112);
    rises.step(1_112, &seen(7, block(SIGN, false)));
    let after = rises.pose(7, WINDOW).unwrap().of(WINDOW);
    for i in 0..4 {
        assert!((before[i] - after[i]).abs() < 14.0, "{before:?} {after:?}");
    }
    assert_eq!(rises.ways().len(), 1);
    assert!(rises.window(7).unwrap().way.back);
    // The grains that are out run on; the ones that go back wait.
    assert_eq!(drawn(&rises, (0, 0)).len(), grains);
    for now in (1_128..=1_112 + 128).step_by(16) {
        rises.step(now, &seen(7, block(SIGN, false)));
    }
    assert!(drawn(&rises, (0, 0)).len() > grains);
}

#[test]
fn a_closed_window_only_fades_and_gives_its_number_to_another() {
    let mut rises = ShellRisesV1::new();
    let closed = ShellRiseStartV1 {
        program: None,
        block: None,
        ..start(7, ShellWentV1::Left)
    };
    rises.begin(closed, 1_000);
    rises.step(1_000, &[]);
    assert_eq!(rises.window(7).unwrap().of, ShellRiseOfV1::Closed);
    assert_eq!(strength(&rises, 7), 1.0);
    assert!(drawn(&rises, (0, 0)).is_empty());
    rises.step(1_016, &[]);
    rises.step(1_100, &[]);
    let half = strength(&rises, 7);
    assert!(half > 0.1 && half < 0.9, "{half}");
    // Another window under the same number is not turned on its way: it
    // comes from its own sign.
    rises.begin(start(7, ShellWentV1::Came), 1_100);
    rises.step(1_100, &seen(7, block(SIGN, false)));
    let own = rises.window(7).unwrap();
    assert_eq!((own.of, own.way.sign), (ShellRiseOfV1::Shown, Some(SIGN)));
    assert_eq!(strength(&rises, 7), 0.0);
    assert_eq!(rises.ways().len(), 1);
}

#[test]
fn no_more_than_a_few_go_at_once_and_a_carried_window_has_its_grains_with_it() {
    let mut rises = ShellRisesV1::new();
    for id in 1..=9 {
        rises.begin(start(id, ShellWentV1::PutAway), 1_000);
    }
    rises.step(1_000, &[]);
    assert_eq!(rises.ways().len(), 4);
    assert_eq!(rises.pose(9, WINDOW), None);
    rises.step(1_016, &[]);
    rises.step(1_200, &[]);
    assert!(drawn(&rises, (0, 0)).len() <= 4 * ShellTrailV1::GRAINS);
    rises.clear();
    assert!(rises.is_empty() && !rises.step(1_216, &[]));

    rises.begin(start(7, ShellWentV1::Came), 2_000);
    let carried = ShellRect {
        x: WINDOW.x + 900,
        y: WINDOW.y - 120,
        ..WINDOW
    };
    let there = [ShellRiseSeenV1 {
        place: Some(carried),
        ..seen(7, block(SIGN, false))[0]
    }];
    for now in (2_000..2_740).step_by(16) {
        rises.step(now, &there);
    }
    let grains = drawn(&rises, (0, 0));
    let (least, most) = grains.iter().fold((f32::MAX, f32::MIN), |(a, b), own| {
        (a.min(own[0]), b.max(own[0]))
    });
    assert!((least - carried.x as f32).abs() < 3.0, "{least}");
    assert!((most - carried.right() as f32).abs() < 3.0, "{most}");
    // Drawn on a surface that begins elsewhere, they are the same grains.
    let moved = drawn(&rises, (100, 40));
    assert!(
        grains.iter().zip(&moved).all(|(a, b)| {
            (a[0] - b[0] - 100.0).abs() < 0.01 && (a[1] - b[1] - 40.0).abs() < 0.01
        })
    );
}
