//! The processes that exist, as the Processes view lists them: one row for
//! each process, its threads counted under it.
//!
//! What a row says is what the kernel's table holds: that a process exists,
//! how many threads it has and whether it waits. A matched AArch64
//! execution-time sample can supply CPU use. Other providers or missing
//! measurements leave the column empty.
//!
//! The list is kept beside the snapshot, which carries only its number
//! (`ShellSnapshotV1::process_list`): it is long, and it changes once a
//! second at most while the view is shown.

use super::custom::ShellNameV1;
use super::stamps::ShellStampV1;

/// Rows the list keeps. Processes beyond them are counted.
pub const SHELL_PROCESS_ROWS: usize = 64;

/// What kind of program a process runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellProcessKindV1 {
    /// A service of the system.
    Service,
    /// A program. Which system it was made for is not known: the kernel's
    /// table does not say.
    Program,
    /// A program made for Linux: only those have threads here.
    Linux,
}

impl ShellProcessKindV1 {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Service => "サービス",
            Self::Program => "プログラム",
            Self::Linux => "Linux プログラム",
        }
    }
}

/// One entry of the kernel's table, with what the display knows of it.
#[derive(Clone, Copy, Debug)]
pub struct ShellProcessSeenV1 {
    pub pid: u32,
    /// The process a thread belongs to; its own id, or 0, for a process.
    pub group: u32,
    pub waiting: bool,
    pub kind: ShellProcessKindV1,
    /// Empty when nobody knows what it is called.
    pub name: ShellNameV1,
    /// The sign its package brought.
    pub stamp: Option<ShellStampV1>,
    /// Share of one core over the last second, where that is measured.
    pub cpu_permille: Option<u16>,
}

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellProcessV1 {
    pub pid: u32,
    pub kind: ShellProcessKindV1,
    pub name: ShellNameV1,
    pub stamp: Option<ShellStampV1>,
    pub threads: u16,
    /// Every thread of it waits.
    pub waiting: bool,
    pub cpu_permille: Option<u16>,
}

/// The rows, by process id, and how many processes there are beyond them.
pub struct ShellProcessListV1 {
    rows: [Option<ShellProcessV1>; SHELL_PROCESS_ROWS],
    len: usize,
    more: u32,
}

impl ShellProcessListV1 {
    pub const EMPTY: Self = Self {
        rows: [None; SHELL_PROCESS_ROWS],
        len: 0,
        more: 0,
    };

    /// Groups what the kernel's table held. `unseen` is how many entries it
    /// had beyond those handed over.
    pub fn of(seen: &[ShellProcessSeenV1], unseen: u32) -> Self {
        let mut list = Self {
            more: unseen,
            ..Self::EMPTY
        };
        for entry in seen {
            list.add(entry);
        }
        list.rows[..list.len].sort_unstable_by_key(|row| row.map(|row| row.pid));
        list
    }

    fn add(&mut self, entry: &ShellProcessSeenV1) {
        let pid = if entry.group == 0 {
            entry.pid
        } else {
            entry.group
        };
        let leads = pid == entry.pid;
        let kind = if leads {
            entry.kind
        } else {
            ShellProcessKindV1::Linux
        };
        if let Some(row) = self.rows[..self.len]
            .iter_mut()
            .flatten()
            .find(|row| row.pid == pid)
        {
            row.threads = row.threads.saturating_add(1);
            row.waiting &= entry.waiting;
            if kind == ShellProcessKindV1::Linux {
                row.kind = kind;
            }
            row.cpu_permille = match (row.cpu_permille, entry.cpu_permille) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                (a, b) => a.or(b),
            };
            if leads || row.name.is_empty() {
                row.name = entry.name;
                row.stamp = entry.stamp;
            }
            return;
        }
        let Some(free) = self.rows.get_mut(self.len) else {
            self.more = self.more.saturating_add(1);
            return;
        };
        *free = Some(ShellProcessV1 {
            pid,
            kind,
            name: entry.name,
            stamp: entry.stamp,
            threads: 1,
            waiting: entry.waiting,
            cpu_permille: entry.cpu_permille,
        });
        self.len += 1;
    }

    pub fn rows(&self) -> impl Iterator<Item = &ShellProcessV1> + '_ {
        self.rows[..self.len].iter().flatten()
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Entries that have no row.
    pub const fn more(&self) -> u32 {
        self.more
    }
}

struct Kept {
    list: ShellProcessListV1,
    generation: u32,
}

#[cfg(not(test))]
static PROCESSES: spin::Mutex<Kept> = spin::Mutex::new(Kept::NONE);
// Tests run side by side, and draw what the list says: each has its own, so
// that no other can put one in place between two of its pictures.
#[cfg(test)]
std::thread_local! {
    static PROCESSES: spin::Mutex<Kept> = const { spin::Mutex::new(Kept::NONE) };
}

impl Kept {
    const NONE: Self = Self {
        list: ShellProcessListV1::EMPTY,
        generation: 0,
    };

    fn with<R>(of: impl FnOnce(&mut Self) -> R) -> R {
        #[cfg(not(test))]
        return of(&mut PROCESSES.lock());
        #[cfg(test)]
        return PROCESSES.with(|kept| of(&mut kept.lock()));
    }
}

/// Puts a new list in place and returns its number, which goes into
/// `ShellSnapshotV1::process_list`.
pub fn set_shell_processes(list: ShellProcessListV1) -> u32 {
    Kept::with(|kept| {
        kept.list = list;
        kept.generation = kept.generation.wrapping_add(1).max(1);
        kept.generation
    })
}

/// Reads the list. `read` must not set one.
pub(super) fn with_processes<R>(read: impl FnOnce(&ShellProcessListV1) -> R) -> R {
    Kept::with(|kept| read(&kept.list))
}

/// The spatial renderer copies a small page of values before drawing. It
/// never holds this lock across a paint, a keyboard action or a syscall.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn observed<R>(read: impl FnOnce(u32, &ShellProcessListV1) -> R) -> R {
    Kept::with(|kept| read(kept.generation, &kept.list))
}
