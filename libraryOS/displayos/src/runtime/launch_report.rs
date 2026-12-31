//! What became of a program the shell asked for, said in the terminal that
//! asked (`launch_report_core` decides what there is to say).
//!
//! The spawn transport only leaves what it saw here (`note_response`,
//! `note_overdue`): it holds its own lock then, and a terminal is not drawn
//! under it. The shell loop's `tick` takes it up, asks for the exit statuses
//! of what runs, drives `kill` and puts the lines where they belong.

pub(crate) mod pkg_workspace;

use super::launch_report_core::{Launches, Observed, Opening, Reopen, Seen, Stop, StopStep};
pub(crate) use super::launch_report_core::{Origin, PROGRAM_PAGES, Phase, Voice, WINDOW_PAGES};
use crate::shell::terminal_sessions::LateOutput;
use crate::ui::shell::SHELL_COMMAND_MAX;
use crate::util::sync::Mutex;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Answers not yet taken up: more than can be in flight at once.
static SEEN: Mutex<heapless::Deque<Seen, 64>> = Mutex::new(heapless::Deque::new());
static LAUNCHES: Mutex<Launches> = Mutex::new(Launches::new());
static STOPS: Mutex<Vec<Stop>> = Mutex::new(Vec::new());
/// Lines that wait for room in their terminal.
static LINES: Mutex<VecDeque<(Origin, String)>> = Mutex::new(VecDeque::new());

/// The lines of the programs whose windows are open, as the history has them.
static OPEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// What had its window open before the restart, and when that was read.
static BEFORE: Mutex<Option<(Vec<String>, u64)>> = Mutex::new(None);
/// What of that is still offered, on the card and in the Start panel.
static REOPEN: Mutex<Option<(Vec<String>, Reopen)>> = Mutex::new(None);
/// A restart this soon offers again what was not opened yet.
const OFFERED_MS: u64 = 600_000;
/// A program that is closed to be opened again with other data: its launch,
/// the line that opens it, and until when its end is waited for.
static OLD_DATA: Mutex<Option<(u64, String, u64)>> = Mutex::new(None);
const CLOSES_MS: u64 = 15_000;
/// The programs of the store are known within this.
const STORE_KNOWN_MS: u64 = 10_000;

const STOPS_MAX: usize = 8;
const LINES_MAX: usize = 64;
/// The program `kill` is done with: the kernel refuses a process of another
/// PID namespace to DisplayOS, and every program has a namespace of its own.
const KILL_HELPER: &str = "/bin/kill";

/// While set, what is started answers in no terminal (`quietly`).
static QUIET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Runs `start` with nothing it starts tied to a terminal: a program opened
/// from the home or the dock is told of by its window, and by a card when it
/// could not be opened. The shell's loop is the only one that starts.
pub(crate) fn quietly<T>(start: impl FnOnce() -> T) -> T {
    use core::sync::atomic::Ordering;
    QUIET.store(true, Ordering::Release);
    let out = start();
    QUIET.store(false, Ordering::Release);
    out
}

/// The terminal a command typed now answers in.
pub(crate) fn origin() -> Origin {
    if QUIET.load(core::sync::atomic::Ordering::Acquire) {
        // No terminal has this number: `say` writes to the serial log.
        return Origin {
            session: crate::ui::terminal::MAX_SESSIONS as u8,
            generation: 0,
        };
    }
    let (session, generation) = crate::pty::origin();
    Origin {
        session,
        generation,
    }
}

fn now_ms() -> u64 {
    crate::orchestrator::monotonic_ms()
}

/// Whether there is memory to start `name` with `need` pages; if not, it is
/// said on the screen too, as the terminal may be behind a window. A system
/// that does not tell its free pages (x86_64) starts it.
pub(crate) fn room_for(name: &str, need: u64) -> Result<(), String> {
    static OPENING: Mutex<Opening> = Mutex::new(Opening::new());
    let Some(free) = free_pages() else {
        return Ok(());
    };
    let answer = OPENING.lock().admit(name, need, free, now_ms());
    if let Err(why) = &answer {
        crate::serial_println!("[LAUNCH] {} is not started: {} pages free", name, free);
        crate::ui::shell_feed::notify(crate::ui::shell::ShellNoticeKindV1::Attention, why);
    }
    answer
}

/// The pages the Kernel can still give to programs.
fn free_pages() -> Option<u64> {
    resource_facts().map(|facts| facts.user_pages_free)
}

