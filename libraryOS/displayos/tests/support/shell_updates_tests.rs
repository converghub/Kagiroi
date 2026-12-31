//! The updates view (`ui::shell::updates`): what it says of a board it was
//! given, and what its parts do for the pointer and the keyboard.

use super::shell::{
    self, ShellConfigV1, ShellFocusV1, ShellHitV1, ShellIoV1, ShellLayoutV1, ShellMomentV1,
    ShellPackageStateV1 as State, ShellPackageV1, ShellReachV1 as Reach, ShellShelfItemV1,
    ShellShelfStandV1 as Stand, ShellSnapshotV1, ShellStoreyV1 as Storey, ShellThemePresetV1,
    ShellUpdateChangeV1, ShellUpdateMakingV1, ShellUpdateWaitingV1, ShellUpdateWayV1 as Way,
    ShellUpdatesKeyV1 as Key, ShellUpdatesPressV1 as Press, ShellUpdatesV1, ShellViewV1,
};
use super::{
    REGION_RAIL, REGION_VIEW, SIZES, base, layout, layout_with, render, sample_snapshot, viewing,
};

/// What the view shows is one list for the whole process.
pub(super) static PUBLISHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

const MARK: u64 = 0x1234_5678_9abc_def0;

fn package(storey: Storey, name: &str, version: &str, state: State) -> ShellPackageV1 {
    ShellPackageV1 {
        storey,
        name: name.into(),
        version: version.into(),
        state,
        reach: None,
        opens: None,
    }
}

/// A program that is held to what it asked for.
fn held(name: &str, version: &str, reach: [Reach; 3]) -> ShellPackageV1 {
    ShellPackageV1 {
        reach: Some(reach),
        // The name a person reads is not the package's.
        opens: Some(format!("pkg run {}", name.replace("メモ", "memo"))),
        ..package(Storey::Programs, name, version, State::Rests)
    }
}

fn change(storey: Storey, name: &str, from: &str, to: &str, way: Way) -> ShellUpdateChangeV1 {
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    ShellUpdateChangeV1 {
        storey,
        name: name.into(),
        from: some(from),
        to: some(to),
        news: match (name, to) {
            ("メモ", "1.5.0") => some("見出しを付けて、折りたためる"),
            ("デスクトップ本体", _) => some("直した所: update_board.rs ほか 2 個"),
            _ => None,
        },
        way,
    }
}

fn moment(own: bool, number: u64, now: bool, brought: &str, turns: &[&str]) -> ShellMomentV1 {
    ShellMomentV1 {
        own,
        number,
        now,
        failed: false,
        brought: brought.into(),
        turns: turns.iter().map(|turn| turn.to_string()).collect(),
        // Of the first, nothing; of the others, what most of them hold.
        holds: if number > 1 {
            vec!["メモ".into()]
        } else {
            Vec::new()
        },
    }
}

/// A desktop that has been used for a while; nothing waits.
pub(super) fn calm() -> ShellUpdatesV1 {
    ShellUpdatesV1 {
        store: true,
        undo: true,
        packages: vec![
            held(
                "メモ",
                "1.4.0",
                [Reach::Change, Reach::Hidden, Reach::Change],
            ),
            held("kazoe", "2.0", [Reach::Look, Reach::Hidden, Reach::Hidden]),
            package(Storey::Services, "clock", "1.1", State::Runs),
            package(Storey::Services, "サービスの監督", "0.1.0", State::Runs),
            package(Storey::Desktop, "デスクトップ本体", "1.2", State::Runs),
            package(Storey::Kernel, "カーネル", "起動した版", State::Runs),
        ],
        moments: vec![
            moment(
                true,
                1,
                false,
                "",
                &["メモ 1.4.0 を外す", "kazoe 2.0 を外す"],
            ),
            moment(
                true,
                2,
                false,
                "メモ 1.3.0",
                &["メモ 1.4.0 → 1.3.0", "kazoe 2.0 を外す"],
            ),
            moment(
                true,
                3,
                false,
                "kazoe 1.0",
                &["メモ 1.4.0 → 1.3.0", "kazoe 2.0 → 1.0"],
            ),
            moment(true, 4, false, "kazoe 2.0", &["メモ 1.4.0 → 1.3.0"]),
            moment(true, 5, true, "メモ 1.4.0", &[]),
            moment(false, 1, false, "", &["デスクトップ本体 1.2 を外す"]),
            moment(false, 2, true, "デスクトップ本体 1.2", &[]),
        ],
        past: vec![
            "14:06 メモ 1.3.0 → 1.4.0 を入れた".into(),
            "14:02 デスクトップ本体 起動した版 → 1.2  動かしたまま（読み込み 412 ミリ秒）".into(),
            "13:55 clock 1.0 → 1.1  動かしたまま（止まったのは 38 ミリ秒）".into(),
        ],
        ..ShellUpdatesV1::default()
    }
}

