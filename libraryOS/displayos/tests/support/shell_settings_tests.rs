//! Host tests of the settings view: a change is in effect at once and stays,
//! everything of it can be seen, pressed and reached with the keyboard, and
//! the keys and presses do what the view says they do. Included by
//! `shell_workbench_tests.rs`, whose helpers they use. They run the
//! production functions on plain values; they are not a guest scanout or
//! input witness.

use super::shell::{
    ShellIoV1, ShellSettingKindV1, ShellSettingV1, ShellSettingsButtonV1, ShellSettingsKeyV1 as K,
    ShellSettingsSectionV1, ShellSettingsValuesV1, ShellThemePresetV1, ShellViewV1,
    shell_settings_key, shell_settings_opened,
};
use super::shell_home_tests::{desk, on_desk};
use super::*;

/// The settings view as it opens on the default composition.
fn opened() -> (ShellConfigV1, ShellUiV1) {
    let cfg = ShellConfigV1::DEFAULT;
    let mut ui = ShellUiV1::REST;
    ui.view = ShellViewV1::Settings;
    (cfg, shell_settings_opened(&cfg, ui))
}

/// Keys, one after another; the composition and state after them, and the
/// file work any of them asked for.
fn keys(
    cfg: ShellConfigV1,
    ui: ShellUiV1,
    keys: &[K],
) -> (ShellConfigV1, ShellUiV1, Option<ShellIoV1>) {
    let (mut cfg, mut ui, mut io) = (cfg, ui, None);
    for key in keys {
        let out = shell_settings_key(cfg, ui, *key);
        io = out.io.or(io);
        (cfg, ui) = (out.cfg, out.ui);
    }
    (cfg, ui, io)
}

fn typed(text: &str) -> Vec<K> {
    text.chars().map(K::Char).collect()
}

fn open_of(ui: &ShellUiV1) -> shell::ShellSettingsV1 {
    ui.settings.expect("the settings view is open")
}

fn place_of(section: ShellSettingsSectionV1) -> u8 {
    let mut all = ShellSettingsSectionV1::ALL.iter();
    all.position(|s| *s == section).unwrap() as u8
}

/// Tabs from the first section to `section`.
fn to_section(section: ShellSettingsSectionV1) -> Vec<K> {
    vec![K::Tab; usize::from(place_of(section))]
}

#[test]
fn a_change_is_in_effect_at_once_and_counted_from_when_the_view_opened() {
    let (cfg, ui) = opened();
    let (cfg, ui, io) = keys(cfg, ui, &[K::Right]);
    assert_eq!(
        cfg.theme.preset,
        ShellThemePresetV1::Graphite,
        "in effect at once"
    );
    // The runtime keeps each change as it comes; the view asks for nothing.
    assert_eq!(io, None);
    // Graphite comes with a typeface of its own: two settings changed.
    assert_ne!(cfg.theme.font, ShellConfigV1::DEFAULT.theme.font);
    assert_eq!(open_of(&ui).changed(), 2);
    let (cfg, ui, io) = keys(cfg, ui, &[K::Down, K::Down, K::Right]);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::TextSize);
    assert_eq!(cfg.theme.font_scale, 105);
    assert_eq!((open_of(&ui).changed(), io), (3, None));
    // Ctrl+S saves the whole of it, with what was only tried elsewhere.
    let (cfg, ui, io) = keys(cfg, ui, &[K::Save]);
    assert_eq!(io, Some(ShellIoV1::Save));
    assert_eq!(open_of(&ui).changed(), 0, "counted from what was saved");
    assert_eq!(cfg.theme.preset, ShellThemePresetV1::Graphite);
}

#[test]
fn leaving_asks_nothing_and_what_was_changed_stays() {
    let (cfg, ui) = opened();
    let out = shell_settings_key(cfg, ui, K::Esc);
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    assert_eq!(out.focus, Some(shell::ShellFocusV1::Terminal));
    let (cfg, ui, _) = keys(cfg, ui, &[K::Right, K::Esc]);
    assert_eq!((ui.view, ui.settings), (ShellViewV1::Terminal, None));
    assert_eq!(cfg.theme.preset, ShellThemePresetV1::Graphite);
    // The same by the rail; back again, it opens on what is in effect.
    let (cfg, ui) = opened();
    let changed = shell_settings_key(cfg, ui, K::Right);
    let gone = released(
        changed.cfg,
        changed.ui,
        ShellHitV1::View(ShellViewV1::System),
    );
    assert_eq!(gone.ui.view, ShellViewV1::System);
    assert_eq!(gone.cfg, changed.cfg);
    let again = released(gone.cfg, gone.ui, ShellHitV1::View(ShellViewV1::Settings));
    assert_eq!(open_of(&again.ui).changed(), 0);
    assert_eq!(open_of(&again.ui).section, ShellSettingsSectionV1::Look);
}

#[test]
fn what_was_changed_goes_back_together_or_step_by_step() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &[K::Right, K::Down, K::Down, K::Right]);
    assert_eq!(open_of(&ui).changed(), 3);
    let back = released(
        cfg,
        ui,
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert),
    );
    assert_eq!(back.cfg, ShellConfigV1::DEFAULT);
    assert_eq!(open_of(&back.ui).changed(), 0);
    // The record of changes is the runtime's: the view asks it for a step.
    assert_eq!(keys(cfg, ui, &[K::Undo]).2, Some(ShellIoV1::Undo));
    assert_eq!(keys(cfg, ui, &[K::Redo]).2, Some(ShellIoV1::Redo));
    // While a name is typed they belong to nobody.
    let mut naming = to_section(ShellSettingsSectionV1::Terminal);
    naming.push(K::Enter);
    let (cfg, ui, _) = keys(ShellConfigV1::DEFAULT, opened().1, &naming);
    assert!(open_of(&ui).is_editing());
    assert_eq!(keys(cfg, ui, &[K::Undo]).2, None);
}

