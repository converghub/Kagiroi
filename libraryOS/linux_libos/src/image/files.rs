//! Kind Files (stage 5c, `abi::compat_connection`): the ordinary file names
//! of a process that has no private workspace and unchanged credentials
//! (`run`, codex, the terminal's shells and builds) are LinuxCompat's, in
//! one mount every such process shares: the upper layer of an overlay over
//! the read-only boot archive, whose root is `/` (`/proc`, `/sys` and
//! `/dev` stay apart). Names below `/tmp`, `/root` and `/home` are asked
//! there always; any other name only when the server's table of changed
//! directories (this connection's control page) has the bit of a directory
//! on its way: the rest is the lower layer's, the Kernel's boot index, with
//! no request. A name the upper layer lacks where it merges with the lower
//! one (`RESULT_LOWER_V1`) is looked up below, by the name the server gives
//! after a link. A change of a lower name makes it the upper layer's first:
//! its directories are copied up (merged), a file with its bytes and mode
//! (a write, a truncation, a chmod, a rename, a link), and a removed one
//! leaves a whiteout. A made name tells the server whether the lower layer
//! has one there (`FILES_MODE_*`). The listing of a merged directory adds
//! the lower names the upper layer neither has nor hid.
//!
//! On its first such name the libOS opens the process's own files
//! connection; the Kernel refuses one to a process with a Linux syscall
//! filter, a changed root, a workspace or changed credentials, which keeps
//! the ordinary calls. A name is taken in its lexical absolute form (a
//! relative one from the Kernel's current directory, or from the name the
//! Kernel recorded for a directory descriptor), or relative to a directory
//! of the mount the process holds. openat, newfstatat, statx, faccessat,
//! faccessat2, readlinkat, mkdirat, unlinkat, symlinkat, linkat, renameat,
//! renameat2, fchmodat and chdir of such a name are one name request each,
//! served there; an open's description is bound to a new descriptor of the
//! Kernel's table (`SELF_OP_BIND_FILE_V1`) whose fd operations go over the
//! same connection (`direct.rs`). linkat and renameat between the mount and
//! another filesystem are EXDEV. A name the mount does not have is looked
//! up the ordinary way by a lookup (open without O_CREAT, a stat, an access,
//! a readlink, an unlink, a chmod, an exec): files the Kernel's boot
//! filesystem made there before (a boot file, a published private file)
//! stay readable below the mount's.
//!
//! chdir checks the directory here (the mount, or a stat of the Kernel's)
//! and the Kernel keeps its name. fchdir of a directory of the mount changes
//! to the name the server gives it. execve of a script of the mount runs its
//! interpreter, as Linux reads the `#!` line; of a link that leaves the
//! mount, its target. A shared mapping can borrow the mount's pages.
//! Process record locks go through the description's server (direct.rs),
//! where all owners can observe conflicting ranges.
//!
//! Stage 5c-1: a process with a private workspace asks its names the same
//! way on its workspace connection (the Kernel says which kind a process
//! has, `FILES_PROBE_V1`). Its names are the workspace's below the routes the
//! server answers (`NAME_ROUTES_V1`, kept with the generation the server
//! writes in the connection's page); a name there that does not exist is
//! the workspace's answer, never the boot filesystem's, and one the server
//! finds below no route this process may use (`RESULT_LOWER_V1`) is the
//! ordinary call's. The workspace's descriptions keep the Kernel's mmap
//! and its exec.
//!
//! mknodat of a FIFO and truncate of a name are one request too, for either
//! kind of process; a FIFO's openers meet by themselves (`fifo.rs`).
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::channel::KEY_SECRET_BYTES_V1;
use abi::compat_connection::{self as ring, FilesNameRequestV1};
use abi::linux_workspace::WorkspaceOperation as Op;
use linux_libos::files_name::{self, IssuedFile};

use super::{direct, eventfd, fdvalues, svc6};

pub(super) const NR_MKDIRAT: u64 = 34;
pub(super) const NR_UNLINKAT: u64 = 35;
pub(super) const NR_SYMLINKAT: u64 = 36;
pub(super) const NR_LINKAT: u64 = 37;
pub(super) const NR_RENAMEAT: u64 = 38;
pub(super) const NR_TRUNCATE: u64 = 45;
pub(super) const NR_CHDIR: u64 = 49;
pub(super) const NR_FCHMODAT: u64 = 53;
pub(super) const NR_FCHMOD: u64 = 52;
pub(super) const NR_UTIMENSAT: u64 = 88;
pub(super) const NR_UMASK: u64 = 166;
pub(super) const NR_MMAP: u64 = 222;
pub(super) const NR_RENAMEAT2: u64 = 276;
const NR_GETCWD: u64 = 17;
const NR_FCNTL: u64 = 25;
pub(super) const NR_MKNODAT: u64 = 33;
const NR_FACCESSAT: u64 = 48;
const NR_OPENAT: u64 = 56;
const NR_CLOSE: u64 = abi::linux_descriptor::NR_CLOSE as u64;
const NR_PREAD64: u64 = 67;
const NR_READLINKAT: u64 = 78;
const NR_NEWFSTATAT: u64 = 79;
const NR_MPROTECT: u64 = 226;
const F_GETFL: u64 = 3;
const NR_STATX: u64 = 291;
const NR_FACCESSAT2: u64 = 439;
const NR_SELF: u64 = abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1 as u64;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;

const ENOENT: i64 = 2;
const EIO: i64 = 5;
const EAGAIN: i64 = 11;
const ENOTDIR: i64 = 20;
const EINVAL: i64 = 22;
const EXDEV: i64 = 18;
const EEXIST: i64 = 17;
const EACCES: i64 = 13;
const EROFS: i64 = 30;
const ENAMETOOLONG: i64 = 36;
const ENOSYS: i64 = 38;
const EOPNOTSUPP: i64 = 95;
const ESTALE: i64 = 116;

const AT_FDCWD: u64 = -100i64 as u64;
const LOWER: i64 = ring::RESULT_LOWER_V1;
/// What the server tells a program it lets meet others at a node.
pub(super) type Secret = [u8; KEY_SECRET_BYTES_V1];
const EISDIR: i64 = 21;
const O_WRONLY: u32 = 1;
const O_EXCL: u32 = 0o200;
const O_TRUNC: u32 = 0o1000;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_EMPTY_PATH: u64 = 0x1000;
const AT_SYMLINK_FOLLOW: u64 = 0x400;
const O_CREAT: u32 = 0o100;
const O_DIRECTORY: u32 = 0o40000;
const O_NOFOLLOW: u32 = 0o100000;
const O_CLOEXEC: u32 = 0o2000000;
const O_PATH: u32 = 0o10000000;
const O_TMPFILE: u32 = 0o20000000 | O_DIRECTORY;
/// O_DSYNC, O_SYNC, O_ASYNC, O_DIRECT and O_NOATIME: a memory file is
/// always as durable as it gets, and is never cached apart.
const O_IGNORED: u32 = 0o10000 | 0o4010000 | 0o20000 | 0o200000 | 0o1000000;
const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFIFO: u64 = 0o010000;
const MAP_SHARED: u64 = 1;
const MAP_PRIVATE: u64 = 2;
const MAP_ANONYMOUS: u64 = 0x20;
const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const RENAME_NOREPLACE: u64 = 1;

/// Names this long or longer are the ordinary call's.
const NAME: usize = 1024;
/// A lexical absolute name: the Kernel's current directory and a name.
const ABSOLUTE: usize = 2 * NAME;

const UNKNOWN: u32 = 0;
const OPEN: u32 = 1;
const NONE: u32 = 2;
static STATE: AtomicU32 = AtomicU32::new(UNKNOWN);
static CONNECTION: AtomicU64 = AtomicU64::new(0);
static BASE: AtomicU64 = AtomicU64::new(0);
/// The process's creation mask. The Kernel keeps one only for a process
/// with restricted credentials; this image's starts as Linux's default.
/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static UMASK: AtomicU32 = AtomicU32::new(0);

/// Linux's default creation mask, at the image's entry.
pub(super) fn start_tables() {
    UMASK.store(0o022, Ordering::Relaxed);
}
/// Whether a workspace process took the Kernel's mask over (stage 5c-1).
static UMASK_LEARNED: AtomicU32 = AtomicU32::new(0);
/// `ring::FILES_KIND_*` of this process's names, once the Kernel said it;
/// `NO_KIND` when it has none.
static KIND: AtomicU64 = AtomicU64::new(0);
const NO_KIND: u64 = u64::MAX;

/// Check the calling task's admission without opening a connection.
fn probe_kind() -> i64 {
    svc6(
        NR_SELF,
        ring::SELF_OP_OPEN_FILES_V1,
        0,
        0,
        ring::FILES_PROBE_V1,
        0,
        0,
    )
}

/// The kind of this process's names (zero: none now).
fn kind() -> u64 {
    if eventfd::filtered() {
        return 0;
    }
    let cached = KIND.load(Ordering::Acquire);
    if cached == NO_KIND {
        return 0;
    }
    // A vfork child asks as its parent's group: what the group has decided
    // (`before_vfork`), never a decision of its own in the shared memory.
    if super::clone::child().is_some() {
        return cached;
    }
    let rc = files_name::name_scope(
        cached,
        super::bootfs::no_workspace_scope,
        probe_kind,
        // Publish the change of kind only after retiring the cached pair.
        // connection() must get a new ID and window for the first name.
        || STATE.store(UNKNOWN, Ordering::Release),
    );
    match rc as u64 {
        ring::FILES_KIND_SHARED_V1 | ring::FILES_KIND_WORKSPACE_V1 => {
            if rc as u64 != cached {
                KIND.store(rc as u64, Ordering::Release);
            }
            rc as u64
        }
        // No server bound yet: ask again later.
        _ if rc == -EAGAIN => {
            KIND.store(0, Ordering::Release);
            0
        }
        _ => {
            KIND.store(NO_KIND, Ordering::Release);
            0
        }
    }
}

