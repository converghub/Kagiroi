//! #160 E11a review 6/7 (DESIGN.md §16.1, §17 M1): the processes of an
//! attempt's children, checked against records first and read closed.
//!
//! A phase's child is the supervisor the runtime spawns and the lifecycle
//! it runs (in a session of its own). Their identities are recorded when
//! they start: the supervisor's by the runtime right after its spawn
//! (`spawned.json`), the lifecycle's by the supervisor right after its
//! spawn (`<phase>.child.json`). A recorded process has ended when no
//! process of that pid runs, or the one that does started at another time.
//! The table of processes is read besides, as a second check: a process of
//! this user whose arguments (never its environment) name the attempt's
//! work directory, under its own spelling or its canonical one (each
//! argument's path canonical as well), is one of them. A process is never
//! taken for absent because it could not be read: one whose arguments (or
//! the paths in them) cannot be read is one of them, its pid and start time
//! the key (review 8, §18 M2). Only a table that cannot be read at all is
//! `Err`: its listing, or the canary, which must find this process as
//! itself and see others known to run (its parent and pid 1).
use std::path::{Path, PathBuf};
use std::time::Instant;

#[cfg(test)]
thread_local! {
    pub(super) static FIXTURE_PIDS: std::cell::RefCell<Option<Vec<i32>>> =
        const { std::cell::RefCell::new(None) };
    /// The processes the canary must see besides itself, in place of its
    /// parent and pid 1 (review 8, §18 M1).
    pub(super) static CANARY_PEERS: std::cell::RefCell<Option<Vec<i32>>> =
        const { std::cell::RefCell::new(None) };
    /// A process whose arguments cannot be read (`EPERM`), test only
    /// (review 8, §18 M2).
    pub(super) static UNREADABLE: std::cell::Cell<Option<i32>> =
        const { std::cell::Cell::new(None) };
}

/// A running process: its pid, its start time (microseconds since the
/// epoch) and its process group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Process {
    pub(super) pid: i32,
    pub(super) start_us: u64,
    pub(super) pgid: i32,
    /// #239 #320: why it is counted as a child (`Table::children`): its
    /// record (`recorded`), its arguments naming the work (`named`), or
    /// arguments that could not be read (`unreadable`); empty otherwise.
    /// Never part of a record (`json`).
    pub(super) found_by: &'static str,
}
impl Process {
    pub(super) fn json(&self) -> serde_json::Value {
        serde_json::json!({"pid": self.pid, "start_us": self.start_us, "pgid": self.pgid})
    }
}

/// What the table of processes says of the processes of a child.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Children {
    /// None is left.
    Gone,
    /// These are running (the key of a hold: they end, or the key changes).
    Running(Vec<Process>),
}

/// A process as the kernel reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) process: Process,
    pub(super) uid: u32,
}

/// `struct kinfo_proc` (sysctl `kern.proc.pid`): the size and the offsets
/// the supervisor uses as well (`supervisor_tree.py`), checked on this
/// process before any other is read (`canary`).
#[cfg(target_os = "macos")]
mod kinfo {
    pub(super) const SIZE: usize = 648;
    pub(super) const START: usize = 0;
    pub(super) const STAT: usize = 36;
    pub(super) const PID: usize = 40;
    pub(super) const UID: usize = 420;
    pub(super) const PGID: usize = 564;
    pub(super) const SZOMB: u8 = 5;
}

/// The process `pid`, whatever its user; None only when the kernel reports
/// no such process (or an exited one not yet reaped, which does nothing
/// more). Every other answer is an error.
#[cfg(target_os = "macos")]
pub(super) fn process(pid: i32) -> std::io::Result<Option<Found>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let mut buffer = [0u8; kinfo::SIZE];
    let mut size: libc::size_t = buffer.len();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    if size == 0 {
        return Ok(None);
    }
    let int = |offset: usize| i32::from_ne_bytes(buffer[offset..offset + 4].try_into().unwrap());
    if size != kinfo::SIZE || int(kinfo::PID) != pid {
        return Err(std::io::Error::other(format!(
            "kinfo_proc_unexpected:{size}"
        )));
    }
    if buffer[kinfo::STAT] == kinfo::SZOMB {
        return Ok(None);
    }
    let seconds = i64::from_ne_bytes(buffer[kinfo::START..kinfo::START + 8].try_into().unwrap());
    let micros = int(kinfo::START + 8);
    if seconds <= 0 || !(0..1_000_000).contains(&micros) {
        return Err(std::io::Error::other("kinfo_proc_start_invalid"));
    }
    Ok(Some(Found {
        process: Process {
            pid,
            start_us: seconds as u64 * 1_000_000 + micros as u64,
            pgid: int(kinfo::PGID),
            found_by: "",
        },
        uid: u32::from_ne_bytes(buffer[kinfo::UID..kinfo::UID + 4].try_into().unwrap()),
    }))
}