/// One of the shelf; `mark` names the version there, `mark + 100` the one in
/// use.
fn offer(mark: u64, name: &str, about: &str, stands: Stand) -> ShellShelfItemV1 {
    let brought: Option<&[u8]> = match name {
        "メモ" => Some(include_bytes!("../../../../apps/shelf/memo/share/icon.png")),
        "電卓" => Some(include_bytes!("../../../../apps/shelf/sums/share/icon.png")),
        "タイマー" => Some(include_bytes!(
            "../../../../apps/shelf/timer/share/icon.png"
        )),
        "おえかき" => Some(include_bytes!(
            "../../../../apps/shelf/paint/share/icon.png"
        )),
        "2048" => Some(include_bytes!(
            "../../../../apps/shelf/tiles/share/icon.png"
        )),
        "カレンダー" => Some(include_bytes!(
            "../../../../apps/shelf/calendar/share/icon.png"
        )),
        "ファイル" => Some(include_bytes!(
            "../../../../apps/shelf/files/share/icon.png"
        )),
        "Assemblium" => Some(include_bytes!(
            "../../../../apps/shelf/assemblium/share/icon.png"
        )),
        _ => None,
    };
    let picture = brought.map(|png| shell::shell_picture(png).expect("a picture"));
    ShellShelfItemV1 {
        name: name.into(),
        picture: picture.unwrap_or_else(|| shell::shell_emblem(name)),
        about: about.into(),
        news: None,
        version: "1.1".into(),
        mark,
        stands,
        reach: Some([Reach::Hidden, Reach::Hidden, Reach::Hidden]),
        uses: vec!["画面".into()],
        opens: Some(format!("pkg run app-{mark}")),
    }
}

fn other(version: &str, mark: u64, newer: bool) -> Stand {
    Stand::Other {
        version: version.into(),
        mark,
        newer,
    }
}

/// [`calm`], with a shelf.
pub(super) fn with_shelf(more: usize) -> ShellUpdatesV1 {
    let mut shelf = vec![
        offer(
            1,
            "メモ",
            "書いたそばから残る、1 枚のメモ帳",
            Stand::InUse(101),
        ),
        offer(
            2,
            "電卓",
            "式のまま打てる電卓。履歴も残ります",
            Stand::Offered,
        ),
        offer(
            3,
            "タイマー",
            "3 分から 1 時間まで。終わると画面で知らせます",
            other("1.0", 103, true),
        ),
        offer(
            4,
            "おえかき",
            "指やマウスで描いて、絵は専用の置き場に残せます。色は 8 色、太さは 3 段",
            Stand::Offered,
        ),
        offer(
            5,
            "2048",
            "同じ数を合わせて 2048 を作る",
            other("2.0", 105, false),
        ),
    ];
    shelf[3].reach = Some([Reach::Look, Reach::Hidden, Reach::Change]);
    for at in 0..more as u64 {
        let name = format!("App {at}");
        shelf.push(offer(20 + at, &name, "one of many", Stand::Offered));
    }
    ShellUpdatesV1 { shelf, ..calm() }
}

fn waiting(changes: Vec<ShellUpdateChangeV1>) -> ShellUpdatesV1 {
    ShellUpdatesV1 {
        waiting: Some(ShellUpdateWaitingV1 {
            mark: Some(MARK),
            changes,
            cautions: Vec::new(),
            untested: true,
        }),
        ..calm()
    }
}

pub(super) fn desktop_waits() -> ShellUpdatesV1 {
    waiting(vec![change(
        Storey::Desktop,
        "デスクトップ本体",
        "1.2",
        "1.3",
        Way::InPlace,
    )])
}

pub(super) fn publish(snap: &mut ShellSnapshotV1, board: ShellUpdatesV1) {
    snap.update_waits = board.waiting.as_ref().is_some_and(|w| w.mark.is_some());
    if let Some(number) = shell::set_shell_updates(board, 0) {
        snap.updates = number;
    }
}

fn shown(w: usize, h: usize, board: ShellUpdatesV1) -> (ShellLayoutV1, ShellSnapshotV1) {
    let (l, mut snap) = viewing(
        layout_with(w, h, &ShellConfigV1::DEFAULT, true).unwrap(),
        ShellViewV1::Updates,
    );
    publish(&mut snap, board);
    (l, snap)
}

