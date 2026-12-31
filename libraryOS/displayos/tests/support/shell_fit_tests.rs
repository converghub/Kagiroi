//! What the desktop says is there to its end: on every page of a desk, on
//! its cards, menus and sheets, in every look and at every size, none of its
//! own words is cut or ends with "…".

use super::shell::{
    self, Image, ShellBarSignV1 as Sign, ShellConfigV1, ShellHungV1, ShellMenuAboutV1,
    ShellMenuTargetV1, ShellNoticeKindV1, ShellNoticeOpenV1, ShellNoticeV1, ShellNoticesV1,
    ShellProcessListV1, ShellSettingsSectionV1, ShellSnapshotV1, ShellSystemPageV1,
    ShellThemePresetV1, ShellToastsV1, ShellUpdatesPressV1 as Press, ShellUpdatesV1, ShellViewV1,
    shell_settings_opened,
};
use super::shell_bar_tests::{card, evening, waits};
use super::shell_home_tests::{desk, on_desk};
use super::shell_updates_tests::{calm, desktop_waits, press, publish, with_shelf};
use super::{SIZES, render};

/// The words that found no room since this was asked last.
fn short(cut: &mut Vec<String>, at: &str) {
    for words in shell::shell_short_texts_for_tests() {
        let said = format!("{at}: {words}");
        if !cut.contains(&said) {
            cut.push(said);
        }
    }
}

/// The desktop in a look, on a clock of Japan.
fn look(preset: ShellThemePresetV1) -> ShellConfigV1 {
    let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
    cfg.utc_offset_min = 540;
    cfg
}

/// Draws the pages of a desk: the home, the settings, the system, the shelf.
fn pages(preset: ShellThemePresetV1) -> Vec<String> {
    let cfg = look(preset);
    let mut cut = Vec::new();
    let _ = shell::shell_short_texts_for_tests();
    for (w, h) in SIZES {
        let mut see = |snap: &ShellSnapshotV1, name: &str| {
            let _ = render(&desk(w, h, &cfg, snap.ui.view, snap.wall_clock_s), snap);
            short(&mut cut, &format!("{w}x{h} {name}"));
        };
        see(&on_desk(ShellViewV1::Home), "home");

        let mut snap = on_desk(ShellViewV1::Settings);
        snap.ui = shell_settings_opened(&cfg, snap.ui);
        for section in ShellSettingsSectionV1::ALL {
            snap.ui.settings = snap.ui.settings.map(|open| open.turned_to(section));
            see(&snap, &format!("{section:?}"));
        }

        let alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
        let list = ShellProcessListV1::of(&super::shell_system_tests::working_list(), 0);
        let number = shell::set_shell_processes(list);
        for page in ShellSystemPageV1::ALL {
            let mut snap = on_desk(match page {
                ShellSystemPageV1::Programs => ShellViewV1::Processes,
                _ => ShellViewV1::System,
            });
            snap.ui.system.numbers = page == ShellSystemPageV1::Numbers;
            snap.work = super::shell_system_tests::a_minute();
            snap.process_list = number;
            see(&snap, &format!("{page:?}"));
        }
        drop(alone);

        let alone = super::shell_updates_tests::PUBLISHING.lock().unwrap();
        for (name, board) in [
            ("calm", calm()),
            ("waits", desktop_waits()),
            ("shelf", with_shelf(0)),
            ("no store", ShellUpdatesV1::default()),
        ] {
            let mut snap = on_desk(ShellViewV1::Updates);
            publish(&mut snap, board);
            for shelf in [false, true] {
                snap.ui = press(&snap, Press::Page(shelf)).ui;
                see(&snap, &format!("{name} {shelf}"));
            }
            snap.ui = press(&snap, Press::Page(false)).ui;
            snap.ui = press(&snap, Press::Moment(true, 3)).ui;
            see(&snap, &format!("{name}, a moment"));
        }
        drop(alone);
    }
    cut
}

/// What the desktop tells by itself, as it is worded in its sources.
const NOTICES: [&str; 14] = [
    "前のコマンドの結果はあとで届くので、&& の先を決められません。残りの 12 個は実行していません",
    "矢印で大きさを変えます。Tab で動かす・T タイル・M しまう・X 閉じる・Enter 決める・Esc 戻す",
    "端末の入力がいっぱいです。プログラムの準備ができてから、もう一度押してください",
    "128 行目が終了 127 で止まりました。残りの 100 行は実行していません",
    "その向きに動かせる境目がありません。Tab の後に矢印で作業域を分けます",
    "ドックを隠しました。ホームの何もない所を右クリックすると戻せます",
    "これ以上窓を開けません。1 つ閉じてから、もう一度起動してください",
    "貼り付けが大きすぎるか、プログラムが入力を受け取っていません",
    "写しを見るには「ファイル」が要ります。棚から入れられます",
    "更新が届きました: カレンダー 1.5.0（見出しを付けて、折りたためるようになりました）",
    "カレンダー 1.5.0 が止まりました（使えないメモリに触れた）",
    "前回開いていた「カレンダー」「電卓」「ファイル」を開き直せます",
    "テーマを変えました（Ctrl+P から取り消せます）",
    "選んだ文字をコピーしました",
];

