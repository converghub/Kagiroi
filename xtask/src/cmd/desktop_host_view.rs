//! The launcher's side of HostView V1 (`libos_common::host_view`): reads
//! `GET /owner/desktop-view` of the work server on this Mac and writes what
//! it says into the desktop's serial input.
//!
//! One way and display only. Nothing is asked of the guest and nothing the
//! guest does is read here: the only thing taken from the run is QEMU's own
//! reset count on the launcher's private QMP connection (`boot_epoch`), so a
//! line a guest program prints cannot start, stop or steer the writing. A
//! server that does not answer is said as such; what it said before is never
//! repeated as if it were new.

use anyhow::{Context, Result, ensure};
use libos_common::host_view::{
    HOST_VIEW_MAX_WIRE, HostViewFactsV1, HostViewHeaderV1, HostViewKindV1, HostViewOperationV1,
    HostViewRowV1, HostViewSourceV1, HostViewTextV1, encode_host_view,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Compiles the receiver into DisplayOS; `run --desktop --workbench` sets it
/// for the build and every other run removes it.
pub(crate) const BUILD_ENV: &str = "KAGIROI_DESKTOP_HOST_VIEW";
const SOURCE_SCHEMA: &str = "kagiroi.desktop.host_view.source.v1";
const SOURCE_PATH: &str = "/owner/desktop-view";
const MAX_BODY: usize = 16 * 1024;
const MAX_HEAD: usize = 8 * 1024;
const POLL: Duration = Duration::from_secs(2);
const ANSWER_LIMIT: Duration = Duration::from_millis(1_500);
/// A snapshot goes out when the facts changed, and at least this often.
const SNAPSHOT_EVERY: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(200);

/// What `--workbench` and `--session-ends-unix-ms` asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostViewOptions {
    pub(crate) port: u16,
    pub(crate) session_ends_unix_ms: u64,
}

