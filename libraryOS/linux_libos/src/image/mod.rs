//! Runtime of the image: entry, redirect registration, call-site rewriting.
//!
//! eventfds (`eventfd.rs`), `/dev/random`, `/dev/urandom` (`random.rs`),
//! pseudo-terminals (`pty.rs`) are the libOS's, carried across exec by a
//! hand-off note; pipes and AF_UNIX pairs are the Kernel's channels with
//! their Linux meaning here (`pipe.rs`, `unix.rs`); epoll sets are the
//! libOS's, and epoll (epoll_pwait2 as epoll_pwait), ppoll and pselect6 wait
//! on the eventfds and the Kernel's descriptors (`epoll.rs`),
//! armed and waited for on the WaitSet (`arm.rs`); every
//! clone goes through the libOS so a vfork child leaves its parent's tables
//! alone (`clone.rs`); the fd operations of a workspace descriptor bound
//! right after its open, or adopted when inherited or received, may go
//! over the compatibility connection (`direct.rs`); uname, gettimeofday,
//! the resource limits other than RLIMIT_DATA and getrusage are answered here
//! (`values.rs`), and so are futex over the Kernel's wait, wake and
//! compare-and-requeue (`futex.rs`), clock_gettime and clock_getres over the
//! Kernel's clock facts (`clock.rs`, stage M), statfs, fstatfs and FIONBIO
//! (`fdvalues.rs`), inotify over a channel to LinuxCompat (`inotify.rs`), the
//! reads of the caller's credentials (`ids.rs`),
//! sched_yield, sched_setaffinity, getcpu, the scheduler
//! attributes and getrandom (stage C1), sync, flock and the thread names of
//! prctl (stage C2); rseq and the robust list are recorded
//! per thread (`thread_state.rs`); the dispositions and the alternate stack
//! are the libOS's, and a signal with a handler enters the handler through
//! the libOS's frame (`signal.rs`); boot names of a process with restricted
//! credentials are resolved in the read-only boot index (`bootfs.rs`);
//! execve of `/proc/self/exe` uses the running image's own path
//! (`own_image.rs`); the first refusal of a failed call may be written to a
//! file (`refusal.rs`); every name of a process in a changed root (an empty
//! directory) and chroot's own name are answered here (`jail.rs`); the
//! names of the process's own `/proc` are answered here (`procself.rs`), and fchdir changes to a directory descriptor's held
//! name; the extended-attribute reads find the file as a stat does and find
//! no attribute (`xattr.rs`); preadv2 and pwritev2 without flags are the
//! plain vector calls; wait4
//! and waitid take the Kernel's terminal records of the caller's own children
//! and wait on the WaitSet (`wait.rs`); every other selected call is passed to
//! the Kernel. A transfer the Kernel answers `WOULD_BLOCK_V1` (a descriptor in
//! blocking mode) is waited for here, and an EPIPE of a write or a send raises
//! SIGPIPE (`blocking.rs`, stage 4b-3). AF_INET and AF_INET6 sockets are the
//! libOS's, over the process's network connection to NetworkOS (`inet.rs`,
//! stage B4-2d).
use core::arch::global_asm;
use core::cell::UnsafeCell;

use abi::svc_redirect::{
    SVC_REDIRECT_CONFIG_VERSION_V1, SVC_REDIRECT_OP_REGISTER_V1, SvcRedirectConfigV1,
    SvcRedirectFrameV1,
};
use linux_libos::{
    AT_BASE, AT_ENTRY, AT_EXECFN, AT_PHDR, AT_PHNUM, AT_SYSINFO_EHDR, LIBOS_CONFIG_MAGIC_V1,
    LIBOS_FLAG_EXEC_V1, LIBOS_FLAG_PATCH_V1, LibosConfigV1, auxv_start, auxv_value_index,
    original_entry,
};

mod arm;
mod blocking;
mod bootfs;
mod clock;
mod clone;
mod console;
#[cfg(recovery_diagnostic)]
mod contract;
mod demand;
mod descriptor;
mod direct;
mod epoll;
mod eventfd;
mod exec;
mod fdvalues;
mod fifo;
mod files;
mod futex;
mod ids;
mod inet;
mod inotify;
mod jail;
mod memory;
mod named;
mod numbers;
mod own_image;
mod patch;
mod pipe;
mod procself;
mod pty;
mod random;
mod recipe;
mod refusal;
mod rights;
mod sandbox;
mod signal;
mod thread_state;
mod uevent;
mod unix;
mod values;
mod wait;
mod work;
mod xattr;

global_asm!(
    include_str!("entry.S"),
    munmap = const memory::NR_MUNMAP,
    parent_save = const clone::PARENT_SAVE,
    child_save = const clone::CHILD_SAVE,
    work_pages = const work::BYTES / 4096,
    work_slots = const work::SLOTS,
    signal_reserve = const abi::signal_upcall::RESERVE_MIN_V1 / 4096,
);

const NR_EXIT_GROUP: u64 = 94;
const NR_PREADV: u64 = 69;
const NR_PWRITEV: u64 = 70;
const NR_PREADV2: u64 = 286;
const NR_PWRITEV2: u64 = 287;
const ENOENT: i64 = 2;
const EOPNOTSUPP: i64 = 95;
const ESTALE: i64 = 116;
use abi::linux_seccomp::{NR_PRCTL, NR_SECCOMP};

