use crate::qemu::private_qmp::QmpEndpoint;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::io::AsRawFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

pub const QCODE_KEY_DELAY_MS: u64 = 18;
pub const QCODE_ENTER_DELAY_MS: u64 = 18;
const DEFAULT_QMP_BATCHED_LINE_MAX_CHARS: usize = 64;

#[cfg(unix)]
fn poll_qmp_unix(fd: std::os::fd::RawFd, events: i16, wait: Duration) -> io::Result<bool> {
    // poll has millisecond resolution. Preserve the absolute deadline in the
    // caller; never reset it after a partial read, write or interrupted poll.
    let millis = wait.as_nanos().div_ceil(1_000_000);
    let millis = i32::try_from(millis)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "QMP poll duration overflow"))?;
    let mut descriptor = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut descriptor, 1, millis) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if descriptor.revents & libc::POLLNVAL != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "QMP poll descriptor invalid",
        ));
    }
    Ok(result > 0 && descriptor.revents & (events | libc::POLLHUP | libc::POLLERR) != 0)
}

#[cfg(unix)]
fn write_qmp_unix_until(
    stream: &mut UnixStream,
    bytes: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut offset = 0;
    while offset != bytes.len() {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "QMP Unix write deadline exceeded",
            ));
        }
        match stream.write(&bytes[offset..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "QMP Unix peer closed during write",
                ));
            }
            Ok(written) => offset += written,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                match poll_qmp_unix(
                    stream.as_raw_fd(),
                    libc::POLLOUT,
                    deadline.duration_since(now).min(Duration::from_millis(250)),
                ) {
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                    Err(error) => return Err(error),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[derive(Debug)]
struct QmpReadDeadline {
    label: String,
    timeout: Duration,
}

impl std::fmt::Display for QmpReadDeadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} を {:?} 待機しましたが受信できませんでした",
            self.label, self.timeout
        )
    }
}
impl std::error::Error for QmpReadDeadline {}

static LOGGED_CONSOLE_BACKENDS: AtomicBool = AtomicBool::new(false);
static LOGGED_INPUT_BINDINGS: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputEventFamily {
    Key,
    Pointer,
    Mixed,
    Unknown,
}

fn qom_path_leaf(value: &str) -> &str {
    value
        .rsplit('/')
        .find(|part| !part.trim().is_empty())
        .unwrap_or(value)
}

fn normalize_qmp_device(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let leaf = qom_path_leaf(trimmed).trim();
    if leaf.is_empty() {
        return None;
    }
    let mut name = leaf.to_string();
    if let Some(stripped) = name.strip_suffix(".device") {
        name = stripped.to_string();
    }
    let lowered = name.to_ascii_lowercase();
    if lowered == "none" || lowered == "auto" || lowered == "default" {
        return None;
    }
    Some(name)
}

fn env_truthy(key: &str) -> Option<bool> {
    std::env::var(key).ok().map(|v| {
        let v = v.trim().to_ascii_lowercase();
        v == "1" || v == "on" || v == "true" || v == "yes"
    })
}

fn qmp_risky_probe_allowed() -> bool {
    let allow = env_truthy("KAGIROI_QMP_INPUT_PROBE_RISKY").unwrap_or(false);
    if !allow {
        return false;
    }
    if let Ok(raw) = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY") {
        let v = raw.trim().to_ascii_lowercase();
        if v.is_empty() || v == "none" || v == "off" {
            return false;
        }
    }
    true
}

fn classify_input_event_family(events: &[Value]) -> InputEventFamily {
    let mut saw_key = false;
    let mut saw_pointer = false;
    for event in events {
        let Some(kind) = event.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        match kind {
            "key" => saw_key = true,
            "btn" | "rel" | "abs" => saw_pointer = true,
            _ => {}
        }
    }
    match (saw_key, saw_pointer) {
        (true, false) => InputEventFamily::Key,
        (false, true) => InputEventFamily::Pointer,
        (true, true) => InputEventFamily::Mixed,
        (false, false) => InputEventFamily::Unknown,
    }
}

fn env_input_device_for_family(family: InputEventFamily) -> Option<String> {
    let key = match family {
        InputEventFamily::Key => "KAGIROI_QMP_INPUT_DEVICE_KEY",
        InputEventFamily::Pointer => "KAGIROI_QMP_INPUT_DEVICE_POINTER",
        InputEventFamily::Mixed | InputEventFamily::Unknown => "KAGIROI_QMP_INPUT_DEVICE",
    };
    std::env::var(key)
        .ok()
        .and_then(normalize_qmp_device)
        .or_else(|| {
            std::env::var("KAGIROI_QMP_INPUT_DEVICE")
                .ok()
                .and_then(normalize_qmp_device)
        })
}

fn env_input_display_device() -> Option<String> {
    std::env::var("KAGIROI_QEMU_INPUT_DISPLAY")
        .ok()
        .and_then(normalize_qmp_device)
}

fn input_send_event_has_explicit_target(arguments: &Value) -> bool {
    arguments
        .get("device")
        .and_then(|v| v.as_str())
        .and_then(|v| normalize_qmp_device(v.to_string()))
        .is_some()
        || arguments.get("head").and_then(|v| v.as_u64()).is_some()
}

fn qmp_keyboard_device_target_allowed() -> bool {
    env_truthy("KAGIROI_QMP_ALLOW_KEYBOARD_DEVICE_TARGET").unwrap_or(false)
}

fn is_keyboard_device_target(device_name: &str) -> bool {
    let lowered = qom_path_leaf(device_name).to_ascii_lowercase();
    lowered.contains("virtio-kbd")
        || lowered.contains("virtio-keyboard")
        || lowered.contains("usb-kbd")
        || lowered.contains("usbkbd")
        || lowered.contains("keyboard")
        || lowered.contains("kbd")
}

fn risky_keyboard_input_target(arguments: &Value) -> Option<String> {
    let events = arguments.get("events")?.as_array()?;
    if classify_input_event_family(events) != InputEventFamily::Key {
        return None;
    }
    let device = arguments
        .get("device")
        .and_then(|v| v.as_str())
        .and_then(|v| normalize_qmp_device(v.to_string()))?;
    if is_keyboard_device_target(&device) {
        Some(device)
    } else {
        None
    }
}

fn sanitize_input_send_event_arguments(mut arguments: Value) -> Value {
    if qmp_keyboard_device_target_allowed() || risky_keyboard_input_target(&arguments).is_none() {
        return arguments;
    }
    if let Value::Object(ref mut map) = arguments {
        if let Some(device) = map.remove("device") {
            println!(
                "⚠️ QMP keyboard device target suppressed for safety: {}",
                device
            );
        }
        map.remove("head");
    }
    arguments
}

fn should_attach_head_to_device(device_name: &str) -> bool {
    env_input_display_device()
        .as_deref()
        .map(|display| display == device_name)
        .unwrap_or(false)
}

fn keyboard_serial_bridge_enabled() -> bool {
    if std::env::consts::OS != "macos" {
        return false;
    }
    if !env_truthy("KAGIROI_STDIN_BRIDGE").unwrap_or(false) {
        return false;
    }
    std::env::var("KAGIROI_QEMU_ACCEL")
        .ok()
        .map(|v| v.to_ascii_lowercase().contains("hvf"))
        .unwrap_or(false)
}

fn prefer_unbatched_qcode_line() -> bool {
    if std::env::consts::OS != "macos" {
        return false;
    }
    std::env::var("KAGIROI_QEMU_ACCEL")
        .ok()
        .map(|v| v.to_ascii_lowercase().contains("hvf"))
        .unwrap_or(false)
}

fn qmp_batched_line_max_chars() -> usize {
    std::env::var("KAGIROI_QMP_BATCHED_LINE_MAX_CHARS")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_QMP_BATCHED_LINE_MAX_CHARS)
}

/// The device names are fixed in the two Dawn guest configurations.
#[derive(Clone, Copy)]
pub(crate) enum DawnInputDevices {
    Standard,
    VirglMotion,
}

impl DawnInputDevices {
    fn queue(self, keyboard: bool) -> &'static str {
        match (self, keyboard) {
            (Self::Standard, true) => "/machine/peripheral/virtio-kbd0/virtio-backend",
            (Self::Standard, false) => "/machine/peripheral/virtio-mouse0/virtio-backend",
            (Self::VirglMotion, true) => "/machine/peripheral/input-kbd/virtio-backend",
            (Self::VirglMotion, false) => "/machine/peripheral/input-pointer/virtio-backend",
        }
    }
}

fn qmp_line_requires_unbatched_delivery(
    mapped_char_count: usize,
    line_requires_fallback: bool,
    batched_line_max_chars: usize,
) -> bool {
    line_requires_fallback || mapped_char_count > batched_line_max_chars
}

fn serial_bridge_in_path() -> Option<PathBuf> {
    let base = std::env::var("KAGIROI_SERIAL_PIPE_PATH").ok()?;
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(format!("{trimmed}.in")))
}

pub(crate) fn ascii_qcode(ch: char) -> Option<(String, bool)> {
    Some(match ch {
        'a'..='z' => (ch.to_string(), false),
        'A'..='Z' => (ch.to_ascii_lowercase().to_string(), true),
        '0'..='9' => (ch.to_string(), false),
        ' ' => ("spc".to_string(), false),
        '-' => ("minus".to_string(), false),
        '_' => ("minus".to_string(), true),
        '/' => ("slash".to_string(), false),
        '.' => ("dot".to_string(), false),
        ',' => ("comma".to_string(), false),
        ':' => ("semicolon".to_string(), true),
        ';' => ("semicolon".to_string(), false),
        '=' => ("equal".to_string(), false),
        '+' => ("equal".to_string(), true),
        '(' => ("9".to_string(), true),
        ')' => ("0".to_string(), true),
        '[' => ("bracket_left".to_string(), false),
        ']' => ("bracket_right".to_string(), false),
        '{' => ("bracket_left".to_string(), true),
        '}' => ("bracket_right".to_string(), true),
        '\\' => ("backslash".to_string(), false),
        '"' => ("apostrophe".to_string(), true),
        '\'' => ("apostrophe".to_string(), false),
        '!' => ("1".to_string(), true),
        '@' => ("2".to_string(), true),
        '#' => ("3".to_string(), true),
        '$' => ("4".to_string(), true),
        '%' => ("5".to_string(), true),
        '^' => ("6".to_string(), true),
        '&' => ("7".to_string(), true),
        '*' => ("8".to_string(), true),
        '<' => ("comma".to_string(), true),
        '>' => ("dot".to_string(), true),
        '?' => ("slash".to_string(), true),
        '`' => ("grave".to_string(), false),
        '~' => ("grave".to_string(), true),
        '|' => ("backslash".to_string(), true),
        '\t' => ("tab".to_string(), false),
        '\n' | '\r' => ("ret".to_string(), false),
        _ => return None,
    })
}

