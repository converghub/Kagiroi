//! What the shell asks other parts of the system for: what can be opened
//! from the Start panel, what a process is called and how much of a core it
//! used. Each question has one function here, so that whoever knows the
//! answer gives it in one place and the shell does not know who that is.

use crate::ui::shell::{
    SHELL_START_NOTES, SHELL_START_PROGRAMS, ShellCommandV1, ShellNameV1, ShellNoteV1,
    ShellProcessKindV1, ShellStartV1,
};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use libos_common::spawn_policy;

/// Something the Start panel opens: what it is called, and the line the
/// terminal runs for it.
#[derive(Clone, Copy)]
pub struct Opening {
    pub title: ShellNameV1,
    pub command: ShellCommandV1,
}

/// Programs with a window of their own that the Linux image brings along,
/// by the file that has to be there. Only what was seen to open its window
/// on this desktop: the image has others (`gtk4-widget-factory`) that end
/// before they show anything, because what they need is not in it.
const WINDOW_PROGRAMS: [(&str, &str, &str); 1] = [(
    "GTK demo",
    "/usr/bin/gtk4-demo",
    "spawn-elf-path /usr/bin/gtk4-demo profile=gtk4-relaxed app_id=org.gtk.Demo4",
)];

/// How often each of them is looked for: the Linux image may be there only
/// some time after the desktop is.
const LOOKS: usize = 15;

/// What was found, in the order it was found: a program keeps its place in
/// the list whatever is found after it.
struct Programs {
    found: [Option<Opening>; SHELL_START_PROGRAMS],
    /// Which of `WINDOW_PROGRAMS` are among them.
    known: [bool; WINDOW_PROGRAMS.len()],
    /// How many times one of them was looked for.
    looks: usize,
}

static PROGRAMS: Mutex<Programs> = Mutex::new(Programs {
    found: [None; SHELL_START_PROGRAMS],
    known: [false; WINDOW_PROGRAMS.len()],
    looks: 0,
});

/// Looks for the next program that was not found yet: one a call, so that no
/// sample waits for all of them.
fn look_for_program(programs: &mut Programs) {
    if programs.looks >= LOOKS * WINDOW_PROGRAMS.len() {
        return;
    }
    let at = programs.looks % WINDOW_PROGRAMS.len();
    programs.looks += 1;
    if programs.known[at] {
        return;
    }
    let (title, path, command) = WINDOW_PROGRAMS[at];
    let there = ioos::process_image_replacement::is_public_boot_elf(path);
    let opening = there
        .then(|| {
            Some(Opening {
                title: ShellNameV1::titled(title)?,
                command: ShellCommandV1::new(command)?,
            })
        })
        .flatten();
    if opening.is_some()
        && let Some(slot) = programs.found.iter_mut().find(|slot| slot.is_none())
    {
        *slot = opening;
        programs.known[at] = true;
    }
}

/// The notes used last, newest first, as the document store names them. The
/// list of them is read once the disk answers; a request that was not taken,
/// or failed, is made again when somebody asks for the notes.
fn recent_notes() -> [ShellNoteV1; SHELL_START_NOTES] {
    use crate::storage::{documents, persistence};
    static ASKED: AtomicBool = AtomicBool::new(false);
    let mut out = [ShellNoteV1::EMPTY; SHELL_START_NOTES];
    let recent = documents::recent(SHELL_START_NOTES);
    for (slot, (id, title)) in out.iter_mut().zip(&recent) {
        *slot = ShellNoteV1::new(*id, title);
    }
    if persistence::disk_state() == persistence::Disk::Present
        && !crate::ui::shell_store::save_waits()
        && documents::with_index(|_| ()).is_none()
        && !ASKED.swap(true, Ordering::AcqRel)
    {
        let _ = documents::request(documents::Asker::Palette, documents::Job::List);
    }
    out
}

/// What the Start panel opens: the programs of the package store, then those
/// of the image.
fn openings() -> impl Iterator<Item = Opening> {
    let found = PROGRAMS.lock().found;
    crate::shell::program_catalog::installed()
        .into_iter()
        .map(|offer| Opening {
            title: offer.title,
            command: offer.command,
        })
        .chain(found.into_iter().flatten())
}