/// The process's files connection and its pages, opened on first use.
fn connection() -> Option<(u64, u64)> {
    if eventfd::filtered() {
        return None;
    }
    match STATE.load(Ordering::Acquire) {
        OPEN => {
            return Some((
                CONNECTION.load(Ordering::Acquire),
                BASE.load(Ordering::Acquire),
            ));
        }
        NONE => return None,
        _ => {}
    }
    // A vfork child uses its group's open connection only (stage 5c-1): the
    // connection, its window and this memory's records are the parent's.
    if super::clone::child().is_some() {
        return None;
    }
    let mut info = ring::FilesInfoV1::default();
    let rc = svc6(
        NR_SELF,
        ring::SELF_OP_OPEN_FILES_V1,
        (&raw mut info) as u64,
        ring::FILES_INFO_BYTES_V1 as u64,
        0,
        0,
        0,
    );
    if rc == 0 && info.client_window != 0 {
        CONNECTION.store(info.connection, Ordering::Release);
        BASE.store(info.client_window, Ordering::Release);
        KIND.store(info.kind, Ordering::Release);
        STATE.store(OPEN, Ordering::Release);
        return Some((info.connection, info.client_window));
    }
    // No server bound yet: ask again later. Any other refusal is final for
    // this image (its credentials, filter, root or workspace).
    if rc != -EAGAIN {
        STATE.store(NONE, Ordering::Release);
    }
    None
}

/// Before a vfork: the group's connection is open for the child to ask on
/// (stage 5c-1), as it would be at the group's first name; nothing when
/// the group asks no names on a connection.
pub(super) fn before_vfork() {
    if kind() != 0 {
        let _ = connection();
    }
}

/// A vfork child's name call (stage 5c-1, also the entry of stage 5c-3's
/// names): the same answer as `path_call` and `chdir`, asked on the
/// parent's group connection, which the Kernel admits for a child in its
/// parent's address space until its exec. The child changes nothing of the
/// connection in the shared memory and records no description there: a
/// description is bound in the child's own table. The caller records the
/// final number after name fallback. The child's mask is the Kernel's.
/// Return `None` for an unrelated mount or a closed connection.
pub(super) fn child_path_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    if kind() == 0 {
        return None;
    }
    match nr {
        NR_CHDIR => Some(chdir(a)),
        _ if abi::linux_workspace::name_mutation_v1(nr) || nr == NR_TRUNCATE => {
            path_call(nr, a, b, c, d, e).or_else(|| outside(nr, a, b, c, d))
        }
        _ => path_call(nr, a, b, c, d, e),
    }
}

/// A forked child has no connection of its own yet.
pub(super) fn after_fork() {
    STATE.store(UNKNOWN, Ordering::Release);
    CONNECTION.store(0, Ordering::Release);
    BASE.store(0, Ordering::Release);
}

/// A changed root's names are its own: none goes to a connection again.
pub(super) fn give_up() {
    KIND.store(NO_KIND, Ordering::Release);
    STATE.store(NONE, Ordering::Release);
}

/// After a credential change the Kernel decides again.
pub(super) fn after_credentials() {
    STATE.store(UNKNOWN, Ordering::Release);
    KIND.store(0, Ordering::Release);
}

/// The routes of this process's workspace, as encoded by the server: a
/// seqlock over words, so a signal handler never waits for a writer.
const ROUTE_WORDS: usize = ring::ROUTES_BYTES_V1.div_ceil(8);
static ROUTE_TABLE: [AtomicU64; ROUTE_WORDS] = [const { AtomicU64::new(0) }; ROUTE_WORDS];
static ROUTE_SEQ: AtomicU64 = AtomicU64::new(0);
static ROUTE_WRITER: AtomicU32 = AtomicU32::new(0);
type Routes = [Option<ring::RouteV1>; abi::vfs_mount::MAX_ROUTES];

/// The kept table, when a reader sees it whole.
fn kept_routes() -> Option<(u64, Routes)> {
    for _ in 0..64 {
        let before = ROUTE_SEQ.load(Ordering::Acquire);
        if before & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        let mut bytes = [0u8; ROUTE_WORDS * 8];
        for (word, out) in ROUTE_TABLE.iter().zip(bytes.chunks_exact_mut(8)) {
            out.copy_from_slice(&word.load(Ordering::Relaxed).to_le_bytes());
        }
        core::sync::atomic::fence(Ordering::Acquire);
        if ROUTE_SEQ.load(Ordering::Relaxed) == before {
            return ring::routes_decode_v1(&bytes);
        }
    }
    None
}

fn keep_routes(bytes: &[u8]) {
    if ROUTE_WRITER.swap(1, Ordering::Acquire) != 0 {
        return;
    }
    let seq = ROUTE_SEQ.load(Ordering::Relaxed);
    ROUTE_SEQ.store(seq + 1, Ordering::Relaxed);
    core::sync::atomic::fence(Ordering::Release);
    for (index, word) in ROUTE_TABLE.iter().enumerate() {
        let mut raw = [0u8; 8];
        let start = (index * 8).min(bytes.len());
        let end = (start + 8).min(bytes.len());
        raw[..end - start].copy_from_slice(&bytes[start..end]);
        word.store(u64::from_le_bytes(raw), Ordering::Relaxed);
    }
    ROUTE_SEQ.store(seq + 2, Ordering::Release);
    ROUTE_WRITER.store(0, Ordering::Release);
}

/// The workspace's routes for the connection whose pages start at `base`:
/// the kept table while its generation is the one the server wrote there,
/// else the server's answer.
fn workspace_routes(base: u64) -> Option<Routes> {
    // SAFETY: an aligned word of this process's mapped control page.
    let published = unsafe { &*((base + ring::WORD_ROUTES_V1 as u64 * 8) as *const AtomicU64) }
        .load(Ordering::Acquire);
    if let Some((generation, routes)) = kept_routes()
        && generation != 0
        && generation == published
    {
        return Some(routes);
    }
    let mut table = [0u8; ring::ROUTES_BYTES_V1];
    let length = ask(
        ring::NAME_ROUTES_V1,
        0,
        0,
        (0, 0),
        b"",
        b"",
        ring::ROUTES_BYTES_V1 as u32,
        |result, window, _| {
            if result > 0 && result as usize <= table.len() {
                table[..result as usize].copy_from_slice(&window[..result as usize]);
                result as usize
            } else {
                0
            }
        },
        |_| 0,
    )?;
    let (_, routes) = ring::routes_decode_v1(&table[..length])?;
    keep_routes(&table[..length]);
    Some(routes)
}

/// Whether the lexical absolute `path` lies below none of this process's
/// workspace routes: known only for a process whose names are a
/// workspace's and whose connection is open (`resolve` opened it).
pub(super) fn outside_routes(path: &[u8]) -> bool {
    if KIND.load(Ordering::Acquire) != ring::FILES_KIND_WORKSPACE_V1
        || STATE.load(Ordering::Acquire) != OPEN
        || super::clone::child().is_some()
    {
        return false;
    }
    let mut normal = [0u8; NAME];
    let Some(n) = files_name::normalize(b"/", path, &mut normal) else {
        return false;
    };
    workspace_routes(BASE.load(Ordering::Acquire))
        .is_some_and(|routes| ring::route_of_v1(&routes, &normal[..n]).is_none())
}

/// umask: the libOS's mask, also given to the Kernel (which keeps it for a
/// process with restricted credentials and answers that one's old mask).
pub(super) fn umask(mask: u64) -> i64 {
    let kernel = svc6(NR_UMASK, mask, 0, 0, 0, 0, 0);
    let previous = UMASK.swap(mask as u32 & 0o777, Ordering::AcqRel);
    if kernel >= 0 {
        kernel
    } else {
        i64::from(previous)
    }
}

fn creation_mode(mode: u64) -> u64 {
    let workspace = KIND.load(Ordering::Acquire) == ring::FILES_KIND_WORKSPACE_V1;
    if super::clone::child().is_some() {
        // A vfork child's mask is its own (the Kernel's), not this memory's.
        let kept = svc6(NR_UMASK, 0o022, 0, 0, 0, 0, 0);
        if kept < 0 {
            return mode & 0o777;
        }
        svc6(NR_UMASK, kept as u64, 0, 0, 0, 0, 0);
        let bits = if workspace { 0o777 } else { 0o7777 };
        return mode & bits & !(kept as u64 & 0o777);
    }
    if workspace && UMASK_LEARNED.swap(1, Ordering::AcqRel) == 0 {
        // A process with restricted credentials keeps its mask in the
        // Kernel across exec: take it over once.
        let kept = svc6(NR_UMASK, 0o022, 0, 0, 0, 0, 0);
        if kept >= 0 {
            svc6(NR_UMASK, kept as u64, 0, 0, 0, 0, 0);
            UMASK.store(kept as u32 & 0o777, Ordering::Release);
        }
    }
    // A workspace's mount takes the permission bits only, as the Kernel's
    // projection sent them.
    let bits = if workspace { 0o777 } else { 0o7777 };
    mode & bits & !u64::from(UMASK.load(Ordering::Acquire))
}

/// The caller's NUL-terminated name at `at` (a fault is the caller's): its
/// length, or `None` for a null page or a name too long to answer here.
fn read_name(at: u64, out: &mut [u8; NAME]) -> Option<usize> {
    if at < 0x1000 {
        return None;
    }
    for i in 0..NAME {
        // SAFETY: the caller's name, up to its NUL.
        let byte = unsafe { ((at + i as u64) as *const u8).read_volatile() };
        if byte == 0 {
            return Some(i);
        }
        out[i] = byte;
    }
    None
}

/// A name of the files mount: relative to the directory reference `dir`
/// (zero: the mount's root, so the name has no leading `/`), with its
/// lexical absolute form when it has one.
/// The caller lends the storage. Moving a parsed name through dispatch
/// must never copy the path on the application's stack.
struct Name<'a> {
    buf: &'a mut [u8; ABSOLUTE],
    start: usize,
    len: usize,
    dir: u64,
    absolute: bool,
    /// The files mount lies over the boot filesystem: a missing name of it
    /// may be the boot filesystem's. A workspace's is never (stage 5c-1).
    over_lower: bool,
    /// The server's name to look up below after a link replaced the asked
    /// one (`ask_name`), or the name was copied up at its canonical place.
    rewritten: bool,
}

