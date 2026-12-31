//! The signs of a desk's bar (`ui::shell::bar`) and what they tell on their
//! cards.

use super::shell::{
    self, Image, ShellBarCardV1, ShellBarDoV1, ShellBarSignV1 as Sign, ShellBarStepV1,
    ShellConfigV1, ShellHitV1, ShellKeyboardV1, ShellLayoutV1, ShellNetV1, ShellNoticeKindV1,
    ShellNoticeOpenV1, ShellNoticeV1, ShellProcessListV1, ShellSettingsSectionV1, ShellSnapshotV1,
    ShellStoreyV1, ShellThemePresetV1, ShellUpdateChangeV1, ShellUpdateWaitingV1, ShellUpdateWayV1,
    ShellUpdatesV1, ShellViewV1,
};
use super::shell_home_tests::{desk, on_desk};
use super::{REGION_MARK, REGION_STATUS, REGION_TOOLS, SIZES, render};

const PRESETS: [ShellThemePresetV1; 4] = [
    ShellThemePresetV1::Midnight,
    ShellThemePresetV1::Graphite,
    ShellThemePresetV1::Paper,
    ShellThemePresetV1::Contrast,
];

pub(super) fn card<'a>(
    layout: &'a ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
    sign: Sign,
) -> ShellBarCardV1<'a> {
    ShellBarCardV1 {
        sign,
        layout,
        snap,
        keyboard: ShellKeyboardV1::Jis,
        accent: layout.accent,
        month: 0,
        seen_ms: 0,
        hover: None,
        pressed: false,
    }
}

/// A desk on the evening of 2026-12-30 in Japan, some messages in.
pub(super) fn evening() -> ShellSnapshotV1 {
    let mut snap = on_desk(ShellViewV1::Home);
    // 2026-12-30 20:41 in Japan.
    snap.wall_clock_s = 1_798_630_860;
    snap.uptime_ms = 5_054_000;
    snap.work = super::shell_system_tests::a_minute();
    let notice =
        |kind, text: &str, at_ms, open| ShellNoticeV1::new(kind, text, at_ms).opening(open);
    snap.notices = [
        notice(
            ShellNoticeKindV1::Ok,
            "メモを新しくしました。次に開いたときから、この版になります。",
            4_100_000,
            ShellNoticeOpenV1::Nothing,
        ),
        notice(
            ShellNoticeKindV1::Attention,
            "タイマーが止まりました。もう一度開けます。",
            4_800_000,
            ShellNoticeOpenV1::Again {
                launch: 9,
                back: None,
            },
        ),
        notice(
            ShellNoticeKindV1::Info,
            "画面を写しました",
            5_020_000,
            ShellNoticeOpenV1::Picture,
        ),
    ]
    .into_iter()
    .fold(snap.notices, |kept, notice| kept.pushed(notice));
    snap.messages = 12;
    snap
}

pub(super) fn waits() -> ShellUpdatesV1 {
    ShellUpdatesV1 {
        store: true,
        waiting: Some(ShellUpdateWaitingV1 {
            mark: Some(7),
            changes: vec![ShellUpdateChangeV1 {
                storey: ShellStoreyV1::Programs,
                name: "メモ".into(),
                from: Some("1.4.0".into()),
                to: Some("1.5.0".into()),
                news: Some("見出しを付けて、折りたためるようになりました".into()),
                way: ShellUpdateWayV1::NextOpen,
            }],
            cautions: Vec::new(),
            untested: false,
        }),
        ..ShellUpdatesV1::default()
    }
}

