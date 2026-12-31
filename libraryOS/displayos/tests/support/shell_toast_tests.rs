//! The cards of the notices (`ui::shell::toasts`): how they come, stack,
//! run out, stand still under the pointer, open and go, with motion and
//! without; and whether they are shown at all. Host tests of the pure
//! model and its image; the compositor's placement above the windows is
//! the guest's.

use super::render;
use super::shell::{
    self, Image, SHELL_TOAST_ASK_LIFE_MS, SHELL_TOAST_LIFE_MS, SHELL_TOAST_W, ShellConfigV1,
    ShellHungV1, ShellNoticeKindV1, ShellNoticeOpenV1, ShellNoticeV1, ShellThemePresetV1,
    ShellThemeV1, ShellToastHitV1, ShellToastsV1, ShellViewV1,
};

const TH: ShellThemeV1 = ShellThemeV1::MIDNIGHT;
const ACCENT: [u8; 3] = [0xF2, 0xA6, 0x5A];

fn notice(text: &str, open: ShellNoticeOpenV1) -> ShellNoticeV1 {
    ShellNoticeV1::new(ShellNoticeKindV1::Info, text, 0).opening(open)
}

/// Every card the image shows, as the points its middle column hits: the
/// card at each row, top to bottom, once per run.
fn cards_hit(cards: &ShellToastsV1, now: u64, moves: bool) -> Vec<ShellToastHitV1> {
    let (w, h) = cards.size(&TH);
    let mut seen = Vec::new();
    for y in 0..h {
        if let Some(hit) = cards.hit(&TH, now, moves, w / 2, y)
            && seen.last() != Some(&hit)
        {
            seen.push(hit);
        }
    }
    seen
}

#[test]
fn a_card_runs_out_in_five_seconds_and_folds_down() {
    let start =
        ShellToastsV1::EMPTY.pushed(notice("走る", ShellNoticeOpenV1::Nothing), 1_000, true);
    assert!((start.iter().next().unwrap().life_left(1_000) - 1.0).abs() < 1e-6);
    let half = start
        .iter()
        .next()
        .unwrap()
        .life_left(1_000 + SHELL_TOAST_LIFE_MS / 2);
    assert!((half - 0.5).abs() < 0.01, "{half}");
    // Its line in the image is shorter as it runs.
    let line = |cards: &ShellToastsV1, now: u64| {
        let img = cards.image(TH, ACCENT, now, true);
        (0..img.h)
            .map(|y| {
                (0..img.w)
                    .filter(|x| {
                        let px = img.pixel(*x, y);
                        px >> 24 == 255 && ((px >> 16) & 0xFF) == u32::from(ACCENT[0])
                    })
                    .count()
            })
            .max()
            .unwrap()
    };
    let early = line(&start, 1_000 + 400);
    let late = line(&start, 1_000 + 4_000);
    assert!(early > late && late > 0, "{early} then {late}");
    // When it has run out it folds, and is gone a show later.
    let out = start.ticked(1_000 + SHELL_TOAST_LIFE_MS, true);
    assert_eq!(out.len(), 1);
    assert!(out.iter().next().unwrap().folding_ms.is_some());
    assert!(
        out.ticked(1_000 + SHELL_TOAST_LIFE_MS + shell::motion::SHOW_MS, true)
            .is_empty()
    );
    // Without motion it goes the moment it runs out.
    let plain =
        ShellToastsV1::EMPTY.pushed(notice("走る", ShellNoticeOpenV1::Nothing), 1_000, false);
    assert_eq!(
        plain.ticked(1_000 + SHELL_TOAST_LIFE_MS - 1, false).len(),
        1
    );
    assert!(plain.ticked(1_000 + SHELL_TOAST_LIFE_MS, false).is_empty());
    // And asks to be drawn again only then.
    assert_eq!(
        plain.deadline(1_000, false),
        Some(1_000 + SHELL_TOAST_LIFE_MS)
    );
    assert!(ShellToastsV1::EMPTY.deadline(0, true).is_none());
}

#[test]
fn a_card_that_asks_waits_longer_than_one_that_tells() {
    let asks = notice("更新が届きました", ShellNoticeOpenV1::UpdateApply(7));
    let cards = ShellToastsV1::EMPTY.pushed(asks, 1_000, false).pushed(
        notice("保存しました", ShellNoticeOpenV1::Nothing),
        1_000,
        false,
    );
    let told = cards.ticked(1_000 + SHELL_TOAST_LIFE_MS, false);
    assert_eq!(told.len(), 1);
    assert_eq!(told.iter().next().unwrap().notice.open, asks.open);
    assert_eq!(
        told.deadline(1_000 + SHELL_TOAST_LIFE_MS, false),
        Some(1_000 + SHELL_TOAST_ASK_LIFE_MS)
    );
    assert!(
        told.ticked(1_000 + SHELL_TOAST_ASK_LIFE_MS, false)
            .is_empty()
    );
    // It is not drawn for every frame of that time: only as its line moves on.
    let moving = ShellToastsV1::EMPTY.pushed(asks, 1_000, true);
    assert_eq!(moving.deadline(1_010, true), Some(1_026));
    let next = moving.deadline(3_000, true).unwrap() - 3_000;
    assert!((17..=100).contains(&next), "{next}");
}

