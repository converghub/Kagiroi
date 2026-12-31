//! The libOS's `/proc` (stages 5d-1 and 5d-2, `image/procself.rs`): which
//! names it answers and the bytes it answers with, tested on the host.
//!
//! `/proc` itself lists `meminfo`, `self`, `thread-self` and the groups the
//! Kernel says the caller sees. The caller's own process: `/proc/self` (a
//! link to the group id), `/proc/thread-self` (a link to the calling
//! thread's task directory), `/proc/<group id>` and its `task/<thread id>`
//! directories, as the caller sees the ids (its PID namespace). Below each
//! process or task directory the libOS answers `cmdline`, `environ`,
//! `auxv`, `maps`, `exe`, `fd`, `fd/<n>`, `fdinfo`, `fdinfo/<n>`, `status`
//! and (process only) `task`. Another id is another process (or thread):
//! its `cmdline`, `environ`, `exe` and `status`, from the Kernel's facts and
//! what that process published (`abi::proc_self::OP_PEER_V1`). The names
//! the libOS does not answer (`ns`, `uid_map`, `..`, `/proc/version`) are
//! the Kernel's: the walk stops with [`Lookup::Other`]. Nothing here
//! allocates or reads memory it is not given.

use abi::proc_self as wire;

pub const ENOENT: i64 = 2;
pub const ENOTDIR: i64 = 20;
pub const EINVAL: i64 = 22;

pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;

/// The caller's thread group as it sees it (`OP_TASKS_V1`).
#[derive(Clone, Copy, Debug)]
pub struct Ids<'a> {
    pub leader: u32,
    pub caller: u32,
    /// Ascending, the leader included.
    pub tids: &'a [u32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Cmdline,
    Environ,
    Auxv,
    Maps,
    Status,
}

impl FileKind {
    pub const fn name(self) -> &'static [u8] {
        match self {
            Self::Cmdline => b"cmdline",
            Self::Environ => b"environ",
            Self::Auxv => b"auxv",
            Self::Maps => b"maps",
            Self::Status => b"status",
        }
    }

    /// Linux's permission bits for the file.
    pub const fn mode(self) -> u32 {
        match self {
            Self::Cmdline | Self::Maps | Self::Status => 0o444,
            Self::Environ | Self::Auxv => 0o400,
        }
    }
}

/// A node of the caller's own `/proc`. `Option<u32>` is the task directory
/// a node is under (`None`: the process directory).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// `/proc` itself.
    Root,
    MemInfo,
    SelfLink,
    ThreadSelfLink,
    Process(Option<u32>),
    Task,
    Fd(Option<u32>),
    Fdinfo(Option<u32>),
    FdLink(i32, Option<u32>),
    FdinfoFile(i32, Option<u32>),
    File(FileKind, Option<u32>),
    Exe(Option<u32>),
    /// Another process's (or thread's) directory, by the id the caller
    /// named. Whether the caller sees it is the Kernel's (`OP_PEER_V1`).
    Peer(u32),
    /// Its `cmdline`, `environ` or `status`.
    PeerFile(FileKind, u32),
    PeerExe(u32),
}

impl Node {
    pub const fn is_dir(self) -> bool {
        matches!(
            self,
            Self::Root
                | Self::Process(_)
                | Self::Task
                | Self::Fd(_)
                | Self::Fdinfo(_)
                | Self::Peer(_)
        )
    }

