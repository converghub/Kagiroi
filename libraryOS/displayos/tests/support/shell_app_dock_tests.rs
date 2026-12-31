//! The dock of a desk (`ui::shell::app_dock`): where its signs stand, what
//! the pointer does to them, and what comes of a press.

use super::shell::{
    self, DisplayScale, Image, Place, ShellActionV1, ShellAppDockV1, ShellConfigV1, ShellDockDoV1,
    ShellDockFaceV1, ShellDockItemV1, ShellDockKeyV1, ShellDockLookV1, ShellDockMoveV1,
    ShellDockPickV1, ShellDockPlaceV1, ShellDockSetV1, ShellDockShowV1, ShellDockWindowV1,
    ShellMenuAboutV1, ShellMenuDoV1, ShellMenuItemV1, ShellMenuTargetV1, ShellMenuV1,
    ShellThemePresetV1, Sign,
};
use std::sync::Arc;

const SCREEN: (i32, i32) = (1280, 720);

#[test]
fn a_sign_dragged_across_uhd_fits_above_six_windows_with_room_for_the_cursor() {
    let (w, h) = (1824usize, 2160usize);
    let mut image = shell::ShellCarryImageV1 {
        w: w as i32,
        h: h as i32,
        pw: w as i32,
        ph: h as i32,
        border: 0,
        px: vec![0; w * h],
    };
    for y in 9..175 {
        image.px[y * w + 35..y * w + 201].fill(0x88776421);
    }
    for y in 1822..h {
        image.px[y * w..(y + 1) * w].fill(0xff010203);
    }
    // Include a translucent pixel at each side of a cut.
    image.px[1199 * w + 80] = 0x01000001;
    image.px[1200 * w + 81] = 0x02000001;
    let bands = image.bands(960).unwrap();
    assert!(bands.len() <= 3 && !bands.is_empty());
    assert!(bands.iter().map(|r| r[2]).sum::<i32>() + 64 <= 3968);
    let mut out = vec![0; image.px.len()];
    for [x, y, bw, bh] in bands {
        assert!(bh <= 960);
        for row in y..y + bh {
            let at = row as usize * w + x as usize;
            out[at..at + bw as usize].copy_from_slice(&image.px[at..at + bw as usize]);
        }
    }
    assert!(out == image.px);
    assert!(image.bands(0).is_none());
    assert!(image.bands(48).is_none());
    image.border = 20;
    assert!(image.bands(960).is_none());
}

fn look() -> ShellDockLookV1 {
    ShellDockLookV1 {
        size: 56,
        grow: 180,
        place: ShellDockPlaceV1::Bottom,
        hides: false,
        blocks: true,
        motion: true,
        contrast: false,
        screen: SCREEN,
        scale: 1.0,
        bar: 34.0,
    }
}

pub(super) fn sign(name: &str) -> Arc<ShellDockFaceV1> {
    let text = match name {
        "files" => include_str!("../../src/ui/shell/signs/files.sign").to_string(),
        "shelf" => include_str!("../../src/ui/shell/signs/shelf.sign").to_string(),
        "terminal" => include_str!("../../src/ui/shell/signs/terminal.sign").to_string(),
        "settings" => include_str!("../../src/ui/shell/signs/settings.sign").to_string(),
        "note" => include_str!("../../src/ui/shell/signs/note.sign").to_string(),
        name => std::fs::read_to_string(format!(
            "{}/../../apps/shelf/{name}/share/icon.sign",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    };
    Arc::new(ShellDockFaceV1::Sign(Sign::parse(&text).unwrap()))
}

fn item(key: ShellDockKeyV1, title: &str, face: Arc<ShellDockFaceV1>) -> ShellDockItemV1 {
    ShellDockItemV1 {
        key,
        name: title.to_string(),
        note: String::new(),
        face,
        runs: false,
        front: false,
        count: 0,
    }
}

fn program(name: &str) -> ShellDockKeyV1 {
    ShellDockKeyV1::of_program(name).unwrap()
}

const PROGRAMS: [(&str, &str); 7] = [
    ("memo", "メモ"),
    ("calendar", "カレンダー"),
    ("paint", "おえかき"),
    ("sums", "電卓"),
    ("tiles", "2048"),
    ("timer", "タイマー"),
    ("assemblium", "Assemblium"),
];

fn items() -> Vec<ShellDockItemV1> {
    let mut out = vec![
        item(ShellDockKeyV1::Files, "ファイル", sign("files")),
        item(ShellDockKeyV1::Shelf, "棚", sign("shelf")),
    ];
    for (name, title) in PROGRAMS {
        out.push(item(program(name), title, sign(name)));
    }
    out.push(item(ShellDockKeyV1::Terminal, "端末", sign("terminal")));
    out.push(item(ShellDockKeyV1::Settings, "設定", sign("settings")));
    out
}

fn dock(look: ShellDockLookV1, items: Vec<ShellDockItemV1>) -> ShellAppDockV1 {
    let mut dock = ShellAppDockV1::new();
    dock.set_look(look);
    dock.set_items(items);
    dock
}

/// Steps the clock until nothing moves; how many steps of 16 ms that took.
fn rest(dock: &mut ShellAppDockV1, now: &mut u64) -> usize {
    for step in 0..2000 {
        *now += 16;
        if !dock.step(*now) {
            return step;
        }
    }
    panic!("the dock never comes to rest");
}

fn spot(dock: &ShellAppDockV1, key: ShellDockKeyV1) -> (i32, i32) {
    dock.middle_of(key).expect("it stands there").0
}

#[test]
fn a_sign_under_the_pointer_grows_where_it_stands() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let memo = spot(&dock, program("memo"));
    let small = dock.middle_of(program("memo")).unwrap().1;
    let (from, to) = (
        spot(&dock, ShellDockKeyV1::Files),
        spot(&dock, ShellDockKeyV1::Settings),
    );
    assert_eq!(small, 28);
    dock.point(memo.0, memo.1, true);
    assert!(rest(&mut dock, &mut now) > 3, "it grows on the way");
    let (grown, half) = dock.middle_of(program("memo")).unwrap();
    assert!((grown.0 - memo.0).abs() <= 1, "{memo:?} {grown:?}");
    assert!(half >= 47, "{half}");
    // The others make room for it, and grow less the farther they are.
    let sizes: Vec<i32> = ["calendar", "paint", "sums", "timer"]
        .iter()
        .map(|name| dock.middle_of(program(name)).unwrap().1)
        .collect();
    assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]), "{sizes:?}");
    assert_eq!(*sizes.last().unwrap(), 28);
    // Along the whole dock the sign that is named is the one under the
    // pointer, wherever the others went.
    for x in (from.0..to.0).step_by(7) {
        dock.point(x, memo.1, true);
        rest(&mut dock, &mut now);
        assert!(dock.press(x, memo.1), "{x} from {from:?} to {to:?}");
        let Some(ShellDockDoV1::Open(key)) = dock.release(x, memo.1).pop() else {
            panic!("a press at {x} opens something");
        };
        let ((middle, _), half) = dock.middle_of(key).unwrap();
        assert!((middle - x).abs() <= half + 6, "{x}: {key:?} at {middle}");
    }
    // Off the dock it is as it was.
    dock.point(100, 100, true);
    rest(&mut dock, &mut now);
    assert_eq!(dock.middle_of(program("memo")).unwrap(), (memo, 28));
    assert!(!dock.covers(100, 100));
}