#[test]
fn a_program_that_fell_has_a_button_for_each_way_on() {
    let again = |back| {
        let open = ShellNoticeOpenV1::Again { launch: 7, back };
        ShellToastsV1::EMPTY.pushed(
            notice("メモ 2.0 が止まりました（使えないメモリに触れた）", open),
            0,
            false,
        )
    };
    // The buttons a row through them meets, from left to right, apart.
    let buttons = |cards: &ShellToastsV1| {
        let (w, h) = cards.size(&TH);
        let row = |y| {
            let mut met: Vec<ShellToastHitV1> = (0..w)
                .filter_map(|x| cards.hit(&TH, 0, false, x, y))
                .collect();
            met.dedup();
            met
        };
        (0..h).map(row).max_by_key(Vec::len).unwrap()
    };
    use ShellToastHitV1::{Back, Card, Later, Open};
    assert_eq!(
        buttons(&again(Some((true, 4)))),
        [
            Card(0),
            Open(0),
            Card(0),
            Back(0),
            Card(0),
            Later(0),
            Card(0)
        ]
    );
    assert_eq!(
        buttons(&again(None)),
        [Card(0), Open(0), Card(0), Later(0), Card(0)]
    );
    // It waits for an answer.
    assert_eq!(again(None).ticked(SHELL_TOAST_LIFE_MS, false).len(), 1);
}

#[test]
fn the_line_stands_still_while_the_pointer_is_on_the_cards() {
    let cards = ShellToastsV1::EMPTY.pushed(notice("待つ", ShellNoticeOpenV1::Nothing), 0, true);
    let held = cards.held(true, 1_000);
    // Far past its life it stands while held, at what was left.
    let still = held.ticked(30_000, true);
    assert_eq!(still.len(), 1);
    assert!(still.iter().next().unwrap().folding_ms.is_none());
    assert!((still.iter().next().unwrap().life_left(30_000) - 0.8).abs() < 0.01);
    // Let go, it runs the rest: 4 seconds more.
    let let_go = still.held(false, 30_000);
    assert!(
        let_go
            .ticked(33_999, true)
            .iter()
            .all(|c| c.folding_ms.is_none())
    );
    assert!(
        let_go
            .ticked(34_000, true)
            .iter()
            .all(|c| c.folding_ms.is_some())
    );
}

#[test]
fn a_card_with_a_place_to_open_has_its_buttons_and_one_without_has_words_alone() {
    let settled =
        |open| ShellToastsV1::EMPTY.pushed(notice("構成を保存に回せませんでした", open), 0, false);
    let with = settled(ShellNoticeOpenV1::Settings);
    let hits = cards_hit(&with, 0, false);
    assert!(hits.contains(&ShellToastHitV1::Card(0)));
    // The buttons sit at the card's left, "開く" first.
    let (_, h) = with.size(&TH);
    let row: Vec<ShellToastHitV1> = (0..SHELL_TOAST_W + 24)
        .filter_map(|x| with.hit(&TH, 0, false, x, h - 12 - 10 - 11))
        .collect();
    let open = row.iter().position(|hit| *hit == ShellToastHitV1::Open(0));
    let later = row.iter().position(|hit| *hit == ShellToastHitV1::Later(0));
    assert!(open.is_some() && later.is_some() && open < later, "{row:?}");
    // An update that can go in has "入れる" there: its card is not the same.
    let update = settled(ShellNoticeOpenV1::UpdateApply(7));
    assert_eq!(update.size(&TH), with.size(&TH));
    assert_ne!(
        update.image(TH, ACCENT, 2_000, false).px,
        with.image(TH, ACCENT, 2_000, false).px
    );
    // Without a place, the whole card is the card.
    let without = settled(ShellNoticeOpenV1::Nothing);
    assert!(
        (0..without.size(&TH).1)
            .flat_map(|y| (0..SHELL_TOAST_W).map(move |x| (x, y)))
            .filter_map(|(x, y)| without.hit(&TH, 0, false, x, y))
            .all(|hit| hit == ShellToastHitV1::Card(0))
    );
    // A card without buttons is shorter.
    assert!(without.size(&TH).1 < with.size(&TH).1);
    // Beside the cards nothing is hit: presses go through.
    assert_eq!(with.hit(&TH, 0, false, 2, 2), None);
}

