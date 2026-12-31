//! Programs run from a terminal (`run`): their output, their input and
//! their end, in the terminal that started them (`run_job_core`).
//!
//! DisplayOS serves a UNIX socket; the wrapper (`run_job_wrapper.py`, run
//! by the system image's python) connects to it and runs the program as its
//! child. It is the connection that reads and waits: output is taken from
//! it only as far as the terminal has room, so a program that writes faster
//! than it is shown waits, and nothing it writes is lost. The connection is
//! matched with the launch by the peer's process, as the kernel reports it
//! (SO_PEERCRED), not by anything the peer says.
//!
//! What this is not: a terminal device. The program is told the terminal is
//! a plain one (TERM=dumb); it has no window size, no job control and no
//! hidden typing. An interrupt always ends it: the system does not deliver
//! signals to a program's own handlers.
//!
//! A program run to draw (`run --tty`) is told the terminal is an xterm of
//! the size the terminal has (TERM, LINES and COLUMNS, and the window size
//! its runner sets before it starts it). The terminal shows its screen from
//! the place its output starts to the place it ends (`pty::Mark`); its
//! output goes there as it comes, every key goes to it as the bytes an
//! xterm sends (`ui::terminal::key_bytes`), and what the terminal answers
//! it (where the cursor is, what the terminal is) goes to it as typed.
//! It is still no terminal device: the system keeps no line discipline and
//! no window size for it to share, so it is not told of a new size and Ctrl+C
//! is a byte it reads (see `keys`).

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[path = "lifecycle.rs"]
mod lifecycle;

use super::launch_report::{self, Origin, Phase, Voice};
use super::launch_report_core::{exit_words, fall_words, is_crash, refusal_words};
use super::panel_asks;
use super::run_job_core::{
    Frame, Frames, Gate, RunPeer, StopMove, Stopping, Typed, lets_ask, runner_args, runner_args_in,
    shell_status,
};
use crate::shell::terminal_sessions::LateOutput;
use crate::util::sync::Mutex;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use kagiroi_compat_rt::unix_socket;
use libos_common::Error;

pub(crate) const SOCKET: &str = libos_common::app_net_grant::dawn_run::SOCKET;
const PYTHON: &str = libos_common::app_net_grant::dawn_run::PYTHON;
const WRAPPER: &str = include_str!("run_job_wrapper.py");
/// Diagnostic builds only (`run-workspace-probe`): the wrapper first attaches
/// the private workspace DisplayOS nominates for it, so a probe run from the
/// terminal reaches the workspace like a Dawn build does (FD-table migration
/// stage 5a and 5b guest probes). Product builds have no such step. Removal
/// condition: the 5b acceptance tests have a decided regular launch and are
/// replaced by acceptance under the product workload (Chromium login,
/// `run kagiroi-build-hello`).
#[cfg(feature = "run-workspace-probe")]
const WORKSPACE_ATTACH: &str = "import ctypes as _c,errno as _e,time as _t\n_w=_c.CDLL(None,use_errno=True).syscall\n_w.restype=_c.c_long\n_d=_t.monotonic()+10\nwhile _w(654,1,0,0,0,0,0)<0 and _c.get_errno()==_e.EAGAIN and _t.monotonic()<_d:_t.sleep(0.02)\n";
const JOBS: usize = crate::ui::terminal::MAX_SESSIONS;
/// The place behind the terminals' for the one program that runs without a
/// terminal: the supervisor of the live-swap services
/// (`start_background`). What it writes goes to the serial log.
const BACKGROUND: Origin = Origin {
    session: JOBS as u8,
    generation: 0,
};
/// A background program's output and end are looked for this often.
const BACKGROUND_LOOK_MS: u64 = 250;
/// Taken from one connection in one shell step.
const STEP_BYTES: usize = 16 * 1024;
/// A connection nobody is waiting for is ended after this long.
const STRANGER_MS: u64 = 1_000;
/// After the connection closed without a word, how long the wrapper's exit
/// status is waited for.
const STATUS_MS: u64 = 5_000;
/// `shutdown` of both directions.
const SHUT_RDWR: i32 = 2;

struct Job {
    reader: Option<Box<super::reader_stream::Observer>>,
    application: Option<crate::ui::terminal::Application>,
    exit_preview: super::run_job_core::ExitPreview,
    service: Option<super::service_storage::Session>,
    output_file: Option<super::run_job_core::OutputFile>,
    origin: Origin,
    label: String,
    /// The only places of the files it reaches, in a person's words.
    only: Option<String>,
    trace_id: u64,
    /// Consumed once when this terminal's owner-store transaction settles.
    deferred_codex: Option<Vec<u8>>,
    fd: Option<i32>,
    peer: RunPeer,
    /// The program's own process, once the wrapper said it.
    pid: Option<u32>,
    frames: Frames,
    gate: Gate,
    typed: Typed,
    /// Let through by the gate and not yet taken by the terminal.
    out: Vec<u8>,
    /// Written after a stop was asked for and not shown.
    skipped: u64,
    stopping: Option<Stopping>,
    end: Option<End>,
    /// Since when the connection is closed with nothing said of the end.
    closed_ms: Option<u64>,
    late_said: bool,
    /// What is said of the end is in `out`.
    told: bool,
    /// The output goes to a file of `fs` instead of the terminal
    /// (`run <program> > <name>`), kept until the program ends.
    into: Option<Into>,
    /// `run --emit <tag>`: output and end also go to the serial log.
    emit: Option<super::run_job_core::Emit>,
    /// Diagnostic builds only: the tracked launch of a workspace probe.
    #[cfg(feature = "run-workspace-probe")]
    probe: Option<Probe>,
    /// A line of the terminal's shell: how it ended is said by the next
    /// prompt, unless there is more to say.
    shell: bool,
    /// The program draws on the terminal's screen (`run --tty`): its
    /// output goes there as it is, and keys go to it one by one.
    tty: bool,
    /// The bytes of `out` that are the program's, before the terminal shows
    /// its lines again: what the end says comes after that mark.
    screen_end_at: Option<usize>,
    /// The live-swap supervisor's job only: its lines that ask the package
    /// store to follow a rollback, taken out of what the terminal shows
    /// (`shell::pkg::rollback`).
    store_lines: Option<crate::shell::pkg::rollback::Splitter>,
    /// The background program only: its output, line by line.
    lines: crate::shell::pkg::live::Lines,
}

#[cfg(feature = "run-workspace-probe")]
struct Probe {
    handle: crate::orchestrator::spawn::SpawnRequestHandle,
    pid: Option<u32>,
}

/// The nomination needs an explicit output binding owned by DisplayOS; a
/// tracked launch has one. Nothing reads it: the wrapper speaks over the
/// socket.
#[cfg(feature = "run-workspace-probe")]
static PROBE_OUTPUT: crate::log::output_capture::OutputCapture<
    { 4096 - abi::log::STDOUT_RING_HEADER_BYTES_V2 },
> = crate::log::output_capture::OutputCapture::new();

/// Output kept for a file, and whether it grew past what a file takes.
struct Into {
    target: crate::shell::pipe::Target,
    capture: super::run_job_core::RedirectedOutput,
}

enum End {
    Exit { code: i32, held: bool },
    Said(String),
}

struct Jobs {
    jobs: [Option<Box<Job>>; JOBS + 1],
    listener: Option<i32>,
    /// Connections whose launch has not been answered yet: the descriptor,
    /// the peer's pid and when it came.
    strangers: heapless::Vec<(i32, u32, u64), 8>,
    /// Programs with a window that say something (`run_job_window.py`).
    falls: heapless::Vec<Fall, 4>,
}

/// A connection that brings one line, and is ended with it: the last words of
/// a program that fell, or at its start what became of its data.
struct Fall {
    fd: i32,
    pid: u32,
    since_ms: u64,
    frames: Frames,
}

impl Fall {
    /// Reads what is there. False when there is nothing more to wait for.
    fn hear(&mut self, now_ms: u64) -> bool {
        let mut buf = [0u8; 512];
        let mut line = None;
        let mut data = None;
        let open = match unix_socket::recv(self.fd, &mut buf) {
            Ok(n) if n > 0 => self
                .frames
                .feed(&buf[..n], |frame| match frame {
                    Frame::Failed(text) => line = Some(String::from(text)),
                    Frame::Data(text) => data = Some(String::from(text)),
                    _ => {}
                })
                .is_ok(),
            Err(Error::WouldBlock) => true,
            _ => false,
        };
        if let Some(line) = &line {
            launch_report::said_last(self.pid, line);
        }
        if let Some(data) = &data {
            launch_report::data_said(self.pid, data);
        }
        open && line.is_none()
            && data.is_none()
            && now_ms.saturating_sub(self.since_ms) <= STRANGER_MS
    }
}

static STATE: Mutex<Jobs> = Mutex::new(Jobs {
    jobs: [const { None }; JOBS + 1],
    listener: None,
    strangers: heapless::Vec::new(),
    falls: heapless::Vec::new(),
});

/// The exit status of the last job that ended in each terminal, with the
/// terminal's generation, until its command's block takes it. A job whose
/// end is known only in words leaves `None`.
static ENDED: Mutex<[Option<(u32, Option<i32>)>; JOBS]> = Mutex::new([None; JOBS]);

/// The folder each terminal is in, with the terminal's generation: where the
/// last line of its shell ended.
static PLACES: Mutex<[Option<Place>; JOBS]> = Mutex::new([const { None }; JOBS]);

struct Place {
    generation: u32,
    folder: String,
    /// The one before it, for `cd -`.
    before: Option<String>,
    /// What lies there (`completion::Names::here`).
    names: Vec<String>,
}