#[test]
fn at_rest_the_dock_is_still() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let first = dock.image().unwrap();
    assert!(!dock.is_stale());
    assert!(!dock.step(now + 5000));
    assert!(!dock.is_stale(), "nothing asks to be drawn again");
    // The same is said again each second: that changes nothing.
    dock.set_items(items());
    assert!(!dock.is_stale());
    assert!(dock.image().unwrap() == first);
    // A place beside the dock is not the dock's.
    dock.point(640, 300, true);
    assert!(!dock.is_stale());
}

#[test]
fn a_sign_is_carried_to_another_place_or_off_the_dock() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let (memo, sums) = (spot(&dock, program("memo")), spot(&dock, program("sums")));
    let order = |out: Vec<ShellDockDoV1>| match out.into_iter().next() {
        Some(ShellDockDoV1::Order(key, order)) if key == program("memo") => order,
        other => panic!("{other:?}"),
    };
    assert!(dock.press(memo.0, memo.1));
    for x in memo.0..=sums.0 + 8 {
        dock.point(x, memo.1 - 6, true);
        now += 16;
        dock.step(now);
    }
    let got = order(dock.release(sums.0 + 8, memo.1 - 6));
    let at = |key| got.iter().position(|k| *k == key).unwrap();
    assert_eq!(at(program("memo")), at(program("sums")) + 1);
    assert_eq!(got.len(), 11);
    rest(&mut dock, &mut now);
    // A short way is a press, not a carry.
    let memo = spot(&dock, program("memo"));
    dock.point(memo.0, memo.1, true);
    dock.press(memo.0, memo.1);
    dock.point(memo.0 + 3, memo.1, true);
    assert_eq!(
        dock.release(memo.0 + 3, memo.1),
        vec![ShellDockDoV1::Open(program("memo"))]
    );
    // Far off the dock it is let go.
    dock.press(memo.0, memo.1);
    dock.point(memo.0, 400, true);
    rest_of(&mut dock, &mut now);
    assert_eq!(
        dock.release(memo.0, 400),
        vec![ShellDockDoV1::Off(program("memo"), (memo.0, 400))]
    );
    // What the system said meanwhile holds once it is let go.
    let left: Vec<_> = items()
        .into_iter()
        .filter(|item| item.key != program("memo"))
        .collect();
    dock.set_items(left);
    rest(&mut dock, &mut now);
    assert!(dock.middle_of(program("memo")).is_none());
}

/// Where the picture of a window is red in the dock's image, on the screen:
/// its left, top, right and bottom, and the red of its middle.
fn red_on(dock: &mut ShellAppDockV1) -> Option<((i32, i32, i32, i32), u32)> {
    let (image, (x0, y0)) = dock.image()?;
    let red = |px: u32| (px >> 16) & 255 > 120 && (px >> 8) & 255 < 40 && px & 255 < 40;
    let mut found: Option<(i32, i32, i32, i32)> = None;
    for (at, px) in image.px.iter().enumerate().filter(|(_, px)| red(**px)) {
        let _ = px;
        let (x, y) = ((at % image.w) as i32 + x0, (at / image.w) as i32 + y0);
        let (l, t, r, b) = found.unwrap_or((x, y, x, y));
        found = Some((l.min(x), t.min(y), r.max(x), b.max(y)));
    }
    let (l, t, r, b) = found?;
    let middle = (((t + b) / 2 - y0) as usize * image.w) + ((l + r) / 2 - x0) as usize;
    Some(((l, t, r, b), (image.px[middle] >> 16) & 255))
}

#[test]
fn a_window_put_away_is_shown_at_its_place_from_its_arrival_on() {
    let small = ShellDockKeyV1::Small(70);
    let picture = Image {
        w: 300,
        h: 200,
        px: vec![0xFFFF_0000; 300 * 200],
    };
    let face = Arc::new(ShellDockFaceV1::Window(picture, None));
    for place in [
        ShellDockPlaceV1::Bottom,
        ShellDockPlaceV1::Left,
        ShellDockPlaceV1::Right,
    ] {
        let mut dock = dock(ShellDockLookV1 { place, ..look() }, items());
        let mut now = 1000;
        rest(&mut dock, &mut now);
        let mut with = items();
        with.push(item(small, "Memo", face.clone()));
        dock.set_items(with);
        // Drawn at every step of its way, as the screen does: what is kept
        // of one step must not be shown wrong at the next.
        let mut steps = 0;
        loop {
            now += 16;
            let moves = dock.step(now);
            if let Some(((l, t, r, b), _)) = red_on(&mut dock) {
                let ((x, y), _) = dock.middle_of(small).unwrap();
                let (dx, dy) = ((l + r) / 2 - x, (t + b) / 2 - y);
                assert!(dx.abs() <= 1 && dy.abs() <= 1, "{place:?} {dx} {dy}");
                // Never out of shape: three to two, less its round corners.
                if b - t > 12 {
                    let ratio = f64::from(r - l + 1) / f64::from(b - t + 1);
                    assert!((ratio - 1.5).abs() < 0.12, "{place:?} {ratio}");
                }
                steps += 1;
            }
            if !moves {
                break;
            }
        }
        assert!(steps > 4, "it comes on the way");
        let ((x, y), half) = dock.middle_of(small).unwrap();
        let ((l, _, r, _), lit) = red_on(&mut dock).unwrap();
        // It fills its place across, which a full dock makes smaller.
        assert!(
            half > 15 && r - l + 2 > half * 2,
            "{place:?} {l} {r} {half}"
        );
        assert_eq!(lit, 255);
        // Pressed it is darker, and nothing beside it is.
        dock.point(x, y, true);
        rest(&mut dock, &mut now);
        let calm = dock.image().unwrap();
        dock.press(x, y);
        let pressed = dock.image().unwrap();
        assert_eq!(calm.1, pressed.1);
        let ((l, t, r, b), lit) = red_on(&mut dock).unwrap();
        assert!((150..200).contains(&lit), "{lit}");
        let width = calm.0.w;
        for (at, _) in calm
            .0
            .px
            .iter()
            .zip(&pressed.0.px)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
        {
            let (px, py) = (
                (at % width) as i32 + calm.1.0,
                (at / width) as i32 + calm.1.1,
            );
            // Its shadow lies a little around it.
            assert!((l - 20..=r + 20).contains(&px) && (t - 20..=b + 20).contains(&py));
        }
    }
}