/// Calls the image selects. Numbers below 256 may also be served by a
/// rewritten call site; the others always use the redirect.
const SELECTED: [u64; 152] = [
    memory::NR_MPROTECT,
    memory::NR_BRK,
    memory::NR_MUNMAP,
    memory::NR_MREMAP,
    memory::NR_MADVISE,
    memory::NR_MSYNC,
    futex::NR_FUTEX,
    ids::NR_GETRESUID,
    ids::NR_GETRESGID,
    ids::NR_GETUID,
    ids::NR_GETEUID,
    ids::NR_GETGID,
    ids::NR_GETEGID,
    fdvalues::NR_STATFS,
    fdvalues::NR_FSTATFS,
    fdvalues::NR_SYNC_FILE_RANGE,
    fdvalues::NR_FADVISE64,
    inotify::NR_INOTIFY_INIT1,
    inotify::NR_INOTIFY_ADD_WATCH,
    inotify::NR_INOTIFY_RM_WATCH,
    clock::NR_CLOCK_GETTIME,
    clock::NR_CLOCK_GETRES,
    linux_libos::clone::NR_CLONE,
    linux_libos::clone::NR_CLONE3,
    pty::NR_IOCTL,
    epoll::NR_EPOLL_CREATE1,
    epoll::NR_EPOLL_CTL,
    epoll::NR_EPOLL_PWAIT,
    epoll::NR_EPOLL_PWAIT2,
    epoll::NR_PSELECT6,
    epoll::NR_PPOLL,
    rights::NR_SENDMSG,
    rights::NR_RECVMSG,
    unix::NR_SOCKETPAIR,
    // A NETLINK_KOBJECT_UEVENT monitor is the libOS's (stage B7-4).
    uevent::NR_SOCKET,
    uevent::NR_BIND,
    uevent::NR_CONNECT,
    uevent::NR_GETSOCKNAME,
    uevent::NR_SETSOCKOPT,
    unix::NR_SENDTO,
    unix::NR_RECVFROM,
    unix::NR_GETSOCKOPT,
    // An AF_UNIX pair's end (stage U-2): its peer's name, its shutdown and
    // its vector receive.
    unix::NR_GETPEERNAME,
    unix::NR_SHUTDOWN,
    unix::NR_RECVMMSG,
    // A named AF_UNIX socket's listen and accept (stage U-3).
    named::NR_LISTEN,
    named::NR_ACCEPT,
    named::NR_ACCEPT4,
    linux_libos::transfer::NR_SENDMMSG,
    eventfd::NR_EVENTFD2,
    eventfd::NR_DUP,
    eventfd::NR_DUP3,
    eventfd::NR_FCNTL,
    eventfd::NR_CLOSE,
    eventfd::NR_READ,
    eventfd::NR_WRITE,
    eventfd::NR_EXECVE,
    eventfd::NR_EXECVEAT,
    eventfd::NR_CLOSE_RANGE,
    abi::linux_credentials::NR_CAPGET,
    abi::linux_credentials::NR_CAPSET,
    abi::linux_credentials::NR_UNSHARE,
    NR_PRCTL,
    NR_SECCOMP,
    random::NR_OPENAT,
    random::NR_FACCESSAT,
    random::NR_FACCESSAT2,
    random::NR_NEWFSTATAT,
    random::NR_STATX,
    random::NR_FSTAT,
    random::NR_LSEEK,
    random::NR_READV,
    random::NR_WRITEV,
    random::NR_PREAD64,
    random::NR_PWRITE64,
    NR_PREADV2,
    NR_PWRITEV2,
    values::NR_UNAME,
    values::NR_GETRLIMIT,
    values::NR_SETRLIMIT,
    values::NR_GETTIMEOFDAY,
    values::NR_PRLIMIT64,
    linux_libos::process_group::NR_SETPGID,
    linux_libos::process_group::NR_GETPGID,
    linux_libos::process_group::NR_GETSID,
    linux_libos::process_group::NR_SETSID,
    linux_libos::credentials::NR_SETRESUID,
    linux_libos::credentials::NR_SETUID,
    linux_libos::credentials::NR_SETGID,
    linux_libos::credentials::NR_SETRESGID,
    linux_libos::direct_read::NR_FTRUNCATE,
    linux_libos::direct_read::NR_FALLOCATE,
    linux_libos::direct_read::NR_COPY_FILE_RANGE,
    linux_libos::direct_read::NR_GETDENTS64,
    linux_libos::direct_read::NR_FSYNC,
    linux_libos::direct_read::NR_FDATASYNC,
    bootfs::NR_READLINKAT,
    procself::NR_FCHDIR,
    bootfs::NR_CHROOT,
    linux_libos::jail::NR_GETCWD,
    signal::NR_RT_SIGSUSPEND,
    signal::NR_RT_SIGTIMEDWAIT,
    // The mask and the pending set (stage M): the Kernel's facts, the
    // Linux calls the libOS's.
    signal::NR_RT_SIGPROCMASK,
    signal::NR_RT_SIGPENDING,
    eventfd::NR_SIGNALFD4,
    linux_libos::timer_object::NR_TIMERFD_CREATE,
    linux_libos::timer_object::NR_TIMERFD_SETTIME,
    linux_libos::timer_object::NR_TIMERFD_GETTIME,
    pipe::NR_PIPE2,
    signal::NR_NANOSLEEP,
    signal::NR_CLOCK_NANOSLEEP,
    values::NR_SCHED_SETAFFINITY,
    values::NR_SCHED_YIELD,
    values::NR_SCHED_SETATTR,
    values::NR_SCHED_GETATTR,
    values::NR_GETRANDOM,
    values::NR_FLOCK,
    values::NR_SYNC,
    values::NR_GETCPU,
    values::NR_SCHED_GETAFFINITY,
    values::NR_SYSINFO,
    values::NR_GETRUSAGE,
    values::NR_TIMES,
    thread_state::NR_SET_ROBUST_LIST,
    thread_state::NR_GET_ROBUST_LIST,
    thread_state::NR_RSEQ,
    thread_state::NR_EXIT,
    wait::NR_WAIT4,
    wait::NR_WAITID,
    linux_libos::linux_values::NR_GETXATTR,
    linux_libos::linux_values::NR_LGETXATTR,
    linux_libos::linux_values::NR_FGETXATTR,
    linux_libos::linux_values::NR_LISTXATTR,
    linux_libos::linux_values::NR_LLISTXATTR,
    linux_libos::linux_values::NR_FLISTXATTR,
    signal::NR_SIGALTSTACK,
    signal::NR_RT_SIGACTION,
    signal::NR_RT_SIGRETURN,
    files::NR_MKDIRAT,
    files::NR_MKNODAT,
    files::NR_UNLINKAT,
    files::NR_SYMLINKAT,
    files::NR_LINKAT,
    files::NR_RENAMEAT,
    files::NR_RENAMEAT2,
    files::NR_CHDIR,
    files::NR_FCHMODAT,
    files::NR_TRUNCATE,
    files::NR_UTIMENSAT,
    files::NR_UMASK,
    files::NR_MMAP,
    files::NR_FCHMOD,
];
// Adding a selected operation without a recovery decision breaks the
// native build in every profile, even when no diagnostic is running.
const _: () = {
    let mut i = 0;
    while i < linux_libos::recipe::CALLS.len() {
        let nr = linux_libos::recipe::CALLS[i];
        assert!(nr < linux_libos::recovery::LIMIT as u64);
        assert!(matches!(
            linux_libos::recovery::effect(nr),
            linux_libos::recovery::Effect::Refuse
        ));
        i += 1;
    }
    i = 0;
    while i < SELECTED.len() {
        let nr = SELECTED[i];
        assert!(nr < linux_libos::recovery::LIMIT as u64);
        assert!(!matches!(
            linux_libos::recovery::effect(nr),
            linux_libos::recovery::Effect::Unknown
        ));
        i += 1;
    }
};

/// Initial stack words scanned at most for argv, envp and auxv.
const STACK_SCAN_WORDS: usize = 1 << 18;

/// Written by the loader before the execution is published.
#[unsafe(link_section = ".data.libos_config")]
#[unsafe(no_mangle)]
static mut LIBOS_CONFIG: LibosConfigV1 = LibosConfigV1 {
    magic: !LIBOS_CONFIG_MAGIC_V1,
    version: 0,
    flags: 0,
    reserved: [0; 6],
};

unsafe extern "C" {
    static __libos_text_start: u8;
    static __libos_text_end: u8;
    fn libos_redirect_entry();
    fn libos_main_hook();
}

/// Whether `pc` is in this image's text (the redirect passthrough range).
pub(crate) fn in_text(pc: u64) -> bool {
    pc >= (&raw const __libos_text_start) as u64 && pc < (&raw const __libos_text_end) as u64
}

pub(crate) struct Global<T>(UnsafeCell<T>);
// SAFETY: written by the single thread before main (entry, pre-main hook);
// later fields are only read, or are atomics.
unsafe impl<T> Sync for Global<T> {}
impl<T> Global<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    pub(crate) fn get(&self) -> *mut T {
        self.0.get()
    }
}

struct State {
    redirect: SvcRedirectConfigV1,
    /// The auxv slot holding AT_ENTRY while the pre-main hook is installed.
    at_entry_slot: *mut u64,
    at_entry: u64,
}

static STATE: Global<State> = Global::new(State {
    redirect: SvcRedirectConfigV1 {
        version: 0,
        flags: 0,
        handler: 0,
        passthrough_lo: 0,
        passthrough_hi: 0,
        mask: [0; abi::svc_redirect::SVC_REDIRECT_NUMBERS_V1 / 64],
    },
    at_entry_slot: core::ptr::null_mut(),
    at_entry: 0,
});

/// A call of the libOS: a transfer the Kernel answers `WOULD_BLOCK_V1` is
/// waited for (uninterrupted, as the Kernel's own wait was) and issued again.
#[inline(always)]
pub(crate) fn svc6(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let ret = svc6_raw(nr, a, b, c, d, e, f);
    if ret == blocking::WOULD_BLOCK {
        return blocking::settle(nr, a, b, c, d, e, f);
    }
    ret
}

/// The Kernel's answer itself (`blocking.rs` waits on its own).
#[inline(always)]
pub(crate) fn svc6_raw(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let ret: i64;
    // SAFETY: a Linux or native call from the image's text (passthrough range).
    unsafe {
        core::arch::asm!("svc #0",
            inlateout("x0") a as i64 => ret, in("x1") b, in("x2") c, in("x3") d,
            in("x4") e, in("x5") f, in("x8") nr, options(nostack));
    }
    ret
}

