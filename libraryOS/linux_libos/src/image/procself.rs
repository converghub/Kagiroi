//! `/proc` answered by the libOS (stages 5d-1 and 5d-2; which names and
//! which bytes are `linux_libos::proc_self`'s, tested on the host).
//!
//! openat, newfstatat, statx, faccessat, faccessat2 and readlinkat of `/proc`
//! and the names of a process below it are answered here. The caller's own
//! process (`/proc/self`, `/proc/thread-self`, `/proc/<group id>` and their
//! task directories): `cmdline` and `environ` are the argument and
//! environment strings of the initial stack (as Linux reads them, a
//! rewritten argument shows), `auxv` the auxiliary vector there, `exe` the
//! kept `AT_EXECFN`, `maps`, `fd`, `fdinfo`, `task` and `status` from what
//! the Kernel tells of the caller (`abi::proc_self`). Another process (stage
//! 5d-2): its `status` from the Kernel's facts, its `exe`, `cmdline` and
//! `environ` from what its libOS published at its entry (`OP_PUBLISH_V1`);
//! the Kernel decides whom the caller sees. `/proc` lists the thread groups
//! the caller sees. An open is answered with a read-only descriptor the
//! Kernel installs over these bytes, made at the open (a directory lists
//! the entries of that moment). The names the libOS does not answer keep
//! the ordinary call: `..` and the entries `ns`, `uid_map`, ... Opening
//! a held memory object read-only needs only a number and the exec mark.
//! The Kernel checks the exact held object while publishing its new cursor.
//! A stream recipe can request a fresh status on an anonymous byte queue
//! while retaining the caller's existing direction and its current rights.
//!
//! A relative name is answered through a directory the libOS installed, or
//! through the Kernel's `/proc`; it is looked for only once the process held
//! such a directory. After a chroot, or a clone that may share the
//! filesystem context, an absolute name is not answered here (in a changed
//! root it is `jail.rs`'s); a relative name through a directory opened
//! before keeps being answered here, as Linux resolves it below that
//! directory.
//!
//! A call from a rewritten site is issued again through the redirect first
//! when a Linux syscall filter may exist, so the filter judges the
//! application's call before it is served. Replies are copied by the Kernel
//! (`OP_COPY_V1`): a bad destination is EFAULT.
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use abi::proc_self as wire;
use linux_libos::proc_self::{
    self as rules, Fchdir, FileKind, Ids, LinkTarget, Lookup, Node, Writer,
};
use wire::{NamespaceFactsV1, NamespaceObjectV1 as Namespace};

use super::svc6;

pub(super) const NR_READLINKAT: u64 = 78;
pub(super) const NR_FCHDIR: u64 = 50;
const NR_CHDIR: u64 = 49;
const NR_CLOSE: u64 = 57;
const NR_FACCESSAT: u64 = 48;
const NR_OPENAT: u64 = 56;
const NR_NEWFSTATAT: u64 = 79;
const NR_STATX: u64 = 291;
const NR_FACCESSAT2: u64 = 439;
const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;

const AT_FDCWD: u64 = -100i64 as u64;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
const AT_EACCESS: u64 = 0x200;
const AT_EMPTY_PATH: u64 = 0x1000;
const O_ACCMODE: u64 = 3;
const O_CREAT: u64 = 0o100;
const O_NOCTTY: u64 = 0o400;
const O_TRUNC: u64 = 0o1000;
const O_PATH: u64 = 0o10000000;
const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const EAGAIN: i64 = 11;
const ENOMEM: i64 = 12;
const EACCES: i64 = 13;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const ELOOP: i64 = 40;

/// Set before a chroot or a clone that may share the filesystem context.
static GONE: AtomicU32 = AtomicU32::new(0);
/// Set once the process may hold a `/proc` directory: relative names
/// through a descriptor are looked at from then on.
static DIRS: AtomicBool = AtomicBool::new(false);
/// The argument and environment vectors of the initial stack (address,
/// count) and the auxiliary vector's `[start, end)`. Written at the entry,
/// before any application code.
static VECTORS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const ARGS: usize = 0;
const ENVS: usize = 2;
const AUXV: usize = 4;

/// The longest string the entry measures (Linux's `MAX_ARG_STRLEN`).
const MAX_STRING: usize = 128 * 1024;
const NAME_BUFFER: usize = 1024;

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

/// At the image's entry: keep the ranges of the initial stack at `sp`
/// (`aux`: the index of the auxiliary vector's first word) and publish the
/// image's strings for others' views of it. One thread.
pub(super) fn start(sp: *const u64, aux: usize, exec: bool) {
    // SAFETY: the loader built the initial stack; reads stop at its
    // terminators and the indices it gives.
    let word = |i: usize| unsafe { sp.add(i).read() };
    let argc = word(0) as usize;
    if argc + 2 <= aux {
        let keep = |at: usize, a: u64, b: u64| {
            VECTORS[at].store(a, Ordering::Relaxed);
            VECTORS[at + 1].store(b, Ordering::Relaxed);
        };
        let base = sp as u64;
        keep(ARGS, base + 8, argc as u64);
        keep(
            ENVS,
            base + (argc as u64 + 2) * 8,
            aux.saturating_sub(argc + 3) as u64,
        );
        let mut pairs = 0;
        while pairs < 256 && word(aux + 2 * pairs) != linux_libos::AT_NULL {
            pairs += 1;
        }
        let auxv = base + aux as u64 * 8;
        keep(AUXV, auxv, auxv + (pairs as u64 + 1) * 16);
        publish();
    }
    if exec {
        // Directories inherited across the exec may be the previous image's.
        inherited_directories();
    }
}

/// Before a chroot or a clone that may share the filesystem context.
pub(super) fn give_up() {
    GONE.store(1, Ordering::Release);
}

fn inherited_directories() {
    let mut raw = [0u8; 16 * wire::FD_RECORD_BYTES_V1];
    let mut first = 0u64;
    loop {
        let n = svc6(
            NR_SELF,
            wire::OP_FDS_V1,
            first,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if n <= 0 {
            return;
        }
        for chunk in raw.chunks_exact(wire::FD_RECORD_BYTES_V1).take(n as usize) {
            let Some(record) = wire::FdRecordV1::from_bytes(chunk) else {
                return;
            };
            if matches!(record.class, wire::CLASS_DIR | wire::CLASS_CONTENT_DIR) {
                DIRS.store(true, Ordering::Release);
                return;
            }
            first = record.number as u64 + 1;
        }
        if (n as usize) < 16 {
            return;
        }
    }
}

/// The caller's thread group (`OP_TASKS_V1`) in `words`.
fn group(words: &mut [u32; 2 + wire::MAX_RECORDS_V1]) -> Option<Ids<'_>> {
    let n = svc6(
        NR_SELF,
        wire::OP_TASKS_V1,
        words.as_mut_ptr() as u64,
        words.len() as u64,
        0,
        0,
        0,
    );
    if n < 0 {
        return None;
    }
    let count = (n as usize).min(wire::MAX_RECORDS_V1);
    let (head, tids) = words.split_at(2);
    Some(Ids {
        leader: head[0],
        caller: head[1],
        tids: &tids[..count],
    })
}

/// One descriptor's record, when the caller has `number`.
fn fd_record(number: i32) -> Option<wire::FdRecordV1> {
    if number < 0 {
        return None;
    }
    let mut raw = [0u8; wire::FD_RECORD_BYTES_V1];
    let n = svc6(
        NR_SELF,
        wire::OP_FDS_V1,
        number as u64,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
        0,
    );
    let record = (n == 1)
        .then(|| wire::FdRecordV1::from_bytes(&raw))
        .flatten()?;
    (record.number == number && !super::eventfd::is_hidden(number as u64)).then_some(record)
}