#[test]
fn the_prompt_s_name_is_typed_in_effect_and_esc_puts_it_back() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &to_section(ShellSettingsSectionV1::Terminal));
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Terminal);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::PromptName);
    let mut erase = vec![K::Enter];
    erase.extend([K::Backspace; 7]);
    let (cfg, ui, _) = keys(cfg, ui, &erase);
    assert!(open_of(&ui).is_editing());
    assert_eq!(
        cfg.prompt.name.as_str(),
        "",
        "the arrow is left: a name may go"
    );
    let (cfg, ui, _) = keys(cfg, ui, &typed("かぎろひ@dawn"));
    assert_eq!(
        cfg.prompt.name.as_str(),
        "かぎろひ@dawn",
        "in effect while typed"
    );
    let (cfg, ui, _) = keys(cfg, ui, &[K::Enter]);
    assert!(!open_of(&ui).is_editing());
    // Typing again and Esc: the name it had before.
    let mut again = vec![K::Enter];
    again.extend(typed("!!"));
    again.push(K::Esc);
    let (cfg, ui, _) = keys(cfg, ui, &again);
    assert_eq!(cfg.prompt.name.as_str(), "かぎろひ@dawn");
    assert!(!open_of(&ui).is_editing());
    // A `#` would start a comment in the saved text: it is not taken.
    let mut hash = vec![K::Enter];
    hash.extend(typed("#x"));
    let (cfg, _, _) = keys(cfg, ui, &hash);
    assert_eq!(cfg.prompt.name.as_str(), "かぎろひ@dawnx");
}

// ---- finding ---------------------------------------------------------------------

#[test]
fn what_is_typed_finds_a_setting_and_esc_lets_it_go_first() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &typed("矢印"));
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Terminal);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::PromptArrow);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Esc]);
    assert_eq!(open_of(&ui).query(), "");
    assert_eq!(ui.view, ShellViewV1::Settings);
    // By the names of the composition's text too, by other words for it, and
    // by a city.
    for (words, setting) in [
        ("utc", ShellSettingV1::Clock),
        ("東京", ShellSettingV1::Clock),
        ("Berlin", ShellSettingV1::Clock),
        ("タイムゾーン", ShellSettingV1::Clock),
        ("ダーク", ShellSettingV1::Theme),
        ("壁紙", ShellSettingV1::Light),
        ("フォント", ShellSettingV1::Font),
        ("reset", ShellSettingV1::Defaults),
    ] {
        let (_, ui, _) = keys(cfg, ui, &typed(words));
        assert_eq!(open_of(&ui).setting(), setting, "{words}");
    }
    let (_, ui, _) = keys(cfg, ui, &typed("zzz"));
    assert!(open_of(&ui).not_found());
}

#[test]
fn what_was_found_is_gone_through_and_taken_with_the_keyboard_or_a_press() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &typed("ドック"));
    let found = open_of(&ui).found();
    assert!(found.len() >= 3, "{found:?}");
    assert_eq!(open_of(&ui).setting(), found[0].2);
    // Its own name counts for more than another word for it.
    let first = found
        .iter()
        .position(|(.., setting)| *setting == ShellSettingV1::Frame);
    assert!(first.is_none_or(|at| at > 0), "{found:?}");
    let (cfg, ui, _) = keys(cfg, ui, &[K::Down, K::Down]);
    assert_eq!(open_of(&ui).setting(), found[2].2);
    let (after, taken, _) = keys(cfg, ui, &[K::Enter]);
    assert_eq!(open_of(&taken).query(), "", "the page is shown again");
    assert_eq!(open_of(&taken).setting(), found[2].2);
    assert_eq!(after, cfg, "taking it changes nothing yet");
    let out = released(cfg, ui, ShellHitV1::SettingsFound(1));
    assert_eq!(open_of(&out.ui).setting(), found[1].2);
    assert_eq!(open_of(&out.ui).query(), "");
    let clear = ShellHitV1::SettingsButton(ShellSettingsButtonV1::Clear);
    assert_eq!(open_of(&released(cfg, ui, clear).ui).query(), "");
}

#[test]
fn up_and_down_go_on_into_the_next_and_the_previous_section() {
    let (cfg, ui) = opened();
    // The first arrow only shows where the keyboard stands.
    let (cfg, ui, _) = keys(cfg, ui, &[K::Down]);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::Theme);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Down, K::Down, K::Down]);
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Light);
    assert_eq!(open_of(&ui).row, 0);
    let (_, ui, _) = keys(cfg, ui, &[K::Up, K::BackTab]);
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Save);
}

// ---- options ---------------------------------------------------------------------

fn every_setting() -> impl Iterator<Item = (ShellSettingsSectionV1, usize, ShellSettingV1)> {
    ShellSettingsSectionV1::ALL.into_iter().flat_map(|section| {
        let rows = section.rows().iter().enumerate();
        rows.map(move |(row, setting)| (section, row, *setting))
    })
}

#[test]
fn every_option_can_be_taken_directly_and_is_the_one_that_shows() {
    let cfg = ShellConfigV1::DEFAULT;
    for (_, _, setting) in every_setting() {
        let choice = setting.kind() == ShellSettingKindV1::Choice;
        assert_eq!(setting.options() > 1, choice, "{setting:?}");
        for at in 0..setting.options() {
            // An empty arrow is refused without a name before it, and so on.
            let Some(next) = setting.picked(cfg, at) else {
                panic!("{setting:?} refuses {at}");
            };
            let v = ShellSettingsValuesV1::of(&next);
            assert_eq!(setting.option(&v), Some(at), "{setting:?}");
        }
        assert_eq!(setting.picked(cfg, setting.options()), None);
    }
}

