//! Host tests of how a custom panel is made while the desktop runs: what a
//! total grew by per second, trying a definition out before it is kept,
//! going back to the one that worked, and its program coming back after a
//! restart. Included by `shell_workbench_tests.rs`, whose helpers they use.
//! They run the production functions and the `shell` command on plain
//! values; they are not a guest scanout, input or storage witness.

use super::shell::{
    ShellActionV1, ShellAskRefusedV1, ShellAskedV1, ShellAsksV1, ShellChangeSourceV1,
    ShellCustomPanelV1, ShellProgramStateV1 as State, ShellProgramV1, ShellRateMeterV1,
    ShellSettingsKeyV1 as K, ShellSettingsSectionV1, ShellShownV1, ShellTriedWatchV1, ShellTryV1,
    ShellViewV1,
};
use super::*;
use std::collections::BTreeMap;

#[path = "../../src/runtime/panel_ask_core.rs"]
#[allow(dead_code)]
mod panel_ask_core;

fn panel(id: &str, definition: &str) -> ShellCustomPanelV1 {
    shell::parse_shell_custom_panel(id, definition).expect(definition)
}

#[test]
fn a_rate_is_the_difference_over_the_time_that_really_passed() {
    let mut meter = ShellRateMeterV1::EMPTY;
    let mut faults = |at_ms, total: Option<u64>| meter.sample(at_ms, [total, Some(7)])[0];
    assert_eq!(faults(10_000, Some(5_000)), None, "nothing to compare with");
    assert_eq!(faults(11_000, Some(5_300)), Some(300));
    assert_eq!(faults(13_500, Some(5_800)), Some(200), "a late sample");
    assert_eq!(faults(13_700, Some(5_890)), Some(200), "a hurried refresh");
    assert_eq!(faults(14_500, Some(5_900)), Some(100));
    assert_eq!(faults(15_500, Some(40)), None, "the total went back");
    assert_eq!(faults(16_500, Some(65)), Some(25));
    assert_eq!(faults(17_500, None), None, "nothing answered");
    assert_eq!(faults(18_500, Some(1_000_000)), None);
}

#[test]
fn a_panel_shows_a_total_by_what_it_grew_by() {
    let text = "Memory | New: page_faults/s | Bells: doorbells/s | Frame: frame_time";
    let mem = panel("mem", text);
    let mut written = String::new();
    shell::write_shell_custom_panel(&mem, &mut written).unwrap();
    assert_eq!(written, text);
    let mut snap = sample_snapshot();
    snap.rates = [None, Some(1_200)];
    assert_eq!(
        shell::shell_custom_readings(&mem, &snap),
        ["-- ", "1.2k /s", "3.8 ms"]
    );
    for bad in [
        "M | X: caps/s",
        "M | X: out0/s | program: a.hex",
        "M | X: /s",
    ] {
        assert!(shell::parse_shell_custom_panel("m", bad).is_err(), "{bad}");
    }
}

#[test]
fn a_trial_stands_in_a_panels_place_and_leaves_no_trace_when_dropped() {
    let cfg = custom_config();
    let new = panel("memory", "Memory | New: page_faults/s");
    let tried = cfg.with_trial(new).unwrap();
    assert!(tried.is_valid() && tried.tried() == Some(&new));
    assert_eq!(shown_panels(&tried), shown_panels(&cfg), "in its place");
    assert_eq!(config_text(&tried), config_text(&cfg), "it is not saved");
    assert_eq!(tried.with_trial_ended(false), cfg);
    // What else changes meanwhile stays.
    let light = tried.with_light(ShellLightV1::Ember);
    assert_eq!(light.settled(), cfg.with_light(ShellLightV1::Ember));
    // A panel that was hidden is shown for the trial and hidden after it.
    let hidden = cfg.with_panel_enabled(ShellPanelKindV1::Custom(0), false);
    let shown = hidden.with_trial(new).unwrap();
    assert!(shown_panels(&shown).contains(&"memory"));
    assert_eq!(shown.settled(), hidden);
    // Removing the panel ends its trial.
    let removed = tried.without_custom("memory").unwrap();
    assert!(removed.trial.is_none() && removed.is_valid());
    // No free slot, a name that is taken, a second trial.
    let full = cfg
        .with_custom(panel("two", "Two | X: fps"))
        .and_then(|cfg| cfg.with_custom(panel("three", "Three | X: fps")))
        .unwrap();
    assert!(full.with_trial(panel("four", "F | X: fps")).is_err());
    assert!(cfg.with_trial(panel("frame", "F | X: fps")).is_err());
    assert!(tried.with_trial(panel("two", "T | X: fps")).is_err());
}

