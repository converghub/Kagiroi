//! exec in the libOS (stage exec-L2, design DESIGN-EXEC-1210 3 節).
//!
//! An execve or execveat finds its executable by name as the application's
//! openat finds it (the boot index, the files mount, a workspace, the
//! Kernel), follows `#!` lines (five rewrites, then ELOOP, as Linux), and
//! builds the new image itself in the Kernel's unpublished image of this
//! process (652's own form: BEGIN, APPLY, FINISH, ABORT) with the loader
//! core (`linux_libos::loader`): whole read-only and executable pages of a
//! boot archive file by reference (MapFd), large private zero areas on demand
//! (MapZero), the remaining pages filled and this image's libOS and vDSO
//! copied in. Then it leaves the hand-off note
//! (`eventfd::prepare_exec`) and asks the Kernel to swap to the new image
//! (221's fixed form; a swap that cannot be done at once is asked again).
//! An exec of a process with other threads goes on as Linux's does, alone and
//! as the group's leader (`alone`). Once it is, a failure ends the process:
//! no thread is left to return to.
//! Only a failed exec returns, its unpublished image discarded. Linux's
//! answers: the open's errors (ENOENT, ENOTDIR, ELOOP, ...), EACCES (not a
//! regular file, no execute permission, a set-id file), ENOEXEC, ELOOP past
//! five interpreters, E2BIG past a quarter of the new stack.
//!
//! The opens and reads are the libOS's own Linux calls: a Linux syscall
//! filter judges them, where Linux shows it only the execve (an intended
//! difference until a filtered caller's names get their own route).
//!
//! The one exec that gains a permission (DESIGN-EXEC-1210 10 節): a process
//! the Kernel marks as a network candidate (675's flags) does not build its
//! image when it can ask LinuxCompat to: it begins its image for the server
//! and asks on its exec-only connection; the server builds
//! and finishes it and endorses the browser's network service. The judgment
//! is LinuxCompat's and the Kernel's: this libOS only asks. A refusal, no
//! server, no connection (a filtered caller, a shared-root vfork child) or a
//! request too large for the slot: the libOS discards the image and builds its own,
//! which never becomes the Delegate.
//!
//! One work area serves the process: an exec waits for another's to
//! return. A vfork child runs in its parent's memory, and one whose exec
//! succeeds never returns to free the area: its parent does when the vfork
//! returns (`vfork_done`). A forked child's copy starts with it free
//! (`after_fork`).
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::image_replacement::{
    BEGIN_SERVER_BUILT_V1, INITIAL_STACK_MAP_RW_V1, INITIAL_STACK_PAGES_V1, MAX_OWN_LAZY_SPANS_V1,
    MAX_OWN_MAP_FD_COPY_BYTES_V1, OP_ABORT_V1, OP_APPLY_IMAGE_BATCH_V1, OP_BEGIN_V1, OP_COMMIT_V1,
    OP_FINISH_IMAGE_V1, OWN_MAP_FD_LAZY_END_V1, OWN_MAP_FD_LAZY_START_V1, SUCCESSION_FORM_V1,
    SWAP_FORM_V1, SWAP_RETRY_V1,
};
use abi::self_resource_facts::{
    SELF_FACT_NETWORK_CANDIDATE_V1, SELF_RESOURCE_FACTS_BYTES_V1, SelfResourceFactsV1,
};
use linux_libos::image_batch::{self as wire, Batch};
use linux_libos::loader::{self as lc, Elf, Errno, PAGE, PERM_R, PERM_W, PERM_X};

use super::clone::ChildView;
use super::refusal::{self, Site};
use super::{Global, eventfd, svc6};

pub(super) const NR_EXECVE: u64 = 221;
const NR_IMAGE: u64 = abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1 as u64;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const NR_SELF_FACTS: u64 = abi::syscall::SYS_EXO_SELF_RESOURCE_FACTS_V1 as u64;
const NR_GETCWD: u64 = 17;
const NR_OPENAT: u64 = 56;
const NR_CLOSE: u64 = 57;
const NR_PREAD64: u64 = 67;
const NR_FSTAT: u64 = 80;
const NR_GETRESUID: u64 = 148;
const NR_GETRESGID: u64 = 150;
const NR_GETGROUPS: u64 = 158;
const NR_EXIT_GROUP: u64 = 94;
const SIGKILL: u64 = 9;
const AT_FDCWD: u64 = -100i64 as u64;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
const AT_EMPTY_PATH: u64 = 0x1000;
const O_NONBLOCK: u64 = abi::boot_view::O_NONBLOCK as u64;
const O_NOFOLLOW: u64 = abi::boot_view::O_NOFOLLOW as u64;
const O_CLOEXEC: u64 = abi::boot_view::O_CLOEXEC as u64;
const EIO: Errno = 5;
const EACCES: Errno = 13;
const EFAULT: Errno = 14;
const EBUSY: Errno = 16;
const EINVAL: Errno = 22;
const ENAMETOOLONG: Errno = 36;
const ELOOP: Errno = 40;
const ENOENT: Errno = 2;
const ESTALE: Errno = abi::errno::ESTALE as Errno;
/// Linux's first-line buffer of a script (`BINPRM_BUF_SIZE`).
const HEAD: usize = 256;
/// Linux follows five interpreter rewrites, then ELOOP.
const SCRIPTS: usize = 5;
const PATH: usize = 4096;
/// The APPLY batch: four pages of bytes a call.
const BATCH: usize = 4 * wire::MAX_WRITE + wire::PREFIX;