/// What the Kernel says of the processors and the memory there is.
pub(crate) fn resource_facts() -> Option<abi::self_resource_facts::SelfResourceFactsV1> {
    use abi::self_resource_facts::{SELF_RESOURCE_FACTS_BYTES_V1, SelfResourceFactsV1};
    let mut raw = [0; SELF_RESOURCE_FACTS_BYTES_V1];
    // SAFETY: the Kernel writes the facts into `raw`, which is that long.
    let answer = unsafe {
        kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
            abi::syscall::SYS_EXO_SELF_RESOURCE_FACTS_V1,
            raw.as_mut_ptr() as usize,
            raw.len(),
            0,
            0,
            0,
            0,
        ))
    };
    (answer == 0).then(|| SelfResourceFactsV1::from_bytes(&raw))
}

/// Requests a program and follows it from then on. `None` when the request
/// could not be queued.
pub(crate) fn enqueue(
    payload: Vec<u8>,
    source: &'static str,
    label: &str,
    voice: Voice,
) -> Option<u64> {
    let origin = origin();
    enqueue_for(payload, source, label, voice, origin)
}

pub(crate) fn enqueue_for(
    payload: Vec<u8>,
    source: &'static str,
    label: &str,
    voice: Voice,
    origin: Origin,
) -> Option<u64> {
    if matches!(source, pkg_workspace::SOURCE | pkg_workspace::LIVE_BUILD) {
        return pkg_workspace::enqueue(payload, source, label, voice, origin);
    }
    let mut trace = 0;
    let queued =
        crate::orchestrator::spawn::spawn_enqueue_payload_reported(payload, source, |trace_id| {
            trace = trace_id;
            register(trace_id, origin, label, voice);
        });
    if queued {
        return Some(trace);
    }
    LAUNCHES.lock().forget(trace);
    None
}

fn register(trace_id: u64, origin: Origin, label: &str, voice: Voice) {
    if !LAUNCHES.lock().register(trace_id, origin, label, voice) {
        say(
            origin,
            "動いているプログラムが多すぎて、これの様子は追えません",
        );
    }
}

/// `line` opens the program of this launch again. A line the terminal would
/// not take whole is not kept.
pub(crate) fn opens_with(trace_id: u64, line: &str) {
    if crate::ui::shell::ShellCommandV1::typed(line).is_some() {
        LAUNCHES.lock().opens_with(trace_id, line);
    }
}

fn line_of(trace_id: u64) -> Option<String> {
    LAUNCHES.lock().of(trace_id)?.again.clone()
}

/// Opens the program of a launch again, as from the Start panel.
pub(crate) fn open_again(trace_id: u64) {
    match line_of(trace_id)
        .as_deref()
        .and_then(crate::ui::shell::ShellCommandV1::typed)
    {
        Some(line) => crate::ui::shell_palette::run(line),
        None => crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "もう一度開けませんでした。ドックか棚から開いてください",
        ),
    }
}

/// The runner of the program with a window that is process `pid` said what
/// became of its data.
pub(crate) fn data_said(pid: u32, said: &str) {
    use crate::ui::shell::{ShellNoticeKindV1, ShellNoticeOpenV1};
    let Some((launch, label)) = LAUNCHES
        .lock()
        .of_pid(pid)
        .map(|launch| (launch.trace_id, launch.label.clone()))
    else {
        return;
    };
    let programs = crate::shell::program_catalog::offered();
    let programs = programs
        .iter()
        .map(|program| (program.title.as_str(), program.command.as_str()));
    let line = line_of(launch).unwrap_or_default();
    let called = super::launch_report_core::opened_by(&line, programs)
        .map_or(label.as_str(), |(title, _)| title);
    let Some((text, offers)) = super::launch_report_core::data_words(said, called) else {
        return;
    };
    crate::serial_println!("[LAUNCH] data of pid {}: {}", pid, said);
    crate::ui::shell_feed::notify_opening(
        ShellNoticeKindV1::Info,
        &text,
        if offers {
            ShellNoticeOpenV1::OldData(launch)
        } else {
            ShellNoticeOpenV1::Nothing
        },
    );
}

/// Closes the program of a launch and opens it with the data of its version.
pub(crate) fn open_with_old_data(launch: u64) {
    let Some(line) = line_of(launch)
        .as_deref()
        .and_then(super::launch_report_core::old_data_line)
    else {
        return open_again(launch);
    };
    if let Some(Phase::Running { pid, .. }) = phase(launch) {
        let _ = stop(pid);
    }
    *OLD_DATA.lock() = Some((launch, line, now_ms().saturating_add(CLOSES_MS)));
}