#[test]
fn a_trial_is_ended_by_its_buttons_or_from_the_palette() {
    let cfg = custom_config();
    let tried = cfg
        .with_trial(panel("memory", "Memory | New: page_faults/s"))
        .unwrap();
    let kind = ShellPanelKindV1::Custom(0);
    let snap = sample_snapshot();
    let press = |l: &ShellLayoutV1, hit| {
        let card = l.panel_rect(kind).unwrap();
        let mut at = (card.x..card.right())
            .flat_map(|x| (card.y..card.bottom()).map(move |y| (x, y)))
            .filter(|(x, y)| shell::shell_hit(l, &snap, *x, *y) == hit);
        at.next()?;
        let mut ui = ShellUiV1::REST;
        ui.pressed = hit;
        Some(shell::shell_release(tried, ui, hit).cfg)
    };
    let l = layout_with(1920, 1080, &tried, true).unwrap();
    let kept = tried.with_trial_ended(true);
    assert_eq!(press(&l, ShellHitV1::Trial(kind, true)), Some(kept));
    assert_eq!(press(&l, ShellHitV1::Trial(kind, false)), Some(cfg));
    // They are drawn on the card, and gone with the trial.
    let after = layout_with(1920, 1080, &kept, true).unwrap();
    let (card, plain) = (l.panel_rect(kind).unwrap(), after.panel_rect(kind).unwrap());
    assert!(card.h > plain.h);
    let foot = shell::ShellRect {
        y: card.y + plain.h,
        h: card.h - plain.h,
        ..card
    };
    let mut near = snap;
    near.ui.hover = ShellHitV1::Trial(kind, false);
    let (rest, lit) = (render(&l, &snap), render(&l, &near));
    assert!(rect_pixels(&rest, &l, foot) != rect_pixels(&lit, &l, foot));
    assert_eq!(press(&after, ShellHitV1::Trial(kind, true)), None);
    // A column without room for them keeps its panels instead.
    let mut tight = 1080;
    let placed = |l: ShellLayoutV1| l.panels.map(|panel| panel.is_some());
    while let Some(l) = layout_with(1280, tight, &tried, true)
        && l.panel_rect(kind).is_some_and(|r| r.h > plain.h)
    {
        tight -= 1;
    }
    let small = |cfg| layout_with(1280, tight, cfg, true).unwrap();
    assert_eq!(placed(small(&tried)), placed(small(&kept)));
    // By the keyboard: the first two entries of the palette.
    for keep in [true, false] {
        let out = shell::shell_act(tried, ShellUiV1::REST, ShellActionV1::Trial(keep));
        assert_eq!(out.cfg, tried.with_trial_ended(keep));
    }
    let open = shell::shell_palette_toggled(tried, ShellUiV1::REST).ui;
    let first = open.palette.unwrap().rows.map(|row| row.map(|r| r.action));
    assert_eq!(first[0], Some(ShellActionV1::Trial(true)));
    assert_eq!(first[1], Some(ShellActionV1::Trial(false)));
    // One that a program asked for has a third button: it opens a field, and
    // what is typed there is for the program. Nothing else changes.
    assert_eq!(press(&l, ShellHitV1::Fix(kind)), None);
    let asked = ask(&mut ShellAsksV1::new("ask.py", 1), &cfg, FAULTS, &[], 0).unwrap();
    let l = layout_with(1920, 1080, &asked.cfg, true).unwrap();
    let kind = ShellPanelKindV1::Custom(asked.cfg.trial.unwrap().slot() as u8);
    let card = l.panel_rect(kind).unwrap();
    let mut points = (card.x..card.right()).map(|x| (x, card.bottom() - 20));
    let hit = |(x, y): &(i32, i32)| shell::shell_hit(&l, &snap, *x, *y) == ShellHitV1::Fix(kind);
    assert!(points.any(|at| hit(&at)));
    let mut ui = ShellUiV1::REST;
    ui.pressed = ShellHitV1::Fix(kind);
    let mut out = shell::shell_release(asked.cfg, ui, ShellHitV1::Fix(kind));
    for ch in " 単位も ".chars() {
        out = shell::shell_palette_key(out.cfg, out.ui, Key::Char(ch));
    }
    out = shell::shell_palette_key(out.cfg, out.ui, Key::Enter);
    let Some(ShellIoV1::Fix(word)) = out.io else {
        panic!("{:?}", out.io);
    };
    assert_eq!((word.as_str(), out.cfg), ("単位も", asked.cfg));
    assert!(out.ui.palette.is_none());
}