// Both operands of a rename can be live across an overlay lookup.
const _: () = assert!(core::mem::size_of::<Name<'_>>() <= 64);

impl Name<'_> {
    fn relative(&self) -> &[u8] {
        &self.buf[self.start..self.start + self.len]
    }

    /// The name is now the absolute `path` (from the mount's root).
    fn rewrite(&mut self, path: &[u8]) -> bool {
        let Some(dest) = self.buf.get_mut(..path.len()) else {
            return false;
        };
        dest.copy_from_slice(path);
        self.start = 1;
        self.len = path.len() - 1;
        self.dir = 0;
        self.absolute = true;
        self.rewritten = true;
        true
    }

    /// The lexical absolute name, without a NUL.
    fn absolute(&self) -> Option<&[u8]> {
        (self.absolute && self.start > 0).then(|| &self.buf[self.start - 1..self.start + self.len])
    }

    /// The lexical absolute name with a NUL, for the Kernel.
    fn absolute_c(&mut self) -> Option<u64> {
        if !self.absolute || self.start == 0 {
            return None;
        }
        let end = self.start + self.len;
        *self.buf.get_mut(end)? = 0;
        Some(self.buf[self.start - 1..].as_ptr() as u64)
    }
}

/// Resolve a path in the files mount, or return None to leave the
/// ordinary call to the caller.
/// `change`: the call changes the name (a lookup of a name no changed
/// directory leads to is the lower layer's alone).
fn resolve(dirfd: u64, at: u64, change: bool, buf: &mut [u8; ABSOLUTE]) -> Option<Name<'_>> {
    let mut raw = [0u8; NAME];
    let len = read_name(at, &mut raw)?;
    let raw = &raw[..len];
    if raw.is_empty() {
        return None;
    }
    let kind = kind();
    if kind == 0 {
        return None;
    }
    let mut name = Name {
        buf,
        start: 0,
        len: 0,
        dir: 0,
        absolute: true,
        over_lower: kind == ring::FILES_KIND_SHARED_V1,
        rewritten: false,
    };
    let length = if raw.starts_with(b"/") {
        files_name::normalize(b"/", raw, name.buf)
    } else if dirfd == AT_FDCWD {
        let mut cwd = [0u8; NAME];
        let n = directory_name(dirfd, &mut cwd)?;
        files_name::normalize(&cwd[..n], raw, name.buf)
    } else if let Some(reference) = directory_of(dirfd) {
        // A directory of the mount: the name is its server's to walk.
        let trimmed = trim_slashes(raw);
        name.buf[..trimmed.len()].copy_from_slice(trimmed);
        name.len = trimmed.len();
        name.dir = reference;
        name.absolute = false;
        return Some(name);
    } else {
        let mut base = [0u8; NAME];
        let n = directory_name(dirfd, &mut base)?;
        files_name::normalize(&base[..n], raw, name.buf)
    };
    let length = length?;
    let used = if change { Use::Change } else { Use::Lookup };
    let start = start_of(kind, &name.buf[..length], used)?;
    name.start = start;
    name.len = length - start;
    Some(name)
}

/// The absolute name of the current directory or of a directory of the
/// Kernel's table.
fn directory_name(dirfd: u64, out: &mut [u8; NAME]) -> Option<usize> {
    let at = out.as_mut_ptr() as u64;
    if dirfd == AT_FDCWD {
        let got = svc6(NR_GETCWD, at, NAME as u64, 0, 0, 0, 0);
        return (got > 1).then(|| got as usize - 1);
    }
    let name = abi::proc_self::OP_FD_NAME_V1;
    let got = svc6(NR_PROC_SELF, name, dirfd, at, NAME as u64, 0, 0);
    let (_, n) = abi::proc_self::split_fd_name(got)?;
    (n != 0 && n < NAME && out[0] == b'/').then_some(n)
}

/// What a call does with a name (`start_of`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// A lookup: in the overlay, only a name a changed directory leads to
    /// (or one below the roots) is asked above; the rest is the lower
    /// layer's alone.
    Lookup,
    /// A change of the name: any name of the overlay.
    Change,
    /// A socket node on the overlay. The runtime's channels keep their
    /// path keys even on a process with a shared files connection.
    Socket,
}

/// Whose the lexical absolute `path` is, the one place that decides it for
/// this process's connection (of `kind`): where the part the connection
/// takes starts. Below a route of a workspace, the whole name (the server
/// places it below its route); in the shared mount, the upper layer of the
/// overlay over the boot archive, from its root `/` (`/proc`, `/sys` and
/// `/dev` apart), as `used` says. `None`: the name is not the connection's.
fn start_of(kind: u64, path: &[u8], used: Use) -> Option<usize> {
    if kind == ring::FILES_KIND_WORKSPACE_V1 {
        return workspace_start(path);
    }
    let relative = match used {
        Use::Socket => files_name::shared_socket_relative(path)?,
        Use::Lookup | Use::Change => ring::overlay_relative_v1(path)?,
    };
    let (_, base) = connection()?;
    if used == Use::Lookup && !touches_upper(base, path) {
        return None;
    }
    Some(path.len() - relative.len())
}

// The route table is needed only on a private mount. Keep its stack
// frame out of every shared-mount lookup, including recursive links.
#[inline(never)]
fn workspace_start(path: &[u8]) -> Option<usize> {
    let (_, base) = connection()?;
    let routes = workspace_routes(base)?;
    ring::route_of_v1(&routes, path)?;
    Some(1)
}

/// The name of an AF_UNIX socket at lexical absolute `path`, as this
/// process's connection takes it (`start_of`): a socket's node is where an
/// open or a stat of the same name looks.
fn socket_name(path: &[u8]) -> Option<(u64, &[u8])> {
    let kind = kind();
    if kind == 0 {
        return None;
    }
    let start = start_of(kind, path, Use::Socket)?;
    Some((kind, path.get(start..)?))
}

/// The reference of descriptor `fd` when it is a description of the mount
/// (a process without a files connection holds none).
fn directory_of(fd: u64) -> Option<u64> {
    // A vfork child can replace the original number after duplicating it,
    // or open a directory that has no corresponding number in the parent.
    if super::clone::child().is_some() {
        return direct::child_reference(fd, connection()?);
    }
    if !direct::maybe_bound(fd) {
        return None;
    }
    connection()?;
    direct::reference(fd)
}

fn trim_slashes(mut name: &[u8]) -> &[u8] {
    while name.len() > 1 && name.ends_with(b"/") {
        name = &name[..name.len() - 1];
    }
    name
}

/// One name request: `answer` reads the result and the window. `None` when
/// the process has no files connection.
#[allow(clippy::too_many_arguments)]
fn ask<R>(
    operation: u32,
    flags: u32,
    mode: u64,
    dirs: (u64, u64),
    first: &[u8],
    second: &[u8],
    output_limit: u32,
    mut answer: impl FnMut(i64, &[u8], (u64, u64)) -> R,
    failed: impl Fn(i64) -> R,
) -> Option<R> {
    let request = FilesNameRequestV1 {
        operation,
        flags,
        mode,
        directory: dirs.0,
        other_directory: dirs.1,
        first_len: first.len() as u32,
        second_len: second.len() as u32,
        output_limit,
        reserved: 0,
    };
    let mut answered = None;
    let asked = ask_server(&request, first, second, &mut |result, window, issuer| {
        answered = Some(answer(result, window, issuer));
    })?;
    match asked {
        Ok(()) => answered.or_else(|| Some(failed(-EIO))),
        Err(errno) => Some(failed(errno)),
    }
}

/// `ask`, whatever the answer becomes. `None`: the ordinary call's; `Err`:
/// the errno of a request nothing answered.
fn ask_server(
    request: &FilesNameRequestV1,
    first: &[u8],
    second: &[u8],
    answer: &mut dyn FnMut(i64, &[u8], (u64, u64)),
) -> Option<Result<(), i64>> {
    let fill = |window: &mut [u8]| {
        let head = request.to_bytes();
        let end = head.len() + first.len() + second.len();
        window[..head.len()].copy_from_slice(&head);
        window[head.len()..head.len() + first.len()].copy_from_slice(first);
        window[head.len() + first.len()..end].copy_from_slice(second);
        end
    };
    files_name::request_name(
        connection,
        |id, base, reply| direct::ring_name(id, base, &fill, reply),
        answer,
        || super::clone::child().map(|_| KIND.load(Ordering::Acquire)),
        probe_kind,
        || STATE.store(UNKNOWN, Ordering::Release),
        give_up,
    )
}

/// A result word as the call's answer: the server's refusal is EIO.
fn errno_of(result: i64) -> i64 {
    if result == ring::RESULT_REFUSED_V1 {
        -EIO
    } else {
        result
    }
}

/// Reopen a readable shared file by its current binding. Never replay a
/// held reference on a new connection, even if a submission fails.
pub(super) fn reopen_file(fd: u64, flags: u32) -> Option<i64> {
    if !shared() || flags & !(abi::proc_self::O_LARGEFILE | O_CLOEXEC) != 0 {
        return None;
    }
    let issuer @ (id, base) = connection()?;
    // A fork child may not have used this descriptor yet. Adopt it first,
    // then compare to the binding on this exact connection before sending.
    let expected = direct::reference(fd)?;
    let reference = direct::child_reference(fd, issuer)?;
    if reference != expected {
        return None;
    }
    let frame = linux_libos::reopen::frame(reference, flags);
    let fill = |window: &mut [u8]| {
        window[..frame.len()].copy_from_slice(&frame);
        frame.len()
    };
    let mut issued = Err(-EIO);
    let answer = &mut |value, _: &[u8]| issued = IssuedFile::from_reply(issuer, value);
    if let Err(failure) = direct::ring_name(id, base, &fill, answer) {
        return Some(failure.errno());
    }
    Some(match issued {
        Ok(file) => bind_file(file, flags & O_CLOEXEC != 0, true),
        Err(errno) if ring::is_errno_v1(errno) => errno,
        Err(_) => -EIO,
    })
}