/// A window goes to the whole of its block from the first step on, while the
/// block still makes its place, and comes out of the whole of it again while
/// it shrinks there.
#[test]
fn the_block_a_window_goes_into_is_whole_while_it_makes_its_place() {
    let small = ShellDockKeyV1::Small(70);
    for place in [
        ShellDockPlaceV1::Bottom,
        ShellDockPlaceV1::Left,
        ShellDockPlaceV1::Right,
    ] {
        let mut dock = dock(
            ShellDockLookV1 {
                place,
                scale: 2.0,
                screen: (SCREEN.0 * 2, SCREEN.1 * 2),
                ..look()
            },
            items(),
        );
        let mut now = 1000;
        assert_eq!(
            dock.block_of(program("memo")),
            None,
            "it stands nowhere yet"
        );
        rest(&mut dock, &mut now);
        // At rest the block is the one that is drawn.
        let memo = dock.block_of(program("memo")).unwrap();
        let (middle, half) = dock.middle_of(program("memo")).unwrap();
        for (own, drawn) in [
            (memo.at.w, half * 2),
            (memo.at.h, half * 2),
            (memo.at.x + half, middle.0),
            (memo.at.y + half, middle.1),
        ] {
            assert!((own - drawn).abs() <= 1, "{memo:?} {middle:?} {half}");
        }
        assert_eq!(memo.flat, place == ShellDockPlaceV1::Bottom);
        assert_eq!(memo.tone, sign("memo").tone());

        let mut with = items();
        with.push(item(small, "Memo", sign("memo")));
        dock.set_items(with);
        assert_eq!(dock.block_of(small), None);
        let edge = |block: &shell::ShellDockBlockV1| match place {
            ShellDockPlaceV1::Bottom => block.at.bottom(),
            ShellDockPlaceV1::Left => block.at.x,
            ShellDockPlaceV1::Right => block.at.right(),
        };
        let mut steps = 0;
        for gone in [false, true] {
            if gone {
                dock.set_items(items());
            }
            while {
                now += 16;
                dock.step(now)
            } {
                let Some(block) = dock.block_of(small) else {
                    assert!(gone, "it is there from the first step on");
                    break;
                };
                assert!(
                    (edge(&block) - edge(&memo)).abs() <= 1,
                    "{place:?} {block:?}"
                );
                // A dock at a side makes its signs smaller for it: a window
                // in small is as large beside them as at rest.
                let sign = dock.block_of(program("memo")).unwrap().at.w as f32;
                let (across, down) = if memo.flat { (1.36, 0.92) } else { (1.0, 0.9) };
                let size = (block.at.w as f32, block.at.h as f32);
                assert!(
                    (size.0 - sign * across).abs() < 2.1 && (size.1 - sign * down).abs() < 2.1,
                    "{place:?} {size:?} {sign}"
                );
                assert!(block.small && !memo.small);
                steps += 1;
                // Where the picture of it is drawn, its middle is too.
                if let Some(((x, y), _)) = dock.middle_of(small) {
                    let along = match place {
                        ShellDockPlaceV1::Bottom => block.at.x + block.at.w / 2 - x,
                        _ => block.at.y + block.at.h / 2 - y,
                    };
                    assert!(along.abs() <= 2, "{place:?} {along}");
                }
            }
        }
        assert!(steps > 8, "{steps}");
    }
}

#[test]
fn a_sign_that_is_let_go_of_comes_apart_and_is_gone() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let still = dock.image().unwrap();
    let memo = spot(&dock, program("memo"));
    dock.press(memo.0, memo.1);
    dock.point(memo.0, 400, true);
    rest_of(&mut dock, &mut now);
    dock.release(memo.0, 400);
    let left = |name: &str| {
        let kept = items().into_iter();
        kept.filter(|item| item.key != program(name))
            .collect::<Vec<_>>()
    };
    dock.set_items(left("memo"));
    dock.point(100, 100, true);
    let above = |dock: &mut ShellAppDockV1| {
        let (image, (_, y0)) = dock.image().unwrap();
        let rows = (440 - y0).clamp(0, image.h as i32) as usize;
        image.px[..rows * image.w]
            .iter()
            .filter(|px| **px != 0)
            .count()
    };
    now += 16;
    assert!(dock.step(now));
    let first = above(&mut dock);
    assert!(first > 100, "{first}");
    let steps = rest(&mut dock, &mut now);
    assert!((20..60).contains(&steps), "{steps}");
    let (image, (_, y0)) = dock.image().unwrap();
    assert!(y0 > 440 && image.h <= still.0.h, "nothing of it is left");
}

/// A few steps with something carried, which never comes to rest.
fn rest_of(dock: &mut ShellAppDockV1, now: &mut u64) {
    for _ in 0..40 {
        *now += 16;
        dock.step(*now);
    }
}

