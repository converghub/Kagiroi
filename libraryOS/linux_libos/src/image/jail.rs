//! A changed root (stage 5c-2r; which name is what in
//! `linux_libos::jail`, tested on the host).
//!
//! The Kernel keeps whether the process's root was changed
//! (`OP_ROOT_V1`) and resolves no name for a jailed process; every name
//! call of one is answered here: getcwd, chdir, openat, faccessat,
//! faccessat2, newfstatat, statx and readlinkat of an absolute name, of a
//! relative one from the current directory, or through a descriptor of the
//! root's own directory. A relative name through another descriptor (a
//! `/proc` directory opened before, by `procself.rs`) and a descriptor's
//! empty name keep their own routes. chroot's name is checked here before
//! the Kernel's admission.
//!
//! A process asks the Kernel only once a chroot or a clone sharing the
//! filesystem context may have changed its root; once jailed it stays so
//! (fork children too). A vfork child shares this memory but not always the
//! context, so it asks for itself and records nothing. The current
//! directory is inside the root once chdir went there (Chromium's helper,
//! a vfork child sharing the context, does that for its parent).
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use abi::proc_self as wire;
use linux_libos::jail::{self as rules, Base, Name, Step, Walk};

use super::svc6;

const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const AT_FDCWD: u64 = -100i64 as u64;
const ENOENT: i64 = 2;
const ENOMEM: i64 = 12;
const EFAULT: i64 = 14;
const ENAMETOOLONG: i64 = 36;
/// Linux's PATH_MAX, the NUL included.
const PATH_MAX: usize = 4096;
/// chroot names checked here are short; a longer one names nothing ours.
const CHROOT_NAME: usize = 256;

/// No chroot nor a clone sharing the filesystem context happened here.
const FREE: u32 = 0;
/// One did: the Kernel is asked.
const MAYBE: u32 = 1;
/// The Kernel said the root was changed: for good.
const JAILED: u32 = 2;
static STATE: AtomicU32 = AtomicU32::new(FREE);
static CWD_INSIDE: AtomicBool = AtomicBool::new(false);

/// Before a chroot or a clone that may share the filesystem context.
pub(super) fn may_change() {
    let _ = STATE.compare_exchange(FREE, MAYBE, Ordering::AcqRel, Ordering::Acquire);
}