fn follow_old_data(now_ms: u64) {
    let mut waits = OLD_DATA.lock();
    let Some((launch, _, until)) = waits.as_ref() else {
        return;
    };
    let runs = matches!(phase(*launch), Some(Phase::Running { .. }));
    if runs && now_ms < *until {
        return;
    }
    let line = waits.take().map(|(_, line, _)| line);
    drop(waits);
    if runs {
        crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "データを戻せませんでした。開いているプログラムが閉じません",
        );
    } else if let Some(line) = line.and_then(|line| crate::ui::shell::ShellCommandV1::typed(&line))
    {
        crate::ui::shell_palette::run(line);
    }
}

/// The lines that open what has its window open, for the next start.
pub(crate) fn open_lines() -> Vec<String> {
    let mut open = OPEN.lock().clone();
    if now_ms() < OFFERED_MS {
        let mut add = |lines: &[String]| {
            for line in lines {
                if !open.contains(line) {
                    open.push(line.clone());
                }
            }
        };
        if let Some((lines, _)) = BEFORE.lock().as_ref() {
            add(lines);
        }
        if let Some((lines, _)) = REOPEN.lock().as_ref() {
            add(lines);
        }
    }
    open
}

/// What is still offered to be opened again, by name.
pub(crate) fn reopens() -> Option<String> {
    REOPEN.lock().as_ref().map(|(_, again)| again.names.clone())
}

/// What had its window open when the desktop last ran.
pub(crate) fn was_open(lines: Vec<String>) {
    if !lines.is_empty() {
        *BEFORE.lock() = Some((lines, now_ms()));
    }
}

/// Keeps what is open in mind, and asks once whether what was open before
/// the restart is to be opened again.
fn follow_open(now_ms: u64) {
    let programs = crate::shell::program_catalog::offered()
        .iter()
        .map(|program| (program.title.as_str(), program.command.as_str()));
    let open = LAUNCHES.lock().open_lines(programs.clone());
    let moved = {
        let mut kept = OPEN.lock();
        let moved = *kept != open;
        if moved {
            kept.clone_from(&open);
        }
        moved
    };
    if moved {
        let mut waits = REOPEN.lock();
        if let Some((lines, _)) = waits.as_mut()
            && lines.iter().any(|line| open.contains(line))
        {
            lines.retain(|line| !open.contains(line));
            let lines = core::mem::take(lines);
            *waits = Reopen::new(&lines, programs.clone(), SHELL_COMMAND_MAX)
                .map(|again| (lines, again));
            if waits.is_none() {
                // One by one, all of it is open.
                nothing_to_reopen();
            }
        }
        drop(waits);
        crate::shell::history_store::changed();
    }
    let mut before = BEFORE.lock();
    let Some((lines, read_ms)) = before.as_mut() else {
        return;
    };
    // What the person opened by now is not asked for.
    lines.retain(|line| !open.contains(line));
    let again = Reopen::new(lines, programs, SHELL_COMMAND_MAX);
    let whole = again.as_ref().is_some_and(|again| again.whole);
    if !whole && now_ms < read_ms.saturating_add(STORE_KNOWN_MS) {
        return;
    }
    let lines = before.take().map(|(lines, _)| lines).unwrap_or_default();
    drop(before);
    if let Some(again) = again {
        crate::ui::shell_feed::notify_opening(
            crate::ui::shell::ShellNoticeKindV1::Info,
            &again.text,
            crate::ui::shell::ShellNoticeOpenV1::Reopen,
        );
        *REOPEN.lock() = Some((lines, again));
    }
}

/// The card that offers it goes.
fn nothing_to_reopen() {
    use crate::ui::shell::ShellNoticeOpenV1::Reopen;
    crate::ui::shell_toast::settled(|open| open == Reopen);
}

/// Opens what had its window open before the restart.
pub(crate) fn reopen() {
    let waits = REOPEN.lock().take();
    nothing_to_reopen();
    if let Some(line) =
        waits.and_then(|(_, again)| crate::ui::shell::ShellCommandV1::typed(&again.line))
    {
        crate::ui::shell_palette::run(line);
    }
}