#[test]
fn a_sign_leaps_until_its_window_is_there() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let ground = spot(&dock, program("timer")).1;
    dock.leaps(program("timer"), now);
    let mut top = ground;
    for _ in 0..200 {
        now += 16;
        assert!(dock.step(now));
        top = top.min(spot(&dock, program("timer")).1);
    }
    assert!((30..40).contains(&(ground - top)), "{ground} {top}");
    assert!(dock.is_leaping(program("timer")));
    dock.landed(program("timer"), now);
    assert!(
        rest(&mut dock, &mut now) <= 36,
        "the leap it is in is its last"
    );
    assert_eq!(spot(&dock, program("timer")).1, ground);
    // Without motion nothing leaps and everything is where it goes at once.
    dock.set_look(ShellDockLookV1 {
        motion: false,
        ..look()
    });
    dock.leaps(program("timer"), now);
    assert_eq!(rest(&mut dock, &mut now), 0);
}

#[test]
fn the_keyboard_goes_along_the_dock() {
    let mut all = items();
    all.insert(
        9,
        item(ShellDockKeyV1::Rule, "", Arc::new(ShellDockFaceV1::Rule)),
    );
    let mut dock = dock(look(), all);
    let mut now = 1000;
    rest(&mut dock, &mut now);
    assert_eq!(dock.key(ShellDockMoveV1::Next), None);
    dock.set_keys(true);
    let mut seen = Vec::new();
    for _ in 0..11 {
        let Some(ShellDockDoV1::Open(key)) = dock.key(ShellDockMoveV1::Open) else {
            panic!("Enter opens what is chosen");
        };
        seen.push(key);
        dock.key(ShellDockMoveV1::Next);
        rest(&mut dock, &mut now);
    }
    assert!(!seen.contains(&ShellDockKeyV1::Rule));
    assert_eq!(
        (seen[0], seen[10]),
        (ShellDockKeyV1::Files, ShellDockKeyV1::Settings)
    );
    // Around to the first; its menu stands over it.
    let Some(ShellDockDoV1::Menu(Some(ShellDockKeyV1::Files), at)) =
        dock.key(ShellDockMoveV1::Menu)
    else {
        panic!("its menu opens");
    };
    assert_eq!(at.0, spot(&dock, ShellDockKeyV1::Files).0);
    dock.menu_closed();
    dock.set_keys(false);
    rest(&mut dock, &mut now);
    assert_eq!(dock.middle_of(ShellDockKeyV1::Files).unwrap().1, 28);
}

#[test]
fn the_dock_fits_every_edge_and_hides_when_it_is_told() {
    for place in [
        ShellDockPlaceV1::Left,
        ShellDockPlaceV1::Bottom,
        ShellDockPlaceV1::Right,
    ] {
        for (screen, scale) in [((1024, 768), 1.0), ((1280, 720), 1.0), ((2560, 1440), 2.0)] {
            let look = ShellDockLookV1 {
                place,
                screen,
                scale,
                hides: true,
                ..look()
            };
            let mut dock = dock(look, items());
            let mut now = 1000;
            dock.point(screen.0 / 2, screen.1 / 2, true);
            rest(&mut dock, &mut now);
            assert!(dock.image().is_none(), "{place:?}: it is away");
            // At the edge it comes, whole and on the screen.
            let edge = match place {
                ShellDockPlaceV1::Left => (1, screen.1 / 2),
                ShellDockPlaceV1::Bottom => (screen.0 / 2, screen.1 - 2),
                ShellDockPlaceV1::Right => (screen.0 - 2, screen.1 / 2),
            };
            dock.point(edge.0, edge.1, true);
            rest(&mut dock, &mut now);
            let (image, at) = dock.image().unwrap();
            assert!(at.0 >= 0 && at.0 + image.w as i32 <= screen.0);
            assert!(at.1 >= 0 && at.1 + image.h as i32 <= screen.1);
            for item in items() {
                let ((x, y), half) = dock.middle_of(item.key).unwrap();
                assert!(
                    x - half >= 0 && x + half <= screen.0,
                    "{place:?} {screen:?}"
                );
                assert!(
                    y - half >= 0 && y + half <= screen.1,
                    "{place:?} {screen:?}"
                );
            }
        }
    }
}

/// The composition with the dock set so, written and read back both ways.
fn read_back(set: ShellDockSetV1) -> ShellDockSetV1 {
    let cfg = ShellConfigV1::DEFAULT.with_dock(set);
    let mut text = String::new();
    shell::write_shell_config(&cfg, &mut text).unwrap();
    let from_text =
        shell::parse_shell_config(&text).unwrap_or_else(|why| panic!("{why:?}: {text}"));
    let mut json = String::new();
    shell::write_shell_settings_json(&cfg, &mut json).unwrap();
    let from_json =
        shell::parse_shell_settings_json(&json).unwrap_or_else(|why| panic!("{why:?}: {json}"));
    assert_eq!(from_text.dock, from_json.dock, "{text}{json}");
    from_text.dock
}

/// The notes stand on the dock while they are open, and for good only when
/// the person says so.
#[test]
fn the_notes_are_on_the_dock_when_they_are_kept_there() {
    use ShellDockKeyV1::{Files, Notes, Settings, Shelf, Terminal};
    let some = [program("memo"), program("sums")];
    let usual = ShellDockSetV1::DEFAULT;
    let shown = usual.arranged(some.iter().copied());
    assert!(!shown.contains(&Notes));
    assert!(Notes.is_kept());
    assert_eq!(
        ShellDockKeyV1::from_word(Notes.word().unwrap()),
        Some(Notes)
    );

    // They stay where they stood while they ran: before the terminal.
    let kept = usual.with_kept(Notes, true, &shown);
    let with = [Files, Shelf, some[0], some[1], Notes, Terminal, Settings];
    assert_eq!(kept.arranged(some.iter().copied()), with);
    assert!(kept.is_valid());
    assert_eq!(kept.with_kept(Notes, true, &with), kept);
    // A program that comes later is there too.
    let more = [some[0], some[1], program("tiles")];
    assert!(kept.arranged(more.iter().copied()).contains(&more[2]));

    // Taken off, everything else stays as it is, in any order.
    let without = kept.with_kept(Notes, false, &with);
    assert_eq!(without.arranged(some.iter().copied()), shown);
    let turned = [Terminal, Notes, some[1], Shelf, some[0], Settings, Files];
    let own = kept.ordered(&turned).with_kept(Notes, false, &turned);
    let rest = [Terminal, some[1], Shelf, some[0], Settings, Files];
    assert_eq!(own.arranged(some.iter().copied()), rest);
}