#[test]
fn a_sign_answers_where_it_stands_and_only_on_a_desk() {
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in SIZES {
        let mut snap = evening();
        for some in [false, true] {
            snap.update_waits = some;
            let layout = desk(w, h, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            let mut left = 0;
            for sign in Sign::ALL {
                let Some((x, wide)) = shell::shell_bar_wash(&layout, &snap, sign) else {
                    assert_eq!((sign, some), (Sign::Updates, false), "{w}x{h}");
                    continue;
                };
                assert!(some || sign != Sign::Updates);
                assert!(x >= left && x + wide <= layout.w, "{w}x{h} {sign:?}: {x}");
                left = x + wide;
                // Up to the edge of the screen, and over its whole width.
                for (x, y) in [(x, 0), (x + wide / 2, 20), (x + wide - 1, 39)] {
                    assert_eq!(
                        shell::shell_hit(&layout, &snap, x, y),
                        ShellHitV1::Sign(sign),
                        "{w}x{h}: {x},{y}"
                    );
                    assert_eq!(shell::shell_bar_sign_at(&layout, &snap, x, y), Some(sign));
                }
            }
            assert_eq!(
                shell::shell_hit(&layout, &snap, layout.w - 1, 0),
                ShellHitV1::Sign(Sign::Clock)
            );
            assert_eq!(
                shell::shell_hit(&layout, &snap, 0, 0),
                ShellHitV1::Sign(Sign::Machine)
            );
            assert_ne!(
                shell::shell_hit(&layout, &snap, layout.w - 20, 41),
                ShellHitV1::Sign(Sign::Clock)
            );
            // The title between them leads home, as it did.
            assert_eq!(
                shell::shell_hit(&layout, &snap, 60, 20),
                ShellHitV1::View(ShellViewV1::Home)
            );
        }
        let bench = super::layout(w, h);
        assert_eq!(
            shell::shell_bar_sign_at(&bench, &snap, w as i32 - 4, 10),
            None
        );
    }
}

#[test]
fn a_press_on_a_sign_leads_where_it_says() {
    let cfg = ShellConfigV1::DEFAULT;
    let pressed = |sign| {
        let mut ui = on_desk(ShellViewV1::Settings).ui;
        ui.pressed = ShellHitV1::Sign(sign);
        ui.hover = ui.pressed;
        shell::shell_release(cfg, ui, ShellHitV1::Sign(sign)).ui
    };
    assert_eq!(pressed(Sign::Machine).view, ShellViewV1::Home);
    assert_eq!(pressed(Sign::Work).view, ShellViewV1::System);
    let updates = pressed(Sign::Updates);
    assert_eq!(updates.view, ShellViewV1::Updates);
    assert!(!updates.updates.shelf, "to what arrived, not to the shelf");
    assert!(pressed(Sign::Search).palette.is_some());
    assert!(pressed(Sign::Messages).palette.is_some());
    // These have their card and nothing else.
    for sign in [Sign::Input, Sign::Net, Sign::Clock] {
        let ui = pressed(sign);
        assert!(!sign.leads());
        assert_eq!((ui.view, ui.palette), (ShellViewV1::Settings, None));
    }
}

#[test]
fn a_bar_is_drawn_again_only_for_what_can_be_seen_on_it() {
    let snap = evening();
    let layout = desk(1920, 1080, &ShellConfigV1::DEFAULT, ShellViewV1::Home, 0);
    let changes = |next: &ShellSnapshotV1| {
        let changed = shell::shell_region_changes(&layout, &snap, next);
        [REGION_TOOLS, REGION_MARK, REGION_STATUS].map(|region| changed[region])
    };
    // Seconds, a little more memory and a little work are not to be seen.
    let mut next = snap;
    next.wall_clock_s += 20;
    next.uptime_ms += 20_000;
    next.work.free_mib -= 3;
    next.frame_us += 90;
    assert_eq!(changes(&next), [false; 3]);
    next.wall_clock_s += 60;
    assert_eq!(changes(&next), [true, false, false], "the minute");
    let with = |change: fn(&mut ShellSnapshotV1)| {
        let mut next = snap;
        change(&mut next);
        changes(&next)
    };
    assert_eq!(with(|s| s.update_waits = true), [true, false, false]);
    assert_eq!(with(|s| s.net = ShellNetV1::NoCard), [true, false, false]);
    assert_eq!(
        with(|s| s.ui.bar.looked_ms = 9_000_000),
        [true, false, false]
    );
    assert_eq!(with(|s| s.input.kana = true), [true, false, true]);
    // The sign of the page or the sheet that is open stays lit.
    assert_eq!(
        with(|s| s.ui.view = ShellViewV1::System),
        [true, false, false]
    );
    assert_eq!(with(|s| s.ui.view = ShellViewV1::Settings), [false; 3]);
    let searches = |s: &mut ShellSnapshotV1| {
        s.ui = shell::shell_palette_toggled(ShellConfigV1::DEFAULT, s.ui).ui;
    };
    assert!(with(searches)[0]);
    // The light behind the mark is at the other end.
    assert_eq!(
        with(|s| s.ui.bar.wash = Some((9, 30, 255))),
        [false, true, false]
    );
    assert_eq!(
        with(|s| s.ui.bar.wash = Some((1800, 30, 99))),
        [true, false, false]
    );
    // Drawing only what changed gives the same picture as drawing it all.
    let mut next = snap;
    next.update_waits = true;
    next.input.kana = true;
    next.ui.hover = ShellHitV1::Sign(Sign::Net);
    next.ui.bar.wash = Some((1650, 30, 255));
    let base = super::base(&layout);
    let mut frame = render(&layout, &snap);
    let changed = shell::shell_region_changes(&layout, &snap, &next);
    let _ = shell::shell_redraw_regions(&mut frame, &base, &layout, &next, &changed);
    assert!(frame == render(&layout, &next));
}

#[test]
fn a_card_lies_on_the_screen_and_what_is_on_it_on_the_card() {
    let mut snap = evening();
    snap.update_waits = true;
    let mut out = Image::new(1, 1);
    for (w, h) in SIZES {
        for preset in PRESETS {
            let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
            cfg.utc_offset_min = 540;
            let layout = desk(w, h, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            for sign in Sign::ALL {
                let card = card(&layout, &snap, sign);
                let plan = shell::shell_bar_plan(&card);
                let (x, y) = shell::shell_bar_place(&layout, &snap, sign, plan.w).unwrap();
                let told = format!("{w}x{h} {preset:?} {sign:?}: {} x {}", plan.w, plan.h);
                assert!(x >= 10 && x + plan.w <= layout.w - 10, "{told} at {x}");
                assert!(y > 40 && y + plan.h <= layout.h - 10, "{told} at {y}");
                for (does, r) in &plan.parts {
                    assert!(
                        r.x >= 0 && r.y >= 0 && r.right() <= plan.w && r.bottom() <= plan.h,
                        "{told}: {does:?} at {r:?}"
                    );
                    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
                    assert_eq!(plan.at(x, y), Some(*does), "{told}");
                }
                assert_eq!(plan.at(-1, 4), None);
                // Drawn, it is as large as it was measured.
                assert_eq!(shell::shell_bar_content(&card, &mut out), plan, "{told}");
                assert_eq!((out.w as i32, out.h as i32), (plan.w, plan.h));
                assert!(out.px.iter().all(|px| px >> 24 == 255), "{told}");
            }
        }
    }
}

#[test]
fn a_calendar_turns_and_keeps_its_arrows_in_place() {
    let snap = evening();
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = 540;
    let layout = desk(1920, 1080, &cfg, ShellViewV1::Home, snap.wall_clock_s);
    let of = |month: i16| {
        let mut card = card(&layout, &snap, Sign::Clock);
        card.month = month;
        shell::shell_bar_plan(&card)
    };
    let find = |month: i16, does: ShellBarDoV1| {
        let plan = of(month);
        plan.parts
            .iter()
            .find(|(own, _)| *own == does)
            .map(|(_, r)| *r)
    };
    let now = of(0);
    assert!(
        find(0, ShellBarDoV1::Month(0)).is_none(),
        "it is this month"
    );
    for month in [-30, -1, 2, 3, 14, 200] {
        let plan = of(month);
        assert_eq!((plan.w, plan.h), (now.w, now.h), "{month}");
        assert!(find(month, ShellBarDoV1::Month(0)).is_some());
        for by in [-1, 1] {
            assert_eq!(
                find(month, ShellBarDoV1::Month(by)),
                find(0, ShellBarDoV1::Month(by))
            );
        }
    }
    let place = ShellBarDoV1::Settings(ShellSettingsSectionV1::Clock);
    assert!(find(0, place).is_some());
}

#[test]
fn a_card_of_messages_leads_only_where_there_is_something() {
    let mut snap = evening();
    let layout = desk(1920, 1080, &ShellConfigV1::DEFAULT, ShellViewV1::Home, 0);
    let does = |snap: &ShellSnapshotV1| -> Vec<ShellBarDoV1> {
        let plan = shell::shell_bar_plan(&card(&layout, snap, Sign::Messages));
        plan.parts.into_iter().map(|(does, _)| does).collect()
    };
    // The newest first: the picture, what fell, and one that leads nowhere.
    assert_eq!(
        does(&snap),
        [
            ShellBarDoV1::Clear,
            ShellBarDoV1::Notice(0),
            ShellBarDoV1::Notice(1),
            ShellBarDoV1::Messages,
        ]
    );
    snap.notices = shell::ShellNoticesV1::EMPTY;
    assert_eq!(does(&snap), [ShellBarDoV1::Messages]);
    snap.messages = 0;
    assert_eq!(does(&snap), []);
}

#[test]
fn a_sheet_on_its_way_shows_both_cards() {
    let snap = evening();
    let layout = desk(1280, 720, &ShellConfigV1::DEFAULT, ShellViewV1::Home, 0);
    let (mut was, mut now) = (Image::new(1, 1), Image::new(1, 1));
    let _ = shell::shell_bar_content(&card(&layout, &snap, Sign::Net), &mut was);
    let _ = shell::shell_bar_content(&card(&layout, &snap, Sign::Search), &mut now);
    let (mut glass, mut stage, mut out) = (None, Image::new(1, 1), Image::new(1, 1));
    // Every size and every place beside the middle, also past its edges.
    for (w, h) in [
        (was.w, was.h),
        (now.w, now.h),
        (333, 77),
        (900, 500),
        (1, 1),
    ] {
        for beside in [-2_000, -12, 0, 12, 2_000] {
            let step = ShellBarStepV1 {
                w,
                h,
                shown: [Some((&was, beside, 90)), Some((&now, -beside, 200))],
            };
            let at = shell::shell_bar_sheet(&layout, &mut glass, &mut stage, &step, &mut out);
            let (side, above) = at.expect("a sheet");
            assert_eq!(out.w, w + side as usize * 2);
            assert!(out.h > h + above as usize);
        }
    }
    // Alone and whole, the content lies on the sheet as it was drawn.
    let step = ShellBarStepV1 {
        w: was.w,
        h: was.h,
        shown: [None, Some((&was, 0, 256))],
    };
    let (side, above) =
        shell::shell_bar_sheet(&layout, &mut glass, &mut stage, &step, &mut out).unwrap();
    for (x, y) in [(40, 40), (was.w / 2, was.h / 2), (was.w - 30, was.h - 30)] {
        let shown = out.px[(y + above as usize) * out.w + x + side as usize];
        assert_eq!(shown, was.px[y * was.w + x], "{x},{y}");
    }
}

/// Lays `image` over `under`, the screen of `layout`, with its corner at
/// (`x0`, `y0`).
pub(super) fn lay(under: &mut [u32], layout: &ShellLayoutV1, image: &Image, (x0, y0): (i32, i32)) {
    for (at, top) in image.px.iter().enumerate() {
        let (x, y) = ((at % image.w) as i32 + x0, (at / image.w) as i32 + y0);
        if x < 0 || y < 0 || x >= layout.w || y >= layout.h {
            continue;
        }
        let under = &mut under[(y * layout.w + x) as usize];
        let left = 255 - (top >> 24);
        let part = |s: u32| ((top >> s) & 255) + ((*under >> s) & 255) * left / 255;
        *under = part(16) << 16 | part(8) << 8 | part(0);
    }
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn bar_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    let list = ShellProcessListV1::of(&super::shell_system_tests::working_list(), 0);
    let process_list = shell::set_shell_processes(list);
    let _ = shell::set_shell_updates(waits(), 0);
    type Turn = fn(&mut ShellBarCardV1<'_>, &mut ShellSnapshotV1);
    let looks: [(&str, Sign, Turn); 16] = [
        ("clock", Sign::Clock, |_, _| {}),
        ("clock_may", Sign::Clock, |card, _| {
            card.month = 5;
            card.hover = Some(ShellBarDoV1::Day(8));
        }),
        ("clock_noon", Sign::Clock, |card, snap| {
            snap.wall_clock_s += 16 * 3600;
            card.hover = Some(ShellBarDoV1::Settings(ShellSettingsSectionV1::Clock));
        }),
        ("clock_unset", Sign::Clock, |_, snap| snap.wall_clock_s = 0),
        ("messages", Sign::Messages, |card, _| {
            card.seen_ms = 4_500_000;
            card.hover = Some(ShellBarDoV1::Notice(1));
        }),
        ("messages_none", Sign::Messages, |_, snap| {
            snap.notices = shell::ShellNoticesV1::EMPTY;
        }),
        ("updates", Sign::Updates, |_, _| {}),
        ("net", Sign::Net, |_, _| {}),
        ("net_none", Sign::Net, |_, snap| {
            snap.net = ShellNetV1::NoCard
        }),
        ("work", Sign::Work, |card, _| {
            card.hover = Some(ShellBarDoV1::View(ShellViewV1::System));
        }),
        ("work_none", Sign::Work, |_, snap| {
            snap.work = shell::ShellWorkV1::UNKNOWN;
            snap.process_list = 0;
        }),
        ("input", Sign::Input, |_, _| {}),
        ("input_kana", Sign::Input, |card, snap| {
            snap.input.kana = true;
            card.hover = Some(ShellBarDoV1::Kana(false));
        }),
        ("search", Sign::Search, |_, _| {}),
        ("machine", Sign::Machine, |_, _| {}),
        ("machine_power", Sign::Machine, |card, _| {
            card.hover = Some(ShellBarDoV1::Power { restart: false });
        }),
    ];
    for preset in PRESETS {
        let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
        cfg.utc_offset_min = 540;
        for (name, sign, turn) in looks {
            let mut snap = evening();
            snap.process_list = process_list;
            snap.update_waits = true;
            snap.work.memory_mib = 8_192;
            // The desk is only told once, for the card may change what it is.
            let first = desk(2560, 1440, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            let rest = evening();
            let mut told = card(&first, &rest, sign);
            turn(&mut told, &mut snap);
            let (month, seen_ms, hover) = (told.month, told.seen_ms, told.hover);
            let layout = desk(2560, 1440, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            let Some((x, w)) = shell::shell_bar_wash(&layout, &snap, sign) else {
                panic!("{name} has no sign");
            };
            snap.ui.bar.open = Some(sign);
            snap.ui.bar.wash = Some((x as i16, w as i16, 255));
            snap.ui.hover = ShellHitV1::Sign(sign);
            let card = ShellBarCardV1 {
                month,
                seen_ms,
                hover,
                ..card(&layout, &snap, sign)
            };
            let mut under = render(&layout, &snap);
            let (mut glass, mut own) = (None, Image::new(1, 1));
            let (mut stage, mut out) = (Image::new(1, 1), Image::new(1, 1));
            let plan = shell::shell_bar_content(&card, &mut own);
            let (x, y) = shell::shell_bar_place(&layout, &snap, sign, plan.w).unwrap();
            let step = ShellBarStepV1 {
                w: own.w,
                h: own.h,
                shown: [Some((&own, 0, 256)), None],
            };
            let (side, above) =
                shell::shell_bar_sheet(&layout, &mut glass, &mut stage, &step, &mut out).unwrap();
            lay(&mut under, &layout, &out, (x * 2 - side, y * 2 - above));
            let mut file = format!("P6\n{} {}\n255\n", layout.w, layout.h).into_bytes();
            for px in under {
                file.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
            let look = format!("{preset:?}").to_lowercase();
            std::fs::write(format!("{prefix}_bar_{look}_{name}.ppm"), file).expect("write preview");
        }
    }
    shell::set_shell_scale_for_tests(None);
}