#[test]
fn a_number_stops_at_its_ends_and_the_others_go_round() {
    for (_, _, setting) in every_setting() {
        let n = setting.options();
        if n == 0 {
            continue;
        }
        let cfg = setting.picked(ShellConfigV1::DEFAULT, n - 1).unwrap();
        let on = setting.stepped(cfg, 1).unwrap_or(cfg);
        let v = ShellSettingsValuesV1::of(&on);
        let number = matches!(
            setting,
            ShellSettingV1::TextSize | ShellSettingV1::SideWidth | ShellSettingV1::DockSize
        );
        let to = if number { n - 1 } else { 0 };
        assert_eq!(setting.option(&v), Some(to), "{setting:?}");
    }
}

#[test]
fn left_is_off_and_right_is_on() {
    let (cfg, ui) = opened();
    let mut there = to_section(ShellSettingsSectionV1::Light);
    there.extend([K::Down, K::Down]);
    let (cfg, ui, _) = keys(cfg, ui, &there);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::Motion);
    assert!(cfg.motion);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Right]);
    assert!(cfg.motion, "it is on already");
    let (cfg, ui, _) = keys(cfg, ui, &[K::Left, K::Left]);
    assert!(!cfg.motion);
    assert!(keys(cfg, ui, &[K::Enter]).0.motion, "Enter turns it over");
}

fn released(cfg: ShellConfigV1, mut ui: ShellUiV1, hit: ShellHitV1) -> shell::ShellOutcomeV1 {
    ui.pressed = hit;
    ui.hover = hit;
    shell::shell_release(cfg, ui, hit)
}

#[test]
fn presses_choose_sections_options_and_switches_and_save() {
    let (cfg, ui) = opened();
    let terminal = place_of(ShellSettingsSectionV1::Terminal);
    let out = released(cfg, ui, ShellHitV1::SettingsSection(terminal));
    assert_eq!(open_of(&out.ui).section, ShellSettingsSectionV1::Terminal);
    // A press beside the options of a choice only stands on it.
    let beside = released(out.cfg, out.ui, ShellHitV1::SettingsRow(1));
    assert_eq!(beside.cfg, cfg);
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsPick(1, 1));
    assert_eq!(out.cfg.prompt.arrow.as_str(), ">");
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsRow(2));
    assert!(!out.cfg.prompt.status, "a press on a switch turns it");
    assert_eq!(open_of(&out.ui).changed(), 2);
    let out = released(
        out.cfg,
        out.ui,
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert),
    );
    assert_eq!(out.cfg, ShellConfigV1::DEFAULT);
    let save = place_of(ShellSettingsSectionV1::Save);
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsPick(1, 2));
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsSection(save));
    let whole = released(out.cfg, out.ui, ShellHitV1::SettingsPick(2, 0));
    assert_eq!(whole.io, Some(ShellIoV1::Save));
    assert_eq!(open_of(&whole.ui).changed(), 0);
    let first = released(out.cfg, out.ui, ShellHitV1::SettingsPick(1, 0));
    assert_eq!((first.cfg, first.io), (ShellConfigV1::DEFAULT, None));
}

// ---- where everything stands -------------------------------------------------------

/// The settings view in a layout and a snapshot: at the bench, and on a desk.
fn settings_viewing(w: usize, h: usize, at_desk: bool) -> (ShellLayoutV1, ShellSnapshotV1) {
    let cfg = ShellConfigV1::DEFAULT;
    let view = ShellViewV1::Settings;
    let (l, mut snap) = if at_desk {
        let snap = on_desk(view);
        (desk(w, h, &cfg, view, snap.wall_clock_s), snap)
    } else {
        viewing(layout(w, h), view)
    };
    snap.ui = shell_settings_opened(&cfg, snap.ui);
    (l, snap)
}

const PLACES: [(usize, usize, bool); 5] = [
    (1024, 768, false),
    (1280, 720, false),
    (1024, 768, true),
    (1280, 720, true),
    (1920, 1080, true),
];