#[test]
fn settings_open_a_definition_whole_or_not_at_all() {
    let opened = |cfg: ShellConfigV1| {
        let mut ui = ShellUiV1::REST;
        ui.view = ShellViewV1::Settings;
        let mut ui = shell::shell_settings_opened(&cfg, ui);
        let at = ShellSettingsSectionV1::ALL
            .iter()
            .position(|s| *s == ShellSettingsSectionV1::Custom)
            .unwrap();
        for key in std::iter::repeat_n(K::Tab, at).chain([K::Enter]) {
            ui = shell::shell_settings_key(cfg, ui, key).ui;
        }
        ui
    };
    let with = |definition| ShellConfigV1::DEFAULT.with_custom(panel("p", definition));
    let long =
        "Long | One: page_faults | Two: page_faults/s | Three: processes | Four: caps | Five: fps";
    let ui = opened(with(long).unwrap());
    let line = format!("p {long}");
    assert_eq!(ui.settings.unwrap().draft(), Some(line.as_str()));
    let longest = "Longest | Input devs: input_devices | Active: leases_active | Revoking: leases_revoking | \
Revoked: leases_revoked | Clients: wayland_clients | Surfaces: wayland_surfaces | \
Toplevels: wayland_toplevels | Refresh: refresh_time | chart: doorbell_rate | tag: page_faults/s new";
    let open = opened(with(longest).unwrap()).settings.unwrap();
    assert!(open.draft().is_none() && open.refused().is_some());
    // A panel on trial is left to what ends the trial.
    let tried = ShellConfigV1::DEFAULT
        .with_trial(panel("p", "P | X: fps"))
        .unwrap();
    let out = shell::shell_settings_key(tried, opened(tried), K::Enter);
    assert_eq!(out.cfg, tried);
    assert!(out.ui.settings.unwrap().refused().is_some());
}

// ---- the command -------------------------------------------------------------------

/// The shell's file system, for the programs of panels.
static FILES: std::sync::Mutex<BTreeMap<String, Vec<u8>>> = std::sync::Mutex::new(BTreeMap::new());

fn read_file(name: &str) -> Option<Vec<u8>> {
    FILES.lock().unwrap().get(name).cloned()
}

/// Puts a module that ends in `mark` into the file `name`.
fn put_program(name: &str, mark: &str) -> Vec<u8> {
    let module = [b"\0asm\x01\0\0\0", mark.as_bytes()].concat();
    FILES.lock().unwrap().insert(name.into(), module.clone());
    module
}

/// The `shell` command on the composition in effect, with a file for
/// `save` and `load`.
#[derive(Default)]
struct Console {
    output: String,
    file: Option<String>,
    refused: bool,
}

impl shell::CompositionIo for Console {
    fn write(&mut self, text: &str) {
        self.output.push_str(text);
    }

    fn unplaced(&mut self, _: &ShellConfigV1, _: &ShellConfigV1) {}

    fn refresh(&mut self) {}

    fn save(&mut self, cfg: &ShellConfigV1) -> &'static str {
        self.file = Some(shell::shell_save_plan_now(cfg, &[]).ok().unwrap().text);
        "saved\n"
    }

    fn load(&mut self) -> Result<Vec<u8>, ()> {
        self.file.clone().map(String::into_bytes).ok_or(())
    }

    fn program(&self, file: &str) -> Result<(), String> {
        read_file(file).map(|_| ()).ok_or(format!("{file} がない"))
    }

    fn refused(&mut self, _: bool) {
        self.refused = true;
    }
}

impl Console {
    /// Types a line; what it wrote, and whether it was refused.
    fn line(&mut self, line: &str) -> (String, bool) {
        let words: Vec<Vec<char>> = line.split(' ').map(|w| w.chars().collect()).collect();
        let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
        self.refused = false;
        shell::shell_composition_command(self, &tokens, tokens.len());
        (core::mem::take(&mut self.output), self.refused)
    }

    fn ok(&mut self, line: &str) -> String {
        let (output, refused) = self.line(line);
        assert!(!refused, "{line}: {output}");
        output
    }

    /// A line that is refused: it says why and changes nothing.
    fn no(&mut self, line: &str) -> String {
        let before = shell::shell_config();
        let (output, refused) = self.line(line);
        assert!(refused && !output.is_empty(), "{line}: {output}");
        assert_eq!(shell::shell_config(), before, "{line}");
        output
    }
}

/// One sample of the feed, in which every program gives `state`.
fn sampled(state: State) {
    let program = ShellProgramV1 {
        state,
        values: [0; shell::SHELL_PROGRAM_OUTPUTS],
    };
    shell::note_shell_programs(
        &shell::shell_config(),
        &[program; shell::SHELL_CUSTOM_PANELS],
    );
}

#[test]
fn the_console_chooses_between_the_home_and_the_panels() {
    let _alone = IN_EFFECT.lock().unwrap_or_else(|held| held.into_inner());
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
    let mut console = Console::default();
    for (word, with_disk, without) in [
        ("bench", false, false),
        ("desk", true, true),
        ("auto", true, false),
    ] {
        console.ok(&format!("shell frame {word}"));
        let frame = shell::shell_config().frame;
        assert_eq!(frame.name(), word);
        assert_eq!(
            (frame.is_desk(true), frame.is_desk(false)),
            (with_disk, without)
        );
        // What it is set to is among what the composition says of itself.
        let shown = console.ok("shell show");
        assert_eq!(
            shown.contains(&format!("frame = {word}")),
            word != "auto",
            "{shown}"
        );
    }
    console.no("shell frame");
    console.no("shell frame table");
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
}