    pub const fn is_link(self) -> bool {
        matches!(
            self,
            Self::SelfLink
                | Self::ThreadSelfLink
                | Self::FdLink(..)
                | Self::Exe(_)
                | Self::PeerExe(_)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    Found(Node),
    /// Not the libOS's: the Kernel answers.
    Other,
    Errno(i64),
}

/// A canonical decimal (no sign, no leading zero) that fits `u32`.
pub fn decimal(part: &[u8]) -> Option<u32> {
    if part.is_empty() || part.len() > 10 || (part[0] == b'0' && part.len() > 1) {
        return None;
    }
    let mut value = 0u64;
    for &b in part {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(b - b'0');
    }
    u32::try_from(value).ok()
}

/// The rest of an absolute `/proc` name after `/proc` (`None`: not one).
pub fn under_proc(raw: &[u8]) -> Option<&[u8]> {
    let rest = raw.strip_prefix(b"/proc")?;
    (rest.is_empty() || rest[0] == b'/').then_some(rest)
}

/// Whether the first component of `rest` (a name below `/proc`) can be
/// ours: none (`/proc` itself), a resource file, a self link or a number.
pub fn may_be_own(rest: &[u8]) -> bool {
    let first = rest
        .split(|&b| b == b'/')
        .find(|part| !part.is_empty())
        .unwrap_or(b"");
    first.is_empty()
        || first == b"self"
        || first == b"thread-self"
        || first == b"meminfo"
        || decimal(first).is_some()
}

/// One step from directory `dir` to its entry `name`.
fn step(dir: Node, name: &[u8], ids: Ids<'_>) -> Lookup {
    use Lookup::{Errno, Found, Other};
    match dir {
        Node::Root => match name {
            b"meminfo" => Found(Node::MemInfo),
            b"self" => Found(Node::SelfLink),
            b"thread-self" => Found(Node::ThreadSelfLink),
            _ => match decimal(name) {
                Some(n) if n == ids.leader => Found(Node::Process(None)),
                Some(n) => Found(Node::Peer(n)),
                None => Other,
            },
        },
        Node::Process(t) => match name {
            b"cmdline" => Found(Node::File(FileKind::Cmdline, t)),
            b"environ" => Found(Node::File(FileKind::Environ, t)),
            b"auxv" => Found(Node::File(FileKind::Auxv, t)),
            b"maps" => Found(Node::File(FileKind::Maps, t)),
            b"status" => Found(Node::File(FileKind::Status, t)),
            b"exe" => Found(Node::Exe(t)),
            b"fd" => Found(Node::Fd(t)),
            b"fdinfo" => Found(Node::Fdinfo(t)),
            b"task" if t.is_none() => Found(Node::Task),
            _ => Other,
        },
        Node::Task => match decimal(name) {
            Some(tid) if ids.tids.contains(&tid) => Found(Node::Process(Some(tid))),
            _ => Errno(ENOENT),
        },
        Node::Fd(t) | Node::Fdinfo(t) => match decimal(name).and_then(|n| i32::try_from(n).ok()) {
            Some(n) if matches!(dir, Node::Fd(_)) => Found(Node::FdLink(n, t)),
            Some(n) => Found(Node::FdinfoFile(n, t)),
            None => Errno(ENOENT),
        },
        Node::Peer(n) => match name {
            b"cmdline" => Found(Node::PeerFile(FileKind::Cmdline, n)),
            b"environ" => Found(Node::PeerFile(FileKind::Environ, n)),
            b"status" => Found(Node::PeerFile(FileKind::Status, n)),
            b"exe" => Found(Node::PeerExe(n)),
            _ => Errno(ENOENT),
        },
        // Through a link's target: the Kernel's (or another name of ours,
        // which the caller would have spelled directly).
        Node::Exe(_) | Node::FdLink(..) | Node::PeerExe(_) => Other,
        Node::MemInfo | Node::File(..) | Node::FdinfoFile(..) | Node::PeerFile(..) => {
            Errno(ENOTDIR)
        }
        Node::SelfLink | Node::ThreadSelfLink => Other,
    }
}

/// The directory a link of ours names (the links to our directories).
fn follow(node: Node, ids: Ids<'_>) -> Node {
    match node {
        Node::SelfLink => Node::Process(None),
        Node::ThreadSelfLink => Node::Process(Some(ids.caller)),
        other => other,
    }
}

/// Resolve `rest` (components below `start`, `/`-separated) for a caller
/// with `ids`. `follow_final`: the last component's link is followed (to
/// one of our directories; `Exe` and `FdLink` are left for the caller).
pub fn resolve(start: Node, rest: &[u8], ids: Ids<'_>, follow_final: bool) -> Lookup {
    resolve_with_fds(start, rest, ids, follow_final, |_| None)
}

/// A slash after a descriptor link requires a directory even when the
/// remaining components are empty or dots. Ask for the visible descriptor's
/// class only on that edge. Without a definite negative answer keep the
/// original path traversal, including the rest of the name.
pub fn resolve_with_fds(
    start: Node,
    rest: &[u8],
    ids: Ids<'_>,
    follow_final: bool,
    class_of: impl FnOnce(i32) -> Option<u16>,
) -> Lookup {
    // A final dot still traverses the preceding component as a
    // directory. Keep this requirement when removing interior dots,
    // including for a relative lookup from an open proc directory.
    let trailing = rest.ends_with(b"/") || rest.ends_with(b"/.");
    let mut node = start;
    let mut parts = rest
        .split(|&b| b == b'/')
        .filter(|part| !part.is_empty() && *part != b".")
        .peekable();
    while let Some(part) = parts.next() {
        if part == b".." {
            return Lookup::Other;
        }
        let dir = follow(node, ids);
        if !dir.is_dir() {
            return step(dir, part, ids);
        }
        node = match step(dir, part, ids) {
            Lookup::Found(next) => next,
            other => return other,
        };
        let last = parts.peek().is_none();
        if (!last || trailing)
            && let Node::FdLink(number, _) = node
        {
            return match class_of(number) {
                Some(class) if fchdir_route(class, &[]) == Fchdir::NotDir => Lookup::Errno(ENOTDIR),
                _ => Lookup::Other,
            };
        }
        if last {
            break;
        }
    }
    if follow_final || trailing {
        node = follow(node, ids);
    }
    if trailing && !node.is_dir() {
        return if node.is_link() {
            Lookup::Other
        } else {
            Lookup::Errno(ENOTDIR)
        };
    }
    Lookup::Found(node)
}

/// Called only after resolving a followed descriptor link. Only a name
/// relative to one of our own directory descriptions used to be rendered
/// as the canonical name. In particular a numeric PID, a thread name, or
/// a relative lookup from the boot /proc directory is not such a spelling.
pub fn memory_reopen_mark(name: &[u8], from_label: bool, number: i32, flags: u32) -> Option<bool> {
    if number < 0 || flags & !(wire::O_CLOEXEC | wire::O_LARGEFILE) != 0 {
        return None;
    }
    if !from_label && decimal(name.strip_prefix(b"/proc/self/fd/")?)? != number as u32 {
        return None;
    }
    Some(flags & wire::O_CLOEXEC != 0)
}

/// An immutable boot member pinned by an ordinary readable description.
/// Ephemeral private files share its class, but have no archive inode.
pub fn same_boot_file(held: &wire::FdRecordV1, path: &[u8], entry: &abi::boot_view::Entry) -> bool {
    held.class == wire::CLASS_FILE
        && held.state == 0
        && held.flags & (3 | abi::boot_view::O_PATH) == 0
        && held.inode != 0
        && held.inode == abi::boot_view::path_inode(path)
        && held.inode == entry.ino
        && entry.kind == abi::boot_view::KIND_FILE
        && held.size == entry.size
        && held.uid == entry.uid
        && held.gid == entry.gid
        && held.mode == if entry.mode == 0 { 0o755 } else { entry.mode }
}

/// Reopen only an already resolved descriptor link, for either direction or
/// both. A one-way stream has no extent to truncate. Creation is harmless only without exclusivity.
/// An ordinary dup would make F_SETFL affect the original description.
/// The ARM64 open path reports O_LARGEFILE even for this non-seekable end.
pub fn stream_reopen_word(name: &[u8], from_label: bool, number: i32, flags: u32) -> Option<u32> {
    const CREATE: u32 = 0o100;
    const TRUNCATE: u32 = 0o1000;
    memory_reopen_mark(name, from_label, number, 0)?;
    let word = (flags & !(CREATE | TRUNCATE)) | wire::O_LARGEFILE;
    let (_, request) = wire::reopen_stream_v1(number as u64, word.into())?;
    Some(request.word())
}

/// The word of the sending end a read-write number of a stream keeps for
/// its writes; `None` for a number of one direction.
pub fn stream_sender_word(word: u32) -> Option<u32> {
    const ACCESS: u32 = 3;
    (word & ACCESS == 2).then_some(word & !(ACCESS | wire::O_CLOEXEC) | 1 | wire::O_CLOEXEC)
}

/// An open that may create, of a descriptor link whose descriptor is there:
/// nothing is left to create. `Ok`: the flags of the open that remains;
/// `Err`: the errno of one that insists on a new file. `None`: no creation,
/// or a directory is asked for as well, which the ordinary open judges.
pub fn creating_link_open(flags: u32) -> Option<Result<u32, i64>> {
    const CREATE: u32 = 0o100;
    const EXCLUSIVE: u32 = 0o200;
    if flags & CREATE == 0 || flags & wire::O_DIRECTORY != 0 {
        return None;
    }
    Some(if flags & EXCLUSIVE != 0 {
        Err(abi::errno::EEXIST as i64)
    } else {
        Ok(flags & !CREATE)
    })
}

/// Bytes written into a fixed buffer; `None` once it would overflow.
pub struct Writer<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
}

impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.len.checked_add(bytes.len())?;
        self.buf.get_mut(self.len..end)?.copy_from_slice(bytes);
        self.len = end;
        Some(())
    }

    pub fn number(&mut self, value: u64) -> Option<()> {
        self.radix(value, 10, 1)
    }

    pub fn radix(&mut self, mut value: u64, radix: u64, min_digits: usize) -> Option<()> {
        let mut digits = [0u8; 24];
        let mut at = digits.len();
        loop {
            at -= 1;
            let d = (value % radix) as u8;
            digits[at] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
            value /= radix;
            if value == 0 && digits.len() - at >= min_digits {
                break;
            }
        }
        self.bytes(&digits[at..])
    }
}