#[test]
fn a_line_breaks_where_it_is_full_but_not_before_a_closing_mark_or_inside_a_latin_word() {
    let w = SHELL_TOAST_W - 20;
    let lines = |text: &str| shell::shell_toast_lines(&TH, text, w);
    // Fits: one line, whole.
    assert_eq!(lines("短い知らせ"), ("短い知らせ".into(), None));
    // Japanese: the second line does not begin with "。" or "、".
    for filler in 0..12 {
        let text = format!(
            "{}{}。決めるまで作業は止まっています",
            "あ".repeat(16),
            "い".repeat(filler)
        );
        let (first, second) = lines(&text);
        let second = second.expect("two lines");
        assert!(!second.starts_with(['。', '、']), "{first} / {second}");
        assert_eq!(format!("{first}{second}"), text);
    }
    // Latin: a word is not cut when a blank before it is in the line's
    // second half.
    for extra in 0..8 {
        let text = format!(
            "Window opened: {}{}",
            "x".repeat(extra),
            " editor".repeat(8)
        );
        let (first, second) = lines(&text);
        let second = second.expect("two lines");
        let rest = &text[first.len()..];
        assert!(first.ends_with(' ') || rest.starts_with(' '), "{first:?}");
        assert_eq!(second, rest.trim_start());
    }
    // Japanese breaks between two words when the rest has room.
    for (text, first) in [
        (
            "新しい見出しを付けて、長い文も折りたためるようになりました",
            "新しい見出しを付けて、長い文も",
        ),
        (
            "前回開いていた「メモ」「電卓」「ファイル」を開き直せます",
            "前回開いていた「メモ」「電卓」「ファイル」を",
        ),
    ] {
        let broken = shell::shell_toast_lines(&TH, text, w * 3 / 4);
        assert_eq!(broken.0, first);
        assert_eq!(broken.1.as_deref(), Some(&text[first.len()..]));
    }
    // Two sentences stand on a line each when both fit.
    let two = "ドックを隠しました。ホームの何もない所を右クリックすると戻せます";
    let at = two.find("ホーム").unwrap();
    assert_eq!(lines(two), (two[..at].into(), Some(two[at..].into())));
    // Two or three characters are not left alone on the second line.
    let long = "画面の端にマウスを寄せるとドックが出てくるように";
    for more in ["変えた", "変えました", "変えてあります"] {
        let text = format!("{long}{more}");
        if let (first, Some(second)) = lines(&text) {
            assert!(second.chars().count() >= 5, "{first} / {second}");
            assert_eq!(format!("{first}{second}"), text);
        }
    }
    // More than two lines: the second ends with "…" within the width.
    let (_, second) = lines(&"長い文が続きます。".repeat(8));
    assert!(second.unwrap().ends_with('…'));
}

#[test]
fn esc_and_later_fold_the_front_card_and_the_next_comes_forward() {
    let cards = ShellToastsV1::EMPTY
        .pushed(notice("古い", ShellNoticeOpenV1::Nothing), 0, false)
        .pushed(notice("新しい", ShellNoticeOpenV1::Mac), 10, false);
    let after = cards.front_folded(20, false).expect("a card stands");
    assert_eq!(after.len(), 1);
    assert_eq!(after.iter().next().unwrap().notice.text.as_str(), "古い");
    let none = after.front_folded(30, false).unwrap();
    assert!(none.is_empty());
    assert!(
        none.front_folded(40, false).is_none(),
        "Esc means what it did"
    );
    // With motion the card folds down over a show and keeps its place
    // meanwhile; Esc goes on to the next one standing.
    let moving = ShellToastsV1::EMPTY
        .pushed(notice("古い", ShellNoticeOpenV1::Nothing), 0, true)
        .pushed(notice("新しい", ShellNoticeOpenV1::Nothing), 10, true);
    let folding = moving.front_folded(1_000, true).unwrap();
    assert_eq!(folding.len(), 2);
    let both = folding.front_folded(1_010, true).unwrap();
    assert!(both.iter().all(|card| card.folding_ms.is_some()));
}

#[test]
fn a_card_goes_when_what_it_offers_was_done_elsewhere() {
    use ShellNoticeOpenV1::{Mac, Reopen, UpdateApply};
    for moves in [false, true] {
        let mut cards = ShellToastsV1::EMPTY;
        for (at, open) in [Reopen, UpdateApply(7), UpdateApply(8), Mac]
            .into_iter()
            .enumerate()
        {
            cards = cards.pushed(notice("札", open), at as u64, moves);
        }
        let before = cards
            .iter()
            .filter(|card| card.folding_ms.is_none())
            .count();
        let after = cards.settled(
            |open| open == Reopen || matches!(open, UpdateApply(mark) if mark != 8),
            1_000,
            moves,
        );
        let left: Vec<_> = after
            .iter()
            .filter(|card| card.folding_ms.is_none())
            .map(|card| card.notice.open)
            .collect();
        assert!(before > left.len());
        assert_eq!(left, [Mac, UpdateApply(8)]);
    }
}

