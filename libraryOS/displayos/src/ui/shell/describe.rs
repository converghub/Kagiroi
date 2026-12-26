//! `shell sources --json`: what a custom panel can show and how it is
//! written, for a program to read in one go.
//!
//! The names, the limits and the panels there are now all come from what the
//! shell itself goes by, so what this says is what `shell custom try` takes.

extern crate alloc;

use alloc::string::String;
use core::fmt::{self, Write as _};

use super::config::{ShellConfigV1, ShellPanelKindV1};
use super::custom::{
    ID_MAX, LABEL_MAX, SHELL_CUSTOM_PANELS, SHELL_CUSTOM_VALUES, ShellCustomPanelV1,
    ShellCustomValueV1, ShellSeriesSourceV1, ShellValueSourceV1, TITLE_MAX,
    write_shell_custom_panel,
};
use super::guide::state;
use super::programs::{
    SHELL_PROGRAM_FUEL, SHELL_PROGRAM_MEMORY_MAX, SHELL_PROGRAM_MODULE_MAX, SHELL_PROGRAM_SAVED_MAX,
};
use super::settings_file::quoted;
use super::snapshot::{
    SHELL_PROGRAM_OUTPUTS, ShellProgramStateV1, ShellProgramV1, ShellSnapshotV1,
};

/// The unit a program reads each value of `ShellValueSourceV1::ALL` in, and
/// what the value is.
pub(super) const VALUES: [(&str, &str); ShellValueSourceV1::ALL.len()] = [
    ("ms", "起動してからの時間"),
    ("/s", "1 秒に出したフレーム"),
    ("us", "1 フレームを描く時間"),
    ("us", "画面を出し直す間隔"),
    ("", "入力装置の数"),
    ("", "ページフォールトの累計"),
    ("", "プロセスの数"),
    ("", "実行中のプロセスの数"),
    ("", "ケーパビリティの数"),
    ("", "使われているリースの数"),
    ("", "取り消している最中のリースの数"),
    ("", "取り消したリースの数"),
    ("", "ドアベルの累計"),
    ("", "Wayland のクライアントの数"),
    ("", "Wayland のサーフェスの数"),
    ("", "Wayland の窓の数"),
    ("", "開いている窓の数"),
    ("/s", "スケジューラの判断"),
    ("/s", "横取りの回数"),
    ("/s", "ドアベルの回数"),
];

const FORM: &str = "<title> | <label>: <value> | <label>: <total>/s | program: <file> | chart: <series> | tag: <value> <label>";
pub(super) const EXAMPLES: [&str; 2] = [
    "Memory | Faults: page_faults | New: page_faults/s | chart: frame_time",
    "Load | program: ratio.hex | Faults/proc: out0 | tag: processes procs",
];
/// The same for a program of the guest, with the tool it asks with.
const ASKER_COMMANDS: [(&str, &str); 4] = [
    ("guide", "kagiroi-panel guide"),
    ("sources", "kagiroi-panel sources"),
    ("result", "kagiroi-panel result [--wait <seconds>]"),
    (
        "try",
        "kagiroi-panel try <id> <definition> [--program <file>]",
    ),
];
const COMMANDS: [(&str, &str); 6] = [
    ("try", "shell custom try <id> <definition>"),
    ("keep", "shell custom keep"),
    ("drop", "shell custom drop"),
    ("back", "shell custom <id> back"),
    ("remove", "shell custom <id> remove"),
    ("save", "shell save"),
];

const fn state_name(state: ShellProgramStateV1) -> &'static str {
    match state {
        ShellProgramStateV1::Off => "off",
        ShellProgramStateV1::Ok => "ok",
        ShellProgramStateV1::Missing => "missing",
        ShellProgramStateV1::Refused => "refused",
        ShellProgramStateV1::Failed => "failed",
        ShellProgramStateV1::Unavailable => "no-runtime",
    }
}

/// What a custom panel can show, how it is written, and the panels of `cfg`
/// with how they do in `snap`.
pub fn shell_sources_json(cfg: &ShellConfigV1, snap: &ShellSnapshotV1) -> String {
    let mut out = String::new();
    let _ = write_sources(cfg, snap, &COMMANDS, &mut out);
    out
}