/// The canonical name of `node` (`/proc/<group>/...`), as the Kernel's
/// pseudo inode numbers and labels use it.
pub fn path_of(node: Node, ids: Ids<'_>, w: &mut Writer<'_>) -> Option<()> {
    let process = |w: &mut Writer<'_>, t: Option<u32>| {
        w.bytes(b"/proc/")?;
        w.number(u64::from(ids.leader))?;
        if let Some(tid) = t {
            w.bytes(b"/task/")?;
            w.number(u64::from(tid))?;
        }
        Some(())
    };
    match node {
        Node::Root => w.bytes(b"/proc"),
        Node::MemInfo => w.bytes(b"/proc/meminfo"),
        Node::SelfLink => w.bytes(b"/proc/self"),
        Node::ThreadSelfLink => w.bytes(b"/proc/thread-self"),
        Node::Process(t) => process(w, t),
        Node::Task => {
            process(w, None)?;
            w.bytes(b"/task")
        }
        Node::Fd(t) => {
            process(w, t)?;
            w.bytes(b"/fd")
        }
        Node::Fdinfo(t) => {
            process(w, t)?;
            w.bytes(b"/fdinfo")
        }
        Node::FdLink(n, t) | Node::FdinfoFile(n, t) => {
            process(w, t)?;
            w.bytes(if matches!(node, Node::FdLink(..)) {
                b"/fd/"
            } else {
                b"/fdinfo/"
            })?;
            w.number(n as u64)
        }
        Node::File(kind, t) => {
            process(w, t)?;
            w.bytes(b"/")?;
            w.bytes(kind.name())
        }
        Node::Exe(t) => {
            process(w, t)?;
            w.bytes(b"/exe")
        }
        Node::Peer(n) | Node::PeerFile(_, n) | Node::PeerExe(n) => {
            w.bytes(b"/proc/")?;
            w.number(u64::from(n))?;
            match node {
                Node::PeerFile(kind, _) => {
                    w.bytes(b"/")?;
                    w.bytes(kind.name())
                }
                Node::PeerExe(_) => w.bytes(b"/exe"),
                _ => Some(()),
            }
        }
    }
}