impl HostViewOptions {
    /// Only this Mac's loopback: the work server listens nowhere else.
    pub(crate) fn parse(workbench: &str, session_ends_unix_ms: u64) -> Result<Self> {
        let port = workbench
            .strip_prefix("127.0.0.1:")
            .filter(|port| port.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .with_context(|| {
                format!(
                    "DESKTOP_WORKBENCH_ADDRESS_INVALID: {workbench} (作業サーバーの 127.0.0.1:PORT を指定してください)"
                )
            })?;
        Ok(Self {
            port,
            session_ends_unix_ms,
        })
    }
}

/// The lane takes the UART's input away from the legacy serial keyboard, so
/// a run that types over serial can not have it.
pub(crate) fn validate(autoscript: Option<&str>, serial_input: bool) -> Result<()> {
    ensure!(
        autoscript.is_none_or(|script| script.trim().is_empty()) && !serial_input,
        "DESKTOP_WORKBENCH_OWNS_SERIAL_INPUT: --workbench は --autoscript、--serial-input と一緒に使えません"
    );
    Ok(())
}

// ---- the server's answer ------------------------------------------------------

#[derive(Deserialize)]
struct SourceAnswer {
    ok: bool,
    schema: String,
    observed_unix_ms: u64,
    installation_tag: String,
    generation_tag: String,
    generation: String,
    generation_ends_unix_ms: u64,
    entrance: String,
    owner_step: String,
    owner_step_count: u64,
    counts: SourceCounts,
    rows: Vec<SourceRow>,
}

#[derive(Deserialize)]
struct SourceCounts {
    open_tasks: u64,
    awaiting_review: u64,
    pending_applications: u64,
    unknown_results: u64,
    unreadable_records: u64,
    residents: u64,
}

#[derive(Deserialize)]
struct SourceOperation {
    kind: String,
    state: String,
}

#[derive(Deserialize)]
struct SourceRow {
    row_ref: u8,
    row_key: String,
    tag: String,
    name: String,
    intent: String,
    task_state: String,
    external_status: String,
    record: String,
    scope: String,
    pen: bool,
    role: String,
    resident_state: String,
    provider: String,
    provider_verified: bool,
    rung: u8,
    attached: bool,
    verification: String,
    verification_revision: Option<u64>,
    operation: Option<SourceOperation>,
    stop: String,
    station: u8,
    waiting: String,
    cancel_requested: bool,
    expired: bool,
    handoff_open: bool,
    reflection_hold: bool,
    presence_warning: bool,
    changed_files: Option<u64>,
    revision: u64,
    operations: Vec<String>,
    sequence: u64,
    expires_unix_ms: u64,
}

fn u8_of(value: u64) -> u8 {
    value.min(u64::from(u8::MAX)) as u8
}

fn u16_of(value: u64) -> u16 {
    value.min(u64::from(u16::MAX)) as u16
}

fn tag8(text: &str) -> Option<[u8; 8]> {
    hex::decode(text).ok()?.try_into().ok()
}

impl SourceRow {
    fn facts(&self) -> Option<HostViewRowV1> {
        use libos_common::host_view as view;
        // No path verifies a provider; an answer that says so is not one
        // this desktop has words for.
        if self.scope != "mac_host_only"
            || self.provider_verified
            || self.rung > 5
            || self.station > 5
            || self.tag.len() != 4
        {
            return None;
        }
        Some(HostViewRowV1 {
            row_ref: self.row_ref,
            row_key: tag8(&self.row_key)?,
            tag: u16::from_str_radix(&self.tag, 16).ok()?,
            task_state: view::HostViewTaskStateV1::from_word(&self.task_state)?,
            external_status: view::HostViewExternalStatusV1::from_word(&self.external_status)?,
            record: view::HostViewRecordV1::from_word(&self.record)?,
            pen: self.pen,
            role: view::HostViewRoleV1::from_word(&self.role)?,
            resident: view::HostViewResidentV1::from_word(&self.resident_state)?,
            provider: view::HostViewProviderV1::from_word(&self.provider)?,
            rung: self.rung,
            attached: self.attached,
            verification: view::HostViewVerificationV1::from_word(&self.verification)?,
            verification_revision: self.verification_revision.map(u16_of),
            operation: match &self.operation {
                None => None,
                Some(open) => Some((
                    HostViewOperationV1::from_word(&open.kind)?,
                    view::HostViewOperationStateV1::from_word(&open.state)?,
                )),
            },
            stop: view::HostViewStopV1::from_word(&self.stop)?,
            station: self.station,
            waiting: view::HostViewStepV1::from_word(&self.waiting)?,
            cancel_requested: self.cancel_requested,
            expired: self.expired,
            handoff_open: self.handoff_open,
            reflection_hold: self.reflection_hold,
            presence_warning: self.presence_warning,
            changed_files: self.changed_files.map(u8_of),
            revision: u16_of(self.revision),
            operations: self.operations.iter().try_fold(0, |bits, word| {
                HostViewOperationV1::from_word(word).map(|operation| bits | operation.bit())
            })?,
            sequence: self.sequence.min(u64::from(u32::MAX)) as u32,
            expires_unix_ms: self.expires_unix_ms,
            intent: HostViewTextV1::stripped(&self.intent),
            name: HostViewTextV1::stripped(&self.name),
        })
    }
}

/// The facts of an answer; `None` when any part of it is not what the
/// contract says.
fn read_answer(body: &[u8]) -> Option<HostViewFactsV1> {
    use libos_common::host_view as view;
    let answer: SourceAnswer = serde_json::from_slice(body).ok()?;
    if !answer.ok
        || answer.schema != SOURCE_SCHEMA
        || answer.rows.len() as u64 > answer.counts.residents
    {
        return None;
    }
    let mut facts = HostViewFactsV1::without_answer(HostViewSourceV1::Reachable);
    facts.generation = view::HostViewGenerationV1::from_word(&answer.generation)?;
    facts.entrance = view::HostViewEntranceV1::from_word(&answer.entrance)?;
    facts.owner_step = view::HostViewStepV1::from_word(&answer.owner_step)?;
    facts.owner_step_count = u8_of(answer.owner_step_count);
    facts.open_tasks = u8_of(answer.counts.open_tasks);
    facts.awaiting_review = u8_of(answer.counts.awaiting_review);
    facts.pending_applications = u8_of(answer.counts.pending_applications);
    facts.unknown_results = u8_of(answer.counts.unknown_results);
    facts.unreadable_records = u8_of(answer.counts.unreadable_records);
    facts.residents = u8_of(answer.counts.residents);
    facts.observed_unix_ms = answer.observed_unix_ms;
    facts.generation_ends_unix_ms = answer.generation_ends_unix_ms;
    facts.installation_tag = tag8(&answer.installation_tag)?;
    facts.generation_tag = tag8(&answer.generation_tag)?;
    for (at, row) in answer.rows.iter().enumerate() {
        if usize::from(row.row_ref) != at + 1 || !facts.push_row(row.facts()?) {
            return None;
        }
    }
    Some(facts)
}

/// What one poll came to.
#[derive(Debug, PartialEq, Eq)]
enum Poll {
    Facts(Box<HostViewFactsV1>),
    /// The server is there and did not answer now: nothing new is known.
    Nothing,
}

fn poll(port: u16, run_code: &str) -> Poll {
    let without = |source| Poll::Facts(Box::new(HostViewFactsV1::without_answer(source)));
    match fetch(port, run_code) {
        Ok((200, body)) => match read_answer(&body) {
            Some(facts) => Poll::Facts(Box::new(facts)),
            None => without(HostViewSourceV1::Unreadable),
        },
        Ok((409 | 503, _)) => Poll::Nothing,
        Ok(_) => without(HostViewSourceV1::Unreadable),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            without(HostViewSourceV1::NotRunning)
        }
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            without(HostViewSourceV1::Unreadable)
        }
        Err(_) => Poll::Nothing,
    }
}