struct Work {
    main: Elf,
    interp: Elf,
    /// Each script's first line, holding its interpreter and argument.
    heads: [[u8; HEAD]; SCRIPTS],
    /// AT_EXECFN: the executable's absolute name.
    exe: [u8; PATH],
    /// A name being opened (NUL-terminated), the dynamic linker's; then
    /// the script name Linux passes (`/dev/fd/N[/path]`).
    name: [u8; PATH],
    bounce: [u8; 4096],
    batch: [u8; BATCH],
}

static WORK: Global<Work> = Global::new(Work {
    main: Elf::new(),
    interp: Elf::new(),
    heads: [[0; HEAD]; SCRIPTS],
    exe: [0; PATH],
    name: [0; PATH],
    bounce: [0; 4096],
    batch: [0; BATCH],
});
/// The work area's holder: 0 none, `THREAD` a thread of this process, or
/// `CHILD` with the vfork entry of a child running in this memory.
static HOLDER: AtomicU32 = AtomicU32::new(0);
const THREAD: u32 = 1;
const CHILD: u32 = 1 << 16;

/// This image's own startup facts a new image starts with too.
static HWCAP: AtomicU64 = AtomicU64::new(0);
static MINSIGSTKSZ: AtomicU64 = AtomicU64::new(0);
static VDSO: AtomicU64 = AtomicU64::new(0);
static PLATFORM: Global<([u8; 32], usize)> = Global::new(([0; 32], 0));

unsafe extern "C" {
    static __libos_text_start: u8;
    static __libos_text_end: u8;
    static __libos_data_start: u8;
    static __libos_data_end: u8;
    static __libos_tramp_start: u8;
    static __libos_tramp_end: u8;
}

/// At the image's entry (one thread): the auxiliary values the next image
/// gets as this one did.
pub(super) fn keep_start(hwcap: u64, platform: u64, minsigstksz: u64, vdso: u64) {
    HWCAP.store(hwcap, Ordering::Relaxed);
    MINSIGSTKSZ.store(minsigstksz, Ordering::Relaxed);
    VDSO.store(vdso, Ordering::Relaxed);
    // SAFETY: one thread at entry; the loader's platform string (NUL ends it).
    let kept = unsafe { &mut *PLATFORM.get() };
    kept.1 = 0;
    if platform >= PAGE {
        for i in 0..kept.0.len() {
            let b = unsafe { ((platform + i as u64) as *const u8).read_volatile() };
            if b == 0 {
                kept.1 = i;
                break;
            }
            kept.0[i] = b;
        }
    }
}

fn hold(vfork: u32) {
    let holder = if vfork == 0 { THREAD } else { CHILD | vfork };
    while HOLDER
        .compare_exchange(0, holder, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        super::yield_hint();
    }
}

fn release() {
    HOLDER.store(0, Ordering::Release);
}

/// The parent of vfork entry `vfork` is back: a work area its child held
/// for an exec that succeeded is free again.
pub(super) fn vfork_done(vfork: u32) {
    let _ = HOLDER.compare_exchange(CHILD | vfork, 0, Ordering::AcqRel, Ordering::Relaxed);
}

/// A forked child's copy of memory: no execution of it holds the area.
pub(super) fn after_fork() {
    HOLDER.store(0, Ordering::Release);
}

/// A Linux call of the libOS's own, through this image's dispatch (the
/// boot index, the files mount, a workspace, a vfork child's view).
fn call(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    super::dispatch(nr, a, b, c, d, 0, 0, true)
}

fn image(op: u64, a: u64, b: u64) -> i64 {
    svc6(NR_IMAGE, op, 0, a, b, 0, 0)
}