/// The server resolves a held reference only on its issuing connection.
/// A new connection (including a fork's) must never inherit its numbers.
pub(super) fn sync_mapped(file: linux_libos::file_sync::Binding) -> i64 {
    let Some((connection, base)) = connection().filter(|(id, _)| *id == file.connection) else {
        return -ESTALE;
    };
    let frame = FilesNameRequestV1 {
        operation: Op::SyncMapped as u32,
        directory: file.reference,
        ..Default::default()
    }
    .to_bytes();
    let fill = |window: &mut [u8]| {
        window[..frame.len()].copy_from_slice(&frame);
        frame.len()
    };
    let mut ret = -EIO;
    let answer = &mut |value, _: &[u8]| ret = errno_of(value);
    if let Err(failure) = direct::ring_name(connection, base, &fill, answer) {
        ret = failure.errno();
    }
    if (-4095..=0).contains(&ret) {
        ret
    } else {
        -EIO
    }
}

/// Whether this process's names are LinuxCompat's shared files.
pub(super) fn shared() -> bool {
    kind() == ring::FILES_KIND_SHARED_V1
}

/// One request of `linux_libos::watch` for the open file `reference` or for
/// `name`.
pub(super) fn watch(
    asked: u64,
    flags: u32,
    number: u64,
    reference: u64,
    name: &[u8],
) -> Result<i64, i64> {
    let to = linux_libos::watch::NAME;
    match plain(Op::Link, flags, number, (reference, asked), name, to) {
        Some(ret) if ret >= 0 => Ok(ret),
        Some(errno) => Err(errno),
        None => Err(-ENOSYS),
    }
}

/// The same for the file open as `fd`: one of the mount by its reference, one
/// of the boot archive by its name.
pub(super) fn watch_open(asked: u64, flags: u32, number: u64, fd: u64) -> Result<i64, i64> {
    if let Some(reference) = directory_of(fd) {
        return watch(asked, flags, number, reference, b"");
    }
    let mut name = [0u8; NAME];
    let length = directory_name(fd, &mut name).ok_or(-EOPNOTSUPP)?;
    watch(asked, flags, number, 0, &name[..length])
}

/// A request whose answer is its result.
fn plain(
    op: Op,
    flags: u32,
    mode: u64,
    dirs: (u64, u64),
    first: &[u8],
    second: &[u8],
) -> Option<i64> {
    ask(
        op as u32,
        flags,
        mode,
        dirs,
        first,
        second,
        0,
        |r, _, _| errno_of(r),
        |e| e,
    )
}

/// Copy `bytes` to the caller's `dst`: EFAULT for a bad destination.
fn copy_out(dst: u64, bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 0;
    }
    let mut ret = -EAGAIN;
    for _ in 0..16 {
        ret = svc6(
            NR_PROC_SELF,
            abi::proc_self::OP_COPY_V1,
            bytes.as_ptr() as u64,
            dst,
            bytes.len() as u64,
            0,
            0,
        );
        if ret != -EAGAIN {
            break;
        }
        super::yield_hint();
    }
    ret
}

/// The 128-byte stat of a name of the mount, or the errno.
fn stat_of(name: &mut Name, flags: u32) -> Option<Result<[u8; 128], i64>> {
    ask_name(
        name,
        Op::StatAt as u32,
        flags,
        0,
        b"",
        128,
        |result, window, _| {
            if result == 128 {
                let mut st = [0u8; 128];
                st.copy_from_slice(&window[..128]);
                Ok(st)
            } else if result < 0 {
                Err(errno_of(result))
            } else {
                Err(-EIO)
            }
        },
        Err,
    )
}

fn mode_of(st: &[u8; 128]) -> u32 {
    u32::from_le_bytes([st[16], st[17], st[18], st[19]])
}

/// Kind Files, the overlay: whether a lookup of the lexical absolute `path`
/// may involve the upper layer. Below the roots always; elsewhere when the
/// server's table of changed directories in this connection's control page
/// has the bit of the root, of a directory on the way or of the name.
fn touches_upper(base: u64, path: &[u8]) -> bool {
    if files_name::files_relative(path).is_some() {
        return true;
    }
    let word = |index: usize| -> &'static AtomicU64 {
        // SAFETY: an aligned word of this process's mapped control page.
        unsafe { &*((base + index as u64 * 8) as *const AtomicU64) }
    };
    let mut generation = word(ring::WORD_CHANGED_V1).load(Ordering::Acquire);
    if generation == 0 {
        // The server learns a connection (and gives it the table) at its
        // first request: make one.
        let _ = ask(
            Op::StatAt as u32,
            0,
            0,
            (0, 0),
            b"tmp",
            b"",
            128,
            |r, _, _| r,
            |e| e,
        );
        generation = word(ring::WORD_CHANGED_V1).load(Ordering::Acquire);
        if generation == 0 {
            return true;
        }
    }
    // The first generation: nothing changed yet.
    generation != 1
        && files_name::any_changed(path, |bit| {
            word(ring::WORD_CHANGED_V1 + 1 + bit / 64).load(Ordering::Relaxed) & (1 << (bit % 64))
                != 0
        })
}

/// `ask` for name `name`: an answer `RESULT_LOWER_V1` that names what to
/// look up below (after a link of the upper layer) rewrites the name.
#[allow(clippy::too_many_arguments)]
fn ask_name<R>(
    name: &mut Name,
    operation: u32,
    flags: u32,
    mode: u64,
    second: &[u8],
    output_limit: u32,
    mut answer: impl FnMut(i64, &[u8], (u64, u64)) -> R,
    failed: impl Fn(i64) -> R,
) -> Option<R> {
    let mut below = [0u8; NAME];
    let mut below_len = 0;
    let over = name.over_lower;
    let ret = ask(
        operation,
        flags,
        mode,
        (name.dir, name.dir),
        name.relative(),
        second,
        output_limit,
        |result, window, issuer| {
            if result == LOWER
                && over
                && let Some(n) = window.iter().take(NAME).position(|b| *b == 0)
                && n > 0
                && window[0] == b'/'
            {
                below[..n].copy_from_slice(&window[..n]);
                below_len = n;
            }
            answer(result, window, issuer)
        },
        failed,
    )?;
    if below_len > 0 {
        name.rewrite(&below[..below_len]);
    }
    Some(ret)
}

/// The answer `result` of a lookup of name `name` for call `nr` (its
/// registers after the name: `c`, `d`, `e`). A name the upper layer lacks
/// (`RESULT_LOWER_V1`) is the lower layer's: by the server's name after a
/// link, or the absolute name of one below an upper directory; `None` when
/// it is the call's own name (the boot index answers it next). A
/// workspace's is the ordinary call's.
fn lower(name: &mut Name, result: i64, nr: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    if result != LOWER {
        return Some(result);
    }
    if !name.over_lower {
        return None;
    }
    if !name.rewritten && name.dir == 0 {
        return through_lower_link(name, nr, c, d, e);
    }
    if !name.rewritten && !absolute_of_directory(name) {
        return Some(-ENAMETOOLONG);
    }
    let path = name.absolute_c()?;
    Some(lower_call(nr, path, c, d, e))
}

/// A name the upper layer lacks whose lower lookup goes through a link of
/// the lower layer: where that leads into a directory the upper layer
/// changed, the call of the canonical name (upper first). `None`: the
/// lower layer's own answer to the call as made.
fn through_lower_link(name: &mut Name, nr: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    let follow = match nr {
        NR_NEWFSTATAT => d & u64::from(AT_SYMLINK_NOFOLLOW) == 0,
        NR_STATX => c & u64::from(AT_SYMLINK_NOFOLLOW) == 0,
        NR_FACCESSAT2 => d & u64::from(AT_SYMLINK_NOFOLLOW) == 0,
        NR_OPENAT => c & u64::from(O_NOFOLLOW) == 0,
        NR_READLINKAT => false,
        _ => true,
    };
    let Below::Node(node) = bootfs::below(name.absolute()?, follow) else {
        return None;
    };
    let mut path = [0u8; NAME];
    let len = bootfs::path_of(node.index, &mut path)?;
    let (_, base) = connection()?;
    if name.absolute() == Some(&path[..len]) || !touches_upper(base, &path[..len]) {
        return None;
    }
    name.rewrite(&path[..len]);
    let at = name.absolute_c()?;
    Some(path_call(nr, AT_FDCWD, at, c, d, e).unwrap_or_else(|| lower_call(nr, at, c, d, e)))
}

/// A name below an upper directory reference: its absolute form, from the
/// directory's name (fchdir's request).
fn absolute_of_directory(name: &mut Name) -> bool {
    let mut path = [0u8; NAME + 1];
    let length = ask(
        Op::Getcwd as u32,
        0,
        0,
        (name.dir, 0),
        b"",
        b"",
        NAME as u32,
        |result, window, _| {
            if result > 1 && result as usize <= NAME && window[result as usize - 1] == 0 {
                path[..result as usize].copy_from_slice(&window[..result as usize]);
                result as usize - 1
            } else {
                0
            }
        },
        |_| 0,
    )
    .unwrap_or(0);
    if length == 0 {
        return false;
    }
    let mut full = [0u8; ABSOLUTE];
    let Some(n) = files_name::normalize(&path[..length], name.relative(), &mut full) else {
        return false;
    };
    name.rewrite(&full[..n])
}

/// Call `nr` of the lower layer's absolute name at `path` (NUL-terminated).
fn lower_call(nr: u64, path: u64, c: u64, d: u64, e: u64) -> i64 {
    // A name relative to an upper directory now has its absolute spelling.
    // A restricted process still needs its original call judged. A vfork
    // child must not update its parent's /proc descriptor cache.
    if !super::arm::rejudges()
        && super::clone::child().is_none()
        && let Some(ret) = super::procself::call(nr, AT_FDCWD, path, c, d, e, false)
    {
        return ret;
    }
    if let Some(ret) = super::bootfs::call(nr, AT_FDCWD, path, c, d, e) {
        if nr == NR_OPENAT && ret >= 0 {
            direct::forget(ret as u64);
        }
        return ret;
    }
    if super::random::is_path_call(nr) {
        let ret = super::random::path_call(nr, AT_FDCWD, path, c, d, e, true);
        if nr == NR_OPENAT {
            direct::opened(ret, path);
        }
        return ret;
    }
    svc6(nr, AT_FDCWD, path, c, d, e, 0)
}

use super::bootfs::{self, Below};