fn place_of<T>(origin: Origin, read: impl FnOnce(&mut Place) -> T) -> Option<T> {
    PLACES
        .lock()
        .get_mut(usize::from(origin.session))
        .and_then(Option::as_mut)
        .filter(|place| place.generation == origin.generation)
        .map(read)
}

fn folder_of(origin: Origin) -> String {
    place_of(origin, |place| place.folder.clone())
        .unwrap_or_else(|| String::from(crate::shell::shell_line::HOME))
}

fn set_folder(origin: Origin, folder: String) {
    let was = folder_of(origin);
    let before = if was == folder {
        place_of(origin, |place| place.before.take()).flatten()
    } else {
        Some(was)
    };
    if let Some(slot) = PLACES.lock().get_mut(usize::from(origin.session)) {
        *slot = Some(Place {
            generation: origin.generation,
            folder,
            before,
            names: Vec::new(),
        });
    }
}

/// What lies in the folder the active terminal is in, as far as its last line
/// told.
pub(crate) fn names_here() -> Vec<String> {
    place_of(launch_report::origin(), |place| place.names.clone()).unwrap_or_default()
}

/// The folder the active terminal is in.
pub(crate) fn folder() -> String {
    folder_of(launch_report::origin())
}

/// Runs `line` by the system's `shell` in the active terminal, in the folder
/// that terminal is in (`shell::shell_line`).
pub(crate) fn start_line(label: &str, shell: &str, line: &str) -> Result<(), String> {
    use crate::shell::shell_line::{NAME, SCRIPT};
    let words = [shell, "-c", SCRIPT, NAME, line].map(String::from);
    start_job(label, &words, None, None, JobInput::Shell, None, None)
}

/// The exit status of the job that last ended in terminal `origin`, once:
/// `None` when no job ended there since the last call, `Some(None)` when it
/// ended without a known status.
pub(crate) fn take_ended_status(origin: Origin) -> Option<Option<i32>> {
    let mut ended = ENDED.lock();
    let slot = ended.get_mut(usize::from(origin.session))?;
    match slot.take() {
        Some((generation, status)) if generation == origin.generation => Some(status),
        _ => None,
    }
}

/// End both directions and release the service reference.
pub(super) fn hang_up(fd: i32) {
    let _ = unix_socket::shutdown(fd, SHUT_RDWR);
    let _ = unix_socket::close(fd);
}

fn listen() -> Option<i32> {
    let fd = unix_socket::socket_stream(true, true).ok()?;
    if unix_socket::bind(fd, SOCKET).is_err() || unix_socket::listen(fd, 8).is_err() {
        hang_up(fd);
        return None;
    }
    Some(fd)
}

/// Runs `words` (the program's path first) in the active terminal.
pub(crate) fn start(
    label: &str,
    words: &[String],
    output_file: Option<super::run_job_core::OutputFile>,
    tty: bool,
) -> Result<(), String> {
    start_within(label, words, output_file, tty, None, None)
}

/// [`start`] for a program that reaches only these places of the files
/// (`None`: all of them). The runner gives the rest up before it starts the
/// program, and the Kernel keeps that for all the program starts. With
/// `asks`, what the person calls it, the program may ask for panels
/// (`panel_asks`).
pub(crate) fn start_within(
    label: &str,
    words: &[String],
    output_file: Option<super::run_job_core::OutputFile>,
    tty: bool,
    only: Option<&kagiroi_pkg_format::reach::Limits>,
    asks: Option<&str>,
) -> Result<(), String> {
    let input = if tty {
        JobInput::Screen
    } else {
        JobInput::Lines
    };
    start_job_in(
        launch_report::origin(),
        label,
        words,
        output_file,
        None,
        input,
        None,
        None,
        only,
        asks,
    )
}

/// A program with a window of its own, started apart from every terminal
/// (`run --window`): what it is to run with, for `launch_report`. It reaches
/// only the places of `only`, as in [`start_within`].
pub(crate) fn window_request(
    words: &[String],
    env: &[String],
    only: Option<&kagiroi_pkg_format::reach::Limits>,
) -> Result<Vec<u8>, String> {
    let wrapper = super::run_job_core::window_wrapper(WRAPPER)
        .ok_or_else(|| String::from("窓のプログラムを始める部分がありません"))?;
    let limits = only.map(kagiroi_pkg_format::reach::Limits::for_runner);
    let args = runner_args(&wrapper, "-", words, None, limits.as_deref())?;
    python_request(&args, env)
}

/// What starts the system image's python with the code and the words of
/// `args` (`runner_args`).
pub(crate) fn python_request(args: &[String], env: &[String]) -> Result<Vec<u8>, String> {
    let (hash, _) = crate::shell::program_catalog::digest(PYTHON)
        .ok_or_else(|| format!("プログラムを動かす {PYTHON} がシステムの像にありません"))?;
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    request
        .set_runtime(abi::spawn::RuntimeId::LINUX)
        .set_entry_kind(abi::spawn::EntryKind::NATIVE)
        .set_sandbox_service(abi::spawn::SandboxServiceKind::USER)
        .set_integrity_policy(abi::spawn::IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&hash)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_cwd("/")
        .set_image_with_flags(
            abi::spawn::ImageKind::ELF,
            PYTHON.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        );
    for arg in ["python3.11", "-I", "-S", "-B", "-c"] {
        request.add_arg(arg);
    }
    for arg in args {
        request.add_arg(arg);
    }
    for entry in env {
        request.add_env(entry);
    }
    request
        .build()
        .map_err(|_| String::from("コマンドの行が長すぎます"))
}

/// Only the shell's ordinary run command can select the transparent
/// filter. TTY, emitted streams and service sessions keep their launch
/// semantics. The source and child arguments are both pinned here.
pub(crate) fn start_command(
    label: &str,
    words: &[String],
    output: Option<super::run_job_core::OutputFile>,
    tty: bool,
    emitting: bool,
) -> Result<(), String> {
    #[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
    if words.first().is_some_and(|p| p == PYTHON)
        && let Some((image, _)) = crate::shell::program_catalog::digest(PYTHON)
    {
        let digest = libos_common::app_net_grant::dawn_run::digest_hex(image);
        if profiles::automatic(words, &digest, tty, emitting) {
            use sha2::{Digest, Sha256};
            let source = profiles::AUTOMATIC;
            let typed = Typed::source(source)
                .ok_or_else(|| String::from("復旧用プログラムが入力上限を超えました"))?;
            let mut args = alloc::vec![
                format!("{}", source.len()),
                libos_common::app_net_grant::dawn_run::digest_hex(Sha256::digest(source).into()),
                digest,
            ];
            args.extend_from_slice(words);
            return start_job(
                label,
                &args,
                output,
                None,
                JobInput::JsonFilter(typed),
                None,
                None,
            );
        }
    }
    #[cfg(any(not(debug_assertions), feature = "run-workspace-probe"))]
    let _ = emitting;
    start(label, words, output, tty)
}

pub(crate) fn start_session(
    label: &str,
    words: &[String],
    output_file: Option<super::run_job_core::OutputFile>,
    service: Option<super::service_storage::Session>,
) -> Result<(), String> {
    start_job(
        label,
        words,
        output_file,
        service,
        JobInput::Lines,
        None,
        None,
    )
}

/// Only the dedicated command can request this grant. Its one optional
/// switch selects a fixed tool, never arbitrary arguments to the CLI.
pub(crate) fn start_interactive_codex(mode: &str) -> Result<(), String> {
    let path = libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH;
    let (digest, _) = crate::shell::program_catalog::digest(path)
        .ok_or_else(|| String::from("Codex is missing from the system image"))?;
    let binding = (!cfg!(feature = "run-workspace-probe")).then_some(digest);
    let mut words = Vec::from([String::from(path)]);
    match mode {
        "" => {}
        "--guest-hello" => words.push(String::from(mode)),
        #[cfg(all(
            debug_assertions,
            feature = "dawn-owner-store",
            not(feature = "run-workspace-probe")
        ))]
        "--guest-index"
        | "--guest-index-probe"
        | "--guest-index-offline"
        | "--guest-update"
        | "--guest-update-probe"
        | "--guest-update-offline" => {
            use libos_common::app_net_grant::dawn_run::{CODEX_PEER, digest_hex};
            let (hash, _) = crate::shell::program_catalog::digest(CODEX_PEER)
                .filter(|(_, len)| (1..=65536).contains(len))
                .ok_or_else(|| String::from("Codex peer is missing from the system image"))?;
            words.push(String::from(mode));
            words.push(digest_hex(hash));
        }
        _ => return Err(String::from("Codex mode unavailable")),
    }
    start_job("codex", &words, None, None, JobInput::Lines, binding, None)
}

/// A fixed development client, separate from the terminal input stream.
#[cfg(debug_assertions)]
pub(crate) fn watch_reader(tag: &str, mode: super::reader_stream::Mode) -> Result<(), String> {
    let (observer, words) =
        super::reader_stream::Observer::launch(tag, crate::orchestrator::monotonic_ms(), mode)
            .ok_or("expected 16 lowercase hex digits")?;
    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    if mode.display() && launch_report::origin().session != 0 {
        return Err("display trial requires the primary terminal".into());
    }
    start_job(
        "reader-watch",
        &words,
        None,
        None,
        JobInput::Lines,
        None,
        Some(Box::new(observer)),
    )?;
    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    if mode.display() {
        use crate::ui::{compositor, terminal};
        terminal::surface_console_set_visible(true);
        let window = terminal::current_terminal_surface_target_receipt().target_window_id;
        if window != 0 && compositor::window_open(window) {
            compositor::bring_to_front(window);
        }
    }
    Ok(())
}