/// The desktop's own window of the files and the store's program for them
/// have one sign. A dock from before there was the window keeps what the
/// person did with the program's: where it stands, or that it is off.
#[test]
fn one_sign_stands_for_the_files_wherever_the_program_s_was_put() {
    use ShellDockKeyV1::{Files, Settings, Shelf, Terminal};
    let memo = program("memo");
    for word in ["@files", "files"] {
        assert_eq!(ShellDockKeyV1::from_word(word), Some(Files));
    }
    assert_eq!(program("files"), Files);
    assert!(Files.is_kept());
    let arranged = |set: ShellDockSetV1, programs: &[ShellDockKeyV1]| {
        assert_eq!(read_back(set), set);
        set.arranged(programs.iter().copied())
    };
    let usual = ShellDockSetV1::DEFAULT;
    for there in [&[memo][..], &[memo, Files]] {
        let first = [Files, Shelf, memo, Terminal, Settings];
        assert_eq!(arranged(usual, there), first);
        let saved = |text: &str| shell::parse_shell_config(text).unwrap().dock;
        let put = saved("dock.order = @terminal, memo, files, @shelf, @settings\n");
        let own = [Terminal, memo, Files, Shelf, Settings];
        assert_eq!(arranged(put, there), own);
        let off = saved("dock.off = files\n");
        assert_eq!(arranged(off, there), first[1..]);
        assert_eq!(
            arranged(off.with_kept(Files, true, &first[1..]), there),
            first
        );
        // One that knows of neither has it behind the others.
        let without = saved("dock.order = @terminal, @settings, @shelf, memo\n");
        let joined = [Terminal, Settings, Shelf, memo, Files];
        assert_eq!(arranged(without, there), joined);
    }
    let twice = "dock.order = files, @files\n";
    assert!(shell::parse_shell_config(twice).is_err());
    // There is one window of them.
    let window = ShellDockWindowV1 {
        id: 48,
        title: "ファイル",
        front: true,
        away: false,
    };
    assert_eq!(
        labels(&shell::shell_dock_menu(Files, &[window], true)),
        ["ファイル", "ドックに残す", "すべてしまう", "終了"]
    );
}

#[test]
fn how_the_dock_is_set_is_saved_with_the_composition() {
    let usual = ShellDockSetV1::DEFAULT;
    assert_eq!(read_back(usual), usual);
    // A composition from before the dock says nothing of it, and gets it.
    assert_eq!(shell::parse_shell_config("").unwrap().dock, usual);
    let mut text = String::new();
    shell::write_shell_config(&ShellConfigV1::DEFAULT, &mut text).unwrap();
    assert!(!text.contains("dock."), "{text}");
    for show in ShellDockShowV1::ALL {
        for place in [
            ShellDockPlaceV1::Left,
            ShellDockPlaceV1::Bottom,
            ShellDockPlaceV1::Right,
        ] {
            let set = ShellDockSetV1 {
                place,
                show,
                size: 72,
                grow: 100,
                blocks: false,
                ..usual
            };
            assert_eq!(read_back(set), set);
        }
    }
    let shown = usual.arranged(PROGRAMS.iter().map(|(name, _)| program(name)));
    let mut order = shown.clone();
    order.rotate_left(3);
    let set = usual
        .ordered(&order)
        .with_kept(program("sums"), false, &order);
    assert_eq!(read_back(set), set);
    for refused in [
        "dock.size = 12",
        "dock.grow = 105",
        "dock.show = sometimes",
        "dock.order = memo, memo",
        "dock.order = ../memo",
        "dock.where = here",
        "dock.order = memo\ndock.off = memo",
    ] {
        assert!(shell::parse_shell_config(refused).is_err(), "{refused}");
    }
}

#[test]
fn the_person_s_order_stands_and_what_is_new_joins_it() {
    let there = |names: &[&str]| -> Vec<ShellDockKeyV1> {
        names.iter().map(|name| program(name)).collect()
    };
    let (some, more) = (
        there(&["calendar", "memo", "sums"]),
        there(&["calendar", "memo", "sums", "tiles"]),
    );
    let usual = ShellDockSetV1::DEFAULT;
    use ShellDockKeyV1::{Files, Settings, Shelf, Terminal};
    assert_eq!(
        usual.arranged(some.iter().copied()),
        [vec![Files, Shelf], some.clone(), vec![Terminal, Settings]].concat()
    );
    let own = [
        Terminal,
        program("sums"),
        Shelf,
        program("memo"),
        program("calendar"),
        Settings,
        Files,
    ];
    let set = usual.ordered(&own);
    assert_eq!(set.arranged(some.iter().copied()), own);
    // What was installed since stands behind them; what is gone leaves no
    // hole, and is back at its place when it is back.
    let with_new = set.arranged(more.iter().copied());
    assert_eq!(with_new[..7], own);
    assert_eq!(with_new[7..], [program("tiles")]);
    let gone = set.arranged(there(&["calendar", "sums"]).into_iter());
    assert_eq!(
        gone,
        [
            Terminal,
            program("sums"),
            Shelf,
            program("calendar"),
            Settings,
            Files
        ]
    );
    assert_eq!(set.arranged(some.iter().copied()), own);
    // Taken off, it stays off whatever is installed, and comes back when it
    // is kept again.
    let off = set.with_kept(Shelf, false, &own);
    assert!(off.is_valid());
    assert!(!off.arranged(more.iter().copied()).contains(&Shelf));
    let back = off.with_kept(Shelf, true, &off.arranged(some.iter().copied()));
    assert!(back.arranged(some.iter().copied()).contains(&Shelf));
    let plain = usual.with_kept(
        program("memo"),
        false,
        &usual.arranged(some.iter().copied()),
    );
    assert_eq!(
        plain.arranged(more.iter().copied()),
        [
            Files,
            Shelf,
            program("calendar"),
            program("sums"),
            program("tiles"),
            Terminal,
            Settings
        ]
    );
    // More than there is room for: those that found some keep their order,
    // and no sign is lost.
    let many: Vec<ShellDockKeyV1> = (0..40)
        .rev()
        .map(|at| program(&format!("a-program-{at:02}")))
        .collect();
    let set = usual.ordered(&many);
    let all = set.arranged(many.iter().rev().copied());
    assert_eq!(all.len(), many.len() + 4);
    assert_eq!(all[..12], many[..12]);
    assert_eq!(read_back(set), set);
}