/// What the lower layer has at name `name` (`follow`: its last link);
/// `None` for a name below an upper directory reference.
fn below_of(name: &Name, follow: bool) -> Option<Below> {
    (name.dir == 0).then(|| match name.absolute() {
        Some(path) => lower_at(path, follow),
        None => Below::Unknown,
    })
}

/// What the lower layer has at the lexical absolute `path`. Below the roots
/// of the shared mount (the upper layer's, as before the overlay), a name
/// the index cannot tell (a route's mark on `/tmp`) is none.
fn lower_at(path: &[u8], follow: bool) -> Below {
    match bootfs::below(path, follow) {
        Below::Unknown if files_name::files_relative(path).is_some() => Below::Errno(-ENOENT),
        below => below,
    }
}

/// The fact a made name's request carries: the lower layer has no node
/// there.
fn new_fact(name: &Name) -> u64 {
    match below_of(name, false) {
        Some(Below::Missing(_)) => ring::FILES_MODE_NEW_V1,
        Some(Below::Errno(errno)) if errno == -ENOENT => ring::FILES_MODE_NEW_V1,
        _ => 0,
    }
}

/// The overlay: the lower layer's directory at the canonical absolute
/// `path` and those above it become merged directories of the upper layer.
fn copy_up_dirs(path: &[u8]) -> Result<(), i64> {
    let mut end = 0;
    while end < path.len() {
        end = path[end + 1..]
            .iter()
            .position(|b| *b == b'/')
            .map_or(path.len(), |at| end + 1 + at);
        let prefix = &path[..end];
        if prefix == b"/" {
            continue;
        }
        let Below::Node(dir) = bootfs::below(prefix, true) else {
            return Err(-ENOENT);
        };
        let mode = u64::from(dir.mode & 0o777) | ring::FILES_MODE_COPY_UP_V1;
        let rc = plain(Op::Mkdir, 0, mode, (0, 0), &prefix[1..], b"").ok_or(-EIO)?;
        if rc < 0 {
            return Err(rc);
        }
    }
    Ok(())
}

/// The overlay: name `name` of the lower layer (`follow`: its last link)
/// becomes the upper layer's at its canonical place (its directories
/// merged, a file with its bytes and mode, a link with its target), and
/// `name` that place.
fn copy_up(name: &mut Name, follow: bool) -> Result<(), i64> {
    let node = match below_of(name, follow) {
        Some(Below::Node(node)) => node,
        Some(Below::Missing(_)) => return Err(-ENOENT),
        Some(Below::Errno(errno)) => return Err(errno),
        Some(Below::Unknown) | None => return Err(-EROFS),
    };
    let mut path = [0u8; NAME];
    let len = bootfs::path_of(node.index, &mut path).ok_or(-ENAMETOOLONG)?;
    let path = &path[..len];
    let cut = path.iter().rposition(|b| *b == b'/').unwrap_or(0);
    copy_up_dirs(&path[..cut.max(1)])?;
    let relative = &path[1..];
    let mode = u64::from(node.mode & 0o777) | ring::FILES_MODE_COPY_UP_V1;
    let rc = match node.kind {
        abi::boot_view::KIND_DIR => plain(Op::Mkdir, 0, mode, (0, 0), relative, b""),
        abi::boot_view::KIND_SYMLINK => {
            let mut target = [0u8; NAME];
            let n = bootfs::link_of(node.index, &mut target).ok_or(-ENAMETOOLONG)?;
            plain(Op::SymlinkAt, 0, mode, (0, 0), relative, &target[..n])
        }
        _ => Some(copy_up_bytes(node.index, relative, mode)),
    }
    .ok_or(-EIO)?;
    if rc < 0 && rc != -EEXIST {
        return Err(rc);
    }
    name.rewrite(path);
    Ok(())
}

/// The Kernel consumes an issued reference on its original connection.
/// Temporary copy-up descriptors and a child's numbers stay out of the
/// parent's cache.
fn bind_file(file: IssuedFile, cloexec: bool, cache: bool) -> i64 {
    let flags = if cloexec { ring::BIND_CLOEXEC_V1 } else { 0 };
    file.bind(
        cache,
        |id, reference| {
            svc6(
                NR_SELF,
                ring::SELF_OP_BIND_FILE_V1,
                id,
                reference,
                flags,
                0,
                0,
            )
        },
        direct::bound,
    )
}

/// The bytes of the lower file `index` into a new file of the upper layer
/// at `relative`, with `mode`.
fn copy_up_bytes(index: u32, relative: &[u8], mode: u64) -> i64 {
    const CHUNK: u64 = 64 << 10;
    let source = bootfs::open_index(index);
    if source < 0 {
        return source;
    }
    let issued = ask(
        Op::Open as u32,
        O_WRONLY | O_CREAT | O_EXCL,
        mode,
        (0, 0),
        relative,
        b"",
        0,
        |result, _, issuer| IssuedFile::from_reply(issuer, result),
        Err,
    );
    let mut ret = -EIO;
    if let Some(Ok(file)) = issued {
        let fd = bind_file(file, true, false);
        ret = fd;
        if fd >= 0 {
            let buffer = super::memory::own_map(
                CHUNK,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1i64 as u64,
                0,
            );
            ret = if buffer < 0 { buffer } else { 0 };
            let mut offset = 0;
            while ret == 0 {
                let read = svc6(
                    NR_PREAD64,
                    source as u64,
                    buffer as u64,
                    CHUNK,
                    offset,
                    0,
                    0,
                );
                if read <= 0 {
                    ret = read.min(0);
                    break;
                }
                let mut done = 0;
                while done < read as u64 {
                    let wrote = direct::copy_up_write(
                        file,
                        fd as u64,
                        buffer as u64 + done,
                        read as u64 - done,
                        offset + done,
                    );
                    if wrote <= 0 {
                        ret = if wrote < 0 { wrote } else { -EIO };
                        break;
                    }
                    done += wrote as u64;
                }
                offset += read as u64;
            }
            if buffer >= 0 {
                super::memory::own_unmap(buffer as u64, CHUNK);
            }
            direct::forget(fd as u64);
            svc6(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        }
    } else if let Some(Err(errno)) = issued
        && ring::is_errno_v1(errno)
    {
        ret = errno;
    }
    svc6(NR_CLOSE, source as u64, 0, 0, 0, 0, 0);
    ret
}

/// The change `op` of a name only the lower layer has: the name is the upper
/// layer's first (`follow`: its last link's target is).
fn raised(name: &mut Name, follow: bool, op: &dyn Fn(&Name) -> Option<i64>) -> Option<i64> {
    if name.dir != 0 && !absolute_of_directory(name) {
        return Some(-ENAMETOOLONG);
    }
    if let Err(errno) = copy_up(name, follow) {
        return Some(errno);
    }
    Some(match op(name)? {
        LOWER => -ENOENT,
        ret => ret,
    })
}

/// truncate of a name of the mount: only a regular file has a length.
fn truncate(name: &mut Name, length: u64) -> Option<i64> {
    // No word of the request holds all of the length.
    let (high, low) = ((length >> 32) as u32, length & 0xffff_ffff);
    let ret = ask_name(
        name,
        Op::Truncate as u32,
        high,
        low,
        b"",
        0,
        |r, _, _| errno_of(r),
        |e| e,
    )?;
    if ret != LOWER || !name.over_lower {
        return not_mine(ret);
    }
    match below_of(name, true)? {
        Below::Node(node) if node.kind == abi::boot_view::KIND_DIR => return Some(-EISDIR),
        Below::Node(node) if node.kind != abi::boot_view::KIND_FILE => return Some(-EINVAL),
        Below::Node(node) if node.mode & 0o200 == 0 => return Some(-EACCES),
        Below::Node(_) => {}
        Below::Missing(_) => return Some(-ENOENT),
        Below::Errno(errno) => return Some(errno),
        // A link led out of the overlay (`/dev/null`).
        Below::Unknown => return Some(uncut(name.absolute_c()?)),
    }
    raised(name, true, &|name| {
        let at = (name.dir, 0);
        plain(Op::Truncate, high, low, at, name.relative(), b"")
    })
}

/// Why the file at `path`, which no mount of this process has, keeps its
/// length.
fn uncut(path: u64) -> i64 {
    let mut st = [0u8; 128];
    let found = lower_call(NR_NEWFSTATAT, path, st.as_mut_ptr() as u64, 0, 0);
    match mode_of(&st) & S_IFMT {
        _ if found < 0 => found,
        S_IFDIR => -EISDIR,
        S_IFREG => -EROFS,
        _ => -EINVAL,
    }
}

/// A name made by `op` (the name, the lower fact). In the overlay, where
/// the upper layer lacks the name, the lower layer decides: EEXIST for a
/// node there, else its directory is copied up and the name made at the
/// canonical place.
fn create(name: &mut Name, mut op: impl FnMut(&Name, u64) -> Option<i64>) -> Option<i64> {
    if !name.over_lower {
        return not_mine(op(name, 0)?);
    }
    let result = op(name, new_fact(name))?;
    if result != LOWER {
        return Some(result);
    }
    if name.dir != 0 && !absolute_of_directory(name) {
        return Some(-ENAMETOOLONG);
    }
    let dir = match below_of(name, false)? {
        Below::Node(_) => return Some(-EEXIST),
        Below::Missing(dir) => dir,
        Below::Errno(errno) => return Some(errno),
        Below::Unknown => return Some(-EROFS),
    };
    if let Err(errno) = below_dir(name, dir) {
        return Some(errno);
    }
    match op(name, ring::FILES_MODE_NEW_V1)? {
        LOWER => Some(-ENOENT),
        result => Some(result),
    }
}

/// Bind at a name of the overlay. A directory only the boot archive
/// knows must be checked and copied up just as for a FIFO. Keep the path
/// buffer out of the stack frame of a connect or a workspace bind.
#[inline(never)]
fn bind_overlay_socket(path: &[u8], mut request: impl FnMut(&[u8], u64) -> Option<i64>) -> i64 {
    let mut buf = [0; ABSOLUTE];
    let Some(dst) = buf.get_mut(..path.len()) else {
        return -ENAMETOOLONG;
    };
    dst.copy_from_slice(path);
    let mut name = Name {
        buf: &mut buf,
        start: 1,
        len: path.len() - 1,
        dir: 0,
        absolute: true,
        over_lower: true,
        rewritten: false,
    };
    match create(&mut name, |name, fact| request(name.relative(), fact)) {
        Some(e) if e == -EEXIST => -(abi::errno::EADDRINUSE as i64),
        Some(result) => result,
        None => -EIO,
    }
}

/// An AF_UNIX socket's node at the lexical absolute `path`. A bind
/// applies the creation mask, a connect follows links. Only names outside
/// the connection (including runtime endpoints) use ordinary path keys.
pub(super) fn socket_node(bind: bool, path: &[u8]) -> Option<Result<Secret, i64>> {
    let (kind, relative) = socket_name(path)?;
    let (op, flags, mode) = if bind {
        (
            Op::BindSocket,
            abi::linux_workspace::SOCKET_CREATION_MODE,
            creation_mode(0o777),
        )
    } else {
        (Op::ConnectSocket, 0, 0)
    };
    let mut secret = [0; KEY_SECRET_BYTES_V1];
    let mut request = |name: &[u8], fact| {
        ask(
            op as u32,
            flags,
            mode | fact,
            (0, 0),
            name,
            b"",
            0,
            |result, window, _| {
                if result == 0 {
                    secret.copy_from_slice(&window[..KEY_SECRET_BYTES_V1]);
                }
                errno_of(result)
            },
            |errno| errno,
        )
    };
    let result = if kind == ring::FILES_KIND_WORKSPACE_V1 {
        not_mine(request(relative, 0)?)?
    } else if bind {
        bind_overlay_socket(path, request)
    } else {
        // An absent upper name is never a second, unrelated path key.
        // A file of the boot archive cannot be a live socket.
        match request(relative, 0).unwrap_or(-EIO) {
            LOWER => match lower_at(path, true) {
                Below::Node(_) => -(abi::errno::ECONNREFUSED as i64),
                Below::Errno(errno) => errno,
                Below::Missing(_) | Below::Unknown => -ENOENT,
            },
            result => result,
        }
    };
    Some(match result {
        0 => Ok(secret),
        errno => Err(errno),
    })
}

/// Remove the node of a socket whose bind was refused after it was made.
pub(super) fn socket_unlink(path: &[u8]) {
    if let Some((_, relative)) = socket_name(path) {
        let _ = plain(Op::Unlink, 0, 0, (0, 0), relative, b"");
    }
}

/// The path calls (`random::is_path_call`, readlinkat and the name
/// mutations) of a name of the mount; `None` for the ordinary call.
pub(super) fn path_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    own_path_call(nr, a, b, c, d, e).or_else(|| climbed_call(nr, a, b, c, d, e))
}