/// The exec `nr` (execve: `a` path, `b` argv, `c` envp; execveat: `a`
/// dirfd, `b` path, `c` argv, `d` envp, `e` flags) of the calling thread
/// or vfork child. Only a failed exec returns.
pub(super) fn exec(
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    view: Option<ChildView>,
) -> i64 {
    let (dirfd, path, argv, envp, flags) = if nr == NR_EXECVE {
        (AT_FDCWD, a, b, c, 0)
    } else {
        (a, b, c, d, e)
    };
    if flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW) != 0 {
        return -EINVAL;
    }
    hold(view.map_or(0, |v| v.entry()));
    // A shared-root vfork child and a filtered caller have no connection to ask on.
    if view.is_none()
        && !eventfd::filtered()
        && candidate()
        && let Some(ret) = server_built(nr, path, argv, envp, flags)
    {
        release();
        return ret;
    }
    let begun = image(OP_BEGIN_V1, 0, 0);
    let begun = if begun == -EBUSY {
        // A stale image of this process (an exec that ended without its
        // ABORT): discarded, and one try again.
        image(OP_ABORT_V1, 0, 0);
        image(OP_BEGIN_V1, 0, 0)
    } else {
        begun
    };
    if begun < 0 {
        refusal::note(Site::ExecImage, OP_BEGIN_V1, begun, 0);
        release();
        return begun;
    }
    // SAFETY: HOLDER gives this caller the work area alone until released.
    let work = unsafe { &mut *WORK.get() };
    let mut opened = [None; 2];
    let mut stage = Site::ExecInput;
    let ret = build(
        work,
        &mut opened,
        &mut stage,
        dirfd,
        path,
        argv,
        envp,
        flags,
    );
    let ret = match ret {
        Ok((entry, sp)) => {
            let finished = image(OP_FINISH_IMAGE_V1, entry, sp);
            if finished < 0 {
                refusal::note(Site::ExecImage, OP_FINISH_IMAGE_V1, finished, 0);
                finished
            } else {
                swap(view)
            }
        }
        Err(errno) => {
            refusal::note(stage, 0, -errno, 0);
            -errno
        }
    };
    // Only a failed exec returns.
    image(OP_ABORT_V1, 0, 0);
    for fd in opened.into_iter().flatten() {
        call(NR_CLOSE, fd as u64, 0, 0, 0);
    }
    release();
    ret
}

/// Whether the Kernel marks this process as a candidate for the network
/// Delegate (675's flags).
fn candidate() -> bool {
    let mut raw = [0u8; SELF_RESOURCE_FACTS_BYTES_V1];
    let ret = svc6(
        NR_SELF_FACTS,
        raw.as_mut_ptr() as u64,
        SELF_RESOURCE_FACTS_BYTES_V1 as u64,
        0,
        0,
        0,
        0,
    );
    ret >= 0 && SelfResourceFactsV1::from_bytes(&raw).flags & SELF_FACT_NETWORK_CANDIDATE_V1 != 0
}

/// A candidate's exec of an absolute name: the image begun for the server,
/// asked for on the process's connection and swapped to. `None`: the server
/// did not build it, and the image is discarded (the caller builds its own).
fn server_built(nr: u64, path: u64, argv: u64, envp: u64, flags: u64) -> Option<i64> {
    let given = caller_str(path, PATH - 1, ENAMETOOLONG).ok()?;
    if (nr != NR_EXECVE && flags != 0) || !given.starts_with(b"/") {
        return None;
    }
    let mut begun = image(OP_BEGIN_V1, BEGIN_SERVER_BUILT_V1, 0);
    if begun == -EBUSY {
        // A stale image of this process: discarded, and one try again.
        image(OP_ABORT_V1, 0, 0);
        begun = image(OP_BEGIN_V1, BEGIN_SERVER_BUILT_V1, 0);
    }
    if begun <= 0 {
        return None;
    }
    let built = ask_build(begun as u64, given, argv, envp)
        == Some(abi::compat_connection::IMAGE_BUILD_ENDORSED_V1);
    let ret = built
        .then(|| swap_once(None))
        // EBUSY: other threads run, and only an image of the process's own
        // building goes on without them.
        .filter(|rc| ![ESTALE, EBUSY].contains(&-*rc));
    // Only a failed exec returns.
    image(OP_ABORT_V1, 0, 0);
    ret
}

/// The request that the server build this image (`ring::NAME_IMAGE_BUILD_V1`):
/// the BEGIN ticket, the name, argv and envp.
/// `None` when it does not fit one slot or nothing answered.
fn ask_build(ticket: u64, path: &[u8], argv: u64, envp: u64) -> Option<i64> {
    use abi::compat_connection as ring;
    let most = ring::SLOT_DATA_BYTES_V1 / 2;
    let (argv, envp) = (Caller::new(argv, most).ok()?, Caller::new(envp, most).ok()?);
    let mut strings = 0;
    for list in [&argv, &envp] {
        for i in 0..list.len() {
            strings += list.get(i).ok()?.len() + 1;
        }
    }
    if ring::image_build_bytes_v1(path.len(), strings) > ring::SLOT_DATA_BYTES_V1 {
        return None;
    }
    super::direct::ring_image_build(ticket, |window| {
        let (argc, envc) = (argv.len() as u32, envp.len() as u32);
        let Some(mut at) = ring::image_build_head_v1(window, ticket, path, argc, envc) else {
            return 0;
        };
        for list in [&argv, &envp] {
            for i in 0..list.len() {
                let Some(s) = list.get(i).ok().filter(|s| at + s.len() < window.len()) else {
                    return 0;
                };
                window[at..at + s.len()].copy_from_slice(s);
                window[at + s.len()] = 0;
                at += s.len() + 1;
            }
        }
        at
    })
}