/// Every descriptor of the caller the application knows (the libOS's own
/// hidden numbers left out), ascending.
pub(super) fn each_fd_from(
    mut first: u64,
    mut f: impl FnMut(wire::FdRecordV1) -> Option<()>,
) -> Option<()> {
    let mut raw = [0u8; 32 * wire::FD_RECORD_BYTES_V1];
    loop {
        let n = svc6(
            NR_SELF,
            wire::OP_FDS_V1,
            first,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if n < 0 {
            return None;
        }
        for chunk in raw.chunks_exact(wire::FD_RECORD_BYTES_V1).take(n as usize) {
            let record = wire::FdRecordV1::from_bytes(chunk)?;
            if record.number < 0 || (record.number as u64) < first {
                return None;
            }
            first = record.number as u64 + 1;
            if !super::eventfd::is_hidden(record.number as u64) {
                f(record)?;
            }
        }
        if (n as usize) < 32 {
            return Some(());
        }
    }
}

/// Anonymous pages for building a reply, unmapped when dropped.
struct Scratch {
    base: u64,
    len: usize,
}

impl Scratch {
    fn new(len: usize) -> Option<Self> {
        let base = super::memory::own_map(len as u64, 3, 0x22, -1i64 as u64, 0);
        (!is_error(base)).then_some(Self {
            base: base as u64,
            len,
        })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: a private mapping of `len` bytes this value owns.
        unsafe { core::slice::from_raw_parts_mut(self.base as *mut u8, self.len) }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        super::memory::own_unmap(self.base, self.len as u64);
    }
}

/// Retry a Kernel call that refused for a moment (EAGAIN).
fn retried(mut call: impl FnMut() -> i64) -> i64 {
    let mut ret = call();
    for _ in 0..16 {
        if ret != -EAGAIN {
            break;
        }
        super::yield_hint();
        ret = call();
    }
    ret
}

pub(super) fn copy_in(src: u64, bytes: &mut [u8]) -> i64 {
    let ret = retried(|| {
        svc6(
            NR_SELF,
            wire::OP_COPY_V1,
            src,
            bytes.as_mut_ptr() as u64,
            bytes.len() as u64,
            0,
            0,
        )
    });
    if ret == -EAGAIN {
        -(abi::errno::EFAULT as i64)
    } else {
        ret
    }
}

pub(super) fn copy_out(dst: u64, bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 0;
    }
    retried(|| {
        svc6(
            NR_SELF,
            wire::OP_COPY_V1,
            bytes.as_ptr() as u64,
            dst,
            bytes.len() as u64,
            0,
            0,
        )
    })
}

/// A read-only descriptor over `len` bytes at `src`, labelled `label`.
pub(super) fn install(src: u64, len: usize, label: &[u8], flags: u64, mode: u64) -> i64 {
    let mut name = [0u8; wire::MAX_LABEL_BYTES_V1 + 1];
    if label.len() > wire::MAX_LABEL_BYTES_V1 {
        return -ENOMEM;
    }
    name[..label.len()].copy_from_slice(label);
    let kept = flags & u64::from(wire::INSTALL_OPEN_FLAGS_V1);
    retried(|| {
        svc6(
            NR_SELF,
            wire::OP_INSTALL_V1,
            src,
            len.min(wire::MAX_INSTALL_BYTES_V1) as u64,
            name.as_ptr() as u64,
            kept,
            mode,
        )
    })
}

/// The NUL-terminated name at `at` (relative or absolute) into `out`.
fn read_name(at: u64, out: &mut [u8; NAME_BUFFER]) -> Option<usize> {
    for i in 0..out.len() {
        // SAFETY: the caller's name, up to its NUL (a fault is the caller's).
        let byte = unsafe { ((at + i as u64) as *const u8).read_volatile() };
        if byte == 0 {
            return (i != 0).then_some(i);
        }
        out[i] = byte;
    }
    None
}

/// Whether the name at `at` may be one of ours, from its first bytes only:
/// `/proc` then `/` or its end, or a relative name.
fn candidate(at: u64) -> Option<bool> {
    if at < 0x1000 {
        return None;
    }
    // SAFETY: as `read_name`; no byte past a mismatch or the NUL is read.
    let byte = |i: u64| unsafe { ((at + i) as *const u8).read_volatile() };
    let first = byte(0);
    if first == 0 {
        return None;
    }
    if first != b'/' {
        return Some(false);
    }
    for (i, &want) in b"/proc".iter().enumerate() {
        if byte(i as u64) != want {
            return None;
        }
    }
    matches!(byte(5), 0 | b'/').then_some(true)
}

/// newfstatat or statx of a descriptor's empty name (`AT_EMPTY_PATH`) once
/// the root may have changed: fstat of the number. A changed root admits
/// only descriptor operations, and this is one (Chromium's own filter
/// handler makes the same rewrite); its answer is the descriptor's, under
/// the ordinary rules (glibc's `fstat` and `fdopendir` of a directory the
/// libOS installed take this path in Chromium's zygote).
pub(super) fn own_stat(
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    judged: bool,
) -> Option<i64> {
    if GONE.load(Ordering::Acquire) == 0 || !rules::descriptor_stat(nr, c, d) {
        return None;
    }
    // The empty name (or none, as Linux takes it with AT_EMPTY_PATH).
    // SAFETY: the caller's name, its first byte only.
    if b != 0 && (b < 0x1000 || unsafe { (b as *const u8).read_volatile() } != 0) {
        return None;
    }
    if !judged && super::arm::rejudges() {
        return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
    }
    if nr == NR_NEWFSTATAT {
        return Some(super::descriptor::fstat(a, c));
    }
    let mut st = [0u8; 128];
    let ret = super::descriptor::fstat(a, st.as_mut_ptr() as u64);
    if ret != 0 {
        return Some(ret);
    }
    Some(copy_out(e, &abi::linux_statx::from_stat(&st)))
}

/// The arguments of one path call.
struct Call {
    nr: u64,
    c: u64,
    d: u64,
    e: u64,
}

impl Call {
    fn follow_final(&self) -> bool {
        match self.nr {
            NR_OPENAT => self.c & u64::from(wire::O_NOFOLLOW) == 0,
            NR_FACCESSAT => true,
            NR_FACCESSAT2 | NR_NEWFSTATAT => self.d & AT_SYMLINK_NOFOLLOW == 0,
            NR_STATX => self.c & AT_SYMLINK_NOFOLLOW == 0,
            _ => false,
        }
    }

    /// The same call with `dirfd` and the NUL-terminated name at `name`.
    fn again(&self, dirfd: u64, name: u64) -> i64 {
        super::dispatch(self.nr, dirfd, name, self.c, self.d, self.e, 0, true)
    }
}

fn namespace_by_name(name: &[u8]) -> Option<Namespace> {
    match name {
        b"/proc/self/ns/user" => Some(Namespace::User),
        b"/proc/self/ns/pid" | b"/proc/thread-self/ns/pid" | b"/proc/self/ns/pid_for_children" => {
            Some(Namespace::Pid)
        }
        b"/proc/self/uid_map" => Some(Namespace::UidMap),
        b"/proc/self/gid_map" => Some(Namespace::GidMap),
        b"/proc/self/setgroups" => Some(Namespace::Setgroups),
        _ => None,
    }
}