/// Device lookups must observe this caller, including a vfork child sharing
/// the parent's image. An unavailable answer cannot authorize a device.
pub(super) fn current_root() -> Option<bool> {
    match svc6(NR_SELF, wire::OP_ROOT_V1, 0, 0, 0, 0, 0) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub(super) fn jailed() -> bool {
    match STATE.load(Ordering::Acquire) {
        FREE => false,
        JAILED => true,
        _ => {
            let jailed = current_root() == Some(true);
            if jailed && super::clone::child().is_none() {
                STATE.store(JAILED, Ordering::Release);
            }
            jailed
        }
    }
}

/// SAFETY: `at` is the caller's name (a fault is the caller's).
unsafe fn byte(at: u64, i: usize) -> u8 {
    unsafe { ((at + i as u64) as *const u8).read_volatile() }
}

/// What the name at `at` is below the root, or a negated errno.
fn walk(at: u64) -> Result<Name, i64> {
    let mut walk = Walk::new();
    for i in 0..PATH_MAX {
        // SAFETY: the caller's name, up to its NUL.
        let b = unsafe { byte(at, i) };
        if b == 0 {
            return Ok(walk.finish());
        }
        walk.push(b);
    }
    Err(-ENAMETOOLONG)
}

/// Whether `dirfd` is a descriptor of the root's own directory.
fn holds_root(dirfd: u64) -> bool {
    let mut label = [0u8; 2];
    let ret = svc6(
        NR_SELF,
        wire::OP_FD_NAME_V1,
        dirfd,
        label.as_mut_ptr() as u64,
        label.len() as u64,
        0,
        0,
    );
    matches!(wire::split_fd_name(ret), Some((wire::CLASS_CONTENT_DIR, 1)))
        && label[..1] == *rules::ROOT_LABEL
}

/// The Kernel changes the root, or refuses to. Every name is the changed
/// root's from then on, so what answers names here stops before it is asked;
/// only a refusal by the Kernel has the names' connection asked for again.
fn change(name: u64) -> i64 {
    may_change();
    super::bootfs::give_up();
    super::procself::give_up();
    super::files::give_up();
    let ret = svc6(rules::NR_CHROOT, name, 0, 0, 0, 0, 0);
    if ret != 0 {
        super::files::after_credentials();
    }
    ret
}

/// chroot(name): the caller's own descriptor-information directory goes to
/// the Kernel's admission; any other name is ENOENT, checked here (stage
/// 5c-2r), and changes nothing. In a changed root the name is the root's.
pub(super) fn chroot(name: u64) -> i64 {
    if name < 0x1000 {
        return -EFAULT;
    }
    // Also a root that was changed before this image: the Kernel knows.
    if jailed() || current_root() == Some(true) {
        may_change();
        return match walk(name) {
            Ok(found) => match rules::decide(rules::NR_CHROOT, Base::Absolute, found, 0, 0) {
                Step::Admit => change(name),
                Step::Answer(ret) => ret,
                _ => -ENOENT,
            },
            Err(errno) => errno,
        };
    }
    let mut raw = [0u8; CHROOT_NAME];
    let mut len = 0;
    loop {
        if len == raw.len() {
            return -ENOENT;
        }
        // SAFETY: the caller's name, up to its NUL.
        let b = unsafe { byte(name, len) };
        if b == 0 {
            break;
        }
        raw[len] = b;
        len += 1;
    }
    let mut words = [0u32; 2];
    let leader = if svc6(
        NR_SELF,
        wire::OP_TASKS_V1,
        words.as_mut_ptr() as u64,
        words.len() as u64,
        0,
        0,
        0,
    ) >= 0
    {
        words[0]
    } else {
        0
    };
    if !rules::chroot_target(&raw[..len], leader) {
        return -ENOENT;
    }
    let ret = change(name);
    if ret == 0 {
        // chroot leaves the current directory where it was: outside.
        CWD_INSIDE.store(false, Ordering::Release);
    }
    ret
}

/// A name call of a jailed process (`rules::owns`), or `None` when the
/// process is not jailed or the name takes another route.
#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
    judged: bool,
) -> Option<i64> {
    if STATE.load(Ordering::Acquire) == FREE || !rules::owns(nr) || nr == rules::NR_CHROOT {
        return None;
    }
    if !jailed() {
        return None;
    }
    if nr == rules::NR_GETCWD {
        return Some(match rules::getcwd(CWD_INSIDE.load(Ordering::Acquire), b) {
            Ok(bytes) => match super::procself::copy_out(a, bytes) {
                0 => bytes.len() as i64,
                errno => errno,
            },
            Err(errno) => errno,
        });
    }
    let (dirfd, at) = if nr == rules::NR_CHDIR {
        (AT_FDCWD, a)
    } else {
        (a, b)
    };
    if at < 0x1000 {
        return Some(-EFAULT);
    }
    // SAFETY: the caller's name, its first byte.
    let first = unsafe { byte(at, 0) };
    let base = if first == 0 {
        // A descriptor's own empty name is the descriptor's (its stat's own
        // routes, or the Kernel's refusal).
        let empty_path = match nr {
            rules::NR_NEWFSTATAT | rules::NR_FACCESSAT2 => d & rules::AT_EMPTY_PATH != 0,
            rules::NR_STATX => c & rules::AT_EMPTY_PATH != 0,
            _ => false,
        };
        if empty_path {
            return None;
        }
        Base::Absolute
    } else if first == b'/' {
        Base::Absolute
    } else if dirfd as i32 == AT_FDCWD as i32 {
        Base::Cwd {
            inside: CWD_INSIDE.load(Ordering::Acquire),
        }
    } else if holds_root(dirfd) {
        Base::Root
    } else {
        return None;
    };
    let step = match walk(at) {
        Ok(name) => rules::decide(nr, base, name, c, d),
        Err(errno) => Step::Answer(errno),
    };
    if !judged && super::arm::rejudges() {
        // From a rewritten site: a filter judges the application's call first.
        return Some(super::patch::judged_call(nr, a, b, c, d, e, f));
    }
    Some(match step {
        Step::Answer(ret) => ret,
        Step::Stat => {
            let st = rules::root_stat();
            if nr == rules::NR_STATX {
                super::procself::copy_out(e, &abi::linux_statx::from_stat(&st))
            } else {
                super::procself::copy_out(c, &st)
            }
        }
        Step::Open(flags) => {
            let mut entries = [0u8; 8];
            match linux_libos::proc_self::dot_entries(&mut entries) {
                Some(len) => super::procself::install(
                    entries.as_ptr() as u64,
                    len,
                    rules::ROOT_LABEL,
                    flags,
                    u64::from(rules::ROOT_MODE) | wire::INSTALL_MODE_DIRECTORY_V1,
                ),
                None => -ENOMEM,
            }
        }
        Step::EnterRoot => {
            CWD_INSIDE.store(true, Ordering::Release);
            0
        }
        Step::Admit => -ENOENT,
    })
}
