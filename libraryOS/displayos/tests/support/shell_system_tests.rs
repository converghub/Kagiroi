//! Host tests of what the shell says about the system and of what can be
//! taken back: the services, the messages, the processes, the clock, Undo,
//! and the Start panel. Included by `shell_workbench_tests.rs`, whose helpers
//! they use. They run the production functions on plain values; they are not
//! a guest scanout or input witness.

use super::shell::{
    ShellActionV1, ShellChangeSourceV1 as Source, ShellChangesV1, ShellIoV1, ShellMessagesV1,
    ShellNoticeKindV1, ShellNoticeV1, ShellOpenV1, ShellPaletteKeyV1 as Key, ShellProcessKindV1,
    ShellProcessListV1, ShellProcessSeenV1, ShellSheetV1, ShellSystemPageV1, ShellThemePresetV1,
    ShellUndoRefusedV1 as Refused, ShellViewV1, ShellWorkV1,
};
use super::*;

fn name(text: &str) -> shell::ShellNameV1 {
    shell::ShellNameV1::titled(text).expect("a name")
}

// ---- what is dead or off ------------------------------------------------------

#[test]
fn network_status_distinguishes_service_liveness_from_the_displays_device_inventory() {
    assert_eq!(
        ShellNetV1::observed(false, true),
        ShellNetV1::RunningCardUnknown
    );
    assert_eq!(ShellNetV1::observed(false, false), ShellNetV1::NoCard);
    assert_eq!(ShellNetV1::observed(true, false), ShellNetV1::Stopped);
    assert_eq!(ShellNetV1::observed(true, true), ShellNetV1::Running);
}

#[test]
fn what_this_machine_does_not_measure_is_not_shown_as_zero() {
    let cfg = shell::parse_shell_config(
        "custom.a = A | L: leases_active | R: running | S: scheduler_rate | P: preempt_rate\n\
         panels = leases, a\n",
    )
    .unwrap();
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let mut unknown = sample_snapshot();
    unknown.lease_known = false;
    // Whatever the counts are, nothing of them is drawn.
    let mut other = unknown;
    other.lease_active = 77;
    other.lease_revoking = 5;
    assert!(render(&l, &unknown) == render(&l, &other));
    let mut known = other;
    known.lease_known = true;
    assert!(render(&l, &known) != render(&l, &other));
    // Nothing of it breathes either.
    let (mut a, mut b) = (other, other);
    a.anim_ms = 1_000;
    b.anim_ms = 1_125;
    let leases = panel_region(ShellPanelKindV1::Leases);
    assert!(!shell::shell_region_changes(&l, &a, &b)[leases]);
}