#[test]
fn a_panel_is_made_tried_kept_and_saved_from_the_console() {
    let _alone = IN_EFFECT.lock().unwrap_or_else(|held| held.into_inner());
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
    let mut console = Console::default();
    console.ok("shell custom mem メモリ | 累計: page_faults");
    let first = shell::shell_config();

    let try_it = "shell custom try mem メモリ | 累計: page_faults | 増え方: page_faults/s";
    let said = console.ok(try_it);
    assert!(said.contains("mem を試しています"), "{said}");
    let said = console.ok("shell save");
    assert!(said.contains("mem は試している最中"), "{said}");
    assert!(!console.file.as_ref().unwrap().contains("page_faults/s"));

    // What cannot be read says why and leaves the trial as it is.
    let why = console.no("shell custom try mem メモリ | 増え方: caps/s");
    assert!(why.contains("数が増えていく値"), "{why}");
    console.no("shell custom try mem メモリ | X: out0 | program: gone.hex");
    console.no("shell custom mem remove");
    console.ok("shell custom drop");
    assert_eq!(shell::shell_config(), first);
    console.no("shell custom keep");

    console.ok(try_it);
    console.ok("shell custom keep");
    let kept = shell::shell_config();
    console.ok("shell save");
    // Reading the saved composition ends a trial, and says so.
    console.ok("shell custom try mem メモリ | 累計: caps");
    let said = console.ok("shell load");
    assert!(said.contains("試していた mem は外れました"), "{said}");
    assert_eq!(shell::shell_config().custom, kept.custom);
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
}

#[test]
fn a_panel_goes_back_to_the_computation_that_worked() {
    let _alone = IN_EFFECT.lock().unwrap_or_else(|held| held.into_inner());
    shell::set_shell_program_reader(read_file);
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
    let mut console = Console::default();
    let runs = || shell::shell_program(shell::shell_config().custom[0].code).map(|m| m.to_vec());

    let first = put_program("calc.hex", "first");
    console.ok("shell custom calc Calc | program: calc.hex | X: out0");
    sampled(State::Ok);
    let good = shell::shell_config();
    assert_eq!(runs(), Some(first.clone()));
    console.no("shell custom calc back");

    // The same file with another program: it is taken by `reload`, stops,
    // and the one before it computes again.
    let second = put_program("calc.hex", "second");
    assert_eq!(runs(), Some(first.clone()), "not before it is asked for");
    console.ok("shell reload");
    assert_eq!(runs(), Some(second.clone()));
    sampled(State::Ok);
    sampled(State::Failed);
    console.ok("shell custom calc back");
    assert_eq!((shell::shell_config(), runs()), (good, Some(first.clone())));
    // Nothing leads to the one that stopped.
    sampled(State::Ok);
    console.no("shell custom calc back");

    // On trial, going back is dropping it.
    console.ok("shell custom try calc Calc | program: calc.hex | Y: out1");
    assert_eq!(runs(), Some(second));
    sampled(State::Failed);
    let said = console.ok("shell custom calc back");
    assert!(said.contains("試す前の表示に戻しました"), "{said}");
    assert_eq!((shell::shell_config(), runs()), (good, Some(first.clone())));

    // A file that is gone takes nothing away.
    FILES.lock().unwrap().remove("calc.hex");
    let said = console.ok("shell reload");
    assert!(said.contains("calc は今の計算のままです"), "{said}");
    assert_eq!(runs(), Some(first));
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
}

#[test]
fn what_a_panel_can_show_is_told_in_one_piece_of_json() {
    let cfg = custom_config()
        .with_trial(panel("calc", "Calc \"1\" | program: calc.hex | X: out0"))
        .unwrap();
    let mut snap = sample_snapshot();
    snap.programs[1].state = State::Failed;
    let json = shell::shell_sources_json(&cfg, &snap);
    // It is JSON: only its format is not the settings' own.
    let error = shell::parse_shell_settings_json(&json).unwrap_err();
    let other = shell::parse_shell_settings_json("{\"format\": \"other\"}").unwrap_err();
    assert_eq!(error.reason, other.reason);
    for told in [
        "\"name\": \"page_faults\", \"about\": \"ページフォールトの累計\", \"per_second\": true, \"measured\": true, \"now\": \"18.3k\", \"input\": 5",
        "\"name\": \"running\", \"about\": \"実行中のプロセスの数\", \"per_second\": false, \"measured\": false, \"now\": \"--\"",
        "\"id\": \"calc\", \"definition\": \"Calc \\\"1\\\" | program: calc.hex | X: out0\", \"on_trial\": true, \"shown\": true, \"program\": \"failed\"",
    ] {
        assert!(json.contains(told), "{told}\n{json}");
    }
}

// ---- a program that asks ------------------------------------------------------------

/// A desktop with files, that has a place for a panel or has not, and takes
/// so many ms to look into a module.
struct Desk(BTreeMap<String, Vec<u8>>, bool, u64);