/// Everything of the view the pointer finds, with a point where it is, from
/// the top of the page to its end.
fn parts_of(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<(ShellHitV1, (i32, i32))> {
    let mut found: Vec<(ShellHitV1, (i32, i32))> = Vec::new();
    let mut snap = *snap;
    loop {
        for y in (l.main.y..l.main.bottom()).step_by(5) {
            for x in (l.main.x..l.main.right()).step_by(4) {
                let hit = shell::shell_hit(l, &snap, x, y);
                if hit.is_button() && !found.iter().any(|(known, _)| *known == hit) {
                    found.push((hit, (x, y)));
                }
            }
        }
        let down = shell::shell_settings_wheel(l, snap.ui, -14);
        if down == snap.ui {
            return found;
        }
        snap.ui = down;
    }
}

#[test]
fn every_section_row_and_option_can_be_pressed_where_it_is_drawn() {
    for (w, h, at_desk) in PLACES {
        let (l, mut snap) = settings_viewing(w, h, at_desk);
        let list = parts_of(&l, &snap);
        for (at, section) in ShellSettingsSectionV1::ALL.into_iter().enumerate() {
            let there = format!("{section:?} at {w}x{h}");
            let own = ShellHitV1::SettingsSection(at as u8);
            assert!(list.iter().any(|(hit, _)| *hit == own), "{there}");
            snap.ui = released(ShellConfigV1::DEFAULT, snap.ui, own).ui;
            snap.ui.pressed = ShellHitV1::None;
            snap.ui.hover = ShellHitV1::None;
            let _ = render(&l, &snap);
            let found = parts_of(&l, &snap);
            let has = |hit: ShellHitV1| found.iter().any(|(known, _)| *known == hit);
            for (row, setting) in section.rows().iter().enumerate() {
                if !open_of(&snap.ui).shows(section, row) {
                    assert!(!has(ShellHitV1::SettingsRow(row as u8)), "{setting:?}");
                    continue;
                }
                let row = row as u8;
                match setting.kind() {
                    ShellSettingKindV1::Choice => {
                        let whole = (0..setting.options())
                            .all(|at| has(ShellHitV1::SettingsPick(row, at as u8)));
                        assert!(whole, "{setting:?} in {there}: {found:?}");
                    }
                    ShellSettingKindV1::Action => {
                        assert!(
                            has(ShellHitV1::SettingsPick(row, 0)),
                            "{setting:?} in {there}"
                        );
                    }
                    _ => assert!(has(ShellHitV1::SettingsRow(row)), "{setting:?} in {there}"),
                }
            }
        }
    }
}

/// Of the entries a person defines the page has those there are and one free
/// place, and the keyboard goes from the last of them to the next section.
#[test]
fn an_entry_that_is_not_there_takes_one_place_and_no_more() {
    let apps = ShellSettingsSectionV1::Apps;
    let shown = |cfg: ShellConfigV1| {
        let mut ui = ShellUiV1::REST;
        ui.view = ShellViewV1::Settings;
        let ui = shell::shell_settings_opened(&cfg, ui);
        let (_, ui, _) = keys(cfg, ui, &to_section(apps));
        let open = open_of(&ui);
        assert_eq!((open.section, open.row), (apps, 0));
        let rows: Vec<usize> = (0..apps.rows().len())
            .filter(|row| open.shows(apps, *row))
            .collect();
        // One step down from the last place there is.
        let (_, ui, _) = keys(cfg, ui, &vec![K::Down; rows.len()]);
        assert_ne!(open_of(&ui).section, apps);
        // And back up onto it, not onto a place that is not there.
        let (_, ui, _) = keys(cfg, ui, &[K::Up]);
        assert_eq!(usize::from(open_of(&ui).row), *rows.last().unwrap());
        rows
    };
    let none = ShellConfigV1::DEFAULT;
    assert_eq!(shown(none), [0]);
    let two = ["memo メモ | note list", "log 記録 | history"]
        .into_iter()
        .fold(none, |cfg, line| {
            let (id, rest) = line.split_once(' ').unwrap();
            cfg.with_app(shell::parse_shell_app(id, rest).unwrap())
                .unwrap()
        });
    assert_eq!(shown(two), [0, 1, 2]);
}

#[test]
fn the_page_follows_the_row_the_keyboard_goes_to() {
    for (w, h, at_desk) in PLACES {
        let (l, mut snap) = settings_viewing(w, h, at_desk);
        let cfg = ShellConfigV1::DEFAULT;
        let start = open_of(&snap.ui);
        let shown = ShellSettingsSectionV1::ALL
            .into_iter()
            .flat_map(|section| (0..section.rows().len()).map(move |row| (section, row)))
            .filter(|(section, row)| start.shows(*section, *row))
            .count();
        // The first arrow only shows where the keyboard stands.
        for _ in 0..shown + 1 {
            let out = shell_settings_key(cfg, snap.ui, K::Down);
            snap.ui = shell::shell_settings_in_view(&l, out.ui);
            let open = open_of(&snap.ui);
            // The row it stands on answers to the pointer where the page is
            // now, or its options do.
            let seen = (l.main.y..l.main.bottom()).step_by(9).any(|y| {
                (l.main.x..l.main.right()).step_by(17).any(|x| {
                    matches!(
                        shell::shell_hit(&l, &snap, x, y),
                        ShellHitV1::SettingsRow(row) | ShellHitV1::SettingsPick(row, _)
                            if row == open.row
                    )
                })
            });
            assert!(seen, "{:?} at {w}x{h}", open.setting());
        }
        assert_eq!(open_of(&snap.ui).setting(), ShellSettingV1::Theme);
    }
}

#[test]
fn a_held_number_is_what_the_pointer_stands_at() {
    let (l, mut snap) = settings_viewing(1920, 1080, true);
    let cfg = ShellConfigV1::DEFAULT;
    let row = 2;
    let found = parts_of(&l, &snap);
    let stop = |at: u8| {
        let hit = ShellHitV1::SettingsPick(row, at);
        found.iter().find(|(known, _)| *known == hit).unwrap().1
    };
    assert_eq!(
        open_of(&snap.ui).section.rows()[2],
        ShellSettingV1::TextSize
    );
    snap.ui.pressed = ShellHitV1::SettingsPick(row, 3);
    let drawn = shell::shell_settings_dragged(&l, cfg, snap.ui, stop(6).0).expect("it moves");
    assert_eq!(drawn.cfg.theme.font_scale, 115);
    // Standing still, or with nothing held, nothing changes.
    let again = shell::shell_settings_dragged(&l, drawn.cfg, drawn.ui, stop(6).0);
    assert_eq!(again, None);
    // Far to either side it stops at the ends.
    let left = shell::shell_settings_dragged(&l, cfg, snap.ui, 0).unwrap();
    assert_eq!(left.cfg.theme.font_scale, 85);
    let right = shell::shell_settings_dragged(&l, cfg, snap.ui, 1919).unwrap();
    assert_eq!(right.cfg.theme.font_scale, 120);
    snap.ui.pressed = ShellHitV1::None;
    assert_eq!(shell::shell_settings_dragged(&l, cfg, snap.ui, 0), None);
    // The side column's width is taken when it is let go, at any stop.
    let place = ShellHitV1::SettingsSection(place_of(ShellSettingsSectionV1::Place));
    let mut ui = released(cfg, snap.ui, place).ui;
    ui.pressed = ShellHitV1::SettingsPick(1, 2);
    assert_eq!(shell::shell_settings_dragged(&l, cfg, ui, 0), None);
    let out = shell::shell_release(cfg, ui, ShellHitV1::SettingsPick(1, 0));
    assert_eq!(out.cfg.theme.side_percent, 18);
}

#[test]
fn a_press_on_the_map_chooses_the_time_there() {
    let (l, mut snap) = settings_viewing(1920, 1080, true);
    let clock = ShellHitV1::SettingsSection(place_of(ShellSettingsSectionV1::Clock));
    snap.ui = released(ShellConfigV1::DEFAULT, snap.ui, clock).ui;
    let found = parts_of(&l, &snap);
    let mut last = i32::from(i16::MIN);
    for at in 0..ShellSettingV1::Clock.options() {
        let hit = ShellHitV1::SettingsPick(0, at as u8);
        assert!(found.iter().any(|(known, _)| *known == hit), "place {at}");
        let out = released(ShellConfigV1::DEFAULT, snap.ui, hit);
        let minutes = i32::from(out.cfg.utc_offset_min);
        assert!(minutes > last, "from the west to the east");
        last = minutes;
    }
    // Japan is where a person looks for it: to the right of the middle.
    let japan = (0..ShellSettingV1::Clock.options())
        .find(|at| {
            let hit = ShellHitV1::SettingsPick(0, *at as u8);
            released(ShellConfigV1::DEFAULT, snap.ui, hit)
                .cfg
                .utc_offset_min
                == 540
        })
        .unwrap();
    let (_, (x, _)) = *found
        .iter()
        .find(|(hit, _)| *hit == ShellHitV1::SettingsPick(0, japan as u8))
        .unwrap();
    assert!(x > l.main.x + l.main.w / 2);
}

/// What is chosen goes over to its place, once, and stands still after it.
#[test]
fn the_pieces_move_once_and_then_nothing_does() {
    let (_, mut snap) = settings_viewing(1920, 1080, true);
    let mut ui = shell_settings_key(ShellConfigV1::DEFAULT, snap.ui, K::Right).ui;
    shell::shell_settings_chosen(&snap.ui, &mut ui, 5_000);
    snap.ui = ui;
    let moves = |at: u64| {
        let mut snap = snap;
        snap.anim_ms = at;
        shell::shell_settings_moving(&snap)
    };
    assert!(moves(5_001) && moves(5_200));
    assert!(!moves(5_600), "at rest");
    assert!(!moves(0), "with motion off nothing moves");
    // The same values once more: nothing sets out.
    let mut same = snap.ui;
    shell::shell_settings_chosen(&snap.ui, &mut same, 9_000);
    assert_eq!(same, snap.ui);
}

/// The largest frame the GPU takes has room for every page.
#[test]
fn every_page_fits_in_one_frame() {
    for (w, h, at_desk) in [(1920, 1080, true), (2560, 1440, true), (1920, 1080, false)] {
        let (l, mut snap) = settings_viewing(w, h, at_desk);
        let mut most = (0, ShellSettingsSectionV1::Look);
        for (at, section) in ShellSettingsSectionV1::ALL.into_iter().enumerate() {
            let own = ShellHitV1::SettingsSection(at as u8);
            snap.ui = released(ShellConfigV1::DEFAULT, snap.ui, own).ui;
            let list = shell::shell_draw_list(&l, &snap, None);
            let count = list.expect("the frame is recorded").brushes.len();
            assert!(count < 40_000, "{section:?} at {w}x{h}: {count}");
            if count > most.0 {
                most = (count, section);
            }
        }
        println!("{w}x{h}: {} brushes for {:?}", most.0, most.1);
    }
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn settings_preview_dump() {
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
    let view = ShellViewV1::Settings;
    let shown = |w, h, cfg: &ShellConfigV1, at_desk: bool, section: ShellSettingsSectionV1| {
        let mut snap = if at_desk {
            on_desk(view)
        } else {
            viewing(layout(w, h), view).1
        };
        let l = if at_desk {
            desk(w, h, cfg, view, snap.wall_clock_s)
        } else {
            layout_with(w, h, cfg, true).unwrap().with_view(view)
        };
        snap.ui = shell_settings_opened(cfg, snap.ui);
        snap.ui.settings = snap.ui.settings.map(|open| open.turned_to(section));
        (l, snap)
    };
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = 540;
    for section in ShellSettingsSectionV1::ALL {
        for (size, w, h) in [("", 1920, 1080), ("small_", 1280, 720)] {
            let (l, snap) = shown(w, h, &cfg, true, section);
            write(&format!("set_{size}{section:?}"), &l, &snap);
        }
    }
    use ShellSettingsSectionV1 as At;
    for preset in ShellThemePresetV1::ALL {
        let cfg = cfg.with_theme_kept(preset);
        for section in [At::Look, At::Light, At::Home, At::Clock, At::Terminal] {
            let (l, snap) = shown(1440, 900, &cfg, true, section);
            write(&format!("set_{}_{section:?}", preset.name()), &l, &snap);
        }
    }
    for section in [
        At::Look,
        At::Light,
        At::Home,
        At::Clock,
        At::Keyboard,
        At::Place,
    ] {
        let (l, snap) = shown(1024, 768, &cfg, false, section);
        write(&format!("set_bench_{section:?}"), &l, &snap);
    }
    // The picture of the home, with the dock where it can stand.
    for place in shell::ShellDockPlaceV1::ALL {
        let mut cfg = cfg;
        cfg.dock.place = place;
        let (l, snap) = shown(1440, 900, &cfg, true, At::Home);
        write(&format!("set_dock_{place:?}"), &l, &snap);
    }
    // By day the sky is bright whatever the light: the tiles must still differ.
    for (hour, at) in [(7, At::Light), (12, At::Light), (12, At::Home)] {
        let (_, snap) = shown(1920, 1080, &cfg, true, at);
        let day = snap.wall_clock_s / 86_400 * 86_400;
        let l = desk(
            1920,
            1080,
            &cfg,
            view,
            day + 86_400 + hour * 3600 - 540 * 60,
        );
        write(&format!("set_at_{hour:02}_{at:?}"), &l, &snap);
    }
    // Something changed, the keyboard on a row, and what is typed to find one.
    let (l, mut snap) = shown(1920, 1080, &cfg, true, At::Home);
    let (after, ui, _) = keys(
        cfg,
        snap.ui,
        &[K::Down, K::Down, K::Right, K::Down, K::Right],
    );
    snap.ui = shell::shell_settings_in_view(&l, ui);
    let l = desk(1920, 1080, &after, view, snap.wall_clock_s);
    write("set_changed", &l, &snap);
    let (l, mut snap) = shown(1920, 1080, &cfg, true, At::Look);
    snap.ui = keys(cfg, snap.ui, &typed("ドック")).1;
    write("set_found", &l, &snap);
    let (l, mut snap) = shown(1920, 1080, &cfg, true, At::Look);
    snap.ui = keys(cfg, snap.ui, &typed("ぶどう")).1;
    write("set_not_found", &l, &snap);
    let mut steps = to_section(At::Apps);
    steps.push(K::Enter);
    steps.extend(typed("no-bar Notes note list"));
    steps.push(K::Enter);
    let (l, mut snap) = shown(1920, 1080, &cfg, true, At::Look);
    snap.ui = keys(cfg, snap.ui, &steps).1;
    write("set_refused", &l, &snap);
}

// ---- what is kept ------------------------------------------------------------------

#[test]
fn a_change_by_hand_is_kept_and_what_was_only_tried_is_not() {
    let kept = shell::shell_config_kept;
    let saved = ShellConfigV1::DEFAULT.with_theme_kept(ShellThemePresetV1::Paper);
    // Tried at the terminal, and not saved.
    let before = saved.with_motion(false);
    let after = ShellSettingV1::Clock.picked(before, 26).unwrap();
    let next = kept(saved, &before, &after).expect("one change");
    assert_eq!(next.utc_offset_min, after.utc_offset_min);
    assert!(next.motion, "that was not saved, and is not now");
    assert_eq!(next.theme, saved.theme);
    assert_eq!(kept(saved, &before, &before), None, "nothing changed");
    assert_eq!(kept(next, &before, &after), None, "it is there already");
    // Every option of every setting is kept as it was chosen.
    let cfg = ShellConfigV1::DEFAULT;
    for (_, _, setting) in every_setting() {
        for at in 0..setting.options() {
            let Some(to) = setting.picked(cfg, at).filter(|to| *to != cfg) else {
                continue;
            };
            let next = kept(cfg, &cfg, &to).unwrap_or(cfg);
            assert_eq!(next, to, "{setting:?} {at}");
        }
        if setting.kind() == ShellSettingKindV1::Toggle {
            let to = setting.stepped(cfg, 1).unwrap();
            assert_eq!(kept(cfg, &cfg, &to), Some(to), "{setting:?}");
        }
    }
}

/// A number drawn along its track is one change to take back.
#[test]
fn a_number_moved_in_one_go_is_taken_back_in_one() {
    use shell::{ShellChangeSourceV1 as Source, ShellChangesV1};
    let mut changes = ShellChangesV1::EMPTY;
    let sized = |at: usize| {
        ShellSettingV1::DockSize
            .picked(ShellConfigV1::DEFAULT, at)
            .unwrap()
    };
    let first = ShellConfigV1::DEFAULT;
    let mut now = first;
    for (at_ms, stop) in [(1_000, 11), (1_100, 12), (1_900, 15)] {
        let next = sized(stop);
        changes.record(&now, &next, Source::Settings, at_ms);
        now = next;
    }
    // Another setting is another change, and so is the same one later.
    let dark = now.with_motion(false);
    changes.record(&now, &dark, Source::Settings, 2_000);
    assert_eq!(changes.step(&dark, true, 2_100), Ok(now));
    assert_eq!(changes.step(&now, true, 2_200), Ok(first));
    let next = sized(3);
    changes.record(&first, &next, Source::Settings, 9_000);
    let later = sized(4);
    changes.record(&next, &later, Source::Settings, 12_000);
    assert_eq!(changes.step(&later, true, 12_100), Ok(next));
}

// ---- the settings file ----------------------------------------------------------

fn json_of(cfg: &ShellConfigV1) -> String {
    let mut out = String::new();
    shell::write_shell_settings_json(cfg, &mut out).unwrap();
    out
}

#[test]
fn every_setting_is_saved_as_json_and_read_back_the_same() {
    let text = "theme = paper\ntheme.font = inter\ntheme.font_scale = 110\n\
                light = custom\nlight.low = 336699\nmotion = off\nrail = off\n\
                keyboard = jis\nutc_offset = +09:00\ntools = light, palette\n\
                prompt.name = かぎろひ \"dawn\"\\x\nprompt.arrow = $\nprompt.time = off\n\
                custom.memory = Memory | Faults: page_faults | Caps: caps\n\
                app.notes = Notes | note list\n";
    // As the text form writes it: the panels in the order it lists them.
    let read = shell::parse_shell_config(text).expect("a composition");
    let mut normal = String::new();
    shell::write_shell_config(&read, &mut normal).unwrap();
    let cfg = shell::parse_shell_config(&normal).expect("read again");
    let json = json_of(&cfg);
    assert!(
        json.contains("\"name\": \"かぎろひ \\\"dawn\\\"\\\\x\""),
        "{json}"
    );
    assert!(
        json.contains("\"font_scale\": 110"),
        "numbers stay numbers: {json}"
    );
    assert!(
        json.contains("\"rail\": false"),
        "switches are booleans: {json}"
    );
    assert!(
        json.contains("\"tools\": [\"light\", \"palette\"]"),
        "{json}"
    );
    assert_eq!(shell::parse_shell_settings(&json), Ok(cfg));
}

#[test]
fn the_text_form_saved_before_json_is_still_read() {
    let old = "side = left\nprompt.arrow = >\n";
    let cfg = shell::parse_shell_settings(old).expect("the old file");
    assert_eq!(cfg.side, shell::ShellSideV1::Left);
    assert_eq!(cfg.prompt.arrow.as_str(), ">");
}

#[test]
fn json_a_person_writes_is_read_and_what_is_wrong_is_refused() {
    let typed = r#"
        { "prompt" : { "time" : false, "name" : "\u304b\u304e" },
          "side":"hidden" ,"format":"kagiroi.dawn.settings.v1" }
    "#;
    let cfg = shell::parse_shell_settings(typed).expect("typed by hand");
    assert_eq!(cfg.prompt.name.as_str(), "かぎ");
    assert!(!cfg.prompt.time);
    assert_eq!(cfg.side, shell::ShellSideV1::Hidden);
    for bad in [
        r#"{"side": "right"} trailing"#,
        r#"{"format": "something.else"}"#,
        r#"{"motion": "maybe"}"#,
        r#"{"unknown": "x"}"#,
        r#"{"prompt": {"name": "a#b"}}"#,
        r#"{"prompt": {"name": "a\nb"}}"#,
        r#"{"side": ["right"]}"#,
        r#"{"theme": {"preset": {"a": {"b": {"c": {}}}}}}"#,
        r#"{"side": "right""#,
        r#"["side"]"#,
    ] {
        assert!(shell::parse_shell_settings(bad).is_err(), "{bad}");
    }
}

// ---- entries typed whole -----------------------------------------------------------

#[test]
fn a_launch_entry_is_typed_whole_and_in_effect_when_enter_takes_it() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &to_section(ShellSettingsSectionV1::Apps));
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::App(0));
    let mut steps = vec![K::Enter];
    steps.extend(typed("notes Notes | note list"));
    let (cfg, ui, _) = keys(cfg, ui, &steps);
    assert_eq!(open_of(&ui).draft(), Some("notes Notes | note list"));
    assert_eq!(
        cfg.apps().count(),
        0,
        "nothing is in effect while it is typed"
    );
    let (cfg, ui, _) = keys(cfg, ui, &[K::Enter]);
    assert_eq!(open_of(&ui).draft(), None);
    let app = cfg.apps().next().expect("the entry");
    assert_eq!(
        (app.id.as_str(), app.title.as_str(), app.command.as_str()),
        ("notes", "Notes", "note list")
    );
    assert_eq!(open_of(&ui).changed(), 1);
    // Typed again, it starts from what it is; emptied, it goes.
    let (cfg, ui, _) = keys(cfg, ui, &[K::Enter]);
    assert_eq!(open_of(&ui).draft(), Some("notes Notes | note list"));
    let mut erase = vec![K::Backspace; "notes Notes | note list".chars().count()];
    erase.push(K::Enter);
    let (cfg, ui, _) = keys(cfg, ui, &erase);
    assert_eq!(cfg.apps().count(), 0);
    assert_eq!(open_of(&ui).changed(), 0);
}