/// The finished image's swap. Refused because other threads of the process
/// run, it is asked again without them. Returns only on failure.
fn swap(view: Option<ChildView>) -> i64 {
    let ret = swap_once(view);
    if ret != -EBUSY || view.is_some() || !alone() {
        return ret;
    }
    let ret = swap_once(view);
    // Linux too ends a process whose exec fails past this point.
    super::svc6(NR_EXIT_GROUP, 128 + SIGKILL, 0, 0, 0, 0, 0);
    ret
}

/// Ask that the calling thread go on alone, as the leader of its group. No
/// thread that ends may hold what the hand-off note reads, so those locks
/// are held here meanwhile.
fn alone() -> bool {
    eventfd::hold();
    super::epoll::hold();
    super::pty::hold();
    super::console::hold();
    let ret = super::svc6_raw(NR_EXECVE, 0, 0, SUCCESSION_FORM_V1, 0, 0, 0);
    super::console::free();
    super::pty::free();
    super::epoll::free();
    eventfd::free();
    ret == 0
}

/// The hand-off note, then 221's fixed form until it is not refused for a
/// moment. Returns only on failure.
fn swap_once(view: Option<ChildView>) -> i64 {
    let staged = match eventfd::prepare_exec(view) {
        Ok(staged) => staged,
        Err(errno) => return errno,
    };
    let ret = loop {
        let ret = super::svc6_raw(NR_EXECVE, 0, 0, SWAP_FORM_V1, 0, 0, 0);
        if ret != SWAP_RETRY_V1 {
            break ret;
        }
        super::yield_hint();
    };
    refusal::note(Site::ExecImage, OP_COMMIT_V1, ret, 0);
    if staged {
        eventfd::exec_failed(view);
    }
    ret
}

/// An opened executable: its descriptor (when the libOS opened it), length,
/// and whether it is a boot archive file the Kernel maps by reference.
#[derive(Clone, Copy)]
struct Opened {
    fd: i64,
    len: u64,
    boot: bool,
    bound: Option<super::direct::ExecRead>,
}

impl lc::File for Opened {
    fn len(&self) -> u64 {
        self.len
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Errno> {
        let mut done = 0;
        while done < out.len() {
            let buf = out[done..].as_mut_ptr() as u64;
            let len = (out.len() - done) as u64;
            let at = offset + done as u64;
            let n = self
                .bound
                .and_then(|file| file.call(NR_PREAD64, buf, len, at))
                .unwrap_or_else(|| call(NR_PREAD64, self.fd as u64, buf, len, at));
            if n <= 0 {
                return Err(if n < 0 { -n } else { EIO });
            }
            done += n as usize;
        }
        Ok(())
    }
}

/// Opens `name` (NUL-terminated) at `dirfd` into `slot` (closing the
/// file it held) and checks it may be run.
fn open(dirfd: u64, name: u64, nofollow: bool, slot: &mut Option<i64>) -> Result<Opened, Errno> {
    let flags = O_CLOEXEC | O_NONBLOCK | if nofollow { O_NOFOLLOW } else { 0 };
    let fd = call(NR_OPENAT, dirfd, name, flags, 0);
    if fd < 0 {
        return Err(-fd);
    }
    if let Some(old) = slot.replace(fd) {
        call(NR_CLOSE, old as u64, 0, 0, 0);
    }
    examine(fd)
}

/// A regular file this caller may execute, never set-id (EACCES).
fn examine(fd: i64) -> Result<Opened, Errno> {
    let mut st = [0u8; 128];
    let buf = st.as_mut_ptr() as u64;
    let mut ret = call(NR_FSTAT, fd as u64, buf, 0, 0);
    let mut bound = None;
    // A vfork child bound this file in its own table, not in its
    // parent's libOS cache. Only the matching live binding may replace
    // the ordinary descriptor path's ESTALE.
    if ret == -linux_libos::descriptor::ESTALE && super::clone::child().is_some() {
        bound = super::direct::ExecRead::existing(fd as u64);
        if let Some(status) = bound.and_then(|file| file.call(NR_FSTAT, buf, 0, 0)) {
            ret = status;
        }
    }
    if ret < 0 {
        return Err(-ret);
    }
    let word = |at: usize| u32::from_le_bytes(st[at..at + 4].try_into().unwrap());
    let (mode, uid, gid) = (word(16), word(24), word(28));
    let len = u64::from_le_bytes(st[48..56].try_into().unwrap());
    if mode & 0o170000 != 0o100000 || mode & 0o6000 != 0 || !may_execute(mode, uid, gid) {
        return Err(EACCES);
    }
    Ok(Opened {
        fd,
        len,
        boot: bound.is_none() && boot_file(fd),
        bound,
    })
}

/// The execute permission as Linux checks it for the effective ids: any
/// execute bit for root, else the owner's, a group's or the others' bit.
fn may_execute(mode: u32, uid: u32, gid: u32) -> bool {
    let mut ids = [0u32; 3];
    let p = ids.as_mut_ptr() as u64;
    if call(NR_GETRESUID, p, p + 4, p + 8, 0) < 0 {
        return false;
    }
    let euid = ids[1];
    if euid == 0 {
        return mode & 0o111 != 0;
    }
    if euid == uid {
        return mode & 0o100 != 0;
    }
    if call(NR_GETRESGID, p, p + 4, p + 8, 0) < 0 {
        return false;
    }
    let mut groups = [0u32; 64];
    let n = call(NR_GETGROUPS, 64, groups.as_mut_ptr() as u64, 0, 0).max(0) as usize;
    if ids[1] == gid || groups[..n.min(64)].contains(&gid) {
        return mode & 0o010 != 0;
    }
    mode & 0o001 != 0
}

/// A file of the boot archive (the Kernel's regular file with a boot inode):
/// its read-only and executable pages are taken by reference.
fn boot_file(fd: i64) -> bool {
    use abi::proc_self as fds;
    let mut raw = [0u8; fds::FD_RECORD_BYTES_V1];
    let n = svc6(
        NR_SELF,
        fds::OP_FDS_V1,
        fd as u64,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
        0,
    );
    n == 1
        && fds::FdRecordV1::from_bytes(&raw)
            .is_some_and(|r| r.number as i64 == fd && r.class == fds::CLASS_FILE && r.inode != 0)
}

/// Reads the head of `file` into `head`; its length.
fn head_of(file: &mut Opened, head: &mut [u8; HEAD]) -> Result<usize, Errno> {
    let n = (file.len as usize).min(HEAD);
    lc::File::read(file, 0, &mut head[..n])?;
    Ok(n)
}

/// A NUL-terminated copy of `name` in `out`, as an address.
fn c_name(name: &[u8], out: &mut [u8; PATH]) -> Result<u64, Errno> {
    if name.len() >= PATH {
        return Err(ENAMETOOLONG);
    }
    out[..name.len()].copy_from_slice(name);
    out[name.len()] = 0;
    Ok(out.as_ptr() as u64)
}

/// The caller's NUL-terminated string at `at` (a fault is the caller's),
/// at most `max` bytes before the NUL, else `too_long`.
fn caller_str(at: u64, max: usize, too_long: Errno) -> Result<&'static [u8], Errno> {
    if at < PAGE {
        return Err(EFAULT);
    }
    let mut n = 0;
    // SAFETY: the caller's string; no byte past its NUL or `max` is read.
    while unsafe { ((at + n as u64) as *const u8).read_volatile() } != 0 {
        n += 1;
        if n > max {
            return Err(too_long);
        }
    }
    // SAFETY: as above, the bytes just read.
    Ok(unsafe { core::slice::from_raw_parts(at as *const u8, n) })
}