/// What the Kernel's sched_yield did (stage C1), for the application's call
/// and for the libOS's own waits: the CPU's yield hint and one round trip
/// through the Kernel. The round trip keeps the pacing of the bounded waits
/// written for the Kernel's call (a drain of the boot index, a set page's
/// lock, a retry of a call refused for a moment); the hint alone would end
/// them a thousand times sooner. The trip is the own scope query, which
/// changes nothing, is admitted wherever the libOS runs (an own-process
/// native) and is no Linux call a filter judges.
#[inline(always)]
pub(crate) fn yield_hint() {
    // SAFETY: a hint instruction; no memory or register state changes.
    unsafe { core::arch::asm!("yield", options(nomem, nostack, preserves_flags)) };
    svc6(
        abi::syscall::SYS_EXO_NATIVE_SCOPE_V1 as u64,
        abi::native_scope::NATIVE_SCOPE_OP_QUERY_SELF_V1,
        0,
        0,
        0,
        0,
        0,
    );
}

/// Exact task number including its generation. Independent of a runtime's
/// optional TLS and of PID-namespace presentation.
fn task_id() -> u32 {
    let value: u64;
    // SAFETY: the caller's read-only public task identity, never libc TLS.
    unsafe {
        core::arch::asm!("mrs {}, tpidrro_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value as u32
}

fn exit_group(code: u64) -> ! {
    loop {
        svc6(NR_EXIT_GROUP, code, 0, 0, 0, 0, 0);
    }
}

/// The line a panic of the image leaves on fd 2 before the process ends with
/// 127: where and what, bounded, built on the panicking thread's stack, never
/// allocating. Without it a libOS panic and a shell's "command not found" end
/// the same way and say nothing.
struct PanicLine {
    bytes: [u8; 256],
    len: usize,
}

impl core::fmt::Write for PanicLine {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(self.bytes.len() - 1 - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// A panic while reporting one ends the process without a second report.
static PANICKING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    use core::fmt::Write;
    if !PANICKING.swap(true, core::sync::atomic::Ordering::AcqRel) {
        let mut line = PanicLine {
            bytes: [0; 256],
            len: 0,
        };
        let _ = line.write_str("linux_libos: panicked");
        if let Some(at) = info.location() {
            let _ = write!(line, " at {}:{}:{}", at.file(), at.line(), at.column());
        }
        let _ = write!(line, ": {}", info.message());
        line.bytes[line.len] = b'\n';
        svc6_raw(
            NR_WRITE_STDERR,
            2,
            line.bytes.as_ptr() as u64,
            line.len as u64 + 1,
            0,
            0,
            0,
        );
    }
    exit_group(127)
}

const NR_WRITE_STDERR: u64 = 64;

/// Image entry (from `_start`): returns where the execution continues.
#[unsafe(no_mangle)]
extern "C" fn libos_start(sp: *mut u64) -> u64 {
    start_tables();
    // SAFETY: the loader built the initial stack; reads stop at its terminators.
    let words = |i: usize| unsafe { sp.add(i).read() };
    let Some(aux) = auxv_start(words, STACK_SCAN_WORDS) else {
        exit_group(127);
    };
    let value = |key| auxv_value_index(words, aux, STACK_SCAN_WORDS, key).map(|i| (i, words(i)));
    let Some((entry_index, at_entry)) = value(AT_ENTRY) else {
        exit_group(127);
    };
    let at_base = value(AT_BASE).map_or(0, |(_, base)| base);
    let interp_e_entry = if at_base != 0 {
        // SAFETY: the dynamic linker's first segment (with its ELF header) is mapped at AT_BASE.
        unsafe { ((at_base + 0x18) as *const u64).read() }
    } else {
        0
    };
    let target = original_entry(at_base, interp_e_entry, at_entry);
    // SAFETY: the loader wrote the configuration before publication; one thread runs here.
    let config = unsafe { (&raw const LIBOS_CONFIG).read_volatile() };
    // IOOS copies the initial PT_LOADs with temporary write permission.
    // Drop it on our text only, before the redirect or any application call.
    let Some(flags) = config.activate_text(
        (&raw const __libos_text_start) as u64,
        (&raw const __libos_text_end) as u64,
        |base, size, prot| {
            svc6_raw(
                abi::linux_memory::NR_MPROTECT.into(),
                base,
                size,
                prot.into(),
                0,
                0,
                0,
            )
        },
    ) else {
        exit_group(126);
    };
    #[cfg(recovery_diagnostic)]
    contract::enable(words, aux);
    recipe::prepare(words, aux);
    if !register() {
        // The image is published with an active libOS. Exit before handing
        // control to the dynamic linker or application without its redirect.
        exit_group(126);
    }
    // The address space's ranges, before anything maps (stage B3).
    memory::start();
    signal::start(value(AT_SYSINFO_EHDR).map_or(0, |(_, base)| base));
    own_image::keep(value(AT_EXECFN).map(|(_, name)| name));
    let word = |key| value(key).map_or(0, |(_, word)| word);
    exec::keep_start(
        word(linux_libos::loader::AT_HWCAP),
        word(linux_libos::loader::AT_PLATFORM),
        word(linux_libos::loader::AT_MINSIGSTKSZ),
        word(AT_SYSINFO_EHDR),
    );
    procself::start(sp, aux, flags & LIBOS_FLAG_EXEC_V1 != 0);
    if flags & LIBOS_FLAG_EXEC_V1 != 0 {
        // Entered by exec: take over the eventfds the previous image handed
        // off, and learn whether a Linux syscall filter may have come along.
        eventfd::import_handoff();
        arm::exec_entered();
        // A bell no eventfd took may be a socket kept across exec (stage B4).
        inet::import_inherited();
    }
    // Standard streams connected to nothing are the console (stage STD).
    console::start(flags & LIBOS_FLAG_EXEC_V1 != 0);
    work::bind(work::reserve());
    recipe::start();
    values::start_descriptors(recipe::nofile());
    #[cfg(recovery_diagnostic)]
    if contract::active() {
        // The libOS already kept the signal restorer. Leave subsequent
        // auxv entries visible to libc (AT_IGNORE, not AT_NULL). No fast
        // patch may skip the contract for an enrolled process.
        if let Some((index, _)) = value(AT_SYSINFO_EHDR) {
            // SAFETY: the two existing words belong to the initial auxv.
            unsafe {
                sp.add(index - 1).write(1);
                sp.add(index).write(0);
            }
        }
        contract::handshake();
        return target;
    }
    if flags & LIBOS_FLAG_PATCH_V1 != 0 && at_base != 0 {
        // Take control again after the dynamic linker, before the program.
        let state = STATE.get();
        // SAFETY: single thread before the dynamic linker; the slot is on the initial stack.
        unsafe {
            (*state).at_entry_slot = sp.add(entry_index);
            (*state).at_entry = at_entry;
            sp.add(entry_index)
                .write(libos_main_hook as *const () as usize as u64);
        }
    } else {
        // A static program: there is no hook to learn of the channel ends it
        // was given.
        pipe::adopt_inherited();
    }
    demand::start();
    target
}

/// Every static of the image starts zeroed except the configuration: an
/// exec in the libOS builds the new image's data segment from zeros and the
/// configuration alone (IOOS's build checks the image's data segment holds
/// no other byte). The tables whose empty value is not zero get it here,
/// first, on the single thread before anything reads them.
fn start_tables() {
    eventfd::start_tables();
    named::start_tables();
    fifo::start_tables();
    pty::start_tables();
    uevent::start_tables();
    console::start_tables();
    files::start_tables();
}

fn register() -> bool {
    let state = STATE.get();
    // SAFETY: single thread before the dynamic linker.
    let config = unsafe { &mut (*state).redirect };
    config.version = SVC_REDIRECT_CONFIG_VERSION_V1;
    config.handler = libos_redirect_entry as *const () as usize as u64;
    config.passthrough_lo = (&raw const __libos_text_start) as u64;
    config.passthrough_hi = (&raw const __libos_text_end) as u64;
    let mut select = |nr: u64| {
        config.mask[(nr / 64) as usize] |= 1 << (nr % 64);
    };
    for nr in SELECTED {
        select(nr);
    }
    if recipe::observing() {
        for nr in linux_libos::recipe::CALLS {
            select(nr);
        }
    }
    #[cfg(recovery_diagnostic)]
    if contract::active() {
        for nr in 0..linux_libos::recovery::LIMIT {
            select(nr as u64);
        }
    }
    svc6(
        abi::syscall::SYS_EXO_SVC_REDIRECT_V1 as u64,
        SVC_REDIRECT_OP_REGISTER_V1,
        (&raw const *config) as u64,
        core::mem::size_of::<SvcRedirectConfigV1>() as u64,
        0,
        0,
        0,
    ) == 0
}

/// Mask words for numbers 0-255 a rewritten site serves directly: read,
/// write, close, dup, dup3, fcntl, ioctl, sendmsg, recvmsg, sendto,
/// recvfrom, the calls of the device numbers and paths, epoll_ctl,
/// epoll_pwait, ppoll and futex. For a number the libOS does not own (or a message
/// without its eventfds) the libOS issues the same call with the same
/// arguments, and for one it serves it issues a call of the same number, so
/// a Linux syscall filter judges it as it would have judged the
/// application's call. A set change or a wait (epoll_ctl, epoll_pwait,
/// ppoll) is no Kernel call, and
/// a futex call is decoded before the Kernel's mechanism is issued: in a
/// process that may have a filter (`arm::rejudges`) one from a rewritten
/// site is issued again through the redirect (`patch::judged_call`) first.
/// munmap needs the original SP and a return frame outside the range
/// being released (musl's __unmapself). pselect6 is served with ppoll.
/// eventfd2, socketpair, getsockopt, uname, getrlimit, gettimeofday,
/// prlimit64, the scheduler calls, getrandom, sync, flock, rseq, the robust list,
/// setresuid, setresgid, sigaltstack, rt_sigaction, rt_sigreturn and the
/// other selected numbers always take the redirect, where the Kernel's
/// filter judges the application's own call first. A transfer on a SEQPACKET end from a rewritten site is issued
/// again through the redirect before it is served (`unix::call`).
pub(crate) fn fast_mask() -> [u64; 4] {
    let mut mask = [0u64; 4];
    for nr in [
        eventfd::NR_READ,
        eventfd::NR_WRITE,
        eventfd::NR_CLOSE,
        eventfd::NR_DUP,
        eventfd::NR_DUP3,
        eventfd::NR_FCNTL,
        pty::NR_IOCTL,
        rights::NR_SENDMSG,
        rights::NR_RECVMSG,
        unix::NR_SENDTO,
        unix::NR_RECVFROM,
        random::NR_OPENAT,
        random::NR_FACCESSAT,
        random::NR_NEWFSTATAT,
        random::NR_FSTAT,
        random::NR_LSEEK,
        random::NR_READV,
        random::NR_WRITEV,
        random::NR_PREAD64,
        random::NR_PWRITE64,
        epoll::NR_EPOLL_CTL,
        epoll::NR_EPOLL_PWAIT,
        epoll::NR_PPOLL,
        futex::NR_FUTEX,
        memory::NR_MMAP,
        memory::NR_BRK,
        memory::NR_MREMAP,
        memory::NR_MADVISE,
    ] {
        mask[(nr / 64) as usize] |= 1 << (nr % 64);
    }
    mask
}

/// Pre-main hook (from `libos_main_hook`): restores AT_ENTRY, prepares
/// call-site rewriting and returns the program's entry.
#[unsafe(no_mangle)]
extern "C" fn libos_pre_main(sp: *mut u64) -> u64 {
    let state = STATE.get();
    // SAFETY: single thread (no program code has run); the slot was recorded at entry.
    let at_entry = unsafe {
        let slot = (*state).at_entry_slot;
        let at_entry = (*state).at_entry;
        slot.write(at_entry);
        at_entry
    };
    // The inherited channel ends: pipes (stage U-1) and AF_UNIX pairs (U-2).
    pipe::adopt_inherited();
    // SAFETY: the loader built the initial stack.
    let words = |i: usize| unsafe { sp.add(i).read() };
    if let Some(aux) = auxv_start(words, STACK_SCAN_WORDS) {
        let value = |key| auxv_value_index(words, aux, STACK_SCAN_WORDS, key).map(|i| words(i));
        if let (Some(phdr), Some(phnum)) = (value(AT_PHDR), value(AT_PHNUM)) {
            patch::prepare(phdr, phnum);
            // The judged-call stub runs libOS calls outside the text.
            if let Some((lo, hi)) = patch::judged_stub() {
                signal::register(lo, hi);
            }
        }
    }
    at_entry
}

/// Redirect handler body: the frame's x0 receives the result. `simd` holds
/// the application's vector registers, which the entry restores.
#[unsafe(no_mangle)]
extern "C" fn libos_redirect(frame: *mut SvcRedirectFrameV1, nr: u64, simd: *mut u8) {
    // SAFETY: the Kernel wrote the frame on this thread's stack for this call.
    let frame = unsafe { &mut *frame };
    #[cfg(recovery_diagnostic)]
    if contract::active() {
        if let Some(result) = contract::intercept(nr, &frame.x) {
            frame.x[0] = result as u64;
            return;
        }
        if !SELECTED.contains(&nr) {
            let x = &frame.x;
            frame.x[0] = svc6(nr, x[0], x[1], x[2], x[3], x[4], x[5]) as u64;
            return;
        }
    }
    if nr == signal::NR_RT_SIGRETURN {
        // The whole interrupted context comes back from the Linux frame.
        signal::sigreturn(frame, simd);
        return;
    }
    if nr == linux_libos::clone::NR_CLONE || nr == linux_libos::clone::NR_CLONE3 {
        clone::redirect(frame, nr);
        return;
    }
    // An exiting thread's record leaves the table (its slot serves the next
    // thread); the exit itself is the Kernel's, issued unchanged (it does
    // not return).
    if nr == thread_state::NR_EXIT {
        thread_state::thread_exit();
        frame.x[0] = svc6(nr, frame.x[0], 0, 0, 0, 0, 0) as u64;
        return;
    }
    // The dispositions and the alternate stack are the libOS's (stage B2-2);
    // a vfork child changes only its own view.
    if nr == signal::NR_RT_SIGACTION {
        let [a, b, c, d] = [frame.x[0], frame.x[1], frame.x[2], frame.x[3]];
        frame.x[0] = signal::sigaction(a, b, c, d) as u64;
        return;
    }
    if nr == signal::NR_SIGALTSTACK {
        frame.x[0] = signal::sigaltstack(frame.x[0], frame.x[1], frame.sp) as u64;
        return;
    }
    if nr < 256 && fast_mask()[(nr / 64) as usize] & (1 << (nr % 64)) != 0 {
        patch::maybe_patch(frame.pc.wrapping_sub(4));
    }
    let x = frame.x;
    let ret = dispatch(nr, x[0], x[1], x[2], x[3], x[4], x[5], true);
    demand::observe(nr, ret, x[0], x[1], x[2]);
    refusal::left(nr, ret, frame.pc);
    if ret == linux_libos::transfer::RESTART {
        // A signal ended the transfer's wait before it moved anything
        // (`blocking.rs`): EINTR, which the signal's delivery at this return
        // turns back into the same call when its action has SA_RESTART. The
        // note in this frame tells it the call's first argument
        // (`signal.rs`).
        frame.x[0] = -(abi::errno::EINTR as i64) as u64;
        frame.reserved = linux_libos::transfer::restart_note(frame.pc, frame.sp, x[0]);
        return;
    }
    frame.x[0] = ret as u64;
}

/// What `libos_fast` returns for a call its trampoline issues again
/// (`entry.S`): -ERESTARTSYS, which no call of the application returns.
const REISSUE: i64 = -512;
const _: () = assert!(REISSUE == linux_libos::transfer::RESTART);

/// Body for a rewritten call site (from `libos_fast_entry`). A rewritten
/// site returns to the application without the Kernel, where a signal that
/// ended the call (EINTR) would be delivered (stage B2-3): such a call of a
/// number that did nothing before its EINTR is issued again by the
/// trampoline through the redirect instead, whose return delivers it.
#[unsafe(no_mangle)]
extern "C" fn libos_fast(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, nr: u64) -> i64 {
    // Reissue before doing any work. The redirect switches a vfork child
    // to its handler stack, including at a site patched by the parent.
    if clone::vfork_active() && clone::child().is_some() {
        return REISSUE;
    }
    blocking::clear_raised();
    let ret = dispatch(nr, a, b, c, d, e, f, false);
    demand::observe(nr, ret, a, b, c);
    refusal::left(nr, ret, 0);
    // A transfer a signal ended (`blocking.rs`, `RESTART`) is issued again
    // through the redirect, whose return delivers the signal and restarts
    // it with SA_RESTART.
    if ret == linux_libos::transfer::RESTART {
        return REISSUE;
    }
    if ret == -(abi::errno::EINTR as i64) && reissues(nr) {
        return REISSUE;
    }
    // An EPIPE that raised SIGPIPE moved nothing: the call is issued again
    // through the redirect, whose return delivers the signal before the
    // application sees the EPIPE, as Linux delivers it on the call's return
    // (stage U-4). The second EPIPE's SIGPIPE is the same pending signal.
    if ret == -linux_libos::transfer::EPIPE && blocking::take_raised() {
        return REISSUE;
    }
    ret
}

/// Rewritten numbers whose EINTR means nothing was done: waits and
/// transfers (not close, whose descriptor is gone either way).
fn reissues(nr: u64) -> bool {
    matches!(
        nr,
        eventfd::NR_READ
            | eventfd::NR_WRITE
            | random::NR_READV
            | random::NR_WRITEV
            | random::NR_PREAD64
            | random::NR_PWRITE64
            | rights::NR_SENDMSG
            | rights::NR_RECVMSG
            | unix::NR_SENDTO
            | unix::NR_RECVFROM
            | epoll::NR_EPOLL_PWAIT
            | epoll::NR_PPOLL
            | futex::NR_FUTEX
    )
}

/// Once a filter exists the Kernel refuses native calls unless a native
/// scope admits them, including the redirect's own return. Keep only the
/// own-process class: after the filter the execution could reach no native
/// class at all, so nothing is widened.
fn narrow_native_scope() {
    svc6(
        abi::syscall::SYS_EXO_NATIVE_SCOPE_V1 as u64,
        abi::native_scope::NATIVE_SCOPE_OP_NARROW_SELF_V1,
        u64::from(abi::native_scope::NATIVE_CLASS_SELF_V1),
        0,
        0,
        0,
        0,
    );
}

/// Before setresuid or setresgid: changed credentials deny native calls
/// outside a scope, the redirect's own return included, so the calling
/// thread keeps only the own-process class (as before a filter). A scope
/// already within it is left alone; a failed change keeps the narrower
/// scope. The scope is the thread's, so a vfork child narrows its own.
fn before_credentials_change() {
    let query = svc6(
        abi::syscall::SYS_EXO_NATIVE_SCOPE_V1 as u64,
        abi::native_scope::NATIVE_SCOPE_OP_QUERY_SELF_V1,
        0,
        0,
        0,
        0,
        0,
    );
    if linux_libos::credentials::needs_narrowing(query) {
        narrow_native_scope();
    }
}

/// `judged`: the call came through the redirect, after any Linux syscall
/// filter admitted it; a rewritten call site reaches here unjudged. An EPIPE
/// of a write or a send raises SIGPIPE, whoever served it (the Kernel, a
/// SEQPACKET end).
#[allow(clippy::too_many_arguments)]
fn dispatch(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    let ret = serve(nr, a, b, c, d, e, f, judged);
    if ret == -linux_libos::transfer::EPIPE
        && linux_libos::transfer::raises_sigpipe(nr, &[a, b, c, d, e, f])
    {
        blocking::sigpipe();
    }
    ret
}

#[allow(clippy::too_many_arguments)]
/// setpgid, getpgid, getsid or setsid of the calling thread, from its own
/// ids (`OP_GROUP_V1`).
fn process_group(nr: u64, a: u64, b: u64) -> i64 {
    use abi::proc_self as wire;
    use linux_libos::process_group::{Step, decide};
    const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
    let mut raw = [0u8; wire::GROUP_RECORD_BYTES_V1];
    let got = svc6(
        NR_PROC_SELF,
        wire::OP_GROUP_V1,
        wire::GROUP_QUERY_V1,
        raw.as_mut_ptr() as u64,
        0,
        0,
        0,
    );
    if got < 0 {
        return got;
    }
    let Some(own) = wire::GroupRecordV1::from_bytes(&raw) else {
        return -(abi::errno::EIO as i64);
    };
    let which = match decide(nr, a, b, own) {
        Step::Answer(ret) => return ret,
        Step::Lead => wire::GROUP_LEAD_V1,
        Step::Session => wire::GROUP_SESSION_V1,
    };
    svc6(NR_PROC_SELF, wire::OP_GROUP_V1, which, 0, 0, 0, 0)
}

fn serve(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    // A filter judges the original registers before any table is touched.
    // Every owner must then use the same descriptor or lookup options.
    let (a, b, c) = match nr {
        random::NR_OPENAT if c as u32 & abi::boot_view::O_PATH != 0 => {
            if !judged && arm::rejudges() {
                return patch::judged_call(nr, a, b, c, d, e, f);
            }
            (
                a,
                b,
                u64::from(linux_libos::descriptor::path_flags(c as u32)),
            )
        }
        eventfd::NR_CLOSE | eventfd::NR_CLOSE_RANGE => {
            if !judged && arm::rejudges() {
                return patch::judged_call(nr, a, b, c, d, e, f);
            }
            if nr == eventfd::NR_CLOSE {
                (u64::from(a as u32), b, c)
            } else {
                (
                    u64::from(a as u32),
                    u64::from(b as u32),
                    u64::from(c as u32),
                )
            }
        }
        _ => (a, b, c),
    };
    if linux_libos::descriptor::names_companion(nr, [a, b, c, d, e]) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return -(abi::errno::EBADF as i64);
    }
    if linux_libos::recipe::owns(nr) {
        return recipe::call(nr, a, b, c, d);
    }
    // epoll_pwait2 is epoll_pwait with its timespec in milliseconds; preadv2
    // and pwritev2 (fd, iov, iovcnt, pos_l, pos_h, flags) without flags are
    // the plain vector calls (`linux_values::vector_io2`). Each goes through
    // this dispatch again as the older call, so the libOS's objects, the
    // Kernel's and a vfork child's are served as that call's are.
    if nr == epoll::NR_EPOLL_PWAIT2 {
        return match epoll::pwait2_timeout(d) {
            Ok(ms) => dispatch(epoll::NR_EPOLL_PWAIT, a, b, c, ms, e, f, judged),
            Err(errno) => errno,
        };
    }
    if nr == NR_PREADV2 || nr == NR_PWRITEV2 {
        let read = nr == NR_PREADV2;
        return match linux_libos::linux_values::vector_io2(d, f) {
            linux_libos::linux_values::VectorIo::Current => {
                let plain = if read {
                    random::NR_READV
                } else {
                    random::NR_WRITEV
                };
                dispatch(plain, a, b, c, 0, 0, 0, judged)
            }
            linux_libos::linux_values::VectorIo::At(pos) => {
                let plain = if read { NR_PREADV } else { NR_PWRITEV };
                dispatch(plain, a, b, c, pos, 0, 0, judged)
            }
            linux_libos::linux_values::VectorIo::Unsupported => -EOPNOTSUPP,
        };
    }
    // close_range's own rule (stage FD): the Kernel's form closes nothing
    // for a reversed range.
    if nr == eventfd::NR_CLOSE_RANGE
        && (a > b || abi::linux_descriptor::close_range_marks(c).is_none())
    {
        return -(abi::errno::EINVAL as i64);
    }
    // statx is newfstatat laid out as statx (stage M): the Kernel takes no
    // statx, and every owner below answers the newfstatat.
    if nr == random::NR_STATX {
        return statx(a, b, c, d, e, judged);
    }
    // The memory calls (stage B3). The table is the address space's, which
    // a vfork child shares: it is served the same way. A call from a
    // rewritten site is judged by a filter first; the fixed-form calls
    // issued for a judged one are admitted on its ticket.
    if memory::owns(nr) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return memory::call(nr, a, b, c, d, e, f);
    }
    if nr == procself::NR_FCHDIR {
        if let Some(ret) = files::fchdir(a) {
            return ret;
        }
        return procself::fchdir(a);
    }
    // The extended-attribute reads: a stat through this dispatch, then none.
    if xattr::owns(nr) {
        return xattr::call(nr, a, judged);
    }
    if values::owns(nr, a) {
        return values::call(nr, a, b, c, d);
    }
    if thread_state::owns(nr) {
        return thread_state::call(nr, a, b, c, d);
    }
    // The process group and session calls (stage B5-2r): only the caller's
    // own ids, so a vfork child is served the same way.
    if linux_libos::process_group::owns(nr) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return process_group(nr, a, b);
    }
    // No table is touched: a vfork child waits the same way.
    match nr {
        wait::NR_WAIT4 => return wait::wait4(a, b, c, d),
        wait::NR_WAITID => return wait::waitid(a, b, c, d, e),
        // A futex call from a rewritten site: a filter judges it first.
        futex::NR_FUTEX if !judged && arm::rejudges() => {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        futex::NR_FUTEX => return futex::call(a, b, c, d, e, f),
        clock::NR_CLOCK_GETTIME => return clock::gettime(a, b),
        clock::NR_CLOCK_GETRES => return clock::getres(a, b),
        _ => {}
    }
    // The reads of the caller's credentials (stage M): the Kernel's facts.
    if ids::owns(nr) {
        return ids::call(nr, a, b, c);
    }
    // A path handle may be duplicated and have its exec mark changed, but
    // it is not a data description. Refuse FIONBIO before reading its int.
    use abi::linux_descriptor::{F_DUPFD, F_DUPFD_CLOEXEC, F_GETFD, F_GETFL, F_SETFD};
    if (nr == eventfd::NR_FCNTL
        && !matches!(
            b as u32,
            F_DUPFD | F_GETFD | F_SETFD | F_GETFL | F_DUPFD_CLOEXEC
        ))
        || (nr == pty::NR_IOCTL && fdvalues::owns(nr, b))
    {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        if descriptor::path_only(a) {
            return -(abi::errno::EBADF as i64);
        }
    }
    // statfs, fstatfs and FIONBIO (stage M): their own calls go through this
    // dispatch, so a vfork child's view is used as for those calls.
    if fdvalues::owns(nr, b) {
        return fdvalues::call(nr, a, b, c, d, judged);
    }
    if matches!(
        nr,
        abi::linux_credentials::NR_CAPGET | abi::linux_credentials::NR_CAPSET
    ) {
        return ids::capability_call(nr, a, b);
    }
    if matches!(
        nr,
        linux_libos::credentials::NR_SETUID | linux_libos::credentials::NR_SETGID
    ) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return match ids::credentials() {
            Ok(facts) => linux_libos::credentials::unchanged_id(nr, a as u32, facts),
            Err(errno) => errno,
        };
    }
    if linux_libos::credentials::changes_credentials(nr) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return ids::update(nr, [a as u32, b as u32, c as u32]);
    }
    if nr == abi::linux_credentials::NR_UNSHARE && ids::restricted() {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return ids::unshare(a);
    }
    if matches!(nr, NR_SECCOMP | NR_PRCTL) {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return sandbox::call(nr, [a, b, c, d, e, f], clone::child().is_some());
    }
    if nr == bootfs::NR_CHROOT {
        return jail::chroot(a);
    }
    // Every name of a process in a changed root, a vfork child's included
    // (stage 5c-2r): the Kernel resolves none for it.
    if let Some(ret) = jail::call(nr, a, b, c, d, e, f, judged) {
        return ret;
    }
    if nr == pty::NR_IOCTL
        && let Some(ret) = procself::namespace_ioctl(a, b)
    {
        return if !judged && arm::rejudges() {
            patch::judged_call(nr, a, b, c, d, e, f)
        } else {
            ret
        };
    }
    // The signal waits use the calling thread's own Kernel state and the
    // WaitSet alone, so a vfork child is served here too (stage B2-3): the
    // Kernel has no rt_sigsuspend or rt_sigtimedwait.
    if nr == signal::NR_RT_SIGSUSPEND {
        return signal::suspend(a, b);
    }
    if nr == signal::NR_RT_SIGTIMEDWAIT {
        return signal::timedwait(a, b, c, d);
    }
    // The calling thread's mask and pending set (stage M), a vfork child's
    // its own.
    if nr == signal::NR_RT_SIGPROCMASK {
        return signal::procmask(a, b, c, d);
    }
    if nr == signal::NR_RT_SIGPENDING {
        return signal::pending(a, b);
    }
    if nr == signal::NR_NANOSLEEP || nr == signal::NR_CLOCK_NANOSLEEP {
        return signal::sleep(nr, a, b, c, d);
    }
    if let Some(view) = clone::child() {
        // A vfork child's flush is the same answer (no table of the libOS).
        if fdvalues::flushes(nr) {
            return fdvalues::flush(nr, a, b, c, d, judged);
        }
        return clone::child_call(view, nr, a, b, c, d, e, f, judged);
    }
    // A failed replacement leaves every table entry and registration intact.
    // A vfork child has its own table and was handled above.
    if nr == eventfd::NR_DUP3 {
        if !judged && arm::rejudges() {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        return duplicate_onto(u64::from(a as u32), u64::from(b as u32), c);
    }
    // A number an epoll set names leaves it when the application closes it
    // (whoever serves the close).
    if nr == eventfd::NR_CLOSE {
        epoll::closed(a);
    }
    // The files mount's names and descriptions (stage 5c). A vfork child
    // keeps the ordinary calls (the Kernel keeps its current directory).
    match nr {
        files::NR_UMASK => return files::umask(a),
        files::NR_CHDIR => return files::chdir(a),
        files::NR_MKDIRAT
        | files::NR_MKNODAT
        | files::NR_UNLINKAT
        | files::NR_SYMLINKAT
        | files::NR_LINKAT
        | files::NR_RENAMEAT
        | files::NR_RENAMEAT2
        | files::NR_FCHMODAT
        | files::NR_TRUNCATE
        | files::NR_UTIMENSAT
            if !files::names_nothing(nr, b, d) =>
        {
            let ret = files::path_call(nr, a, b, c, d, e)
                .or_else(|| files::outside(nr, a, b, c, d))
                .unwrap_or_else(|| svc6(nr, a, b, c, d, e, f));
            // A directory below /run holds only names of the table (U-3).
            return if nr == files::NR_MKDIRAT {
                named::run_dir(a, b, ret)
            } else {
                ret
            };
        }
        _ => {}
    }
    if let Some(ret) = files::fd_call(nr, a, b, c, d, e, f) {
        return ret;
    }
    if nr == eventfd::NR_SIGNALFD4 {
        return eventfd::signalfd(a, b, c, d);
    }
    match nr {
        linux_libos::timer_object::NR_TIMERFD_CREATE => return eventfd::timer(a, b),
        linux_libos::timer_object::NR_TIMERFD_SETTIME
        | linux_libos::timer_object::NR_TIMERFD_GETTIME => {
            return eventfd::timer_call(nr, a, b, c, d);
        }
        _ => {}
    }
    if inotify::owns(nr, a, b) {
        return inotify::call(nr, a, b, c, d, judged);
    }
    if nr == eventfd::NR_EXECVE || nr == eventfd::NR_EXECVEAT {
        return exec::exec(nr, own_image::exec_path(nr, a), b, c, d, e, None);
    }
    // AF_INET and AF_INET6 socket calls (stage B4-2d).
    if inet::owns(nr, a, b, c) {
        return inet::call(nr, a, b, c, d, e, f, judged);
    }
    // A named AF_UNIX socket, a listener, or a socket not connected yet
    // (stage U-3).
    if named::owns(nr, a, b) {
        return named::call(nr, a, b, c, d, e, f, judged);
    }
    // An AF_UNIX pair's end (stage U-2).
    if unix::owns(nr, a, b, c) {
        return unix::call(nr, a, b, c, d, e, f, judged);
    }
    // A NETLINK_KOBJECT_UEVENT monitor (stage B7-4).
    if uevent::owns(nr, a, b, c) {
        return uevent::call(nr, a, b, c, d, e, f, judged);
    }
    match nr {
        epoll::NR_EPOLL_CREATE1 => return epoll::create(a),
        // A set change or a wait from a rewritten site: a filter judges it
        // first (D5). epoll_ctl issues no Kernel call of its own, so the
        // filter's answer to the application's call is the only judgment.
        epoll::NR_EPOLL_CTL | epoll::NR_EPOLL_PWAIT | epoll::NR_PPOLL
            if !judged && arm::rejudges() =>
        {
            return patch::judged_call(nr, a, b, c, d, e, f);
        }
        epoll::NR_EPOLL_CTL => return epoll::ctl(a, b, c, d),
        epoll::NR_EPOLL_PWAIT => return epoll::pwait(a, b, c, d, e, f),
        epoll::NR_PPOLL => return epoll::ppoll(a, b, c, d, e),
        epoll::NR_PSELECT6 => return epoll::pselect6(a, b, c, d, e, f, true),
        _ => {}
    }
    if linux_libos::descriptor::socket_operation(nr) {
        return descriptor::unclaimed_socket(nr, [a, b, c, d, e, f], judged, false);
    }
    if random::is_path_call(nr) {
        // The stat of a channel end's empty name (glibc's fstat).
        if let Some(ret) = pipe::stat_empty_name(nr, a, b, c, d, e, judged) {
            return ret;
        }
        // A name of the process's own `/proc` (stage 5d-1).
        if let Some(ret) = procself::call(nr, a, b, c, d, e, judged) {
            return ret;
        }
        // The stat of a bound number's empty name is the number's own, as
        // is its access check (stage 5c-4).
        if (matches!(nr, random::NR_NEWFSTATAT | random::NR_STATX)
            || nr == random::NR_FACCESSAT2 && empty_name(b))
            && let Some(ret) = direct::call(nr, a, b, c, d, e, judged)
            // A writable mount has no answer of its own: the ordinary one.
            && ret != -EOPNOTSUPP
        {
            return ret;
        }
        // After a chroot, the same stat is the descriptor operation fstat.
        if let Some(ret) = procself::own_stat(nr, a, b, c, d, e, judged) {
            return ret;
        }
        // A name of the files mount, the upper layer of the overlay over the
        // boot archive (stage 5c): it looks a name it lacks up below itself.
        // The table of names is above both: a directory made below /run
        // holds no socket's name.
        if let Some(ret) = files::path_call(nr, a, b, c, d, e) {
            let table = || named::run_name(nr, a, b, c, e);
            return linux_libos::run_names::after_boot(ret, table);
        }
        // A boot name the Kernel's index answers (no filter: judged or not).
        if let Some(ret) = bootfs::call(nr, a, b, c, d, e) {
            // A name below /run the table of names holds is above the boot
            // archive: its "no such name" is not the answer (stage U, 12-10).
            let table = || named::run_name(nr, a, b, c, e);
            let ret = linux_libos::run_names::after_boot(ret, table);
            if nr == random::NR_OPENAT && ret >= 0 {
                // OPEN_NODE only installs a descriptor for the public boot root.
                direct::forget(ret as u64);
            }
            return ret;
        }
        let ret = random::path_call(nr, a, b, c, d, e, judged);
        // A name below /run the table of names holds (stage U-3).
        if ret == -ENOENT
            && let Some(ret) = named::run_name(nr, a, b, c, e)
        {
            return ret;
        }
        if nr == random::NR_OPENAT {
            direct::opened(ret, b);
        }
        return ret;
    }
    if nr == procself::NR_READLINKAT {
        if let Some(ret) = procself::call(nr, a, b, c, d, e, judged) {
            return ret;
        }
        // A bound number's own link (stage 5c-4).
        if empty_name(b)
            && let Some(ret) = direct::call(nr, a, b, c, d, e, judged)
            && ret != -EOPNOTSUPP
        {
            return ret;
        }
        if let Some(ret) = files::path_call(nr, a, b, c, d, e) {
            return ret;
        }
        if let Some(ret) = bootfs::call(nr, a, b, c, d, e) {
            return ret;
        }
    }
    // A bound workspace description's server learns of its close before the
    // Kernel closes the number (stage 5c-4); a filtered caller rings with the
    // ticket of its judged close.
    match nr {
        eventfd::NR_CLOSE if direct::maybe_bound(a) => {
            direct::closing(a);
        }
        eventfd::NR_CLOSE_RANGE if c & eventfd::CLOSE_RANGE_CLOEXEC == 0 => {
            direct::closing_range(a, b);
        }
        _ => {}
    }
    if let Some(ret) = linux_libos::direct_read::range_refusal(nr, a, c, direct::reference) {
        return ret;
    }
    if nr == eventfd::NR_CLOSE_RANGE && c == 0 {
        return eventfd::call(nr, a, b, c);
    }
    direct::observe(nr, a, b, c);
    match nr {
        eventfd::NR_CLOSE => {
            inet::forget(a);
            pipe::forget(a);
            named::forget(a);
            fifo::forget(a);
        }
        pipe::NR_PIPE2 => return pipe::create(a, b, true),
        _ => {}
    }
    if pty::owns(nr, a, b) {
        return pty::call(nr, a, b, c, d, judged);
    }
    if random::owns(nr, a) {
        return random::call(nr, a, b, c, d, judged);
    }
    if eventfd::owns(nr, a, c) {
        return eventfd::call(nr, a, b, c);
    }
    if epoll::tracks(nr, a, b) {
        return epoll::number_call(nr, a, b, c);
    }
    if pipe::owns(nr, a, b) {
        return pipe::call(nr, a, b, c, d, judged);
    }
    if let Some(ret) = direct::call(nr, a, b, c, d, e, judged) {
        return ret;
    }
    if matches!(nr, 63 | 64)
        && let Some(ret) = procself::namespace_io(nr, [a, b, c, d, e, f], judged)
    {
        return ret;
    }
    // fsync, fdatasync and sync_file_range of another descriptor (stage M).
    if fdvalues::flushes(nr) {
        return fdvalues::flush(nr, a, b, c, d, judged);
    }
    // Only the libOS waits for another owner to release a byte range.
    if nr == eventfd::NR_FCNTL && b == F_SETLKW && !eventfd::filtered() {
        return set_lock_waiting(a, c);
    }
    let vector = is_vector(nr);
    if vector && !judged && arm::rejudges() {
        // From a rewritten site: a filter judges the application's vector
        // call before its buffers are moved one by one.
        return patch::judged_call(nr, a, b, c, d, e, f);
    }
    let ret = if vector && !ids::restricted() {
        // The Kernel takes no vector (stage M): one buffer at a time.
        blocking::vector(nr, a, b, c)
    } else if linux_libos::transfer::wait_events(nr).is_some() {
        // A Kernel descriptor's transfer: a blocking one waits here.
        blocking::call(nr, a, b, c, d, e, f)
    } else {
        // fstat and lseek of a Kernel descriptor are composed here (stage FD).
        descriptor::kernel(nr, a, b, c, d, e, f, judged)
    };
    if ret == -ESTALE
        && let Some(ret) = direct::stale(nr, a, b, c, d, e, judged)
    {
        return ret;
    }
    if pipe::found(nr, a, ret) {
        // A channel end this image did not make (inherited, received).
        if inotify::owns(nr, a, b) {
            return inotify::call(nr, a, b, c, d, judged);
        }
        if named::owns(nr, a, b) {
            return named::call(nr, a, b, c, d, e, f, judged);
        }
        if unix::owns(nr, a, b, c) {
            return unix::call(nr, a, b, c, d, e, f, judged);
        }
        if pipe::owns(nr, a, b) {
            return pipe::call(nr, a, b, c, d, judged);
        }
    }
    pipe_duplicated(nr, a, b, ret);
    direct::duplicated(nr, a, b, ret);
    inet::duplicated(nr, a, b, ret);
    ret
}

