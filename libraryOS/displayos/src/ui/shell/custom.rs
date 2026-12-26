//! Panels the user defines in the composition's text.
//!
//! A custom panel is a card with a title, up to eight labeled values read
//! from the running system, an optional header tag and an optional history
//! chart:
//!
//! ```text
//! custom.memory = Memory | Faults: page_faults | Caps: caps | chart: frame_time | tag: processes processes
//! ```
//!
//! What a value or a chart shows is one of the named sources below, and a
//! text that names anything else is refused.
//!
//! A value that only counts up can be shown by what it grew by per second:
//! `/s` behind its name, as in `New faults: page_faults/s` (`rates.rs`).
//!
//! A panel may also name a program, a WebAssembly module in the shell's file
//! system that computes up to eight numbers from the system's values every
//! sample; the panel shows them as `out0` to `out7`:
//!
//! ```text
//! custom.load = Load | program: ratio.hex | Faults/proc: out0 | Caps/proc: out1
//! ```
//!
//! This module only describes panels. Loading and running programs is the
//! caller's part; the renderer reads their outputs from the snapshot.

extern crate alloc;

use core::fmt;

use super::format::{self, ShellText};
use super::programs::ShellCodeV1;
use super::snapshot::{
    SHELL_PROGRAM_OUTPUTS, SHELL_TOTALS, ShellProgramStateV1, ShellProgramV1, ShellSnapshotV1,
};

pub use super::snapshot::SHELL_CUSTOM_PANELS;
/// How many values one custom panel can show.
pub const SHELL_CUSTOM_VALUES: usize = 8;

const NAME_CAPACITY: usize = 24;
pub(super) const ID_MAX: usize = 12;
pub(super) const TITLE_MAX: usize = 24;
pub(super) const LABEL_MAX: usize = 14;
const FILE_MAX: usize = 24;
const VALUES_PER_ROW: usize = 4;
/// Behind the name of a total: what it grew by per second.
pub(super) const PER_SECOND: &str = "/s";

/// A short text the user chose: a panel id, a title or a label.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellNameV1 {
    len: u8,
    bytes: [u8; NAME_CAPACITY],
}

impl ShellNameV1 {
    /// The bytes a name can have.
    pub const MAX: usize = NAME_CAPACITY;
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; NAME_CAPACITY],
    };

    /// `None` unless `s` is 1 to `max` bytes of printable UTF-8 and holds
    /// none of the characters that separate things in the text form.
    pub(super) fn new(s: &str, max: usize) -> Option<Self> {
        let fits = !s.is_empty() && s.len() <= max.min(NAME_CAPACITY);
        let plain = s
            .chars()
            .all(|ch| !ch.is_control() && !matches!(ch, '|' | ':' | '#'));
        if !fits || !plain || s.trim() != s {
            return None;
        }
        let mut out = Self::EMPTY;
        out.bytes[..s.len()].copy_from_slice(s.as_bytes());
        out.len = s.len() as u8;
        Some(out)
    }

    /// A name for something the shell lists; `None` for a text a name can
    /// not hold.
    pub fn titled(s: &str) -> Option<Self> {
        Self::new(s, NAME_CAPACITY)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl fmt::Debug for ShellNameV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// A number of the running system that a custom panel can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellValueSourceV1 {
    Uptime,
    Fps,
    FrameTime,
    RefreshTime,
    InputDevices,
    PageFaults,
    Processes,
    Running,
    Caps,
    LeasesActive,
    LeasesRevoking,
    LeasesRevoked,
    Doorbells,
    WaylandClients,
    WaylandSurfaces,
    WaylandToplevels,
    Windows,
    SchedulerRate,
    PreemptRate,
    DoorbellRate,
    /// Output `0..SHELL_PROGRAM_OUTPUTS` of the panel's program.
    Program(u8),
}

const PROGRAM_OUTPUT_NAMES: [&str; SHELL_PROGRAM_OUTPUTS] = [
    "out0", "out1", "out2", "out3", "out4", "out5", "out6", "out7",
];

impl ShellValueSourceV1 {
    /// The values of the system, in the order of the ids a program reads
    /// them by. New values are added at the end, so an id keeps its meaning.
    pub const ALL: [Self; 20] = [
        Self::Uptime,
        Self::Fps,
        Self::FrameTime,
        Self::RefreshTime,
        Self::InputDevices,
        Self::PageFaults,
        Self::Processes,
        Self::Running,
        Self::Caps,
        Self::LeasesActive,
        Self::LeasesRevoking,
        Self::LeasesRevoked,
        Self::Doorbells,
        Self::WaylandClients,
        Self::WaylandSurfaces,
        Self::WaylandToplevels,
        Self::Windows,
        Self::SchedulerRate,
        Self::PreemptRate,
        Self::DoorbellRate,
    ];