/// A lookup of a name that climbs (`..`) out of a directory only the upper
/// layer has, to the root or a name of the lower layer's: the ordinary call
/// would start from a directory it does not know, so it gets the absolute
/// name.
#[inline(never)]
fn climbed_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    if !matches!(
        nr,
        NR_OPENAT | NR_NEWFSTATAT | NR_STATX | NR_FACCESSAT | NR_FACCESSAT2 | NR_READLINKAT
    ) {
        return None;
    }
    let mut path = [0; ABSOLUTE];
    climbed_to(a, b, &mut path)?;
    Some(lower_call(nr, path.as_ptr() as u64, c, d, e))
}

/// Where such a name leads, with a NUL.
#[inline(never)]
fn climbed_to(dirfd: u64, at: u64, out: &mut [u8; ABSOLUTE]) -> Option<()> {
    let mut raw = [0u8; NAME];
    let raw = {
        let len = read_name(at, &mut raw)?;
        &raw[..len]
    };
    if !files_name::climbs(raw) || kind() != ring::FILES_KIND_SHARED_V1 {
        return None;
    }
    let mut base = [0u8; NAME];
    let n = directory_name(dirfd, &mut base)?;
    let (_, connected) = connection()?;
    if !touches_upper(connected, &base[..n]) {
        return None;
    }
    let len = files_name::normalize(&base[..n], raw, out)?;
    *out.get_mut(len)? = 0;
    Some(())
}

fn own_path_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    match nr {
        NR_OPENAT => open(a, b, c as u32, d),
        NR_NEWFSTATAT if d & AT_EMPTY_PATH == 0 || !empty(b) => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, false, &mut buf)?;
            match stat_of(&mut name, d as u32 & AT_SYMLINK_NOFOLLOW)? {
                Ok(st) => Some(copy_out(c, &st)),
                Err(errno) => lower(&mut name, errno, nr, c, d, e),
            }
        }
        NR_STATX if c & AT_EMPTY_PATH == 0 || !empty(b) => {
            if !abi::linux_statx::valid_request(c as u32, d as u32) {
                return None;
            }
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, false, &mut buf)?;
            match stat_of(&mut name, c as u32 & AT_SYMLINK_NOFOLLOW)? {
                Ok(st) => Some(copy_out(e, &abi::linux_statx::from_stat(&st))),
                Err(errno) => lower(&mut name, errno, nr, c, d, e),
            }
        }
        NR_FACCESSAT | NR_FACCESSAT2 => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, false, &mut buf)?;
            let ret = ask_name(
                &mut name,
                Op::Access as u32,
                c as u32 & 7,
                0,
                b"",
                0,
                |r, _, _| errno_of(r),
                |e| e,
            )?;
            lower(&mut name, ret, nr, c, d, e)
        }
        NR_READLINKAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, false, &mut buf)?;
            if d as i32 <= 0 {
                return Some(-EINVAL);
            }
            let limit = (d as usize).min(NAME) as u32;
            let ret = ask_name(
                &mut name,
                Op::ReadlinkAt as u32,
                0,
                0,
                b"",
                limit,
                |result, window, _| {
                    if result >= 0 && result as usize <= limit as usize {
                        let n = result as usize;
                        match copy_out(c, &window[..n]) {
                            0 => result,
                            rc => rc,
                        }
                    } else {
                        errno_of(result)
                    }
                },
                |e| e,
            )?;
            lower(&mut name, ret, nr, c, d, e)
        }
        NR_MKDIRAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, true, &mut buf)?;
            let mode = creation_mode(c);
            create(&mut name, |name, fact| {
                plain(
                    Op::Mkdir,
                    0,
                    mode | fact,
                    (name.dir, 0),
                    name.relative(),
                    b"",
                )
            })
        }
        // mknodat makes a FIFO; any other kind of node is not supported.
        NR_MKNODAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, true, &mut buf)?;
            if c & u64::from(S_IFMT) != S_IFIFO {
                return (!name.over_lower).then_some(-EOPNOTSUPP);
            }
            let mode = creation_mode(c);
            create(&mut name, |name, fact| {
                let (mode, at) = (mode | fact, (name.dir, 0));
                plain(Op::Mkfifo, 0, mode, at, name.relative(), b"")
            })
        }
        NR_TRUNCATE => {
            if (b as i64) < 0 {
                return Some(-EINVAL);
            }
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(AT_FDCWD, a, true, &mut buf)?;
            truncate(&mut name, b)
        }
        NR_UNLINKAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, true, &mut buf)?;
            if name.over_lower {
                return Some(unlink(&mut name, c));
            }
            let ret = plain(Op::Unlink, c as u32, 0, (name.dir, 0), name.relative(), b"")?;
            lower(&mut name, ret, nr, c, d, e)
        }
        NR_FCHMODAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, true, &mut buf)?;
            let chmod = |name: &Name| {
                plain(
                    Op::ChmodAt,
                    c as u32 & 0o7777,
                    0,
                    (name.dir, 0),
                    name.relative(),
                    b"",
                )
            };
            let ret = chmod(&name)?;
            if ret != LOWER || !name.over_lower {
                return lower(&mut name, ret, nr, c, d, e);
            }
            raised(&mut name, true, &chmod)
        }
        NR_UTIMENSAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(a, b, true, &mut buf)?;
            let times = match asked_times(c, d) {
                Ok(times) => times,
                Err(answer) => return Some(answer),
            };
            let flags = d as u32 & AT_SYMLINK_NOFOLLOW;
            let set = |name: &Name| {
                let at = (name.dir, 0);
                plain(Op::SetTimesAt, flags, 0, at, name.relative(), &times)
            };
            let ret = set(&name)?;
            if ret != LOWER || !name.over_lower {
                return lower(&mut name, ret, nr, c, d, e);
            }
            raised(&mut name, flags == 0, &set)
        }
        NR_SYMLINKAT => {
            let mut buf = [0; ABSOLUTE];
            let mut name = resolve(b, c, true, &mut buf)?;
            let mut target = [0u8; NAME];
            let Some(len) = read_name(a, &mut target) else {
                return Some(-ENAMETOOLONG);
            };
            if len == 0 {
                return Some(-ENOENT);
            }
            let target = &target[..len];
            create(&mut name, |name, fact| {
                plain(
                    Op::SymlinkAt,
                    0,
                    fact,
                    (name.dir, 0),
                    name.relative(),
                    target,
                )
            })
        }
        NR_LINKAT | NR_RENAMEAT | NR_RENAMEAT2 => {
            let flags = if nr == NR_RENAMEAT { 0 } else { e };
            two_names(nr, a, b, c, d, flags)
        }
        _ => None,
    }
}

/// unlinkat of a name of the overlay: a lower name it removes leaves a
/// whiteout (a directory: once each lower name in it is hidden).
fn unlink(name: &mut Name, flags: u64) -> i64 {
    let below = below_of(name, false);
    // The lower node's kind and names ride in the mode's low half.
    let lower = |below: &Option<Below>| match below {
        Some(Below::Node(node)) => {
            ring::FILES_MODE_WHITEOUT_V1
                | u64::from(node.kind == abi::boot_view::KIND_DIR) << 31
                | u64::from(node.children & 0x7fff_ffff)
        }
        _ => 0,
    };
    let ask = |name: &Name, facts: u64| {
        plain(
            Op::Unlink,
            flags as u32,
            facts,
            (name.dir, 0),
            name.relative(),
            b"",
        )
        .unwrap_or(-EIO)
    };
    let ret = ask(name, lower(&below));
    if ret != LOWER {
        return ret;
    }
    // The upper layer lacks the name's directory: copied up from the lower
    // node's canonical place.
    let Some(Below::Node(node)) = below else {
        return match below {
            Some(Below::Unknown) => -EROFS,
            _ => -ENOENT,
        };
    };
    let mut path = [0u8; NAME];
    let Some(len) = bootfs::path_of(node.index, &mut path) else {
        return -ENAMETOOLONG;
    };
    let cut = path[..len].iter().rposition(|b| *b == b'/').unwrap_or(0);
    if let Err(errno) = copy_up_dirs(&path[..cut.max(1)]) {
        return errno;
    }
    if !name.rewrite(&path[..len]) {
        return -ENAMETOOLONG;
    }
    match ask(name, lower(&below)) {
        LOWER => -ENOENT,
        ret => ret,
    }
}