/// statx(dirfd, name, flags, mask, out) as newfstatat of the same name
/// through this dispatch (`linux_libos::statx`), written in statx's layout
/// after the Kernel's own check of the output (EFAULT for an output the
/// caller cannot write).
fn statx(dirfd: u64, path: u64, flags: u64, mask: u64, out: u64, judged: bool) -> i64 {
    use linux_libos::statx::{self as rules, Name, Plan};
    const EFAULT: i64 = 14;
    static EMPTY: [u8; 1] = [0];
    static DOT: [u8; 2] = *b".\0";
    // SAFETY: the application's name, its first byte (a fault is its own; a
    // name below the first page is never read).
    let first = || unsafe { (path as *const u8).read_volatile() };
    let (dirfd, name, flags) = match rules::plan(dirfd, path, flags, mask, first) {
        Plan::Answer(ret) => return ret,
        Plan::Stat { dirfd, name, flags } => (dirfd, name, flags),
    };
    let name = match name {
        Name::Caller(at) => at,
        Name::Empty => EMPTY.as_ptr() as u64,
        Name::Dot => DOT.as_ptr() as u64,
    };
    let mut st = [0u8; 128];
    let at = (&raw mut st) as u64;
    let ret = serve(rules::NR_NEWFSTATAT, dirfd, name, at, flags, 0, 0, judged);
    if ret < 0 {
        return ret;
    }
    if out == 0 {
        return -EFAULT;
    }
    values::write_checked(out, &abi::linux_statx::from_stat(&st))
}