const KCPP: &str = "/usr/local/bin/kcpp";

pub(crate) fn cpp_available() -> bool {
    crate::shell::program_catalog::digest(KCPP).is_some()
}

/// The editor passes the confirmed bytes through stdin. No part of the
/// document is parsed as a path or added to the terminal's command line.
pub(crate) fn start_cpp(source: String, input: Option<String>) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    if !cpp_available() {
        return Err("このデスクトップには C++ がありません".into());
    }
    let digest = |data: &str| {
        libos_common::app_net_grant::dawn_run::digest_hex(Sha256::digest(data.as_bytes()).into())
    };
    let mut words = alloc::vec![
        PYTHON.into(),
        "-I".into(),
        "-S".into(),
        "-B".into(),
        KCPP.into(),
        "--memo".into(),
        digest(&source),
    ];
    let typed = if let Some(data) = input {
        words.push(format!("{}", source.len()));
        words.push(digest(&data));
        Typed::pair(source, data)
    } else {
        Typed::document(source)
    }
    .ok_or_else(|| String::from("コードと入力はそれぞれ 1～65,536 バイトで選択してください"))?;
    start_job(
        "kcpp",
        &words,
        None,
        None,
        JobInput::Document(typed),
        None,
        None,
    )
}

enum JobInput {
    Lines,
    /// A line of the terminal's shell, in the folder the terminal is in.
    Shell,
    Screen,
    Document(Typed),
    #[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
    JsonFilter(Typed),
}

#[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
#[path = "replay/profiles.rs"]
mod profiles;

fn start_job(
    label: &str,
    words: &[String],
    output_file: Option<super::run_job_core::OutputFile>,
    service: Option<super::service_storage::Session>,
    input: JobInput,
    codex: Option<[u8; 32]>,
    reader: Option<Box<super::reader_stream::Observer>>,
) -> Result<(), String> {
    let origin = launch_report::origin();
    start_job_in(
        origin,
        label,
        words,
        output_file,
        service,
        input,
        codex,
        reader,
        None,
        None,
    )
}

/// Runs `words` without a terminal, one program at a time. Its end is not
/// told to anyone: whoever starts it looks (`runs`).
pub(crate) fn start_background(label: &str, words: &[String]) -> Result<(), String> {
    start_job_in(
        BACKGROUND,
        label,
        words,
        None,
        None,
        JobInput::Lines,
        None,
        None,
        None,
        None,
    )
}

/// Whether a job named `label` runs, in a terminal or without one.
pub(crate) fn runs(label: &str) -> bool {
    STATE
        .lock()
        .jobs
        .iter()
        .flatten()
        .any(|job| job.label == label && job.end.is_none() && job.stopping.is_none())
}

/// Whether what a job writes still has somewhere to go.
fn is_open(origin: Origin) -> bool {
    origin == BACKGROUND || crate::pty::is_open(origin.session, origin.generation)
}

#[allow(clippy::too_many_arguments)]
fn start_job_in(
    origin: Origin,
    label: &str,
    words: &[String],
    output_file: Option<super::run_job_core::OutputFile>,
    service: Option<super::service_storage::Session>,
    input: JobInput,
    codex: Option<[u8; 32]>,
    reader: Option<Box<super::reader_stream::Observer>>,
    only: Option<&kagiroi_pkg_format::reach::Limits>,
    asks: Option<&str>,
) -> Result<(), String> {
    #[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
    let supervised = matches!(input, JobInput::JsonFilter(_));
    #[cfg(any(not(debug_assertions), feature = "run-workspace-probe"))]
    let supervised = false;
    let shell = matches!(input, JobInput::Shell);
    let input_starts_here = origin != BACKGROUND
        && service.is_none()
        && codex.is_none()
        && matches!(input, JobInput::Shell | JobInput::Lines | JobInput::Screen);
    let (tty, mut typed) = match input {
        JobInput::Lines | JobInput::Shell => (false, Typed::new()),
        #[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
        JobInput::JsonFilter(typed) => (false, typed),
        JobInput::Screen => (true, Typed::new()),
        JobInput::Document(typed) => (false, typed),
    };
    let mut state = STATE.lock();
    if let Some(new) = &service
        && state
            .jobs
            .iter()
            .flatten()
            .filter_map(|job| job.service.as_ref())
            .any(|old| new.conflicts(old))
    {
        return Err("this job or tool already has an active owner".into());
    }
    let slot = usize::from(origin.session);
    if let Some(job) = state.jobs[slot].as_ref() {
        return Err(format!(
            "{} がこの端末でまだ動いています（Ctrl+C で止まります）",
            job.label
        ));
    }
    if state.listener.is_none() {
        state.listener = listen();
    }
    if state.listener.is_none() {
        return Err(String::from(
            "いまは端末からプログラムを実行できません。プログラムにつなぐ口を用意できません",
        ));
    }
    let (hash, _) = crate::shell::program_catalog::digest(PYTHON)
        .ok_or_else(|| format!("プログラムを動かす {PYTHON} がシステムの像にありません"))?;
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    request
        .set_runtime(abi::spawn::RuntimeId::LINUX)
        .set_entry_kind(abi::spawn::EntryKind::NATIVE)
        .set_sandbox_service(abi::spawn::SandboxServiceKind::USER)
        .set_integrity_policy(abi::spawn::IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&hash)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_cwd("/")
        .set_image_with_flags(
            abi::spawn::ImageKind::ELF,
            PYTHON.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        );
    for arg in ["python3.11", "-I", "-S", "-B", "-c"] {
        request.add_arg(arg);
    }
    // After the wrapper reached DisplayOS's socket: a workspace's paths are
    // the workspace's, and the socket is not among them.
    #[cfg(feature = "run-workspace-probe")]
    let wrapper = WRAPPER.replacen(
        "s = connect(sys.argv[1])\n",
        &[("s = connect(sys.argv[1])\n"), WORKSPACE_ATTACH].concat(),
        1,
    );
    #[cfg(not(feature = "run-workspace-probe"))]
    let wrapper = WRAPPER;
    let wrapper = &*libos_common::app_net_grant::dawn_run::slim(&wrapper);
    #[cfg(all(debug_assertions, not(feature = "run-workspace-probe")))]
    let wrapper = if supervised {
        profiles::AUTOMATIC_BOOTSTRAP
    } else {
        wrapper
    };
    #[cfg(all(
        debug_assertions,
        feature = "dawn-owner-store",
        not(feature = "run-workspace-probe")
    ))]
    let wrapper = if codex.is_some()
        && matches!(words, [_, option, _] if matches!(option.as_str(), "--guest-index" | "--guest-index-probe" | "--guest-index-offline"
        | "--guest-update" | "--guest-update-probe" | "--guest-update-offline"))
    {
        include_str!("codex_peer_launcher.py")
    } else {
        wrapper
    };
    // A program that draws is told the size of the grid it is drawn on.
    let (cols, rows) = if tty {
        let (cols, rows) = crate::ui::terminal::surface_size();
        (cols.max(2), rows.max(2))
    } else {
        (
            crate::ui::terminal::columns(),
            crate::ui::terminal::dimensions(crate::ui::terminal::active_session()).1,
        )
    };
    let size = tty.then_some((rows, cols));
    let limits = only.map(kagiroi_pkg_format::reach::Limits::for_runner);
    // A program held to some places starts where it always did: this folder
    // may not be one of them.
    let folder = match input_starts_here && only.is_none() {
        true if shell => Some(format!("@{}", folder_of(origin))),
        true => Some(folder_of(origin)),
        false => None,
    };
    let mut args = runner_args_in(
        &wrapper,
        SOCKET,
        words,
        size,
        limits.as_deref(),
        folder.as_deref(),
    )?;
    if asks.is_some() {
        lets_ask(&mut args);
        typed.tool(panel_asks::TOOL);
    }
    for arg in &args {
        request.add_arg(arg);
    }
    for entry in libos_common::app_net_grant::dawn_run::terminal_env(cols, rows, tty, codex) {
        request.add_env(&entry);
    }
    if shell && let Some(before) = place_of(origin, |place| place.before.clone()).flatten() {
        request.add_env(&format!("OLDPWD={before}"));
    }
    // The clock on the wall is the desktop's.
    if shell {
        request.add_env(&super::run_job_core::zone_env(
            crate::ui::shell::shell_config().utc_offset_min,
        ));
    }
    // Other grants are declared by package ID and checked at the wrapper's spawn.
    #[cfg(not(feature = "run-workspace-probe"))]
    if !supervised
        && codex.is_none()
        && let Some(row) = libos_common::app_net_grant::row_for_run_words(
            &words.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    {
        for entry in libos_common::app_net_grant::launch_env(row) {
            request.add_env(&entry);
        }
    }
    let (payload, source) = match words {
        [program, option] if program == libos_common::dawn_build::COMMAND && option == "--live" => {
            (
                libos_common::dawn_build::request(&hash, &["--live"]),
                launch_report::pkg_workspace::LIVE_BUILD,
            )
        }
        [worker, args @ ..] if worker == libos_common::pkg_source::WORKER => {
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            (
                libos_common::pkg_source::request(&hash, &args),
                launch_report::pkg_workspace::SOURCE,
            )
        }
        _ => (request.build(), "shell_run"),
    };
    let payload = payload.map_err(|_| String::from("コマンドの行が長すぎます"))?;
    #[cfg(feature = "run-workspace-probe")]
    let (trace_id, probe) = {
        let sink = PROBE_OUTPUT
            .begin_capture()
            .ok_or_else(|| String::from("the workspace probe has no output binding"))?;
        let handle = crate::orchestrator::spawn::spawn_reserve_tracked_handle();
        crate::orchestrator::spawn::spawn_enqueue_payload_tracked(
            handle,
            payload,
            "shell_run",
            None,
            sink,
        )
        .map_err(|_| String::from("could not queue the workspace probe"))?;
        let _ = Voice::Owner;
        // The launch is followed through `probe`, not the launch report.
        (0, Some(Probe { handle, pid: None }))
    };
    #[cfg(feature = "run-workspace-probe")]
    let deferred_codex = None;
    #[cfg(not(feature = "run-workspace-probe"))]
    let (trace_id, deferred_codex) = if codex.is_some()
        && !matches!(words, [_, option, _] if matches!(option.as_str(),
            "--guest-index-offline" | "--guest-update-offline" | "--guest-update-probe" | "--guest-index-probe"))
        && super::codex_login::prepare_terminal(origin)?
    {
        (0, Some(payload))
    } else {
        let trace_id = launch_report::enqueue_for(payload, source, label, Voice::Owner, origin)
            .ok_or_else(|| {
                String::from("起動を待つものが多すぎます。少し待ってからもう一度どうぞ")
            })?;
        (trace_id, None)
    };
    // The official Codex CLI run plainly gets the small cursor-addressed
    // screen it logs in with; one run to draw (`run --tty`) has the
    // terminal's whole screen instead (below).
    let application = (!tty
        && (words.len() == 1
            || (codex.is_some() && words.len() == 2 && words[1] == "--guest-hello"))
        && words[0] == libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH)
        .then(|| {
            let (c, r) = crate::ui::terminal::dimensions(slot);
            crate::ui::terminal::Application::new(c, r)
        });
    // From here on the terminal shows the program's screen.
    if tty
        && !crate::pty::mark(
            origin.session,
            origin.generation,
            crate::pty::Mark::Screen {
                cols: cols.min(usize::from(u16::MAX)) as u16,
                rows: rows.min(usize::from(u16::MAX)) as u16,
            },
        )
    {
        crate::serial_println!("[TERM] the screen of {label} could not be marked");
    }
    state.jobs[slot] = Some(Box::new(Job {
        reader,
        application,
        exit_preview: Default::default(),
        service,
        output_file,
        origin,
        label: String::from(label),
        only: only.map(kagiroi_pkg_format::reach::Limits::said),
        trace_id,
        deferred_codex,
        fd: None,
        peer: RunPeer::new(supervised),
        pid: None,
        frames: Frames::new(),
        gate: Gate::new(),
        typed,
        out: Vec::new(),
        skipped: 0,
        stopping: None,
        end: None,
        closed_ms: None,
        late_said: false,
        told: false,
        into: None,
        emit: None,
        #[cfg(feature = "run-workspace-probe")]
        probe,
        shell,
        tty,
        screen_end_at: None,
        store_lines: (label == crate::shell::pkg::SUPERVISOR_JOB && origin != BACKGROUND)
            .then(crate::shell::pkg::rollback::Splitter::default),
        lines: Default::default(),
    }));
    panel_asks::begin(slot, asks);
    Ok(())
}