/// The caller's argv or envp (null: none): its strings from `skip`.
struct Caller {
    at: u64,
    count: usize,
    skip: usize,
}

impl Caller {
    /// Counts the caller's pointers up to its NULL; E2BIG past `most`.
    fn new(at: u64, most: usize) -> Result<Self, Errno> {
        let mut count = 0;
        if at != 0 {
            // SAFETY: the caller's array (a fault is the caller's).
            while unsafe { ((at + 8 * count as u64) as *const u64).read_volatile() } != 0 {
                count += 1;
                if count > most {
                    return Err(lc::E2BIG);
                }
            }
        }
        Ok(Self { at, count, skip: 0 })
    }
    fn get(&self, index: usize) -> Result<&'static [u8], Errno> {
        // SAFETY: an entry the count covered.
        let p =
            unsafe { ((self.at + 8 * (index + self.skip) as u64) as *const u64).read_volatile() };
        caller_str(p, lc::MAX_ARG_STRLEN - 1, lc::E2BIG)
    }
    fn len(&self) -> usize {
        self.count - self.skip
    }
}

impl lc::Strings for Caller {
    fn count(&self) -> Result<usize, Errno> {
        Ok(self.len())
    }
    fn get(&self, index: usize) -> Result<&[u8], Errno> {
        Caller::get(self, index)
    }
}

/// argv: the interpreters' words of each script (the last script's first),
/// the script's name as given, then the caller's argv after its first.
struct Argv<'a> {
    prefix: [&'a [u8]; 2 * SCRIPTS + 1],
    prefixed: usize,
    caller: Caller,
}

impl lc::Strings for Argv<'_> {
    fn count(&self) -> Result<usize, Errno> {
        Ok(self.prefixed + self.caller.len())
    }
    fn get(&self, index: usize) -> Result<&[u8], Errno> {
        if index < self.prefixed {
            Ok(self.prefix[index])
        } else {
            self.caller.get(index - self.prefixed)
        }
    }
}

/// The libOS's own image (`Batch` into 652's own APPLY), with the files of
/// the executable and its dynamic linker that are taken by reference.
struct Own<'a> {
    batch: Batch<'a>,
    files: [Option<i64>; 2],
    /// File and zero spans the Kernel keeps for this image.
    lazy: usize,
}