/// readv and writev, which the libOS splits for the Kernel (stage M).
fn is_vector(nr: u64) -> bool {
    nr == random::NR_READV || nr == random::NR_WRITEV
}

const F_SETLK: u64 = 6;
const F_SETLKW: u64 = 7;

/// Whether the caller's name at `at` is empty (a fault is the caller's).
fn empty_name(at: u64) -> bool {
    // SAFETY: the caller's name, its first byte.
    at >= 0x1000 && unsafe { (at as *const u8).read_volatile() } == 0
}
const EAGAIN: i64 = 11;
const EACCES: i64 = 13;

/// fcntl F_SETLKW: F_SETLK again while another process holds a conflicting
/// record lock, pausing 1 ms and doubling to 50 ms; a signal ends the wait
/// (EINTR, as Linux's F_SETLKW is not restarted).
fn set_lock_waiting(fd: u64, lock: u64) -> i64 {
    let mut pause: i64 = 1_000_000;
    loop {
        // A bound description's locks are its server's (stage 5c-4).
        let ret = direct::call(eventfd::NR_FCNTL, fd, F_SETLK, lock, 0, 0, true)
            .unwrap_or_else(|| descriptor::file_range(fd, F_SETLK, lock));
        if ret != -EAGAIN && ret != -EACCES {
            return ret;
        }
        let time = [0i64, pause];
        let slept = signal::sleep(signal::NR_NANOSLEEP, time.as_ptr() as u64, 0, 0, 0);
        if slept != 0 {
            return slept;
        }
        pause = (pause * 2).min(50_000_000);
    }
}