/// The pids of all processes.
#[cfg(target_os = "macos")]
fn all_pids() -> std::io::Result<Vec<i32>> {
    for _ in 0..4 {
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut pids = vec![0i32; count as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if listed < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if (listed as usize) < pids.len() {
            pids.truncate(listed as usize);
            return Ok(pids.into_iter().filter(|pid| *pid > 0).collect());
        }
    }
    Err(std::io::Error::other("process_list_unstable"))
}

/// The upper bound of one process's arguments read (`KERN_ARGMAX`, at most
/// this): the one buffer of a scan.
#[cfg(target_os = "macos")]
const ARGUMENTS_MAX: usize = 1 << 20;

/// The arguments (`argv`, never the environment) of the process `pid`, read
/// into `buffer` (`KERN_PROCARGS2`). Err when they cannot be read.
#[cfg(target_os = "macos")]
fn arguments(pid: i32, buffer: &mut [u8]) -> std::io::Result<Vec<Vec<u8>>> {
    #[cfg(test)]
    if UNREADABLE.with(std::cell::Cell::get) == Some(pid) {
        return Err(std::io::Error::from_raw_os_error(libc::EPERM));
    }
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = buffer.len();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // argc, the executable's path, NULs, then argc NUL-terminated
    // arguments, then the environment (not read).
    let bytes = &buffer[..size];
    if bytes.len() < 4 {
        return Err(std::io::Error::other("procargs_short"));
    }
    let argc = i32::from_ne_bytes(bytes[..4].try_into().unwrap());
    let mut rest = &bytes[4..];
    let path_end = rest
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| std::io::Error::other("procargs_invalid"))?;
    rest = &rest[path_end..];
    let skip = rest.iter().position(|b| *b != 0).unwrap_or(rest.len());
    rest = &rest[skip..];
    let mut args = Vec::new();
    for _ in 0..argc.max(0) {
        let end = rest
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| std::io::Error::other("procargs_invalid"))?;
        args.push(rest[..end].to_vec());
        rest = &rest[end + 1..];
    }
    Ok(args)
}

/// The size of one process's arguments to read, at most `ARGUMENTS_MAX`.
#[cfg(target_os = "macos")]
fn arguments_size() -> std::io::Result<usize> {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut argmax: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut argmax as *mut libc::c_int).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok((argmax.max(4096) as usize).min(ARGUMENTS_MAX))
}