impl Own<'_> {
    fn flush(&mut self) -> Result<(), Errno> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let bytes = self.batch.bytes();
        let ret = image(
            OP_APPLY_IMAGE_BATCH_V1,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
        );
        self.batch.reset();
        if ret < 0 {
            refusal::note(Site::ExecImage, OP_APPLY_IMAGE_BATCH_V1, ret, 0);
            return Err(-ret);
        }
        Ok(())
    }
    fn push(&mut self, mut add: impl FnMut(&mut Batch<'_>) -> bool) -> Result<(), Errno> {
        if add(&mut self.batch) {
            return Ok(());
        }
        self.flush()?;
        if add(&mut self.batch) {
            Ok(())
        } else {
            Err(EIO)
        }
    }
}

impl lc::Image for Own<'_> {
    fn map(&mut self, page: u64, perm: u32) -> Result<(), Errno> {
        self.push(|b| b.map(page, perm))
    }
    fn map_stack(&mut self, page: u64) -> Result<(), Errno> {
        self.push(|b| b.map(page, INITIAL_STACK_MAP_RW_V1))
    }
    fn map_zero(&mut self, pages: core::ops::Range<u64>) -> Result<bool, Errno> {
        let len = pages.end.checked_sub(pages.start).ok_or(EIO)?;
        if !abi::image_replacement::own_zero_range_v1(pages.start, len) {
            return Err(EIO);
        }
        if self.lazy >= MAX_OWN_LAZY_SPANS_V1 {
            return Ok(false);
        }
        self.push(|b| b.map_zero(pages.start, len))?;
        self.lazy += 1;
        Ok(true)
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Errno> {
        let mut done = 0;
        while done < bytes.len() {
            let at = address + done as u64;
            let n = (bytes.len() - done)
                .min(wire::MAX_WRITE)
                .min(PAGE as usize - (at % PAGE) as usize);
            let part = &bytes[done..done + n];
            self.push(|b| b.write(at, part))?;
            done += n;
        }
        Ok(())
    }
    fn map_file(
        &mut self,
        which: lc::Which,
        offset: u64,
        pages: core::ops::Range<u64>,
        perm: u32,
    ) -> Result<bool, Errno> {
        let Some(fd) = self.files[usize::from(which == lc::Which::Interp)] else {
            return Ok(false);
        };
        // The one place the libOS issues MapFd: a reference inside the
        // window while references remain, else spans of at most a MiB.
        let lazy = OWN_MAP_FD_LAZY_START_V1 <= pages.start
            && pages.end <= OWN_MAP_FD_LAZY_END_V1
            && self.lazy < MAX_OWN_LAZY_SPANS_V1;
        let most = if lazy {
            pages.end - pages.start
        } else {
            MAX_OWN_MAP_FD_COPY_BYTES_V1
        };
        if lazy {
            self.lazy += 1;
        }
        let mut at = pages.start;
        while at < pages.end {
            let len = (pages.end - at).min(most);
            let from = offset + (at - pages.start);
            self.push(|b| b.map_fd(at, perm, fd as i32, from, len))?;
            at += len;
        }
        Ok(true)
    }
}

/// The caller's real and effective ids: uid, euid, gid, egid.
fn credentials() -> [u32; 4] {
    let (mut u, mut g) = ([0u32; 3], [0u32; 3]);
    let (pu, pg) = (u.as_mut_ptr() as u64, g.as_mut_ptr() as u64);
    call(NR_GETRESUID, pu, pu + 4, pu + 8, 0);
    call(NR_GETRESGID, pg, pg + 4, pg + 8, 0);
    [u[0], u[1], g[0], g[1]]
}

/// The name the Kernel recorded for descriptor `fd`, in `out`; its length.
fn fd_name(fd: u64, out: &mut [u8; PATH]) -> Option<usize> {
    let ret = svc6(
        NR_SELF,
        abi::proc_self::OP_FD_NAME_V1,
        fd,
        out.as_mut_ptr() as u64,
        PATH as u64,
        0,
        0,
    );
    let len =
        (ret >= 0).then_some(ret as usize & ((1 << abi::proc_self::FD_NAME_CLASS_SHIFT_V1) - 1))?;
    (len != 0 && len < PATH && out[0] == b'/').then_some(len)
}

/// Appends the decimal `n` at `out[at..]`; the end.
fn decimal(mut n: u64, out: &mut [u8], at: usize) -> Option<usize> {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let end = at.checked_add(digits.len() - i)?;
    out.get_mut(at..end)?.copy_from_slice(&digits[i..]);
    Some(end)
}

/// The script name Linux passes (`bprm->filename`): the path as given, or
/// `/dev/fd/N` and `/dev/fd/N/path` for a descriptor's.
fn script_name<'a>(
    dirfd: u64,
    given: &'a [u8],
    out: &'a mut [u8; PATH],
) -> Result<&'a [u8], Errno> {
    if dirfd == AT_FDCWD || given.starts_with(b"/") {
        return Ok(given);
    }
    out[..8].copy_from_slice(b"/dev/fd/");
    let mut end = decimal(dirfd as u32 as u64, out, 8).ok_or(ENAMETOOLONG)?;
    if !given.is_empty() {
        let tail = end + 1 + given.len();
        if tail >= PATH {
            return Err(ENAMETOOLONG);
        }
        out[end] = b'/';
        out[end + 1..tail].copy_from_slice(given);
        end = tail;
    }
    Ok(&out[..end])
}