    /// The values that only count up, in the order of
    /// `ShellSnapshotV1::rates`: each can be shown with `/s` behind its name.
    /// A new one is a line here; the feed measures all of them alike.
    pub const TOTALS: [Self; SHELL_TOTALS] = [Self::PageFaults, Self::Doorbells];

    /// Where this value stands in `TOTALS`; `None` for one that is no total.
    pub fn total(self) -> Option<usize> {
        Self::TOTALS.into_iter().position(|total| total == self)
    }

    /// Whether this machine measures it. Those it does not are kept for the
    /// ids programs read values by.
    pub const fn is_measured(self) -> bool {
        !matches!(
            self,
            Self::Running | Self::SchedulerRate | Self::PreemptRate
        )
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Uptime => "uptime",
            Self::Fps => "fps",
            Self::FrameTime => "frame_time",
            Self::RefreshTime => "refresh_time",
            Self::InputDevices => "input_devices",
            Self::PageFaults => "page_faults",
            Self::Processes => "processes",
            Self::Running => "running",
            Self::Caps => "caps",
            Self::LeasesActive => "leases_active",
            Self::LeasesRevoking => "leases_revoking",
            Self::LeasesRevoked => "leases_revoked",
            Self::Doorbells => "doorbells",
            Self::WaylandClients => "wayland_clients",
            Self::WaylandSurfaces => "wayland_surfaces",
            Self::WaylandToplevels => "wayland_toplevels",
            Self::Windows => "windows",
            Self::SchedulerRate => "scheduler_rate",
            Self::PreemptRate => "preempt_rate",
            Self::DoorbellRate => "doorbell_rate",
            Self::Program(output) => {
                let output = output as usize;
                PROGRAM_OUTPUT_NAMES[if output < SHELL_PROGRAM_OUTPUTS {
                    output
                } else {
                    SHELL_PROGRAM_OUTPUTS - 1
                }]
            }
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|source| source.name() == name)
            .or_else(|| {
                PROGRAM_OUTPUT_NAMES
                    .iter()
                    .position(|output| *output == name)
                    .map(|output| Self::Program(output as u8))
            })
    }

    /// The program output this source stands for, if it is one.
    pub const fn program_output(self) -> Option<usize> {
        match self {
            Self::Program(output) if (output as usize) < SHELL_PROGRAM_OUTPUTS => {
                Some(output as usize)
            }
            _ => None,
        }
    }

    /// The value as a plain number, the way a program reads it: times in
    /// milliseconds (`uptime`) or microseconds (`frame_time`,
    /// `refresh_time`), rates per second, everything else a count. A program
    /// output has no such number and reads 0.
    pub fn raw(self, s: &ShellSnapshotV1) -> i64 {
        let last = |series: &[u16]| series.last().map_or(0, |v| i64::from(*v));
        let clamp = |v: u64| v.min(i64::MAX as u64) as i64;
        match self {
            Self::Uptime => clamp(s.since_boot_ms()),
            Self::Fps => i64::from(s.fps),
            Self::FrameTime => i64::from(s.frame_us),
            Self::RefreshTime => i64::from(s.refresh_us),
            Self::InputDevices => i64::from(s.input_devices),
            Self::PageFaults => clamp(s.page_faults),
            Self::Processes => i64::from(s.process_count),
            // Kept for the ids programs read values by. This machine does
            // not count what runs, what the scheduler decides or what it
            // preempts: these read 0 here and "--" on a panel.
            Self::Running | Self::SchedulerRate | Self::PreemptRate => 0,
            Self::Caps => i64::from(s.caps_total),
            Self::LeasesActive => i64::from(s.lease_active),
            Self::LeasesRevoking => i64::from(s.lease_revoking),
            Self::LeasesRevoked => i64::from(s.lease_revoked),
            Self::Doorbells => clamp(s.doorbell_total),
            Self::WaylandClients => i64::from(s.wayland_clients),
            Self::WaylandSurfaces => i64::from(s.wayland_surfaces),
            Self::WaylandToplevels => i64::from(s.wayland_toplevels),
            Self::Windows => i64::from(super::views::open_count(s)),
            Self::DoorbellRate => last(s.history(&s.doorbells_per_s)),
            Self::Program(_) => 0,
        }
    }

    /// The value as a panel prints it, and its unit. Before the first
    /// sample there is nothing true to show, so it reads "--"; so does a
    /// program output while `program` has none.
    pub(super) fn read(
        self,
        s: &ShellSnapshotV1,
        program: &ShellProgramV1,
    ) -> (ShellText, &'static str) {
        // A completed panel sample has its own source. Built-in metrics
        // still require a live system snapshot.
        if !s.live && self.program_output().is_none() {
            return (format::plain("--"), "");
        }
        let count = |v: u64| (format::compact(v), "");
        let lease = |v: u32| {
            if s.lease_known {
                count(u64::from(v))
            } else {
                (format::plain("--"), "")
            }
        };
        let rate = |series: &[u16]| match series.last() {
            Some(v) => (format::text(format_args!("{v}")), "/s"),
            None => (format::plain("--"), ""),
        };
        match self {
            Self::Uptime => (format::uptime(s.since_boot_ms()), ""),
            Self::Fps => (format::text(format_args!("{}", s.fps)), "fps"),
            Self::FrameTime => format::duration_us(s.frame_us),
            Self::RefreshTime => format::duration_us(s.refresh_us),
            Self::InputDevices => count(u64::from(s.input_devices)),
            Self::PageFaults => count(s.page_faults),
            Self::Processes => count(u64::from(s.process_count)),
            // Nothing measures these (see `raw`).
            Self::Running | Self::SchedulerRate | Self::PreemptRate => (format::plain("--"), ""),
            Self::Caps => count(u64::from(s.caps_total)),
            Self::LeasesActive => lease(s.lease_active),
            Self::LeasesRevoking => lease(s.lease_revoking),
            Self::LeasesRevoked => lease(s.lease_revoked),
            Self::Doorbells => count(s.doorbell_total),
            Self::WaylandClients => count(u64::from(s.wayland_clients)),
            Self::WaylandSurfaces => count(u64::from(s.wayland_surfaces)),
            Self::WaylandToplevels => count(u64::from(s.wayland_toplevels)),
            Self::Windows => count(u64::from(super::views::open_count(s))),
            Self::DoorbellRate => rate(s.history(&s.doorbells_per_s)),
            Self::Program(_) => match (self.program_output(), program.state) {
                (Some(output), ShellProgramStateV1::Ok) => {
                    (format::compact_signed(program.values[output]), "")
                }
                _ => (format::plain("--"), ""),
            },
        }
    }
}