#[cfg(target_os = "linux")]
pub(super) fn process(pid: i32) -> std::io::Result<Option<Found>> {
    use std::os::unix::fs::MetadataExt;
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let uid = match std::fs::metadata(format!("/proc/{pid}")) {
        Ok(meta) => meta.uid(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest.split_whitespace().collect())
        .unwrap_or_default();
    if fields.first() == Some(&"Z") {
        return Ok(None);
    }
    let field = |index: usize| {
        fields
            .get(index)
            .and_then(|value| value.parse::<u64>().ok())
    };
    match (field(2), field(19)) {
        (Some(pgid), Some(start)) if start > 0 => Ok(Some(Found {
            process: Process {
                pid,
                start_us: start,
                pgid: pgid as i32,
                found_by: "",
            },
            uid,
        })),
        _ => Err(std::io::Error::other("process_stat_invalid")),
    }
}
#[cfg(target_os = "linux")]
fn all_pids() -> std::io::Result<Vec<i32>> {
    Ok(std::fs::read_dir("/proc")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .collect())
}
#[cfg(target_os = "linux")]
fn arguments(pid: i32, _buffer: &mut [u8]) -> std::io::Result<Vec<Vec<u8>>> {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    Ok(bytes
        .split(|b| *b == 0)
        .filter(|arg| !arg.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}
#[cfg(target_os = "linux")]
fn arguments_size() -> std::io::Result<usize> {
    Ok(4096)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn process(_pid: i32) -> std::io::Result<Option<Found>> {
    Err(std::io::Error::other("process_table_unsupported"))
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn all_pids() -> std::io::Result<Vec<i32>> {
    Err(std::io::Error::other("process_table_unsupported"))
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn arguments(_pid: i32, _buffer: &mut [u8]) -> std::io::Result<Vec<Vec<u8>>> {
    Err(std::io::Error::other("process_table_unsupported"))
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn arguments_size() -> std::io::Result<usize> {
    Err(std::io::Error::other("process_table_unsupported"))
}

/// A process of this user in the table: its arguments, each with its path
/// made canonical where it differs, or None when they (or a path in them)
/// could not be read (it is then one of every attempt's children).
struct Entry {
    process: Process,
    arguments: Option<Vec<Vec<u8>>>,
}

/// The processes of this user and their arguments, read once (a pass reads
/// the table once and asks it every question of the pass).
pub(super) struct Table {
    processes: Vec<Entry>,
}

/// What reading a running process's arguments came to.
enum Read {
    Arguments(Vec<Vec<u8>>),
    /// It ended while it was read (or the pid is another process's now).
    Ended,
    /// They could not be read while it ran.
    Unreadable,
}

/// The arguments of a running process `found`. A failure is read again
/// while the same process runs.
fn arguments_of_running(found: &Found, buffer: &mut [u8]) -> Read {
    for _ in 0..5 {
        if let Ok(args) = arguments(found.process.pid, buffer) {
            return Read::Arguments(args);
        }
        match process(found.process.pid) {
            Ok(Some(now)) if now.process.start_us == found.process.start_us => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(_) => return Read::Ended,
            Err(_) => return Read::Unreadable,
        }
    }
    Read::Unreadable
}

/// The canonical spelling of an argument's path (absolute, or after its
/// first `=`), when it differs: of its nearest existing ancestor, with the
/// rest appended (review 8, §18 L5). Err when a path in it cannot be read.
fn canonical_argument(arg: &[u8]) -> std::io::Result<Option<Vec<u8>>> {
    use std::os::unix::ffi::OsStrExt;
    let (head, path) = match arg.first() {
        Some(b'/') => (&arg[..0], arg),
        _ => match arg.windows(2).position(|pair| pair == b"=/") {
            Some(at) => (&arg[..=at], &arg[at + 1..]),
            None => return Ok(None),
        },
    };
    let path = Path::new(std::ffi::OsStr::from_bytes(path));
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    let real = loop {
        match std::fs::canonicalize(&existing) {
            Ok(real) => break real,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ENOTDIR) =>
            {
                match (existing.file_name(), existing.parent()) {
                    (Some(name), Some(parent)) => {
                        rest.push(name.to_owned());
                        existing = parent.to_path_buf();
                    }
                    // Nothing of it exists (or `..` past what does): it
                    // has no other spelling.
                    _ => return Ok(None),
                }
            }
            // Not a path any process could open (too long, a loop of links,
            // not a name): no other spelling of it names the work. A shell
            // carrying a long script in one argument is the common case.
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::ENAMETOOLONG | libc::ELOOP | libc::EINVAL | libc::EILSEQ)
                ) =>
            {
                return Ok(None);
            }
            // A path that cannot be read (permissions, I/O): the process is
            // one of the children (review 8, §18 L5).
            Err(error) => return Err(error),
        }
    };
    let mut real = real;
    for name in rest.iter().rev() {
        real.push(name);
    }
    if real.as_path() == path {
        return Ok(None);
    }
    let mut spelled = head.to_vec();
    spelled.extend_from_slice(real.as_os_str().as_bytes());
    Ok(Some(spelled))
}

/// Reads the table: every process of this user and its arguments, through
/// one buffer. `charge` is told of each process read (and fails past the
/// pass's deadline or budget). This process must be found in it first, as
/// itself (its pid, its user, its group, and its own arguments).
pub(super) fn table(
    deadline: Instant,
    charge: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
) -> std::io::Result<Table> {
    let own = std::process::id() as i32;
    let uid = unsafe { libc::geteuid() };
    let mut buffer = vec![0u8; arguments_size()?];
    let me = process(own)?.ok_or_else(|| std::io::Error::other("canary_absent"))?;
    if me.uid != uid || me.process.pgid != unsafe { libc::getpgrp() } {
        return Err(std::io::Error::other("canary_mismatch"));
    }
    let mine = arguments(own, &mut buffer)?;
    let exe = std::env::args_os().next().unwrap_or_default();
    if mine.first().map(Vec::as_slice) != Some(exe.as_encoded_bytes()) {
        return Err(std::io::Error::other("canary_arguments_mismatch"));
    }
    // Review 8 (§18 M1): processes known to run are seen as well.
    #[cfg(test)]
    let peers = CANARY_PEERS
        .with(|peers| peers.borrow().clone())
        .unwrap_or_else(|| vec![unsafe { libc::getppid() }, 1]);
    #[cfg(not(test))]
    let peers = [unsafe { libc::getppid() }, 1];
    for peer in peers {
        if process(peer)?.is_none() {
            return Err(std::io::Error::other(format!("canary_peer_absent:{peer}")));
        }
    }
    #[cfg(test)]
    let pids = match FIXTURE_PIDS.with(|pids| pids.borrow().clone()) {
        Some(pids) => pids,
        None => all_pids()?,
    };
    #[cfg(not(test))]
    let pids = all_pids()?;
    if !pids.contains(&own) {
        return Err(std::io::Error::other("canary_unlisted"));
    }
    let mut processes = Vec::new();
    for pid in pids {
        if Instant::now() >= deadline {
            return Err(std::io::Error::other("process_table_deadline"));
        }
        if pid == own {
            continue;
        }
        // A process that cannot be read is one of the children (its pid
        // the key; its start time unknown).
        let found = match process(pid) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(_) => {
                charge(1, 0)?;
                processes.push(Entry {
                    process: Process {
                        pid,
                        start_us: 0,
                        pgid: 0,
                        found_by: "",
                    },
                    arguments: None,
                });
                continue;
            }
        };
        if found.uid != uid {
            continue;
        }
        let arguments = match arguments_of_running(&found, &mut buffer) {
            Read::Ended => continue,
            Read::Unreadable => None,
            Read::Arguments(args) => {
                let mut spelled = Vec::with_capacity(args.len());
                let mut readable = true;
                for arg in &args {
                    match canonical_argument(arg) {
                        Ok(Some(canonical)) => spelled.push(canonical),
                        Ok(None) => {}
                        Err(_) => readable = false,
                    }
                }
                let mut all = args;
                all.extend(spelled);
                readable.then_some(all)
            }
        };
        charge(
            1,
            arguments.iter().flatten().map(|arg| arg.len() as u64).sum(),
        )?;
        processes.push(Entry {
            process: found.process,
            arguments,
        });
    }
    Ok(Table { processes })
}

/// The spellings of `work` to look for: its own and its canonical one (of
/// its nearest existing ancestor, with the rest appended).
fn spellings(work: &Path) -> Vec<PathBuf> {
    let mut spellings = vec![work.to_path_buf()];
    let mut existing = work.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (
            existing.file_name().map(|n| n.to_owned()),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    if let Ok(mut canonical) = std::fs::canonicalize(&existing) {
        for name in rest.iter().rev() {
            canonical.push(name);
        }
        if canonical != work {
            spellings.push(canonical);
        }
    }
    spellings
}

/// Whether an argument names `work` (or a path under it).
fn names(arg: &[u8], spelling: &[u8]) -> bool {
    arg.windows(spelling.len()).enumerate().any(|(at, window)| {
        window == spelling
            && matches!(
                arg.get(at + spelling.len()),
                None | Some(b'/') | Some(b'"') | Some(b'\'') | Some(b',')
            )
    })
}

impl Table {
    /// The processes of an attempt's children: each recorded one still
    /// running (same pid and start time; a record without a start time
    /// does not tell its process from a later one of that pid, and is taken
    /// for running while that pid runs), every process whose arguments name
    /// `work`, and every process whose arguments could not be read.
    pub(super) fn children(&self, recorded: &[Process], work: &Path) -> std::io::Result<Children> {
        let mut running = Vec::new();
        for recorded in recorded {
            if let Some(now) = process(recorded.pid)?
                && (recorded.start_us == 0 || now.process.start_us == recorded.start_us)
            {
                running.push(Process {
                    found_by: "recorded",
                    ..now.process
                });
            }
        }
        let spellings = spellings(work);
        for entry in &self.processes {
            if running.iter().any(|known| known.pid == entry.process.pid) {
                continue;
            }
            let named = match &entry.arguments {
                // Review 8 (§18 M2): not read, so not known not to be one.
                None => true,
                Some(args) => args.iter().any(|arg| {
                    spellings
                        .iter()
                        .any(|spelling| names(arg, spelling.as_os_str().as_encoded_bytes()))
                }),
            };
            if named {
                running.push(Process {
                    found_by: if entry.arguments.is_none() {
                        "unreadable"
                    } else {
                        "named"
                    },
                    ..entry.process.clone()
                });
            }
        }
        Ok(if running.is_empty() {
            Children::Gone
        } else {
            Children::Running(running)
        })
    }
}

/// One question to a table read now (tests).
#[cfg(test)]
pub(super) fn children(recorded: &[Process], work: &Path) -> std::io::Result<Children> {
    table(
        Instant::now() + std::time::Duration::from_secs(30),
        &mut |_, _| Ok(()),
    )?
    .children(recorded, work)
}