fn namespace_facts(kind: u64, fd: u64) -> Result<NamespaceFactsV1, i64> {
    let mut raw = [0; wire::NAMESPACE_FACTS_BYTES_V1];
    let ret = svc6(
        NR_SELF,
        wire::OP_NAMESPACE_FACTS_V1,
        kind,
        fd,
        raw.as_mut_ptr() as u64,
        0,
        0,
    );
    if ret != 0 {
        return Err(ret);
    }
    NamespaceFactsV1::from_bytes(&raw).ok_or(-(abi::errno::EIO as i64))
}

fn namespace_link(record: NamespaceFactsV1, buffer: &mut [u8; 32]) -> Option<usize> {
    let prefix: &[u8] = match record.object {
        Namespace::User => b"user:[",
        Namespace::Pid => b"pid:[",
        _ => return None,
    };
    let mut writer = Writer::new(buffer);
    writer.bytes(prefix)?;
    writer.number(record.identity)?;
    writer.bytes(b"]")?;
    Some(writer.len)
}

/// The Linux presentation of the held identity (including the two devices).
fn namespace_stat(record: NamespaceFactsV1, nofollow: bool, output: u64) -> i64 {
    let kind = record.object;
    let namespace = matches!(kind, Namespace::User | Namespace::Pid);
    let (mode, size) = if namespace && nofollow {
        let mut link = [0; 32];
        (
            0o120777,
            namespace_link(record, &mut link).unwrap_or(0) as i64,
        )
    } else if namespace {
        (0o100444, 0)
    } else {
        (0o100644, 0)
    };
    let inode = if namespace {
        record.identity
    } else {
        // Match the three map inodes under the process's namespace identity.
        (record.identity << 2) | (kind as u64 - 2)
    };
    let mut value = abi::linux_stat::Stat::new(mode, 1, size, inode);
    value.st_dev = if namespace && !nofollow {
        0x6e73
    } else {
        0x7072
    };
    copy_out(output, &value.to_le_bytes())
}

pub(super) fn namespace_fd_stat(fd: u64, output: u64, flags: u32) -> Option<i64> {
    namespace_stat_answer(0, fd, output, flags, false)
}

fn namespace_stat_answer(kind: u64, fd: u64, output: u64, flags: u32, named: bool) -> Option<i64> {
    let facts = match namespace_facts(kind, fd) {
        Ok(facts) => facts,
        Err(ret) if ret == -ENOENT => return None,
        Err(ret) => return Some(ret),
    };
    if flags & !((AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | 0x800) as u32) != 0 {
        return Some(-EINVAL);
    }
    Some(namespace_stat(
        facts,
        named && flags & AT_SYMLINK_NOFOLLOW as u32 != 0,
        output,
    ))
}

fn namespace_readlink(kind: Namespace, output: u64, size: u64) -> Option<i64> {
    let facts = match namespace_facts(kind as u64, 0) {
        Ok(facts) => facts,
        Err(ret) if ret == -ENOENT => return None,
        Err(ret) => return Some(ret),
    };
    let mut link = [0; 32];
    let Some(len) = namespace_link(facts, &mut link) else {
        return Some(-EINVAL);
    };
    if size == 0 {
        return Some(-EINVAL);
    }
    let len = len.min(size as usize);
    let ret = copy_out(output, &link[..len]);
    Some(if ret == 0 { len as i64 } else { ret })
}

fn namespace_access(kind: u64, fd: u64, mode: u64, flags: u32) -> Option<i64> {
    let facts = match namespace_facts(kind, fd) {
        Err(ret) if ret == -ENOENT => return None,
        Err(ret) => return Some(ret),
        Ok(facts) => facts,
    };
    if mode & !7 != 0 || flags & !((AT_EACCESS | AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW) as u32) != 0 {
        return Some(-EINVAL);
    }
    let namespace = matches!(facts.object, Namespace::User | Namespace::Pid);
    Some(if mode & 1 != 0 || (mode & 2 != 0 && namespace) {
        -EACCES
    } else {
        0
    })
}

/// Present numeric map facts on read, or translate a Linux write to a
/// typed update on the same held description.
pub(super) fn namespace_io(nr: u64, args: [u64; 6], judged: bool) -> Option<i64> {
    let [fd, address, count, d, e, f] = args;
    let call = |operation, record: *const u8| {
        svc6(
            NR_SELF,
            wire::OP_NAMESPACE_MAP_V1,
            fd,
            address,
            count,
            operation,
            record as u64,
        )
    };
    let writing = nr == 64;
    let mut raw = [0u8; wire::NAMESPACE_MAP_RECORD_BYTES_V1];
    let facts = if writing {
        wire::MAP_WRITE_FACTS_V1
    } else {
        wire::MAP_READ_FACTS_V1
    };
    let status = call(facts, raw.as_mut_ptr());
    if status == -(abi::errno::EOPNOTSUPP as i64) {
        return None;
    }
    if status == -(abi::errno::EPERM as i64) && !judged {
        return Some(super::patch::judged_call(nr, fd, address, count, d, e, f));
    }
    if status != 0 {
        return Some(status);
    }
    let request = wire::NamespaceMapRecordV1::from_bytes(&raw);
    if writing {
        return Some(match namespace_write(request, address, count) {
            Ok(request) => call(wire::MAP_WRITE_COMMIT_V1, request.to_bytes().as_ptr()),
            Err(errno) => errno,
        });
    }
    Some(namespace_read(request, count, |request| {
        call(wire::MAP_READ_COMMIT_V1, request.to_bytes().as_ptr())
    }))
}

fn namespace_read(
    mut request: wire::NamespaceMapRecordV1,
    count: u64,
    commit: impl FnOnce(wire::NamespaceMapRecordV1) -> i64,
) -> i64 {
    use abi::linux_credentials::{MAP_READ_MAX_BYTES, MapRead};
    use core::fmt::{self, Write};

    struct Text<'a>(Writer<'a>);
    impl Write for Text<'_> {
        fn write_str(&mut self, value: &str) -> fmt::Result {
            self.0.bytes(value.as_bytes()).ok_or(fmt::Error)
        }
    }

    let Some(snapshot) = MapRead::from_words(request.form, request.value) else {
        return -(abi::errno::EIO as i64);
    };
    let mut bytes = [0u8; MAP_READ_MAX_BYTES];
    let mut out = Text(Writer::new(&mut bytes));
    if snapshot.render(&mut out).is_err() {
        return -(abi::errno::EIO as i64);
    }
    let position = request.position as usize;
    let len = (count as usize).min(out.0.len.saturating_sub(position));
    if len == 0 {
        return 0;
    }
    request.form = len as u64;
    request.value = out.0.buf[position..].as_ptr() as u64;
    commit(request)
}

fn namespace_write(
    mut request: wire::NamespaceMapRecordV1,
    address: u64,
    count: u64,
) -> Result<wire::NamespaceMapRecordV1, i64> {
    use abi::linux_credentials::{MAP_WRITE_MAX_BYTES, MapFile, MapWrite};

    let file = match Namespace::from_word(request.form) {
        Some(Namespace::UidMap) => MapFile::Uid,
        Some(Namespace::GidMap) => MapFile::Gid,
        Some(Namespace::Setgroups) => MapFile::Setgroups,
        _ => return Err(-(abi::errno::EIO as i64)),
    };
    let mut storage = [0u8; MAP_WRITE_MAX_BYTES];
    let bytes = storage
        .get_mut(..count as usize)
        .ok_or(-(abi::errno::EINVAL as i64))?;
    let status = copy_in(address, bytes);
    if status != 0 {
        return Err(status);
    }
    (request.form, request.value) =
        MapWrite::parse(file, bytes).map_or((0, 0), |entry| entry.words());
    Ok(request)
}