/// The absolute, lexical form of `name` at `dirfd` (`empty`: the
/// descriptor's own name) in `out`, NUL-terminated; its length. `scratch`
/// holds the base.
fn absolute(
    dirfd: u64,
    name: &[u8],
    empty: bool,
    out: &mut [u8; PATH],
    scratch: &mut [u8; PATH],
) -> Result<usize, Errno> {
    let base_len = if empty || (!name.starts_with(b"/") && dirfd != AT_FDCWD) {
        match fd_name(dirfd, scratch) {
            Some(len) => len,
            None => {
                scratch[..8].copy_from_slice(b"/dev/fd/");
                decimal(dirfd as u32 as u64, scratch, 8).ok_or(ENAMETOOLONG)?
            }
        }
    } else if name.starts_with(b"/") {
        scratch[0] = b'/';
        1
    } else {
        let n = call(NR_GETCWD, scratch.as_mut_ptr() as u64, PATH as u64, 0, 0);
        if n <= 1 {
            return Err(if n < 0 { -n } else { EIO });
        }
        n as usize - 1
    };
    let (base, rest) = scratch.split_at(base_len);
    let _ = rest;
    let name = if empty { b"" as &[u8] } else { name };
    let len =
        linux_libos::files_name::normalize(base, name, &mut out[..PATH - 1]).ok_or(ENAMETOOLONG)?;
    out[len] = 0;
    Ok(len)
}

/// This image's libOS and vDSO in the new image: the text read-execute,
/// the data and bss zero but the configuration of an image entered by exec,
/// the trampolines' range empty, the vDSO page as this one's.
fn carry_libos(own: &mut Own<'_>, vdso: Option<u64>) -> Result<(), Errno> {
    let range = |a: &u8, b: &u8| (a as *const u8 as u64)..(b as *const u8 as u64);
    // SAFETY: the linker's bounds of this image's segments.
    let (text, data, tramp) = unsafe {
        (
            range(&__libos_text_start, &__libos_text_end),
            range(&__libos_data_start, &__libos_data_end),
            range(&__libos_tramp_start, &__libos_tramp_end),
        )
    };
    let mut copy = |page: u64, perm: u32| -> Result<(), Errno> {
        lc::Image::map(own, page, perm)?;
        // SAFETY: a mapped, readable page of this image that nothing writes.
        let bytes = unsafe { core::slice::from_raw_parts(page as *const u8, PAGE as usize) };
        lc::Image::write(own, page, bytes)
    };
    for page in text.step_by(PAGE as usize) {
        copy(page, PERM_R | PERM_X)?;
    }
    if let Some(at) = vdso {
        copy(at, PERM_R | PERM_X)?;
    }
    for page in data.clone().step_by(PAGE as usize) {
        lc::Image::map(own, page, PERM_R | PERM_W)?;
    }
    let flags = linux_libos::LIBOS_FLAG_ACTIVE_V1
        | linux_libos::LIBOS_FLAG_PATCH_V1
        | linux_libos::LIBOS_FLAG_EXEC_V1;
    lc::Image::write(
        own,
        data.start,
        &linux_libos::LibosConfigV1::new(flags).to_bytes(),
    )?;
    if let Some((at, bytes)) = super::recipe::exec_interval() {
        if at < data.start
            || at
                .checked_add(bytes.len() as u64)
                .is_none_or(|end| end > data.end)
        {
            return Err(EIO);
        }
        lc::Image::write(own, at, &bytes)?;
    }
    for page in tramp.step_by(PAGE as usize) {
        lc::Image::map(own, page, PERM_R | PERM_W | PERM_X)?;
    }
    Ok(())
}