/// The supervisor's rollbacks waiting for the package store: the words after
/// `shell::pkg::rollback::STORE_REQUEST`, taken by
/// `shell::commands::pkg_store_requests` outside this module's lock.
static STORE_REQUESTS: Mutex<alloc::collections::VecDeque<String>> =
    Mutex::new(alloc::collections::VecDeque::new());
/// Requests held at most; past this a request is dropped with a line in the
/// serial log (the supervisor's own record still has the rollback).
const STORE_REQUESTS_MAX: usize = 16;

fn queue_store_request(words: &str) {
    let mut queue = STORE_REQUESTS.lock();
    if queue.len() < STORE_REQUESTS_MAX {
        queue.push_back(String::from(words));
    } else {
        drop(queue);
        crate::serial_println!("[PKG][ROLLBACK] dropped a request: too many waiting");
    }
}

/// What the background supervisor told of its services, until
/// `shell::commands::pkg_live_step` takes it.
static LIVE_EVENTS: Mutex<alloc::collections::VecDeque<String>> =
    Mutex::new(alloc::collections::VecDeque::new());
const LIVE_EVENTS_MAX: usize = 64;

pub(crate) fn take_live_event() -> Option<String> {
    LIVE_EVENTS.lock().pop_front()
}

/// One line of the background program.
fn background_line(said: crate::shell::pkg::live::Said<'_>) {
    use crate::shell::pkg::live::Said;
    match said {
        Said::Store(words) => queue_store_request(words),
        Said::Event(line) => {
            let mut events = LIVE_EVENTS.lock();
            if events.len() >= LIVE_EVENTS_MAX {
                events.pop_front();
            }
            events.push_back(String::from(line));
        }
        Said::Text(line) => {
            crate::serial_println!("[LIVE] {}", crate::shell::pkg::live::ascii(line))
        }
    }
}

/// The next rollback the supervisor asked the store to follow.
pub(crate) fn take_store_request() -> Option<String> {
    STORE_REQUESTS.lock().pop_front()
}

/// The job just started in the active terminal writes its output to
/// `target` when it ends, instead of to the terminal.
pub(crate) fn collect_into(target: crate::shell::pipe::Target) {
    let _ = with_active(|job| {
        job.into = Some(Into {
            target,
            capture: Default::default(),
        });
    });
}

/// The job just started in the active terminal also writes its output and
/// its end to the serial log (`run --emit <tag>`).
pub(crate) fn emit_into(emit: super::run_job_core::Emit) -> bool {
    with_active(|job| job.emit = Some(emit)).is_some()
}

/// `run --emit` lines written once and waiting to be written again.
static EMIT_AGAIN: Mutex<alloc::collections::VecDeque<(u64, String)>> =
    Mutex::new(alloc::collections::VecDeque::new());
/// How much later a line is written the second time: past the Kernel's
/// lines of the same moment (a process's exit), which can land inside it.
const EMIT_AGAIN_MS: u64 = 250;
/// Lines held for their second time; past this, the copy goes out at once.
const EMIT_AGAIN_MAX: usize = 4096;

/// Writes one `run --emit` line to the serial log, now and once more
/// `EMIT_AGAIN_MS` later (`run_job_core::Emit`).
pub(crate) fn emit_line(line: &str) {
    crate::serial_println!("{}", line);
    let due = crate::orchestrator::monotonic_ms().saturating_add(EMIT_AGAIN_MS);
    let mut again = EMIT_AGAIN.lock();
    if again.len() < EMIT_AGAIN_MAX {
        again.push_back((due, String::from(line)));
    } else {
        drop(again);
        crate::serial_println!("{}", line);
    }
}

/// The second copies that are due.
fn emit_again(now_ms: u64) {
    loop {
        let line = {
            let mut again = EMIT_AGAIN.lock();
            match again.front() {
                Some((due, _)) if *due <= now_ms => again.pop_front().map(|(_, line)| line),
                _ => None,
            }
        };
        match line {
            Some(line) => crate::serial_println!("{}", line),
            None => break,
        }
    }
}

/// Writes `bytes` to the input of the running job named `label`, in any
/// terminal or without one, as if typed there: how the supervisor is told
/// what the package store holds (`shell::pkg::live`). Err when no such job
/// runs or its input is full.
pub(crate) fn feed_job(label: &str, bytes: &[u8]) -> Result<(), String> {
    let mut state = STATE.lock();
    let job = state
        .jobs
        .iter_mut()
        .flatten()
        .find(|job| {
            job.label == label
                && job.reader.is_none()
                && job.end.is_none()
                && job.stopping.is_none()
        })
        .ok_or_else(|| format!("{label} が動いていない（run {label} で起動する）"))?;
    if !job.typed.input(bytes) {
        return Err(format!("{label} の入力が詰まっている"));
    }
    Ok(())
}

/// Includes a finished application whose screen still owns keyboard focus.
fn with_attached<T>(f: impl FnOnce(&mut Job) -> T) -> Option<T> {
    let origin = launch_report::origin();
    STATE.lock().jobs[usize::from(origin.session)]
        .as_mut()
        .filter(|job| job.origin == origin)
        .map(|job| f(job))
}

fn with_active<T>(f: impl FnOnce(&mut Job) -> T) -> Option<T> {
    with_attached(|job| job.end.is_none().then(|| f(job))).flatten()
}

/// The watcher never owns the prompt. Only an acknowledged operation
/// issued in its exact terminal generation can advance it.
fn with_interactive<T>(f: impl FnOnce(&mut Job) -> T) -> Option<T> {
    with_active(|job| job.reader.is_none().then(|| f(job))).flatten()
}

/// The score is data for the in-memory compiler only. It cannot be
/// delivered to an interactive terminal or to another session.
#[cfg(debug_assertions)]
pub(crate) fn score_reader(tag: &str, g: u32, reads: u32, transfers: u32) -> bool {
    with_active(|job| {
        if job.stopping.is_some() || !crate::pty::is_open(job.origin.session, job.origin.generation)
        {
            return false;
        }
        let Some(text) = job
            .reader
            .as_mut()
            .and_then(|observer| observer.score(tag, g, reads, transfers))
        else {
            return false;
        };
        if job.typed.input(text.as_bytes()) {
            return true;
        }
        stop_job(job, crate::orchestrator::monotonic_ms());
        false
    })
    .unwrap_or(false)
}