/// Draws what hangs from the bar, comes to the corner or opens at a press.
fn cards(preset: ShellThemePresetV1) -> Vec<String> {
    let cfg = look(preset);
    let mut cut = Vec::new();
    let _ = shell::shell_short_texts_for_tests();
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    let _updates = super::shell_updates_tests::PUBLISHING.lock().unwrap();
    let list = ShellProcessListV1::of(&super::shell_system_tests::working_list(), 0);
    let number = shell::set_shell_processes(list);
    let _ = shell::set_shell_updates(waits(), 0);
    let mut out = Image::new(1, 1);
    for sign in Sign::ALL {
        for empty in [false, true] {
            let mut snap = evening();
            snap.process_list = number;
            snap.update_waits = true;
            if empty {
                snap.notices = ShellNoticesV1::EMPTY;
                snap.work = shell::ShellWorkV1::UNKNOWN;
                snap.net = shell::ShellNetV1::NoCard;
                snap.wall_clock_s = 0;
                snap.process_list = 0;
            }
            let layout = desk(1280, 720, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            let _ = shell::shell_bar_content(&card(&layout, &snap, sign), &mut out);
            short(&mut cut, &format!("{sign:?} {empty}"));
        }
    }

    let layout = desk(1280, 720, &cfg, ShellViewV1::Home, 0);
    for words in NOTICES {
        for open in [
            ShellNoticeOpenV1::Nothing,
            ShellNoticeOpenV1::Again {
                launch: 3,
                back: Some((true, 4)),
            },
        ] {
            let notice = ShellNoticeV1::new(ShellNoticeKindV1::Info, words, 1).opening(open);
            let cards = ShellToastsV1::EMPTY.pushed(notice, 1_000, true);
            let mut hung = ShellHungV1::new();
            hung.arrange(&cards, &layout.theme, 1_000, true);
            let _ = hung.draw(&cards, &layout.theme, layout.accent, 3_000, true, &mut out);
            short(&mut cut, "a notice");
        }
    }

    let about = ShellMenuAboutV1 {
        selected: true,
        clipboard: true,
        paned: true,
        tiled: false,
        minimized: false,
        editing: true,
        focused: true,
        dock: cfg.dock,
    };
    for target in [
        ShellMenuTargetV1::Sea,
        ShellMenuTargetV1::Tab(None),
        ShellMenuTargetV1::Tab(Some(4)),
        ShellMenuTargetV1::Terminal(None),
        ShellMenuTargetV1::Terminal(Some(4)),
    ] {
        let _ = shell::shell_menu(target, about).image(layout.theme, layout.accent);
        short(&mut cut, &format!("{target:?}"));
    }
    let _ = shell::shell_dock_own_menu(cfg.dock).image(layout.theme, layout.accent);
    short(&mut cut, "the dock's menu");

    let mut snap = on_desk(ShellViewV1::Home);
    snap.ui = shell::shell_keys_toggled(cfg, snap.ui).ui;
    for (w, h) in SIZES {
        let layout = desk(w, h, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        let _ = super::shell_search_tests::sheet(&layout, &cfg, &snap);
        short(&mut cut, &format!("{w}x{h} the keys"));
    }

    // What is open: one window makes the narrowest sheet.
    for count in 0..=6 {
        for stays in [true, false] {
            for (w, h) in SIZES {
                let area = shell::ShellRect {
                    x: 0,
                    y: 40,
                    w: w as i32,
                    h: h as i32 - 40 - 90,
                };
                let own = shell::ShellOverviewV1::of(count, area, stays);
                let names = ["メモ", "電卓", "端末 2", "ファイル", "カレンダー", "2048"];
                let viewed: Vec<_> = (0..count)
                    .map(|at| shell::ShellViewedV1 {
                        window: Some(40 + at as u16),
                        title: names[at],
                        away: at + 1 == count,
                        sign: Some(super::shell_app_dock_tests::sign("memo")),
                        picture: None,
                    })
                    .collect();
                let at = shell::ShellOverviewAtV1::default();
                let _ = super::shell_overview_tests::sheet(preset, &own, &viewed, at);
                short(&mut cut, &format!("{w}x{h} {count} windows, {stays}"));
            }
        }
    }

    for typed in ["", "メモ", "設定", ">", "?", "zzzz"] {
        let snap = super::shell_search_tests::open(&cfg, typed);
        for (w, h) in SIZES {
            let layout = desk(w, h, &cfg, ShellViewV1::Home, snap.wall_clock_s);
            let _ = super::shell_search_tests::sheet(&layout, &cfg, &snap);
            short(&mut cut, &format!("{w}x{h} search {typed:?}"));
        }
    }
    cut
}

macro_rules! in_each_look {
    ($($name:ident: $preset:ident,)*) => {
        $(
            mod $name {
                use super::*;

                #[test]
                fn every_page_says_all_of_it() {
                    let cut = pages(ShellThemePresetV1::$preset);
                    assert!(cut.is_empty(), "{cut:#?}");
                }

                #[test]
                fn every_card_and_menu_says_all_of_it() {
                    let cut = cards(ShellThemePresetV1::$preset);
                    assert!(cut.is_empty(), "{cut:#?}");
                }
            }
        )*
    };
}

in_each_look! {
    midnight: Midnight,
    graphite: Graphite,
    paper: Paper,
    contrast: Contrast,
}