fn qcode_to_char(name: &str, shift: bool) -> Option<&'static str> {
    Some(match (name, shift) {
        ("ret" | "enter", _) => "\r\n",
        ("spc", _) => " ",
        ("minus", false) => "-",
        ("minus", true) => "_",
        ("equal", false) => "=",
        ("equal", true) => "+",
        ("slash", false) => "/",
        ("slash", true) => "?",
        ("dot", false) => ".",
        ("dot", true) => ">",
        ("comma", false) => ",",
        ("comma", true) => "<",
        ("semicolon", false) => ";",
        ("semicolon", true) => ":",
        ("apostrophe", false) => "'",
        ("apostrophe", true) => "\"",
        ("grave", false) => "`",
        ("grave", true) => "~",
        ("backslash", false) => "\\",
        ("backslash", true) => "|",
        ("bracket_left", false) => "[",
        ("bracket_left", true) => "{",
        ("bracket_right", false) => "]",
        ("bracket_right", true) => "}",
        ("0", false) => "0",
        ("0", true) => ")",
        ("1", false) => "1",
        ("1", true) => "!",
        ("2", false) => "2",
        ("2", true) => "@",
        ("3", false) => "3",
        ("3", true) => "#",
        ("4", false) => "4",
        ("4", true) => "$",
        ("5", false) => "5",
        ("5", true) => "%",
        ("6", false) => "6",
        ("6", true) => "^",
        ("7", false) => "7",
        ("7", true) => "&",
        ("8", false) => "8",
        ("8", true) => "*",
        ("9", false) => "9",
        ("9", true) => "(",
        _ if name.len() == 1 => {
            let ch = name.chars().next()?;
            if ch.is_ascii_alphabetic() {
                if shift {
                    Box::leak(ch.to_ascii_uppercase().to_string().into_boxed_str())
                } else {
                    Box::leak(ch.to_ascii_lowercase().to_string().into_boxed_str())
                }
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

fn key_number_to_char(code: i64, shift: bool) -> Option<&'static str> {
    match code {
        2 => qcode_to_char("1", shift),
        3 => qcode_to_char("2", shift),
        4 => qcode_to_char("3", shift),
        5 => qcode_to_char("4", shift),
        6 => qcode_to_char("5", shift),
        7 => qcode_to_char("6", shift),
        8 => qcode_to_char("7", shift),
        9 => qcode_to_char("8", shift),
        10 => qcode_to_char("9", shift),
        11 => qcode_to_char("0", shift),
        12 => qcode_to_char("minus", shift),
        13 => qcode_to_char("equal", shift),
        14 => Some("\u{8}"),
        15 => Some("\t"),
        16 => qcode_to_char("q", shift),
        17 => qcode_to_char("w", shift),
        18 => qcode_to_char("e", shift),
        19 => qcode_to_char("r", shift),
        20 => qcode_to_char("t", shift),
        21 => qcode_to_char("y", shift),
        22 => qcode_to_char("u", shift),
        23 => qcode_to_char("i", shift),
        24 => qcode_to_char("o", shift),
        25 => qcode_to_char("p", shift),
        26 => qcode_to_char("bracket_left", shift),
        27 => qcode_to_char("bracket_right", shift),
        28 => qcode_to_char("ret", shift),
        30 => qcode_to_char("a", shift),
        31 => qcode_to_char("s", shift),
        32 => qcode_to_char("d", shift),
        33 => qcode_to_char("f", shift),
        34 => qcode_to_char("g", shift),
        35 => qcode_to_char("h", shift),
        36 => qcode_to_char("j", shift),
        37 => qcode_to_char("k", shift),
        38 => qcode_to_char("l", shift),
        39 => qcode_to_char("semicolon", shift),
        40 => qcode_to_char("apostrophe", shift),
        41 => qcode_to_char("grave", shift),
        43 => qcode_to_char("backslash", shift),
        44 => qcode_to_char("z", shift),
        45 => qcode_to_char("x", shift),
        46 => qcode_to_char("c", shift),
        47 => qcode_to_char("v", shift),
        48 => qcode_to_char("b", shift),
        49 => qcode_to_char("n", shift),
        50 => qcode_to_char("m", shift),
        51 => qcode_to_char("comma", shift),
        52 => qcode_to_char("dot", shift),
        53 => qcode_to_char("slash", shift),
        57 => qcode_to_char("spc", shift),
        _ => None,
    }
}

fn input_send_event_to_serial_text(arguments: &Value) -> Option<String> {
    let events = arguments.get("events")?.as_array()?;
    if classify_input_event_family(events) != InputEventFamily::Key {
        return None;
    }
    let mut shift = false;
    let mut out = String::new();
    for event in events {
        let data = event.get("data")?;
        let down = data.get("down").and_then(|v| v.as_bool()).unwrap_or(true);
        let key = data.get("key")?;
        let key_type = key.get("type")?.as_str()?;
        let key_data = key.get("data")?;
        let name = match key_type {
            "qcode" => key_data.as_str().map(|s| s.to_string()),
            "number" => key_data.as_i64().and_then(|n| {
                key_number_to_char(n, shift).map(|s| {
                    out.push_str(s);
                    String::new()
                })
            }),
            _ => None,
        };
        if key_type == "number" {
            continue;
        }
        let name = name?;
        if matches!(name.as_str(), "shift" | "shift_l" | "shift_r") {
            shift = down;
            continue;
        }
        if !down {
            continue;
        }
        if let Some(fragment) = qcode_to_char(name.as_str(), shift) {
            out.push_str(fragment);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn hmp_sendkey_to_serial_text(command_line: &str) -> Option<String> {
    let mut command = command_line.trim();
    command = command.strip_prefix("sendkey ")?;
    let mut shift = false;
    let mut key = command;
    if let Some(rest) = key.strip_prefix("shift-") {
        shift = true;
        key = rest;
    }
    qcode_to_char(key, shift).map(str::to_string)
}

fn write_text_to_serial_bridge(text: &str) -> Result<()> {
    let path = serial_bridge_in_path()
        .context("KAGIROI_SERIAL_PIPE_PATH が無いため serial bridge を開けません")?;
    let mut pipe = fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .with_context(|| {
            format!(
                "serial bridge pipe の open に失敗しました: {}",
                path.display()
            )
        })?;
    pipe.write_all(text.as_bytes()).with_context(|| {
        format!(
            "serial bridge pipe への書き込みに失敗しました: {}",
            path.display()
        )
    })?;
    pipe.flush().with_context(|| {
        format!(
            "serial bridge pipe の flush に失敗しました: {}",
            path.display()
        )
    })?;
    Ok(())
}

#[derive(Clone)]
pub enum TimedActionKind {
    Shell(String),
    Hmp(String),
    QmpExec {
        label: String,
        payload: serde_json::Value,
    },
    QmpScreendump {
        path: PathBuf,
        device: Option<String>,
        head: Option<u32>,
        fallback_hmp: bool,
    },
    WaitShellReady,
    Serial(String),
    CommandWithAck {
        command: String,
        ack_patterns: Vec<String>,
        ack_timeout: Duration,
        max_attempts: u32,
        continue_on_failure: bool,
    },
}

type QmpAction = Box<dyn FnMut(&mut QmpConnection) -> Result<()> + Send>;
type ActionReadiness = Box<dyn FnMut() -> Result<bool> + Send>;

pub struct TimedAction {
    pub trigger: Duration,
    pub description: String,
    pub action: QmpAction,
    readiness: Option<ActionReadiness>,
}

impl TimedAction {
    pub fn new<D: Into<String>>(trigger: Duration, description: D, action: QmpAction) -> Self {
        Self {
            trigger,
            description: description.into(),
            action,
            readiness: None,
        }
    }

    /// Poll only a pre-effect prerequisite. A pending action has not run and
    /// must retain its sequence position; effectful actions are never retried.
    pub(crate) fn require_readiness(&mut self, readiness: ActionReadiness) {
        assert!(self.readiness.is_none(), "readiness gate already installed");
        self.readiness = Some(readiness);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        DawnInputDevices, QmpConnection, TimedAction, TimedActionState,
        input_send_event_has_explicit_target, normalize_qmp_device, pick_input_device,
        qmp_line_requires_unbatched_delivery, risky_keyboard_input_target,
        sanitize_input_send_event_arguments, should_attach_head_to_device, write_qmp_unix_until,
    };
    use crate::qemu::private_qmp::QmpEndpoint;
    use anyhow::{Result, bail};
    use serde_json::json;
    use std::collections::{HashMap, VecDeque};
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    static ENV_TEST_GUARD: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    fn dummy_connection() -> Result<QmpConnection> {
        let (conn, _peer) = dummy_connection_with_peer()?;
        Ok(conn)
    }

    fn dummy_connection_with_peer() -> Result<(QmpConnection, UnixStream)> {
        let (stream, peer) = UnixStream::pair()?;
        stream.set_nonblocking(true)?;
        peer.set_nonblocking(true)?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok((
            QmpConnection {
                stream: peer.try_clone()?,
                reader,
                pending_read: Vec::new(),
                pending_replies: VecDeque::new(),
                pending_events: VecDeque::new(),
                input_device_status: HashMap::new(),
                input_device_cache: None,
            },
            peer,
        ))
    }

    #[test]
    fn dawn_motion_polls_the_devices_in_its_sealed_profile() {
        let devices = crate::cmd::mac_graphics_workload::INPUT_DEVICES;
        for (keyboard, device) in [(true, devices[1]), (false, devices[2])] {
            let id = device
                .split(',')
                .find_map(|field| field.strip_prefix("id="))
                .unwrap();
            assert_eq!(
                DawnInputDevices::VirglMotion.queue(keyboard),
                format!("/machine/peripheral/{id}/virtio-backend")
            );
        }
        assert_ne!(
            DawnInputDevices::VirglMotion.queue(true),
            DawnInputDevices::Standard.queue(true)
        );
    }

    fn observation_pair() -> Result<(QmpConnection, UnixStream)> {
        let (stream, peer) = UnixStream::pair()?;
        stream.set_nonblocking(true)?;
        Ok((
            QmpConnection {
                reader: BufReader::new(stream.try_clone()?),
                stream,
                pending_read: Vec::new(),
                pending_replies: VecDeque::new(),
                pending_events: VecDeque::new(),
                input_device_status: HashMap::new(),
                input_device_cache: None,
            },
            peer,
        ))
    }
    #[test]
    fn failed_target_cpu_snapshot_binds_replies_and_does_not_retry_a_stop() -> Result<()> {
        let (mut conn, mut peer) = observation_pair()?;
        writeln!(peer, "{}", json!({"event":"STOP"}))?;
        for (command, reply) in [
            ("stop", json!({})),
            ("query-status", json!({"running":false,"status":"paused"})),
            (
                "query-cpus-fast",
                json!((0..4).map(|i| json!({"cpu-index":i})).collect::<Vec<_>>()),
            ),
            ("human-monitor-command", json!("CPU#0 PC=40080000")),
        ] {
            writeln!(
                peer,
                "{}",
                json!({"return":reply,"id":format!("target-failure-{command}")})
            )?;
        }
        let snapshot = conn.capture_target_failure_cpus()?;
        assert_eq!(snapshot["registers_text"], "CPU#0 PC=40080000");
        assert_eq!(conn.pending_events.len(), 1);

        let (mut conn, mut peer) = observation_pair()?;
        writeln!(peer, "{}", json!({"return":{},"id":"another-operation"}))?;
        assert!(conn.capture_target_failure_cpus().is_err());
        peer.set_nonblocking(true)?;
        let mut reader = BufReader::new(peer);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line)?,
            json!({"execute":"stop","id":"target-failure-stop"})
        );
        assert_eq!(
            reader.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[test]
    fn dawn_scanout_sends_one_fixed_request_and_requires_its_reply() -> Result<()> {
        let filename = Path::new("/fixture/dawn-scanout.ppm");
        for (reply, expected) in [
            (r#"{"return":{},"id":"dawn-scanout-1"}"#, true),
            (r#"{"return":{},"id":"earlier-command"}"#, false),
            (
                r#"{"return":{"unexpected":true},"id":"dawn-scanout-1"}"#,
                false,
            ),
            (
                r#"{"return":{},"id":"dawn-scanout-1","id":"dawn-scanout-1"}"#,
                false,
            ),
        ] {
            let (mut conn, mut peer) = observation_pair()?;
            peer.set_read_timeout(Some(Duration::from_secs(1)))?;
            writeln!(peer, "{reply}")?;
            assert_eq!(
                conn.capture_dawn_scanout_ppm(filename, 1, Duration::from_secs(1), || panic!(
                    "immediate reply"
                ))
                .is_ok(),
                expected
            );
            let mut request = String::new();
            BufReader::new(peer.try_clone()?).read_line(&mut request)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&request)?,
                json!({"execute":"screendump","arguments":{"device":"video0","head":0,"filename":filename},"id":"dawn-scanout-1"})
            );
            peer.set_nonblocking(true)?;
            assert_eq!(
                peer.read(&mut [0; 1]).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        Ok(())
    }
    #[test]
    fn completed_scanout_waits_for_the_original_ack_without_resending() -> Result<()> {
        let filename = Path::new("/fixture/dawn-scanout.ppm");
        for (reply, expected) in [
            (r#"{"return":{},"id":"dawn-scanout-1"}"#, true),
            (r#"{"return":{},"id":"other"}"#, false),
        ] {
            let (mut conn, mut peer) = observation_pair()?;
            let result = conn.capture_dawn_scanout_ppm(filename, 1, Duration::from_secs(4), || {
                writeln!(peer, "{reply}")?;
                Ok(())
            });
            assert_eq!(result.is_ok(), expected, "{result:?}");
            let mut reader = BufReader::new(&peer);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line)?["execute"],
                "screendump"
            );
            peer.set_nonblocking(true)?;
            line.clear();
            assert_eq!(
                reader.read_line(&mut line).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        let (mut conn, _peer) = observation_pair()?;
        let result = conn.capture_dawn_scanout_ppm(filename, 1, Duration::from_millis(30), || {
            anyhow::bail!("missing pixels")
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("WRITE_NOT_COMPLETE")
        );
        Ok(())
    }

    #[test]
    fn connected_unix_qmp_initializes_and_waits_for_cont_reply() -> Result<()> {
        let (stream, mut peer) = UnixStream::pair()?;
        let server = std::thread::spawn(move || -> Result<()> {
            let mut reader = BufReader::new(peer.try_clone()?);
            writeln!(
                peer,
                "{}",
                json!({"QMP":{"version":{"qemu":{"major":11,"minor":0,"micro":1},"package":""},"capabilities":[]}})
            )?;
            peer.flush()?;

            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
                "qmp_capabilities"
            );
            writeln!(peer, "{}", json!({"return":{}}))?;
            peer.flush()?;

            line.clear();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
                "query-status"
            );
            writeln!(
                peer,
                "{}",
                json!({"return":{"running":false,"status":"prelaunch"}})
            )?;
            peer.flush()?;

            line.clear();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
                "cont"
            );
            writeln!(peer, "{}", json!({"event":"RESUME","data":{}}))?;
            writeln!(peer, "{}", json!({"return":{}}))?;
            peer.flush()?;

            line.clear();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
                "query-status"
            );
            writeln!(
                peer,
                "{}",
                json!({"return":{"running":true,"status":"running"}})
            )?;
            peer.flush()?;
            Ok(())
        });

        let mut connection = QmpConnection::from_connected_unix(stream)?;
        assert_eq!(connection.query_status()?["return"]["running"], false);
        assert_eq!(
            connection.send_execute_with_response("cont", None, "cont", Duration::from_secs(1),)?["return"],
            json!({})
        );
        assert_eq!(connection.query_status()?["return"]["running"], true);
        assert_eq!(connection.drain_events()?[0]["event"], "RESUME");
        server.join().expect("QMP server thread")?;
        Ok(())
    }

    #[test]
    fn connected_unix_qmp_preserves_fragmented_capability_reply_across_timeout() -> Result<()> {
        let (stream, mut peer) = UnixStream::pair()?;
        let server = std::thread::spawn(move || -> Result<()> {
            let mut reader = BufReader::new(peer.try_clone()?);
            writeln!(
                peer,
                "{}",
                json!({"QMP":{"version":{"qemu":{"major":11,"minor":0,"micro":1},"package":""},"capabilities":[]}})
            )?;
            peer.flush()?;

            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
                "qmp_capabilities"
            );
            peer.write_all(br#"{"return":"#)?;
            peer.flush()?;
            std::thread::sleep(Duration::from_millis(350));
            peer.write_all(b"{}}\n")?;
            peer.flush()?;
            Ok(())
        });

        let started = Instant::now();
        let _connection =
            QmpConnection::from_connected_unix_with_timeout(stream, Duration::from_secs(1))?;
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert!(started.elapsed() < Duration::from_secs(1));
        server.join().expect("QMP delayed server")?;
        Ok(())
    }

    #[test]
    fn connected_unix_qmp_uses_one_deadline_for_greeting_and_capabilities() -> Result<()> {
        let (stream, mut peer) = UnixStream::pair()?;
        let server = std::thread::spawn(move || -> Result<()> {
            std::thread::sleep(Duration::from_millis(100));
            writeln!(
                peer,
                "{}",
                json!({"QMP":{"version":{"qemu":{"major":11,"minor":0,"micro":1},"package":""},"capabilities":[]}})
            )?;
            peer.flush()?;
            let mut reader = BufReader::new(peer.try_clone()?);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            std::thread::sleep(Duration::from_millis(300));
            let _ = writeln!(peer, "{}", json!({"return":{}}));
            let _ = peer.flush();
            Ok(())
        });

        let started = Instant::now();
        let error = match QmpConnection::from_connected_unix_with_timeout(
            stream,
            Duration::from_millis(250),
        ) {
            Ok(_) => panic!("combined greeting and capabilities delay must exceed one deadline"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("qmp_capabilities"));
        assert!(started.elapsed() < Duration::from_millis(600));
        server.join().expect("QMP deadline server")?;
        Ok(())
    }

    #[test]
    fn connected_unix_qmp_peer_eof_fails_without_waiting_for_deadline() -> Result<()> {
        let (stream, mut peer) = UnixStream::pair()?;
        let server = std::thread::spawn(move || -> Result<()> {
            writeln!(
                peer,
                "{}",
                json!({"QMP":{"version":{"qemu":{"major":11,"minor":0,"micro":1},"package":""},"capabilities":[]}})
            )?;
            peer.flush()?;
            let mut reader = BufReader::new(peer.try_clone()?);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            Ok(())
        });
        let started = Instant::now();
        let error =
            match QmpConnection::from_connected_unix_with_timeout(stream, Duration::from_secs(1)) {
                Ok(_) => panic!("closed QMP peer must fail"),
                Err(error) => error,
            };
        let detail = format!("{error:#}");
        assert!(detail.contains("peer closed"), "{detail}");
        assert!(started.elapsed() < Duration::from_millis(500));
        server.join().expect("QMP EOF server")?;
        Ok(())
    }

    #[test]
    fn long_qmp_shell_lines_use_unbatched_delivery() {
        assert!(!qmp_line_requires_unbatched_delivery(64, false, 64));
        assert!(qmp_line_requires_unbatched_delivery(65, false, 64));
        assert!(qmp_line_requires_unbatched_delivery(10, true, 64));
    }

    #[test]
    fn connected_unix_qmp_already_closed_peer_reports_actual_eof() -> Result<()> {
        let (stream, peer) = UnixStream::pair()?;
        drop(peer);
        let started = Instant::now();
        let error =
            match QmpConnection::from_connected_unix_with_timeout(stream, Duration::from_secs(1)) {
                Ok(_) => panic!("closed peer cannot produce a greeting"),
                Err(error) => error,
            };
        assert!(format!("{error:#}").contains("peer closed"), "{error:#}");
        assert!(started.elapsed() < Duration::from_millis(500));
        Ok(())
    }

    #[test]
    fn unix_qmp_backpressure_write_obeys_original_deadline() -> Result<()> {
        let (mut stream, _peer) = UnixStream::pair()?;
        stream.set_nonblocking(true)?;
        let bytes = [0u8; 4096];
        loop {
            match stream.write(&bytes) {
                Ok(0) => panic!("peer remains open"),
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error.into()),
            }
        }
        let started = Instant::now();
        let deadline = started.checked_add(Duration::from_millis(25)).unwrap();
        let error = write_qmp_unix_until(&mut stream, &bytes, deadline).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(25));
        assert!(started.elapsed() < Duration::from_millis(500));
        Ok(())
    }

    #[test]
    fn readiness_pending_preserves_order_and_ready_executes_only_once() {
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let mut actions = Vec::new();
        for index in [0, 1] {
            let observed = observed.clone();
            actions.push(TimedAction::new(
                Duration::ZERO,
                "ordered effect",
                Box::new(move |_| {
                    observed.lock().unwrap().push(index);
                    Ok(())
                }),
            ));
        }
        let gate = ready.clone();
        actions[0].require_readiness(Box::new(move || {
            Ok(gate.load(std::sync::atomic::Ordering::SeqCst))
        }));
        let mut state = TimedActionState::new(actions);
        let mut conn = Some(dummy_connection().unwrap());
        state.run_initial(&mut conn).unwrap();
        assert!(observed.lock().unwrap().is_empty());
        ready.store(true, std::sync::atomic::Ordering::SeqCst);
        state.run_due(Duration::from_secs(1), &mut conn).unwrap();
        state.run_due(Duration::from_secs(2), &mut conn).unwrap();
        assert_eq!(*observed.lock().unwrap(), vec![0, 1]);
    }

    #[test]
    fn readiness_failure_is_sticky_and_cancels_all_effects() {
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let effect = ran.clone();
        let mut action = TimedAction::new(
            Duration::ZERO,
            "never admitted",
            Box::new(move |_| {
                effect.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }),
        );
        let mut polls = 0;
        action.require_readiness(Box::new(move || {
            polls += 1;
            if polls == 1 {
                bail!("readiness invalidated")
            }
            Ok(true)
        }));
        let mut state = TimedActionState::new(vec![action]);
        let mut conn = Some(dummy_connection().unwrap());
        assert!(state.run_initial(&mut conn).is_err());
        state.run_due(Duration::from_secs(1), &mut conn).unwrap();
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(state.next_index, state.actions.len());
    }

    #[test]
    fn timed_actions_run_in_order() {
        let order: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

        let actions = vec![
            {
                let order = order.clone();
                TimedAction::new(
                    Duration::from_millis(100),
                    "second",
                    Box::new(move |_| {
                        order.lock().unwrap().push("b");
                        Ok(())
                    }),
                )
            },
            {
                let order = order.clone();
                TimedAction::new(
                    Duration::from_millis(0),
                    "first",
                    Box::new(move |_| {
                        order.lock().unwrap().push("a");
                        Ok(())
                    }),
                )
            },
        ];
        let mut state = TimedActionState::new(actions);
        let mut conn = Some(dummy_connection().unwrap());
        state.run_initial(&mut conn).expect("initial action");
        state
            .run_due(Duration::from_millis(150), &mut conn)
            .expect("delayed action");
        assert_eq!(*order.lock().unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn fatal_timed_action_latches_and_cancels_dependent_action() {
        let dependent_ran = Arc::new(Mutex::new(false));
        let actions = vec![
            TimedAction::new(
                Duration::ZERO,
                "bootstrap-ack-required",
                Box::new(|_| bail!("bootstrap ACK missing")),
            ),
            {
                let dependent_ran = dependent_ran.clone();
                TimedAction::new(
                    Duration::ZERO,
                    "turn-one-envelope-redacted",
                    Box::new(move |_| {
                        *dependent_ran.lock().unwrap() = true;
                        Ok(())
                    }),
                )
            },
        ];
        let mut state = TimedActionState::new(actions);
        let mut conn = Some(dummy_connection().expect("dummy QMP connection"));
        assert!(state.run_initial(&mut conn).is_err());
        assert!(!*dependent_ran.lock().unwrap());
        assert!(state.run_due(Duration::from_secs(1), &mut conn).is_ok());
        assert!(!*dependent_ran.lock().unwrap());
    }

    #[test]
    fn pending_timed_action_without_qmp_connection_fails_closed() {
        let mut state = TimedActionState::new(vec![TimedAction::new(
            Duration::ZERO,
            "requires-qmp",
            Box::new(|_| Ok(())),
        )]);
        let mut conn = None;
        assert!(state.run_initial(&mut conn).is_err());
        assert!(state.run_due(Duration::from_secs(1), &mut conn).is_ok());
    }

    #[test]
    fn wait_for_message_retains_qmp_events_for_later_drain() -> Result<()> {
        let (mut conn, mut peer) = dummy_connection_with_peer()?;
        writeln!(
            peer,
            "{}",
            json!({
                "event": "JOB_STATUS_CHANGE",
                "data": {"id": "qmp-snapshot-job", "status": "concluded"}
            })
        )?;
        writeln!(peer, "{}", json!({"return": {}}))?;

        let reply = conn.wait_for_message("unit-reply", Duration::from_secs(1))?;
        assert_eq!(reply.get("return"), Some(&json!({})));
        let events = conn.drain_events()?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["event"], "JOB_STATUS_CHANGE");
        assert_eq!(
            events[0].pointer("/data/id"),
            Some(&json!("qmp-snapshot-job"))
        );
        Ok(())
    }

    #[test]
    fn observing_desktop_resets_keeps_unrelated_events() -> Result<()> {
        let (mut conn, mut peer) = dummy_connection_with_peer()?;
        writeln!(peer, "{}", json!({"event":"RESUME"}))?;
        writeln!(peer, "{}", json!({"event":"RESET","data":{"guest":true}}))?;
        writeln!(peer, "{}", json!({"return":{}}))?;
        conn.wait_for_message("reset-reply", Duration::from_secs(1))?;
        assert_eq!(conn.take_desktop_resets()?, 1);
        assert_eq!(conn.take_desktop_resets()?, 0);
        assert_eq!(conn.drain_events()?[0]["event"], "RESUME");
        Ok(())
    }

    #[test]
    fn drain_events_preserves_non_event_replies() -> Result<()> {
        let (mut conn, mut peer) = dummy_connection_with_peer()?;
        writeln!(
            peer,
            "{}",
            json!({
                "event": "JOB_STATUS_CHANGE",
                "data": {"id": "qmp-snapshot-job", "status": "running"}
            })
        )?;
        writeln!(peer, "{}", json!({"return": {"jobs": []}}))?;

        let events = conn.drain_events()?;
        assert_eq!(events.len(), 1);
        let reply = conn.wait_for_message("unit-reply", Duration::from_secs(1))?;
        assert_eq!(reply.pointer("/return/jobs"), Some(&json!([])));
        Ok(())
    }

    #[test]
    fn workspace_block_stats_and_quit_consume_their_own_replies() -> Result<()> {
        let (mut conn, mut peer) = observation_pair()?;
        writeln!(peer, "{}", json!({"id":"other","return":{}}))?;
        let counters = json!([{"device":"virtio-blk0","stats":{"wr_bytes":4096}}]);
        writeln!(
            peer,
            "{}",
            json!({"id":"guest-build-final-block-stats","return":counters})
        )?;
        writeln!(peer, "{}", json!({"id":"guest-build-quit","return":{}}))?;
        assert_eq!(conn.quit_with_block_stats()?, Some(counters));
        peer.set_read_timeout(Some(Duration::from_secs(1)))?;
        let mut reader = BufReader::new(peer);
        for (command, id) in [
            ("query-blockstats", "guest-build-final-block-stats"),
            ("quit", "guest-build-quit"),
        ] {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line)?,
                json!({"execute":command,"id":id})
            );
        }
        Ok(())
    }

    #[test]
    fn workspace_block_stats_do_not_substitute_for_a_terminal_ack() -> Result<()> {
        let (mut conn, mut peer) = observation_pair()?;
        writeln!(
            peer,
            "{}",
            json!({"id":"guest-build-final-block-stats","return":[]})
        )?;
        writeln!(
            peer,
            "{}",
            json!({"id":"guest-build-quit","error":{"class":"GenericError"}})
        )?;
        assert!(conn.quit_with_block_stats().is_err());
        let (mut conn, mut peer) = observation_pair()?;
        writeln!(
            peer,
            "{}",
            json!({"id":"guest-build-final-block-stats","error":{"class":"CommandNotFound"}})
        )?;
        writeln!(
            peer,
            "{}",
            json!({"event":"SHUTDOWN","data":{"guest":false,"reason":"host-qmp-quit"}})
        )?;
        assert_eq!(conn.quit_with_block_stats()?, None);
        assert_eq!(conn.drain_events()?[0]["event"], "SHUTDOWN");
        let (mut conn, mut peer) = observation_pair()?;
        writeln!(peer, "{}", json!({"id":"guest-build-quit","return":{}}))?;
        assert_eq!(conn.quit_with_block_stats()?, None);
        Ok(())
    }

    #[test]
    fn quit_accepts_shutdown_event_as_structured_terminal_receipt() -> Result<()> {
        let (mut conn, mut peer) = dummy_connection_with_peer()?;
        writeln!(
            peer,
            "{}",
            json!({
                "event": "SHUTDOWN",
                "data": {"guest": false, "reason": "host-qmp-quit"}
            })
        )?;

        let reply = conn.send_quit_with_structured_shutdown(Duration::from_secs(1))?;
        assert_eq!(
            reply.pointer("/return/terminal_event"),
            Some(&json!("SHUTDOWN"))
        );
        assert_eq!(
            reply.pointer("/return/shutdown_event/event"),
            Some(&json!("SHUTDOWN"))
        );
        let events = conn.drain_events()?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["event"], "SHUTDOWN");
        Ok(())
    }

    #[test]
    fn qmp_reads_the_quit_reply_and_shutdown_queued_before_the_peer_closes() -> Result<()> {
        let (mut conn, mut peer) = observation_pair()?;
        conn.write_json(&json!({"execute": "quit"}))?;
        let mut line = String::new();
        BufReader::new(&peer).read_line(&mut line)?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(line.trim())?["execute"],
            "quit"
        );
        let shutdown = json!({
            "event": "SHUTDOWN",
            "data": {"guest": false, "reason": "host-qmp-quit"}
        });
        peer.write_all(format!("{}\n{shutdown}\n", json!({"return": {}})).as_bytes())?;
        // QEMU closes right after `quit`; the reply still waits in the socket.
        drop(peer);

        let reply = conn.wait_for_message("target-stop", Duration::from_secs(2))?;
        assert_eq!(reply, json!({"return": {}}));
        // The SHUTDOWN event came with it and is whole in the buffer.
        let terminal = conn.wait_for_return_or_shutdown("target-stop", Duration::from_secs(2))?;
        assert_eq!(
            terminal.pointer("/return/terminal_event"),
            Some(&json!("SHUTDOWN"))
        );
        assert_eq!(terminal.pointer("/return/shutdown_event"), Some(&shutdown));
        // Then the closed connection is reported at once, as the read saw it,
        // not as a timeout setup failure or a missed deadline.
        let started = Instant::now();
        let error = conn
            .wait_for_message("target-stop", Duration::from_secs(2))
            .expect_err("nothing follows the close");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(error.downcast_ref::<super::QmpReadDeadline>().is_none());
        let text = format!("{error:#}");
        assert!(
            text.contains("QMP read failed") || text.contains("QMP peer closed"),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_recorded_target_is_reached_only_through_its_private_directory() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let endpoint = QmpEndpoint::create()?;
        let listener = std::os::unix::net::UnixListener::bind(endpoint.socket())?;
        let server = std::thread::spawn(move || -> Result<()> {
            let (mut peer, _) = listener.accept()?;
            writeln!(
                peer,
                "{}",
                json!({"QMP": {"version": {}, "capabilities": []}})
            )?;
            let mut line = String::new();
            BufReader::new(peer.try_clone()?).read_line(&mut line)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line)?["execute"],
                "qmp_capabilities"
            );
            writeln!(peer, "{}", json!({"return": {}}))?;
            Ok(())
        });
        let recorded = QmpEndpoint::recorded(endpoint.socket().to_path_buf());
        let connection = QmpConnection::establish(&recorded, Duration::from_secs(5))?;
        server.join().expect("QEMU stand-in")?;
        drop(connection);

        let directory = endpoint.socket().parent().expect("directory");
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755))?;
        let started = Instant::now();
        let error = QmpConnection::establish(&recorded, Duration::from_secs(5))
            .err()
            .expect("others can enter the directory");
        assert!(format!("{error:#}").contains("QMP_SOCKET_DIRECTORY_NOT_PRIVATE"));
        assert!(started.elapsed() < Duration::from_secs(1));
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    #[test]
    fn normalize_qmp_device_strips_suffix() {
        let input = "qemu-fixed-text-console.device".to_string();
        let out = normalize_qmp_device(input).unwrap();
        assert_eq!(out, "qemu-fixed-text-console");
    }

    #[test]
    fn pick_input_device_prefers_keyboard() {
        let candidates = vec![
            "random0".to_string(),
            "/machine/peripheral/virtio-kbd0".to_string(),
            "usbptr0".to_string(),
        ];
        let picked = pick_input_device(&candidates).unwrap();
        assert_eq!(picked, "virtio-kbd0");
    }

    #[test]
    fn explicit_input_target_detects_device_or_head() {
        assert!(input_send_event_has_explicit_target(&json!({
            "device": "video0",
            "events": []
        })));
        assert!(input_send_event_has_explicit_target(&json!({
            "head": 0,
            "events": []
        })));
        assert!(!input_send_event_has_explicit_target(&json!({
            "events": []
        })));
    }

    #[test]
    fn risky_keyboard_input_target_detects_keyboard_only_key_events() {
        let key_payload = json!({
            "device": "virtio-kbd0",
            "events": [{
                "type": "key",
                "data": { "down": true, "key": { "type": "qcode", "data": "h" } }
            }]
        });
        assert_eq!(
            risky_keyboard_input_target(&key_payload).as_deref(),
            Some("virtio-kbd0")
        );

        let display_payload = json!({
            "device": "video0",
            "events": [{
                "type": "key",
                "data": { "down": true, "key": { "type": "qcode", "data": "h" } }
            }]
        });
        assert!(risky_keyboard_input_target(&display_payload).is_none());

        let pointer_payload = json!({
            "device": "virtio-kbd0",
            "events": [{ "type": "rel", "data": { "axis": "x", "value": 1 } }]
        });
        assert!(risky_keyboard_input_target(&pointer_payload).is_none());
    }

    #[test]
    fn sanitize_input_send_event_arguments_removes_unsafe_keyboard_device_target() {
        let _guard = ENV_TEST_GUARD.lock().expect("process environment lock");
        crate::env::mutation::remove_var("KAGIROI_QMP_ALLOW_KEYBOARD_DEVICE_TARGET");
        let sanitized = sanitize_input_send_event_arguments(json!({
            "device": "virtio-kbd0",
            "head": 0,
            "events": [{
                "type": "key",
                "data": { "down": true, "key": { "type": "qcode", "data": "h" } }
            }]
        }));
        assert!(sanitized.get("device").is_none());
        assert!(sanitized.get("head").is_none());
        assert!(sanitized.get("events").is_some());
    }

    #[test]
    fn sanitize_input_send_event_arguments_keeps_display_target() {
        let sanitized = sanitize_input_send_event_arguments(json!({
            "device": "video0",
            "head": 0,
            "events": [{
                "type": "key",
                "data": { "down": true, "key": { "type": "qcode", "data": "h" } }
            }]
        }));
        assert_eq!(
            sanitized.get("device").and_then(|v| v.as_str()),
            Some("video0")
        );
        assert_eq!(sanitized.get("head").and_then(|v| v.as_u64()), Some(0));
    }

    #[test]
    fn attach_head_only_for_configured_display_target() {
        let _guard = ENV_TEST_GUARD.lock().expect("process environment lock");
        crate::env::mutation::set_var("KAGIROI_QEMU_INPUT_DISPLAY", "video0");
        assert!(should_attach_head_to_device("video0"));
        assert!(!should_attach_head_to_device("virtio-kbd0"));
        crate::env::mutation::remove_var("KAGIROI_QEMU_INPUT_DISPLAY");
    }

    #[test]
    fn shell_readiness_pending_returns_to_guest_watchdog_without_effects() {
        let _guard = ENV_TEST_GUARD.lock().expect("process environment lock");
        let keys = [
            "KAGIROI_SHELL_READY_WAIT",
            "KAGIROI_SHELL_READY_TIMEOUT_SECS",
        ];
        let previous = keys.map(|key| (key, std::env::var_os(key)));
        let mut observations = Vec::new();
        crate::env::mutation::set_var("KAGIROI_SHELL_READY_WAIT", "1");
        crate::env::mutation::set_var("KAGIROI_SHELL_READY_TIMEOUT_SECS", "1");
        for command in [
            super::TimedActionKind::Shell("route 0".into()),
            super::TimedActionKind::Serial("route 0".into()),
            super::TimedActionKind::CommandWithAck {
                command: "route 0".into(),
                ack_patterns: vec![],
                ack_timeout: Duration::from_secs(1),
                max_attempts: 2,
                continue_on_failure: true,
            },
        ] {
            let actions = crate::qemu::autoscript::build_qmp_timed_actions(
                vec![
                    // Keep the readiness observer unscheduled: no serial log or
                    // guest is needed to exercise the actual blocked producer.
                    (
                        Duration::from_secs(3600),
                        super::TimedActionKind::WaitShellReady,
                    ),
                    (Duration::ZERO, command),
                ],
                None,
                Arc::new(Mutex::new(None)),
            );
            let mut state = TimedActionState::new(actions);
            let mut conn = Some(dummy_connection().expect("dummy QMP"));
            let started = Instant::now();
            let result = state.run_initial(&mut conn);
            let elapsed = started.elapsed();
            let second = state.run_due(Duration::from_secs(2), &mut conn);
            observations.push((result, second, elapsed, state.next_index));
        }
        for (key, value) in previous {
            match value {
                Some(value) => crate::env::mutation::set_var(key, value),
                None => crate::env::mutation::remove_var(key),
            }
        }
        for (result, second, elapsed, index) in observations {
            eprintln!("readiness polling elapsed={elapsed:?}");
            assert!(
                result.is_ok(),
                "unobserved readiness must remain pending: {result:?}"
            );
            assert!(
                second.is_ok(),
                "pending action must remain pollable: {second:?}"
            );
            assert!(
                elapsed < Duration::from_secs(1),
                "owner watchdog was starved: {elapsed:?}"
            );
            assert_eq!(index, 0, "pending action must not advance the sequence");
        }
    }
}

pub struct TimedActionState {
    actions: Vec<TimedAction>,
    next_index: usize,
}

impl TimedActionState {
    pub fn new(mut actions: Vec<TimedAction>) -> Self {
        actions.sort_by_key(|action| action.trigger);
        Self {
            actions,
            next_index: 0,
        }
    }

    pub fn run_initial(&mut self, conn: &mut Option<QmpConnection>) -> Result<()> {
        self.run_due(Duration::ZERO, conn)
    }

    pub fn run_due(&mut self, elapsed: Duration, conn: &mut Option<QmpConnection>) -> Result<()> {
        if self.next_index >= self.actions.len() {
            return Ok(());
        }
        match conn.as_mut() {
            Some(conn_ref) => {
                while self.next_index < self.actions.len()
                    && elapsed >= self.actions[self.next_index].trigger
                {
                    let action = &mut self.actions[self.next_index];
                    let readiness = action.readiness.as_mut().map_or(Ok(true), |poll| poll());
                    let result = match readiness {
                        Ok(false) => return Ok(()),
                        Err(error) => Err(error),
                        Ok(true) => {
                            println!(
                                "📝 timed-action({:.2}s): {}",
                                action.trigger.as_secs_f32(),
                                action.description
                            );
                            (action.action)(conn_ref)
                        }
                    };
                    if let Err(err) = result {
                        let trigger = action.trigger;
                        let description = action.description.clone();
                        // A `continue_on_failure=true` action converts its own
                        // expected miss into Ok. Any remaining Err is fatal:
                        // latch the terminal index before returning so callers
                        // cannot accidentally execute dependent actions.
                        self.next_index = self.actions.len();
                        return Err(err.context(format!(
                            "timed-action({:.2}s) {} failed; dependent actions cancelled",
                            trigger.as_secs_f32(),
                            description,
                        )));
                    }
                    self.next_index += 1;
                }
            }
            None => {
                let pending = self.actions.len() - self.next_index;
                self.next_index = self.actions.len();
                bail!(
                    "QMP connection missing with {pending} pending timed action(s); actions cancelled"
                );
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExactEmptyQmpReply {
    id: String,
    #[serde(rename = "return")]
    _returned: ExactEmptyQmpReturn,
}
#[cfg(unix)]
struct ExactEmptyQmpReturn;
#[cfg(unix)]
impl<'de> serde::Deserialize<'de> for ExactEmptyQmpReturn {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let fields =
            <serde_json::Map<String, Value> as serde::Deserialize>::deserialize(deserializer)?;
        if !fields.is_empty() {
            return Err(serde::de::Error::custom(
                "INTERACTION_WINDOW_CONTENT_CAPTURE_RETURN_NOT_EMPTY",
            ));
        }
        Ok(Self)
    }
}

pub struct QmpConnection {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    pending_read: Vec<u8>,
    pending_replies: VecDeque<Value>,
    pending_events: VecDeque<Value>,
    input_device_status: HashMap<String, bool>,
    input_device_cache: Option<Vec<String>>,
}

fn retryable_qmp_read_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

impl QmpConnection {
    fn maybe_keyboard_serial_bridge(
        &mut self,
        command: &str,
        arguments: Option<&Value>,
    ) -> Result<Option<Value>> {
        if !keyboard_serial_bridge_enabled() {
            return Ok(None);
        }
        let Some(arguments) = arguments else {
            return Ok(None);
        };
        if command == "input-send-event" && input_send_event_has_explicit_target(arguments) {
            if let Some(device) = risky_keyboard_input_target(arguments) {
                if qmp_keyboard_device_target_allowed() {
                    return Ok(None);
                }
                println!(
                    "⚠️ QMP keyboard target {} is unsafe on this path; using serial bridge fallback",
                    device
                );
            } else {
                return Ok(None);
            }
        }
        let bridged = match command {
            "input-send-event" => input_send_event_to_serial_text(arguments),
            "human-monitor-command" => arguments
                .get("command-line")
                .and_then(|v| v.as_str())
                .and_then(hmp_sendkey_to_serial_text),
            _ => None,
        };
        let Some(text) = bridged else {
            return Ok(None);
        };
        write_text_to_serial_bridge(&text)?;
        let printable = text
            .replace('\r', "\\r")
            .replace('\n', "\\n")
            .replace('\t', "\\t");
        println!("ℹ️ QMP keyboard -> serial bridge fallback: {}", printable);
        let response = match command {
            "human-monitor-command" => json!({"return": ""}),
            _ => json!({"return": {"serial_bridge": true, "text": printable}}),
        };
        Ok(Some(response))
    }

    fn resolve_console_device(&mut self) -> Option<String> {
        if !qmp_risky_probe_allowed() {
            return None;
        }
        let payload = json!({ "path": "/backend/console[0]", "property": "device" });
        let response = match self.send_execute_with_response(
            "qom-get",
            Some(payload),
            "qom-get",
            Duration::from_secs(2),
        ) {
            Ok(resp) => resp,
            Err(err) => {
                println!("⚠️ QMP console device resolve failed: {err:#}");
                return None;
            }
        };
        let raw = response.get("return")?.as_str()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let leaf = qom_path_leaf(trimmed).trim();
        if leaf.is_empty() {
            return None;
        }
        if leaf != trimmed {
            println!("ℹ️ QMP console device resolved: {trimmed} -> {leaf}");
        } else {
            println!("ℹ️ QMP console device resolved: {trimmed}");
        }
        Some(leaf.to_string())
    }
    /// Connects to the QEMU of an endpoint, waiting for it to appear. The
    /// directory and the socket must belong to this user alone.
    pub fn establish(endpoint: &QmpEndpoint, total_wait: Duration) -> Result<Self> {
        endpoint.require_private_directory()?;
        let start = Instant::now();
        loop {
            let error = match endpoint
                .require_own_socket()
                .and_then(|()| Ok(UnixStream::connect(endpoint.socket())?))
                .and_then(|stream| {
                    Self::from_connected_unix_with_timeout_and_tick(
                        stream,
                        Duration::from_secs(3),
                        || Ok(()),
                    )
                }) {
                Ok(connection) => return Ok(connection),
                Err(error) => error,
            };
            if start.elapsed() >= total_wait {
                return Err(error.context("QMP 接続の確立に失敗しました"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn send_quit(&mut self) -> Result<()> {
        let _ = self.send_quit_with_structured_shutdown(Duration::from_secs(3))?;
        Ok(())
    }

    pub fn send_quit_with_structured_shutdown(&mut self, max_wait: Duration) -> Result<Value> {
        let payload = self.prepare_execute_payload("quit", None);
        self.write_json(&payload)
            .context("QMP コマンド quit の送信に失敗しました")?;
        self.wait_for_return_or_shutdown("quit", max_wait)
    }

    /// Both commands go to the build's existing monitor before waiting. An
    /// absent statistics reply does not delay quit or acknowledge it.
    pub(crate) fn quit_with_block_stats(&mut self) -> Result<Option<Value>> {
        const STATS: &str = "guest-build-final-block-stats";
        const QUIT: &str = "guest-build-quit";
        let query_deadline = Instant::now() + Duration::from_millis(100);
        let requested = self
            .write_json_until(
                &json!({"execute":"query-blockstats","id":STATS}),
                query_deadline,
            )
            .is_ok();
        let budget = Duration::from_secs(3);
        let deadline = Instant::now() + budget;
        self.write_json_until(&json!({"execute":"quit","id":QUIT}), deadline)
            .context("send guest build quit")?;
        let mut stats = None;
        let mut seen = false;
        let terminal =
            self.wait_for_terminal_reply_until("guest build quit", deadline, budget, |reply| {
                if reply["id"] == STATS {
                    stats = if requested && !seen {
                        reply.get("return").cloned()
                    } else {
                        None
                    };
                    seen = true;
                }
                reply["id"] == QUIT
            })?;
        ensure!(
            terminal.get("return").is_some(),
            "GUEST_BUILD_QUIT_REJECTED"
        );
        Ok(stats)
    }

    pub fn hmp_command(&mut self, command_line: &str) -> Result<Value> {
        let args = json!({"command-line": command_line});
        let response = self.send_execute_with_response(
            "human-monitor-command",
            Some(args),
            "human-monitor-command",
            Duration::from_secs(5),
        )?;
        println!("ℹ️ HMP response ({}): {}", command_line, response);
        Ok(response)
    }

    pub fn send_events(&mut self, events: Vec<Value>) -> Result<()> {
        let mut payload = json!({ "events": events });
        let event_family = classify_input_event_family(
            payload["events"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        );
        let mut device_name = env_input_device_for_family(event_family);
        let device_from_env = device_name.is_some();
        let head = std::env::var("KAGIROI_QMP_INPUT_HEAD")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok());
        if device_name.is_none() {
            if let Some(candidates) = self.query_input_device_candidates() {
                let picked = match event_family {
                    InputEventFamily::Pointer => candidates.iter().find_map(|cand| {
                        let leaf = qom_path_leaf(cand).to_ascii_lowercase();
                        if leaf.contains("mouse")
                            || leaf.contains("tablet")
                            || leaf.contains("pointer")
                        {
                            normalize_qmp_device(cand.clone())
                        } else {
                            None
                        }
                    }),
                    _ => pick_input_device(&candidates),
                };
                if let Some(picked) = picked {
                    device_name = Some(picked);
                }
            }
        }
        if device_name.is_none() {
            if let Some(resolved) = self.resolve_console_device() {
                device_name = Some(resolved);
            }
        }
        if let Some(ref cand) = device_name {
            match self.input_device_known(cand) {
                Some(true) => {}
                Some(false) => {
                    println!(
                        "⚠️ QMP input device \"{}\" not found; fallback to none",
                        cand
                    );
                    device_name = None;
                }
                None => {
                    if !device_from_env {
                        println!(
                            "⚠️ QMP input device probe unavailable; ignore candidate={}",
                            cand
                        );
                        device_name = None;
                    }
                }
            }
        }
        let has_device = device_name.is_some();
        if let Some(device_name) = device_name {
            if let Value::Object(ref mut map) = payload {
                map.insert("device".to_string(), Value::String(device_name.clone()));
                if let Some(head) = head.filter(|_| should_attach_head_to_device(&device_name)) {
                    map.entry("head".to_string())
                        .or_insert_with(|| Value::Number(serde_json::Number::from(head)));
                }
            }
            println!("ℹ️ QMP input-send-event target device={}", device_name);
        }
        if !has_device {
            if let Some(head) = head {
                if let Value::Object(ref mut map) = payload {
                    map.entry("head".to_string())
                        .or_insert_with(|| Value::Number(serde_json::Number::from(head)));
                }
            }
        }
        let log_backends = std::env::var("KAGIROI_QMP_LOG_BACKENDS")
            .ok()
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                v == "1" || v == "on" || v == "true" || v == "yes"
            })
            .unwrap_or(false);
        if !device_from_env
            && log_backends
            && LOGGED_CONSOLE_BACKENDS
                .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::Relaxed)
                .is_ok()
        {
            if let Err(err) = self.dump_console_backends() {
                println!("⚠️ console backend の列挙に失敗しました: {err:#}");
            }
        }
        let log_inputs = std::env::var("KAGIROI_QMP_LOG_INPUT")
            .ok()
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                v == "1" || v == "on" || v == "true" || v == "yes"
            })
            .unwrap_or(false);
        if !device_from_env
            && log_inputs
            && LOGGED_INPUT_BINDINGS
                .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::Relaxed)
                .is_ok()
        {
            if let Err(err) = self.dump_input_bindings() {
                println!("⚠️ input binding の列挙に失敗しました: {err:#}");
            }
        }
        let result = self.send_execute_with_response(
            "input-send-event",
            Some(payload),
            "input-send-event",
            Duration::from_secs(5),
        )?;
        println!("ℹ️ QMP input-send-event response: {}", result);
        if result.get("return").is_none() {
            println!("⚠️ QMP input-send-event 応答: {result:?}");
        }
        Ok(())
    }

    pub fn send_key_click(&mut self, name: &str) -> Result<()> {
        let events = vec![
            json!({
                "type": "key",
                "data": {
                    "down": true,
                    "key": {"type": "qcode", "data": name}
                }
            }),
            json!({
                "type": "key",
                "data": {
                    "down": false,
                    "key": {"type": "qcode", "data": name}
                }
            }),
        ];
        self.send_events(events)
    }

    pub fn send_key_down(&mut self, name: &str) -> Result<()> {
        self.send_events(vec![json!({
            "type": "key",
            "data": {
                "down": true,
                "key": {"type": "qcode", "data": name}
            }
        })])
    }

    pub fn send_key_up(&mut self, name: &str) -> Result<()> {
        self.send_events(vec![json!({
            "type": "key",
            "data": {
                "down": false,
                "key": {"type": "qcode", "data": name}
            }
        })])
    }

    pub fn send_line_qcode(&mut self, line: &str) -> Result<()> {
        let mut needs_fallback = false;
        if line.contains('\n') || line.contains('\r') {
            needs_fallback = true;
        }
        let mut mapped: Vec<(String, bool)> = Vec::with_capacity(line.len());
        for ch in line.chars() {
            if ch == '\n' || ch == '\r' {
                continue;
            }
            let Some((command, needs_shift)) = (match ch {
                'a'..='z' => Some((ch.to_string(), false)),
                'A'..='Z' => Some((ch.to_ascii_lowercase().to_string(), true)),
                '0'..='9' => Some((ch.to_string(), false)),
                ' ' => Some(("spc".to_string(), false)),
                '-' => Some(("minus".to_string(), false)),
                '_' => Some(("minus".to_string(), true)),
                '/' => Some(("slash".to_string(), false)),
                '.' => Some(("dot".to_string(), false)),
                ',' => Some(("comma".to_string(), false)),
                ':' => Some(("semicolon".to_string(), true)),
                ';' => Some(("semicolon".to_string(), false)),
                '=' => Some(("equal".to_string(), false)),
                '+' => Some(("equal".to_string(), true)),
                '(' => Some(("9".to_string(), true)),
                ')' => Some(("0".to_string(), true)),
                '[' => Some(("bracket_left".to_string(), false)),
                ']' => Some(("bracket_right".to_string(), false)),
                '{' => Some(("bracket_left".to_string(), true)),
                '}' => Some(("bracket_right".to_string(), true)),
                '\\' => Some(("backslash".to_string(), false)),
                '"' => Some(("apostrophe".to_string(), true)),
                '\'' => Some(("apostrophe".to_string(), false)),
                '!' => Some(("1".to_string(), true)),
                '@' => Some(("2".to_string(), true)),
                '#' => Some(("3".to_string(), true)),
                '$' => Some(("4".to_string(), true)),
                '%' => Some(("5".to_string(), true)),
                '^' => Some(("6".to_string(), true)),
                '&' => Some(("7".to_string(), true)),
                '*' => Some(("8".to_string(), true)),
                '<' => Some(("comma".to_string(), true)),
                '>' => Some(("dot".to_string(), true)),
                '?' => Some(("slash".to_string(), true)),
                '`' => Some(("grave".to_string(), false)),
                '~' => Some(("grave".to_string(), true)),
                _ => None,
            }) else {
                needs_fallback = true;
                break;
            };
            if needs_shift {
                needs_fallback = true;
                break;
            }
            mapped.push((command, needs_shift));
        }

        if prefer_unbatched_qcode_line()
            || qmp_line_requires_unbatched_delivery(
                mapped.len(),
                needs_fallback,
                qmp_batched_line_max_chars(),
            )
        {
            self.send_text_qcode(line)?;
            let enter_gap_ms = if prefer_unbatched_qcode_line() {
                250
            } else {
                8
            };
            std::thread::sleep(Duration::from_millis(enter_gap_ms));
            return self.send_enter_qcode();
        }

        let mut events: Vec<Value> = Vec::with_capacity(mapped.len() * 2 + 2);
        let mut push_qcode = |down: bool, name: &str| {
            events.push(json!({
                "type": "key",
                "data": {
                    "down": down,
                    "key": {"type": "qcode", "data": name}
                }
            }));
        };
        for (command, _needs_shift) in mapped {
            push_qcode(true, &command);
            push_qcode(false, &command);
        }
        push_qcode(true, "ret");
        push_qcode(false, "ret");
        self.send_events(events)
    }

    pub fn send_enter_qcode(&mut self) -> Result<()> {
        self.send_key_down("ret")?;
        std::thread::sleep(Duration::from_millis(QCODE_ENTER_DELAY_MS));
        self.send_key_up("ret")
    }

    pub fn send_text_qcode(&mut self, text: &str) -> Result<()> {
        for ch in text.chars() {
            if ch == '\n' || ch == '\r' {
                self.send_enter_qcode()?;
                std::thread::sleep(Duration::from_millis(QCODE_ENTER_DELAY_MS));
                continue;
            }

            let Some((command, needs_shift)) = ascii_qcode(ch) else {
                continue;
            };

            if needs_shift {
                // NOTE: virtio-keyboard 構成では HMP sendkey が届かないことがあるため、
                // まずは QMP input-send-event で shift を試し、失敗時は旧来の HMP にフォールバックする。
                match self.send_key_down("shift") {
                    Ok(()) => {
                        self.send_key_click(&command)?;
                        std::thread::sleep(Duration::from_millis(QCODE_KEY_DELAY_MS));
                        self.send_key_up("shift")?;
                    }
                    Err(err) => {
                        println!(
                            "⚠️ QMP shift key event failed ({err}); fallback to HMP sendkey shift-{}",
                            command
                        );
                        self.hmp_command(&format!("sendkey shift-{}", command))?;
                        std::thread::sleep(Duration::from_millis(QCODE_KEY_DELAY_MS));
                    }
                }
            } else {
                self.send_key_click(&command)?;
                std::thread::sleep(Duration::from_millis(QCODE_KEY_DELAY_MS));
            }
        }
        Ok(())
    }

    pub fn dump_console_backends(&mut self) -> Result<()> {
        let response = self.send_execute_with_response(
            "qom-list",
            Some(json!({ "path": "/backend" })),
            "qom-list-backend",
            Duration::from_secs(3),
        )?;
        let Some(entries) = response.get("return").and_then(|v| v.as_array()) else {
            println!("ℹ️ QMP backend 一覧が空でした (/backend)");
            return Ok(());
        };
        if entries.is_empty() {
            println!("ℹ️ QMP backend consoles は見つかりませんでした");
            return Ok(());
        }
        println!("ℹ️ QMP console backend 候補一覧:");
        let risky_ok = qmp_risky_probe_allowed();
        for entry in entries {
            let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if !name.starts_with("console") {
                continue;
            }
            let qtype = entry
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let path = format!("/backend/{}", name);
            // NOTE: 一部の backend は qom-get(device/head) に反応せず QEMU が落ちるため、
            // graphic console 以外は安全側で一覧のみ表示する。
            if risky_ok && qtype.contains("qemu-graphic-console") {
                let device = self
                    .qom_get_value(&path, "device")
                    .map(format_qmp_value)
                    .unwrap_or_else(|| "-".to_string());
                let head = self
                    .qom_get_value(&path, "head")
                    .map(format_qmp_value)
                    .unwrap_or_else(|| "-".to_string());
                println!("  • {path} (type={qtype}) device={device} head={head}");
            } else {
                println!("  • {path} (type={qtype})");
            }
        }
        Ok(())
    }

    pub fn dump_input_bindings(&mut self) -> Result<()> {
        if !qmp_risky_probe_allowed() {
            println!("ℹ️ QMP input binding probe skipped (risky probes disabled)");
            return Ok(());
        }
        let targets = [
            "/machine/peripheral/virtio-kbd0",
            "/machine/peripheral/virtio-tablet0",
        ];
        println!("ℹ️ QMP input binding 確認:");
        for path in targets {
            let realized = self
                .qom_get_value(path, "realized")
                .map(format_qmp_value)
                .unwrap_or_else(|| "-".to_string());
            let display = self
                .qom_get_value(path, "display")
                .map(format_qmp_value)
                .unwrap_or_else(|| "-".to_string());
            let head = self
                .qom_get_value(path, "head")
                .map(format_qmp_value)
                .unwrap_or_else(|| "-".to_string());
            println!("  • {path} realized={realized} display={display} head={head}");
        }
        Ok(())
    }

    pub fn query_status(&mut self) -> Result<Value> {
        self.query_status_within(Duration::from_secs(2))
    }

    /// `query-status` with the caller's reply deadline.
    pub fn query_status_within(&mut self, max_wait: Duration) -> Result<Value> {
        self.send_execute_with_response("query-status", None, "query-status", max_wait)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn from_connected_unix(stream: UnixStream) -> Result<Self> {
        Self::from_connected_unix_with_timeout(stream, Duration::from_secs(3))
    }

    #[cfg(all(test, unix))]
    pub(crate) fn from_connected_unix_with_timeout(
        stream: UnixStream,
        total_wait: Duration,
    ) -> Result<Self> {
        Self::from_connected_unix_with_timeout_and_tick(stream, total_wait, || Ok(()))
    }

    #[cfg(unix)]
    pub(crate) fn from_connected_unix_with_timeout_and_tick<F>(
        stream: UnixStream,
        total_wait: Duration,
        mut tick: F,
    ) -> Result<Self>
    where
        F: FnMut() -> Result<()>,
    {
        if total_wait.is_zero() {
            bail!("exact QMP Unix stream handshake timeout must be non-zero");
        }
        // Darwin rejects SO_RCVTIMEO/SO_SNDTIMEO after Unix peer EOF. Poll a
        // nonblocking owned stream so EOF is observed through the actual read.
        stream
            .set_nonblocking(true)
            .context("exact QMP Unix nonblocking setup failed")?;
        let reader_stream = stream
            .try_clone()
            .context("exact QMP Unix stream clone failed")?;
        let mut conn = Self {
            stream,
            reader: BufReader::new(reader_stream),
            pending_read: Vec::new(),
            pending_replies: VecDeque::new(),
            pending_events: VecDeque::new(),
            input_device_status: HashMap::new(),
            input_device_cache: None,
        };
        conn.initialize_with_timeout_and_tick(total_wait, &mut tick)?;
        Ok(conn)
    }

    fn initialize_with_timeout_and_tick<F>(
        &mut self,
        total_wait: Duration,
        tick: &mut F,
    ) -> Result<()>
    where
        F: FnMut() -> Result<()>,
    {
        let deadline = Instant::now()
            .checked_add(total_wait)
            .context("QMP handshake deadline overflow")?;
        let greeting = self.wait_for_message_until("QMP greeting", deadline, total_wait, tick)?;
        if greeting.get("QMP").is_none() {
            bail!("QMP greeting が取得できませんでした: {greeting:?}");
        }
        let capabilities = self.prepare_execute_payload("qmp_capabilities", None);
        self.write_json_until(&capabilities, deadline)?;
        let response =
            self.wait_for_message_until("qmp_capabilities", deadline, total_wait, tick)?;
        if response.get("return").is_none() {
            bail!("QMP コマンド qmp_capabilities にエラー応答: {response}");
        }
        Ok(())
    }

    pub fn send_execute_with_response(
        &mut self,
        command: &str,
        arguments: Option<Value>,
        label: &str,
        max_wait: Duration,
    ) -> Result<Value> {
        if let Some(response) = self.maybe_keyboard_serial_bridge(command, arguments.as_ref())? {
            return Ok(response);
        }
        let payload = self.prepare_execute_payload(command, arguments);
        self.write_json(&payload)
            .with_context(|| format!("QMP コマンド {command} の送信に失敗しました"))?;
        self.wait_for_return(label, max_wait)
    }

    /// Fixed-program key batch: no serial bridge, no device/head injection and
    /// no argument sanitizing. Returns the exact QMP reply for the caller to
    /// classify; any read failure is an unknown effect.
    #[cfg(unix)]
    pub(crate) fn send_fixed_input_event_batch_v1(
        &mut self,
        arguments: Value,
        label: &str,
        max_wait: Duration,
    ) -> Result<Value> {
        let payload = json!({"execute": "input-send-event", "arguments": arguments});
        self.write_json(&payload)
            .with_context(|| format!("QMP fixed input {label} write failed"))?;
        self.wait_for_message(label, max_wait)
    }

    #[cfg(unix)]
    pub(crate) fn capture_dawn_scanout_ppm(
        &mut self,
        filename: &Path,
        ordinal: usize,
        max_wait: Duration,
        verify_written_frame: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let id = format!("dawn-scanout-{ordinal}");
        ensure!(
            filename.is_absolute()
                && filename.to_str().is_some()
                && filename.file_name().and_then(|name| name.to_str()) == Some("dawn-scanout.ppm")
                && !max_wait.is_zero()
                && max_wait <= Duration::from_secs(4),
            "DAWN_SCANOUT_QMP_ARGUMENTS_INVALID"
        );
        let deadline = Instant::now() + max_wait;
        let request = json!({"execute":"screendump","arguments":{"device":"video0","head":0,"filename":filename},"id":id});
        let reply = self.dawn_request(request, &id, max_wait.min(Duration::from_secs(2)));
        if let Err(error) = reply {
            // A timeout while writing the command leaves its effect unknown.
            // Only a read deadline and the complete output of this one request
            // permit us to finish reading its original reply.
            if error.downcast_ref::<QmpReadDeadline>().is_none() {
                return Err(error);
            }
            verify_written_frame().context("DAWN_SCANOUT_WRITE_NOT_COMPLETE_AT_REPLY_DEADLINE")?;
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(error)?;
            let raw = self
                .read_fixed_graphics_reply(&id, deadline, remaining, 16 * 1024)
                .context("DAWN_SCANOUT_WRITTEN_BUT_REPLY_MISSING")?;
            Self::validate_dawn_reply(&raw, &id)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn dawn_input(
        &mut self,
        devices: DawnInputDevices,
        events: &[Value],
        ordinal: usize,
        max_wait: Duration,
    ) -> Result<()> {
        // The emulated device drops an entire SYN_REPORT batch when the guest
        // has not replenished enough event descriptors. QMP still returns {}.
        let keyboard = events.first().is_some_and(|e| e["type"] == "key");
        ensure!(
            !events.is_empty() && events.iter().all(|e| (e["type"] == "key") == keyboard),
            "DAWN_INPUT_DEVICE_MIX"
        );
        // Dawn uses the fixed PCI/IOMMU input profile. Query its VirtIODevice child.
        let path = devices.queue(keyboard);
        let deadline = Instant::now()
            .checked_add(max_wait)
            .context("DAWN_INPUT_DEADLINE")?;
        let budget = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .context("DAWN_INPUT_QUEUE_BACKPRESSURE")
        };
        let before = self.dawn_input_queue(path, &format!("dawn-before-{ordinal}"), budget()?)?;
        let required = u16::try_from(events.len() + 1)?;
        for attempt in 0u32.. {
            let id = format!("dawn-input-{ordinal}-{attempt}");
            self.dawn_request(
                json!({"execute":"input-send-event","arguments":{"events":events},"id":id}),
                &id,
                budget()?,
            )?;
            let after =
                self.dawn_input_queue(path, &format!("dawn-after-{ordinal}-{attempt}"), budget()?)?;
            ensure!(before.0 == after.0, "DAWN_INPUT_QUEUE_REPLACED");
            match after.1.wrapping_sub(before.1) {
                n if n == required => return Ok(()),
                // VirtIOInput rewinds every descriptor before dropping the
                // whole report. Only an observed zero delivery permits replay.
                0 => std::thread::sleep(std::time::Duration::from_millis(2).min(budget()?)),
                _ => anyhow::bail!("DAWN_INPUT_QUEUE_PARTIAL_OR_FOREIGN_EFFECT"),
            }
        }
        unreachable!()
    }

    #[cfg(unix)]
    fn dawn_input_queue(
        &mut self,
        path: &str,
        id: &str,
        max_wait: Duration,
    ) -> Result<([u64; 4], u16)> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Reply {
            id: String,
            #[serde(rename = "return")]
            queue: Queue,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct Queue {
            queue_index: u16,
            inuse: u32,
            vring_num: u16,
            vring_desc: u64,
            vring_avail: u64,
            vring_used: u64,
            used_idx: u16,
            last_avail_idx: u16,
        }
        ensure!(self.pending_replies.is_empty(), "DAWN_INPUT_QMP_NOT_OWNED");
        let deadline = Instant::now()
            .checked_add(max_wait)
            .context("DAWN_INPUT_DEADLINE")?;
        self.write_json_until(&json!({"execute":"x-query-virtio-queue-status","arguments":{"path":path,"queue":0},"id":id}),deadline)?;
        let raw = self.read_fixed_graphics_reply(id, deadline, max_wait, 16 * 1024)?;
        let reply: Reply = serde_json::from_str(&raw)
            .with_context(|| format!("DAWN_INPUT_QUEUE_REPLY_INVALID {path}"))?;
        let q = reply.queue;
        ensure!(
            reply.id == id
                && q.queue_index == 0
                && q.inuse == 0
                && q.vring_num > 0
                && q.vring_desc != 0
                && q.vring_avail != 0
                && q.vring_used != 0
                && q.used_idx == q.last_avail_idx,
            "DAWN_INPUT_QUEUE_INVALID"
        );
        Ok((
            [
                q.vring_desc,
                q.vring_avail,
                q.vring_used,
                u64::from(q.vring_num),
            ],
            q.used_idx,
        ))
    }

    #[cfg(unix)]
    fn dawn_request(&mut self, request: Value, id: &str, max_wait: Duration) -> Result<()> {
        ensure!(
            self.pending_replies.is_empty(),
            "DAWN_SCANOUT_QMP_UNIX_REPLY_CUSTODY_REQUIRED"
        );
        let deadline = Instant::now()
            .checked_add(max_wait)
            .context("DAWN_SCANOUT_QMP_DEADLINE_OVERFLOW")?;
        self.write_json_until(&request, deadline)?;
        let raw = self.read_fixed_graphics_reply(id, deadline, max_wait, 16 * 1024)?;
        Self::validate_dawn_reply(&raw, id)
    }

    #[cfg(unix)]
    fn validate_dawn_reply(raw: &str, id: &str) -> Result<()> {
        let reply: ExactEmptyQmpReply =
            serde_json::from_str(raw).context("DAWN_SCANOUT_QMP_REPLY_INVALID")?;
        ensure!(reply.id == id, "DAWN_SCANOUT_QMP_REPLY_ID_MISMATCH");
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn capture_target_failure_cpus(&mut self) -> Result<Value> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Reply {
            id: String,
            #[serde(rename = "return")]
            result: Value,
        }

        // Terminal observation only. Never reconnect, resume, or retry an
        // unknown stop. All four requests share one read AND write deadline.
        ensure!(self.pending_replies.is_empty(), "TARGET_QMP_REPLY_PENDING");
        let budget = Duration::from_secs(2);
        let deadline = Instant::now() + budget;
        super::run::gpu_failure_snapshot::observe_with(|command, args| {
            let id = format!("target-failure-{command}");
            let mut request = self.prepare_execute_payload(command, args);
            request["id"] = json!(id);
            self.write_json_until(&request, deadline)?;
            let raw = self.read_fixed_graphics_reply(&id, deadline, budget, 128 * 1024)?;
            let reply: Reply = serde_json::from_str(&raw)?;
            ensure!(reply.id == id, "TARGET_QMP_REPLY_ID_MISMATCH");
            ensure!(Instant::now() < deadline, "TARGET_QMP_SNAPSHOT_DEADLINE");
            Ok(reply.result)
        })
    }

    #[cfg(unix)]
    fn read_fixed_graphics_reply(
        &mut self,
        label: &str,
        deadline: Instant,
        max_wait: Duration,
        limit: usize,
    ) -> Result<String> {
        let mut events = 0;
        loop {
            let line = self.read_qmp_line_bounded_until(
                label,
                deadline,
                max_wait,
                &mut || Ok(()),
                Some(limit),
            )?;
            if line.trim().is_empty() {
                continue;
            }
            // Only events are routed here. The original response, including
            // duplicate/malformed fields, is retained for the strict decoder.
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if value.get("event").is_some() {
                    events += 1;
                    ensure!(events <= 8, "NATIVE_GPU_QUERY_EVENT_BOUND");
                    self.pending_events.push_back(value);
                    continue;
                }
            }
            return Ok(line);
        }
    }

    pub fn send_execute_with_response_allow_error(
        &mut self,
        command: &str,
        arguments: Option<Value>,
        label: &str,
        max_wait: Duration,
    ) -> Result<Value> {
        if let Some(response) = self.maybe_keyboard_serial_bridge(command, arguments.as_ref())? {
            return Ok(response);
        }
        let payload = self.prepare_execute_payload(command, arguments);
        self.write_json(&payload)
            .with_context(|| format!("QMP コマンド {command} の送信に失敗しました"))?;
        self.wait_for_message(label, max_wait)
    }

    fn prepare_execute_payload(&mut self, command: &str, arguments: Option<Value>) -> Value {
        let mut payload = json!({"execute": command});
        if let Some(arguments) = arguments {
            let arguments = if command == "input-send-event" {
                sanitize_input_send_event_arguments(arguments)
            } else {
                arguments
            };
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("arguments".to_string(), arguments);
            }
        }
        payload
    }

    fn qom_get_value(&mut self, path: &str, property: &str) -> Option<Value> {
        match self.send_execute_with_response(
            "qom-get",
            Some(json!({ "path": path, "property": property })),
            "qom-get",
            Duration::from_secs(3),
        ) {
            Ok(resp) => resp.get("return").cloned(),
            Err(err) => {
                println!(
                    "⚠️ qom-get {}.{} 取得に失敗しました: {}",
                    path, property, err
                );
                None
            }
        }
    }

    pub fn send_text_hmp(&mut self, text: &str) -> Result<()> {
        for ch in text.chars() {
            if ch == '\r' || ch == '\n' {
                continue;
            }

            let (command, needs_shift) = match ch {
                'a'..='z' => (ch.to_string(), false),
                'A'..='Z' => (ch.to_ascii_lowercase().to_string(), true),
                '0'..='9' => (ch.to_string(), false),
                ' ' => ("spc".to_string(), false),
                '-' => ("minus".to_string(), false),
                '_' => ("minus".to_string(), true),
                '/' => ("slash".to_string(), false),
                '.' => ("dot".to_string(), false),
                ',' => ("comma".to_string(), false),
                ':' => ("semicolon".to_string(), true),
                ';' => ("semicolon".to_string(), false),
                '=' => ("equal".to_string(), false),
                '+' => ("equal".to_string(), true),
                '(' => ("9".to_string(), true),
                ')' => ("0".to_string(), true),
                '[' => ("bracket_left".to_string(), false),
                ']' => ("bracket_right".to_string(), false),
                '{' => ("bracket_left".to_string(), true),
                '}' => ("bracket_right".to_string(), true),
                '\\' => ("backslash".to_string(), false),
                '"' => ("apostrophe".to_string(), true),
                '\'' => ("apostrophe".to_string(), false),
                '!' => ("1".to_string(), true),
                '@' => ("2".to_string(), true),
                '#' => ("3".to_string(), true),
                '$' => ("4".to_string(), true),
                '%' => ("5".to_string(), true),
                '^' => ("6".to_string(), true),
                '&' => ("7".to_string(), true),
                '*' => ("8".to_string(), true),
                '<' => ("comma".to_string(), true),
                '>' => ("dot".to_string(), true),
                '?' => ("slash".to_string(), true),
                '`' => ("grave".to_string(), false),
                '~' => ("grave".to_string(), true),
                _ => continue,
            };

            let hmp_cmd = if needs_shift {
                format!("sendkey shift-{}", command)
            } else {
                format!("sendkey {}", command)
            };
            self.hmp_command(&hmp_cmd)?;
            std::thread::sleep(Duration::from_millis(12));
        }
        Ok(())
    }

    fn write_json(&mut self, payload: &Value) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(2))
            .context("QMP write deadline overflow")?;
        self.write_json_until(payload, deadline)
    }

    fn write_json_until(&mut self, payload: &Value, deadline: Instant) -> Result<()> {
        let mut buf = serde_json::to_vec(payload)?;
        buf.push(b'\n');
        write_qmp_unix_until(&mut self.stream, &buf, deadline)
            .context("QMP への JSON 送信に失敗しました")
    }

    fn wait_for_message(&mut self, label: &str, timeout: Duration) -> Result<Value> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .context("QMP response deadline overflow")?;
        self.wait_for_message_until(label, deadline, timeout, &mut || Ok(()))
    }

    fn wait_for_message_until<F>(
        &mut self,
        label: &str,
        deadline: Instant,
        timeout: Duration,
        tick: &mut F,
    ) -> Result<Value>
    where
        F: FnMut() -> Result<()>,
    {
        loop {
            tick()?;
            if let Some(msg) = self.pending_replies.pop_front() {
                return Ok(msg);
            }
            let line = self.read_qmp_line_until(label, deadline, timeout, tick)?;
            if line.trim().is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(&line)
                .with_context(|| format!("QMP 応答の JSON 解析に失敗しました: {line}"))?;
            if value.get("event").is_some() {
                println!("ℹ️ QMP event: {}", value);
                let event_name = value
                    .get("event")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let shutdown = event_name == "SHUTDOWN";
                self.pending_events.push_back(value);
                if shutdown {
                    println!("ℹ️ QEMU SHUTDOWN 受信。pending replies をクリアします");
                    self.pending_replies.clear();
                }
                continue;
            }
            if value.get("return").is_some() || value.get("error").is_some() {
                return Ok(value);
            }
            self.pending_replies.push_back(value);
        }
    }

    fn read_qmp_line_until<F>(
        &mut self,
        label: &str,
        deadline: Instant,
        timeout: Duration,
        tick: &mut F,
    ) -> Result<String>
    where
        F: FnMut() -> Result<()>,
    {
        self.read_qmp_line_bounded_until(label, deadline, timeout, tick, None)
    }

    fn read_qmp_line_bounded_until<F>(
        &mut self,
        label: &str,
        deadline: Instant,
        timeout: Duration,
        tick: &mut F,
        limit: Option<usize>,
    ) -> Result<String>
    where
        F: FnMut() -> Result<()>,
    {
        loop {
            ensure!(
                limit.is_none_or(|n| self.pending_read.len() <= n),
                "NATIVE_GPU_QMP_RAW_RESPONSE_TOO_LARGE"
            );
            tick()?;
            let now = Instant::now();
            if now >= deadline {
                return Err(QmpReadDeadline {
                    label: label.to_owned(),
                    timeout,
                }
                .into());
            }
            let remaining = deadline.duration_since(now);
            // A line already whole in the buffer is read without waiting for
            // the socket, which may have nothing more to give.
            if self.reader.buffer().is_empty() {
                match poll_qmp_unix(
                    self.reader.get_ref().as_raw_fd(),
                    libc::POLLIN,
                    remaining.min(Duration::from_millis(250)),
                ) {
                    Ok(true) => (),
                    Ok(false) => continue,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("{label}: QMP Unix poll failed"));
                    }
                }
            }
            let available = limit.map(|n| n.saturating_sub(self.pending_read.len()) + 1);
            let read_res = match available {
                Some(n) => std::io::Read::take(&mut self.reader, n as u64)
                    .read_until(b'\n', &mut self.pending_read),
                None => self.reader.read_until(b'\n', &mut self.pending_read),
            };
            match read_res {
                Ok(0) => bail!("{label}: QMP peer closed before a complete response"),
                Ok(_) => {
                    ensure!(
                        limit.is_none_or(|n| self.pending_read.len() <= n),
                        "NATIVE_GPU_QMP_RAW_RESPONSE_TOO_LARGE"
                    );
                    if !self.pending_read.ends_with(b"\n") {
                        continue;
                    }
                    let bytes = std::mem::take(&mut self.pending_read);
                    return String::from_utf8(bytes)
                        .with_context(|| format!("{label}: QMP response is not UTF-8"));
                }
                Err(err) if retryable_qmp_read_error(&err) => continue,
                Err(err) => return Err(err).with_context(|| format!("{label}: QMP read failed")),
            }
        }
    }

    fn wait_for_return(&mut self, label: &str, timeout: Duration) -> Result<Value> {
        let value = self.wait_for_message(label, timeout)?;
        if value.get("return").is_some() {
            Ok(value)
        } else {
            bail!("QMP コマンド {label} にエラー応答: {value}");
        }
    }

    fn wait_for_return_or_shutdown(&mut self, label: &str, timeout: Duration) -> Result<Value> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .context("QMP response deadline overflow")?;
        self.wait_for_terminal_reply_until(label, deadline, timeout, |_| true)
    }

    fn wait_for_terminal_reply_until(
        &mut self,
        label: &str,
        deadline: Instant,
        timeout: Duration,
        mut matches_reply: impl FnMut(&Value) -> bool,
    ) -> Result<Value> {
        loop {
            if let Some(msg) = self.pending_replies.pop_front() {
                if matches_reply(&msg) {
                    return Ok(msg);
                }
                continue;
            }
            let line = self.read_qmp_line_until(label, deadline, timeout, &mut || Ok(()))?;
            if line.trim().is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(&line)
                .with_context(|| format!("QMP 応答の JSON 解析に失敗しました: {line}"))?;
            if value.get("event").is_some() {
                println!("ℹ️ QMP event: {}", value);
                let event_name = value
                    .get("event")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let shutdown = event_name == "SHUTDOWN";
                self.pending_events.push_back(value.clone());
                if shutdown {
                    return Ok(json!({
                        "return": {
                            "terminal_event": "SHUTDOWN",
                            "shutdown_event": value,
                        }
                    }));
                }
                continue;
            }
            if value.get("return").is_some() || value.get("error").is_some() {
                if matches_reply(&value) {
                    return Ok(value);
                }
                continue;
            }
            self.pending_replies.push_back(value);
        }
    }

    /// Consume only reset notifications on the private desktop connection.
    /// Keep other events in their original order for their normal consumers.
    pub(crate) fn take_desktop_resets(&mut self) -> Result<u64> {
        let mut events = std::mem::take(&mut self.pending_events);
        let fresh = self.drain_events();
        events.extend(fresh?);
        let before = events.len();
        events.retain(|event| event["event"] != "RESET");
        let count = before - events.len();
        self.pending_events = events;
        Ok(count as u64)
    }

    /// Drain pending QMP events (best effort). Returns collected events if any.
    pub fn drain_events(&mut self) -> Result<Vec<Value>> {
        let mut events = Vec::new();
        let had_pending_events = !self.pending_events.is_empty();
        events.extend(self.pending_events.drain(..));
        if had_pending_events || !self.pending_replies.is_empty() {
            return Ok(events);
        }
        while let Ok(msg) = self.wait_for_message("drain-events", Duration::from_millis(1)) {
            events.extend(self.pending_events.drain(..));
            if msg.get("event").is_some() {
                events.push(msg);
            } else {
                // push back non-event replies for later waits
                self.pending_replies.push_front(msg);
                break;
            }
        }
        events.extend(self.pending_events.drain(..));
        Ok(events)
    }

    fn input_device_known(&mut self, device: &str) -> Option<bool> {
        let key = device.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(hit) = self.input_device_status.get(key) {
            return Some(*hit);
        }
        let result = self.probe_input_device(key);
        if let Some(hit) = result {
            self.input_device_status.insert(key.to_string(), hit);
        }
        result
    }

    fn probe_input_device(&mut self, device: &str) -> Option<bool> {
        if let Some(realized) = self.probe_qom_realized(device) {
            return Some(realized);
        }
        let candidates = self.query_input_device_candidates()?;
        let found = candidates.iter().any(|cand| device_matches(cand, device));
        if found { Some(true) } else { None }
    }

    fn probe_qom_realized(&mut self, device: &str) -> Option<bool> {
        if !qmp_risky_probe_allowed() {
            return None;
        }
        let path = format!("/machine/peripheral/{}", device);
        match self.send_execute_with_response(
            "qom-get",
            Some(json!({ "path": path, "property": "realized" })),
            "qom-get",
            Duration::from_secs(2),
        ) {
            Ok(resp) => resp.get("return").map(|v| v.as_bool().unwrap_or(true)),
            Err(_) => None,
        }
    }

    fn query_input_device_candidates(&mut self) -> Option<Vec<String>> {
        if let Some(cache) = self.input_device_cache.clone() {
            return Some(cache);
        }
        let resp = self
            .send_execute_with_response(
                "query-input-devices",
                None,
                "query-input-devices",
                Duration::from_secs(2),
            )
            .ok()?;
        let mut out = Vec::new();
        if let Some(ret) = resp.get("return") {
            collect_string_fields(ret, &mut out);
        }
        if out.is_empty() {
            self.input_device_cache = Some(Vec::new());
            return Some(Vec::new());
        }
        self.input_device_cache = Some(out.clone());
        Some(out)
    }
}