pub(super) fn namespace_ioctl(fd: u64, request: u64) -> Option<i64> {
    let facts = namespace_facts(0, fd).ok()?;
    const NS_GET_NSTYPE: u64 = 0xb703;
    if request == NS_GET_NSTYPE {
        match facts.object {
            Namespace::User => return Some(0x1000_0000),
            Namespace::Pid => return Some(0x2000_0000),
            _ => {}
        }
    }
    Some(-(abi::errno::ENOTTY as i64))
}

/// A path call (`random::is_path_call`) or readlinkat answered from the
/// caller's own `/proc`, or `None` for the ordinary call.
#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, judged: bool) -> Option<i64> {
    if nr == NR_NEWFSTATAT && d & AT_EMPTY_PATH != 0 && (b == 0 || super::empty_name(b)) {
        if !judged && super::arm::rejudges() {
            return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
        }
        if let Some(ret) = namespace_fd_stat(a, c, d as u32) {
            return Some(ret);
        }
    }
    if nr == NR_FACCESSAT2 && d & AT_EMPTY_PATH != 0 && (b == 0 || super::empty_name(b)) {
        if !judged && super::arm::rejudges() {
            return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
        }
        if let Some(ret) = namespace_access(0, a, c, d as u32) {
            return Some(ret);
        }
    }
    let absolute = candidate(b)?;
    let may_name_namespace = absolute
        && matches!(
            nr,
            NR_NEWFSTATAT | NR_READLINKAT | NR_OPENAT | NR_FACCESSAT | NR_FACCESSAT2
        );
    let deferred_absolute = absolute && GONE.load(Ordering::Acquire) != 0;
    if deferred_absolute && !may_name_namespace {
        return None;
    }
    if nr == NR_OPENAT && c & O_PATH != 0 && !may_name_namespace {
        // An O_PATH descriptor names an object without its content.
        return None;
    }
    if !absolute && ((a as i32) < 0 || !DIRS.load(Ordering::Acquire)) {
        return None;
    }
    let mut raw = [0u8; NAME_BUFFER];
    let len = read_name(b, &mut raw)?;
    let name = &raw[..len];
    if may_name_namespace && let Some(kind) = namespace_by_name(name) {
        if !judged && super::arm::rejudges() {
            return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
        }
        return match nr {
            NR_READLINKAT => namespace_readlink(kind, c, d),
            NR_NEWFSTATAT => namespace_stat_answer(kind as u64, 0, c, d as u32, true),
            NR_FACCESSAT => namespace_access(kind as u64, 0, c, 0),
            NR_FACCESSAT2 => namespace_access(kind as u64, 0, c, d as u32),
            NR_OPENAT => {
                let ret = svc6(
                    NR_SELF,
                    wire::OP_OPEN_NAMESPACE_V1,
                    kind as u64,
                    u64::from(c as u32),
                    a,
                    b,
                    0,
                );
                if ret >= 0 {
                    super::direct::forget(ret as u64);
                }
                (ret != -ENOENT).then_some(ret)
            }
            _ => None,
        };
    }
    if deferred_absolute || (nr == NR_OPENAT && c & O_PATH != 0) {
        return None;
    }
    // Through which directory: none (absolute), ours (its label), or the
    // Kernel's `/proc`.
    let mut label = [0u8; wire::MAX_LABEL_BYTES_V1 + 1];
    let (rest, label_len) = if absolute {
        let rest = rules::under_proc(name)?;
        if !rules::may_be_own(rest) {
            return None;
        }
        (rest, 0)
    } else {
        let ret = svc6(
            NR_SELF,
            wire::OP_FD_NAME_V1,
            a,
            label.as_mut_ptr() as u64,
            label.len() as u64,
            0,
            0,
        );
        let (class, nlen) = wire::split_fd_name(ret)?;
        let held = &label[..nlen.min(label.len())];
        match class {
            wire::CLASS_CONTENT_DIR if nlen <= wire::MAX_LABEL_BYTES_V1 => (name, nlen),
            wire::CLASS_DIR if held == b"/proc" && rules::may_be_own(name) => (name, 0),
            _ => return None,
        }
    };
    // From here the name may be ours: a call from a rewritten site is
    // judged first.
    if !judged && super::arm::rejudges() {
        return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
    }
    let mut words = [0u32; 2 + wire::MAX_RECORDS_V1];
    let ids = group(&mut words)?;
    let start = if label_len != 0 {
        rules::from_label(&label[..label_len], ids)?
    } else {
        Node::Root
    };
    let call = Call { nr, c, d, e };
    let class_of = |number| {
        if super::clone::vfork_active() || (nr == NR_OPENAT && c & O_CREAT != 0) {
            // A shared parent table or an O_CREAT path needs the full lookup.
            return None;
        }
        fd_record(number).map(|record| record.class)
    };
    match rules::resolve_with_fds(start, rest, ids, call.follow_final(), class_of) {
        Lookup::Found(Node::FdLink(n, _)) if nr == NR_OPENAT && call.follow_final() => {
            if let Some(ret) = reopen_stream(name, label_len != 0, n, c as u32) {
                return Some(ret);
            }
            if let Some(open) = rules::creating_link_open(c as u32)
                && !super::clone::vfork_active()
                && fd_record(n).is_some()
            {
                return Some(match open {
                    Ok(flags) => super::dispatch(nr, a, b, u64::from(flags), d, e, 0, true),
                    Err(errno) => -errno,
                });
            }
            if let Some(mark) = rules::memory_reopen_mark(name, label_len != 0, n, c as u32)
                && !super::arm::rejudges()
                && !super::clone::vfork_active()
            {
                if let Some(held) = fd_record(n) {
                    if held.class == wire::CLASS_WORKSPACE
                        && let Some(ret) = super::files::reopen_file(n as u64, c as u32)
                    {
                        return Some(ret);
                    }
                    if held.class == wire::CLASS_FILE
                        && let Some(ret) = super::bootfs::reopen_file(&held, c as u32)
                    {
                        if ret >= 0 {
                            super::direct::forget(ret as u64);
                        }
                        return Some(ret);
                    }
                }
                let ret = svc6(
                    NR_SELF,
                    wire::OP_REOPEN_MEMORY_V1,
                    n as u64,
                    u64::from(mark),
                    0,
                    0,
                    0,
                );
                if ret != -(abi::errno::EOPNOTSUPP as i64) {
                    if ret >= 0 {
                        super::direct::forget(ret as u64);
                    }
                    return Some(ret);
                }
            }
            // Keep the application's original call for a filter, a vfork
            // child, a changed context or flags with path-specific errors.
            // Only a relative lookup from our label needs to be rendered.
            if label_len == 0 {
                return None;
            }
            let mut buf = [0u8; 40];
            let mut w = Writer::new(&mut buf);
            w.bytes(b"/proc/self/fd/")?;
            w.number(n as u64)?;
            w.bytes(b"\0")?;
            Some(svc6(NR_OPENAT, AT_FDCWD, buf.as_ptr() as u64, c, d, 0, 0))
        }
        Lookup::Found(node) => Some(answer(&call, node, ids)),
        Lookup::Errno(errno) => Some(-errno),
        Lookup::Other if label_len != 0 => {
            // Below our directory but not ours: the Kernel's name for it.
            let mut buf = [0u8; NAME_BUFFER + wire::MAX_LABEL_BYTES_V1 + 16];
            let mut w = Writer::new(&mut buf);
            rules::kernel_name(&label[..label_len], rest, ids, &mut w)?;
            w.bytes(b"\0")?;
            Some(call.again(AT_FDCWD, buf.as_ptr() as u64))
        }
        Lookup::Other => None,
    }
}