fn empty(at: u64) -> bool {
    // SAFETY: the caller's name (a fault is the caller's).
    at < 0x1000 || unsafe { (at as *const u8).read_volatile() } == 0
}

/// linkat, renameat and renameat2: both names in the mount, or EXDEV when
/// only one is.
#[inline(never)]
fn two_names(nr: u64, a: u64, b: u64, c: u64, d: u64, flags: u64) -> Option<i64> {
    let mut source = [0; ABSOLUTE];
    let mut destination = [0; ABSOLUTE];
    let old = resolve(a, b, true, &mut source);
    let new = resolve(c, d, true, &mut destination);
    let (old, new) = match (old, new) {
        (Some(old), Some(new)) => (old, new),
        (None, None) => return None,
        _ => return Some(-EXDEV),
    };
    let (op, flags) = if nr == NR_LINKAT {
        if flags & !AT_SYMLINK_FOLLOW != 0 {
            return Some(-EINVAL);
        }
        (Op::Link, 0)
    } else {
        if flags & !RENAME_NOREPLACE != 0 {
            return Some(-EINVAL);
        }
        (Op::Rename, flags as u32)
    };
    if old.over_lower {
        return Some(overlay_two(op, flags, old, new));
    }
    not_mine(plain(
        op,
        flags,
        0,
        (old.dir, new.dir),
        old.relative(),
        new.relative(),
    )?)
}

/// A link or a rename in the overlay: the old name is the upper layer's
/// first (a lower directory stays where it is: EXDEV), a renamed lower name
/// leaves a whiteout, and the new name's directory is copied up.
fn overlay_two(op: Op, flags: u32, mut old: Name, mut new: Name) -> i64 {
    let rename = op == Op::Rename;
    let old_below = below_of(&old, false);
    if rename
        && let Some(Below::Node(node)) = &old_below
        && node.kind == abi::boot_view::KIND_DIR
    {
        return -EXDEV;
    }
    let whiteout = if rename && matches!(old_below, Some(Below::Node(_))) {
        ring::FILES_MODE_WHITEOUT_V1
    } else {
        0
    };
    let ask = |old: &Name, new: &Name, fact: u64| {
        plain(
            op,
            flags,
            whiteout | fact,
            (old.dir, new.dir),
            old.relative(),
            new.relative(),
        )
        .unwrap_or(-EIO)
    };
    let ret = ask(&old, &new, new_fact(&new));
    if ret != LOWER {
        return ret;
    }
    if matches!(old_below, Some(Below::Node(_)))
        && let Err(errno) = copy_up(&mut old, false)
    {
        return errno;
    }
    if new.dir != 0 && !absolute_of_directory(&mut new) {
        return -ENAMETOOLONG;
    }
    match below_of(&new, false) {
        Some(Below::Node(_)) if !rename => return -EEXIST,
        Some(Below::Node(node)) => {
            let mut path = [0u8; NAME];
            let Some(len) = bootfs::path_of(node.index, &mut path) else {
                return -ENAMETOOLONG;
            };
            let cut = path[..len].iter().rposition(|b| *b == b'/').unwrap_or(0);
            if let Err(errno) = copy_up_dirs(&path[..cut.max(1)]) {
                return errno;
            }
        }
        Some(Below::Missing(dir)) => {
            if let Err(errno) = below_dir(&mut new, dir) {
                return errno;
            }
        }
        Some(Below::Errno(errno)) => return errno,
        _ => {}
    }
    match ask(&old, &new, ring::FILES_MODE_NEW_V1) {
        LOWER => -ENOENT,
        ret => ret,
    }
}

/// A name the lower layer lacks in its directory `dir`: that directory is
/// copied up, and the name is its leaf there.
fn below_dir(name: &mut Name, dir: bootfs::Node) -> Result<(), i64> {
    let leaf_at = name.start + name.len;
    let leaf_start = name.buf[..leaf_at]
        .iter()
        .rposition(|b| *b == b'/')
        .ok_or(-EINVAL)?
        + 1;
    let leaf_len = leaf_at - leaf_start;
    let mut leaf = [0u8; 256];
    leaf.get_mut(..leaf_len)
        .ok_or(-ENAMETOOLONG)?
        .copy_from_slice(&name.buf[leaf_start..leaf_at]);
    let mut path = [0u8; NAME + 256];
    let mut len = bootfs::path_of(dir.index, &mut path[..NAME]).ok_or(-ENAMETOOLONG)?;
    copy_up_dirs(&path[..len])?;
    if len > 1 {
        path[len] = b'/';
        len += 1;
    }
    path[len..len + leaf_len].copy_from_slice(&leaf[..leaf_len]);
    if !name.rewrite(&path[..len + leaf_len]) {
        return Err(-ENAMETOOLONG);
    }
    Ok(())
}

/// A name the server finds below no route this process may use: the
/// ordinary call's.
fn not_mine(result: i64) -> Option<i64> {
    (result != ring::RESULT_LOWER_V1).then_some(result)
}

/// The overlay root has an empty relative name, which `resolve` skips.
/// Keep its description on the shared mount for relative names and the
/// combined listing, including when the descriptor changes hands.
fn root_name(dirfd: u64, at: u64, buf: &mut [u8; ABSOLUTE]) -> Option<Name<'_>> {
    if kind() != ring::FILES_KIND_SHARED_V1 {
        return None;
    }
    let mut raw = [0u8; NAME];
    let len = read_name(at, &mut raw)?;
    let raw = &raw[..len];
    if raw.is_empty() {
        return None;
    }
    let normalized = if raw.starts_with(b"/") {
        files_name::normalize(b"/", raw, buf)?
    } else if dirfd == AT_FDCWD {
        let mut cwd = [0u8; NAME];
        let n = directory_name(dirfd, &mut cwd)?;
        files_name::normalize(&cwd[..n], raw, buf)?
    } else {
        return None;
    };
    if buf.get(..normalized)? != b"/" {
        return None;
    }
    buf[0] = b'/';
    Some(Name {
        buf,
        start: 1,
        len: 0,
        dir: 0,
        absolute: true,
        over_lower: true,
        rewritten: false,
    })
}

/// openat of a name of the mount: its description, bound to a new
/// descriptor of the Kernel's table. In the overlay, a write of a lower
/// file copies it up first, and a read of one is the lower layer's.
fn open(dirfd: u64, at: u64, flags: u32, mode: u64) -> Option<i64> {
    // The dispatch normalized name-only flags before choosing this mount.
    let writes = flags & (O_CREAT | O_TRUNC) != 0 || flags & 3 != 0;
    let mut asked = flags;
    let mut buf = [0; ABSOLUTE];
    let mut name = match resolve(dirfd, at, writes, &mut buf) {
        Some(name) => name,
        // The overlay root path has an empty relative name, so `resolve`
        // leaves it to the ordinary call, which lists only the boot archive.
        // A read-only open of the root is served as a merged root instead, so
        // its listing includes the upper layer (`os.listdir("/")`).
        None => {
            let root = root_name(dirfd, at, &mut buf)?;
            if writes {
                return Some(if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
                    -EEXIST
                } else if flags & O_TMPFILE == O_TMPFILE {
                    -EOPNOTSUPP
                } else {
                    -EISDIR
                });
            }
            if flags & O_PATH == 0 {
                asked |= O_DIRECTORY;
            }
            root
        }
    };
    // A workspace's mount takes the open as the Kernel's projection sent
    // it (stage 5c-1).
    if name.over_lower {
        if flags & O_TMPFILE == O_TMPFILE {
            return Some(-EOPNOTSUPP);
        }
        asked &= !O_IGNORED;
    }
    let mode = if asked & O_CREAT != 0 {
        creation_mode(mode)
    } else {
        0
    };
    let mut fact = if name.over_lower && asked & O_CREAT != 0 {
        new_fact(&name)
    } else {
        0
    };
    let mut copied = false;
    let mut secret = [0; KEY_SECRET_BYTES_V1];
    let result = loop {
        let result = files_name::checked_open(!writes && !copied, |limit| {
            let issued = ask_name(
                &mut name,
                Op::Open as u32,
                asked,
                mode | fact,
                b"",
                limit,
                |result, window, issuer| {
                    if result == ring::RESULT_FIFO_V1 {
                        secret.copy_from_slice(&window[..KEY_SECRET_BYTES_V1]);
                    }
                    IssuedFile::from_reply(issuer, result)
                },
                Err,
            )?;
            Some(match issued {
                // A vfork child records the descriptor in its own view.
                Ok(file) => bind_file(
                    file,
                    asked & O_CLOEXEC != 0,
                    super::clone::child().is_none(),
                ),
                Err(result) => result,
            })
        })?;
        if result != LOWER || !name.over_lower || copied {
            break result;
        }
        // A read of the lower layer's name, or any open of a name a link
        // of the upper layer leads out of the overlay (`/dev/null`).
        let apart = name.rewritten
            && name
                .absolute()
                .is_some_and(|path| ring::overlay_relative_v1(path).is_none());
        if !writes || apart {
            return lower(&mut name, LOWER, NR_OPENAT, u64::from(flags), mode, 0);
        }
        if name.dir != 0 && !absolute_of_directory(&mut name) {
            return Some(-ENAMETOOLONG);
        }
        copied = true;
        let follow = asked & O_NOFOLLOW == 0;
        match below_of(&name, follow)? {
            Below::Node(_) if asked & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL => {
                return Some(-EEXIST);
            }
            Below::Node(node) if node.kind == abi::boot_view::KIND_DIR => return Some(-EISDIR),
            Below::Node(_) => {
                // A write of a lower file: its bytes become the upper
                // layer's.
                if let Err(errno) = copy_up(&mut name, follow) {
                    return Some(errno);
                }
                fact = 0;
            }
            Below::Missing(dir) if asked & O_CREAT != 0 => {
                if let Err(errno) = below_dir(&mut name, dir) {
                    return Some(errno);
                }
                fact = ring::FILES_MODE_NEW_V1;
            }
            Below::Missing(_) => return Some(-ENOENT),
            Below::Errno(errno) => return Some(errno),
            Below::Unknown => return Some(-EROFS),
        }
    };
    if result == ring::RESULT_FIFO_V1 {
        return Some(super::fifo::open(
            &secret,
            u64::from(asked),
            super::clone::child().is_none(),
        ));
    }
    if result < 0 {
        return if name.over_lower && result == LOWER {
            Some(-ENOENT)
        } else if asked & O_CREAT == 0 {
            lower(&mut name, result, NR_OPENAT, u64::from(flags), mode, 0)
        } else {
            not_mine(result)
        };
    }
    Some(result)
}