impl shell::ShellAskDeskV1 for Desk {
    fn runs(&self, _: &str, module: &[u8]) -> (Result<(), String>, u64) {
        let runs = module.starts_with(b"\0asm").then_some(());
        (runs.ok_or("動かせない".into()), self.2)
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        self.0.get(name).cloned()
    }

    fn shows(&self, _: &ShellConfigV1, _: ShellPanelKindV1) -> bool {
        self.1
    }
}

type Shown = Result<ShellShownV1, ShellAskRefusedV1>;

fn ask(run: &mut ShellAsksV1, cfg: &ShellConfigV1, text: &str, module: &[u8], at: u64) -> Shown {
    let (id, definition) = text.split_once(' ').unwrap();
    run.admit(ShellAskedV1::Try, at)?;
    let what = ShellTryV1 {
        id,
        definition,
        module,
    };
    run.show(cfg, what, at, &Desk(BTreeMap::new(), true, 1))
}

const FAULTS: &str = "mem メモリ | 増え方: page_faults/s";

#[test]
fn a_program_shows_a_panel_and_the_person_decides() {
    let cfg = custom_config();
    let snap = sample_snapshot();
    let mut run = ShellAsksV1::new("ask.py", 1);
    let json = run.sources(&cfg, &snap);
    let error = shell::parse_shell_settings_json(&json).unwrap_err();
    let other = shell::parse_shell_settings_json("{\"format\": \"other\"}").unwrap_err();
    assert_eq!(error.reason, other.reason, "it is JSON: {json}");
    assert!(json.contains("kagiroi-panel try") && json.contains("\"last\": null"));
    assert!(!json.contains("custom keep") && !json.contains("shell save"));

    // A reason it can act on, in the words of its tool.
    let why = ask(&mut run, &cfg, "mem M | F: fps | X: page_fault", &[], 1_000).unwrap_err();
    assert!(
        !why.wait && why.why.contains("2 つ目の項目「X: page_fault」"),
        "{why:?}"
    );
    assert!(why.why.contains("kagiroi-panel sources"), "{why:?}");
    // Asking on and on is held off, and heard again later.
    assert!(ask(&mut run, &cfg, FAULTS, &[], 1_100).unwrap_err().wait);
    let shown = ask(&mut run, &cfg, FAULTS, &[], 1_500).unwrap();
    assert!(shown.notice.unwrap().starts_with("ask.py が「メモリ」を"));
    let tried = shown.cfg;
    assert_eq!(config_text(&tried), config_text(&cfg), "it is not saved");
    let layout = layout_with(1920, 1080, &tried, true).unwrap();
    assert_eq!(layout.trial_by.as_str(), "ask.py");
    // It may go on with that panel: no other one, and not at once.
    assert!(ask(&mut run, &tried, FAULTS, &[], 2_600).unwrap_err().wait);
    let two = ask(&mut run, &tried, "two T | X: fps", &[], 3_500).unwrap_err();
    assert!(!two.wait && two.why.contains("mem"), "{two:?}");
    let again = ask(&mut run, &tried, FAULTS, &[], 4_000).unwrap();
    assert!(again.notice.is_none(), "the person was told once");
    // A trial of someone else stays: of another run, and of the person.
    let theirs = cfg.with_trial(panel("mem", "M | X: fps")).unwrap();
    for standing in [&tried, &theirs] {
        let mut other = ShellAsksV1::new("ask.py", 2);
        assert!(ask(&mut other, standing, FAULTS, &[], 0).unwrap_err().wait);
    }

    // What the person wants made better is told with their word. One said
    // before the last was read comes with it; the next version answers both.
    assert!(run.fix("単位も\n") && run.fix("短く"));
    let told = run.result(&tried, &snap);
    assert!(
        told.contains("\"fix\", \"word\": \"単位も / 短く\""),
        "{told}"
    );
    assert!(told.contains("{\"label\": \"増え方\", \"now\": "), "{told}");
    assert!(run.fix(&"長".repeat(100)));
    let told = run.result(&tried, &snap);
    assert_eq!(told.matches('長').count(), shell::SHELL_FIX_MAX / 3);

    // What the person did with it is told, and what they dropped does not
    // come back at once.
    run.follow(&tried.with_trial_ended(false), 5_000);
    assert!(run.sources(&cfg, &snap).contains("\"state\": \"dropped\""));
    assert!(!run.fix("もう一度"), "there is nothing to fix");
    let why = ask(&mut run, &cfg, FAULTS, &[], 14_900).unwrap_err();
    assert!(why.wait && why.why.contains("人が捨てました"), "{why:?}");
    let tried = ask(&mut run, &cfg, FAULTS, &[], 15_000).unwrap().cfg;
    run.follow(&tried.with_trial_ended(true), 16_000);
    assert!(run.sources(&cfg, &snap).contains("\"state\": \"kept\""));
}