#[test]
fn an_alias_is_typed_whole_kept_in_the_json_and_never_hides_a_built_in() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &to_section(ShellSettingsSectionV1::Aliases));
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::Alias(0));
    let mut steps = vec![K::Enter];
    steps.extend(typed("ll=fs ls"));
    steps.push(K::Enter);
    let (cfg, ui, _) = keys(cfg, ui, &steps);
    assert_eq!(open_of(&ui).refused(), None);
    let alias = cfg.aliases().next().expect("the alias");
    assert_eq!(
        (alias.name.as_str(), alias.command.as_str()),
        ("ll", "fs ls")
    );
    // Kept in the JSON, and read back the same.
    let mut json = String::new();
    shell::write_shell_settings_json(&cfg, &mut json).unwrap();
    assert!(
        json.contains("\"aliases\": {\n    \"ll\": \"fs ls\"\n  }"),
        "{json}"
    );
    assert_eq!(shell::parse_shell_settings_json(&json).unwrap(), cfg);
    // The second slot: a built-in's name is refused, and so is itself.
    let mut steps = vec![K::Down, K::Enter];
    steps.extend(typed("fs ls -l"));
    steps.push(K::Enter);
    let (cfg2, ui2, _) = keys(cfg, ui, &steps);
    assert!(open_of(&ui2).refused().is_some());
    assert_eq!(cfg2.aliases().count(), 1);
    assert_eq!(
        shell::parse_shell_alias("x", "x -a"),
        Err("自分自身を呼ぶ alias は作れません")
    );
    assert_eq!(
        shell::parse_shell_alias("gov", "ps"),
        Err("組み込みのコマンドの名前です。組み込みは隠せません")
    );
    assert!(shell::parse_shell_alias("x", "date && ps").is_err());
    // Two that call each other are refused.
    let b = shell::parse_shell_alias("b", "ll -a").unwrap();
    let cfg3 = cfg.with_alias(b).unwrap();
    let back = shell::parse_shell_alias("ll", "b").unwrap();
    assert!(cfg3.with_alias(back).is_err());
}