/// One GET. The whole exchange, not each read, has the time limit.
fn fetch(port: u16, run_code: &str) -> io::Result<(u16, Vec<u8>)> {
    let deadline = Instant::now() + ANSWER_LIMIT;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    };
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, left()?)?;
    stream.set_write_timeout(Some(left()?))?;
    stream.write_all(
        format!(
            "GET {SOURCE_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nKagiroi-Desktop-Run: {run_code}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        stream.set_read_timeout(Some(left()?))?;
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..read]);
        if answer.len() > MAX_HEAD + MAX_BODY {
            return Err(invalid());
        }
    }
    let head_len = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .filter(|at| *at <= MAX_HEAD)
        .ok_or_else(invalid)?;
    let body = answer.split_off(head_len + 4);
    let head = std::str::from_utf8(&answer[..head_len]).map_err(|_| invalid())?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix("HTTP/1.1 "))
        .and_then(|line| line.get(..3))
        .and_then(|code| code.parse().ok())
        .ok_or_else(invalid)?;
    let length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok());
    if body.len() > MAX_BODY || length != Some(body.len()) {
        return Err(invalid());
    }
    Ok((status, body))
}

// ---- the lane -----------------------------------------------------------------

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            since.as_millis().min(u128::from(u64::MAX)) as u64
        })
}

/// This Mac's offset from UTC now, in minutes.
#[cfg(unix)]
fn tz_offset_min() -> i16 {
    let now = (unix_ms() / 1000) as libc::time_t;
    let mut local = std::mem::MaybeUninit::<libc::tm>::zeroed();
    if unsafe { libc::localtime_r(&now, local.as_mut_ptr()) }.is_null() {
        return 0;
    }
    (unsafe { local.assume_init() }.tm_gmtoff / 60) as i16
}

#[cfg(not(unix))]
fn tz_offset_min() -> i16 {
    0
}

/// Writes frames into the desktop's serial input: the newest facts, never a
/// queue of old ones, and never waiting for a guest that does not read.
struct Lane<W> {
    out: W,
    header: HostViewHeaderV1,
    /// The end of a frame the pipe had no room for yet.
    unsent: Vec<u8>,
    /// What the guest was last told, and when.
    told: Option<(HostViewFactsV1, Instant)>,
    dropped: u64,
}

impl<W: Write> Lane<W> {
    fn new(out: W, run_id: &str, options: &HostViewOptions) -> Self {
        let mut run = Sha256::new();
        run.update(b"kagiroi.desktop.host_view.run\0");
        run.update(run_id.as_bytes());
        let run = run.finalize();
        let mut run_tag = [0; 16];
        run_tag.copy_from_slice(&run[..16]);
        Self {
            out,
            header: HostViewHeaderV1 {
                kind: HostViewKindV1::Beat,
                seq: 0,
                run_tag,
                view_session: rand::random(),
                boot_epoch: 0,
                host_unix_ms: 0,
                session_ends_unix_ms: options.session_ends_unix_ms,
                tz_offset_min: 0,
                workbench_port: options.port,
            },
            unsent: Vec::new(),
            told: None,
            dropped: 0,
        }
    }