/// The node a directory label of ours names (`path_of` of a directory of
/// the caller's own process), or `None`.
pub fn from_label(label: &[u8], ids: Ids<'_>) -> Option<Node> {
    match resolve(Node::Root, under_proc(label)?, ids, false) {
        Lookup::Found(node) if node.is_dir() => Some(node),
        _ => None,
    }
}

/// The name the Kernel gets for `rest` below our directory `label` when
/// the walk leaves our names: the label with the own process spelled
/// `/proc/self` (as the Kernel's own-process names are), then `/rest`.
pub fn kernel_name(label: &[u8], rest: &[u8], ids: Ids<'_>, w: &mut Writer<'_>) -> Option<()> {
    let tail = under_proc(label)?;
    let mut digits = [0u8; 12];
    let mut own = Writer::new(&mut digits);
    own.bytes(b"/")?;
    own.number(u64::from(ids.leader))?;
    let own_len = own.len;
    let tail = match tail.strip_prefix(&digits[..own_len]) {
        Some(after) if after.is_empty() || after[0] == b'/' => {
            w.bytes(b"/proc/self")?;
            after
        }
        _ => {
            w.bytes(b"/proc")?;
            tail
        }
    };
    w.bytes(tail)?;
    w.bytes(b"/")?;
    w.bytes(rest)
}