/// The canonical name of `node` with its NUL, in `buf`: its length.
fn label_of(node: Node, ids: Ids<'_>, buf: &mut [u8; 96]) -> Option<usize> {
    let mut w = Writer::new(buf);
    rules::path_of(node, ids, &mut w)?;
    let len = w.len;
    w.bytes(b"\0")?;
    Some(len)
}

fn reopen_stream(name: &[u8], relative: bool, number: i32, flags: u32) -> Option<i64> {
    let word = rules::stream_reopen_word(name, relative, number, flags)?;
    if !super::recipe::streams() || super::clone::vfork_active() {
        return None;
    }
    let reopen = |word: u32| {
        svc6(
            NR_SELF,
            wire::OP_REOPEN_STREAM_V1,
            number as u64,
            word.into(),
            0,
            0,
            0,
        )
    };
    let ret = reopen(word);
    if ret == -(abi::errno::EOPNOTSUPP as i64) {
        // Preserve the existing memory and general path decisions.
        return None;
    }
    if ret >= 0 {
        super::direct::forget(ret as u64);
        super::pipe::forget(ret as u64);
        super::pipe::learn(ret as u64);
        // A read-write number is the receiving end with a sending end of its
        // own, as an O_RDWR FIFO's is.
        if let Some(sender) = rules::stream_sender_word(word)
            && let Err(errno) = super::fifo::pair(ret as u64, reopen(sender))
        {
            super::dispatch(NR_CLOSE, ret as u64, 0, 0, 0, 0, 0, true);
            return Some(errno);
        }
    }
    Some(ret)
}

fn answer(call: &Call, node: Node, ids: Ids<'_>) -> i64 {
    match call.nr {
        NR_READLINKAT => readlink(call, node, ids),
        NR_NEWFSTATAT | NR_STATX => stat(call, node, ids),
        NR_FACCESSAT | NR_FACCESSAT2 => access(call, node),
        _ => open(call, node, ids),
    }
}

/// The target of one of our links into `w`; an errno when it has none.
fn link_target(node: Node, ids: Ids<'_>, w: &mut Writer<'_>) -> Result<(), i64> {
    let fits = |r: Option<()>| r.ok_or(-ENOMEM);
    match node {
        Node::SelfLink => fits(w.number(u64::from(ids.leader))),
        Node::ThreadSelfLink => fits((|| {
            w.number(u64::from(ids.leader))?;
            w.bytes(b"/task/")?;
            w.number(u64::from(ids.caller))
        })()),
        Node::Exe(_) => {
            let (at, len) = super::own_image::kept().ok_or(-ENOENT)?;
            // SAFETY: the kept name, written once at the entry.
            let name = unsafe { core::slice::from_raw_parts(at as *const u8, len) };
            fits(w.bytes(name))
        }
        Node::FdLink(n, _) => fd_target(n, w),
        Node::PeerExe(n) => {
            let mut exe = [0u8; wire::MAX_DECLARATION_V1];
            let len = peer_exe(n, &mut exe)?;
            fits(w.bytes(&exe[..len]))
        }
        _ => Err(-EINVAL),
    }
}

/// The inode the Kernel reports for descriptor `n`.
fn inode_of(n: i32) -> u64 {
    let mut st = [0u8; 128];
    let ret = super::dispatch(
        NR_NEWFSTATAT,
        n as u64,
        (&raw const EMPTY) as u64,
        st.as_mut_ptr() as u64,
        AT_EMPTY_PATH,
        0,
        0,
        true,
    );
    if ret == 0 {
        u64::from_le_bytes(st[8..16].try_into().unwrap_or([0; 8]))
    } else {
        0
    }
}

static EMPTY: u8 = 0;

/// What `/proc/self/fd/<n>` reads as.
fn fd_target(n: i32, w: &mut Writer<'_>) -> Result<(), i64> {
    let fits = |r: Option<()>| r.ok_or(-ENOMEM);
    let number = n as u64;
    if super::eventfd::is_hidden(number) {
        return Err(-ENOENT);
    }
    // The libOS's own objects first.
    if super::eventfd::object_at(number).is_some() {
        let name = super::eventfd::link_at(number).ok_or(-ENOENT)?;
        return fits(rules::link_text(LinkTarget::Anon(name), w));
    }
    if let Some(word) = super::random::visible(super::clone::child(), number) {
        use linux_libos::random_device::*;
        let name: &[u8] = match (word >> 24 & 0x7f) as u8 {
            MINOR_NULL => b"/dev/null",
            MINOR_ZERO => b"/dev/zero",
            MINOR_RANDOM => b"/dev/random",
            MINOR_URANDOM => b"/dev/urandom",
            super::console::MINOR_CONSOLE => b"/dev/console",
            _ => return Err(-ENOENT),
        };
        return fits(w.bytes(name));
    }
    if let Some(end) = super::pty::end_at(number) {
        if end.is_master() {
            return fits(w.bytes(b"/dev/ptmx"));
        }
        return fits((|| {
            w.bytes(b"/dev/pts/")?;
            w.number(end.slot() as u64)
        })());
    }
    if matches!(
        super::pipe::kind(number),
        super::pipe::STREAM | super::pipe::SEQPACKET | super::pipe::DGRAM | super::pipe::BOUND
    ) {
        return fits(rules::link_text(
            LinkTarget::Inode(b"socket", inode_of(n)),
            w,
        ));
    }
    if super::pipe::kind(number) == super::pipe::INOTIFY {
        return fits(rules::link_text(LinkTarget::Anon(b"inotify"), w));
    }
    let mut name = [0u8; NAME_BUFFER];
    let ret = svc6(
        NR_SELF,
        wire::OP_FD_NAME_V1,
        number,
        name.as_mut_ptr() as u64,
        name.len() as u64,
        0,
        0,
    );
    let (class, len) = wire::split_fd_name(ret).ok_or(-ENOENT)?;
    let held = &name[..len.min(name.len())];
    let target = match class {
        wire::CLASS_FILE | wire::CLASS_DIR | wire::CLASS_CONTENT_FILE | wire::CLASS_CONTENT_DIR
            if !held.is_empty() =>
        {
            LinkTarget::Name(held)
        }
        wire::CLASS_MEMFD => LinkTarget::Memfd(held),
        other => rules::class_target(other, inode_of(n)).ok_or(-ENOENT)?,
    };
    fits(rules::link_text(target, w))
}

