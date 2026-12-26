//! Finite, offline input and scanout schedule for the development guest.
use anyhow::{Context, Result, ensure};
use libos_common::display_size::DisplaySize;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    version: u8,
    #[serde(default)]
    measure_motion: bool,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Text { text: String },
    Key { chord: Vec<String> },
    Move { x: u16, y: u16 },
    Button { button: Button, down: bool },
    Wheel { ticks: i16 },
    Wait { ms: u32 },
    Capture { count: u16, interval_ms: u32 },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug)]
pub(crate) enum Action {
    Input(Vec<Value>),
    Wait(u32),
    Capture,
}

pub(crate) struct Program {
    pub measure_motion: bool,
    pub actions: Vec<Action>,
    pub digest: String,
    pub frames: u16,
    /// The display the positions were checked against and the scanout is read at.
    pub display: DisplaySize,
}

// QAPI QKeyCode names supported by the pinned QEMU generation.
const QCODES: &[&str] = &[
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "a",
    "ac_back",
    "ac_bookmarks",
    "ac_forward",
    "ac_home",
    "ac_refresh",
    "again",
    "alt",
    "alt_r",
    "apostrophe",
    "asterisk",
    "audiomute",
    "audionext",
    "audioplay",
    "audioprev",
    "audiostop",
    "b",
    "backslash",
    "backspace",
    "bracket_left",
    "bracket_right",
    "c",
    "calculator",
    "caps_lock",
    "comma",
    "compose",
    "computer",
    "copy",
    "ctrl",
    "ctrl_r",
    "cut",
    "d",
    "delete",
    "dot",
    "down",
    "e",
    "end",
    "equal",
    "esc",
    "f",
    "f1",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f2",
    "f20",
    "f21",
    "f22",
    "f23",
    "f24",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "find",
    "front",
    "g",
    "grave_accent",
    "h",
    "help",
    "henkan",
    "hiragana",
    "home",
    "i",
    "insert",
    "j",
    "k",
    "katakanahiragana",
    "kp_0",
    "kp_1",
    "kp_2",
    "kp_3",
    "kp_4",
    "kp_5",
    "kp_6",
    "kp_7",
    "kp_8",
    "kp_9",
    "kp_add",
    "kp_comma",
    "kp_decimal",
    "kp_divide",
    "kp_enter",
    "kp_equals",
    "kp_multiply",
    "kp_subtract",
    "l",
    "lang1",
    "lang2",
    "left",
    "less",
    "lf",
    "m",
    "mail",
    "mediaselect",
    "menu",
    "meta_l",
    "meta_r",
    "minus",
    "muhenkan",
    "n",
    "num_lock",
    "o",
    "open",
    "p",
    "paste",
    "pause",
    "pgdn",
    "pgup",
    "power",
    "print",
    "props",
    "q",
    "r",
    "ret",
    "right",
    "ro",
    "s",
    "scroll_lock",
    "semicolon",
    "shift",
    "shift_r",
    "slash",
    "sleep",
    "spc",
    "stop",
    "sysrq",
    "t",
    "tab",
    "u",
    "undo",
    "up",
    "v",
    "volumedown",
    "volumeup",
    "w",
    "wake",
    "x",
    "y",
    "yen",
    "z",
];

fn key(code: &str, down: bool) -> Value {
    json!({"type":"key","data":{"down":down,"key":{"type":"qcode","data":code}}})
}

fn movement(dx: i32, dy: i32) -> Action {
    Action::Input(vec![
        json!({"type":"rel","data":{"axis":"x","value":dx}}),
        json!({"type":"rel","data":{"axis":"y","value":dy}}),
    ])
}

impl Program {
    pub(crate) fn fixed_shared(display: DisplaySize) -> Result<Self> {
        Self::parse_device(
            include_bytes!("../../fixtures/dawn/shared-pages.json"),
            true,
            display,
        )
    }