/// A read-only memory snapshot in Linux's KiB units. Only pages available
/// for user faults are counted. No reclaimable caches are assumed, so the
/// conservative available estimate is the allocator's free count.
pub fn meminfo_text(total: u64, free: u64, w: &mut Writer<'_>) -> Option<()> {
    if free > total {
        return None;
    }
    let kib = crate::loader::PAGE / 1024;
    for (name, pages) in [
        (&b"MemTotal:"[..], total),
        (b"MemFree:", free),
        (b"MemAvailable:", free),
    ] {
        w.bytes(name)?;
        w.bytes(b" ")?;
        w.number(pages.checked_mul(kib)?)?;
        w.bytes(b" kB\n")?;
    }
    Some(())
}

/// Linux's permission bits and file type of `node` (links not followed).
pub fn mode_of(node: Node, fd_flags: u32) -> u32 {
    match node {
        Node::Root | Node::Process(_) | Node::Task | Node::Peer(_) => S_IFDIR | 0o555,
        Node::Fd(_) => S_IFDIR | 0o500,
        Node::Fdinfo(_) => S_IFDIR | 0o500,
        Node::SelfLink | Node::ThreadSelfLink | Node::Exe(_) | Node::PeerExe(_) => S_IFLNK | 0o777,
        Node::FdLink(..) => {
            S_IFLNK
                | match fd_flags & 3 {
                    0 => 0o500,
                    1 => 0o300,
                    _ => 0o700,
                }
        }
        Node::MemInfo | Node::FdinfoFile(..) => S_IFREG | 0o444,
        Node::File(kind, _) | Node::PeerFile(kind, _) => S_IFREG | kind.mode(),
    }
}

/// The arm64 `struct stat` of one of our nodes: device 1, owner 0, and the
/// Kernel's pseudo inode of its canonical name (as `build_stat`).
pub fn stat_bytes(mode: u32, nlink: u32, size: i64, ino: u64) -> [u8; 128] {
    abi::linux_stat::Stat::new(mode, nlink, size, ino).to_le_bytes()
}

/// Link counts: a directory has 2 (a process's task directory 2 + its
/// threads, which Chromium reads to know it is single-threaded).
pub fn nlink_of(node: Node, threads: usize) -> u32 {
    match node {
        Node::Task => 2 + threads as u32,
        n if n.is_dir() => 2,
        _ => 1,
    }
}