/// Finds, checks and loads the executable and builds the new image: its
/// entry and initial stack pointer. `stage` is what it was doing when it
/// failed.
#[allow(clippy::too_many_arguments)]
fn build(
    work: &mut Work,
    opened: &mut [Option<i64>; 2],
    stage: &mut Site,
    dirfd: u64,
    path: u64,
    argv: u64,
    envp: u64,
    flags: u64,
) -> Result<(u64, u64), Errno> {
    let given = caller_str(path, PATH - 1, ENAMETOOLONG)?;
    let empty = given.is_empty();
    if empty && flags & AT_EMPTY_PATH == 0 {
        return Err(ENOENT);
    }
    // The executable: fexecve's descriptor itself, else the name.
    *stage = Site::ExecOpen;
    let mut file = if empty {
        examine(dirfd as i64)?
    } else {
        open(
            dirfd,
            path,
            flags & AT_SYMLINK_NOFOLLOW != 0,
            &mut opened[0],
        )?
    };
    // `#!`: the interpreter runs the script (Linux: five rewrites, then ELOOP).
    let mut levels = 0;
    loop {
        *stage = Site::ExecRead;
        let probe: &mut [u8; HEAD] = (&mut work.bounce[..HEAD]).try_into().unwrap();
        let n = head_of(&mut file, probe)?;
        if !probe[..n].starts_with(b"#!") {
            break;
        }
        if levels == SCRIPTS {
            return Err(ELOOP);
        }
        work.heads[levels] = [0; HEAD];
        work.heads[levels][..n].copy_from_slice(&probe[..n]);
        let (name, _) =
            linux_libos::files_name::interpreter(&work.heads[levels][..n]).ok_or(lc::ENOEXEC)?;
        let at = c_name(name, &mut work.name)?;
        *stage = Site::ExecOpen;
        file = open(AT_FDCWD, at, false, &mut opened[0])?;
        levels += 1;
    }
    let mut main_file = file;
    work.main.read(&mut main_file)?;
    // The executable's absolute name (AT_EXECFN, the image's own name).
    let exe_len = if levels == 0 {
        absolute(dirfd, given, empty, &mut work.exe, &mut work.name)?
    } else {
        let (name, _) =
            linux_libos::files_name::interpreter(&work.heads[levels - 1]).ok_or(lc::ENOEXEC)?;
        absolute(AT_FDCWD, name, false, &mut work.exe, &mut work.name)?
    };
    // The dynamic linker (its name is left NUL-terminated in `name`).
    let mut interp_file = None;
    if work
        .main
        .interpreter(&mut main_file, &mut work.name)?
        .is_some()
    {
        *stage = Site::ExecOpen;
        let mut f = open(AT_FDCWD, work.name.as_ptr() as u64, false, &mut opened[1])?;
        *stage = Site::ExecRead;
        work.interp.read(&mut f)?;
        interp_file = Some(f);
    }
    *stage = Site::ExecInput;
    let room = (lc::startup_room(INITIAL_STACK_PAGES_V1 as u64 * PAGE) / 8) as usize;
    let mut args = Argv {
        prefix: [b""; 2 * SCRIPTS + 1],
        prefixed: 0,
        caller: Caller::new(argv, room)?,
    };
    let script = script_name(dirfd, given, &mut work.name)?;
    for level in (0..levels).rev() {
        let (name, arg) =
            linux_libos::files_name::interpreter(&work.heads[level]).ok_or(lc::ENOEXEC)?;
        args.prefix[args.prefixed] = name;
        args.prefixed += 1;
        if let Some(arg) = arg {
            args.prefix[args.prefixed] = arg;
            args.prefixed += 1;
        }
    }
    if levels != 0 {
        args.prefix[args.prefixed] = script;
        args.prefixed += 1;
        args.caller.skip = args.caller.count.min(1);
    }
    let envp = Caller::new(envp, room)?;
    *stage = Site::ExecLoad;
    let ids = credentials();
    // SAFETY: written once at entry.
    let platform = unsafe { &*PLATFORM.get() };
    let mut random = [0u8; 16];
    if svc6(NR_RANDOM_BYTES, random.as_mut_ptr() as u64, 16, 0, 0, 0, 0) < 0 {
        return Err(EIO);
    }
    let start_args = lc::Args {
        argv: &args,
        envp: &envp,
        execfn: &work.exe[..exe_len],
        aux: lc::Aux {
            uid: ids[0],
            euid: ids[1],
            gid: ids[2],
            egid: ids[3],
            hwcap: HWCAP.load(Ordering::Relaxed),
            platform: (platform.1 != 0).then(|| &platform.0[..platform.1]),
            minsigstksz: Some(MINSIGSTKSZ.load(Ordering::Relaxed)).filter(|v| *v != 0),
        },
        random,
    };
    let stack = lc::Stack::new(lc::STACK_TOP, INITIAL_STACK_PAGES_V1 as u64).ok_or(EIO)?;
    let vdso = VDSO.load(Ordering::Relaxed);
    let libos = linux_libos::LINUX_LIBOS_BASE_V1..linux_libos::LINUX_LIBOS_LIMIT_V1;
    let plan = lc::plan(
        &work.main,
        interp_file.is_some().then_some(&work.interp),
        stack,
        (vdso != 0).then_some(vdso),
        &[libos],
        &start_args,
    )?;
    let mut own = Own {
        batch: Batch::new(&mut work.batch).ok_or(EIO)?,
        files: [
            main_file.boot.then_some(main_file.fd),
            interp_file.filter(|f| f.boot).map(|f| f.fd),
        ],
        lazy: 0,
    };
    lc::load_segments(
        &mut own,
        lc::Which::Main,
        &work.main,
        &mut main_file,
        &plan.main,
        &mut work.bounce,
    )?;
    if let (Some(mut f), Some(placed)) = (interp_file, plan.interp.as_ref()) {
        lc::load_segments(
            &mut own,
            lc::Which::Interp,
            &work.interp,
            &mut f,
            placed,
            &mut work.bounce,
        )?;
    }
    carry_libos(&mut own, plan.vdso)?;
    lc::build_stack(&mut own, &plan, &start_args)?;
    own.flush()?;
    // SAFETY: the linker's start of this image: its entry.
    Ok((unsafe { &__libos_text_start as *const u8 as u64 }, plan.sp))
}
