//! Host tests of the settings view: a change is in effect at once and is
//! counted until it is saved, leaving with changes asks whether to save
//! them, and the keys and presses do what the view says they do. Included by
//! `shell_workbench_tests.rs`, whose helpers they use. They run the
//! production functions on plain values; they are not a guest scanout or
//! input witness.

use super::shell::{
    ShellIoV1, ShellSettingV1, ShellSettingsButtonV1, ShellSettingsKeyV1 as K,
    ShellSettingsSectionV1, ShellThemePresetV1, ShellViewV1, shell_settings_key,
    shell_settings_opened,
};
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

#[test]
fn a_change_is_in_effect_at_once_and_counted_until_it_is_saved() {
    let (cfg, ui) = opened();
    let (cfg, ui, io) = keys(cfg, ui, &[K::Right]);
    assert_eq!(
        cfg.theme.preset,
        ShellThemePresetV1::Graphite,
        "in effect at once"
    );
    assert_eq!(io, None, "nothing is written yet");
    // Graphite comes with a typeface of its own: two settings changed.
    assert_ne!(cfg.theme.font, ShellConfigV1::DEFAULT.theme.font);
    assert_eq!(open_of(&ui).changed(), 2);
    let (cfg, ui, io) = keys(cfg, ui, &[K::Down, K::Down, K::Right]);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::TextSize);
    assert_eq!(cfg.theme.font_scale, 105);
    assert_eq!(open_of(&ui).changed(), 3);
    let (cfg, ui, io2) = keys(cfg, ui, &[K::Save]);
    assert_eq!(io.or(io2), Some(ShellIoV1::Save));
    assert_eq!(open_of(&ui).changed(), 0, "counted from what was saved");
    assert_eq!(cfg.theme.preset, ShellThemePresetV1::Graphite);
}

#[test]
fn leaving_with_changes_asks_and_no_puts_everything_back() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &[K::Right, K::Tab, K::Down, K::Down, K::Enter]);
    assert_ne!(cfg, ShellConfigV1::DEFAULT);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Esc]);
    assert_eq!(ui.view, ShellViewV1::Settings, "it asks before it goes");
    assert_eq!(open_of(&ui).leaving(), Some(ShellViewV1::Terminal));
    // Esc stays, and asks again on the next Esc.
    let (cfg, ui, _) = keys(cfg, ui, &[K::Esc]);
    assert_eq!(open_of(&ui).leaving(), None);
    let (cfg, ui, io) = keys(cfg, ui, &[K::Esc, K::Char('n')]);
    assert_eq!(io, None);
    assert_eq!(ui.view, ShellViewV1::Terminal);
    assert_eq!(ui.settings, None);
    assert_eq!(cfg, ShellConfigV1::DEFAULT, "everything is as it was");
}

#[test]
fn leaving_with_changes_and_enter_saves_them() {
    let (cfg, ui) = opened();
    let (cfg, ui, io) = keys(cfg, ui, &[K::Right, K::Esc, K::Enter]);
    assert_eq!(io, Some(ShellIoV1::Save));
    assert_eq!(ui.view, ShellViewV1::Terminal);
    assert_eq!(cfg.theme.preset, ShellThemePresetV1::Graphite);
}

#[test]
fn leaving_without_changes_goes_at_once() {
    let (cfg, ui) = opened();
    let out = shell_settings_key(cfg, ui, K::Esc);
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    assert_eq!(out.focus, Some(shell::ShellFocusV1::Terminal));
}

#[test]
fn the_prompt_s_name_is_typed_in_effect_and_esc_puts_it_back() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &[K::Tab, K::Tab]);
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

#[test]
fn what_is_typed_finds_a_setting_and_esc_lets_it_go_first() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &typed("矢印"));
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Terminal);
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::PromptArrow);
    let (cfg, ui, _) = keys(cfg, ui, &[K::Esc]);
    assert_eq!(open_of(&ui).query(), "");
    assert_eq!(ui.view, ShellViewV1::Settings);
    // The names of the composition's text find them too.
    let (cfg, ui, _) = keys(cfg, ui, &typed("utc"));
    assert_eq!(open_of(&ui).setting(), ShellSettingV1::Clock);
    let (_, ui, _) = keys(cfg, ui, &typed("zzz"));
    assert!(open_of(&ui).not_found());
}