/// A history of the running system that a custom panel can chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSeriesSourceV1 {
    SchedulerRate,
    PreemptRate,
    DoorbellRate,
    FrameTime,
}

impl ShellSeriesSourceV1 {
    pub const ALL: [Self; 4] = [
        Self::SchedulerRate,
        Self::PreemptRate,
        Self::DoorbellRate,
        Self::FrameTime,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::SchedulerRate => "scheduler_rate",
            Self::PreemptRate => "preempt_rate",
            Self::DoorbellRate => "doorbell_rate",
            Self::FrameTime => "frame_time",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.name() == name)
    }

    /// The samples so far, oldest first.
    pub(super) fn read(self, s: &ShellSnapshotV1) -> &[u16] {
        match self {
            // Not measured here: no samples, so the chart stays empty.
            Self::SchedulerRate | Self::PreemptRate => &[],
            Self::DoorbellRate => s.history(&s.doorbells_per_s),
            Self::FrameTime => s.history(&s.frame_us_hist),
        }
    }
}

/// One labeled value of a custom panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellCustomValueV1 {
    pub label: ShellNameV1,
    pub source: ShellValueSourceV1,
    /// Shows what `source`, one of `ShellValueSourceV1::TOTALS`, grew by per
    /// second instead of the total itself.
    pub per_second: bool,
}

impl ShellCustomValueV1 {
    const EMPTY: Self = Self {
        label: ShellNameV1::EMPTY,
        source: ShellValueSourceV1::Uptime,
        per_second: false,
    };