/// fchdir(fd) (claude-c1): the Kernel serves chdir by name only, so a
/// directory descriptor of the Kernel's filesystems is changed to by the
/// absolute name the Kernel holds for it (the same name its
/// `/proc/self/fd/<n>` link shows), with chdir's own checks; a descriptor
/// the Kernel describes as no directory is ENOTDIR, and a number it does not
/// hold is its EBADF (`rules::fchdir_route`). Any other descriptor (a
/// workspace one, one the libOS installed, a directory without a usable
/// name), and every descriptor after a chroot (the held name is not the
/// changed root's), keeps the Kernel's answer. A directory renamed after it
/// was opened is changed to by its old name.
pub(super) fn fchdir(fd: u64) -> i64 {
    if GONE.load(Ordering::Acquire) != 0 {
        return svc6(NR_FCHDIR, fd, 0, 0, 0, 0, 0);
    }
    if fd > i32::MAX as u64 {
        return -EBADF;
    }
    let mut name = [0u8; NAME_BUFFER + 1];
    let ret = svc6(
        NR_SELF,
        wire::OP_FD_NAME_V1,
        fd,
        name.as_mut_ptr() as u64,
        NAME_BUFFER as u64,
        0,
        0,
    );
    if ret == -EBADF {
        return ret;
    }
    match wire::split_fd_name(ret) {
        Some((class, len)) if len < NAME_BUFFER => match rules::fchdir_route(class, &name[..len]) {
            Fchdir::ByName => {
                name[len] = 0;
                svc6(NR_CHDIR, name.as_ptr() as u64, 0, 0, 0, 0, 0)
            }
            Fchdir::NotDir => -ENOTDIR,
            Fchdir::Kernel => svc6(NR_FCHDIR, fd, 0, 0, 0, 0, 0),
        },
        _ => svc6(NR_FCHDIR, fd, 0, 0, 0, 0, 0),
    }
}

fn readlink(call: &Call, node: Node, ids: Ids<'_>) -> i64 {
    let size = call.d as i32;
    if size <= 0 {
        return -EINVAL;
    }
    let mut buf = [0u8; NAME_BUFFER];
    let mut w = Writer::new(&mut buf);
    if let Err(errno) = link_target(node, ids, &mut w) {
        return errno;
    }
    let n = w.len.min(size as usize).min(wire::MAX_COPY_BYTES_V1);
    let ret = copy_out(call.c, &buf[..n]);
    if ret == 0 { n as i64 } else { ret }
}

/// newfstatat or statx of one of our nodes.
fn stat(call: &Call, node: Node, ids: Ids<'_>) -> i64 {
    let statx = call.nr == NR_STATX;
    let flags = if statx { call.c } else { call.d };
    if statx && !abi::linux_statx::valid_request(call.c as u32, call.d as u32) {
        return -EINVAL;
    }
    let follow = flags & AT_SYMLINK_NOFOLLOW == 0;
    match node {
        Node::Exe(_) if follow => {
            let Some((at, _)) = super::own_image::kept() else {
                return -ENOENT;
            };
            return call.again(AT_FDCWD, at);
        }
        Node::PeerExe(n) if follow => return peer_exe_again(call, n),
        Node::FdLink(n, _) if follow => {
            let Some(record) = fd_record(n) else {
                return -ENOENT;
            };
            let empty = (&raw const EMPTY) as u64;
            let ret = if statx {
                super::dispatch(
                    NR_STATX,
                    n as u64,
                    empty,
                    call.c | AT_EMPTY_PATH,
                    call.d,
                    call.e,
                    0,
                    true,
                )
            } else {
                super::dispatch(
                    NR_NEWFSTATAT,
                    n as u64,
                    empty,
                    call.c,
                    call.d | AT_EMPTY_PATH,
                    0,
                    0,
                    true,
                )
            };
            // The Kernel answers no stat by number of a pipe, socket, memfd
            // or anonymous object to restricted credentials, and of anything
            // but a workspace or proc descriptor in a changed root: the class
            // tells what Linux reports for it.
            let Some((mode, size)) =
                rules::class_stat(record.class, record.size).filter(|_| ret == -EACCES)
            else {
                return ret;
            };
            let st = rules::stat_bytes(mode, 1, size, 1);
            return if statx {
                copy_out(call.e, &abi::linux_statx::from_stat(&st))
            } else {
                copy_out(call.c, &st)
            };
        }
        _ => {}
    }
    let fd_flags = match node {
        Node::FdLink(n, _) | Node::FdinfoFile(n, _) => match fd_record(n) {
            Some(record) => record.flags,
            None => return -ENOENT,
        },
        Node::Peer(n) | Node::PeerFile(_, n) | Node::PeerExe(n) => match peer(n) {
            Ok(_) => 0,
            Err(errno) => return errno,
        },
        _ => 0,
    };
    let size = match node {
        Node::FdLink(..) => 64,
        Node::SelfLink | Node::ThreadSelfLink => {
            let mut buf = [0u8; 48];
            let mut w = Writer::new(&mut buf);
            if link_target(node, ids, &mut w).is_err() {
                return -ENOENT;
            }
            w.len as i64
        }
        _ => 0,
    };
    let mut path = [0u8; 96];
    let Some(len) = label_of(node, ids, &mut path) else {
        return -ENOMEM;
    };
    let st = rules::stat_bytes(
        rules::mode_of(node, fd_flags),
        rules::nlink_of(node, ids.tids.len()),
        size,
        abi::boot_view::path_inode(&path[..len]),
    );
    if statx {
        copy_out(call.e, &abi::linux_statx::from_stat(&st))
    } else {
        copy_out(call.c, &st)
    }
}

fn access(call: &Call, node: Node) -> i64 {
    let flags = if call.nr == NR_FACCESSAT2 { call.d } else { 0 };
    if call.c & !7 != 0 || flags & !(AT_SYMLINK_NOFOLLOW | AT_EACCESS) != 0 {
        return -EINVAL;
    }
    match node {
        Node::Exe(_) if flags & AT_SYMLINK_NOFOLLOW == 0 => {
            let Some((at, _)) = super::own_image::kept() else {
                return -ENOENT;
            };
            call.again(AT_FDCWD, at)
        }
        Node::PeerExe(n) if flags & AT_SYMLINK_NOFOLLOW == 0 => peer_exe_again(call, n),
        Node::Peer(n) | Node::PeerFile(_, n) | Node::PeerExe(n) => match peer(n) {
            Ok(_) => rules::access_of(rules::mode_of(node, 0), call.c),
            Err(errno) => errno,
        },
        Node::FdLink(n, _) | Node::FdinfoFile(n, _) => match fd_record(n) {
            Some(record) if matches!(node, Node::FdLink(..)) => {
                // The object's own access: writable only through a
                // descriptor opened for writing.
                if call.c & 2 != 0 && record.flags & 3 == 0 {
                    -EACCES
                } else {
                    0
                }
            }
            Some(_) => rules::access_of(rules::mode_of(node, 0), call.c),
            None => -ENOENT,
        },
        _ => rules::access_of(rules::mode_of(node, 0), call.c),
    }
}