/// `faccessat` of one of our nodes (`mode` within 7): all is read-only to
/// its owner; a directory is searchable.
pub fn access_of(mode_bits: u32, mode: u64) -> i64 {
    let perm = u64::from(mode_bits & 0o700) >> 6;
    if mode & 2 != 0 || perm & mode != mode {
        -13 // EACCES
    } else {
        0
    }
}

/// The entries of a process or task directory (`[type, len, name]`).
pub fn process_entries(thread: Option<u32>, out: &mut [u8]) -> Option<usize> {
    use wire::{DT_DIR, DT_LNK, DT_REG};
    let mut at = 0;
    for (kind, name) in [
        (DT_DIR, &b"."[..]),
        (DT_DIR, b".."),
        (DT_REG, b"auxv"),
        (DT_REG, b"cmdline"),
        (DT_REG, b"environ"),
        (DT_LNK, b"exe"),
        (DT_DIR, b"fd"),
        (DT_DIR, b"fdinfo"),
        (DT_REG, b"maps"),
        (DT_REG, b"status"),
    ] {
        at = wire::encode_entry(out, at, kind, name)?;
    }
    if thread.is_none() {
        at = wire::encode_entry(out, at, DT_DIR, b"task")?;
    }
    Some(at)
}

/// The entries of another process's directory.
pub fn peer_entries(out: &mut [u8]) -> Option<usize> {
    use wire::{DT_DIR, DT_LNK, DT_REG};
    let mut at = 0;
    for (kind, name) in [
        (DT_DIR, &b"."[..]),
        (DT_DIR, b".."),
        (DT_REG, b"cmdline"),
        (DT_REG, b"environ"),
        (DT_LNK, b"exe"),
        (DT_REG, b"status"),
    ] {
        at = wire::encode_entry(out, at, kind, name)?;
    }
    Some(at)
}

/// The command name Linux gives an image: the last component of its
/// executable's name (else of its first argument), at most 15 bytes.
pub fn command_name<'a>(exe: &'a [u8], cmdline: &'a [u8]) -> &'a [u8] {
    let argv0 = cmdline.split(|&b| b == 0).next().unwrap_or(b"");
    let name = if exe.is_empty() { argv0 } else { exe };
    let base = name.rsplit(|&b| b == b'/').next().unwrap_or(b"");
    &base[..base.len().min(15)]
}

/// `status` of a process the Kernel describes in `peer`, named `name`.
pub fn status_text(peer: &wire::PeerRecordV1, name: &[u8], w: &mut Writer<'_>) -> Option<()> {
    w.bytes(b"Name:\t")?;
    w.bytes(name)?;
    w.bytes(if peer.state == wire::PEER_STATE_WAITING_V1 {
        b"\nState:\tS (sleeping)\nTgid:\t"
    } else {
        b"\nState:\tR (running)\nTgid:\t"
    })?;
    w.number(u64::from(peer.group))?;
    w.bytes(b"\nPid:\t")?;
    w.number(u64::from(peer.number))?;
    w.bytes(b"\nPPid:\t")?;
    w.number(u64::from(peer.parent))?;
    for (label, id) in [(&b"\nUid:"[..], peer.uid), (b"\nGid:", peer.gid)] {
        w.bytes(label)?;
        for _ in 0..4 {
            w.bytes(b"\t")?;
            w.number(u64::from(id))?;
        }
    }
    w.bytes(b"\nThreads:\t")?;
    w.number(u64::from(peer.threads))?;
    w.bytes(b"\n")
}

/// Append `.` and `..` (a listing's start).
pub fn dot_entries(out: &mut [u8]) -> Option<usize> {
    let at = wire::encode_entry(out, 0, wire::DT_DIR, b".")?;
    wire::encode_entry(out, at, wire::DT_DIR, b"..")
}

/// Append one numbered entry.
pub fn number_entry(out: &mut [u8], at: usize, kind: u8, value: u64) -> Option<usize> {
    let mut digits = [0u8; 20];
    let mut w = Writer::new(&mut digits);
    w.number(value)?;
    let len = w.len;
    wire::encode_entry(out, at, kind, &digits[..len])
}