    /// Reads what to show: the name of a value, or of a total with `/s`.
    fn parse(label: ShellNameV1, shown: &str) -> Result<Self, &'static str> {
        let (name, per_second) = match shown.strip_suffix(PER_SECOND) {
            Some(name) => (name, true),
            None => (shown, false),
        };
        let source = ShellValueSourceV1::from_name(name).ok_or(NO_SUCH_VALUE)?;
        if per_second && source.total().is_none() {
            return Err(NO_TOTAL);
        }
        Ok(Self {
            label,
            source,
            per_second,
        })
    }

    fn write_shown(&self, out: &mut impl fmt::Write) -> fmt::Result {
        out.write_str(self.source.name())?;
        if self.per_second {
            out.write_str(PER_SECOND)?;
        }
        Ok(())
    }

    /// The value as a panel prints it, and its unit. A rate reads "--" until
    /// there are two readings of its total to compare.
    pub(super) fn read(
        &self,
        s: &ShellSnapshotV1,
        program: &ShellProgramV1,
    ) -> (ShellText, &'static str) {
        if !self.per_second {
            return self.source.read(s, program);
        }
        let rate = self.source.total().and_then(|at| s.rates[at]);
        match rate.filter(|_| s.live) {
            Some(rate) => (format::compact(rate), PER_SECOND),
            None => (format::plain("--"), ""),
        }
    }
}

/// A panel the user defined. An empty `id` means the slot is free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellCustomPanelV1 {
    pub id: ShellNameV1,
    pub title: ShellNameV1,
    value_count: u8,
    values: [ShellCustomValueV1; SHELL_CUSTOM_VALUES],
    pub chart: Option<ShellSeriesSourceV1>,
    /// Shown at the right end of the header: the value, then the label.
    pub tag: Option<ShellCustomValueV1>,
    /// File of the program whose outputs the panel shows as `out0` to
    /// `out7`; empty for a panel without one.
    pub program: ShellNameV1,
    /// Which content of that file the panel runs. Not part of the
    /// definition's text: it is set where the panel takes effect.
    pub code: ShellCodeV1,
}

impl ShellCustomPanelV1 {
    pub const EMPTY: Self = Self {
        id: ShellNameV1::EMPTY,
        title: ShellNameV1::EMPTY,
        value_count: 0,
        values: [ShellCustomValueV1::EMPTY; SHELL_CUSTOM_VALUES],
        chart: None,
        tag: None,
        program: ShellNameV1::EMPTY,
        code: ShellCodeV1::NONE,
    };

    pub const fn is_defined(&self) -> bool {
        !self.id.is_empty()
    }

    pub fn values(&self) -> &[ShellCustomValueV1] {
        &self.values[..(self.value_count as usize).min(SHELL_CUSTOM_VALUES)]
    }

    /// Which program outputs the panel shows.
    pub fn wanted_outputs(&self) -> [bool; SHELL_PROGRAM_OUTPUTS] {
        let mut wanted = [false; SHELL_PROGRAM_OUTPUTS];
        let shown = self.values().iter().chain(self.tag.iter());
        for output in shown.filter_map(|value| value.source.program_output()) {
            wanted[output] = true;
        }
        wanted
    }

    /// Rows the values take; the values spread evenly over them.
    pub(super) fn rows(&self) -> usize {
        self.values().len().div_ceil(VALUES_PER_ROW)
    }

    /// Values per row.
    pub(super) fn columns(&self) -> usize {
        self.values().len().div_ceil(self.rows().max(1)).max(1)
    }
}

/// Refusals whose words say what is wrong and not yet what to do: the guide
/// of a program that asks (`guide.rs`) goes on from the same words.
pub(super) const NO_SUCH_VALUE: &str = "知らない値の名前です。shell sources が並べます";
pub(super) const NO_TOTAL: &str = "/s は数が増えていく値にだけ付きます。shell sources が並べます";
pub(super) const NO_SUCH_SERIES: &str = "知らない履歴の名前です。shell sources が並べます";
pub(super) const NO_PROGRAM: &str = "out0〜out7 には program: ファイル が要ります";