#[test]
fn reserving_task_preserves_the_rest_of_a_saved_composition_and_cannot_redirect_task() {
    let saved = "motion = off\nalias.task = echo old\nalias.ll = fs ls\n";
    let cfg = shell::parse_shell_config(saved).unwrap();
    assert!(!cfg.motion);
    assert_eq!(cfg.aliases().count(), 2);
    // So is "files", which came later.
    let files = shell::parse_shell_config("alias.files = pkg run files\n").unwrap();
    assert_eq!(files.aliases().count(), 1);
    let cmd = "files".chars().collect::<Vec<_>>();
    assert_eq!(shell::shell_alias_expanded(&files.aliases, &cmd), None);
    assert!(shell::parse_shell_alias("files", "fs ls").is_err());
    assert!(shell::parse_shell_alias("task", "echo new").is_err());
    assert!(shell::parse_shell_config("alias.task = task\n").is_err());
    assert!(shell::parse_shell_config("alias.task = ps && date\n").is_err());
    assert!(shell::parse_shell_config("alias.run = ps\n").is_err());
    let cmd = "task".chars().collect::<Vec<_>>();
    assert_eq!(shell::shell_alias_expanded(&cfg.aliases, &cmd), None);
    let mut text = String::new();
    shell::write_shell_config(&cfg, &mut text).unwrap();
    assert_eq!(shell::parse_shell_config(&text), Ok(cfg));
    let renamed = cfg
        .without_alias("task")
        .unwrap()
        .with_alias(shell::parse_shell_alias("oldtask", "echo old").unwrap())
        .unwrap();
    let cmd = "oldtask".chars().collect::<Vec<_>>();
    assert_eq!(
        shell::shell_alias_expanded(&renamed.aliases, &cmd),
        Some("echo old".chars().collect())
    );
}