/// Every part of the view that acts, once each, as the pointer finds them.
fn presses(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<Press> {
    let mut found = Vec::new();
    for y in (l.main.y..l.main.bottom()).step_by(4) {
        for x in (l.main.x..l.main.right()).step_by(4) {
            if let ShellHitV1::Updates(press) = shell::shell_hit(l, snap, x, y)
                && !found.contains(&press)
            {
                found.push(press);
            }
        }
    }
    found
}

pub(super) fn press(snap: &ShellSnapshotV1, press: Press) -> shell::ShellOutcomeV1 {
    let hit = ShellHitV1::Updates(press);
    let mut ui = snap.ui;
    ui.pressed = hit;
    shell::shell_release(ShellConfigV1::DEFAULT, ui, hit)
}

#[test]
fn what_arrived_is_shown_where_it_goes_and_goes_in_with_one_press() {
    let _alone = PUBLISHING.lock().unwrap();
    for (w, h) in [(1024, 768)] {
        let (l, before) = shown(w, h, calm());
        let quiet = render(&l, &before);
        assert!(!presses(&l, &before).contains(&Press::Apply(MARK)));
        let mut snap = before;
        publish(&mut snap, desktop_waits());
        let changed = shell::shell_region_changes(&l, &before, &snap);
        assert!(changed[REGION_VIEW] && changed[REGION_RAIL], "{w}x{h}");
        // The refresh draws what a whole render draws, and nothing beside.
        let mut frame = quiet.clone();
        let _ = shell::shell_redraw_regions(&mut frame, &base(&l), &l, &snap, &changed);
        let whole = render(&l, &snap);
        assert!(frame == whole, "{w}x{h}");
        for (at, _) in frame
            .iter()
            .zip(&quiet)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
        {
            let (x, y) = (at as i32 % l.w, at as i32 / l.w);
            assert!(l.main.contains(x, y) || l.rail.contains(x, y), "({x},{y})");
        }
        assert!(presses(&l, &snap).contains(&Press::Apply(MARK)), "{w}x{h}");
        let out = press(&snap, Press::Apply(MARK));
        assert_eq!(out.io, Some(ShellIoV1::Update(Press::Apply(MARK))));
        assert_eq!(out.ui.view, ShellViewV1::Updates);
    }
}

#[test]
fn a_program_opens_with_one_press_and_a_part_of_the_system_does_not() {
    let _alone = PUBLISHING.lock().unwrap();
    for (w, h) in [(1024, 768)] {
        // Also while the Mac makes a version of it and the chips stand
        // elsewhere: what is pressed is what is drawn there.
        for making in [false, true] {
            let mut board = calm();
            board.mac = making.then(|| ShellUpdateMakingV1 {
                storey: Storey::Programs,
                name: "メモ".into(),
                since_ms: Some(0),
                usual_ms: 0,
                text: String::new(),
            });
            let (l, mut snap) = shown(w, h, board);
            snap.uptime_ms = 125_000;
            let opens = |p: &Press| matches!(p, Press::Open(_));
            let found: Vec<Press> = presses(&l, &snap).into_iter().filter(opens).collect();
            assert!(found.contains(&Press::Open(0)), "{w}x{h} {found:?}");
            assert!(
                found
                    .iter()
                    .all(|p| [Press::Open(0), Press::Open(1)].contains(p))
            );
            // The part under the pointer is the part that is lit.
            let plain = render(&l, &snap);
            for wanted in found {
                let mut over = snap;
                over.ui.hover = ShellHitV1::Updates(wanted);
                let lit = render(&l, &over);
                for (at, _) in lit
                    .iter()
                    .zip(&plain)
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                {
                    let (x, y) = (at as i32 % l.w, at as i32 / l.w);
                    assert_eq!(
                        shell::shell_hit(&l, &snap, x, y),
                        ShellHitV1::Updates(wanted)
                    );
                }
                assert!(lit != plain);
            }
        }
    }
    let (l, snap) = shown(1280, 720, calm());
    let out = press(&snap, Press::Open(1));
    assert_eq!(out.run.unwrap().as_str(), "pkg run kazoe");
    assert_eq!((out.io, out.focus), (None, Some(ShellFocusV1::Terminal)));
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    // One that went meanwhile, or was never one to open, starts nothing.
    for at in [2, 99] {
        let out = press(&snap, Press::Open(at));
        assert_eq!((out.run, out.ui.view), (None, ShellViewV1::Updates));
    }
    // The keyboard comes to it too.
    let cfg = ShellConfigV1::DEFAULT;
    let mut ui = snap.ui;
    let run = |ui| shell::shell_updates_key(&l, cfg, ui, Key::Enter).run;
    let opened = (0..4).find_map(|_| {
        ui = shell::shell_updates_key(&l, cfg, ui, Key::Next).ui;
        run(ui)
    });
    assert_eq!(opened.unwrap().as_str(), "pkg run memo");
}

#[test]
fn the_shelf_offers_what_can_be_done_with_each_and_every_leaf_is_reached() {
    let _alone = PUBLISHING.lock().unwrap();
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in [(1024, 768)] {
        let (l, mut snap) = shown(w, h, with_shelf(20));
        let plain = render(&l, &snap);
        assert!(presses(&l, &snap).contains(&Press::Page(true)), "{w}x{h}");
        snap.ui = press(&snap, Press::Page(true)).ui;
        assert!(
            shell::shell_region_changes(&l, &shown(w, h, with_shelf(20)).1, &snap)[REGION_VIEW]
        );
        assert!(render(&l, &snap) != plain);
        // Leaf by leaf, with the pointer alone.
        let mut found = Vec::new();
        for leaf in 1.. {
            let here = presses(&l, &snap);
            // Nothing of the other page acts here.
            let own = |p: &Press| !matches!(p, Press::Auto(_) | Press::Undo | Press::Apply(_));
            assert!(here.iter().all(own), "{w}x{h} {here:?}");
            // Each stands on the stage in its turn, with what it can do.
            for pick in here.iter().filter(|p| matches!(p, Press::Pick(_))) {
                let mut chosen = snap;
                chosen.ui = press(&snap, *pick).ui;
                found.extend(presses(&l, &chosen));
            }
            found.extend(here.iter().copied());
            if !here.contains(&Press::Leaf(leaf)) {
                break;
            }
            snap.ui = press(&snap, Press::Leaf(leaf)).ui;
        }
        let acts = |of: &[Press]| of.iter().all(|p| found.contains(p));
        assert!(acts(&[Press::Start(0), Press::Take(101)]), "{found:?}");
        assert!(!found.contains(&Press::Put(1)) && !found.contains(&Press::Start(1)));
        assert!(acts(&[Press::Put(2), Press::Put(3), Press::Start(2)]));
        assert!(acts(&[Press::Put(5), Press::Take(105), Press::Start(4)]));
        assert!((20..40).all(|mark| found.contains(&Press::Put(mark))));
        // A leaf that went with what stood on it shows the last there is.
        publish(&mut snap, with_shelf(0));
        assert!(
            presses(&l, &snap)
                .iter()
                .any(|p| matches!(p, Press::Put(_)))
        );
    }
    // The search goes there from anywhere, and does not offer it there.
    let (_, snap) = shown(1280, 720, with_shelf(0));
    let offered = |ui: &shell::ShellUiV1| {
        shell::shell_palette_entries(&cfg, ui)
            .iter()
            .any(|(action, _)| *action == shell::ShellActionV1::Shelf)
    };
    let mut elsewhere = snap.ui;
    elsewhere.view = shell::ShellViewV1::System;
    assert!(offered(&snap.ui) && offered(&elsewhere));
    let there = shell::shell_act(cfg, elsewhere, shell::ShellActionV1::Shelf).ui;
    assert_eq!(there, press(&snap, Press::Page(true)).ui);
    assert!(!offered(&there));

    let (l, mut snap) = shown(1280, 720, with_shelf(0));
    snap.ui = press(&snap, Press::Page(true)).ui;
    // What goes in or out is asked for; what is in opens like any other.
    for wanted in [Press::Put(2), Press::Take(101)] {
        assert_eq!(press(&snap, wanted).io, Some(ShellIoV1::Update(wanted)));
    }
    let out = press(&snap, Press::Start(0));
    assert_eq!(out.run.unwrap().as_str(), "pkg run app-1");
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    // One that is not in use, or went meanwhile, starts nothing.
    for at in [1, 99] {
        assert_eq!(press(&snap, Press::Start(at)).run, None);
    }
    // Every one is reached with the arrows too, and Enter does what stands
    // foremost on its stage; the rest is a Tab away.
    let mut ui = snap.ui;
    let mut asked = Vec::new();
    let mut stood = Vec::new();
    for key in [Key::Enter, Key::Left, Key::Left]
        .into_iter()
        .chain([Key::Right; 4])
    {
        ui = shell::shell_updates_key(&l, cfg, ui, key).ui;
        stood.push(ui.updates);
        let out = shell::shell_updates_key(&l, cfg, ui, Key::Enter);
        asked.extend(out.io);
        let mut beside = ui;
        for _ in 0..4 {
            beside = shell::shell_updates_key(&l, cfg, beside, Key::Next).ui;
            asked.extend(shell::shell_updates_key(&l, cfg, beside, Key::Enter).io);
        }
    }
    for wanted in [
        Press::Put(2),
        Press::Put(4),
        Press::Take(101),
        Press::Take(105),
    ] {
        assert!(asked.contains(&ShellIoV1::Update(wanted)), "{asked:?}");
    }
    // There and back again it is the same card.
    assert!(stood[1] == stood[3] && stood[1] != stood[4]);
    // Enter without a choice puts nothing in.
    let out = shell::shell_updates_key(&l, cfg, snap.ui, Key::Enter);
    assert_eq!((out.io, out.run), (None, None));
}

/// A chosen program goes over onto the stage and then nothing moves; what
/// went in lights up, and a save point shows what was in use in it.
#[test]
fn what_is_chosen_comes_onto_the_stage_and_then_the_page_is_still() {
    let _alone = PUBLISHING.lock().unwrap();
    let (l, mut snap) = shown(1280, 720, with_shelf(0));
    snap.ui = press(&snap, Press::Page(true)).ui;
    snap.anim_ms = 10_000;
    let moves = |snap: &ShellSnapshotV1| {
        let mut later = *snap;
        later.anim_ms += 40;
        shell::shell_region_changes(&l, snap, &later)[REGION_VIEW]
    };
    assert!(!moves(&snap));
    let before = snap;
    let mut ui = press(&snap, Press::Pick(0)).ui;
    shell::shell_updates_chosen(&before.ui, &mut ui, 10_000);
    snap.ui = ui;
    assert!(shell::shell_region_changes(&l, &before, &snap)[REGION_VIEW]);
    let at = |ms: u64| {
        let mut then = snap;
        then.anim_ms = ms;
        then
    };
    assert!(moves(&at(10_100)) && shell::shell_updates_moving(&at(10_100)));
    assert!(render(&l, &at(10_100)) != render(&l, &at(10_300)));
    // Its last frame is the one without motion.
    assert!(!moves(&at(11_000)) && !shell::shell_updates_moving(&at(11_000)));
    let page = |snap: &ShellSnapshotV1| -> Vec<u32> {
        let frame = render(&l, snap);
        let rows = l.main.y as usize..l.main.bottom() as usize;
        rows.flat_map(|y| {
            let row = y * l.w as usize;
            frame[row + l.main.x as usize..row + l.main.right() as usize].to_vec()
        })
        .collect()
    };
    assert!(page(&at(11_000)) == page(&at(0)));
    // Pressed again it stays, and nothing starts over.
    let mut again = press(&snap, Press::Pick(0)).ui;
    shell::shell_updates_chosen(&snap.ui, &mut again, 20_000);
    assert_eq!(again, snap.ui);
    // The other page and back, and the same stands on the stage.
    let mut away = snap;
    away.ui = press(&snap, Press::Page(false)).ui;
    assert_eq!(press(&away, Press::Page(true)).ui, snap.ui);

    // The first save point had nothing in use: the stage is dark there, and
    // offers nothing but the way back.
    let mut there = snap;
    there.ui = press(&snap, Press::Moment(true, 1)).ui;
    let found = presses(&l, &there);
    assert!(found.contains(&Press::Go(true, 1)), "{found:?}");
    let acts = |p: &Press| matches!(p, Press::Put(_) | Press::Take(_) | Press::Start(_));
    assert!(!found.iter().any(acts), "{found:?}");
    assert!(render(&l, &there) != render(&l, &snap));

    // What goes in is seen to go in, once.
    snap.anim_ms = 30_000;
    let mut board = with_shelf(0);
    board.shelf[1].stands = Stand::InUse(102);
    snap.updates = shell::set_shell_updates(board, 30_000).unwrap();
    let mut later = snap;
    later.anim_ms = 32_000;
    assert!(moves(&snap) && !moves(&later));
}

/// The largest frame the GPU takes has room for the page with every grain
/// of it on its way.
#[test]
fn the_grains_of_the_shelf_fit_in_one_frame() {
    let _alone = PUBLISHING.lock().unwrap();
    let mut board = with_shelf(0);
    for (at, name) in (6..).zip(["カレンダー", "ファイル", "Assemblium"]) {
        board
            .shelf
            .push(offer(at, name, "", Stand::InUse(100 + at)));
    }
    for (w, h) in [(1280, 720), (1920, 1080), (2560, 1440)] {
        let (l, mut snap) = shown(w, h, board.clone());
        snap.ui = press(&snap, Press::Page(true)).ui;
        snap.ui = press(&snap, Press::Pick(1)).ui;
        let mut ui = press(&snap, Press::Pick(5)).ui;
        shell::shell_updates_chosen(&snap.ui, &mut ui, 10_000);
        snap.ui = ui;
        snap.anim_ms = 10_260;
        let list = shell::shell_draw_list(&l, &snap, None);
        let count = list.expect("the frame is recorded").brushes.len();
        assert!(count < 40_000, "{w}x{h}: {count}");
        println!("{w}x{h}: {count} brushes");
    }
}

#[test]
fn a_picture_is_read_from_its_file_and_made_from_the_name_without_one() {
    let png: &[u8] = include_bytes!("../../../../apps/shelf/paint/share/icon.png");
    let picture = shell::shell_picture(png).unwrap();
    assert!(shell::shell_picture(png) == Some(picture.clone()));
    // Cut short anywhere, or of a kind it does not know, it is none.
    for cut in [0, 7, 20, 40, png.len() / 2, png.len() - 12] {
        assert!(shell::shell_picture(&png[..cut]).is_none(), "{cut}");
    }
    let mut other = png.to_vec();
    other[24] = 16; // sixteen bits a channel
    assert!(shell::shell_picture(&other).is_none());
    let mut wide = png.to_vec();
    wide[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(shell::shell_picture(&wide).is_none());
    let sign = shell::shell_emblem("kazoe");
    assert!(sign == shell::shell_emblem("kazoe") && sign != shell::shell_emblem("memo"));
}

#[test]
fn an_update_that_can_not_go_in_has_no_button() {
    let _alone = PUBLISHING.lock().unwrap();
    let mut board = desktop_waits();
    let waiting = board.waiting.as_mut().unwrap();
    waiting.mark = None;
    waiting.cautions = vec!["デスクトップ本体: 署名か中身の照合が通りません".into()];
    let (l, snap) = shown(1280, 720, board);
    let found = presses(&l, &snap);
    assert!(
        !found.iter().any(|p| matches!(p, Press::Apply(_))),
        "{found:?}"
    );
    let out = shell::shell_updates_key(&l, ShellConfigV1::DEFAULT, snap.ui, Key::Enter);
    assert_eq!(out.io, None);
}

#[test]
fn a_moment_says_what_changes_before_the_button_goes_there() {
    let _alone = PUBLISHING.lock().unwrap();
    let (l, mut snap) = shown(1280, 720, calm());
    let went = |found: &[Press]| found.iter().any(|p| matches!(p, Press::Go(..)));
    assert!(!went(&presses(&l, &snap)));
    let looked = press(&snap, Press::Moment(true, 4));
    assert_eq!(looked.io, None, "looking changes nothing");
    let plain = render(&l, &snap);
    snap.ui = looked.ui;
    assert!(render(&l, &snap) != plain);
    assert!(presses(&l, &snap).contains(&Press::Go(true, 4)));
    let gone = press(&snap, Press::Go(true, 4));
    assert_eq!(gone.io, Some(ShellIoV1::Update(Press::Go(true, 4))));
    // The one in use has nowhere to go; a second press looks away.
    snap.ui = press(&snap, Press::Moment(true, 5)).ui;
    assert!(!went(&presses(&l, &snap)));
    snap.ui = press(&snap, Press::Moment(true, 5)).ui;
    assert!(render(&l, &snap) == plain);
}

#[test]
fn the_keyboard_reaches_every_part_and_esc_goes_back() {
    let _alone = PUBLISHING.lock().unwrap();
    let cfg = ShellConfigV1::DEFAULT;
    let (l, snap) = shown(1280, 720, desktop_waits());
    // Without a choice Enter puts in what waits.
    let out = shell::shell_updates_key(&l, cfg, snap.ui, Key::Enter);
    assert_eq!(out.io, Some(ShellIoV1::Update(Press::Apply(MARK))));
    // Tab goes round over all of them.
    let mut ui = snap.ui;
    let mut asked = Vec::new();
    for _ in 0..presses(&l, &snap).len() + 2 {
        ui = shell::shell_updates_key(&l, cfg, ui, Key::Next).ui;
        if let Some(ShellIoV1::Update(press)) = shell::shell_updates_key(&l, cfg, ui, Key::Enter).io
            && !asked.contains(&press)
        {
            asked.push(press);
        }
    }
    for wanted in [
        Press::Apply(MARK),
        Press::Auto(true),
        Press::Go(true, 4),
        Press::Go(false, 1),
    ] {
        assert!(asked.contains(&wanted), "{wanted:?} in {asked:?}");
    }
    // The arrows go along a line of moments.
    ui = shell::shell_updates_key(&l, cfg, snap.ui, Key::Next).ui;
    // Down from the card: the programs, then the moments.
    ui = shell::shell_updates_key(&l, cfg, ui, Key::Down).ui;
    assert!(
        shell::shell_updates_key(&l, cfg, ui, Key::Enter)
            .run
            .is_some()
    );
    ui = shell::shell_updates_key(&l, cfg, ui, Key::Down).ui;
    let first = ui;
    ui = shell::shell_updates_key(&l, cfg, ui, Key::Left).ui;
    assert_ne!(ui, first);
    assert_eq!(shell::shell_updates_key(&l, cfg, ui, Key::Right).ui, first);
    // Esc looks away first, then leaves.
    let out = shell::shell_updates_key(&l, cfg, ui, Key::Esc);
    assert_eq!((out.ui.view, out.focus), (ShellViewV1::Updates, None));
    let out = shell::shell_updates_key(&l, cfg, out.ui, Key::Esc);
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    assert_eq!(out.focus, Some(ShellFocusV1::Terminal));
}

#[test]
fn only_what_waits_or_is_tried_moves_the_view() {
    let _alone = PUBLISHING.lock().unwrap();
    let moves = |l: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        let mut later = *snap;
        later.anim_ms += 400;
        shell::shell_region_changes(l, snap, &later)[REGION_VIEW]
    };
    let (l, mut snap) = shown(1280, 720, calm());
    snap.anim_ms = snap.uptime_ms;
    assert!(!moves(&l, &snap));
    publish(&mut snap, desktop_waits());
    assert!(moves(&l, &snap));
    let mut trial = calm();
    trial.packages[4].state = State::Trial(snap.uptime_ms + 12_000);
    publish(&mut snap, trial);
    assert!(moves(&l, &snap));
    let mac = |since_ms| ShellUpdatesV1 {
        mac: Some(shell::ShellUpdateMakingV1 {
            storey: Storey::Desktop,
            name: "デスクトップ本体".into(),
            since_ms,
            usual_ms: 32_000,
            text: String::new(),
        }),
        ..calm()
    };
    publish(&mut snap, mac(None));
    assert!(!moves(&l, &snap));
    let since = snap.uptime_ms - 5_000;
    publish(&mut snap, mac(Some(since)));
    assert!(moves(&l, &snap));
    // With motion off the seconds still count.
    snap.anim_ms = 0;
    let mut later = snap;
    later.uptime_ms += 1_000;
    assert!(shell::shell_region_changes(&l, &snap, &later)[REGION_VIEW]);
    assert!(render(&l, &snap) != render(&l, &later));
}

#[test]
fn the_city_shows_what_arrived_and_leads_to_it_but_never_puts_it_in() {
    use shell::spatial::Action as A;
    let _alone = PUBLISHING.lock().unwrap();
    let (l, mut snap) = shown(1280, 720, calm());
    snap.ui.view = ShellViewV1::City;
    let l = shell::ShellLayoutV1 {
        view: ShellViewV1::City,
        ..l
    };
    let actions = |snap: &ShellSnapshotV1| {
        let mut found: Vec<(A, i32, i32)> = Vec::new();
        for y in (l.main.y..l.main.bottom()).step_by(4) {
            for x in (l.main.x..l.main.right()).step_by(4) {
                if let ShellHitV1::Spatial(action) = shell::shell_hit(&l, snap, x, y)
                    && !found.iter().any(|(other, ..)| *other == action)
                {
                    found.push((action, x, y));
                }
            }
        }
        found
    };
    let quiet = render(&l, &snap);
    assert!(actions(&snap).iter().all(|(a, ..)| *a != A::Updates));
    let before = snap;
    publish(&mut snap, desktop_waits());
    assert!(shell::shell_region_changes(&l, &before, &snap)[REGION_VIEW]);
    assert!(quiet != render(&l, &snap));
    let press = |snap: &ShellSnapshotV1, action: A| {
        let hit = ShellHitV1::Spatial(action);
        let mut ui = snap.ui;
        ui.pressed = hit;
        shell::shell_release(ShellConfigV1::DEFAULT, ui, hit)
    };
    assert!(actions(&snap).iter().any(|(a, ..)| *a == A::Updates));
    let out = press(&snap, A::Updates);
    assert_eq!(
        (out.ui.view, out.io, out.run),
        (ShellViewV1::Updates, None, None)
    );
    // A visited tower opens what lives in it, with the line of its button.
    shell::spatial::Navigation::apply(&mut snap.ui, A::Focus(8));
    let found = actions(&snap);
    let programs: Vec<u16> = found
        .iter()
        .filter_map(|(a, ..)| {
            if let A::Launch(at) = a {
                Some(*at)
            } else {
                None
            }
        })
        .collect();
    let board = calm();
    assert!(!programs.is_empty());
    for at in programs {
        let out = press(&snap, A::Launch(at));
        let opens = board.packages[usize::from(at)].opens.as_deref();
        assert_eq!(out.run.as_ref().map(|run| run.as_str()), opens);
        assert_eq!(out.ui.view, ShellViewV1::Terminal);
    }
    // Before the store was read there is nothing to say.
    snap.updates = 0;
    assert!(
        actions(&snap)
            .iter()
            .all(|(a, ..)| !matches!(a, A::Updates | A::Launch(_)))
    );
}

/// Pictures of the view in every state, look and size, with
/// `KAGIROI_SHELL_PREVIEW_OUT` as the beginning of their names.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn updates_preview_dump() {
    let _alone = PUBLISHING.lock().unwrap();
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let write = |name: &str, l: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in render(l, snap) {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    let uptime = sample_snapshot().uptime_ms;
    let with = |at: usize, state: State| {
        let mut board = calm();
        board.packages[at].state = state;
        board
    };
    let mut many = waiting(vec![
        change(Storey::Programs, "メモ", "1.4.0", "1.5.0", Way::NextOpen),
        change(Storey::Programs, "お絵かき", "", "0.9", Way::NextOpen),
        change(Storey::Services, "clock", "1.1", "2.0", Way::InPlace),
        change(Storey::Kernel, "カーネル", "", "2.0", Way::InPlace),
    ]);
    many.waiting.as_mut().unwrap().cautions =
        vec!["お絵かき が使う物: 画面、自分のファイル（読み書き）".into()];
    let mut refused = desktop_waits();
    let bad = refused.waiting.as_mut().unwrap();
    bad.mark = None;
    bad.cautions =
        vec!["デスクトップ本体: 署名か中身の照合が通りません。作り直して送ってください".into()];
    let mut back = calm();
    back.moments[4].now = false;
    back.moments[4].failed = true;
    back.moments[3].now = true;
    back.packages[2].state = State::Stopped("途中で終わってしまう".into());
    back.packages[0].state = State::Fell("使えないメモリに触れた".into());
    // The same boards as light in the city.
    let mut trial = with(3, State::Trial(uptime + 13_000));
    trial.packages[2].state = State::Runs;
    for (name, focus, board) in [
        ("city_waits", None, many.clone()),
        ("city_trial", None, trial),
        ("city_enters", None, with(3, State::Arrives(450))),
        ("city_fell", None, back.clone()),
        ("city_linux", Some(8), many.clone()),
    ] {
        let (l, mut snap) = shown(1440, 900, board);
        snap.ui.view = ShellViewV1::City;
        snap.anim_ms = 4_200;
        if let Some(id) = focus {
            shell::spatial::Navigation::apply(&mut snap.ui, shell::spatial::Action::Focus(id));
        }
        let l = ShellLayoutV1 {
            view: ShellViewV1::City,
            ..l
        };
        write(name, &l, &snap);
    }
    let kept_out = with(
        4,
        State::Refused {
            runs: "1.0.0".into(),
            why: "いま持っているデータの形から組み替えられない: \
                  Live の欄 looks に、はじめの値が書かれていません"
                .into(),
        },
    );
    let mut fresh = ShellUpdatesV1 {
        store: true,
        ..ShellUpdatesV1::default()
    };
    fresh.packages = vec![
        package(
            Storey::Desktop,
            "デスクトップ本体",
            "起動した版",
            State::Runs,
        ),
        package(Storey::Kernel, "カーネル", "起動した版", State::Runs),
    ];
    let working = ShellUpdatesV1 {
        working: true,
        auto: true,
        ..calm()
    };
    let mac = |board: ShellUpdatesV1, storey, name: &str, since_ms, text: &str| ShellUpdatesV1 {
        mac: Some(shell::ShellUpdateMakingV1 {
            storey,
            name: name.into(),
            since_ms,
            usual_ms: 32_000,
            text: text.into(),
        }),
        ..board
    };
    let source = "libraryOS/displayos/src/ui/shell/updates.rs ほか 2 個";
    let since = Some(uptime - 12_400);
    let desk = "デスクトップ本体";
    // A day of saving, as the desktop words the times the versions were made at.
    let mut saved = calm();
    saved.packages[4].version = "20261223.023742".into();
    for (at, number) in (2..7).zip(["022107", "023552", "023742"]) {
        saved.moments.iter_mut().for_each(|one| one.now &= one.own);
        saved.moments.push(shell::ShellMomentV1 {
            own: false,
            number: at,
            now: true,
            failed: false,
            brought: format!("デスクトップ本体 20261223.{number}"),
            turns: Vec::new(),
            holds: Vec::new(),
        });
    }
    saved.past = vec![
        "11:38 デスクトップ本体 20261223.023552 → 20261223.023742  動かしたまま（読み込み 820 ミリ秒）".into(),
        "11:36 デスクトップ本体 20261222.101500 → 20261223.023552  動かしたまま（読み込み 790 ミリ秒）".into(),
    ];
    let today = 1_798_000_000;
    let saved = saved.worded(|text| shell::shell_version_times(text, today, 540));
    let boards = [
        ("kept_out", kept_out),
        ("saved", mac(saved, Storey::Desktop, desk, since, source)),
        ("making", mac(calm(), Storey::Desktop, desk, since, source)),
        (
            "making_waits",
            mac(desktop_waits(), Storey::Desktop, desk, since, source),
        ),
        (
            "failed",
            mac(
                calm(),
                Storey::Desktop,
                desk,
                None,
                "cannot find value `calm` in this scope\n\
                 libraryOS/displayos/src/ui/shell/updates.rs の 512 行目、ほか 2 か所",
            ),
        ),
        (
            "failed_service",
            mac(
                calm(),
                Storey::Services,
                "clock",
                None,
                "kagiroi-package.toml に version がありません",
            ),
        ),
        ("calm", calm()),
        ("waits", desktop_waits()),
        ("many", many),
        ("refused", refused),
        ("arrives", with(4, State::Arrives(450))),
        ("trial", with(4, State::Trial(uptime + 12_400))),
        ("stopped", back),
        ("fresh", fresh),
        ("working", working),
        ("no_store", ShellUpdatesV1::default()),
    ];
    for (name, board) in boards {
        for (w, h) in SIZES {
            let (l, mut snap) = shown(w, h, board.clone());
            snap.anim_ms = uptime;
            write(&format!("{name}_{w}"), &l, &snap);
        }
    }
    for preset in ShellThemePresetV1::ALL {
        let cfg = ShellConfigV1::DEFAULT.with_theme(preset);
        let (l, mut snap) = viewing(
            layout_with(1280, 720, &cfg, true).unwrap(),
            ShellViewV1::Updates,
        );
        snap.anim_ms = uptime;
        publish(&mut snap, desktop_waits());
        write(&format!("waits_{}", preset.name()), &l, &snap);
        snap.ui = press(&snap, Press::Moment(true, 3)).ui;
        snap.ui.hover = ShellHitV1::Updates(Press::Apply(MARK));
        publish(&mut snap, with(4, State::Trial(uptime + 12_400)));
        write(&format!("moment_{}", preset.name()), &l, &snap);
    }
    // The shelf: with a pointer on it, in every look, and with little on it.
    for preset in ShellThemePresetV1::ALL {
        let cfg = ShellConfigV1::DEFAULT.with_theme(preset);
        let mut l = layout_with(1280, 720, &cfg, true).unwrap();
        let mut snap;
        (l, snap) = viewing(l, ShellViewV1::Updates);
        publish(&mut snap, with_shelf(0));
        snap.ui = press(&snap, Press::Page(true)).ui;
        snap.ui.hover = ShellHitV1::Updates(Press::Put(2));
        write(&format!("shelf_{}", preset.name()), &l, &snap);
    }
    for (name, board) in [
        ("shelf_many", with_shelf(20)),
        ("shelf_empty", calm()),
        (
            "shelf_waits",
            ShellUpdatesV1 {
                waiting: desktop_waits().waiting,
                ..with_shelf(1)
            },
        ),
    ] {
        for (w, h) in SIZES {
            let (l, mut snap) = shown(w, h, board.clone());
            snap.ui = press(&snap, Press::Page(true)).ui;
            write(&format!("{name}_{w}"), &l, &snap);
        }
    }
    // On a desk, where the sign that closes the page stands beside the head.
    for (name, shelf, board) in [
        ("desk_shelf", true, with_shelf(0)),
        ("desk_now", false, desktop_waits()),
    ] {
        use super::shell_home_tests::{desk, on_desk};
        let mut snap = on_desk(ShellViewV1::Updates);
        snap.anim_ms = uptime;
        publish(&mut snap, board);
        let cfg = ShellConfigV1::DEFAULT;
        let l = desk(1920, 1080, &cfg, ShellViewV1::Updates, snap.wall_clock_s);
        snap.ui = press(&snap, Press::Page(shelf)).ui;
        snap.ui.desk = true;
        write(name, &l, &snap);
    }
    // With the column of panels beside it the work area is narrower.
    let (l, mut snap) = viewing(layout(1024, 768), ShellViewV1::Updates);
    snap.anim_ms = uptime;
    publish(&mut snap, desktop_waits());
    write("narrow", &l, &snap);
}