#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) mod display_trial {
    use super::*;
    use crate::runtime::reader_stream::glass::Ticket;
    pub(crate) fn active() -> bool {
        with_active(|job| {
            job.stopping.is_none() && job.reader.as_ref().is_some_and(|obs| obs.display_active())
        })
        .unwrap_or(false)
    }
    pub(crate) fn ticket() -> Option<Ticket> {
        with_active(|job| {
            let t = job.reader.as_ref()?.display_ticket()?;
            (job.stopping.is_none()
                && job.trace_id == t.job
                && job.pid == Some(t.child)
                && crate::pty::is_open(job.origin.session, job.origin.generation))
            .then_some(t)
        })
        .flatten()
    }
    pub(crate) fn finish(ticket: Ticket, ok: bool) -> bool {
        with_active(|job| {
            if job.trace_id != ticket.job
                || job.pid != Some(ticket.child)
                || job.stopping.is_some()
                || !crate::pty::is_open(job.origin.session, job.origin.generation)
            {
                return false;
            }
            let Some(obs) = job.reader.as_mut() else {
                return false;
            };
            if obs.display_ticket() != Some(ticket) {
                return false;
            }
            if ok && obs.display_complete(ticket) {
                return true;
            }
            stop_job(job, crate::orchestrator::monotonic_ms());
            false
        })
        .unwrap_or(false)
    }
}

pub(crate) fn reader_observed(
    (session, generation): (u8, u32),
    row: &abi::klog2::KlogStorageReaderObservedV1,
) {
    let origin = Origin {
        session,
        generation,
    };
    let mut state = STATE.lock();
    let Some(job) = state
        .jobs
        .get_mut(usize::from(session))
        .and_then(Option::as_mut)
    else {
        return;
    };
    if job.origin == origin
        && job.end.is_none()
        && job.stopping.is_none()
        && crate::pty::is_open(session, generation)
        && let Some(observer) = job.reader.as_mut()
        && observer.advance(row)
        && observer.pending().is_none()
        && !job.typed.input(b"continue\n")
    {
        stop_job(job, crate::orchestrator::monotonic_ms());
    }
}

/// Whether what is typed in the active terminal goes to a program.
pub(crate) fn takes_lines() -> bool {
    with_interactive(|_| ()).is_some()
}

/// Whether every key in the active terminal goes to the program in it, one
/// by one: it draws on the terminal (`run --tty`).
pub(crate) fn takes_keys() -> bool {
    with_interactive(|job| job.tty).unwrap_or(false)
}

/// Keys for the program that draws in the active terminal, as the bytes
/// they send. False when there is none, or no room for them.
pub(crate) fn keys(bytes: &[u8]) -> bool {
    with_interactive(|job| job.tty && job.typed.input(bytes)).unwrap_or(false)
}

/// The end of the input of the program that draws in the active terminal,
/// as a terminal's line discipline makes of Ctrl+D at the start of a line.
pub(crate) fn end_keys() -> bool {
    with_interactive(|job| job.tty && job.typed.end()).unwrap_or(false)
}

/// The prompt of the active terminal while a program runs in it: what the
/// program wrote of its last line, or a plain sign.
pub(crate) fn prompt() -> Option<String> {
    with_interactive(|job| {
        let prompt = job.gate.prompt();
        if prompt.is_empty() {
            String::from("> ")
        } else {
            prompt
        }
    })
}

/// A line typed for the active terminal's program. Returns what stands
/// before it on its row (the program's unfinished line), or why it was not
/// taken.
pub(crate) fn line(text: &str) -> Option<Result<Vec<u8>, &'static str>> {
    with_interactive(|job| {
        if job.service.is_some() {
            return Err("the service receives only confirmed storage replies");
        }
        let mut bytes = Vec::from(text.as_bytes());
        bytes.push(b'\n');
        if !job.typed.input(&bytes) {
            return Err("プログラムはもう入力を受けません。行は送っていません");
        }
        let mut before = Vec::new();
        if job.gate.is_empty() {
            before.extend_from_slice(b"> ");
        } else {
            job.gate.flush(&mut before);
        }
        Ok(before)
    })
}

/// The end of the input (Ctrl+D) for the active terminal's program. False
/// when there is none.
pub(crate) fn end_input() -> bool {
    with_interactive(|job| {
        if job.service.is_some() {
            return;
        }
        let text = if job.typed.end() {
            "[end of input]"
        } else {
            "[the input has already ended]"
        };
        launch_report::say(job.origin, text);
    })
    .is_some()
}

/// Stops the active terminal's program (Ctrl+C). False when there is none.
pub(crate) fn interrupt(now_ms: u64) -> bool {
    super::codex_login::interrupt()
        || super::dawn_build::interrupt()
        || with_active(|job| stop_job(job, now_ms)).is_some()
}

fn stop_job(job: &mut Job, now_ms: u64) {
    if job.stopping.is_none() {
        job.stopping = Some(Stopping::new(now_ms));
        launch_report::say(job.origin, &format!("[stopping {}]", job.label));
    }
}

/// Stops the program run in some terminal that has this pid, its own or its
/// wrapper's. `None` when no such program is run.
pub(crate) fn stop_pid(pid: u32) -> Option<String> {
    let mut state = STATE.lock();
    let job = state.jobs.iter_mut().flatten().find(|job| {
        job.pid == Some(pid)
            || matches!(launch_report::phase(job.trace_id),
                Some(Phase::Running { pid: p, .. }) if p == pid)
    })?;
    stop_job(job, crate::orchestrator::monotonic_ms());
    Some(format!("stopping {} (pid {pid})", job.label))
}

/// What the process `pid` of a program run in a terminal is called.
pub(crate) fn name_of(pid: u32) -> Option<String> {
    STATE
        .lock()
        .jobs
        .iter()
        .flatten()
        .find(|job| job.pid == Some(pid))
        .map(|job| job.label.clone())
}

/// When the shell should look here again, if a program runs.
pub(crate) fn next_look(now_ms: u64) -> Option<u64> {
    if let Some((due, _)) = EMIT_AGAIN.lock().front() {
        return Some((*due).max(now_ms));
    }
    let state = STATE.lock();
    let busy = super::codex_login::busy()
        || !state.strangers.is_empty()
        || !state.falls.is_empty()
        || panel_asks::busy()
        || state
            .jobs
            .iter()
            .flatten()
            .any(|job| job.origin != BACKGROUND || !job.quiet());
    if busy {
        return Some(now_ms.saturating_add(crate::ui::task::INPUT_POLL_IDLE_MS));
    }
    state.jobs[JOBS]
        .is_some()
        .then(|| now_ms.saturating_add(BACKGROUND_LOOK_MS))
}