fn open(call: &Call, node: Node, ids: Ids<'_>) -> i64 {
    let flags = call.c;
    if let Node::Exe(_) = node
        && call.follow_final()
    {
        return match super::own_image::kept() {
            Some((at, _)) => call.again(AT_FDCWD, at),
            None => -ENOENT,
        };
    }
    if let Node::PeerExe(n) = node
        && call.follow_final()
    {
        return peer_exe_again(call, n);
    }
    if node.is_link() {
        return -ELOOP;
    }
    if flags & u64::from(wire::O_DIRECTORY) != 0 && !node.is_dir() {
        return -ENOTDIR;
    }
    if flags & O_ACCMODE != 0 || flags & (O_CREAT | O_TRUNC) != 0 {
        return if node.is_dir() { -EISDIR } else { -EACCES };
    }
    let kept = flags & !O_NOCTTY;
    let mut label = [0u8; 96];
    let Some(_) = label_of(node, ids, &mut label) else {
        return -ENOMEM;
    };
    let mode = u64::from(rules::mode_of(node, 0) & 0o777);
    let dir = mode | wire::INSTALL_MODE_DIRECTORY_V1;
    match node {
        Node::MemInfo => {
            let facts = match super::clock::own_resources() {
                Ok(facts) => facts,
                Err(errno) => return errno,
            };
            let mut text = [0u8; 128];
            let mut w = Writer::new(&mut text);
            let (total, free) = (facts.user_pages_total, facts.user_pages_free);
            if rules::meminfo_text(total, free, &mut w).is_none() {
                return -ENOMEM;
            }
            let len = w.len;
            install(text.as_ptr() as u64, len, &label, kept, mode)
        }
        Node::File(kind, t) => {
            let at = match kind {
                FileKind::Cmdline => ARGS,
                FileKind::Environ => ENVS,
                FileKind::Maps => return maps(&label, kept, mode),
                FileKind::Status => {
                    let number = t.unwrap_or(ids.leader);
                    return peer_file(FileKind::Status, number, &label, kept, mode);
                }
                FileKind::Auxv => {
                    let start = VECTORS[AUXV].load(Ordering::Relaxed);
                    let end = VECTORS[AUXV + 1].load(Ordering::Relaxed);
                    return install(
                        start,
                        end.saturating_sub(start) as usize,
                        &label,
                        kept,
                        mode,
                    );
                }
            };
            strings(at, &label, kept, mode)
        }
        Node::FdinfoFile(n, _) => {
            let Some(record) = fd_record(n) else {
                return -ENOENT;
            };
            let mut text = [0u8; 128];
            let mut w = Writer::new(&mut text);
            if rules::fdinfo_text(record.position, record.flags, inode_of(n), &mut w).is_none() {
                return -ENOMEM;
            }
            let len = w.len;
            install(text.as_ptr() as u64, len, &label, kept, mode)
        }
        Node::Process(t) => {
            let mut entries = [0u8; 128];
            match rules::process_entries(t, &mut entries) {
                Some(len) => {
                    let fd = install(entries.as_ptr() as u64, len, &label, kept, dir);
                    if fd >= 0 {
                        DIRS.store(true, Ordering::Release);
                    }
                    fd
                }
                None => -ENOMEM,
            }
        }
        Node::Root => listing(&label, kept, dir, |out, mut at| {
            at = wire::encode_entry(out, at, wire::DT_LNK, b"self")?;
            at = wire::encode_entry(out, at, wire::DT_LNK, b"thread-self")?;
            at = wire::encode_entry(out, at, wire::DT_REG, b"meminfo")?;
            each_peer(|group| {
                at = rules::number_entry(out, at, wire::DT_DIR, u64::from(group))?;
                Some(())
            })?;
            Some(at)
        }),
        Node::Peer(n) => {
            if let Err(errno) = peer(n) {
                return errno;
            }
            let mut entries = [0u8; 64];
            match rules::peer_entries(&mut entries) {
                Some(len) => {
                    let fd = install(entries.as_ptr() as u64, len, &label, kept, dir);
                    if fd >= 0 {
                        DIRS.store(true, Ordering::Release);
                    }
                    fd
                }
                None => -ENOMEM,
            }
        }
        Node::PeerFile(kind, n) => peer_file(kind, n, &label, kept, mode),
        Node::Task => listing(&label, kept, dir, |out, mut at| {
            for &tid in ids.tids {
                at = rules::number_entry(out, at, wire::DT_DIR, u64::from(tid))?;
            }
            Some(at)
        }),
        Node::Fd(_) | Node::Fdinfo(_) => {
            let kind = if matches!(node, Node::Fd(_)) {
                wire::DT_LNK
            } else {
                wire::DT_REG
            };
            listing(&label, kept, dir, |out, mut at| {
                each_fd_from(0, |record| {
                    at = rules::number_entry(out, at, kind, record.number as u64)?;
                    Some(())
                })?;
                Some(at)
            })
        }
        _ => -ENOENT,
    }
}

/// A directory listing `.`, `..` and what `fill` appends, installed.
fn listing(
    label: &[u8],
    flags: u64,
    mode: u64,
    fill: impl FnOnce(&mut [u8], usize) -> Option<usize>,
) -> i64 {
    let Some(mut scratch) = Scratch::new(256 * 1024) else {
        return -ENOMEM;
    };
    let out = scratch.bytes();
    let Some(len) = rules::dot_entries(out).and_then(|at| fill(out, at)) else {
        return -ENOMEM;
    };
    let fd = install(out.as_ptr() as u64, len, label, flags, mode);
    if fd >= 0 {
        // Relative names through it are looked at from now on.
        DIRS.store(true, Ordering::Release);
    }
    fd
}

/// `cmdline` or `environ`: the vector's strings as they are now, in order.
fn strings(at: usize, label: &[u8], flags: u64, mode: u64) -> i64 {
    let vector = VECTORS[at].load(Ordering::Relaxed);
    let count = VECTORS[at + 1].load(Ordering::Relaxed) as usize;
    // SAFETY: the initial stack's vector and its strings, read up to each
    // NUL (a rewritten string is the application's own memory).
    let ptr = |i: usize| unsafe { ((vector + i as u64 * 8) as *const u64).read_volatile() };
    let byte = |a: u64| unsafe { (a as *const u8).read_volatile() };
    let mut len = 0usize;
    let counted = rules::each_string_byte(count, ptr, byte, MAX_STRING, |_| {
        len += 1;
        (len <= wire::MAX_INSTALL_BYTES_V1).then_some(())
    });
    if counted.is_none() || len == 0 {
        return install(0, 0, label, flags, mode);
    }
    let Some(mut scratch) = Scratch::new(len.next_multiple_of(4096)) else {
        return -ENOMEM;
    };
    let out = scratch.bytes();
    let mut w = Writer::new(out);
    // The strings may change between the passes: whatever fits is kept.
    let _ = rules::each_string_byte(count, ptr, byte, MAX_STRING, |b| w.bytes(&[b]));
    let len = w.len;
    install(out.as_ptr() as u64, len, label, flags, mode)
}

/// `maps`: one line per region of the caller's address space.
fn maps(label: &[u8], flags: u64, mode: u64) -> i64 {
    let Some(mut scratch) = Scratch::new(wire::MAX_INSTALL_BYTES_V1) else {
        return -ENOMEM;
    };
    let out = scratch.bytes();
    let mut w = Writer::new(out);
    let mut raw = [0u8; 32 * wire::REGION_RECORD_BYTES_V1];
    let mut from = 0u64;
    'regions: loop {
        let n = svc6(
            NR_SELF,
            wire::OP_REGIONS_V1,
            from,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if n < 0 {
            return n;
        }
        for chunk in raw
            .chunks_exact(wire::REGION_RECORD_BYTES_V1)
            .take(n as usize)
        {
            let Some(region) = wire::RegionRecordV1::from_bytes(chunk) else {
                return -ENOMEM;
            };
            if region.end <= from || rules::maps_line(&region, &mut w).is_none() {
                // Out of order, or past the reply's bound: stop here.
                break 'regions;
            }
            from = region.end;
        }
        if (n as usize) < 32 {
            break;
        }
    }
    let len = w.len;
    install(out.as_ptr() as u64, len, label, flags, mode)
}