#[test]
fn a_program_s_words_cannot_pass_for_the_desktops_own() {
    let cfg = custom_config();
    let refused = |text: &str| {
        let mut run = ShellAsksV1::new("ask.py", 1);
        let why = ask(&mut run, &cfg, text, &[], 0).unwrap_err();
        assert!(!why.wait && !why.why.is_empty(), "{text:?}");
    };
    for title in [
        "A\u{202e}B",
        "A\u{200b}",
        "A\nB",
        "許可 · 済",
        "【確認】",
        "\u{1f512}",
    ] {
        refused(&format!("mem {title} | X: fps"));
        refused(&format!("mem T | {title}: fps"));
    }
    // The title of a panel that is there: the desktop's, and the person's.
    let system = cfg.panel_title(ShellPanelKindV1::Frame);
    refused(&format!("mem {system} | X: fps"));
    refused(&format!("mem {} | X: fps", cfg.custom[0].title.as_str()));
    // The name of a file can hold anything.
    let named = |name: &str| {
        let mut run = ShellAsksV1::new(name, 1);
        let shown = ask(&mut run, &cfg, FAULTS, &[], 0).unwrap().cfg;
        shown.trial.unwrap().by().unwrap().name
    };
    assert_eq!(named("a\u{202e}b\n·.py").as_str(), "a?b??.py");
    assert_eq!(named("").as_str(), "プログラム");
}

#[test]
fn a_panel_with_a_computation_brings_its_file_along() {
    let cfg = custom_config();
    let module = b"\0asm\x01\0\0\0one".as_slice();
    let try_on = |run: &mut ShellAsksV1, text: &str, module: &[u8], desk: Desk| {
        let (id, definition) = text.split_once(' ').unwrap();
        let what = ShellTryV1 {
            id,
            definition,
            module,
        };
        run.show(&cfg, what, 0, &desk)
    };
    let new = || ShellAsksV1::new("ask.py", 1);
    let text = "calc 計算 | program: calc.wasm | X: out0";
    let empty = || Desk(BTreeMap::new(), true, 1);
    let shown = try_on(&mut new(), text, module, empty()).unwrap().cfg;
    let made = *shown.tried().unwrap();
    let mut modules = shell::ShellModulesV1::EMPTY;
    assert_eq!(made.code, modules.put(module));
    let has = |bytes: &[u8]| Desk([("calc.wasm".into(), bytes.to_vec())].into(), true, 200);
    assert!(try_on(&mut new(), text, module, has(module)).is_ok());
    for (text, module, desk) in [
        (text, &[][..], empty()),
        (text, b"text", empty()),
        // The person's own file of that name is another program.
        (text, module, has(b"\0asm\x01\0\0\0two")),
        (FAULTS, module, empty()),
        ("calc 計算 | program: shell.json | X: out0", module, empty()),
        // Nobody would see it.
        (text, module, Desk(BTreeMap::new(), false, 1)),
    ] {
        assert!(try_on(&mut new(), text, module, desk).is_err(), "{text}");
    }
    // The desktop stood still for this one: it rests that much longer.
    let mut run = new();
    let slow = Desk(BTreeMap::new(), true, 201);
    assert!(try_on(&mut run, text, module, slow).is_err());
    assert!(run.admit(ShellAskedV1::Try, 4_019).unwrap_err().wait);
    assert!(run.admit(ShellAskedV1::Try, 4_020).is_ok());
    // Once it is kept, its program is put with the person's files.
    let mut watch = ShellTriedWatchV1::EMPTY;
    assert!(watch.follow(&cfg).is_none() && watch.follow(&shown).is_none());
    assert_eq!(watch.follow(&shown.with_trial_ended(true)), Some(made));
    assert!(watch.follow(&shown).is_none());
    assert!(watch.follow(&shown.with_trial_ended(false)).is_none());
}

#[test]
fn what_a_program_changes_takes_nothing_from_the_person() {
    let _alone = IN_EFFECT.lock().unwrap_or_else(|held| held.into_inner());
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
    let mut console = Console::default();
    console.ok("shell light ember");
    let before = shell::shell_config();
    let mut run = ShellAsksV1::new("ask.py", 1);
    let mut show = |text: &str, at| {
        let cfg = shell::shell_config();
        let shown = ask(&mut run, &cfg, text, &[], at).unwrap().cfg;
        assert!(shell::apply_shell_request(&cfg, shown, &[], at));
        // Decided on a composition that is gone by now: nothing changes.
        assert!(!shell::apply_shell_request(&cfg, cfg, &[], at));
        shown
    };
    show(FAULTS, 0);
    let last = show("mem メモリ | 累計: page_faults", 9_000);
    // The console's clock stands still, a moment after that.
    let why = console.no("shell custom keep");
    assert!(why.contains("いま変わりました"), "{why}");
    assert!(last.keeps_unseen(&last.with_trial_ended(true), 9_999));
    assert!(!last.keeps_unseen(&last.with_trial_ended(true), 10_000));
    assert!(!last.keeps_unseen(&last.with_trial_ended(false), 9_999));
    // Both are one step back, listed once.
    shell::with_shell_changes(|changes| {
        let row = changes.rows().last().unwrap();
        assert_eq!(
            (row.source, row.at_ms),
            (ShellChangeSourceV1::Program, 9_000)
        );
    });
    console.ok("shell undo");
    assert_eq!(shell::shell_config(), before);
    // Typed by the person, the panel is on trial for them.
    show(FAULTS, 20_000);
    console.ok("shell custom try mem メモリ | 累計: caps");
    assert!(shell::shell_config().trial.unwrap().by().is_none());
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
}