/// A program with a window ended: one that fell gets a card that opens it
/// again. The package store tells it of its own programs, as it knows which
/// version that was and whether there is one to go back to.
fn window_ended(label: &str, end: super::launch_report_core::WindowEnd) {
    use crate::ui::shell::{ShellNoticeKindV1, ShellNoticeOpenV1};
    let line = line_of(end.launch).unwrap_or_default();
    if let Some(name) = line
        .strip_prefix("pkg run ")
        .and_then(|rest| rest.split(' ').next())
    {
        crate::shell::commands::pkg_live_ended(name, end.launch, end.fell);
    } else if let Some(why) = end.fell {
        crate::ui::shell_feed::notify_opening(
            ShellNoticeKindV1::Attention,
            &alloc::format!("{label} が止まりました（{why}）"),
            ShellNoticeOpenV1::Again {
                launch: end.launch,
                back: None,
            },
        );
    }
}

/// Requests a service or sample program by its flavor and follows it.
pub(crate) fn enqueue_flavor(
    flavor: crate::runtime::tasks::LibOsFlavor,
    source: &'static str,
    label: &str,
) -> bool {
    let origin = origin();
    let mut trace = 0;
    let queued =
        crate::orchestrator::spawn::spawn_enqueue_request_reported(flavor, source, |trace_id| {
            trace = trace_id;
            register(trace_id, origin, label, Voice::Lines);
        });
    if !queued {
        LAUNCHES.lock().forget(trace);
    }
    queued
}

/// From the spawn transport, under its lock: an answer came.
pub(crate) fn note_response(trace_id: u64, status: u32, reason: u32, pid: u32) {
    note(Seen::Response {
        trace_id,
        status,
        reason,
        pid,
    });
}

/// From the spawn transport, under its lock: the answer is late.
pub(crate) fn note_overdue(trace_id: u64) {
    note(Seen::Overdue { trace_id });
}

fn note(seen: Seen) {
    if SEEN.lock().push_back(seen).is_err() {
        crate::serial_println!("[LAUNCH] an answer found no room and is not shown");
    }
}

/// A line in the terminal `origin`, now or when it has room.
pub(crate) fn say(origin: Origin, text: &str) {
    if usize::from(origin.session) >= crate::ui::terminal::MAX_SESSIONS {
        // A program without a terminal (`run_job::start_background`).
        crate::serial_println!("[LAUNCH] {}", text);
        return;
    }
    let mut line = String::from(text);
    line.push('\n');
    let mut lines = LINES.lock();
    if lines.len() >= LINES_MAX {
        lines.pop_front();
    }
    lines.push_back((origin, line));
}

/// What a program is called, when it was started from here.
pub(crate) fn name_of(pid: u32) -> Option<String> {
    LAUNCHES
        .lock()
        .of_pid(pid)
        .map(|launch| launch.label.clone())
}

/// The line that opens a program again, when it was started from here and
/// has a window of its own.
pub(crate) fn line_of_pid(pid: u32) -> Option<String> {
    LAUNCHES.lock().of_pid(pid)?.again.clone()
}

/// `Launches::is_window`.
pub(crate) fn is_window(pid: u32) -> bool {
    LAUNCHES.lock().is_window(pid)
}

/// `Launches::windows_run`.
pub(crate) fn windows_run() -> bool {
    LAUNCHES.lock().windows_run()
}

/// `Launches::said_last`.
pub(crate) fn said_last(pid: u32, line: &str) {
    LAUNCHES.lock().said_last(pid, line);
}

/// `Launches::opened`: the programs with a window that wait or run.
pub(crate) fn opened() -> Vec<(u64, String, String, bool)> {
    LAUNCHES.lock().opened()
}

pub(crate) fn phase(trace_id: u64) -> Option<Phase> {
    LAUNCHES.lock().phase(trace_id)
}

/// Starts stopping process `pid`. Only what this desktop started can be
/// stopped: the helper's kill(2) asks for no ownership, so the desktop does.
pub(crate) fn stop(pid: u32) -> Result<String, String> {
    let (label, voice, phase) = match LAUNCHES.lock().of_pid(pid) {
        Some(launch) => (launch.label.clone(), launch.voice, launch.phase),
        None => {
            return Err(alloc::format!(
                "pid {pid} was not started from here; only those programs can be stopped"
            ));
        }
    };
    if let Phase::Ended { .. } = phase {
        return Err(alloc::format!("{label}（pid {pid}）はもう終わっています"));
    }
    if voice == Voice::Owner {
        return Err(alloc::format!(
            "pid {pid} serves a program run in a terminal; stop that program instead"
        ));
    }
    let mut stops = STOPS.lock();
    if stops.iter().any(|stop| stop.pid == pid) {
        return Err(alloc::format!(
            "{label} (pid {pid}) is being stopped already"
        ));
    }
    if stops.len() >= STOPS_MAX {
        return Err(String::from("止めている途中のプログラムが多すぎます"));
    }
    stops.push(Stop::new(pid, origin(), &label));
    LAUNCHES.lock().stops(pid);
    Ok(alloc::format!("stopping {label} (pid {pid})"))
}