/// Declare the image for others' `/proc` views (`abi::proc_self::DeclarationV1`):
/// its command name, the kept `AT_EXECFN`, then the argument and the
/// environment strings, whole strings only, as many as fit the Kernel's
/// bound. Built on the initial stack at the entry.
fn publish() {
    let mut buf = [0u8; wire::MAX_DECLARATION_V1];
    let head = wire::DECLARATION_HEADER_V1;
    let exe: &[u8] = match super::own_image::kept() {
        // SAFETY: the kept name, written once at the entry.
        Some((at, len)) => unsafe { core::slice::from_raw_parts(at as *const u8, len) },
        None => b"",
    };
    let mut argv0 = [0u8; 256];
    let argv0 = first_string(ARGS, &mut argv0);
    let comm = rules::command_name(exe, argv0);
    let exe = &exe[..exe.len().min(1024)];
    let (header, body) = buf.split_at_mut(head);
    let mut w = Writer::new(body);
    if w.bytes(comm).and_then(|()| w.bytes(exe)).is_none() {
        return;
    }
    let cmdline = vector_strings(ARGS, &mut w) - comm.len() - exe.len();
    let before = w.len;
    let environ = vector_strings(ENVS, &mut w) - before;
    if wire::DeclarationV1::header([comm.len(), exe.len(), cmdline, environ], header).is_none() {
        return;
    }
    let len = head + before + environ;
    retried(|| {
        svc6(
            NR_SELF,
            wire::OP_PUBLISH_V1,
            buf.as_ptr() as u64,
            len as u64,
            0,
            0,
            0,
        )
    });
}

/// Where the value of the initial environment's first entry that starts with
/// `prefix` (`NAME=`) is now: a string up to its NUL.
pub(super) fn environment(prefix: &[u8]) -> Option<u64> {
    let vector = VECTORS[ENVS].load(Ordering::Relaxed);
    let count = VECTORS[ENVS + 1].load(Ordering::Relaxed);
    (0..count)
        // SAFETY: the initial stack's vector.
        .map(|i| unsafe { ((vector + i * 8) as *const u64).read_volatile() })
        .take_while(|&at| at != 0)
        .find(|&at| {
            prefix.iter().enumerate().all(|(i, b)| {
                // SAFETY: its strings; the comparison ends at the NUL.
                *b == unsafe { ((at + i as u64) as *const u8).read_volatile() }
            })
        })
        .map(|at| at + prefix.len() as u64)
}

/// The first string of vector `at` (up to `out`'s length).
fn first_string(at: usize, out: &mut [u8; 256]) -> &[u8] {
    let vector = VECTORS[at].load(Ordering::Relaxed);
    if VECTORS[at + 1].load(Ordering::Relaxed) == 0 {
        return &out[..0];
    }
    // SAFETY: the initial stack's first pointer and its string, up to its NUL.
    let ptr = unsafe { (vector as *const u64).read_volatile() };
    let mut len = 0;
    while ptr != 0 && len < out.len() {
        let b = unsafe { ((ptr + len as u64) as *const u8).read_volatile() };
        if b == 0 {
            break;
        }
        out[len] = b;
        len += 1;
    }
    &out[..len]
}

/// The strings of vector `at` appended to `w`, whole strings only: `w`'s
/// length after them.
fn vector_strings(at: usize, w: &mut Writer<'_>) -> usize {
    let vector = VECTORS[at].load(Ordering::Relaxed);
    let count = VECTORS[at + 1].load(Ordering::Relaxed) as usize;
    // SAFETY: the initial stack's vector and its strings, up to each NUL.
    let ptr = |i: usize| unsafe { ((vector + i as u64 * 8) as *const u64).read_volatile() };
    let byte = |a: u64| unsafe { (a as *const u8).read_volatile() };
    let mut whole = w.len;
    let _ = rules::each_string_byte(count, ptr, byte, MAX_STRING, |b| {
        w.bytes(&[b])?;
        if b == 0 {
            whole = w.len;
        }
        Some(())
    });
    w.len = whole;
    whole
}

/// What the Kernel holds of process `number` the caller sees.
fn peer(number: u32) -> Result<wire::PeerRecordV1, i64> {
    let mut raw = [0u8; wire::PEER_RECORD_BYTES_V1];
    let ret = svc6(
        NR_SELF,
        wire::OP_PEER_V1,
        u64::from(number),
        wire::PEER_RECORD_V1,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
    );
    if ret < 0 {
        return Err(ret);
    }
    wire::PeerRecordV1::from_bytes(&raw).ok_or(-ENOENT)
}

/// The declaration of process `number` into `out`: its length.
fn declared(number: u32, out: &mut [u8; wire::MAX_DECLARATION_V1]) -> Result<usize, i64> {
    let ret = svc6(
        NR_SELF,
        wire::OP_PEER_V1,
        u64::from(number),
        wire::PEER_DECLARATION_V1,
        out.as_mut_ptr() as u64,
        out.len() as u64,
        0,
    );
    if ret < 0 {
        Err(ret)
    } else {
        Ok((ret as usize).min(out.len()))
    }
}

/// The executable name process `number` declared, NUL-terminated in `out`.
fn peer_exe(number: u32, out: &mut [u8; wire::MAX_DECLARATION_V1]) -> Result<usize, i64> {
    let len = declared(number, out)?;
    let parts = wire::DeclarationV1::parse(&out[..len]).unwrap_or_default();
    let (at, exe) = (
        parts.exe.as_ptr() as usize - out.as_ptr() as usize,
        parts.exe.len(),
    );
    // The header comes first, so the name ends before the buffer does.
    if exe == 0 {
        return Err(-ENOENT);
    }
    out.copy_within(at..at + exe, 0);
    out[exe] = 0;
    Ok(exe)
}

/// `status`, `cmdline` or `environ` of process `number`, installed.
fn peer_file(kind: FileKind, number: u32, label: &[u8], flags: u64, mode: u64) -> i64 {
    let record = match peer(number) {
        Ok(record) => record,
        Err(errno) => return errno,
    };
    let mut raw = [0u8; wire::MAX_DECLARATION_V1];
    let len = match declared(number, &mut raw) {
        Ok(len) => len,
        Err(errno) => return errno,
    };
    let parts = wire::DeclarationV1::parse(&raw[..len]).unwrap_or_default();
    let mut text = [0u8; 512];
    let bytes: &[u8] = match kind {
        FileKind::Environ => parts.environ,
        FileKind::Cmdline => parts.cmdline,
        _ => {
            let mut w = Writer::new(&mut text);
            if rules::status_text(&record, parts.comm, &mut w).is_none() {
                return -ENOMEM;
            }
            let len = w.len;
            &text[..len]
        }
    };
    install(bytes.as_ptr() as u64, bytes.len(), label, flags, mode)
}

/// Every thread group the caller sees, ascending (`PEER_LIST_V1`).
fn each_peer(mut f: impl FnMut(u32) -> Option<()>) -> Option<()> {
    let mut raw = [0u8; 64 * 4];
    let mut first = 0u64;
    loop {
        let n = svc6(
            NR_SELF,
            wire::OP_PEER_V1,
            first,
            wire::PEER_LIST_V1,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
        );
        if n < 0 {
            return None;
        }
        for chunk in raw.chunks_exact(4).take(n as usize) {
            let group = u32::from_le_bytes(chunk.try_into().ok()?);
            first = u64::from(group) + 1;
            f(group)?;
        }
        if (n as usize) < 64 {
            return Some(());
        }
    }
}

/// The same call on the executable process `number` declared.
fn peer_exe_again(call: &Call, number: u32) -> i64 {
    let mut exe = [0u8; wire::MAX_DECLARATION_V1];
    match peer_exe(number, &mut exe) {
        Ok(_) => call.again(AT_FDCWD, exe.as_ptr() as u64),
        Err(errno) => errno,
    }
}