/// A name call of a vfork child (`clone::child_call`), answered as this
/// libOS answers its own: the memory and the boot index window are the
/// parent's, while the descriptors, the current directory and the
/// credentials the Kernel checks are the child's (stage 5c-3). Another name
/// owner joins here once the state it keeps is the child's too. `None`: the
/// ordinary call.
pub(super) fn child_name_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    if !random::is_path_call(nr) && nr != bootfs::NR_READLINKAT {
        return None;
    }
    let ret = bootfs::call(nr, a, b, c, d, e)?;
    // The table of names is above the boot archive (stage U, 12-10).
    let table = || named::run_name(nr, a, b, c, e);
    Some(linux_libos::run_names::after_boot(ret, table))
}

/// dup, dup3 or F_DUPFD* of `a` answered `ret`: a channel end's copy is one.
fn pipe_duplicated(nr: u64, a: u64, b: u64, ret: i64) {
    if nr == eventfd::NR_DUP
        || nr == eventfd::NR_DUP3
        || (nr == eventfd::NR_FCNTL && (b == 0 || b == eventfd::F_DUPFD_CLOEXEC))
    {
        pipe::duplicated(a, ret);
        named::duplicated(a, ret);
        fifo::duplicated(a, ret);
    }
}

/// Forget only numbers whose native range close succeeded. A mark-only
/// request must keep every registration until the image is replaced.
fn closed_range(first: u64, last: u64) {
    epoll::closed_range(first, last);
    random::forget_range(first, last);
    pty::forget_range(first, last);
    pipe::forget_range(first, last);
    named::forget_range(first, last);
    fifo::forget_range(first, last);
    uevent::forget_range(first, last);
    inet::forget_range(first, last);
    direct::forget_range(first, last);
}