#[test]
fn an_alias_stands_for_the_first_word_and_names_another_once() {
    let cfg = ShellConfigV1::DEFAULT
        .with_alias(shell::parse_shell_alias("ll", "fs ls").unwrap())
        .unwrap()
        .with_alias(shell::parse_shell_alias("l", "ll -a").unwrap())
        .unwrap()
        .with_alias(shell::parse_shell_alias("e", "echo").unwrap())
        .unwrap();
    let expanded = |line: &str| {
        shell::shell_alias_expanded(&cfg.aliases, &line.chars().collect::<Vec<_>>())
            .map(|out| out.into_iter().collect::<String>())
    };
    assert_eq!(expanded("ll"), Some(String::from("fs ls")));
    // One alias through another: no further.
    assert_eq!(expanded("  l x"), Some(String::from("  fs ls -a x")));
    // Only the first word.
    assert_eq!(expanded("echo ll"), None);
    assert_eq!(expanded("e ll"), Some(String::from("echo ll")));
    assert_eq!(expanded("fs ls"), None);
    // Every word of the command table is reserved, and nothing else.
    let source = include_str!("../../src/shell/completion.rs");
    let rows = source
        .split_once("pub(crate) const COMMANDS: &[Command] = &[")
        .unwrap()
        .1
        .split_once("\n];")
        .unwrap()
        .0;
    let mut table: Vec<&str> = Vec::new();
    for row in rows
        .lines()
        .filter(|row| row.trim_start().starts_with("command("))
    {
        // `command(Group, Pipe, "name", …)` and `.or(&["s", …])`.
        table.push(row.split('"').nth(1).unwrap());
        if let Some((_, short)) = row.rsplit_once(".or(&[") {
            let short = short.split(']').next().unwrap();
            table.extend(short.split(',').map(|name| name.trim().trim_matches('"')));
        }
    }
    let mut reserved: Vec<&str> = shell::SHELL_RESERVED_WORDS.to_vec();
    reserved.sort_unstable();
    table.sort_unstable();
    assert_eq!(reserved, table);
}