/// What the status bar says, as pixels of its left end.
fn message_pixels(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<u32> {
    let bar = l.status;
    rect_pixels(
        &render(l, snap),
        l,
        ShellRect {
            w: bar.w / 3,
            ..bar
        },
    )
}

#[test]
fn the_summary_names_what_is_off_and_alarms_only_about_what_failed() {
    let l = layout(1280, 720);
    let all = sample_snapshot();
    let mut no_card = all;
    no_card.net = ShellNetV1::NoCard;
    let mut neither = no_card;
    neither.linux = ShellLinuxV1::Unbound;
    let mut no_disk = neither;
    no_disk.storage_label = "no disk";
    let frames: Vec<Vec<u32>> = [all, no_card, neither, no_disk]
        .iter()
        .map(|snap| message_pixels(&l, snap))
        .collect();
    for (at, frame) in frames.iter().enumerate() {
        for other in &frames[at + 1..] {
            assert!(frame != other, "each says something else");
        }
    }
    // Off is no alarm: the tag in the top bar stays what it is.
    for snap in [&no_card, &neither, &no_disk] {
        assert!(!shell::shell_region_changes(&l, &all, snap)[REGION_STATE]);
    }
    // A service that fell silent is one, after the boot only.
    let mut silent = all;
    silent.diagnostics = ShellPulseV1::Heard(9_000);
    assert!(shell::shell_region_changes(&l, &all, &silent)[REGION_STATE]);
    let mut lost = all;
    lost.orch_label = "no answer";
    lost.orch_age_ms = Some(20_000);
    assert!(shell::shell_region_changes(&l, &all, &lost)[REGION_STATE]);
    let mut busy = all;
    busy.orch_label = "busy";
    busy.orch_age_ms = Some(20_000);
    assert!(
        !shell::shell_region_changes(&l, &all, &busy)[REGION_STATE],
        "an orchestrator at work is no alarm"
    );
    // A service that is not part of this display says nothing to worry about.
    let mut absent = all;
    absent.diagnostics = ShellPulseV1::Absent;
    absent.net = ShellNetV1::Unknown;
    absent.linux = ShellLinuxV1::Unknown;
    assert!(!shell::shell_region_changes(&l, &all, &absent)[REGION_STATE]);
}

#[test]
fn an_age_is_counted_only_once_it_says_something() {
    let l = layout(1280, 720);
    let services = panel_region(ShellPanelKindV1::Services);
    let at = |age: u64| {
        let mut s = sample_snapshot();
        s.orch_age_ms = Some(age);
        s.diagnostics = ShellPulseV1::Heard(age);
        s
    };
    assert!(
        !shell::shell_region_changes(&l, &at(100), &at(2_900))[services],
        "below three seconds both are now"
    );
    assert!(shell::shell_region_changes(&l, &at(2_900), &at(3_100))[services]);
    assert!(shell::shell_region_changes(&l, &at(3_100), &at(4_100))[services]);
}

#[test]
fn every_look_keeps_its_text_readable_on_every_ground() {
    let luminance = |rgb: shell::ShellRgbV1| -> f64 {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(rgb[0]) + 0.7152 * part(rgb[1]) + 0.0722 * part(rgb[2])
    };
    let ratio = |a, b| {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        for (ink, color) in [
            ("ink", th.ink),
            ("ink_soft", th.ink_soft),
            ("ink_faint", th.ink_faint),
            ("ink_dim", th.ink_dim),
            ("ok", th.ok),
            ("attention", th.attention),
        ] {
            for (ground, under) in [
                ("ground", th.ground),
                ("bar", th.bar),
                ("tile", th.tile),
                ("card", th.card),
            ] {
                let got = ratio(color, under);
                assert!(
                    got >= 4.5,
                    "{}: {ink} on {ground} is {got:.2}:1",
                    preset.name()
                );
            }
        }
        // The four inks stay four: each is told from the next.
        for pair in [th.ink, th.ink_soft, th.ink_faint, th.ink_dim].windows(2) {
            assert!(
                ratio(pair[0], th.card) > ratio(pair[1], th.card),
                "{}",
                preset.name()
            );
        }
    }
}

// ---- the clock ----------------------------------------------------------------

#[test]
fn the_clock_moves_by_the_compositions_offset_and_nothing_else_does() {
    for (text, minutes) in [
        ("utc", 0),
        ("UTC", 0),
        ("jst", 540),
        ("+09:00", 540),
        ("+00:00", 0),
        ("-00:00", 0),
        ("-03:30", -210),
        ("+05:45", 345),
        ("+14:00", 840),
        ("-12:00", -720),
    ] {
        assert_eq!(shell::parse_shell_utc_offset(text), Some(minutes), "{text}");
    }
    for bad in [
        "", "9", "+9:00", "+09", "09:00", "+09:20", "+14:15", "-12:15", "+09:60", "+0900",
        "+09:00 ", "+ 9:00", "++9:00", "+09:0a", "est",
    ] {
        assert_eq!(shell::parse_shell_utc_offset(bad), None, "{bad:?}");
    }
    let utc = ShellConfigV1::DEFAULT;
    let jst = utc.with_utc_offset(540).unwrap();
    assert!(utc.with_utc_offset(541).is_none() && utc.with_utc_offset(900).is_none());
    let mut broken = utc;
    broken.utc_offset_min = 7;
    assert!(!broken.is_valid());
    // Written only when it says something, so that a build from before it
    // reads what it can read.
    assert!(!config_text(&utc).contains("utc_offset"));
    assert!(config_text(&jst).contains("utc_offset = +09:00\n"));
    let west = utc.with_utc_offset(-210).unwrap();
    for cfg in [jst, west] {
        assert_eq!(shell::parse_shell_config(&config_text(&cfg)), Ok(cfg));
    }
    assert!(shell::parse_shell_config("utc_offset = 9\n").is_err());
    // The clock region alone shows the difference in the terminal view.
    let snap = sample_snapshot();
    let (a, b) = (
        layout_with(1280, 720, &utc, true).unwrap(),
        layout_with(1280, 720, &jst, true).unwrap(),
    );
    let (pa, pb) = (render(&a, &snap), render(&b, &snap));
    let clock = shell::shell_region_rect(&a, REGION_CLOCK);
    let differs: Vec<(i32, i32)> = (0..a.h)
        .flat_map(|y| (0..a.w).map(move |x| (x, y)))
        .filter(|(x, y)| pa[(y * a.w + x) as usize] != pb[(y * a.w + x) as usize])
        .collect();
    assert!(!differs.is_empty());
    assert!(differs.iter().all(|(x, y)| clock.contains(*x, *y)));
    // A refresh of the region is a full render.
    let mut later = snap;
    later.wall_clock_s += 60;
    let mut frame = pb.clone();
    let changed = shell::shell_region_changes(&b, &snap, &later);
    assert!(changed[REGION_CLOCK]);
    let _ = shell::shell_redraw_regions(&mut frame, &base(&b), &b, &later, &changed);
    assert!(frame == render(&b, &later));
}

#[test]
fn the_date_rolls_over_with_the_offset() {
    let line = |at, offset| shell::shell_date_line(at, offset).unwrap();
    // 2026-12-01T05:03:22Z
    let at = 1_796_101_402;
    assert_eq!(line(at, 0), "2026-12-01 Tue 05:03:22 UTC (+00:00)");
    assert_eq!(line(at, 540), "2026-12-01 Tue 14:03:22 JST (+09:00)");
    assert_eq!(line(at, 330), "2026-12-01 Tue 10:33:22 +05:30 (+05:30)");
    assert_eq!(line(at, -330), "2026-11-30 Mon 23:33:22 -05:30 (-05:30)");
    // New year, both ways, and the leap day.
    assert_eq!(
        line(1_798_761_599, 0),
        "2026-12-31 Thu 23:59:59 UTC (+00:00)"
    );
    assert_eq!(
        line(1_798_761_599, 540),
        "2027-01-01 Fri 08:59:59 JST (+09:00)"
    );
    assert_eq!(
        line(1_835_395_200, 0),
        "2028-02-29 Tue 00:00:00 UTC (+00:00)"
    );
    assert_eq!(
        line(1_835_395_200, -60),
        "2028-02-28 Mon 23:00:00 -01:00 (-01:00)"
    );
    // No clock, no date.
    assert_eq!(shell::shell_date_line(0, 540), None);
}

/// The Mac's tool names what it builds by the time, in UTC.
#[test]
fn a_version_named_by_its_time_is_shown_as_that_time_on_the_desktops_clock() {
    // 2026-12-23 02:40:00 UTC
    let now = 1_798_080_000 - 1_798_080_000 % 86_400 + 2 * 3_600 + 40 * 60;
    let day = shell::shell_date_line(now, 0).unwrap();
    assert!(day.starts_with("2026-12-24"), "{day}");
    let said = |text: &str, offset| shell::shell_version_times(text, now, offset);
    assert_eq!(
        said("20261224.023552 → 20261224.023742+2", 540).unwrap(),
        "11:35:52 の版 → 11:37:42 の版+2"
    );
    assert_eq!(
        said("本体 20261224.023552", 0).unwrap(),
        "本体 02:35:52 の版"
    );
    // Another day, also when it is one only on this clock.
    assert_eq!(said("20261223.145900", 540).unwrap(), "12/23 23:59 の版");
    assert_eq!(said("20261223.150100", 540).unwrap(), "00:01:00 の版");
    assert_eq!(said("20240229.120000", 0).unwrap(), "2/29 12:00 の版");
    for other in [
        "1.2",
        "起動した版",
        "",
        "20261224.0235521",
        "120261224.023552",
        "20261324.023552",
        "20261224.243552",
        "20261224-023552",
        "20261224.02355",
    ] {
        assert_eq!(said(other, 540), None, "{other}");
    }
}

// ---- Undo ---------------------------------------------------------------------

/// The whole record of changes, with the composition beside it, as
/// `apply_shell_config` and `step_shell_config` keep them.
struct Desk {
    cfg: ShellConfigV1,
    changes: ShellChangesV1,
}

impl Desk {
    fn new(cfg: ShellConfigV1) -> Self {
        Self {
            cfg,
            changes: ShellChangesV1::EMPTY,
        }
    }

    fn apply(&mut self, next: ShellConfigV1, source: Source) {
        assert!(next.is_valid());
        self.changes.record(&self.cfg, &next, source, 1_000);
        self.cfg = next;
    }

    fn undo(&mut self, undo: bool) -> Result<String, Refused> {
        let label = if undo {
            self.changes.undo_label()
        } else {
            self.changes.redo_label()
        }
        .unwrap_or("")
        .to_string();
        self.cfg = self.changes.step(&self.cfg, undo, 2_000)?;
        Ok(label)
    }
}

/// Every change of the composition the palette, the pointer and the typed
/// command can make, from a composition with everything in it.
fn changes_from(cfg: ShellConfigV1) -> Vec<(String, ShellConfigV1)> {
    let mut out = Vec::new();
    for edit in [false, true] {
        let state = ui(ShellHitV1::None, ShellHitV1::None, edit);
        for (action, title) in palette_entries(&cfg, edit) {
            let next = shell::shell_act(cfg, state, action).cfg;
            if next != cfg {
                out.push((title, next));
            }
        }
    }
    for tool in ShellToolV1::ALL {
        let (next, _) = shell::shell_click(cfg, false, ShellHitV1::Tool(tool));
        if next != cfg {
            out.push((format!("tool {}", tool.name()), next));
        }
    }
    for slot in cfg.panels {
        for by in [-1, 1] {
            let next = cfg.with_panel_moved(slot.kind, by);
            if slot.enabled && next != cfg {
                out.push((format!("move {:?} {by}", slot.kind), next));
            }
        }
    }
    let app = shell::parse_shell_app("calc", "Calc | spawn calc").unwrap();
    out.push(("an app".into(), cfg.with_app(app).unwrap()));
    for panel in cfg.custom.iter().filter(|panel| panel.is_defined()) {
        out.push((
            format!("remove {}", panel.id.as_str()),
            cfg.without_custom(panel.id.as_str()).unwrap(),
        ));
    }
    out
}

#[test]
fn every_change_of_the_composition_is_taken_back_exactly() {
    // Hidden panels out of their default places and a free custom slot
    // between taken ones: what the text form would lose.
    let panel = |id: &str| shell::parse_shell_custom_panel(id, "P | F: fps").unwrap();
    let cfg = MEASURING
        .with_custom(panel("one"))
        .and_then(|cfg| cfg.with_custom(panel("two")))
        .and_then(|cfg| cfg.with_custom(panel("three")))
        .and_then(|cfg| cfg.without_custom("two"))
        .unwrap()
        .with_panel_moved(ShellPanelKindV1::Leases, -1)
        .with_panel_enabled(ShellPanelKindV1::Leases, false)
        .with_theme(ShellThemePresetV1::Paper);
    let read_back = shell::parse_shell_config(&config_text(&cfg)).unwrap();
    assert_ne!(read_back, cfg, "the text form is not an exact copy");
    let all = changes_from(cfg);
    assert!(all.len() > 40, "{}", all.len());
    for (title, next) in all {
        let mut desk = Desk::new(cfg);
        desk.apply(next, Source::Palette);
        let what = desk.changes.undo_label().unwrap().to_string();
        // With the verb of the palette before it, it fits one of its lines.
        let line = format!("取り消す: {what}");
        assert!(!what.is_empty() && line.len() <= 80, "{title}: {what:?}");
        assert!(what != "構成", "{title}: says what it was");
        assert_eq!(desk.undo(true).unwrap(), what, "{title}");
        assert_eq!(desk.cfg, cfg, "{title}");
        // And done again, exactly.
        assert_eq!(desk.undo(false).unwrap(), what, "{title}");
        assert_eq!(desk.cfg, next, "{title}");
    }
}

#[test]
fn undo_goes_back_step_by_step_and_a_new_change_ends_redo() {
    let start = MEASURING;
    let mut desk = Desk::new(start);
    assert_eq!(desk.undo(true), Err(Refused::Nothing));
    assert_eq!(desk.undo(false), Err(Refused::Nothing));
    let paper = start.with_theme(ShellThemePresetV1::Paper);
    let left = paper.with_side(ShellSideV1::Left);
    desk.apply(paper, Source::Typed);
    desk.apply(left, Source::Pointer);
    assert_eq!(desk.changes.undo_label(), Some("パネルの位置 右 → 左"));
    assert_eq!(desk.undo(true).unwrap(), "パネルの位置 右 → 左");
    assert_eq!(desk.cfg, paper);
    assert_eq!(desk.changes.redo_label(), Some("パネルの位置 右 → 左"));
    assert_eq!(desk.undo(true).unwrap(), "見た目 夜 → 紙");
    assert_eq!(desk.cfg, start);
    assert_eq!(desk.undo(true), Err(Refused::Nothing));
    assert_eq!(desk.undo(false).unwrap(), "見た目 夜 → 紙");
    // Something else is done: what was taken back is gone.
    let off = paper.with_motion(false);
    desk.apply(off, Source::Palette);
    assert_eq!(desk.undo(false), Err(Refused::Nothing));
    assert_eq!(desk.changes.undo_label(), Some("動きを切る"));
    // The list names all of it, with the surface each came from.
    let rows: Vec<(&str, &str)> = desk
        .changes
        .rows()
        .iter()
        .map(|row| (row.source.name(), row.what()))
        .collect();
    assert_eq!(
        rows,
        [
            ("コマンド", "見た目 夜 → 紙"),
            ("ポインター", "パネルの位置 右 → 左"),
            ("取り消し", "パネルの位置 右 → 左"),
            ("取り消し", "見た目 夜 → 紙"),
            ("やり直し", "見た目 夜 → 紙"),
            ("パレット", "動きを切る"),
        ]
    );
    // `shell reload` puts the same composition in effect: no change.
    let same = desk.cfg;
    desk.apply(same, Source::Typed);
    assert_eq!(desk.changes.rows().len(), 6);
    // Reset is a change like any other, and says what it was.
    desk.apply(ShellConfigV1::DEFAULT, Source::Palette);
    assert_eq!(desk.undo(true).unwrap(), "はじめの設定に戻す");
    assert_eq!(desk.cfg, off);
}

#[test]
fn undo_never_overwrites_what_it_does_not_know_of() {
    let paper = MEASURING.with_theme(ShellThemePresetV1::Paper);
    let mut desk = Desk::new(MEASURING);
    desk.apply(paper, Source::Typed);
    // Something put another composition in effect without saying so.
    desk.cfg = paper.with_rail(false);
    assert_eq!(desk.undo(true), Err(Refused::Superseded));
    assert_eq!(desk.cfg, paper.with_rail(false));
    // The next change starts the record from what is in effect.
    let next = desk.cfg.with_motion(false);
    desk.apply(next, Source::Typed);
    assert_eq!(desk.undo(true).unwrap(), "動きを切る");
    assert_eq!(desk.cfg, paper.with_rail(false));
    assert_eq!(desk.undo(true), Err(Refused::Nothing));
    // What the boot brought is where the record starts.
    let mut booted = Desk::new(MEASURING);
    booted.apply(paper, Source::Typed);
    booted.changes.baseline();
    assert_eq!(booted.undo(true), Err(Refused::Nothing));
    assert_eq!(booted.changes.rows().len(), 1, "the list stays");
}

#[test]
fn the_record_of_changes_is_bounded() {
    let mut desk = Desk::new(MEASURING);
    for at in 0..40u8 {
        let next = desk
            .cfg
            .with_utc_offset(i16::from(at % 2 + 1) * 15 * i16::from(at % 9 + 1))
            .unwrap();
        if next != desk.cfg {
            desk.apply(next, Source::Typed);
        }
    }
    assert_eq!(desk.changes.rows().len(), shell::SHELL_CHANGE_ROWS);
    let mut back = 0;
    while desk.undo(true).is_ok() {
        back += 1;
    }
    assert_eq!(back, shell::SHELL_UNDO_DEPTH);
    let seqs: Vec<u32> = desk.changes.rows().iter().map(|row| row.seq).collect();
    assert!(seqs.windows(2).all(|pair| pair[1] == pair[0] + 1));
    // The values are kept, so what each costs decides how many there can be.
    assert!(
        core::mem::size_of::<ShellConfigV1>() * (shell::SHELL_UNDO_DEPTH + 1) <= 48 * 1024,
        "{}",
        core::mem::size_of::<ShellConfigV1>()
    );
}

#[test]
fn the_palette_offers_undo_only_when_it_is_handed_something_to_undo() {
    let cfg = MEASURING;
    let state = palette_open(cfg, false);
    let titles = |state: &ShellUiV1| -> Vec<String> {
        shell::shell_palette_entries(&cfg, state)
            .into_iter()
            .map(|(_, title)| title)
            .collect()
    };
    assert!(!titles(&state).iter().any(|t| t.starts_with("取り消す")));
    let mut offered = state;
    offered.palette = state
        .palette
        .map(|open| open.with_undo(&cfg, &state, Some("見た目 夜 → 紙"), None));
    let listed = titles(&offered);
    assert!(listed.contains(&"取り消す: 見た目 夜 → 紙".to_string()));
    assert!(!listed.iter().any(|t| t.starts_with("やり直す")));
    // It answers to its own name first, and to what it names last: asking
    // for a theme is not asking to take one back.
    let open = |query: &str| {
        let mut state = offered;
        for ch in query.chars() {
            state = shell::shell_palette_key(cfg, state, Key::Char(ch)).ui;
        }
        state.palette.unwrap().chosen()
    };
    assert_eq!(
        open("theme paper"),
        Some(ShellActionV1::Theme(ShellThemePresetV1::Paper))
    );
    for query in [
        "u",
        "und",
        "undo",
        "UNDO",
        "undo 紙",
        "取り消す",
        "取り消す: 見た目",
    ] {
        assert_eq!(open(query), Some(ShellActionV1::Undo), "{query}");
    }
    for (action, io) in [
        (ShellActionV1::Undo, ShellIoV1::Undo),
        (ShellActionV1::Redo, ShellIoV1::Redo),
    ] {
        let out = shell::shell_act(cfg, offered, action);
        assert_eq!((out.io, out.cfg, out.ui.palette), (Some(io), cfg, None));
    }
    // What was open before a restart comes before everything else, and only
    // while there is something.
    let again = |names| {
        let palette = state.palette.unwrap().with_again(&cfg, &state, names);
        (
            palette.chosen(),
            palette.rows[0].unwrap().title().to_string(),
        )
    };
    let (chosen, title) = again("ファイル、メモ");
    let reopen = ShellActionV1::Open(ShellOpenV1::Again);
    assert_eq!(chosen, Some(reopen));
    assert_eq!(title, "続きを開く: ファイル、メモ");
    assert_ne!(again("").0, Some(reopen));
    let out = shell::shell_act(cfg, offered, reopen);
    assert_eq!((out.io, out.ui.palette), (Some(ShellIoV1::Again), None));
}

// ---- messages -----------------------------------------------------------------

fn message(kind: ShellNoticeKindV1, text: &str, at_ms: u64) -> ShellNoticeV1 {
    ShellNoticeV1::new(kind, text, at_ms)
}

#[test]
fn messages_are_kept_in_order_and_the_oldest_give_way() {
    let mut kept = ShellMessagesV1::EMPTY;
    assert!(kept.is_empty());
    kept.record(message(ShellNoticeKindV1::Info, "   ", 1));
    assert!(kept.is_empty(), "nothing was said");
    for at in 0..200u64 {
        kept.record(message(
            ShellNoticeKindV1::Info,
            &format!("line {at}\u{7}\n"),
            at,
        ));
    }
    assert_eq!(kept.len(), shell::SHELL_HISTORY_MESSAGES);
    assert_eq!(kept.dropped(), 72);
    let oldest: Vec<&str> = kept.oldest().map(|m| m.text.as_str()).collect();
    assert_eq!(oldest.first(), Some(&"line 72"), "control characters go");
    assert_eq!(oldest.last(), Some(&"line 199"));
    let mut newest: Vec<&str> = kept.newest().map(|m| m.text.as_str()).collect();
    newest.reverse();
    assert_eq!(newest, oldest);
    // Every one of them is told apart by the generation.
    let before = kept.generation();
    kept.record(message(ShellNoticeKindV1::Ok, "more", 300));
    assert_ne!(kept.generation(), before);
}

#[test]
fn a_filter_finds_words_and_kinds_in_any_order() {
    use ShellNoticeKindV1::{Attention, Info, Ok as Success};
    let mut kept = ShellMessagesV1::EMPTY;
    kept.record(message(Info, "Window opened: Files", 1));
    kept.record(message(Attention, "No room for another terminal", 2));
    kept.record(message(Success, "構成をディスクに保存しました", 3));
    kept.record(message(Info, "Window closed: Files", 4));
    let find = |filter: &str, from: usize| -> (usize, Vec<String>) {
        let mut page = [ShellNoticeV1::EMPTY; 2];
        let (total, filled) = kept.page(filter, from, &mut page);
        let rows = page[..filled]
            .iter()
            .map(|m| m.text.as_str().to_string())
            .collect();
        (total, rows)
    };
    assert_eq!(
        find("", 0),
        (
            4,
            vec![
                "Window closed: Files".into(),
                "構成をディスクに保存しました".into()
            ]
        )
    );
    assert_eq!(find("", 3).1, vec!["Window opened: Files".to_string()]);
    assert_eq!(find("FILES window", 0).0, 2, "any order, any case");
    assert_eq!(
        find("warn", 0).1,
        vec!["No room for another terminal".to_string()]
    );
    assert_eq!(find("info opened", 0).0, 1);
    assert_eq!(find("nothing like it", 0), (0, vec![]));
}

// ---- processes ----------------------------------------------------------------

fn seen(pid: u32, group: u32, waiting: bool, kind: ShellProcessKindV1) -> ShellProcessSeenV1 {
    ShellProcessSeenV1 {
        pid,
        group,
        waiting,
        kind,
        name: shell::ShellNameV1::EMPTY,
        stamp: None,
        cpu_permille: None,
    }
}

#[test]
fn processes_are_grouped_with_their_threads() {
    use ShellProcessKindV1::{Linux, Program, Service};
    let mut entries = vec![
        seen(5001, 5000, true, Program),
        seen(2, 2, false, Service),
        seen(5000, 5000, true, Program),
        seen(1, 0, true, Service),
        seen(5002, 5000, false, Program),
        seen(6000, 6000, true, Program),
    ];
    entries[2].name = name("git");
    entries[3].name = name("OrchestratorOS");
    entries[0].cpu_permille = Some(100);
    entries[4].cpu_permille = Some(250);
    let list = ShellProcessListV1::of(&entries, 3);
    let rows: Vec<_> = list
        .rows()
        .map(|row| {
            (
                row.pid,
                row.name.as_str(),
                row.kind,
                row.threads,
                row.waiting,
                row.cpu_permille,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (1, "OrchestratorOS", Service, 1, true, None),
            (2, "", Service, 1, false, None),
            // Threads make it a Linux program; one that runs makes it ready.
            (5000, "git", Linux, 3, false, Some(350)),
            (6000, "", Program, 1, true, None),
        ]
    );
    assert_eq!(list.more(), 3);
    // More than the list holds is counted, not lost.
    let many: Vec<_> = (1..=100).map(|pid| seen(pid, pid, true, Program)).collect();
    let list = ShellProcessListV1::of(&many, 0);
    assert_eq!(list.len(), shell::SHELL_PROCESS_ROWS);
    assert_eq!(list.more() as usize, 100 - shell::SHELL_PROCESS_ROWS);
    assert!(ShellProcessListV1::of(&[], 0).is_empty());
}

// All views use the same process-wide list. Do not publish a second
// fixture in the middle of a CPU/GPU or stale-generation comparison.
pub(super) static PUBLISHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_processes_view_shows_the_list_it_was_given() {
    let _alone = PUBLISHING.lock().unwrap();
    let (l, mut snap) = viewing(
        layout_with(1280, 720, &ShellConfigV1::DEFAULT, true).unwrap(),
        ShellViewV1::Processes,
    );
    let before = render(&l, &snap);
    let mut entries = vec![seen(2, 2, false, ShellProcessKindV1::Service)];
    entries[0].name = name("DisplayOS");
    let one = shell::set_shell_processes(ShellProcessListV1::of(&entries, 0));
    assert_ne!(one, 0);
    let mut first = snap;
    first.process_list = one;
    assert!(shell::shell_region_changes(&l, &snap, &first)[REGION_VIEW]);
    let unmeasured = render(&l, &first);
    assert!(unmeasured != before);
    // With a share measured the column shows it and the footer goes.
    entries[0].cpu_permille = Some(123);
    snap.process_list = shell::set_shell_processes(ShellProcessListV1::of(&entries, 0));
    assert_ne!(snap.process_list, one);
    assert!(shell::shell_region_changes(&l, &first, &snap)[REGION_VIEW]);
    assert!(render(&l, &snap) != unmeasured);
    // A refresh of the view is a full render.
    let mut frame = unmeasured.clone();
    let changed = shell::shell_region_changes(&l, &first, &snap);
    let _ = shell::shell_redraw_regions(&mut frame, &base(&l), &l, &snap, &changed);
    assert!(frame == render(&l, &snap));
    // More rows than the view has room for end in a count, inside the area.
    let many: Vec<_> = (1..=200)
        .map(|pid| seen(pid, pid, true, ShellProcessKindV1::Program))
        .collect();
    snap.process_list = shell::set_shell_processes(ShellProcessListV1::of(&many, 0));
    let full = render(&l, &snap);
    for y in l.main.bottom()..l.status.y {
        for x in l.main.x..l.main.right() {
            let at = (y * l.w + x) as usize;
            assert_eq!(full[at], before[at], "({x},{y}) under the work area");
        }
    }
    assert_eq!(
        ShellViewV1::from_name("processes"),
        Some(ShellViewV1::Processes)
    );
}

// ---- the sheet of the system ------------------------------------------------------

/// A desk that shows `page` of the system's sheet, a while after it came.
fn system_page(w: usize, h: usize, page: ShellSystemPageV1) -> (ShellLayoutV1, ShellSnapshotV1) {
    let view = match page {
        ShellSystemPageV1::Programs => ShellViewV1::Processes,
        _ => ShellViewV1::System,
    };
    let mut snap = super::shell_home_tests::on_desk(view);
    snap.ui.system.numbers = page == ShellSystemPageV1::Numbers;
    snap.work = worked(&[80, 160, 640, 320]);
    let l = super::shell_home_tests::desk(w, h, &ShellConfigV1::DEFAULT, view, snap.wall_clock_s);
    (l, snap)
}

/// A machine of four processors that were this busy, in thousandths of one.
fn worked(seconds: &[u32]) -> ShellWorkV1 {
    let mut work = ShellWorkV1::UNKNOWN;
    (work.cores, work.memory_mib, work.free_mib) = (4, 4096, 3072);
    for busy in seconds {
        work.push(*busy);
    }
    work
}

/// The parts of the sheet's upper `rows` that act or answer.
fn system_hits(l: &ShellLayoutV1, snap: &ShellSnapshotV1, rows: i32) -> Vec<ShellHitV1> {
    let mut found = Vec::new();
    for y in (l.main.y..(l.main.y + rows).min(l.main.bottom())).step_by(4) {
        for x in (l.main.x..l.main.right()).step_by(4) {
            let hit = shell::shell_hit(l, snap, x, y);
            if matches!(hit, ShellHitV1::SystemPage(_) | ShellHitV1::SystemSecond(_))
                && !found.contains(&hit)
            {
                found.push(hit);
            }
        }
    }
    found
}

#[test]
fn the_pages_of_the_system_are_one_sheet_that_is_turned_by_press_and_key() {
    use ShellSystemPageV1::{Numbers, Overview, Programs};
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in SIZES {
        for page in ShellSystemPageV1::ALL {
            let (l, snap) = system_page(w, h, page);
            assert_eq!(ShellSystemPageV1::of(&snap.ui), Some(page));
            let hits = system_hits(&l, &snap, 70);
            for other in ShellSystemPageV1::ALL {
                let hit = ShellHitV1::SystemPage(other);
                assert!(hits.contains(&hit), "{w}x{h} {page:?}: {hit:?}");
                let held = ShellUiV1 {
                    pressed: hit,
                    ..snap.ui
                };
                let out = shell::shell_release(cfg, held, hit);
                assert_eq!(ShellSystemPageV1::of(&out.ui), Some(other));
                // Let go somewhere else it turns nothing.
                let out = shell::shell_release(cfg, held, ShellHitV1::Sheet);
                assert_eq!(ShellSystemPageV1::of(&out.ui), Some(page));
            }
        }
    }
    let ui = system_page(1280, 720, Overview).1.ui;
    let turn = |ui, dir, round| {
        let out = shell::shell_system_key(cfg, ui, dir, round).unwrap();
        (ShellSystemPageV1::of(&out.ui).unwrap(), out.ui)
    };
    let (page, ui) = turn(ui, 1, false);
    assert_eq!(page, Programs);
    let (page, ui) = turn(ui, 1, false);
    assert_eq!(page, Numbers);
    assert_eq!(turn(ui, 1, false).0, Numbers, "an arrow stops at the end");
    assert_eq!(turn(ui, 1, true).0, Overview, "Tab goes round");
    let home = ShellUiV1 {
        view: ShellViewV1::Home,
        ..ui
    };
    assert_eq!(shell::shell_system_key(cfg, home, 1, true), None);
    // Left and opened again it is at its first page.
    let mut left = home;
    shell::shell_system_came(&ui, &mut left, 5_000);
    left.view = ShellViewV1::System;
    assert_eq!(ShellSystemPageV1::of(&left), Some(Overview));
}

#[test]
fn the_dial_has_a_tick_for_every_second_that_was_measured() {
    let (l, mut snap) = system_page(1920, 1080, ShellSystemPageV1::Overview);
    let seconds = |snap: &ShellSnapshotV1| {
        system_hits(&l, snap, 340)
            .iter()
            .filter(|hit| matches!(hit, ShellHitV1::SystemSecond(_)))
            .count()
    };
    assert_eq!(seconds(&snap), 4);
    // More than it keeps: the oldest are gone, and there is a gap in front
    // of the second hand.
    snap.work = worked(&[200; 100]);
    assert_eq!(seconds(&snap), SHELL_HISTORY_LEN);
    snap.work = ShellWorkV1::UNKNOWN;
    assert_eq!(seconds(&snap), 0);
    // The share is of all processors together, and never more than all.
    assert_eq!(worked(&[1000]).busy(), Some(250));
    assert_eq!(worked(&[9000]).busy(), Some(1000));
    assert_eq!(ShellWorkV1::UNKNOWN.busy(), None);
    // The pointer on a tick is shown, and nothing else is drawn for it.
    snap.work = worked(&[80, 160, 640, 320]);
    let mut over = snap;
    over.ui.hover = *system_hits(&l, &snap, 340)
        .iter()
        .find(|hit| matches!(hit, ShellHitV1::SystemSecond(_)))
        .unwrap();
    let changed = shell::shell_region_changes(&l, &snap, &over);
    let flagged: Vec<usize> = (0..SHELL_REGION_COUNT).filter(|i| changed[*i]).collect();
    assert_eq!(flagged, [REGION_VIEW]);
    assert_ne!(render(&l, &snap), render(&l, &over));
}

#[test]
fn the_time_the_machine_was_started_at_does_not_go_to_and_fro() {
    let mut work = ShellWorkV1::UNKNOWN;
    work.started(1_000_100, 50_900);
    assert_eq!(work.started_s, 1_000_050);
    // The two clocks turn their second at different moments.
    work.started(1_000_101, 51_000);
    assert_eq!(work.started_s, 1_000_050);
    work.started(1_000_101, 52_000);
    assert_eq!(work.started_s, 1_000_050);
    // The clock was set: that is another time of day.
    work.started(1_003_700, 53_000);
    assert_eq!(work.started_s, 1_003_647);
    work.started(0, 54_000);
    assert_eq!(work.started_s, 0);
}

#[test]
fn a_page_of_the_system_is_drawn_again_for_what_it_shows_alone() {
    use ShellSystemPageV1::{Numbers, Overview, Programs};
    let changed = |page, change: fn(&mut ShellSnapshotV1)| {
        let (l, snap) = system_page(1920, 1080, page);
        let mut after = snap;
        change(&mut after);
        let changed = shell::shell_region_changes(&l, &snap, &after)[REGION_VIEW];
        // What is not drawn again looks the same.
        if !changed {
            let main = |snap| rect_pixels(&render(&l, snap), &l, l.main);
            assert!(main(&snap) == main(&after), "{page:?}");
        }
        changed
    };
    let second: fn(&mut ShellSnapshotV1) = |s| s.uptime_ms += 1_000;
    let work: fn(&mut ShellSnapshotV1) = |s| s.work.push(500);
    let caps: fn(&mut ShellSnapshotV1) = |s| s.caps_total += 1;
    let list: fn(&mut ShellSnapshotV1) = |s| s.process_count += 1;
    assert_eq!(
        [Overview, Programs, Numbers]
            .map(|page| [second, work, caps, list].map(|change| changed(page, change))),
        [
            [false, true, false, false],
            [false, false, false, true],
            [false, false, true, true],
        ]
    );
}

#[test]
fn what_opens_the_system_is_found_by_what_it_is_looked_for() {
    let cfg = ShellConfigV1::DEFAULT;
    for desk in [false, true] {
        for (query, view) in [
            ("プロセス", ShellViewV1::Processes),
            ("動いているもの", ShellViewV1::Processes),
            ("processes", ShellViewV1::Processes),
            ("メモリ", ShellViewV1::System),
            ("ようす", ShellViewV1::System),
            ("system", ShellViewV1::System),
        ] {
            let ui = ShellUiV1 {
                desk,
                view: if desk {
                    ShellViewV1::Home
                } else {
                    ShellViewV1::Terminal
                },
                ..ShellUiV1::REST
            };
            let mut state = shell::shell_palette_toggled(cfg, ui).ui;
            for ch in query.chars() {
                state = shell::shell_palette_key(cfg, state, Key::Char(ch)).ui;
            }
            let found = shell::shell_palette_entries(&cfg, &state)
                .into_iter()
                .any(|(action, _)| action == ShellActionV1::View(view));
            assert!(found, "{query} on a desk: {desk}");
        }
    }
}

/// The sign a package brings, as a mark of one color.
fn own_sign(package: &str) -> Option<shell::ShellStampV1> {
    let path = format!(
        "{}/../../apps/shelf/{package}/share/icon.sign",
        env!("CARGO_MANIFEST_DIR")
    );
    shell::ShellStampV1::of(&std::fs::read_to_string(path).unwrap())
}

/// A list as a used machine has it.
pub(super) fn working_list() -> Vec<ShellProcessSeenV1> {
    use ShellProcessKindV1::{Linux, Program, Service};
    [
        (1, "OrchestratorOS", Service, 2),
        (2, "DisplayOS (desktop)", Service, 118),
        (3, "StorageOS", Service, 4),
        (4, "NetworkOS", Service, 0),
        (5, "DiagnosticsOS", Service, 1),
        (9, "LinuxCompat", Service, 12),
        (31, "カレンダー", Program, 0),
        (34, "タイマー", Program, 46),
        (36, "", Program, 3),
        (41, "Assemblium", Linux, 412),
    ]
    .into_iter()
    .map(|(pid, title, kind, cpu)| ShellProcessSeenV1 {
        name: shell::ShellNameV1::titled(title).unwrap_or(shell::ShellNameV1::EMPTY),
        stamp: match title {
            "カレンダー" => own_sign("calendar"),
            "タイマー" => own_sign("timer"),
            "Assemblium" => own_sign("assemblium"),
            _ => None,
        },
        cpu_permille: Some(cpu),
        ..seen(pid, pid, cpu == 0, kind)
    })
    .collect()
}

/// A minute of a machine that had something to do.
pub(super) fn a_minute() -> ShellWorkV1 {
    let busy: Vec<u32> = (0..SHELL_HISTORY_LEN as u32 + 5)
        .map(|at| match at % 17 {
            0..=2 => 900 + at * 11 % 700,
            3..=6 => 260 + at * 37 % 240,
            _ => 30 + at * 13 % 90,
        })
        .collect();
    let mut work = worked(&busy);
    work.started(1_790_415_687, 754_000);
    work
}

#[test]
fn a_page_of_the_system_stays_within_what_the_gpu_takes_at_once() {
    let _alone = PUBLISHING.lock().unwrap();
    let number = shell::set_shell_processes(ShellProcessListV1::of(&working_list(), 0));
    let mut most = 0;
    for (w, h) in [(1920, 1080), (2560, 1440)] {
        for page in ShellSystemPageV1::ALL {
            let (l, mut snap) = system_page(w, h, page);
            snap.work = a_minute();
            snap.process_list = number;
            let list = shell::shell_draw_list(&l, &snap, None);
            let list = list.expect("the frame is recorded");
            let count = list.brushes.len();
            let on_sheet = |[x, y, ..]: [f32; 4]| l.main.contains(x as i32, y as i32);
            let own = list.brushes.iter().filter(|b| on_sheet(b.bounds)).count();
            println!("{page:?} at {w}x{h}: {count}, {own} on the sheet");
            most = most.max(count);
        }
    }
    // The search, the menus and the notices come on top of it.
    assert!(most < 30_000, "{most}");
}

/// Writes PPM previews of the system's sheet for design review:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn system_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let _alone = PUBLISHING.lock().unwrap();
    let write = |name: &str, l: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in render(l, snap) {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    let number = shell::set_shell_processes(ShellProcessListV1::of(&working_list(), 0));
    let shown = |w, h, preset: ShellThemePresetV1, page, desk: bool| {
        let (l, mut snap) = system_page(w, h, page);
        snap.work = a_minute();
        snap.process_list = number;
        snap.refresh_us = 16_667;
        let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
        cfg.utc_offset_min = 540;
        let l = if desk {
            super::shell_home_tests::desk(w, h, &cfg, l.view, snap.wall_clock_s)
        } else {
            snap.ui.desk = false;
            layout_with(w, h, &cfg, true).unwrap().with_view(l.view)
        };
        (l, snap)
    };
    use ShellThemePresetV1::{Contrast, Graphite, Midnight, Paper};
    for page in ShellSystemPageV1::ALL {
        for (look, preset) in [
            ("night", Midnight),
            ("paper", Paper),
            ("graphite", Graphite),
            ("contrast", Contrast),
        ] {
            let (l, mut snap) = shown(1920, 1080, preset, page, true);
            write(&format!("sys_{look}_{page:?}"), &l, &snap);
            if preset == Midnight && page == ShellSystemPageV1::Overview {
                snap.ui.hover = ShellHitV1::SystemSecond(48);
                write("sys_look_back", &l, &snap);
                // On its way in, and before anything was measured.
                snap.ui.hover = ShellHitV1::None;
                snap.anim_ms = 10_000;
                let before = ShellUiV1 {
                    view: ShellViewV1::Home,
                    ..snap.ui
                };
                shell::shell_system_came(&before, &mut snap.ui, 9_700);
                write("sys_coming", &l, &snap);
                snap.anim_ms = 0;
                snap.ui.system = Default::default();
                snap.work = ShellWorkV1::UNKNOWN;
                snap.net = ShellNetV1::Stopped;
                snap.process_list = 0;
                write("sys_unmeasured", &l, &snap);
            }
        }
        for (name, w, h) in [("bench", 1280, 720), ("bench_large", 1920, 1080)] {
            let (l, snap) = shown(w, h, Midnight, page, false);
            write(&format!("sys_{name}_{page:?}"), &l, &snap);
        }
        let (l, snap) = shown(1280, 720, Midnight, page, true);
        write(&format!("sys_small_{page:?}"), &l, &snap);
    }
}

// ---- the Start panel ------------------------------------------------------------

#[test]
fn what_the_bars_say_of_the_system_leads_to_the_system_view() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    let state = shell::shell_region_rect(&l, REGION_STATE);
    let system = ShellHitV1::View(ShellViewV1::System);
    let (x, y) = (state.x + state.w - 20, state.y + state.h / 2);
    assert_eq!(shell::shell_hit(&l, &snap, x, y), system);
    assert_eq!(
        shell::shell_hit(&l, &snap, 40, l.status.y + l.status.h / 2),
        system
    );
    // The end of the bar is the uptime's, and nothing starts there.
    let end = shell::shell_hit(&l, &snap, l.w - 20, l.status.y + l.status.h / 2);
    assert_eq!(end, ShellHitV1::None);
    // On a compact display the bar's end is the host's, and the parts stop
    // before it.
    let compact = compact_layout();
    let slot = shell::shell_status_host_slot(&compact);
    let hit = shell::shell_hit(&compact, &snap, slot.x + 4, slot.y + slot.h / 2);
    assert_eq!(hit, ShellHitV1::None);
}

#[test]
fn the_prompt_is_part_of_the_composition_and_reads_back_from_its_text() {
    use super::shell::{ShellPromptTextV1, ShellPromptV1};
    let default = ShellConfigV1::DEFAULT;
    let mut text = String::new();
    shell::write_shell_config(&default, &mut text).unwrap();
    assert!(
        !text.contains("prompt."),
        "the default prompt writes no line: an older build refuses the keys"
    );
    let chosen = ShellPromptV1 {
        name: ShellPromptTextV1::new("かぎろひ@dawn:~").unwrap(),
        arrow: ShellPromptTextV1::new("$").unwrap(),
        status: false,
        time: true,
    };
    let cfg = default.with_prompt(chosen).unwrap();
    let mut text = String::new();
    shell::write_shell_config(&cfg, &mut text).unwrap();
    assert!(text.contains("prompt.name = かぎろひ@dawn:~\n"), "{text}");
    assert!(text.contains("prompt.status = off\n") && !text.contains("prompt.time"));
    assert_eq!(shell::parse_shell_config(&text), Ok(cfg));
    // Either the name or the arrow can be left out, not both.
    let unnamed = ShellPromptV1 {
        name: ShellPromptTextV1::EMPTY,
        ..ShellPromptV1::DEFAULT
    };
    let cfg = default.with_prompt(unnamed).unwrap();
    let mut text = String::new();
    shell::write_shell_config(&cfg, &mut text).unwrap();
    assert_eq!(shell::parse_shell_config(&text), Ok(cfg));
    let empty = ShellPromptV1 {
        arrow: ShellPromptTextV1::EMPTY,
        ..unnamed
    };
    assert!(default.with_prompt(empty).is_none());
    let refused = |text: &str| {
        shell::parse_shell_config(text)
            .map(|_| ())
            .unwrap_err()
            .reason
    };
    assert_eq!(
        refused("prompt.name =\nprompt.arrow =\n"),
        "a prompt keeps its name or its arrow"
    );
    assert!(refused(&format!("prompt.name = {}\n", "x".repeat(33))).contains("32 bytes"));
    assert!(refused("prompt.time = maybe\n").contains("on or off"));
    // A name holds no `#` (it starts a comment in the text), no control
    // characters and no blanks at its ends.
    for bad in ["a#b", "a\tb", " a", "a "] {
        assert!(ShellPromptTextV1::<32>::new(bad).is_none(), "{bad:?}");
    }
}

/// What the rows of the Start panel open, top to bottom.
fn start_rows(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<ShellOpenV1> {
    let card = l.panel_rect(ShellPanelKindV1::Start).unwrap();
    let mut out: Vec<ShellOpenV1> = Vec::new();
    for y in card.y..card.bottom() {
        if let ShellHitV1::Open(open) = shell::shell_hit(l, snap, card.x + card.w / 2, y)
            && out.last() != Some(&open)
        {
            out.push(open);
        }
    }
    out
}

#[test]
fn the_start_panel_lists_notes_programs_and_where_to_look() {
    use ShellOpenV1::*;
    let app = |id: &str| {
        shell::parse_shell_app(id, &format!("{id} | spawn {id}")).expect("a launch entry")
    };
    let cfg = ShellConfigV1::DEFAULT;
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let mut snap = sample_snapshot();
    snap.ui = ShellUiV1::REST;
    // Nothing to offer yet: what is always there.
    assert_eq!(start_rows(&l, &snap), [Terminal, Palette, Messages, System]);
    // Programs, and launch entries before them, by their place.
    snap.start.programs[0] = name("GTK demo");
    snap.start.programs[1] = name("Print editor");
    assert_eq!(
        start_rows(&l, &snap),
        [Terminal, Palette, Program(0), Program(1), Messages, System]
    );
    let with_apps = cfg
        .with_app(app("files"))
        .and_then(|cfg| cfg.with_app(app("calc")))
        .unwrap();
    let l2 = layout_with(1280, 720, &with_apps, true).unwrap();
    assert_eq!(
        start_rows(&l2, &snap),
        [
            Terminal,
            Palette,
            App(0),
            App(1),
            Program(0),
            Program(1),
            Messages,
            System
        ]
    );
    // Notes come first; the rows that are always there keep their places
    // whatever else there is.
    for (at, note) in snap.start.notes.iter_mut().enumerate() {
        *note = shell::ShellNoteV1::new([30, 10, 20][at], ["shopping", "ideas", "diary"][at]);
    }
    snap.start.memo = true;
    snap.start.again = shell::ShellNameV1::titled("ファイル、メモ").unwrap();
    assert_eq!(start_rows(&l2, &snap)[..2], [Again, Note(30)]);
    assert_eq!(start_rows(&l2, &snap).len(), 9);
    snap.start.again = shell::ShellNameV1::EMPTY;
    assert_eq!(
        start_rows(&l2, &snap),
        [
            Note(30),
            Note(10),
            Note(20),
            Memo,
            Terminal,
            Palette,
            App(0),
            Messages,
            System
        ]
    );
    // A note may be called as the window is, and the window is listed too:
    // the row of the note says that it is one.
    let mut same_name = snap;
    same_name.start.notes = [shell::ShellNoteV1::EMPTY; 3];
    same_name.start.notes[0] = shell::ShellNoteV1::new(30, "Memo");
    assert_eq!(start_rows(&l2, &same_name)[..2], [Note(30), Memo]);
    let card = l2.panel_rect(ShellPanelKindV1::Start).unwrap();
    let drawn = render(&l2, &same_name);
    let row = |open: ShellOpenV1| {
        let mut ys = (card.y..card.bottom()).filter(|y| {
            shell::shell_hit(&l2, &same_name, card.x + card.w / 2, *y) == ShellHitV1::Open(open)
        });
        let (y, more) = (ys.next().unwrap(), ys.count() as i32);
        let r = ShellRect {
            y,
            h: more + 1,
            ..card
        };
        rect_pixels(&drawn, &l2, r)
    };
    assert_eq!(row(Note(30)).len(), row(Memo).len());
    assert_ne!(row(Note(30)), row(Memo));
    // Each opens what it says, and changes nothing about the composition.
    let press = |open: ShellOpenV1| {
        let hit = ShellHitV1::Open(open);
        shell::shell_release(
            with_apps,
            ShellUiV1 {
                pressed: hit,
                ..ShellUiV1::REST
            },
            hit,
        )
    };
    for open in start_rows(&l2, &snap) {
        let out = press(open);
        assert_eq!(out.cfg, with_apps, "{open:?}");
        assert_eq!(out.ui.pressed, ShellHitV1::None);
        match open {
            Note(id) => assert_eq!(out.memo, Some(shell::ShellMemoV1::Note(id))),
            Memo => assert_eq!(out.memo, Some(shell::ShellMemoV1::Last)),
            Again => unreachable!(),
            Program(at) => assert_eq!(out.io, Some(ShellIoV1::Program(at))),
            Terminal => assert!(out.open),
            Palette => assert_eq!(
                out.ui.palette.map(|open| open.sheet()),
                Some(ShellSheetV1::Commands)
            ),
            Messages => assert_eq!(
                out.ui.palette.map(|open| open.sheet()),
                Some(ShellSheetV1::Messages)
            ),
            App(slot) => assert_eq!(
                out.run.map(|run| run.as_str().to_string()),
                Some(format!("spawn {}", ["files", "calc"][usize::from(slot)]))
            ),
            System => assert_eq!(out.ui.view, ShellViewV1::System),
        }
    }
    assert_eq!(press(Program(1)).io, Some(ShellIoV1::Program(1)));
    assert_eq!(press(Again).io, Some(ShellIoV1::Again));
    // Released somewhere else it does nothing.
    let hit = ShellHitV1::Open(Terminal);
    let held = ShellUiV1 {
        pressed: hit,
        ..ShellUiV1::REST
    };
    assert!(!shell::shell_release(with_apps, held, ShellHitV1::Open(Palette)).open);
    // The pointer on a row redraws the panel and nothing else, and while the
    // panels are edited the rows are part of the card.
    let mut over = snap;
    over.ui.hover = hit;
    let changed = shell::shell_region_changes(&l2, &snap, &over);
    let flagged: Vec<usize> = (0..SHELL_REGION_COUNT).filter(|i| changed[*i]).collect();
    assert_eq!(flagged, [panel_region(ShellPanelKindV1::Start)]);
    let (a, b) = (render(&l2, &snap), render(&l2, &over));
    let card = l2.panel_rect(ShellPanelKindV1::Start).unwrap();
    assert_ne!(rect_pixels(&a, &l2, card), rect_pixels(&b, &l2, card));
    let mut editing = snap;
    editing.ui.edit = true;
    assert_eq!(start_rows(&l2, &editing), []);
}