/// One parent-table path for every pairing of source and destination.
/// The Kernel either rejects the replacement or returns the target number.
/// An open source with a libOS-owned slot must fit before replacing a slot.
fn duplicate_onto(old: u64, new: u64, flags: u64) -> i64 {
    let valid = old != new && abi::linux_descriptor::dup3_mark(flags).is_some();
    if valid && new as usize >= eventfd::MAX_NUMBER {
        let counter = eventfd::owns(eventfd::NR_DUP, old, 0);
        let device = random::device_of(old).is_some();
        let set = epoll::tracks(eventfd::NR_DUP, old, 0);
        let small_only = pty::end_at(old).is_some()
            || inet::is_inet(old)
            || uevent::owns(eventfd::NR_DUP, old, 0, 0);
        if small_only || counter || device || set {
            if new > i32::MAX as u64 || direct::outside_table(new) {
                return -(abi::errno::EBADF as i64);
            }
            if small_only {
                return -(abi::errno::EMFILE as i64);
            }
            // A successful dup3 cannot be undone on allocation failure.
            // Allocate only extension storage, before touching the target.
            if (counter && !eventfd::reserve(new))
                || (device && !random::reserve(new))
                || (set && !epoll::reserve(new))
            {
                return -(abi::errno::ENOMEM as i64);
            }
        }
    }
    if valid && direct::is_bound(new) {
        direct::before_replacement(old, new);
    }
    let ret = eventfd::replace_number(old, new, flags);
    if ret != new as i64 {
        return ret;
    }
    epoll::closed(new);
    pipe::forget(new);
    named::forget(new);
    fifo::forget(new);
    eventfd::replaced(old, new);
    pty::replaced(old, new);
    random::forget(new);
    if let Some(word) = random::device_of(old) {
        random::adopt(ret, word);
    }
    uevent::replaced(old, new);
    inet::replaced(old, new);
    pipe_duplicated(eventfd::NR_DUP3, old, new, ret);
    direct::duplicated(eventfd::NR_DUP3, old, new, ret);
    ret
}