/// Once per shell step.
pub(crate) fn tick(now_ms: u64, out: &mut LateOutput<'_>) {
    emit_again(now_ms);
    super::codex_login::tick(out);
    let mut state = STATE.lock();
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        const { assert!(JOBS == lifecycle::SLOTS) };
        lifecycle::attach();
    }
    let Jobs {
        jobs,
        listener,
        strangers,
        falls,
    } = &mut *state;
    let waiting = jobs
        .iter()
        .flatten()
        .any(|job| job.deferred_codex.is_none() && job.fd.is_none() && job.end.is_none());
    let windows = launch_report::windows_run()
        || super::picture::awaits_saver()
        || super::files::awaits_keeper();
    if windows && listener.is_none() {
        *listener = listen();
    }
    let asking = panel_asks::any();
    if (waiting || windows || asking)
        && let Some(listener) = *listener
    {
        for _ in 0..4 {
            let fd = match unix_socket::accept(listener, true, true) {
                Ok(fd) => fd,
                Err(libos_common::Error::WouldBlock) => break,
                Err(err) => {
                    crate::serial_println!(
                        "[RUN] accept failed err={:?} last_refusal={}",
                        err,
                        unix_socket::last_refusal()
                    );
                    break;
                }
            };
            let Ok((pid, _, _)) = unix_socket::getsockopt_peercred(fd) else {
                crate::serial_println!(
                    "[RUN] peer of an accepted connection unknown last_refusal={}",
                    unix_socket::last_refusal()
                );
                hang_up(fd);
                continue;
            };
            let mut unanswered = false;
            let known = jobs.iter_mut().flatten().find(|job| {
                if job.deferred_codex.is_some() || job.fd.is_some() || job.end.is_some() {
                    return false;
                }
                #[cfg(feature = "run-workspace-probe")]
                if let Some(probe) = &job.probe {
                    // Followed through its tracked launch, not the report.
                    unanswered |= probe.pid.is_none();
                    return probe.pid == Some(pid);
                }
                match launch_report::phase(job.trace_id) {
                    Some(
                        Phase::Running { pid: expected, .. } | Phase::Ended { pid: expected, .. },
                    ) => expected == pid,
                    Some(Phase::Waiting { .. }) => {
                        unanswered = true;
                        false
                    }
                    _ => false,
                }
            });
            if let Some(job) = known {
                job.accept_peer(fd, pid);
            } else if super::picture::meets(pid, fd) || super::files::meets(pid, fd) {
            } else if launch_report::is_window(pid) {
                let fall = Fall {
                    fd,
                    pid,
                    since_ms: now_ms,
                    frames: Frames::new(),
                };
                if falls.push(fall).is_err() {
                    hang_up(fd);
                }
            } else if unanswered && pid != 0 && !strangers.iter().any(|(_, peer, _)| *peer == pid) {
                if strangers.is_full() {
                    if let Some(oldest) = strangers
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, (_, _, since))| *since)
                        .map(|(i, _)| i)
                    {
                        hang_up(strangers.swap_remove(oldest).0);
                    }
                }
                let _ = strangers.push((fd, pid, now_ms));
            } else if !panel_asks::meets(fd, pid, now_ms) {
                hang_up(fd);
            }
        }
    }
    let mut at = 0;
    while at < falls.len() {
        if falls[at].hear(now_ms) {
            at += 1;
        } else {
            hang_up(falls.swap_remove(at).fd);
        }
    }
    for (at, slot) in jobs.iter_mut().enumerate() {
        let Some(job) = slot else {
            panel_asks::end(at);
            continue;
        };
        while asking && let Some(pid) = panel_asks::question(at) {
            job.typed.whose(pid);
        }
        if let Some(app) = job.application.as_mut() {
            let (cols, rows) = crate::ui::terminal::dimensions(usize::from(job.origin.session));
            if app.resize(cols, rows) {
                job.typed.resize(cols, rows);
            }
        }
        if job.deferred_codex.is_some() {
            let origin = job.origin;
            let cancelled =
                job.stopping.is_some() || !crate::pty::is_open(origin.session, origin.generation);
            let restored = super::codex_login::poll_terminal(origin, cancelled);
            let result = super::run_job_core::resume_terminal(
                &mut job.deferred_codex,
                restored,
                |payload| {
                    launch_report::enqueue_for(payload, "shell_run", "codex", Voice::Owner, origin)
                },
            );
            match result {
                Ok(None) => continue,
                Ok(Some(trace)) => {
                    super::codex_login::terminal_queued(job.origin, trace);
                    job.trace_id = trace;
                }
                Err(why) => job.end = Some(End::Said(format!("Codex could not start: {why}."))),
            }
        }
        if job.end.is_none()
            && job
                .reader
                .as_ref()
                .is_some_and(|watch| watch.expired(now_ms))
        {
            if job.stopping.is_none()
                && let Some(req) = job.reader.as_ref().and_then(|observer| observer.pending())
            {
                crate::trace::klog2::network_image_failed(req, 7);
            }
            stop_job(job, now_ms);
        }
        #[cfg(target_os = "none")]
        if job.end.is_none()
            && job.stopping.is_none()
            && crate::pty::is_open(job.origin.session, job.origin.generation)
            && let Some(observer) = job.reader.as_mut()
            && let Some(request) = observer.pending()
        {
            let failure = match observer.poll_network(request) {
                Ok(Some(input)) if !job.typed.input(input) => Some(6),
                Ok(_) => None,
                Err(reason) => Some(reason),
            };
            if let Some(reason) = failure {
                crate::trace::klog2::network_image_failed(request, reason);
                stop_job(job, now_ms);
            }
        }
        if job.fd.is_none() && job.end.is_none() {
            job.connect(strangers, now_ms);
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        let (started, ended) = (job.pid.is_some(), job.end.is_some());
        let finished = job.drive(now_ms, out);
        if asking && (job.end.is_some() || job.stopping.is_some()) {
            panel_asks::end(at);
        }
        // A short child may have started and ended in this very read.
        // Record once even if terminal output takes more ticks to drain.
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if job.origin != BACKGROUND
            && let Some(pid) = job.peer.recorded(job.pid)
        {
            use lifecycle::{Child, Event, observe};
            let child = Child {
                slot: job.origin.session,
                generation: job.origin.generation,
                trace: job.trace_id,
                pid,
            };
            if !started {
                observe(child, Event::Started);
            }
            if !ended && let Some(end) = job.end.as_ref() {
                observe(
                    child,
                    match end {
                        _ if job.stopping.is_some() => Event::Stopped,
                        End::Exit { code, held: false } => Event::Ended(*code),
                        _ => Event::Uncertain,
                    },
                );
            }
        }
        if finished {
            let open = crate::pty::is_open(job.origin.session, job.origin.generation);
            if job.application.is_some() {
                let child_ended =
                    job.pid.is_some() && matches!(job.end, Some(End::Exit { held: false, .. }));
                let clean = open
                    && child_ended
                    && job.stopping.is_none()
                    && matches!(job.end, Some(End::Exit { code: 0, .. }));
                super::codex_login::finish_terminal(job.origin, job.trace_id, clean, child_ended);
            }
            if open && let Some(app) = job.application.as_mut() {
                app.restore(usize::from(job.origin.session));
            }
            *slot = None;
        }
    }
    while let Some(at) = strangers
        .iter()
        .position(|(_, _, since)| now_ms.saturating_sub(*since) > STRANGER_MS)
    {
        // It is no program that was being started: one that asks, perhaps.
        let (fd, pid, _) = strangers.swap_remove(at);
        if !panel_asks::meets(fd, pid, now_ms) {
            hang_up(fd);
        }
    }
}

/// Diagnostic builds only: nominate the wrapper `pid` (its sink is this
/// terminal's) for a private workspace, once.
#[cfg(feature = "run-workspace-probe")]
fn nominate_workspace(pid: u32) {
    static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if LAST.swap(pid, core::sync::atomic::Ordering::AcqRel) != pid {
        let _ = kagiroi_rt::sys::syscall6(
            abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
            abi::linux_workspace::AUTHORIZE_CHILD as usize,
            pid as usize,
            abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
            0,
            0,
            0,
        );
    }
}

impl Job {
    /// Both immediate and deferred connections have passed peer-credential
    /// and launch-report checks. The child's P frames may change later.
    fn accept_peer(&mut self, fd: i32, verified_pid: u32) {
        self.peer.connected(verified_pid);
        self.fd = Some(fd);
    }

    /// Looks for the connection of this job's wrapper, by the process the
    /// launch became.
    fn connect(&mut self, strangers: &mut heapless::Vec<(i32, u32, u64), 8>, now_ms: u64) {
        #[cfg(feature = "run-workspace-probe")]
        if let Some(probe) = self.probe.as_mut() {
            use crate::orchestrator::spawn::{
                SpawnTrackedResponsePoll, spawn_take_tracked_response,
            };
            if probe.pid.is_none() {
                match spawn_take_tracked_response(probe.handle) {
                    SpawnTrackedResponsePoll::Ready(reply)
                        if reply.response.status == abi::spawn::SPAWN_RESP_STATUS_OK =>
                    {
                        probe.pid = Some(reply.response.pid);
                        nominate_workspace(reply.response.pid);
                    }
                    SpawnTrackedResponsePoll::Pending => {}
                    _ => {
                        self.end = Some(End::Said(String::from("the workspace probe was refused")));
                    }
                }
            }
            if let Some(pid) = probe.pid
                && let Some(at) = strangers.iter().position(|(_, peer, _)| *peer == pid)
            {
                self.accept_peer(strangers.swap_remove(at).0, pid);
            }
            let _ = now_ms;
            return;
        }
        match launch_report::phase(self.trace_id) {
            Some(Phase::Running { pid, .. }) => {
                if let Some(at) = strangers.iter().position(|(_, peer, _)| *peer == pid) {
                    self.accept_peer(strangers.swap_remove(at).0, pid);
                } else if self.closed_ms.is_none()
                    && let Some(StopMove::GiveUp) =
                        self.stopping.as_mut().map(|stop| stop.step(now_ms))
                {
                    self.end = Some(End::Said(format!(
                        "pid {pid}（{}）はまだ動いています: 一度もつながりませんでした",
                        self.label
                    )));
                }
            }
            Some(Phase::Waiting { overdue: true }) => {
                if !core::mem::replace(&mut self.late_said, true) {
                    launch_report::say(
                        self.origin,
                        &format!("{} はまだ起動しています", self.label),
                    );
                }
            }
            Some(Phase::Waiting { .. }) => {}
            Some(Phase::Refused { status, reason }) => {
                let text = format!(
                    "{} を起動できません: {}",
                    self.label,
                    refusal_words(status, reason)
                );
                crate::ui::shell_feed::notify(
                    crate::ui::shell::ShellNoticeKindV1::Attention,
                    &text,
                );
                self.end = Some(End::Said(text));
            }
            Some(Phase::Ended { pid, status }) => {
                // It may have connected, spoken and ended between two looks.
                if let Some(at) = strangers.iter().position(|(_, peer, _)| *peer == pid) {
                    self.accept_peer(strangers.swap_remove(at).0, pid);
                    return;
                }
                let how = match status {
                    Some(status) => exit_words(status),
                    None => String::from("終わり方は不明"),
                };
                self.end = Some(End::Said(format!(
                    "{} could not be run: its runner ended first, {how}",
                    self.label
                )));
            }
            None => {
                self.end = Some(End::Said(format!(
                    "{} is not followed any more",
                    self.label
                )));
            }
        }
    }

    /// It runs and there is nothing to send it.
    fn quiet(&self) -> bool {
        self.fd.is_some()
            && self.end.is_none()
            && self.stopping.is_none()
            && self.out.is_empty()
            && self.typed.is_empty()
    }