/// [`shell_sources_json`] for a program that may ask for panels: how it asks,
/// what it may not, and what became of the panel it showed last (`last`: the
/// id, and how it stands).
pub(super) fn shell_sources_for_asker(
    cfg: &ShellConfigV1,
    snap: &ShellSnapshotV1,
    last: Option<(&str, &str)>,
) -> String {
    use super::requests::{
        SHELL_ASK_EVERY_MS, SHELL_ASKS_MAX, SHELL_TRY_DROPPED_MS, SHELL_TRY_EVERY_MS,
    };
    let mut out = String::new();
    let _ = write_sources(cfg, snap, &ASKER_COMMANDS, &mut out);
    // The last member goes before the closing brace.
    out.truncate(out.trim_end().trim_end_matches('}').trim_end().len());
    let _ = write!(
        out,
        ",\n  \"asking\": {{\"decided_by_person\": [\"keep\", \"drop\", \"save\"], \
\"ms_between_requests\": {SHELL_ASK_EVERY_MS}, \"ms_between_tries\": {SHELL_TRY_EVERY_MS}, \
\"ms_after_dropped\": {SHELL_TRY_DROPPED_MS}, \"requests_per_run\": {SHELL_ASKS_MAX}, \"last\": "
    );
    let _ = match last {
        Some((id, state)) => write!(out, "{{\"id\": \"{id}\", \"state\": \"{state}\"}}"),
        None => write!(out, "null"),
    };
    out.push_str("}\n}\n");
    out
}

/// How the panel a program showed last did: the panel, how it stands and,
/// while it is on the desktop, its slot; and what the person wants made
/// better about it.
pub(super) fn shell_asked_result(
    snap: &ShellSnapshotV1,
    last: Option<(&ShellCustomPanelV1, &str, Option<usize>)>,
    word: Option<&str>,
) -> String {
    let mut out = String::new();
    let _ = write_result(snap, last, word, &mut out);
    out
}

fn write_result(
    snap: &ShellSnapshotV1,
    last: Option<(&ShellCustomPanelV1, &str, Option<usize>)>,
    word: Option<&str>,
    out: &mut String,
) -> fmt::Result {
    let Some((panel, state, slot)) = last else {
        return write!(out, "{{\"id\": null, \"state\": \"{}\"}}", state::NONE);
    };
    write!(
        out,
        "{{\"id\": \"{}\", \"state\": \"{state}\"",
        panel.id.as_str()
    )?;
    if let Some(word) = word {
        out.push_str(", \"word\": ");
        quoted(out, word)?;
    }
    if let Some(program) = slot.and_then(|slot| snap.programs.get(slot)) {
        let mut shown = |out: &mut String, value: &ShellCustomValueV1| {
            let (now, unit) = value.read(snap, program);
            out.push_str("{\"label\": ");
            quoted(out, value.label.as_str())?;
            write!(
                out,
                ", \"now\": \"{}{}{unit}\"}}",
                now.as_str(),
                unit_gap(unit)
            )
        };
        out.push_str(", \"shows\": [");
        lines(out, panel.values().iter(), &mut shown)?;
        out.push(']');
        if let Some(tag) = &panel.tag {
            out.push_str(", \"tag\": ");
            shown(out, tag)?;
        }
        if !panel.program.is_empty() {
            write!(out, ", \"program\": \"{}\"", state_name(program.state))?;
        }
    }
    out.push('}');
    Ok(())
}

/// What stands between a value and its unit.
pub(super) fn unit_gap(unit: &str) -> &'static str {
    if unit.is_empty() || unit.starts_with('/') {
        ""
    } else {
        " "
    }
}

/// `items`, one a line, between the brackets.
fn lines<T>(
    out: &mut String,
    items: impl Iterator<Item = T>,
    mut write: impl FnMut(&mut String, T) -> fmt::Result,
) -> fmt::Result {
    for (at, item) in items.enumerate() {
        out.push_str(if at == 0 { "\n    " } else { ",\n    " });
        write(out, item)?;
    }
    out.push_str("\n  ");
    Ok(())
}