/// One `maps` line per region, the format the Kernel's procfs used: no
/// device, inode or path name.
pub fn maps_line(r: &wire::RegionRecordV1, w: &mut Writer<'_>) -> Option<()> {
    w.radix(r.start, 16, 1)?;
    w.bytes(b"-")?;
    w.radix(r.end, 16, 1)?;
    w.bytes(b" ")?;
    let bit = |b: u32, c: u8| if r.prot & b != 0 { c } else { b'-' };
    w.bytes(&[
        bit(1, b'r'),
        bit(2, b'w'),
        bit(4, b'x'),
        if r.flags & 1 != 0 { b's' } else { b'p' },
    ])?;
    w.bytes(b" ")?;
    w.radix(r.offset, 16, 8)?;
    w.bytes(b" 00:00 0\n")
}

/// `fdinfo/<n>`: position, flags (octal, close-on-exec included), mount and
/// inode.
pub fn fdinfo_text(pos: u64, flags: u32, ino: u64, w: &mut Writer<'_>) -> Option<()> {
    w.bytes(b"pos:\t")?;
    w.number(pos)?;
    w.bytes(b"\nflags:\t0")?;
    w.radix(u64::from(flags), 8, 1)?;
    w.bytes(b"\nmnt_id:\t0\nino:\t")?;
    w.number(ino)?;
    w.bytes(b"\n")
}