fn labels(menu: &ShellMenuV1) -> Vec<&'static str> {
    menu.items().map(|item| item.label).collect()
}

fn entry(menu: &ShellMenuV1, label: &str) -> ShellMenuItemV1 {
    menu.items()
        .find(|item| item.label == label)
        .unwrap_or_else(|| panic!("{label} in {:?}", labels(menu)))
}

#[test]
fn the_menu_of_a_sign_offers_its_windows_and_what_can_be_done() {
    let memo = program("memo");
    let window = |id, title, front, away| ShellDockWindowV1 {
        id,
        title,
        front,
        away,
    };
    let menu =
        |key, windows: &[ShellDockWindowV1], kept| shell::shell_dock_menu(key, windows, kept);
    let still = menu(memo, &[], true);
    assert_eq!(labels(&still), ["開く", "ドックに残す"]);
    assert!(entry(&still, "ドックに残す").mark);
    assert_eq!(
        entry(&still, "ドックに残す").does,
        ShellMenuDoV1::Dock(ShellDockPickV1::Keep(memo, false))
    );
    let two = [
        window(400, "買い物", true, false),
        window(401, "日記", false, true),
    ];
    let runs = menu(memo, &two, false);
    assert_eq!(
        labels(&runs),
        [
            "買い物",
            "日記",
            "新しい窓",
            "ドックに残す",
            "すべてしまう",
            "終了"
        ]
    );
    assert!(entry(&runs, "買い物").mark && !entry(&runs, "日記").mark);
    assert_eq!(entry(&runs, "日記").note, Some("しまってあります"));
    assert_eq!(entry(&runs, "日記").does, ShellMenuDoV1::Show(401));
    assert!(entry(&runs, "終了").grave);
    assert_eq!(
        entry(&runs, "ドックに残す").does,
        ShellMenuDoV1::Dock(ShellDockPickV1::Keep(memo, true))
    );
    let put_away = menu(memo, &[two[1]], true);
    assert_eq!(
        entry(&put_away, "すべて出す").does,
        ShellMenuDoV1::Dock(ShellDockPickV1::Away(memo, false))
    );
    // A program of the image has no package it could be kept or started by.
    let guest = menu(ShellDockKeyV1::Guest(400), &two[..1], false);
    assert_eq!(labels(&guest), ["買い物", "すべてしまう", "終了"]);
    // The terminal has a first window that is none of the others.
    let terminal = menu(ShellDockKeyV1::Terminal, &[], true);
    assert_eq!(labels(&terminal), ["開く", "新しい窓", "ドックに残す"]);
    let small = menu(ShellDockKeyV1::Small(401), &[], false);
    assert_eq!(labels(&small), ["元に戻す", "閉じる"]);
    assert_eq!(
        entry(&small, "閉じる").does,
        ShellMenuDoV1::Act(ShellActionV1::CloseWindow(401))
    );
    // With as many windows as there are, the rest of the menu is there.
    let many: Vec<ShellDockWindowV1> = (0..20)
        .map(|at| window(400 + at, "w", false, false))
        .collect();
    let full = menu(memo, &many, true);
    assert!(labels(&full).ends_with(&["新しい窓", "ドックに残す", "すべてしまう", "終了"]));
}

#[test]
fn the_dock_is_set_from_its_own_menu_and_found_again_when_it_is_gone() {
    let usual = ShellDockSetV1::DEFAULT;
    let set_by = |set: ShellDockSetV1, label: &str| -> ShellDockSetV1 {
        match entry(&shell::shell_dock_own_menu(set), label).does {
            ShellMenuDoV1::Dock(ShellDockPickV1::Set(next)) => next,
            other => panic!("{label}: {other:?}"),
        }
    };
    let marks = |set: ShellDockSetV1| -> Vec<&'static str> {
        let menu = shell::shell_dock_own_menu(set);
        menu.items()
            .filter(|item| item.mark)
            .map(|item| item.label)
            .collect()
    };
    assert_eq!(
        marks(usual),
        [
            "ドックをいつも出す",
            "近づくと大きくする",
            "印に台を付ける",
            "下に置く"
        ]
    );
    let edge = set_by(usual, "マウスを端に寄せたら出す");
    assert_eq!(edge.show, ShellDockShowV1::Edge);
    let left = set_by(edge, "左に置く");
    assert_eq!(
        (left.place, left.show),
        (ShellDockPlaceV1::Left, ShellDockShowV1::Edge)
    );
    let still = set_by(set_by(left, "近づくと大きくする"), "印に台を付ける");
    assert_eq!((still.grow, still.blocks), (100, false));
    assert_eq!(marks(still), ["マウスを端に寄せたら出す", "左に置く"]);
    assert_eq!(set_by(still, "近づくと大きくする").grow, usual.grow);
    // Larger and smaller as far as it goes, and every step is a dock that
    // can be saved.
    let mut large = usual;
    for _ in 0..20 {
        large = set_by(large, "印を大きくする");
        assert!(large.is_valid());
    }
    assert!(!entry(&shell::shell_dock_own_menu(large), "印を大きくする").enabled);
    assert!(entry(&shell::shell_dock_own_menu(large), "印を小さくする").enabled);
    // Never shown, it can not be pressed: the sea it stood over brings it
    // back.
    let never = set_by(usual, "ドックを出さない");
    assert_eq!(never.show, ShellDockShowV1::Never);
    let sea = shell::shell_menu(
        ShellMenuTargetV1::Sea,
        ShellMenuAboutV1 {
            dock: never,
            ..Default::default()
        },
    );
    assert!(entry(&sea, "ドックを出さない").mark);
    assert_eq!(
        entry(&sea, "ドックをいつも出す").does,
        ShellMenuDoV1::Dock(ShellDockPickV1::Set(usual))
    );
}