pub(super) fn send_helper(signal: &str, pid: u32, origin: Origin) -> Option<u64> {
    let (hash, _) = crate::shell::program_catalog::digest(KILL_HELPER)?;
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
            KILL_HELPER.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        );
    request
        .add_arg("kill")
        .add_arg(signal)
        .add_arg(&alloc::format!("{pid}"));
    let payload = request.build().ok()?;
    enqueue_for(payload, "shell_kill", "kill", Voice::Owner, origin)
}

fn observe(pid: u32) -> Observed {
    match kagiroi_compat_rt::observe_exit_status(pid) {
        Ok(Some(status)) => Observed::Ended(status),
        Ok(None) => Observed::Running,
        Err(_) => Observed::Unavailable,
    }
}

/// Whether something here has to be looked at again soon.
pub(crate) fn pending() -> bool {
    LAUNCHES.lock().any_open()
        || !STOPS.lock().is_empty()
        || !LINES.lock().is_empty()
        || BEFORE.lock().is_some()
        || OLD_DATA.lock().is_some()
}

/// Once per shell step: takes up what was seen and says what came of it.
pub(crate) fn tick(now_ms: u64, out: &mut LateOutput<'_>) {
    pkg_workspace::tick(now_ms);
    let mut said = Vec::new();
    loop {
        let Some(seen) = SEEN.lock().pop_front() else {
            break;
        };
        said.extend(LAUNCHES.lock().note(seen, now_ms));
    }
    said.extend(LAUNCHES.lock().poll(now_ms, observe));
    for line in said {
        say(line.origin, &line.text);
        if let Some(end) = line.end {
            let label = LAUNCHES.lock().of(end.launch).map(|l| l.label.clone());
            window_ended(&label.unwrap_or_default(), end);
        } else if let Some(card) = line.card {
            crate::ui::shell_feed::notify(crate::ui::shell::ShellNoticeKindV1::Attention, &card);
        }
    }
    follow_open(now_ms);
    tick_stops(now_ms);
    follow_old_data(now_ms);
    // A terminal without room keeps its lines waiting, in order, and does
    // not keep another terminal's.
    let waiting = core::mem::take(&mut *LINES.lock());
    let mut blocked = [false; crate::ui::terminal::MAX_SESSIONS];
    let mut kept = VecDeque::new();
    for (mut origin, line) in waiting {
        if !crate::pty::is_open(origin.session, origin.generation) {
            // Its terminal is gone: the first one, which cannot be closed,
            // is told instead.
            origin = Origin {
                session: 0,
                generation: crate::pty::generation(0),
            };
        }
        let slot = usize::from(origin.session);
        if blocked[slot] || out.room(origin) < line.len() {
            blocked[slot] = true;
            kept.push_back((origin, line));
            continue;
        }
        out.write(origin, line.as_bytes());
    }
    let mut lines = LINES.lock();
    kept.append(&mut lines);
    *lines = kept;
}

fn tick_stops(now_ms: u64) {
    let mut stops = core::mem::take(&mut *STOPS.lock());
    stops.retain_mut(|stop| {
        let target = LAUNCHES.lock().of_pid(stop.pid).map(|launch| launch.phase);
        match stop.step(now_ms, target, phase) {
            StopStep::Wait => true,
            StopStep::Send(signal) => match send_helper(signal, stop.pid, stop.origin) {
                Some(trace_id) => {
                    stop.sent(trace_id, now_ms);
                    true
                }
                None => {
                    say(stop.origin, &stop.unsent());
                    false
                }
            },
            StopStep::Over(text, _) => {
                say(stop.origin, &text);
                false
            }
        }
    });
    STOPS.lock().append(&mut stops);
}

/// When the shell should look here again, if it has to.
pub(crate) fn next_look(now_ms: u64) -> Option<u64> {
    pending().then(|| now_ms.saturating_add(super::launch_report_core::POLL_MS / 2))
}