#[test]
fn up_and_down_go_on_into_the_next_and_the_previous_section() {
    let (cfg, ui) = opened();
    let (cfg, ui, _) = keys(cfg, ui, &[K::Down, K::Down, K::Down]);
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Light);
    assert_eq!(open_of(&ui).row, 0);
    let (_, ui, _) = keys(cfg, ui, &[K::Up, K::BackTab]);
    assert_eq!(open_of(&ui).section, ShellSettingsSectionV1::Save);
}

fn released(cfg: ShellConfigV1, mut ui: ShellUiV1, hit: ShellHitV1) -> shell::ShellOutcomeV1 {
    ui.pressed = hit;
    ui.hover = hit;
    shell::shell_release(cfg, ui, hit)
}

#[test]
fn presses_choose_sections_step_values_turn_switches_and_save() {
    let (cfg, ui) = opened();
    let out = released(cfg, ui, ShellHitV1::SettingsSection(2));
    assert_eq!(open_of(&out.ui).section, ShellSettingsSectionV1::Terminal);
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsStep(1, true));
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
    let out = released(out.cfg, out.ui, ShellHitV1::SettingsStep(1, false));
    let out = released(
        out.cfg,
        out.ui,
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Save),
    );
    assert_eq!(out.io, Some(ShellIoV1::Save));
    assert_eq!(open_of(&out.ui).changed(), 0);
}

#[test]
fn the_rail_opens_the_view_afresh_and_leaving_by_it_asks_when_something_changed() {
    let cfg = ShellConfigV1::DEFAULT;
    let out = released(
        cfg,
        ShellUiV1::REST,
        ShellHitV1::View(ShellViewV1::Settings),
    );
    assert_eq!(out.ui.view, ShellViewV1::Settings);
    assert_eq!(open_of(&out.ui).changed(), 0);
    let changed = shell_settings_key(out.cfg, out.ui, K::Right);
    let asked = released(
        changed.cfg,
        changed.ui,
        ShellHitV1::View(ShellViewV1::System),
    );
    assert_eq!(asked.ui.view, ShellViewV1::Settings);
    assert_eq!(open_of(&asked.ui).leaving(), Some(ShellViewV1::System));
    let gone = released(
        asked.cfg,
        asked.ui,
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::ConfirmDiscard),
    );
    assert_eq!(gone.ui.view, ShellViewV1::System);
    assert_eq!(gone.cfg, cfg);
    // Back again: it opens on what is in effect, nothing counted.
    let again = released(gone.cfg, gone.ui, ShellHitV1::View(ShellViewV1::Settings));
    assert_eq!(open_of(&again.ui).changed(), 0);
    assert_eq!(open_of(&again.ui).section, ShellSettingsSectionV1::Look);
}

/// The settings view in a layout and a snapshot, as `viewing` gives the
/// other views.
fn settings_viewing(w: usize, h: usize) -> (ShellLayoutV1, ShellSnapshotV1) {
    let (l, mut snap) = viewing(layout(w, h), ShellViewV1::Settings);
    snap.ui = shell_settings_opened(&ShellConfigV1::DEFAULT, snap.ui);
    (l, snap)
}

#[test]
fn every_section_and_row_can_be_pressed_where_it_is_drawn() {
    for (w, h) in [(1024, 768)] {
        let (l, mut snap) = settings_viewing(w, h);
        let _ = render(&l, &snap);
        for (at, section) in ShellSettingsSectionV1::ALL.into_iter().enumerate() {
            // Find the section's entry by pressing down the left list.
            let found = (l.main.y..l.main.bottom()).find_map(|y| {
                (shell::shell_hit(&l, &snap, l.main.x + 60, y)
                    == ShellHitV1::SettingsSection(at as u8))
                .then_some(y)
            });
            assert!(found.is_some(), "{section:?} at {w}x{h}");
            let out = released(
                ShellConfigV1::DEFAULT,
                snap.ui,
                ShellHitV1::SettingsSection(at as u8),
            );
            snap.ui = out.ui;
            let _ = render(&l, &snap);
            for row in 0..section.rows().len() {
                let hit = (l.main.y..l.main.bottom()).find(|y| {
                    matches!(
                        shell::shell_hit(&l, &snap, l.main.x + l.main.w / 2, *y),
                        ShellHitV1::SettingsRow(r) if usize::from(r) == row
                    )
                });
                assert!(hit.is_some(), "row {row} of {section:?} at {w}x{h}");
            }
        }
    }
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

/// Tabs from the first section to `section`.
fn to_section(section: ShellSettingsSectionV1) -> Vec<K> {
    let at = ShellSettingsSectionV1::ALL
        .iter()
        .position(|s| *s == section)
        .unwrap();
    vec![K::Tab; at]
}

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