fn write_sources(
    cfg: &ShellConfigV1,
    snap: &ShellSnapshotV1,
    commands: &[(&str, &str)],
    out: &mut String,
) -> fmt::Result {
    out.push_str("{\n  \"format\": \"kagiroi.dawn.panel-sources.v1\",\n  \"definition\": {");
    let members = [("form", FORM), ("example", EXAMPLES[0])];
    let members = members
        .into_iter()
        .chain([("program_example", EXAMPLES[1])]);
    lines(out, members, |out, (name, text)| {
        quoted(out, name)?;
        out.push_str(": ");
        quoted(out, text)
    })?;
    write!(
        out,
        "}},\n  \"limits\": {{\"panels\": {SHELL_CUSTOM_PANELS}, \"values\": {SHELL_CUSTOM_VALUES}, \
\"title_bytes\": {TITLE_MAX}, \"label_bytes\": {LABEL_MAX}, \"id\": \"[a-z][a-z0-9_]{{0,{}}}\", \
\"not_in_text\": \"|:#\"}},\n  \"commands\": {{",
        ID_MAX - 1
    )?;
    lines(out, commands.iter(), |out, (name, line)| {
        write!(out, "\"{name}\": \"{line}\"")
    })?;
    write!(
        out,
        "}},\n  \"program\": {{\"runs\": {}, \"file\": \"WebAssembly, or its bytes in hexadecimal\", \
\"imports\": \"shell.value: (i32 input) -> i64\", \"exports\": \"panel_value: (i32 output) -> i64\", \
\"outputs\": {SHELL_PROGRAM_OUTPUTS}, \"module_bytes\": {SHELL_PROGRAM_MODULE_MAX}, \
\"saved_module_bytes\": {SHELL_PROGRAM_SAVED_MAX}, \"memory_bytes\": {SHELL_PROGRAM_MEMORY_MAX}, \
\"fuel_per_sample\": {SHELL_PROGRAM_FUEL}}},\n  \"values\": [",
        cfg!(feature = "shell-wasm-panels")
    )?;
    let values = ShellValueSourceV1::ALL.into_iter().zip(VALUES).enumerate();
    lines(out, values, |out, (input, (source, (unit, about)))| {
        let (now, now_unit) = source.read(snap, &ShellProgramV1::OFF);
        let gap = unit_gap(now_unit);
        write!(
            out,
            "{{\"name\": \"{}\", \"about\": \"{about}\", \"per_second\": {}, \"measured\": {}, \
\"now\": \"{}{gap}{now_unit}\", \"input\": {input}, \"input_unit\": \"{unit}\"}}",
            source.name(),
            source.total().is_some(),
            source.is_measured(),
            now.as_str(),
        )
    })?;
    out.push_str("],\n  \"series\": [");
    lines(out, ShellSeriesSourceV1::ALL.into_iter(), |out, series| {
        let name = series.name();
        let measured = ShellValueSourceV1::from_name(name).is_some_and(|s| s.is_measured());
        write!(out, "{{\"name\": \"{name}\", \"measured\": {measured}}}")
    })?;
    out.push_str("],\n  \"panels\": [");
    let panels = cfg
        .custom
        .iter()
        .enumerate()
        .filter(|(_, p)| p.is_defined());
    lines(out, panels, |out, (slot, panel)| {
        let kind = ShellPanelKindV1::Custom(slot as u8);
        let shown = cfg.panels.iter().any(|s| s.kind == kind && s.enabled);
        let mut definition = String::new();
        write_shell_custom_panel(panel, &mut definition)?;
        write!(out, "{{\"id\": \"{}\", \"definition\": ", panel.id.as_str())?;
        quoted(out, &definition)?;
        write!(
            out,
            ", \"on_trial\": {}, \"shown\": {shown}",
            cfg.is_tried(panel.id.as_str())
        )?;
        if !panel.program.is_empty() {
            let state = snap
                .programs
                .get(slot)
                .map_or("off", |p| state_name(p.state));
            write!(out, ", \"program\": \"{state}\"")?;
        }
        out.push('}');
        Ok(())
    })?;
    out.push_str("]\n}\n");
    Ok(())
}