    fn run_code(&self) -> String {
        format!("{:04X}", self.header.run_code())
    }

    /// Writes what the pipe takes; true when nothing is left over. An error
    /// other than a full pipe ends the lane.
    fn flush(&mut self) -> io::Result<bool> {
        while !self.unsent.is_empty() {
            match self.out.write(&self.unsent) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    self.unsent.drain(..written);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    /// Puts one frame into the pipe. False when the one before it is still
    /// under way: this one is not sent at all.
    fn send(&mut self, kind: HostViewKindV1, facts: Option<&HostViewFactsV1>) -> io::Result<bool> {
        if !self.flush()? {
            self.dropped += 1;
            if self.dropped == 1 {
                println!("⚠️ Macの写し: 画面の側がまだ読んでいません。新しい内容だけを送ります");
            }
            return Ok(false);
        }
        self.header.kind = kind;
        self.header.seq += 1;
        self.header.host_unix_ms = unix_ms();
        self.header.tz_offset_min = tz_offset_min();
        let mut wire = [0u8; HOST_VIEW_MAX_WIRE];
        let len =
            encode_host_view(&self.header, facts, &mut wire).ok_or(io::ErrorKind::InvalidInput)?;
        self.unsent.extend_from_slice(&wire[..len]);
        self.flush()?;
        Ok(true)
    }

    /// Tells the guest what a poll came to: the facts when they changed or
    /// were not repeated for a while, otherwise that they still hold.
    fn tell(&mut self, polled: Poll, now: Instant) -> io::Result<()> {
        let Poll::Facts(facts) = polled else {
            self.flush()?;
            return Ok(());
        };
        let holds = self.told.is_some_and(|(told, at)| {
            told.same_state(&facts) && now.duration_since(at) < SNAPSHOT_EVERY
        });
        if holds {
            self.send(HostViewKindV1::Beat, None)?;
        } else if self.send(HostViewKindV1::Snapshot, Some(&facts))? {
            self.told = Some((*facts, now));
        }
        Ok(())
    }
}

/// The thread that feeds the lane. Ends, with an orderly last frame, when
/// this is dropped.
pub(crate) struct HostViewFeeder {
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HostViewFeeder {
    pub(crate) fn observe_resets(
        &self,
        connection: &mut crate::qemu::qmp::QmpConnection,
    ) -> Result<()> {
        let count = connection.take_desktop_resets()?;
        self.epoch
            .fetch_add(count, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(crate) fn start(out: File, options: &HostViewOptions, run_id: &str) -> Result<Self> {
        let lane = Lane::new(out, run_id, options);
        println!(
            "🪞 Macの写し: 作業画面 localhost:{} ・ この起動 {}（見分けるための番号です。本人確認ではありません）",
            options.port,
            lane.run_code()
        );
        let port = options.port;
        let (stop, stopped) = mpsc::channel();
        let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let reader = epoch.clone();
        let thread = std::thread::Builder::new()
            .name("desktop-host-view".to_owned())
            .spawn(move || feed(lane, port, &stopped, &reader))
            .context("DESKTOP_HOST_VIEW_THREAD_FAILED")?;
        Ok(Self {
            epoch,
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for HostViewFeeder {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn feed(
    mut lane: Lane<File>,
    port: u16,
    stopped: &mpsc::Receiver<()>,
    epoch: &std::sync::atomic::AtomicU64,
) {
    let runs = |wait| matches!(stopped.recv_timeout(wait), Err(RecvTimeoutError::Timeout));
    loop {
        let boot = epoch.load(std::sync::atomic::Ordering::Acquire);
        if lane.header.boot_epoch != boot {
            lane.header.boot_epoch = boot;
            lane.told = None;
            println!("Macの写し: 再起動後の照合番号 {}", lane.run_code());
        }
        let began = Instant::now();
        let polled = poll(port, &lane.run_code());
        if epoch.load(std::sync::atomic::Ordering::Acquire) != boot {
            continue;
        }
        if let Err(error) = lane.tell(polled, began) {
            println!("⚠️ Macの写し: 画面へ送れなくなりました ({error})");
            return;
        }
        if !runs(POLL.saturating_sub(began.elapsed()).max(STEP)) {
            let _ = lane.send(HostViewKindV1::Bye, None);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::host_view::{HostViewDecoderV1, HostViewFrameV1, HostViewStepV1};
    use serde_json::{Value, json};
    use std::net::TcpListener;

    fn answer() -> Value {
        json!({
            "ok": true, "schema": SOURCE_SCHEMA, "observed_unix_ms": 1_796_072_400_000u64,
            "installation_tag": "0102030405060708", "generation_tag": "1112131415161718",
            "generation": "accepting", "generation_ends_unix_ms": 1_796_076_000_000u64,
            "entrance": "mac_only", "owner_step": "none", "owner_step_count": 0,
            "counts": {"open_tasks": 1, "awaiting_review": 0, "pending_applications": 0,
                       "unknown_results": 0, "unreadable_records": 0, "residents": 1},
            "rows": [{
                "row_ref": 1, "row_key": "0123456789abcdef", "tag": "7f2a", "name": "アシス\u{202e}タント", "intent": "起動の説明を直す",
                "task_state": "ready", "external_status": "operating", "record": "verified",
                "scope": "mac_host_only", "pen": true, "role": "writer",
                "resident_state": "active", "provider": "openai_dots",
                "provider_verified": false, "rung": 5, "attached": false,
                "verification": "passed_earlier", "verification_revision": 3,
                "operation": {"kind": "validate", "state": "started"},
                "stop": "none", "station": 3, "waiting": "none",
                "cancel_requested": false, "expired": false, "handoff_open": false,
                "reflection_hold": false, "presence_warning": false,
                "changed_files": 70_000, "revision": 4,
                "operations": ["describe", "observe", "read", "write", "validate"],
                "sequence": 48, "expires_unix_ms": 1_796_374_800_000u64
            }],
            "acceptance_eligible": false, "release_proof": false
        })
    }

    fn read(value: &Value) -> Option<HostViewFactsV1> {
        read_answer(value.to_string().as_bytes())
    }

    fn options() -> HostViewOptions {
        HostViewOptions::parse("127.0.0.1:12081", 0).unwrap()
    }

    /// The script the recording fixture answers from: every answer is one
    /// this reader takes, and the connection goes through its five steps in
    /// order, with what waits for the owner at the application.
    #[test]
    fn the_recording_fixture_script_is_read_whole() {
        let script: Value = serde_json::from_str(include_str!(
            "../../../scripts/tests/fixtures/desktop_view_script.json"
        ))
        .unwrap();
        let mut rungs = Vec::new();
        let mut silent = 0;
        for step in script["steps"].as_array().unwrap() {
            assert!(step["seconds"].as_u64().unwrap() > 0);
            if step["status"] == 503 {
                assert!(step["body"].is_null());
                silent += step["seconds"].as_u64().unwrap();
                continue;
            }
            let facts = read(&step["body"]).unwrap_or_else(|| panic!("{}", step["name"]));
            assert_eq!(
                facts.entrance,
                libos_common::host_view::HostViewEntranceV1::MacOnly
            );
            let applies = facts.owner_step == HostViewStepV1::Application;
            assert_eq!(applies, facts.pending_applications == 1, "{}", step["name"]);
            rungs.push((facts.rows().first().map(|row| row.rung), applies));
        }
        assert_eq!(
            rungs,
            [
                (None, false),
                (Some(1), true),
                (Some(2), false),
                (Some(3), false),
                (Some(4), false),
                (Some(5), false),
                (Some(5), false),
            ]
        );
        // Long enough to be late (6 s) and then lost (30 s) on the desktop.
        assert!(silent > 30, "{silent}");
    }

    /// A pipe that takes `room` bytes, then is full until given more.
    struct Pipe {
        taken: Vec<u8>,
        room: usize,
    }

    impl Write for Pipe {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.room);
            if n == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.taken.extend_from_slice(&bytes[..n]);
            self.room -= n;
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn lane(room: usize) -> Lane<Pipe> {
        let pipe = Pipe {
            taken: Vec::new(),
            room,
        };
        Lane::new(pipe, "Aarch64-1", &options())
    }

    fn frames(lane: &Lane<Pipe>) -> Vec<HostViewFrameV1> {
        let mut decoder = HostViewDecoderV1::new();
        lane.out
            .taken
            .iter()
            .filter_map(|byte| decoder.push(*byte))
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn the_workbench_is_a_loopback_port_and_nothing_else() {
        assert_eq!(options().port, 12_081);
        for wrong in [
            "",
            "12081",
            "localhost:12081",
            "127.0.0.1:0",
            "127.0.0.1:70000",
            "127.0.0.1:+80",
            "0.0.0.0:12081",
            "127.0.0.1:12081/x",
            "http://127.0.0.1:12081",
            "[::1]:12081",
        ] {
            assert!(HostViewOptions::parse(wrong, 0).is_err(), "{wrong}");
        }
    }

    #[test]
    fn what_needs_the_serial_input_is_refused() {
        assert!(validate(None, false).is_ok());
        assert!(validate(Some(" "), false).is_ok());
        for (autoscript, serial) in [(Some("help"), false), (None, true)] {
            let error = validate(autoscript, serial).unwrap_err().to_string();
            assert!(error.starts_with("DESKTOP_WORKBENCH_OWNS_SERIAL_INPUT"));
        }
    }

    #[test]
    fn an_answer_is_read_whole_or_not_at_all() {
        let facts = read(&answer()).unwrap();
        let row = facts.rows()[0];
        assert_eq!((row.tag, row.sequence, row.revision), (0x7F2A, 48, 4));
        assert_eq!(row.name.as_str(), "アシスタント");
        assert_eq!(row.changed_files, Some(255));
        assert!(row.may(HostViewOperationV1::Write) && !row.may(HostViewOperationV1::Handoff));
        assert_eq!(facts.generation_tag[0], 0x11);

        let change = |at: &str, value: Value| {
            let mut changed = answer();
            *changed.pointer_mut(at).unwrap() = value;
            changed
        };
        for (at, value) in [
            ("/ok", json!(false)),
            ("/schema", json!("kagiroi.desktop.host_view.source.v2")),
            ("/installation_tag", json!("01")),
            ("/generation", json!("running")),
            ("/entrance", json!("open")),
            ("/owner_step", json!("approve")),
            ("/counts/residents", json!(0)),
            ("/rows/0/row_ref", json!(2)),
            ("/rows/0/tag", json!("7f2g")),
            ("/rows/0/scope", json!("guest")),
            ("/rows/0/provider_verified", json!(true)),
            ("/rows/0/provider", json!("meta")),
            ("/rows/0/rung", json!(6)),
            ("/rows/0/station", json!(6)),
            (
                "/rows/0/operation",
                json!({"kind": "write", "state": "succeeded"}),
            ),
            ("/rows/0/operations/0", json!("approve")),
            ("/rows/0/resident_state", json!("online")),
        ] {
            assert_eq!(read(&change(at, value)), None, "{at}");
        }
        let mut missing = answer();
        missing["rows"][0].as_object_mut().unwrap().remove("stop");
        assert_eq!(read(&missing), None);
        let mut many = answer();
        let row = many["rows"][0].clone();
        for at in 2..=4 {
            let mut next = row.clone();
            next["row_ref"] = json!(at);
            many["rows"].as_array_mut().unwrap().push(next);
        }
        many["counts"]["residents"] = json!(4);
        assert_eq!(read(&many), None);
        assert_eq!(read_answer(b"{"), None);
    }

    fn serve(answer: &'static [u8]) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 512];
            while !request.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                request.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(answer).unwrap();
            String::from_utf8(request).unwrap()
        });
        (port, thread)
    }

    #[test]
    fn a_server_that_does_not_answer_is_said_as_what_it_is() {
        let closed = {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.local_addr().unwrap().port()
        };
        let without = |source| Poll::Facts(Box::new(HostViewFactsV1::without_answer(source)));
        assert_eq!(poll(closed, "4F2A"), without(HostViewSourceV1::NotRunning));
        for (answer, expected) in [
            (
                &b"HTTP/1.1 503 x\r\nContent-Length: 2\r\n\r\n{}"[..],
                Poll::Nothing,
            ),
            (
                b"HTTP/1.1 409 x\r\nContent-Length: 2\r\n\r\n{}",
                Poll::Nothing,
            ),
            (
                b"HTTP/1.1 404 x\r\nContent-Length: 2\r\n\r\n{}",
                without(HostViewSourceV1::Unreadable),
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
                without(HostViewSourceV1::Unreadable),
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}",
                without(HostViewSourceV1::Unreadable),
            ),
            (b"hello", without(HostViewSourceV1::Unreadable)),
        ] {
            let (port, server) = serve(answer);
            assert_eq!(poll(port, "4F2A"), expected);
            let request = server.join().unwrap();
            assert!(request.starts_with("GET /owner/desktop-view HTTP/1.1\r\n"));
            assert!(request.contains(&format!("Host: 127.0.0.1:{port}\r\n")));
            assert!(request.contains("Kagiroi-Desktop-Run: 4F2A\r\n"));
            assert!(!request.to_ascii_lowercase().contains("origin"));
        }
        let long: &'static [u8] = Vec::leak(
            [
                &b"HTTP/1.1 200 OK\r\nContent-Length: 20000\r\n\r\n"[..],
                &vec![b' '; 20_000],
            ]
            .concat(),
        );
        let (port, server) = serve(long);
        assert_eq!(poll(port, "4F2A"), without(HostViewSourceV1::Unreadable));
        let _ = server.join();
    }

    #[test]
    fn a_readable_answer_becomes_one_frame_and_then_beats() {
        let body = answer().to_string();
        let whole: &'static [u8] = Vec::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        );
        let (port, server) = serve(whole);
        let polled = poll(port, "4F2A");
        server.join().unwrap();
        let Poll::Facts(facts) = polled else {
            panic!("no facts");
        };
        let mut lane = lane(1 << 20);
        let start = Instant::now();
        let after = |secs| start + Duration::from_secs(secs);
        lane.tell(Poll::Facts(facts.clone()), start).unwrap();
        let mut later = facts.clone();
        later.observed_unix_ms += 2_000;
        lane.tell(Poll::Facts(later.clone()), after(2)).unwrap();
        lane.tell(Poll::Nothing, after(4)).unwrap();
        lane.tell(Poll::Facts(later.clone()), after(10)).unwrap();
        later.owner_step = HostViewStepV1::Application;
        lane.tell(Poll::Facts(later.clone()), after(12)).unwrap();
        lane.send(HostViewKindV1::Bye, None).unwrap();
        let frames = frames(&lane);
        let kinds: Vec<_> = frames.iter().map(|frame| frame.header.kind).collect();
        use HostViewKindV1 as Kind;
        assert_eq!(
            kinds,
            [
                Kind::Snapshot,
                Kind::Beat,
                Kind::Snapshot,
                Kind::Snapshot,
                Kind::Bye
            ]
        );
        assert_eq!(frames[0].facts, Some(*facts));
        let seqs: Vec<_> = frames.iter().map(|frame| frame.header.seq).collect();
        assert_eq!(seqs, [1, 2, 3, 4, 5]);
        assert!(frames.windows(2).all(|pair| {
            pair[0].header.view_session == pair[1].header.view_session
                && pair[0].header.run_tag == pair[1].header.run_tag
        }));
        assert_eq!(frames[0].header.workbench_port, 12_081);
        assert!(frames[0].header.host_unix_ms > 1_700_000_000_000);
    }

    #[test]
    fn a_guest_that_does_not_read_gets_the_newest_facts_later() {
        let mut facts = read(&answer()).unwrap();
        let mut lane = lane(300);
        let now = Instant::now();
        // The first frame is cut by the full pipe.
        lane.tell(Poll::Facts(Box::new(facts)), now).unwrap();
        assert!(!lane.unsent.is_empty());
        // What comes meanwhile is dropped, and not taken for told.
        for sequence in 49..52 {
            let mut next = read(&answer()).unwrap();
            next.owner_step_count = sequence;
            lane.tell(Poll::Facts(Box::new(next)), now).unwrap();
        }
        assert_eq!((lane.dropped, lane.told.unwrap().0), (3, facts));
        lane.out.room = 1 << 20;
        facts.owner_step_count = 60;
        lane.tell(Poll::Facts(Box::new(facts)), now).unwrap();
        let frames = frames(&lane);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].facts.unwrap().owner_step_count, 60);
        assert_eq!(frames[1].header.seq, 2);
    }

    #[test]
    fn each_start_has_its_own_session_and_the_run_names_the_code() {
        let (a, b) = (lane(0), lane(0));
        assert_eq!(a.header.run_tag, b.header.run_tag);
        assert_ne!(a.header.view_session, b.header.view_session);
        assert_eq!(a.run_code().len(), 4);
        let other = Lane::new(Vec::new(), "Aarch64-2", &options());
        assert_ne!(a.run_code(), other.run_code());
    }
}