/// chdir: a directory of the mount, or a stat of the Kernel's; the Kernel
/// keeps the name. A filtered process's call is its filter's to judge: it
/// is issued unchanged (no other call is added before it).
pub(super) fn chdir(at: u64) -> i64 {
    if eventfd::filtered() {
        return svc6(NR_CHDIR, at, 0, 0, 0, 0, 0);
    }
    let mut buf = [0; ABSOLUTE];
    match resolve(AT_FDCWD, at, false, &mut buf) {
        Some(mut name) => match stat_of(&mut name, 0) {
            Some(Ok(st)) if mode_of(&st) & S_IFMT == S_IFDIR => match name.absolute_c() {
                Some(path) => svc6(NR_CHDIR, path, 0, 0, 0, 0, 0),
                None => -ENAMETOOLONG,
            },
            Some(Ok(_)) => -ENOTDIR,
            Some(Err(errno)) if errno != ring::RESULT_LOWER_V1 => errno,
            // The lower layer's (after a link, by the server's name).
            _ if name.rewritten => match name.absolute_c() {
                Some(path) => kernel_chdir(path),
                None => -ENAMETOOLONG,
            },
            _ => kernel_chdir(at),
        },
        None => kernel_chdir(at),
    }
}

/// The stat of a name outside the mount: the boot index's answer, else the
/// Kernel's.
fn boot_stat(dirfd: u64, name: u64, st: &mut [u8; 128], flags: u64) -> i64 {
    let out = st.as_mut_ptr() as u64;
    super::bootfs::call(NR_NEWFSTATAT, dirfd, name, out, flags, 0)
        .unwrap_or_else(|| svc6(NR_NEWFSTATAT, dirfd, name, out, flags, 0, 0))
}

fn kernel_chdir(at: u64) -> i64 {
    let mut st = [0u8; 128];
    let ret = boot_stat(AT_FDCWD, at, &mut st, 0);
    if ret < 0 {
        return ret;
    }
    if mode_of(&st) & S_IFMT != S_IFDIR {
        return -ENOTDIR;
    }
    svc6(NR_CHDIR, at, 0, 0, 0, 0, 0)
}

/// fchdir of a directory of the mount: the name its server gives it.
/// `None`: not one (`procself::fchdir`).
pub(super) fn fchdir(fd: u64) -> Option<i64> {
    let reference = directory_of(fd)?;
    let mut path = [0u8; NAME + 1];
    let ret = ask(
        Op::Getcwd as u32,
        0,
        0,
        (reference, 0),
        b"",
        b"",
        NAME as u32,
        |result, window, _| {
            if result > 1 && result as usize <= NAME && window[result as usize - 1] == 0 {
                path[..result as usize].copy_from_slice(&window[..result as usize]);
                0
            } else if result < 0 {
                errno_of(result)
            } else {
                -ENOTDIR
            }
        },
        |e| e,
    )?;
    if ret < 0 {
        return Some(ret);
    }
    Some(svc6(NR_CHDIR, path.as_ptr() as u64, 0, 0, 0, 0, 0))
}

/// Whether a call that takes a name is about a descriptor: futimens, which is
/// utimensat without a name, or with an empty one where that is allowed.
pub(super) fn names_nothing(nr: u64, name: u64, flags: u64) -> bool {
    nr == NR_UTIMENSAT
        && (name == 0
            // SAFETY: the caller's string; a fault is the caller's.
            || flags & AT_EMPTY_PATH != 0 && unsafe { (name as *const u8).read() } == 0)
}

/// What utimensat's `times` (null: both are now) and `flags` ask for, or
/// the answer: 0 when both times stay.
fn asked_times(times: u64, flags: u64) -> Result<[u8; abi::linux_workspace::TIMES_BYTES], i64> {
    use abi::linux_workspace::{TimeChange, time_change, times_encode};
    if flags & !(u64::from(AT_SYMLINK_NOFOLLOW) | AT_EMPTY_PATH) != 0 {
        return Err(-EINVAL);
    }
    let mut asked = [TimeChange::Now; 2];
    if times != 0 {
        // SAFETY: the caller's two timespecs; a fault is the caller's.
        let words = unsafe { (times as *const [i64; 4]).read_unaligned() };
        for (asked, at) in asked.iter_mut().zip([0, 2]) {
            *asked = time_change(words[at], words[at + 1]).ok_or(-EINVAL)?;
        }
    }
    if asked == [TimeChange::Keep; 2] {
        return Err(0);
    }
    Ok(times_encode(asked))
}

/// A name mutation outside the files mount (`/proc`, `/sys` and `/dev` of
/// the overlay, or outside a workspace's routes), for a process that has a
/// files connection: the boot filesystem is read-only to Linux calls.
/// `None` for the ordinary call.
pub(super) fn outside(nr: u64, a: u64, b: u64, c: u64, d: u64) -> Option<i64> {
    let fifo = c & u64::from(S_IFMT) == S_IFIFO;
    if nr == NR_MKNODAT && !fifo && kind() != ring::FILES_KIND_WORKSPACE_V1 {
        return None;
    }
    connection()?;
    let (dirfd, name, follow) = match nr {
        NR_SYMLINKAT => (b, c, false),
        NR_LINKAT | NR_RENAMEAT | NR_RENAMEAT2 => (a, b, false),
        NR_FCHMODAT => (a, b, true),
        NR_TRUNCATE => (AT_FDCWD, a, true),
        NR_UTIMENSAT => (a, b, d & u64::from(AT_SYMLINK_NOFOLLOW) == 0),
        _ => (a, b, false),
    };
    if name >= 0x1000 && empty(name) {
        return Some(-ENOENT);
    }
    if nr == NR_TRUNCATE {
        return Some(uncut(name));
    }
    let mut st = [0u8; 128];
    let flags = if follow {
        0
    } else {
        u64::from(AT_SYMLINK_NOFOLLOW)
    };
    let found = boot_stat(dirfd, name, &mut st, flags);
    Some(match nr {
        NR_MKDIRAT | NR_SYMLINKAT | NR_MKNODAT if found == 0 => -EEXIST,
        NR_MKDIRAT | NR_SYMLINKAT | NR_MKNODAT => -EROFS,
        _ if found < 0 => found,
        _ => {
            // linkat and renameat: the new name of a link; otherwise EROFS.
            let _ = (c, d);
            -EROFS
        }
    })
}

/// mmap of a description of the mount: its pages when shared, else a private
/// copy of its bytes. fchmod of one: its mode.
/// `None`: not one.
pub(super) fn fd_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> Option<i64> {
    match nr {
        NR_FCHMOD => {
            let reference = mine_fd(a)?;
            plain(Op::Chmod, b as u32 & 0o7777, 0, (reference, 0), b"", b"")
        }
        NR_UTIMENSAT if names_nothing(nr, b, d) => {
            let reference = mine_fd(a)?;
            Some(match asked_times(c, d) {
                Ok(times) => plain(Op::SetTimes, 0, 0, (reference, 0), b"", &times)?,
                Err(answer) => answer,
            })
        }
        // Only a volume knows how much room it has.
        fdvalues::NR_FSTATFS => {
            mine_fd(a)?;
            direct::call(nr, a, b, 0, 0, 0, true).filter(|answer| *answer != -EOPNOTSUPP)
        }
        // A workspace's descriptions keep the Kernel's mmap.
        NR_MMAP if kind() != ring::FILES_KIND_SHARED_V1 => None,
        NR_MMAP if d & MAP_ANONYMOUS == 0 && (e as i64) >= 0 => {
            mine_fd(e)?;
            if d & (MAP_SHARED | MAP_PRIVATE) == 0 || f & 0xfff != 0 || b == 0 {
                return Some(-EINVAL);
            }
            if d & MAP_SHARED != 0 {
                let lent = super::memory::lent(a, b, c, d, e, f);
                let refused = (-4095..0).contains(&lent);
                if !refused
                    || !linux_libos::file_sync::copy_serves(
                        c,
                        svc6(NR_FCNTL, e, F_GETFL, 0, 0, 0, 0),
                    )
                {
                    return Some(lent);
                }
            }
            let kept = d & !(MAP_SHARED | MAP_PRIVATE | 0x40000/* MAP_DENYWRITE */);
            let at = super::memory::mmap(
                a,
                b,
                PROT_READ | PROT_WRITE,
                kept | MAP_PRIVATE | MAP_ANONYMOUS,
                -1i64 as u64,
                0,
                super::memory::Caller::Application,
            );
            if at < 0 {
                return Some(at);
            }
            Some(linux_libos::file_sync::finish_copy(
                at as u64,
                b,
                f,
                |dst, len, from| direct::call(NR_PREAD64, e, dst, len, from, 0, true),
                |start, len| {
                    if c == PROT_READ | PROT_WRITE {
                        return 0;
                    }
                    svc6(NR_MPROTECT, start, len, c, 0, 0, 0)
                },
                super::memory::own_unmap,
            ))
        }
        _ => None,
    }
}

/// A descriptor of the mount, in a process with a files connection.
fn mine_fd(fd: u64) -> Option<u64> {
    directory_of(fd)
}