    /// Moves everything on by one step. True when the job is over and said.
    fn drive(&mut self, now_ms: u64, out: &mut LateOutput<'_>) -> bool {
        let open = is_open(self.origin);
        if !open && self.stopping.is_none() {
            // Its terminal was closed: the program goes with it.
            self.stopping = Some(Stopping::new(now_ms));
        }
        self.drain(open, out);
        if self.out.is_empty() && self.end.is_none() {
            self.receive(open, now_ms, out);
        }
        // More than a file takes: the program is stopped, and nothing is
        // written.
        if self
            .into
            .as_ref()
            .is_some_and(|into| into.capture.overflowed())
            && self.stopping.is_none()
        {
            self.stopping = Some(Stopping::new(now_ms));
        }
        if let Some(fd) = self.fd
            && self.end.is_none()
        {
            match self.stopping.as_mut().map(|stop| stop.step(now_ms)) {
                Some(StopMove::Signal(signal)) => self.typed.signal(signal),
                Some(StopMove::GiveUp) => {
                    let pid = self.pid.unwrap_or(0);
                    self.end = Some(End::Said(format!(
                        "{} (pid {pid}) did not stop; it is still running",
                        self.label
                    )));
                }
                _ => {}
            }
            if self.tty {
                // What the terminal answered the program goes to it as typed.
                let typed = &mut self.typed;
                crate::pty::take_answers(self.origin.session, self.origin.generation, |bytes| {
                    if typed.input(bytes) { bytes.len() } else { 0 }
                });
            }
            let writable = self
                .typed
                .send_tick(self.peer, self.application.is_some(), |bytes| {
                    unix_socket::send(fd, bytes)
                });
            // A broken write half still allows the normal exit frame
            // through. Give it only the usual grace period and never resend.
            if !writable
                && now_ms.saturating_sub(*self.closed_ms.get_or_insert(now_ms)) >= STATUS_MS
            {
                self.closed(now_ms);
            }
        }
        // The last frame and the exit may arrive in the same read. Show a
        // failure on the existing grid without copying it into shell history.
        if open
            && self.stopping.is_none()
            && let Some(End::Exit { code, .. }) = self.end.as_ref()
            && let Some(app) = self.application.as_mut()
            && self.exit_preview.showing(*code, now_ms)
        {
            app.present(usize::from(self.origin.session), now_ms);
            return false;
        }
        if open
            && self.fd.is_some()
            && self.end.is_none()
            && let Some(app) = self.application.as_mut()
        {
            app.present(usize::from(self.origin.session), now_ms);
        }
        if let Some(end) = self.end.take() {
            if !self.told {
                self.told = true;
                self.tell(&end, open);
            }
            self.end = Some(end);
        }
        self.drain(open, out);
        if !self.told || !self.out.is_empty() {
            return false;
        }
        if let Some(fd) = self.fd.take() {
            hang_up(fd);
        }
        true
    }

    /// Gives the terminal what it has room for. Without a terminal the
    /// output has nowhere to go.
    fn drain(&mut self, open: bool, out: &mut LateOutput<'_>) {
        if !open {
            self.skipped += self.out.len() as u64;
            self.out.clear();
        } else if !self.out.is_empty() {
            self.write_out(out);
        }
    }

    /// Gives the terminal what it takes of `out`. A program that draws has
    /// its output written as it is, up to the mark after which the
    /// terminal shows its lines again.
    fn write_out(&mut self, out: &mut LateOutput<'_>) {
        if self.origin == BACKGROUND {
            self.lines.feed(&self.out, &mut background_line);
            self.out.clear();
            return;
        }
        if !self.tty {
            let taken = out.write(self.origin, &self.out);
            self.out.drain(..taken);
            return;
        }
        let end = self
            .screen_end_at
            .unwrap_or(self.out.len())
            .min(self.out.len());
        let taken = out.write_raw(self.origin, &self.out[..end]);
        self.out.drain(..taken);
        if let Some(at) = self.screen_end_at.as_mut() {
            *at -= taken;
            if *at == 0 {
                if !crate::pty::mark(
                    self.origin.session,
                    self.origin.generation,
                    crate::pty::Mark::Lines,
                ) {
                    crate::serial_println!(
                        "[TERM] the end of the screen of {} could not be marked",
                        self.label
                    );
                }
                self.screen_end_at = None;
                // What the end says is written as lines.
                self.tty = false;
                if !self.out.is_empty() {
                    let taken = out.write(self.origin, &self.out);
                    self.out.drain(..taken);
                }
            }
        }
    }

    fn receive(&mut self, open: bool, now_ms: u64, out: &mut LateOutput<'_>) {
        let Some(fd) = self.fd else {
            return;
        };
        let cols = crate::ui::terminal::columns();
        let nerd = crate::ui::terminal::nerd_font_mode();
        let before = self.gate.prompt();
        let mut left = STEP_BYTES;
        let mut buf = [0u8; 2048];
        while left > 0 && self.end.is_none() {
            // Only as far as the terminal has room, except for a program
            // being stopped: it has to get to the word that it ended.
            let room = if self.origin == BACKGROUND {
                STEP_BYTES
            } else {
                out.room(self.origin).saturating_sub(self.out.len())
            };
            let stopping = self.stopping.is_some() || !open;
            let want = buf.len().min(left);
            if self.service.is_none()
                && self.into.is_none()
                && !stopping
                && !super::run_job_core::output_fits(self.application.is_some(), room, want)
            {
                break;
            }
            let n = match unix_socket::recv(fd, &mut buf[..want]) {
                Ok(0) => {
                    self.closed(now_ms);
                    break;
                }
                Ok(n) => n,
                Err(Error::WouldBlock) => break,
                Err(_) => {
                    self.closed(now_ms);
                    break;
                }
            };
            left -= n.min(left);
            let trace_id = self.trace_id;
            let background = self.origin == BACKGROUND;
            let mut storage_error = None;
            let Self {
                reader,
                service,
                typed,
                frames,
                into,
                gate,
                out: pending,
                output_file,
                pid,
                end,
                skipped,
                label,
                application,
                emit,
                shell,
                tty,
                store_lines,
                ..
            } = self;
            let mut data = None;
            let origin = self.origin;
            let spoke = frames.feed(&buf[..n], |frame| match frame {
                Frame::Started(program) => {
                    if reader.is_some() && (pid.is_some() || program == 0) {
                        storage_error = Some("invalid reader client pid");
                        return;
                    }
                    *pid = Some(program);
                    if let Some(emit) = emit.as_ref() {
                        emit_line(&emit.started(program));
                    }
                }
                Frame::Output(bytes) => {
                    if let Some(observer) = reader {
                        if !stopping && storage_error.is_none() {
                            match observer.feed(bytes, pid.unwrap_or_default(), trace_id) {
                                Ok(Some(row)) if !crate::trace::klog2::emit_reader_stream(&row) => {
                                    storage_error = Some("could not record stream observation")
                                }
                                Err(why) => storage_error = Some(why),
                                _ => {}
                            }
                            if storage_error.is_none()
                                && let Some(reply) = observer.take_lab()
                                && !crate::trace::klog2::emit_reader_lab(&reply)
                            {
                                storage_error = Some("could not record lab response");
                            }
                        }
                        return;
                    }
                    if background {
                        pending.extend_from_slice(bytes);
                        return;
                    }
                    if let Some(emit) = emit.as_mut() {
                        emit.push(bytes, emit_line);
                    }
                    let kept;
                    let bytes = match store_lines.as_mut() {
                        Some(split) => {
                            kept = split.feed(bytes, &mut queue_store_request);
                            kept.as_slice()
                        }
                        None => bytes,
                    };
                    if let Some(session) = service {
                        if stopping || storage_error.is_some() {
                            return;
                        }
                        if let Err(error) = session.feed(
                            bytes,
                            pending,
                            |name, body| {
                                crate::storage::persistence::submit_service(name, body, trace_id)
                                    .is_ok()
                            },
                            || {
                                typed.input(b"!\n");
                            },
                        ) {
                            storage_error = Some(error);
                        }
                        return;
                    }
                    if let Some(file) = output_file {
                        file.push(bytes);
                    }
                    if let Some(target) = into {
                        target.capture.push(bytes, crate::shell::pipe::WRITE_MAX);
                    } else if stopping && room < want * 8 {
                        *skipped += bytes.len() as u64;
                    } else if let Some(app) = application.as_mut() {
                        let mut reply = Vec::new();
                        app.feed(bytes, &mut reply);
                        typed.answer(&reply);
                    } else if *tty {
                        // Drawn as it is: the screen takes every byte.
                        pending.extend_from_slice(bytes);
                    } else {
                        gate.take(
                            bytes,
                            cols,
                            |ch| crate::ui::terminal::char_display_width(ch, nerd),
                            pending,
                        );
                    }
                }
                Frame::Failed(why) => {
                    *end = Some(End::Said(format!("{label} を起動できませんでした: {why}")));
                }
                Frame::Data(text) => data = Some(String::from(text)),
                Frame::Folder(text) => {
                    if *shell && let Some(folder) = crate::shell::shell_line::folder(text) {
                        set_folder(origin, folder);
                    }
                }
                Frame::Names(text) if *shell => {
                    place_of(origin, |place| {
                        let names = text.lines().filter(|name| !name.is_empty());
                        place.names.extend(names.map(String::from));
                    });
                }
                Frame::Names(_) => {}
                Frame::Whose { pid, own } => {
                    panel_asks::said(usize::from(origin.session), pid, own);
                }
                Frame::Ended { code, held } => {
                    if reader.is_some() && end.is_some() {
                        storage_error = Some("duplicate reader client exit");
                    }
                    *end = Some(End::Exit { code, held });
                }
            });
            if let Some((text, _)) =
                data.and_then(|data| super::launch_report_core::data_words(&data, label))
            {
                launch_report::say(origin, &text);
            }
            if let Some(observer) = reader
                && let Some(End::Exit { code, held }) = *end
                && !stopping
                && storage_error.is_none()
                && spoke.is_ok()
                && !observer
                    .finish(code, held)
                    .is_some_and(|row| crate::trace::klog2::emit_reader_stream(&row))
            {
                storage_error = Some("reader client ended without a complete observation");
            }
            if let Some(error) = storage_error {
                self.typed.end();
                self.stopping = Some(Stopping::new(now_ms));
                self.out
                    .extend_from_slice(format!("service storage: {error}\n").as_bytes());
            }
            if let Err(why) = spoke {
                self.end = Some(End::Said(format!("{} をあきらめました: {why}", self.label)));
            }
            if !self.out.is_empty() {
                self.write_out(out);
            }
            // Yield to the existing FIFO flush before reading another block.
            if self.typed.reply_pending() {
                break;
            }
        }
        // Nothing more is waiting this step: what is held goes out now,
        // as a shorter frame, instead of waiting for the next output.
        if let Some(emit) = self.emit.as_mut() {
            emit.flush(emit_line);
        }
        if self.gate.prompt() != before {
            out.touch(self.origin);
        }
    }