// ---- on the disk --------------------------------------------------------------------

type Disk = BTreeMap<String, Vec<u8>>;

/// What the next start shows of `disk`: the definitions with the modules
/// they run, and the panels that had to give way.
fn started(disk: &Disk) -> (Vec<(String, Option<Vec<u8>>)>, Vec<shell::ShellUnpairedV1>) {
    let text = core::str::from_utf8(&disk["shell.json"]).unwrap();
    let saved = shell::parse_shell_saved(text).unwrap();
    let module = |code| {
        let stored = saved.stored.iter().find(|stored| stored.code == code)?;
        let module = disk.get(&shell::shell_program_file(stored.file))?;
        stored.holds(module).then(|| module.clone())
    };
    let (cfg, unpaired) = shell::shell_saved_whole(&saved, |code| module(code).is_some());
    assert!(cfg.is_valid());
    let shown = cfg.custom.iter().filter(|p| p.is_defined());
    let shown = shown.map(|p| (p.title.as_str().to_string(), module(p.code)));
    (shown.collect(), unpaired)
}

#[test]
fn a_save_cut_short_leaves_the_one_before_and_a_lost_program_the_version_before() {
    let mut modules = shell::ShellModulesV1::EMPTY;
    let bytes = |mark: &str| [b"\0asm\x01\0\0\0", mark.as_bytes()].concat();
    let mut make = |title: &str, mark: &str| {
        let mut made = panel("load", &format!("{title} | program: load.hex | X: out0"));
        made.code = modules.put(&bytes(mark));
        made
    };
    let versions = ["one", "two", "three", "two"].map(|mark| (mark, make(mark, mark)));
    let huge = make("huge", &"x".repeat(shell::SHELL_PROGRAM_SAVED_MAX));
    let plan = |now: ShellCustomPanelV1, before: Option<ShellCustomPanelV1>, on_disk: &[_]| {
        let cfg = ShellConfigV1::DEFAULT.with_custom(now).unwrap();
        shell::shell_save_plan(&cfg, |_| before, |code| modules.get(code), on_disk)
    };
    let (mut disk, mut on_disk) = (Disk::new(), Vec::new());
    let (mut last, mut shown) = (None, None);
    for (mark, version) in versions {
        let plan = plan(version, last, &on_disk).ok().unwrap();
        for (file, module) in &plan.programs {
            disk.insert(shell::shell_program_file(*file), module.to_vec());
            // The power goes here.
            if let Some(shown) = &shown {
                assert_eq!(&started(&disk), shown, "{mark}");
            }
        }
        disk.insert("shell.json".into(), plan.text.into_bytes());
        let now = started(&disk);
        assert_eq!(now, (vec![(mark.into(), Some(bytes(mark)))], vec![]));
        (shown, last, on_disk) = (Some(now), Some(version), plan.stored);
    }

    // The program of the last save is damaged: the version before it runs.
    let of = |code| on_disk.iter().find(|s| s.code == code).unwrap().file;
    let id = versions[0].1.id;
    disk.insert(shell::shell_program_file(of(versions[3].1.code)), vec![0]);
    let gone = |replaced| vec![shell::ShellUnpairedV1 { id, replaced }];
    let three = ("three".to_string(), Some(bytes("three")));
    assert_eq!(started(&disk), (vec![three], gone(true)));
    // Both are: the panel stays, and says that it has none.
    disk.remove(&shell::shell_program_file(of(versions[2].1.code)));
    assert_eq!(started(&disk), (vec![("two".into(), None)], gone(false)));

    // One that a file cannot hold is refused before anything is written.
    let refused = plan(huge, None, &on_disk).err();
    assert_eq!(refused, Some(shell::ShellSaveRefusedV1::ProgramTooLarge));
}

#[test]
fn what_was_saved_before_reads_as_it_did() {
    // Files written before there were rates, trials and saved programs.
    let json = "{\n  \"format\": \"kagiroi.dawn.settings.v1\",\n  \"side\": \"right\",\n  \
\"custom\": {\n    \"memory\": \"Memory | Faults: page_faults | chart: doorbell_rate | tag: windows open\"\n  },\n  \
\"panels\": [\"frame\", \"memory\"]\n}\n";
    let text = "side = right\ncustom.memory = Memory | Faults: page_faults | chart: doorbell_rate | tag: windows open\npanels = frame, memory\n";
    let read = shell::parse_shell_settings(json).unwrap();
    assert_eq!(read, shell::parse_shell_settings(text).unwrap());
    assert_eq!(shown_panels(&read), ["frame", "memory"]);
    let mut again = String::new();
    shell::write_shell_settings_json(&read, &mut again).unwrap();
    assert_eq!(shell::parse_shell_settings(&again).unwrap(), read);
}