#[test]
fn a_notice_without_words_gets_no_card() {
    let cards = ShellToastsV1::EMPTY.pushed(notice("  ", ShellNoticeOpenV1::Mac), 0, true);
    assert!(cards.is_empty());
}

#[test]
fn a_window_that_came_can_be_opened_from_its_card_and_one_that_went_cannot() {
    let window = |id, title| shell::ShellWindowV1 {
        id,
        title,
        ..shell::ShellWindowV1::EMPTY
    };
    let came = shell::shell_window_notices(&[], &[window(7, "browser")], 0);
    assert_eq!(came[0].open, ShellNoticeOpenV1::Window(7));
    let went = shell::shell_window_notices(&[window(7, "browser")], &[], 0);
    assert_eq!(went[0].open, ShellNoticeOpenV1::Nothing);
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn hung_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    use ShellNoticeKindV1::{Attention, Info, Ok as Fine};
    use ShellNoticeOpenV1 as Open;
    let fell = (
        Attention,
        "メモ 1.5.0 が止まりました（使えないメモリに触れた）",
        Open::Again {
            launch: 3,
            back: Some((true, 4)),
        },
    );
    let came = (
        Info,
        "更新が届きました: メモ 1.5.0（見出しを付けて、折りたためるようになりました）",
        Open::UpdateApply(7),
    );
    let saved = (Fine, "選んだ文字をコピーしました", Open::Nothing);
    let hidden = (
        Info,
        "ドックを隠しました。ホームの何もない所を右クリックすると戻せます",
        Open::Nothing,
    );
    let again = (
        Info,
        "前回開いていた「メモ」「電卓」「ファイル」を開き直せます",
        Open::Reopen,
    );
    type Told = (ShellNoticeKindV1, &'static str, ShellNoticeOpenV1);
    // Which notices, how long after the last of them, and whether the
    // pointer is on them.
    let looks: [(&str, &[Told], u64, bool); 7] = [
        ("fell", &[fell], 1_600, false),
        ("came", &[came], 9_000, false),
        ("saved", &[saved], 2_000, false),
        ("hidden", &[hidden], 1_000, false),
        ("behind", &[saved, again, came], 1_800, false),
        ("apart", &[saved, again, came], 1_800, true),
        ("comes", &[again, came], 70, false),
    ];
    for preset in [
        ShellThemePresetV1::Midnight,
        ShellThemePresetV1::Graphite,
        ShellThemePresetV1::Paper,
        ShellThemePresetV1::Contrast,
    ] {
        let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
        cfg.utc_offset_min = 540;
        for (name, told, after, apart) in looks {
            let snap = super::shell_home_tests::on_desk(ShellViewV1::Home);
            let layout = super::shell_home_tests::desk(
                2560,
                1440,
                &cfg,
                ShellViewV1::Home,
                snap.wall_clock_s,
            );
            let mut under = render(&layout, &snap);
            let (mut hung, mut cards) = (ShellHungV1::new(), ShellToastsV1::EMPTY);
            for (kind, text, open) in told {
                let notice = ShellNoticeV1::new(*kind, text, 1).opening(*open);
                cards = cards.pushed(notice, 1_000, true);
                hung.arrange(&cards, &layout.theme, 1_000, true);
            }
            let mut now = 1_000 + after;
            if apart {
                cards = cards.held(true, now);
                cards.hover = Some((ShellToastHitV1::Open(0), now));
                hung.arrange(&cards, &layout.theme, now, true);
                now += 1_000;
            }
            let mut out = Image::new(1, 1);
            let corner = hung
                .draw(&cards, &layout.theme, layout.accent, now, true, &mut out)
                .expect("drawn");
            let x = layout.w - (shell::SHELL_HUNG_EDGE + hung.extent().0) * 2;
            let y = ShellHungV1::resting_top(false, false);
            super::shell_bar_tests::lay(&mut under, &layout, &out, (x + corner.0, y + corner.1));
            let mut file = format!("P6\n{} {}\n255\n", layout.w, layout.h).into_bytes();
            for px in under {
                file.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
            let look = format!("{preset:?}").to_lowercase();
            std::fs::write(format!("{prefix}_hung_{look}_{name}.ppm"), file).expect("a preview");
        }
    }
    shell::set_shell_scale_for_tests(None);
}