fn id_is_valid(id: &str) -> bool {
    let mut bytes = id.bytes();
    let first = bytes.next().is_some_and(|b| b.is_ascii_lowercase());
    first
        && id.len() <= ID_MAX
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Reads the definition of the custom panel `id` from the right-hand side of
/// its `custom.<id> = ...` line. Anything it cannot read is an error.
pub fn parse_shell_custom_panel(id: &str, text: &str) -> Result<ShellCustomPanelV1, &'static str> {
    if !id_is_valid(id) {
        return Err("id は英小文字で始まる 12 文字までで、英小文字・数字・_ が使えます");
    }
    let mut panel = ShellCustomPanelV1::EMPTY;
    panel.id = ShellNameV1::new(id, ID_MAX).ok_or("id は 12 文字までです")?;
    let mut parts = text.split('|').map(str::trim);
    panel.title = parts
        .next()
        .and_then(|title| ShellNameV1::new(title, TITLE_MAX))
        .ok_or("題名は 1〜24 バイト（日本語なら 8 文字まで）で、| : # は使えません")?;
    for part in parts {
        let (key, rest) = part.split_once(':').ok_or(
            "項目は「ラベル: 値」「chart: 履歴」「tag: 値 文言」「program: ファイル」のどれかです",
        )?;
        let (key, rest) = (key.trim(), rest.trim());
        match key {
            "chart" => {
                if panel.chart.is_some() {
                    return Err("chart は 1 つまでです");
                }
                panel.chart = Some(ShellSeriesSourceV1::from_name(rest).ok_or(NO_SUCH_SERIES)?);
            }
            "program" => {
                if !panel.program.is_empty() {
                    return Err("program は 1 つまでです");
                }
                let plain = rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
                panel.program = ShellNameV1::new(rest, FILE_MAX)
                    .filter(|_| plain)
                    .ok_or("プログラムのファイル名は 1〜24 文字の英数字と _ . - です")?;
            }
            "tag" => {
                if panel.tag.is_some() {
                    return Err("tag は 1 つまでです");
                }
                let (source, label) = match rest.split_once(char::is_whitespace) {
                    Some((source, label)) => (source, label.trim()),
                    None => (rest, ""),
                };
                let label = if label.is_empty() {
                    ShellNameV1::EMPTY
                } else {
                    ShellNameV1::new(label, LABEL_MAX).ok_or(
                        "tag の文言は 14 バイト（日本語なら 4 文字）までで、| : # は使えません",
                    )?
                };
                panel.tag = Some(ShellCustomValueV1::parse(label, source)?);
            }
            _ => {
                let at = panel.value_count as usize;
                if at >= SHELL_CUSTOM_VALUES {
                    return Err("値は 8 つまでです");
                }
                let label = ShellNameV1::new(key, LABEL_MAX).ok_or(
                    "ラベルは 1〜14 バイト（日本語なら 4 文字まで）で、| : # は使えません",
                )?;
                panel.values[at] = ShellCustomValueV1::parse(label, rest)?;
                panel.value_count += 1;
            }
        }
    }
    if panel.value_count == 0 && panel.chart.is_none() {
        return Err("値か chart が 1 つは要ります");
    }
    if panel.program.is_empty() && panel.wanted_outputs().contains(&true) {
        return Err(NO_PROGRAM);
    }
    Ok(panel)
}

/// Writes the right-hand side of a custom panel's line;
/// `parse_shell_custom_panel` reads it back to the same value.
pub fn write_shell_custom_panel(
    panel: &ShellCustomPanelV1,
    out: &mut impl fmt::Write,
) -> fmt::Result {
    out.write_str(panel.title.as_str())?;
    if !panel.program.is_empty() {
        write!(out, " | program: {}", panel.program.as_str())?;
    }
    for value in panel.values() {
        write!(out, " | {}: ", value.label.as_str())?;
        value.write_shown(out)?;
    }
    if let Some(chart) = panel.chart {
        write!(out, " | chart: {}", chart.name())?;
    }
    if let Some(tag) = panel.tag {
        out.write_str(" | tag: ")?;
        tag.write_shown(out)?;
        if !tag.label.is_empty() {
            write!(out, " {}", tag.label.as_str())?;
        }
    }
    Ok(())
}

/// The module in a program file: the file itself when it is a WebAssembly
/// binary, otherwise its text read as hexadecimal digits (white space is
/// skipped), which is how a module can be typed into the shell's file
/// system. `None` when it is neither.
pub fn shell_program_module(file: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    let mut module = alloc::vec::Vec::new();
    if file.starts_with(b"\0asm") {
        module.try_reserve_exact(file.len()).ok()?;
        module.extend_from_slice(file);
        return Some(module);
    }
    module.try_reserve_exact(file.len() / 2).ok()?;
    let mut high = None;
    for byte in file.iter().filter(|b| !b.is_ascii_whitespace()) {
        let digit = (*byte as char).to_digit(16)? as u8;
        match high.take() {
            Some(high) => module.push(high << 4 | digit),
            None => high = Some(digit),
        }
    }
    (high.is_none() && module.starts_with(b"\0asm")).then_some(module)
}