/// Tests that start programs of this Mac and talk to them. A check that runs
/// without the rest of the machine (the isolated one of a proposed change)
/// cannot run them, and leaves this module, by its name, for the owner's.
mod outside_isolation {
    use super::*;

    /// The part of an AI is taken by a program that knows what the guide says
    /// and no more. It goes through the tool, a socket and the decisions of the
    /// desktop, to the panel a person keeps.
    #[test]
    fn what_the_guide_says_is_enough_to_make_the_panel_a_person_keeps() {
        use panel_ask_core::{Heard, Talk, Went};
        use std::io::{ErrorKind, Read, Write};
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        let folder = std::env::temp_dir().join(format!("words-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (socket, tool) = (folder.join("s"), folder.join("kagiroi-panel"));
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        // It need not wait for samples here.
        let source = include_str!("../../src/runtime/panel_tool.py")
            .replace("/usr/bin/python3.11 -ISB", "/usr/bin/env python3")
            .replace("/run/user/0/kagi-run", socket.to_str().unwrap())
            .replace("time.sleep(2)", "pass")
            .replace("min(left, 2)", "0");
        std::fs::write(&tool, source).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap();
        let mut child = std::process::Command::new("python3")
            .args(["-SB", "-c", include_str!("panel_words_standin.py")])
            .env("PATH", format!("{}:{path}", folder.display()))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();

        let (mut cfg, snap) = (custom_config(), sample_snapshot());
        let mut run = ShellAsksV1::new("ai.py", 1);
        let (mut at, mut looks) = (0, 0);
        while child.try_wait().unwrap().is_none() {
            let mut peer = match listener.accept() {
                Ok((peer, _)) => peer,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                }
                Err(error) => panic!("{error}"),
            };
            peer.set_nonblocking(false).unwrap();
            at += 10_000;
            let mut talk = Talk::new((shell::SHELL_ASK_TEXT_MAX, 0));
            talk.go_on();
            while talk.flush(|bytes| peer.write(bytes)) && !talk.is_over() {
                let mut bytes = vec![0; talk.wants()];
                peer.read_exact(&mut bytes).unwrap();
                let answer = match talk.feed(&bytes) {
                    Ok(Some(Heard::Asks(letter))) => {
                        let asked = ShellAskedV1::of(letter).unwrap();
                        run.admit(asked, at).unwrap();
                        match asked {
                            ShellAskedV1::Try => {
                                talk.go_on();
                                continue;
                            }
                            ShellAskedV1::Guide => shell::shell_panel_guide(&snap),
                            ShellAskedV1::Sources => run.sources(&cfg, &snap),
                            ShellAskedV1::Result => {
                                // The person looks a while before they answer.
                                looks += 1;
                                match looks {
                                    3 => assert!(run.fix("1 秒あたりにして")),
                                    6 => {
                                        cfg = cfg.with_trial_ended(true);
                                        run.follow(&cfg, at);
                                    }
                                    _ => {}
                                }
                                run.result(&cfg, &snap)
                            }
                        }
                    }
                    Ok(Some(Heard::Whole)) => {
                        let (id, definition, module) = talk.panel().unwrap();
                        let what = ShellTryV1 {
                            id,
                            definition,
                            module,
                        };
                        match run.show(&cfg, what, at, &Desk(BTreeMap::new(), true, 1)) {
                            Ok(shown) => {
                                cfg = shown.cfg;
                                shown.answer
                            }
                            Err(why) => {
                                talk.answer(Went::Refused, &why.why);
                                continue;
                            }
                        }
                    }
                    other => panic!("{other:?}"),
                };
                talk.answer(Went::Done, &answer);
            }
        }
        let said = child.wait_with_output().unwrap().stdout;
        let said = String::from_utf8(said).unwrap();
        let _ = std::fs::remove_dir_all(&folder);
        assert!(said.starts_with("AI の代役プログラムです。"), "{said}");
        assert!(
            said.contains("今回の依頼「メモリの負荷を見たい」"),
            "{said}"
        );
        assert!(said.contains("直す: page_fault → page_faults"), "{said}");
        assert!(said.ends_with("残してもらえました\n"), "{said}");
        let kept = panel("mem", "メモリの負荷 | 増え方: page_faults/s");
        assert!(cfg.trial.is_none() && cfg.custom.contains(&kept), "{said}");

        // The guide is short, and its example is one the desktop takes.
        let guide = shell::shell_panel_guide(&snap);
        assert!(guide.lines().count() < 80, "{guide}");
        let example = guide.split("try mem '").nth(1).unwrap();
        panel("mem", example.split('\'').next().unwrap());
    }
}