    /// Positions in the script are pixels of `display`, the size the guest
    /// was built and started with.
    pub fn load(path: Option<&Path>, display: DisplaySize) -> Result<Self> {
        const LIMIT: u64 = 65536;
        let Some(path) = path else {
            return Self::parse_device(
                br#"{"version":1,"steps":[{"op":"capture","count":1,"interval_ms":0}]}"#,
                false,
                display,
            );
        };
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= LIMIT,
            "DAWN_SCRIPT_FILE"
        );
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == metadata.len(), "DAWN_SCRIPT_SIZE");
        Self::parse_device(&bytes, false, display)
    }

    #[cfg(test)]
    fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_device(bytes, false, DisplaySize::DEFAULT)
    }
    fn parse_device(bytes: &[u8], absolute: bool, display: DisplaySize) -> Result<Self> {
        let script: Script = serde_json::from_slice(bytes).context("DAWN_SCRIPT_JSON")?;
        ensure!(
            script.version == 1 && (1..=512).contains(&script.steps.len()),
            "DAWN_SCRIPT_SHAPE"
        );
        let mut actions = Vec::new();
        let mut position = None;
        let mut held = [false; 3];
        let mut frames = 0u16;
        let mut wait_ms = 0u64;
        for step in script.steps {
            match step {
                Step::Text { text } => {
                    ensure!(text.len() <= 4096, "DAWN_SCRIPT_TEXT_LIMIT");
                    for ch in text.chars() {
                        let (code, shift) = super::qmp::ascii_qcode(ch)
                            .context("DAWN_SCRIPT_TEXT_REQUIRES_US_ASCII")?;
                        let mut events = Vec::new();
                        if shift {
                            events.push(key("shift", true));
                        }
                        events.extend([key(&code, true), key(&code, false)]);
                        if shift {
                            events.push(key("shift", false));
                        }
                        actions.push(Action::Input(events));
                    }
                }
                Step::Key { chord } => {
                    ensure!((1..=6).contains(&chord.len()), "DAWN_SCRIPT_CHORD_LENGTH");
                    for (i, code) in chord.iter().enumerate() {
                        ensure!(
                            QCODES.binary_search(&code.as_str()).is_ok()
                                && !chord[..i].contains(code),
                            "DAWN_SCRIPT_QCODE"
                        );
                    }
                    actions.push(Action::Input(
                        chord
                            .iter()
                            .map(|c| key(c, true))
                            .chain(chord.iter().rev().map(|c| key(c, false)))
                            .collect(),
                    ));
                }
                Step::Move { x, y } if absolute => {
                    let position = display
                        .pointer_x(u32::from(x))
                        .zip(display.pointer_y(u32::from(y)));
                    let (px, py) = position.with_context(|| {
                        format!("DAWN_SCRIPT_POSITION: ({x}, {y}) is outside the {display} display")
                    })?;
                    actions.push(Action::Input(vec![
                        json!({"type":"abs","data":{"axis":"x","value":px}}),
                        json!({"type":"abs","data":{"axis":"y","value":py}}),
                    ]));
                }
                Step::Move { x, y } => {
                    ensure!(
                        display.contains(u32::from(x), u32::from(y)),
                        "DAWN_SCRIPT_POSITION: ({x}, {y}) is outside the {display} display"
                    );
                    if position.is_none() {
                        ensure!(!held.contains(&true), "DAWN_SCRIPT_POSITION_BEFORE_DRAG");
                        actions.push(movement(-16_000, -16_000));
                    }
                    let (px, py) = position.unwrap_or((0, 0));
                    actions.push(movement(
                        i32::from(x) - i32::from(px),
                        i32::from(y) - i32::from(py),
                    ));
                    position = Some((x, y));
                }
                Step::Button { button, down } => {
                    let (index, name) = match button {
                        Button::Left => (0, "left"),
                        Button::Middle => (1, "middle"),
                        Button::Right => (2, "right"),
                    };
                    ensure!(held[index] != down, "DAWN_SCRIPT_BUTTON_TRANSITION");
                    held[index] = down;
                    actions.push(Action::Input(vec![
                        json!({"type":"btn","data":{"down":down,"button":name}}),
                    ]));
                }
                Step::Wheel { ticks } => {
                    ensure!(
                        ticks != 0 && ticks.unsigned_abs() <= 32,
                        "DAWN_SCRIPT_WHEEL_LIMIT"
                    );
                    let button = if ticks > 0 { "wheel-up" } else { "wheel-down" };
                    for _ in 0..ticks.unsigned_abs() {
                        actions.push(Action::Input(vec![
                            json!({"type":"btn","data":{"down":true,"button":button}}),
                        ]));
                    }
                }
                Step::Wait { ms } => {
                    wait_ms += u64::from(ms);
                    actions.push(Action::Wait(ms));
                }
                Step::Capture { count, interval_ms } => {
                    ensure!(
                        (1..=32).contains(&count) && (count > 1 || interval_ms == 0),
                        "DAWN_SCRIPT_CAPTURE"
                    );
                    frames += count;
                    ensure!(frames <= 32, "DAWN_SCRIPT_FRAME_LIMIT");
                    for i in 0..count {
                        if i > 0 {
                            actions.push(Action::Wait(interval_ms));
                            wait_ms += u64::from(interval_ms);
                        }
                        actions.push(Action::Capture);
                    }
                }
            }
            ensure!(
                wait_ms <= 90_000 && actions.len() <= 8192,
                "DAWN_SCRIPT_BUDGET"
            );
        }
        ensure!(
            !held.contains(&true) && frames > 0,
            "DAWN_SCRIPT_INCOMPLETE"
        );
        Ok(Self {
            measure_motion: script.measure_motion,
            actions,
            digest: hex::encode(Sha256::digest(bytes)),
            frames,
            display,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dawn_script_orders_actions_and_bounds_the_whole_schedule() {
        let p = Program::parse(br#"{"version":1,"steps":[{"op":"move","x":10,"y":20},{"op":"button","button":"left","down":true},{"op":"move","x":18,"y":12},{"op":"button","button":"left","down":false},{"op":"text","text":"A|1"},{"op":"key","chord":["ctrl","u"]},{"op":"capture","count":2,"interval_ms":100}]}"#).unwrap();
        assert_eq!(p.frames, 2);
        assert!(
            matches!(&p.actions[3],Action::Input(e) if e[0]["data"]["value"] == 8 && e[1]["data"]["value"] == -8)
        );
        assert!(matches!(p.actions[p.actions.len() - 2], Action::Wait(100)));
        for step in [
            r#"{"op":"wheel","ticks":33}"#,
            r#"{"op":"move","x":1280,"y":0}"#,
            r#"{"op":"button","button":"left","down":true}"#,
            r#"{"op":"capture","count":32,"interval_ms":3000}"#,
            r#"{"op":"key","chord":["ctrl","ctrl"]}"#,
            r#"{"op":"text","text":"日本語"}"#,
            r#"{"op":"wait","ms":0,"execute":"quit"}"#,
        ] {
            let script = format!(
                r#"{{"version":1,"steps":[{step},{{"op":"capture","count":1,"interval_ms":0}}]}}"#
            );
            assert!(Program::parse(script.as_bytes()).is_err(), "{step}");
        }
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;
    const MOVES: &[u8] = br#"{"version":1,"steps":[{"op":"move","x":0,"y":0},{"op":"move","x":640,"y":360},{"op":"move","x":1279,"y":719},{"op":"capture","count":1,"interval_ms":0}]}"#;
    fn inputs(program: &Program) -> Vec<Value> {
        program
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::Input(events) => Some(Value::Array(events.clone())),
                _ => None,
            })
            .collect()
    }
    fn far(x: u32, y: u32) -> Vec<u8> {
        format!(r#"{{"version":1,"steps":[{{"op":"move","x":{x},"y":{y}}},{{"op":"capture","count":1,"interval_ms":0}}]}}"#).into_bytes()
    }

    /// The exact values the fixed `x*32767/1279`, `y*32767/719` conversion sent.
    #[test]
    fn the_default_display_sends_the_same_absolute_and_relative_events_as_before() {
        let absolute = Program::parse_device(MOVES, true, DisplaySize::DEFAULT).unwrap();
        assert_eq!(
            inputs(&absolute),
            [(0u32, 0u32), (640, 360), (1279, 719)].map(|(x, y)| json!([
                {"type":"abs","data":{"axis":"x","value":x * 32767 / 1279}},
                {"type":"abs","data":{"axis":"y","value":y * 32767 / 719}},
            ]))
        );
        assert_eq!(inputs(&absolute)[1][0]["data"]["value"], 16396);
        assert_eq!(inputs(&absolute)[1][1]["data"]["value"], 16406);
        let relative = Program::parse(MOVES).unwrap();
        assert_eq!(relative.display, DisplaySize::DEFAULT);
        assert_eq!(inputs(&relative).len(), 4);
        assert_eq!(
            Program::fixed_shared(DisplaySize::DEFAULT).unwrap().digest,
            hex::encode(Sha256::digest(include_bytes!(
                "../../fixtures/dawn/shared-pages.json"
            )))
        );
    }

    #[test]
    fn positions_are_pixels_of_the_display_the_guest_runs_at() {
        let large = DisplaySize::new(1920, 1080).unwrap();
        let program = Program::parse_device(&far(1919, 1079), true, large).unwrap();
        assert_eq!(program.display, large);
        assert_eq!(
            inputs(&program),
            [json!([
                {"type":"abs","data":{"axis":"x","value":32767}},
                {"type":"abs","data":{"axis":"y","value":32767}},
            ])]
        );
        let centre = Program::parse_device(&far(960, 540), true, large).unwrap();
        assert_eq!(inputs(&centre)[0][0]["data"]["value"], 960 * 32767 / 1919);
        assert_eq!(inputs(&centre)[0][1]["data"]["value"], 540 * 32767 / 1079);
        for absolute in [false, true] {
            assert!(Program::parse_device(&far(1600, 900), absolute, large).is_ok());
            let error = Program::parse_device(&far(1600, 900), absolute, DisplaySize::DEFAULT)
                .err()
                .unwrap()
                .to_string();
            assert_eq!(
                error,
                "DAWN_SCRIPT_POSITION: (1600, 900) is outside the 1280x720 display"
            );
            assert!(Program::parse_device(&far(1920, 0), absolute, large).is_err());
            assert!(Program::parse_device(&far(0, 1080), absolute, large).is_err());
        }
    }
}