#[test]
fn an_entry_the_composition_refuses_says_why_and_stays_typed() {
    let (cfg, ui) = opened();
    let mut steps = to_section(ShellSettingsSectionV1::Apps);
    steps.push(K::Enter);
    steps.extend(typed("no-bar Notes note list"));
    steps.push(K::Enter);
    let (cfg, ui, _) = keys(cfg, ui, &steps);
    assert!(open_of(&ui).refused().is_some());
    assert_eq!(open_of(&ui).draft(), Some("no-bar Notes note list"));
    assert_eq!(cfg, ShellConfigV1::DEFAULT);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Esc]);
    assert_eq!(open_of(&ui).draft(), None);
    assert_eq!(
        ui.view,
        ShellViewV1::Settings,
        "Esc lets go of the text first"
    );
    assert_eq!(cfg, ShellConfigV1::DEFAULT);
}

#[test]
fn a_custom_panel_is_typed_whole_shown_and_put_back_with_the_rest() {
    let (cfg, ui) = opened();
    let mut steps = to_section(ShellSettingsSectionV1::Custom);
    steps.push(K::Enter);
    steps.extend(typed("mem Memory | Faults: page_faults | Caps: caps"));
    steps.push(K::Enter);
    let (cfg, ui, _) = keys(cfg, ui, &steps);
    assert_eq!(open_of(&ui).refused(), None);
    let panel = cfg
        .custom
        .iter()
        .find(|p| p.is_defined())
        .expect("the panel");
    assert_eq!(panel.id.as_str(), "mem");
    assert!(
        cfg.panels
            .iter()
            .any(|slot| slot.kind == shell::ShellPanelKindV1::Custom(0) && slot.enabled),
        "a new panel is shown"
    );
    let out = released(
        cfg,
        ui,
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert),
    );
    assert_eq!(out.cfg, ShellConfigV1::DEFAULT, "back with everything else");
}

// ---- the caret of a field ------------------------------------------------------

#[test]
fn a_field_s_text_is_edited_at_its_caret_by_the_line_s_rules() {
    use super::shell::shell_text_edited as edited;
    let at = |text: &str, caret, key| edited(text, caret, key).unwrap();
    assert_eq!(at("ac", 1, K::Char('b')), ("abc".into(), 2));
    assert_eq!(at("abc", 1, K::Backspace), ("bc".into(), 0));
    assert_eq!(at("abc", 0, K::Backspace), ("abc".into(), 0));
    assert_eq!(at("abc", 1, K::Delete), ("ac".into(), 1));
    assert_eq!(at("abc", 3, K::Delete), ("abc".into(), 3));
    assert_eq!(at("abc", 2, K::Home), ("abc".into(), 0));
    assert_eq!(at("abc", 0, K::End), ("abc".into(), 3));
    assert_eq!(at("abc", 0, K::Left), ("abc".into(), 0));
    assert_eq!(at("abc", 3, K::Right), ("abc".into(), 3));
    // Characters, not bytes.
    assert_eq!(at("かな", 1, K::Char('ん')), ("かんな".into(), 2));
    assert!(edited("abc", 1, K::Enter).is_none());
}