/// What `/proc/self/fd/<n>` reads as, from the descriptor's class and what
/// the libOS or the Kernel know of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTarget<'a> {
    /// A name (a path, or an image's own spelling like `/dev/urandom`).
    Name(&'a [u8]),
    /// `/memfd:<name> (deleted)`.
    Memfd(&'a [u8]),
    /// `<kind>:[<inode>]` (pipe, socket).
    Inode(&'a [u8], u64),
    /// `anon_inode:<what>`.
    Anon(&'a [u8]),
}

pub fn link_text(target: LinkTarget<'_>, w: &mut Writer<'_>) -> Option<()> {
    match target {
        LinkTarget::Name(name) => w.bytes(name),
        LinkTarget::Memfd(name) => {
            w.bytes(b"/memfd:")?;
            w.bytes(name)?;
            w.bytes(b" (deleted)")
        }
        LinkTarget::Inode(kind, ino) => {
            w.bytes(kind)?;
            w.bytes(b":[")?;
            w.number(ino)?;
            w.bytes(b"]")
        }
        LinkTarget::Anon(what) => {
            w.bytes(b"anon_inode:")?;
            w.bytes(what)
        }
    }
}

/// The link of a Kernel class without a name of its own.
pub fn class_target(class: u16, ino: u64) -> Option<LinkTarget<'static>> {
    Some(match class {
        // A channel end the libOS does not know as a socket's is a pipe's.
        wire::CLASS_PIPE | wire::CLASS_CHANNEL => LinkTarget::Inode(b"pipe", ino),
        wire::CLASS_SOCKET => LinkTarget::Inode(b"socket", ino),
        wire::CLASS_EPOLL => LinkTarget::Anon(b"[eventpoll]"),
        wire::CLASS_PIDFD => LinkTarget::Anon(b"[pidfd]"),
        wire::CLASS_INOTIFY => LinkTarget::Anon(b"inotify"),
        wire::CLASS_BELL => LinkTarget::Anon(b"[eventfd]"),
        wire::CLASS_CHAR => LinkTarget::Name(b"/dev/console"),
        _ => return None,
    })
}

/// Feed the vector's NUL-terminated strings, in vector order, each with its
/// NUL, to `sink`: the bytes fed. `ptr(i)` reads the i-th pointer and
/// `byte(a)` the byte at address `a`; a string is read up to its NUL or
/// `max` bytes (then ended with a NUL). The loader may lay the strings out
/// in any order, so `cmdline` and `environ` are built string by string;
/// a rewritten argument shows as it is now. `None` when `sink` refuses.
pub fn each_string_byte(
    count: usize,
    ptr: impl Fn(usize) -> u64,
    byte: impl Fn(u64) -> u8,
    max: usize,
    mut sink: impl FnMut(u8) -> Option<()>,
) -> Option<usize> {
    let mut fed = 0;
    for i in 0..count {
        let at = ptr(i);
        if at == 0 {
            break;
        }
        let mut n = 0;
        while n < max {
            let b = byte(at + n as u64);
            if b == 0 {
                break;
            }
            sink(b)?;
            n += 1;
        }
        sink(0)?;
        fed += n + 1;
    }
    Some(fed)
}

/// The stat a descriptor's own object has when the Kernel answers no stat
/// by its number to this caller (restricted credentials refuse a pipe, a
/// socket, a memfd, an anonymous object or a file outside the public root):
/// the type and length its class tells, as Linux reports them. `None` for a
/// workspace file, whose stat is the workspace service's.
pub fn class_stat(class: u16, size: u64) -> Option<(u32, i64)> {
    const S_IFIFO: u32 = 0o010000;
    const S_IFCHR: u32 = 0o020000;
    const S_IFSOCK: u32 = 0o140000;
    Some(match class {
        wire::CLASS_PIPE | wire::CLASS_CHANNEL => (S_IFIFO | 0o600, 0),
        wire::CLASS_SOCKET => (S_IFSOCK | 0o777, 0),
        wire::CLASS_MEMFD => (S_IFREG | 0o777, size as i64),
        wire::CLASS_FILE | wire::CLASS_CONTENT_FILE | wire::CLASS_OTHER => {
            (S_IFREG | 0o444, size as i64)
        }
        wire::CLASS_DIR | wire::CLASS_CONTENT_DIR => (S_IFDIR | 0o555, 0),
        wire::CLASS_CHAR => (S_IFCHR | 0o620, 0),
        wire::CLASS_EPOLL | wire::CLASS_PIDFD | wire::CLASS_INOTIFY | wire::CLASS_BELL => {
            (0o600, 0)
        }
        _ => return None,
    })
}

/// How fchdir answers a descriptor the Kernel describes (claude-c1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fchdir {
    /// A directory of the Kernel's filesystems with its absolute held name:
    /// chdir to that name (with chdir's own checks).
    ByName,
    /// Not a directory (Linux: ENOTDIR).
    NotDir,
    /// The Kernel's answer: a workspace descriptor (the workspace service's
    /// name), a descriptor the libOS installed over its own bytes, one of no
    /// known class, or a directory without a usable name.
    Kernel,
}

/// fchdir's answer for a descriptor of `class` whose held name is `name`.
pub fn fchdir_route(class: u16, name: &[u8]) -> Fchdir {
    match class {
        wire::CLASS_DIR if name.first() == Some(&b'/') => Fchdir::ByName,
        wire::CLASS_FILE
        | wire::CLASS_PIPE
        | wire::CLASS_CHANNEL
        | wire::CLASS_SOCKET
        | wire::CLASS_MEMFD
        | wire::CLASS_CHAR
        | wire::CLASS_EPOLL
        | wire::CLASS_PIDFD
        | wire::CLASS_INOTIFY
        | wire::CLASS_BELL
        | wire::CLASS_CONTENT_FILE => Fchdir::NotDir,
        _ => Fchdir::Kernel,
    }
}

/// Whether newfstatat (79) or statx (291) with these flags may name the
/// descriptor itself: `AT_EMPTY_PATH` and no flag fstat lacks (`c`, `d`: the
/// call's third and fourth arguments). With the empty name it is then the
/// same descriptor operation as fstat (80).
pub fn descriptor_stat(nr: u64, c: u64, d: u64) -> bool {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    const AT_NO_AUTOMOUNT: u64 = 0x800;
    const AT_EMPTY_PATH: u64 = 0x1000;
    match nr {
        79 => {
            d & AT_EMPTY_PATH != 0
                && d & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT) == 0
        }
        291 => c & AT_EMPTY_PATH != 0 && abi::linux_statx::valid_request(c as u32, d as u32),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