fn format_qmp_value(value: Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => format!("{}", b),
        Value::Number(n) => format!("{}", n),
        Value::String(s) => s,
        Value::Array(arr) => format!("[{}]", arr.len()),
        Value::Object(_) => "{...}".to_string(),
    }
}

fn device_matches(candidate: &str, target: &str) -> bool {
    if candidate == target {
        return true;
    }
    let cand_leaf = qom_path_leaf(candidate);
    if cand_leaf == target {
        return true;
    }
    let target_leaf = qom_path_leaf(target);
    candidate == target_leaf
}

fn pick_input_device(candidates: &[String]) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let mut best: Option<String> = None;
    let mut best_score: i32 = -1;
    for cand in candidates {
        let leaf = qom_path_leaf(cand).trim();
        if leaf.is_empty() {
            continue;
        }
        let lowered = leaf.to_ascii_lowercase();
        let score = if lowered.contains("virtio-kbd")
            || lowered.contains("virtio-keyboard")
            || lowered.contains("usb-kbd")
            || lowered.contains("usbkbd")
        {
            3
        } else if lowered.contains("kbd") || lowered.contains("keyboard") {
            2
        } else if lowered.contains("key") {
            1
        } else {
            0
        };
        if score > best_score {
            best_score = score;
            best = normalize_qmp_device(leaf.to_string());
            if best_score >= 3 {
                break;
            }
        }
    }
    if best.is_none() {
        let leaf = qom_path_leaf(&candidates[0]).trim();
        if !leaf.is_empty() {
            best = normalize_qmp_device(leaf.to_string());
        }
    }
    best
}

fn collect_string_fields(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.to_string()),
        Value::Array(arr) => {
            for v in arr {
                collect_string_fields(v, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_string_fields(v, out);
            }
        }
        _ => {}
    }
}