/// The names the Start panel shows. Called once a sample.
pub fn start() -> ShellStartV1 {
    let mut out = ShellStartV1::EMPTY;
    look_for_program(&mut PROGRAMS.lock());
    for (name, opening) in out.programs.iter_mut().zip(openings()) {
        *name = opening.title;
    }
    out.notes = recent_notes();
    out.memo = true;
    if let Some(names) = crate::runtime::launch_report::reopens() {
        out.again = ShellNameV1::titled(&names)
            .or_else(|| ShellNameV1::titled("いくつか"))
            .unwrap_or(ShellNameV1::EMPTY);
    }
    out
}

/// The line that starts the program at this place of the `ShellStartV1` that
/// is shown: by its name there, for others may have come since.
pub fn program_command(at: u8) -> Option<ShellCommandV1> {
    let title = *crate::ui::shell_feed::snapshot()
        .start
        .programs
        .get(usize::from(at))?;
    openings()
        .find(|opening| opening.title == title)
        .map(|opening| opening.command)
}

static LINUX_SERVER: AtomicU32 = AtomicU32::new(0);

/// The process of the server that runs programs made for Linux; zero
/// without one. Asked of the kernel once a sample.
pub fn linux_server_pid() -> u32 {
    let pid = kagiroi_rt::linux_forward::bound_pid().unwrap_or(0);
    LINUX_SERVER.store(pid, Ordering::Release);
    pid
}

/// True for the process `linux_server_pid` named last.
fn is_linux_server(pid: u32) -> bool {
    pid != 0 && LINUX_SERVER.load(Ordering::Acquire) == pid
}

/// What a process is called: the services by their fixed places, and
/// whatever else somebody named. `None` for a process nobody knows.
pub fn proc_label(pid: u32) -> Option<ShellNameV1> {
    let name = match pid {
        spawn_policy::ORCHESTRATOROS_PID => "OrchestratorOS",
        spawn_policy::DISPLAYOS_PID => "DisplayOS (desktop)",
        spawn_policy::STORAGEOS_PID => "StorageOS",
        spawn_policy::NETWORKOS_PID => "NetworkOS",
        spawn_policy::DIAGNOSTICSOS_PID => "DiagnosticsOS",
        pid if is_linux_server(pid) => "LinuxCompat",
        _ => return None,
    };
    ShellNameV1::titled(name)
}

/// What kind of program a process runs, as far as its place says.
pub fn proc_kind(pid: u32) -> ShellProcessKindV1 {
    if abi::proc::pid_slot_v1(pid) < abi::proc::PID_RESERVED_SERVICE_BOUND_V1
        || is_linux_server(pid)
    {
        ShellProcessKindV1::Service
    } else {
        ShellProcessKindV1::Program
    }
}

/// The processors programs run on, and the memory there is for them and what
/// of it nobody has, in MiB.
pub fn machine() -> Option<(u8, u32, u32)> {
    const PAGES_PER_MIB: u64 = 256;
    let facts = crate::runtime::launch_report::resource_facts()?;
    let mib = |pages: u64| u32::try_from(pages / PAGES_PER_MIB).unwrap_or(u32::MAX);
    // A service is given some of the processors, this one the first two:
    // all of them are what the services have together.
    let cores = [
        spawn_policy::ORCHESTRATOROS_PID,
        spawn_policy::DISPLAYOS_PID,
        spawn_policy::STORAGEOS_PID,
        spawn_policy::NETWORKOS_PID,
        spawn_policy::DIAGNOSTICSOS_PID,
    ]
    .into_iter()
    .filter_map(|pid| libos_common::scheduler::get_affinity(Some(pid)).ok())
    .fold(facts.cpu_mask, |all, own| all | own.mask);
    Some((
        cores.count_ones() as u8,
        mib(facts.user_pages_total),
        mib(facts.user_pages_free.min(facts.user_pages_total)),
    ))
}

/// How long all programs together ran in the last second, in thousandths of
/// one processor; `None` where waits are counted with it (`cpu_usage`).
pub fn busy() -> Option<u32> {
    if cfg!(target_arch = "aarch64") {
        crate::runtime::cpu_usage::busy_permille()
    } else {
        None
    }
}

/// One share per measured program, in thousandths of a core. The
/// AArch64 total_ticks field excludes waits (ProcStatEntryV1).
pub fn cpu_usage(
    header: &abi::proc::ProcStatsSnapshotV1,
    entries: &[abi::proc::ProcStatEntryV1],
) -> Option<[Option<u16>; crate::runtime::cpu_usage_core::MAX_ROWS]> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::runtime::cpu_usage::display_shares(header, entries)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (header, entries);
        None
    }
}