    /// The connection closed without a word of the end: the wrapper itself
    /// was ended. Its own exit status is what is left to tell.
    fn closed(&mut self, now_ms: u64) {
        let since = *self.closed_ms.get_or_insert(now_ms);
        let how = match launch_report::phase(self.trace_id) {
            Some(Phase::Ended {
                status: Some(status),
                ..
            }) => exit_words(status),
            Some(Phase::Running { .. }) if now_ms.saturating_sub(since) < STATUS_MS => return,
            _ => String::from("終わり方は不明"),
        };
        self.end = Some(End::Said(format!(
            "{} が途中で切れました（{how}）",
            self.label
        )));
    }

    /// Puts what is left of the output and how it ended in `out`.
    fn tell(&mut self, end: &End, open: bool) {
        self.gate.flush(&mut self.out);
        if self.tty {
            // What the program wrote is its screen's; what is said of its
            // end is written as lines, after the screen.
            self.screen_end_at = Some(self.out.len());
        }
        // The file is written now; the terminal is told of it and of the
        // end. A file not written makes the line's status 1.
        let mut unwritten = false;
        if let Some(into) = self.into.take() {
            let completed = self.stopping.is_none() && matches!(end, End::Exit { held: false, .. });
            let said = if into.capture.overflowed() {
                unwritten = true;
                format!(
                    "出力が {} KiB を超えたので止めました。{} には書いていません\n",
                    crate::shell::pipe::WRITE_MAX / 1024,
                    into.target.name
                )
            } else if let Some(bytes) = into.capture.completed(completed) {
                let text = String::from_utf8_lossy(bytes);
                match crate::shell::fs::write_output(&into.target, &text) {
                    Ok(said) => said,
                    Err(why) => {
                        unwritten = true;
                        format!("run: {why}\n")
                    }
                }
            } else {
                unwritten = true;
                format!(
                    "出力の完了を確認できませんでした。{} には書いていません\n",
                    into.target.name
                )
            };
            self.out.extend_from_slice(said.as_bytes());
        }
        if !self.tty && self.out.last().is_some_and(|b| *b != b'\n') {
            self.out.push(b'\n');
        }
        let known = match end {
            _ if unwritten => Some(1),
            End::Exit { code, .. } => Some(shell_status(*code)),
            End::Said(_) => None,
        };
        if let Some(slot) = ENDED.lock().get_mut(usize::from(self.origin.session)) {
            *slot = Some((self.origin.generation, known));
        }
        if let Some(mut emit) = self.emit.take() {
            match end {
                End::Exit { code, .. } => emit.end(known, Some(*code), None, emit_line),
                End::Said(text) => emit.end(known, None, Some(text), emit_line),
            }
        }
        let text = match end {
            End::Exit { code, held: false }
                if self.shell && *code >= 0 && self.stopping.is_none() =>
            {
                String::new()
            }
            End::Exit { code, held } => {
                let status = shell_status(*code);
                let crashed = *code < 0 && is_crash(status);
                if open && self.origin != BACKGROUND && self.stopping.is_none() && crashed {
                    crate::ui::shell_feed::notify(
                        crate::ui::shell::ShellNoticeKindV1::Attention,
                        &format!(
                            "{} が止まりました（{}）",
                            self.label,
                            fall_words(status, None)
                        ),
                    );
                }
                let how = if self.stopping.is_some() && *code < 0 {
                    format!("止めました（終了 {status}）")
                } else {
                    exit_words(status)
                };
                let rest = if *held {
                    "。出力の口がまだ開いています。ほかのプログラムが動いているかもしれません"
                } else {
                    "（中で始めた別のプログラムは確かめていません）"
                };
                let note = match &self.application {
                    Some(app) if self.stopping.is_none() => self
                        .typed
                        .application_exit_note(*code, app.presented_text()),
                    _ => "",
                };
                // It may have failed for want of a file it was not shown.
                let only = match &self.only {
                    Some(only) if status != 0 && self.stopping.is_none() => format!(
                        "このプログラムが触れるもの: {only}。ほかは見せていません。広げるには pkg run --allow home:rw <名前>（範囲は home・work・tmp）\n"
                    ),
                    _ => String::new(),
                };
                match self.pid {
                    Some(pid) => {
                        format!("{}（pid {pid}）: {how}{rest}{note}\n{only}", self.label)
                    }
                    None => format!("{}: {how}{rest}{note}\n{only}", self.label),
                }
            }
            End::Said(text) => format!("[{text}]\n"),
        };
        self.out.extend_from_slice(text.as_bytes());
        if let Some(file) = self.output_file.take() {
            let message = match (end, self.stopping.is_some(), file.text()) {
                (End::Exit { held: false, .. }, false, Some(text)) => {
                    match crate::storage::persistence::submit_command(&file.name, Some(text)) {
                        Ok(()) => format!("Output queued for storage: {}\n", file.name),
                        Err(err) => format!("Could not queue output for {}: {err:?}\n", file.name),
                    }
                }
                _ => format!(
                    "Output to {} was incomplete or exceeded the text file limit.\n",
                    file.name
                ),
            };
            self.out.extend_from_slice(message.as_bytes());
        }
        if self.skipped > 0 {
            let text = format!(
                "[{} bytes written while stopping are not shown]\n",
                self.skipped
            );
            self.out.extend_from_slice(text.as_bytes());
        }
    }
}

pub(crate) fn raw_bytes(bytes: &[u8]) -> bool {
    let accepted = with_attached(|job| {
        job.application.as_ref()?;
        if job.end.is_some() {
            // Never pass keystrokes meant for the failed app to the shell.
            if bytes == b"\x1b" || bytes == b"\x03" {
                job.exit_preview.dismiss();
            }
            return Some(true);
        }
        if job.pid.is_none() || job.stopping.is_some() {
            // Consume early keys here. They must neither reach the shell
            // nor answer a prompt that the CLI has not displayed yet.
            if bytes == b"\x03" {
                stop_job(job, crate::orchestrator::monotonic_ms());
            }
            return Some(true);
        }
        Some(job.typed.input(bytes))
    })
    .flatten();
    if accepted == Some(false) {
        crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "端末の入力がいっぱいです。プログラムの準備ができてから、もう一度押してください",
        );
    }
    accepted.is_some()
}
pub(crate) fn raw_key(key: &crate::drivers::keyboard::KeyEvent) -> bool {
    use crate::drivers::keyboard::KeyEvent as K;
    let mut encoded = [0u8; 4];
    let bytes: &[u8] = match key {
        K::Char(ch) => ch.encode_utf8(&mut encoded).as_bytes(),
        K::Up => b"\x1b[A",
        K::Down => b"\x1b[B",
        K::Right => b"\x1b[C",
        K::Left => b"\x1b[D",
        K::Enter => b"\r",
        K::Esc => b"\x1b",
        K::Tab => b"\t",
        K::Backspace => b"\x7f",
        K::Delete => b"\x1b[3~",
        K::CtrlA => b"\x01",
        K::CtrlC => b"\x03",
        K::CtrlD => b"\x04",
        K::CtrlE => b"\x05",
        K::CtrlK => b"\x0b",
        K::CtrlR => b"\x12",
        K::CtrlU => b"\x15",
        K::CtrlW => b"\x17",
        K::CtrlZ => b"\x1a",
        K::WordLeft => b"\x1b[1;5D",
        K::WordRight => b"\x1b[1;5C",
        K::Home => b"\x1b[H",
        K::End => b"\x1b[F",
        _ => return false,
    };
    raw_bytes(bytes)
}

pub(crate) fn owns_display() -> bool {
    with_attached(|job| job.application.is_some()).unwrap_or(false)
}

/// Return the channel's verified reply only to the supervisor that submitted this operation.
pub(crate) fn storage_completed(
    trace: u64,
    result: Result<crate::storage::persistence::Completion, crate::storage::persistence::Error>,
) {
    use crate::storage::persistence::Completion;
    let mut state = STATE.lock();
    let Some(job) = state
        .jobs
        .iter_mut()
        .flatten()
        .find(|j| j.trace_id == trace)
    else {
        return;
    };
    let Some(session) = job.service.as_mut() else {
        return;
    };
    if !core::mem::take(&mut session.waiting) || job.stopping.is_some() || job.end.is_some() {
        return;
    }
    let mut reply = Vec::new();
    match result {
        Ok(Completion::File { content, .. }) => {
            reply.push(b'+');
            if let Some(bytes) = content {
                if bytes.len() > 4000 || !bytes.is_ascii() || bytes.contains(&b'\n') {
                    reply[0] = b'!';
                } else {
                    reply.extend(bytes);
                }
            }
        }
        Ok(Completion::Rejected {
            receipt: Some(r), ..
        }) if r.opcode == abi::storage_channel::STORAGE_CHANNEL_OP_FILE_LOAD_V1
            && r.reason == abi::storage_channel::StorageFileRejectionV1::FileNotFound =>
        {
            reply.push(b'-')
        }
        _ => reply.push(b'!'),
    }
    reply.push(b'\n');
    if !job.typed.input(&reply) {
        job.typed.end();
    }
}