#[test]
fn a_menu_stands_by_the_sign_it_is_of_on_the_screen() {
    let menus = [
        shell::shell_dock_own_menu(ShellDockSetV1::DEFAULT),
        shell::shell_dock_menu(program("memo"), &[], true),
    ];
    for quarters in [4, 6, 8] {
        shell::set_shell_scale_for_tests(DisplayScale::from_quarters(quarters));
        let px = |units: i32| units * quarters as i32 / 4;
        let (w, h) = (px(1280), px(720));
        for preset in ShellThemePresetV1::ALL {
            let th = preset.theme();
            for menu in &menus {
                // It answers in a rectangle within its image: where that is.
                let (mw, mh) = menu.size(&th);
                let on_row = |x: i32| menu.hit(&th, x, mh / 2).is_some();
                let on_column = |y: i32| menu.hit(&th, mw / 2, y).is_some();
                let left = (0..mw).find(|x| on_row(*x)).unwrap();
                let right = (0..mw).rev().find(|x| on_row(*x)).unwrap();
                let top = (0..mh).find(|y| on_column(*y)).unwrap();
                let bottom = (0..mh).rev().find(|y| on_column(*y)).unwrap();
                assert!(right - left >= px(184) - 1 && bottom - top >= px(62));
                let (low, side) = (h - px(80), w - px(80));
                for (place, spots) in [
                    (ShellDockPlaceV1::Bottom, [(px(20), low), (w - px(20), low)]),
                    (
                        ShellDockPlaceV1::Left,
                        [(px(80), px(60)), (px(80), h - px(20))],
                    ),
                    (
                        ShellDockPlaceV1::Right,
                        [(side, px(60)), (side, h - px(20))],
                    ),
                ] {
                    for spot in spots {
                        // All of it is on the screen, and none over the sign.
                        let at = menu.place_by(&th, spot, place, (w, h));
                        assert!(at.0 + left >= 0 && at.0 + right < w, "{place:?} {spot:?}");
                        assert!(at.1 + top >= 0 && at.1 + bottom < h, "{place:?} {spot:?}");
                        assert!(match place {
                            ShellDockPlaceV1::Bottom => at.1 + bottom < spot.1,
                            ShellDockPlaceV1::Left => at.0 + left > spot.0,
                            ShellDockPlaceV1::Right => at.0 + right < spot.0,
                        });
                    }
                }
            }
        }
        shell::set_shell_scale_for_tests(None);
    }
}

/// `cargo test … dock_menu_preview -- --ignored`: the menus of the dock in
/// every look, for a look with the eyes.
#[test]
#[ignore]
fn dock_menu_preview() {
    let Ok(out) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    shell::set_shell_scale_for_tests(DisplayScale::from_quarters(8));
    let windows = [
        ShellDockWindowV1 {
            id: 400,
            title: "買い物のメモ",
            front: true,
            away: false,
        },
        ShellDockWindowV1 {
            id: 401,
            title: "日記",
            front: false,
            away: true,
        },
    ];
    let sea = ShellMenuAboutV1::default();
    let mut menus = [
        shell::shell_dock_menu(program("memo"), &windows, true),
        shell::shell_dock_own_menu(ShellDockSetV1::DEFAULT),
        shell::shell_menu(ShellMenuTargetV1::Sea, sea),
        shell::shell_menu(ShellMenuTargetV1::Terminal(Some(44)), sea),
    ];
    menus[0].chosen = Some(1);
    menus[1].chosen = Some(5);
    menus[2].chosen = Some(0);
    menus[3].chosen = Some(7);
    let (w, h) = (2720usize, 960usize);
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        let mut ground = Image::new(w, h);
        ground.round(Place::new(0.0, 0.0, w as f32, h as f32), 0.0, |t| {
            let part = |at: usize| {
                (f32::from(th.ground[at]) * (1.0 - t) + f32::from(th.card[at]) * t) as u8
            };
            ([part(0), part(1), part(2)], 1.0)
        });
        let mut x = 20;
        for menu in &menus {
            let began = std::time::Instant::now();
            let drawn = menu.image(th, [0x7A, 0xA8, 0xFF]);
            let took = began.elapsed().as_secs_f32() * 1000.0;
            println!("menu: {}x{} {took:.2} ms", drawn.w, drawn.h);
            let mut image = Image::new(drawn.w as usize, drawn.h as usize);
            for row in 0..image.h {
                for col in 0..image.w {
                    image.px[row * image.w + col] = drawn.pixel(col as i32, row as i32);
                }
            }
            ground.image(&image, x, 10, 1.0);
            x += image.w as i32 + 10;
        }
        let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in &ground.px {
            bytes.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, *px as u8]);
        }
        std::fs::write(format!("{out}_dock_menu_{}.ppm", preset.name()), bytes).unwrap();
    }
    shell::set_shell_scale_for_tests(None);
}

/// `cargo test … dock_preview -- --ignored`: the dock over a dark ground, for
/// a look with the eyes.
#[test]
#[ignore]
fn dock_preview() {
    let Ok(out) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let mut window = Image::new(300, 200);
    window.round(Place::new(0.0, 0.0, 300.0, 200.0), 0.0, |t| {
        ([20, 24, (40.0 + 60.0 * t) as u8], 1.0)
    });
    window.round(Place::new(20.0, 24.0, 160.0, 12.0), 6.0, |_| {
        ([220; 3], 1.0)
    });
    window.round(Place::new(20.0, 50.0, 250.0, 120.0), 10.0, |_| {
        ([70, 90, 150], 1.0)
    });
    let full = |scale: f32| {
        let mut all = items();
        for (at, front) in [(2, false), (4, true), (9, false)] {
            (all[at].runs, all[at].front) = (true, front);
        }
        all[1].count = 2;
        all[2].note = "窓 2つ".to_string();
        // The notes are open: they come before the terminal.
        let at = all.len() - 2;
        all.insert(at, item(ShellDockKeyV1::Notes, "ノート", sign("note")));
        all[at].runs = true;
        all.push(item(
            ShellDockKeyV1::Rule,
            "",
            Arc::new(ShellDockFaceV1::Rule),
        ));
        all.push(item(
            ShellDockKeyV1::Small(90),
            "カレンダー",
            Arc::new(ShellDockFaceV1::Window(
                window.clone(),
                Some(sign("calendar")),
            )),
        ));
        let look = ShellDockLookV1 {
            scale,
            screen: ((1280.0 * scale) as i32, (720.0 * scale) as i32),
            ..look()
        };
        dock(look, all)
    };
    type Set = Box<dyn Fn(&mut ShellAppDockV1, &mut u64)>;
    let over = |key: ShellDockKeyV1, steps: usize| -> Set {
        Box::new(move |dock, now| {
            let at = spot(dock, key);
            dock.point(at.0, at.1, true);
            for _ in 0..steps {
                *now += 16;
                dock.step(*now);
            }
        })
    };
    let cases: Vec<(&str, f32, Set)> = vec![
        ("dock_rest", 2.0, Box::new(|_, _| {})),
        ("dock_hover", 2.0, over(program("memo"), 60)),
        ("dock_moving", 2.0, over(program("timer"), 7)),
        ("dock_files", 2.0, over(ShellDockKeyV1::Files, 60)),
        ("dock_notes", 2.0, over(ShellDockKeyV1::Notes, 60)),
        ("dock_small", 2.0, over(ShellDockKeyV1::Small(90), 60)),
        (
            "dock_off",
            2.0,
            Box::new(|dock, now| {
                let at = spot(dock, program("tiles"));
                dock.press(at.0, at.1);
                dock.point(at.0 + 60, at.1 - 330, true);
                rest_of(dock, now);
            }),
        ),
        ("dock_one", 1.0, over(program("paint"), 60)),
        (
            "dock_keys",
            1.0,
            Box::new(|dock, now| {
                dock.set_keys(true);
                for _ in 0..3 {
                    dock.key(ShellDockMoveV1::Next);
                }
                rest_of(dock, now);
            }),
        ),
    ];
    for (name, scale, set) in cases {
        shell::set_shell_scale_for_tests(DisplayScale::from_quarters((scale * 4.0) as u32));
        let mut dock = full(scale);
        let mut now = 1000;
        rest(&mut dock, &mut now);
        if name == "dock_rest" {
            for item in items() {
                println!("{} {:?}", item.name, dock.middle_of(item.key));
            }
        }
        set(&mut dock, &mut now);
        let began = std::time::Instant::now();
        let mut drawn = None;
        for _ in 0..10 {
            drawn = dock.image();
        }
        let took = began.elapsed().as_secs_f32() * 100.0;
        let (image, at) = drawn.unwrap();
        println!("{name}: {}x{} at {at:?}, {took:.2} ms", image.w, image.h);
        let (w, h) = ((1280.0 * scale) as usize, (260.0 * scale) as usize);
        let top = (720.0 * scale) as i32 - h as i32;
        let mut ground = Image::new(w, h);
        ground.round(Place::new(0.0, 0.0, w as f32, h as f32), 0.0, |t| {
            ([10, 14, (34.0 - 16.0 * t) as u8], 1.0)
        });
        ground.round(
            Place::new(300.0 * scale, 0.0, 420.0 * scale, 190.0 * scale),
            0.0,
            |_| ([226, 228, 236], 1.0),
        );
        ground.image(&image, at.0, at.1 - top, 1.0);
        let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in &ground.px {
            bytes.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, *px as u8]);
        }
        std::fs::write(format!("{out}_{name}.ppm"), bytes).unwrap();
        shell::set_shell_scale_for_tests(None);
    }
}

#[test]
fn the_signs_are_counted_up_to_the_line() {
    let mut all = items();
    all.push(item(ShellDockKeyV1::Rule, "", sign("shelf")));
    all.push(item(ShellDockKeyV1::Small(90), "メモ", sign("memo")));
    let dock = dock(look(), all);
    assert_eq!(dock.nth(0), None);
    assert_eq!(dock.nth(1), Some(ShellDockKeyV1::Files));
    assert_eq!(dock.nth(3), Some(program("memo")));
    assert_eq!(dock.nth(11), Some(ShellDockKeyV1::Settings));
    assert_eq!(dock.nth(12), None);
}

/// The plate of a name and the words on it go together: half gone, the words
/// still stand out on it.
#[test]
fn a_name_fades_with_its_words() {
    let mut dock = dock(look(), items());
    let mut now = 1000;
    rest(&mut dock, &mut now);
    let memo = spot(&dock, program("memo"));
    dock.point(memo.0, memo.1, true);
    rest(&mut dock, &mut now);
    // The darkest and the lightest pixel above the signs, where the name is.
    let name = |dock: &mut ShellAppDockV1| -> Option<(u32, u32)> {
        let (image, at) = dock.image()?;
        let foot = (memo.1 - 70 - at.1).max(0) as usize;
        let light = |px: u32| (px >> 8) & 0xFF;
        let plate: Vec<u32> = image.px[..foot.min(image.h) * image.w]
            .chunks(image.w)
            .filter_map(|row| {
                // A row through the words: light at both ends of the plate.
                let on = |px: &u32| (px >> 24) > 40 && light(*px) * 2 > (px >> 24);
                let (from, to) = (row.iter().position(on)?, row.iter().rposition(on)?);
                Some(row[from..=to].to_vec())
            })
            .flatten()
            .collect();
        let (dark, bright) = (
            plate.iter().map(|px| light(*px)),
            plate.iter().map(|px| light(*px)),
        );
        Some((dark.min()?, bright.max()?))
    };
    let (dark, bright) = name(&mut dock).expect("a name");
    assert!(dark < 40 && bright > 220, "{dark} {bright}");
    dock.point(memo.0, memo.1 - 400, true);
    let mut halfway = 0;
    for _ in 0..12 {
        now += 16;
        dock.step(now);
        if let Some((dark, bright)) = name(&mut dock)
            && (60..180).contains(&bright)
        {
            halfway += 1;
            assert!(dark * 2 < bright, "{dark} {bright}");
        }
    }
    assert!(halfway > 0, "it fades on the way");
}
