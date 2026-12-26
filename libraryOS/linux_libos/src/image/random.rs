//! `/dev/random` and `/dev/urandom` owned by the libOS (stage 2b).
//!
//! Opening either absolute path gives a number whose Kernel descriptor is a
//! placeholder, an empty memfd: poll and epoll find it ready, as the device
//! is once the generator is initialized. Reads come from the Kernel's
//! own-process random call (661, at most 32 bytes a call); the metadata calls
//! report the character device (1:8, 1:9). Writes are accepted and dropped:
//! the generator takes no input from applications (Linux mixes it in without
//! credit).
//!
//! The application's call always reaches the Kernel first, unchanged: a path
//! call is served only when the Kernel answers ENOENT (or EACCES) for that path, after
//! the call went through the redirect (where a Linux syscall filter judged
//! the application's own call); one that came from a rewritten call site is
//! issued again through the redirect. On a device number, descriptor-table
//! calls go to the placeholder first; transfers are judged the same way as
//! path calls and never touch the placeholder. A process confined to another root
//! (chroot) keeps the Kernel's answer.
//!
//! fork copies the table; exec hands numbers over in the eventfd note
//! (`eventfd::prepare_exec`); SCM_RIGHTS carries a device number with a
//! bell end and a marker page (`rights.rs`). A vfork child reads the table through its own
//! view (`clone.rs`) and changes nothing in it.
use core::sync::atomic::{AtomicU32, Ordering};

use linux_libos::random_device::{self as device, AT_EMPTY_PATH, O_APPEND, O_NONBLOCK, O_PATH};

use super::clone::ChildView;
use super::console::MINOR_CONSOLE;
use super::{eventfd, svc6};

pub(super) const NR_FACCESSAT: u64 = 48;
pub(super) const NR_OPENAT: u64 = 56;
pub(super) const NR_LSEEK: u64 = 62;
pub(super) const NR_READV: u64 = 65;
pub(super) const NR_WRITEV: u64 = 66;
pub(super) const NR_PREAD64: u64 = 67;
pub(super) const NR_PWRITE64: u64 = 68;
pub(super) const NR_NEWFSTATAT: u64 = 79;
pub(super) const NR_FSTAT: u64 = 80;
pub(super) const NR_STATX: u64 = 291;
pub(super) const NR_FACCESSAT2: u64 = 439;
const NR_FTRUNCATE: u64 = 46;
const NR_MEMFD_CREATE: u64 = 279;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const RANDOM_CHUNK: usize = abi::syscall::RANDOM_BYTES_MAX_V1;
const MFD_CLOEXEC: u64 = 1;
const ENOENT: i64 = 2;
const EACCES: i64 = 13;
const EROFS: i64 = 30;
const EBADF: i64 = 9;
const EAGAIN: i64 = 11;
const ENODEV: i64 = 19;
const ESPIPE: i64 = 29;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const F_DUPFD: u64 = 0;
const F_DUPFD_CLOEXEC: u64 = 1030;

/// Per number: 0 when not a device; else `PRESENT | minor << 24 | flags`.
static DEVICE_OF: [AtomicU32; eventfd::MAX_NUMBER] =
    [const { AtomicU32::new(0) }; eventfd::MAX_NUMBER];
static COUNT: AtomicU32 = AtomicU32::new(0);
const PRESENT: u32 = 1 << 31;
const FLAGS: u32 = 0x00ff_ffff;

pub(super) fn word(minor: u8, flags: u32) -> u32 {
    PRESENT | u32::from(minor) << 24 | flags & FLAGS
}

fn minor_of(word: u32) -> u8 {
    (word >> 24 & 0x7f) as u8
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

/// The device word of `fd`, when it is a device number.
pub(super) fn device_of(fd: u64) -> Option<u32> {
    if COUNT.load(Ordering::Acquire) == 0 || fd as usize >= eventfd::MAX_NUMBER {
        return None;
    }
    let word = DEVICE_OF[fd as usize].load(Ordering::Acquire);
    (word & PRESENT != 0).then_some(word)
}

pub(super) fn any() -> bool {
    COUNT.load(Ordering::Acquire) != 0
}

/// The private fork child has no other writers. A device marker and the
/// count may have been copied at different instants. Rebuild the count,
/// retaining only placeholders present in the child's actual table.
pub(super) fn after_fork() {
    let mut count = 0;
    for (index, entry) in DEVICE_OF.iter().enumerate() {
        if entry.load(Ordering::Relaxed) & PRESENT != 0 {
            let class = super::pipe::record_of(index as u64).map(|(class, _)| class);
            if linux_libos::clone::inherited_device(class) {
                count += 1;
            } else {
                entry.store(0, Ordering::Relaxed);
            }
        }
    }
    COUNT.store(count, Ordering::Release);
}

/// Record `fd` as a device number (a placeholder the Kernel holds).
pub(super) fn adopt(fd: i64, word: u32) {
    if fd < 0 || fd as usize >= eventfd::MAX_NUMBER || word & PRESENT == 0 {
        return;
    }
    if DEVICE_OF[fd as usize].swap(word, Ordering::AcqRel) & PRESENT == 0 {
        COUNT.fetch_add(1, Ordering::AcqRel);
    }
}

/// Forget `fd` (closed or replaced at the Kernel).
pub(super) fn forget(fd: u64) {
    if (fd as usize) < eventfd::MAX_NUMBER
        && DEVICE_OF[fd as usize].swap(0, Ordering::AcqRel) & PRESENT != 0
    {
        COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// close_range: the numbers in the range stop being devices.
pub(super) fn forget_range(first: u64, last: u64) {
    if !any() {
        return;
    }
    let top = last.min(eventfd::MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        forget(n);
        n += 1;
    }
}

/// The calls that name a path the device answers.
pub(super) fn is_path_call(nr: u64) -> bool {
    matches!(
        nr,
        NR_OPENAT | NR_FACCESSAT | NR_FACCESSAT2 | NR_NEWFSTATAT | NR_STATX
    )
}

/// Whether a call on a number is the device's.
pub(super) fn owns(nr: u64, a: u64, b: u64) -> bool {
    if !any() {
        return false;
    }
    match nr {
        eventfd::NR_READ
        | eventfd::NR_WRITE
        | NR_LSEEK
        | NR_READV
        | NR_WRITEV
        | NR_PREAD64
        | NR_PWRITE64
        | NR_FSTAT
        | eventfd::NR_DUP
        | eventfd::NR_FCNTL
        | eventfd::NR_CLOSE => device_of(a).is_some(),
        eventfd::NR_DUP3 => device_of(a).is_some() || device_of(b).is_some(),
        // The terminal requests of a console number (stage STD).
        super::pty::NR_IOCTL => device_of(a).is_some_and(is_console),
        _ => false,
    }
}

/// The NUL-terminated path at `path` names the device: its minor. The Kernel
/// already read the path for the call that answered ENOENT, so the bytes up
/// to the NUL are mapped; no byte past a mismatch or the NUL is read.
fn path_minor(path: u64) -> Option<u8> {
    if path < 0x1000 {
        return None;
    }
    let mut bytes = [0u8; 13];
    let mut len = 0;
    loop {
        // SAFETY: the bytes up to the NUL of a path the Kernel read; no byte
        // past a mismatch is read.
        let byte = unsafe { ((path + len as u64) as *const u8).read_volatile() };
        if byte == 0 {
            return device::minor(&bytes[..len]);
        }
        if len == bytes.len() {
            return None;
        }
        bytes[len] = byte;
        len += 1;
        if ![
            &b"/dev/urandom"[..],
            b"/dev/random",
            b"/dev/null",
            b"/dev/zero",
        ]
        .iter()
        .any(|name| name.starts_with(&bytes[..len]))
        {
            return None;
        }
    }
}

/// A path call (openat, faccessat(2), newfstatat, statx). `judged`: the call
/// came through the redirect, after any filter admitted it.
pub(super) fn path_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, judged: bool) -> i64 {
    if abi::linux_fido_sysfs::endpoint_name(nr, c, d).is_some()
        && let Some(ret) = super::descriptor::hidraw_path(nr, b, c, judged)
    {
        return ret;
    }
    // A device number's own metadata (AT_EMPTY_PATH): the placeholder answers
    // first, then the device's metadata replaces its own.
    let empty_path_device = matches!(nr, NR_NEWFSTATAT | NR_STATX)
        && device_of(a).is_some()
        && b >= 0x1000
        // SAFETY: a path the application passed; its first byte.
        && unsafe { (b as *const u8).read_volatile() } == 0;
    // A descriptor's own stat (an empty name) is composed from its record.
    let ret = super::descriptor::kernel(nr, a, b, c, d, e, 0, judged);
    if empty_path_device {
        let flags = if nr == NR_STATX { c } else { d };
        if ret == 0 && flags & AT_EMPTY_PATH != 0 {
            let minor = minor_of(device_of(a).unwrap_or(0));
            write_metadata(nr, if nr == NR_STATX { e } else { c }, minor);
        }
        return ret;
    }
    // `/dev/ptmx` and `/dev/tty` are the libOS's terminals (`pty.rs`). Their
    // path is read only after the Kernel read it for the same call (a bad
    // pointer stays the Kernel's EFAULT); the Kernel's own answer for
    // `/dev/tty` (an empty file of the image) is closed again.
    if nr == NR_OPENAT
        && (ret >= 0 || ret == -ENOENT || ret == -EACCES || ret == -EROFS)
        && let Some(path) = super::pty::device_path(b)
    {
        if ret >= 0 {
            svc6(eventfd::NR_CLOSE, ret as u64, 0, 0, 0, 0, 0);
        }
        return super::pty::open(path, a, b, c, d, judged);
    }
    // The Kernel has no such file (ENOENT), or keeps `/dev` from a process
    // with restricted credentials (EACCES); its former device answered
    // before either check.
    if ret < 0 && ret != -ENOENT && ret != -EACCES && ret != -EROFS {
        return ret;
    }
    let Some(minor) = path_minor(b).filter(|minor| device::serves(*minor, ret)) else {
        return ret;
    };
    if ret >= 0 {
        // The image's empty file stood in for `/dev/null` or `/dev/zero`.
        if super::jail::current_root() != Some(false) {
            return ret;
        }
        if nr == NR_OPENAT {
            svc6(eventfd::NR_CLOSE, ret as u64, 0, 0, 0, 0, 0);
        }
    }
    if !judged {
        // From a rewritten call site: issue it again through the redirect
        // so a filter judges the application's call before it is served.
        return super::patch::judged_call(nr, a, b, c, d, e, 0);
    }
    if super::jail::current_root() != Some(false) {
        return ret;
    }
    match nr {
        NR_OPENAT => open(minor, c as u32),
        NR_FACCESSAT => device::access(c, 0, false),
        NR_FACCESSAT2 => device::access(c, d, true),
        NR_NEWFSTATAT if device::stat_flags_ok(d) => write_metadata(nr, c, minor),
        NR_STATX if abi::linux_statx::valid_request(c as u32, d as u32) => {
            write_metadata(nr, e, minor)
        }
        _ => -device::EINVAL,
    }
}

/// Write the device's stat (or statx) to `buf`; the caller's buffer.
fn write_metadata(nr: u64, buf: u64, minor: u8) -> i64 {
    let st = if minor == MINOR_CONSOLE {
        super::console::stat()
    } else {
        device::stat(minor)
    };
    // SAFETY: the caller's buffer (the placeholder's identical call already
    // wrote to it, or the call is the device's own; a fault is the caller's).
    unsafe {
        if nr == NR_STATX {
            let statx = abi::linux_statx::from_stat(&st);
            core::ptr::copy_nonoverlapping(statx.as_ptr(), buf as *mut u8, statx.len());
        } else {
            core::ptr::copy_nonoverlapping(st.as_ptr(), buf as *mut u8, st.len());
        }
    }
    0
}

#[cfg(recovery_diagnostic)]
pub(super) fn private_sink() -> i64 {
    open(device::MINOR_NULL, 2)
}

fn open(minor: u8, flags: u32) -> i64 {
    let kept = match device::open_flags(flags) {
        Ok(kept) => kept,
        Err(errno) => return errno,
    };
    let mut probe = 0u8;
    if !device::is_memory(minor)
        && svc6(NR_RANDOM_BYTES, (&raw mut probe) as u64, 1, 0, 0, 0, 0) == -ENODEV
    {
        return -ENODEV;
    }
    static NAME: [u8; 12] = *b"kgos-random\0";
    let cloexec = flags & device::O_CLOEXEC != 0;
    let fd = svc6(
        NR_MEMFD_CREATE,
        (&raw const NAME) as u64,
        if cloexec { MFD_CLOEXEC } else { 0 },
        0,
        0,
        0,
        0,
    );
    if is_error(fd) {
        return fd;
    }
    if fd as usize >= eventfd::MAX_NUMBER {
        svc6(eventfd::NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        return -24; // EMFILE
    }
    adopt(fd, word(minor, kept));
    fd
}

/// Fill `len` bytes at `buf` from the generator: the bytes written, or the
/// error of the first chunk (EAGAIN before the generator is ready).
pub(super) fn fill(buf: u64, len: usize) -> i64 {
    let mut done = 0;
    while done < len {
        let chunk = (len - done).min(RANDOM_CHUNK);
        let ret = svc6(NR_RANDOM_BYTES, buf + done as u64, chunk as u64, 0, 0, 0, 0);
        if is_error(ret) {
            if done != 0 {
                break;
            }
            return if ret == -ENODEV { -EAGAIN } else { ret };
        }
        done += chunk;
    }
    done as i64
}

/// A read of `len` bytes at `buf`: `/dev/null` has none, `/dev/zero` zeros
/// (written by the Kernel's guarded copy, so a bad buffer is EFAULT), a
/// random device the generator's.
fn read_device(minor: u8, buf: u64, len: usize) -> i64 {
    match minor {
        device::MINOR_NULL => 0,
        device::MINOR_ZERO => {
            let zeros = [0u8; abi::proc_self::MAX_COPY_BYTES_V1];
            let len = len.min(16 * zeros.len());
            let mut done = 0;
            while done < len {
                let chunk = (len - done).min(zeros.len());
                let ret = svc6(
                    abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
                    abi::proc_self::OP_COPY_V1,
                    zeros.as_ptr() as u64,
                    buf + done as u64,
                    chunk as u64,
                    0,
                    0,
                );
                if is_error(ret) {
                    return if done == 0 { ret } else { done as i64 };
                }
                done += chunk;
            }
            done as i64
        }
        #[cfg(recovery_diagnostic)]
        _ if super::contract::active() => {
            let mut bytes = [0; device::TRANSFER_MAX];
            let n = fill(bytes.as_mut_ptr() as u64, len.min(device::TRANSFER_MAX));
            super::contract::device(minor, buf, len, n, &mut bytes)
        }
        _ => fill(buf, len.min(device::TRANSFER_MAX)),
    }
}

/// The bytes of `iov[..count]` (at most 1024 vectors).
fn iovec_total(iov: u64, count: u64) -> usize {
    let mut total = 0usize;
    for i in 0..count.min(1024) {
        // SAFETY: the caller's iovec array (a fault is the caller's).
        let len = unsafe { ((iov + i * 16 + 8) as *const u64).read_unaligned() };
        total = total.saturating_add(len as usize);
    }
    total
}

/// The first non-empty iovec of `iov[..count]`.
fn first_iovec(iov: u64, count: u64) -> Option<(u64, usize)> {
    for i in 0..count.min(1024) {
        // SAFETY: the caller's iovec array (a fault is the caller's).
        let (base, len) = unsafe {
            let at = (iov + i * 16) as *const u64;
            (at.read_unaligned(), at.add(1).read_unaligned())
        };
        if len != 0 {
            return Some((base, len as usize));
        }
    }
    None
}

/// A call on a device number. Descriptor-table calls (close, dup, fcntl,
/// fstat) go to the placeholder, then the device answers. Transfers (read,
/// write, lseek) never touch the placeholder (a process with restricted
/// credentials may not read or write a memfd): one from a rewritten call
/// site is issued again through the redirect, so a filter judges it, and the
/// device answers the judged call.
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    let Some(word) = device_of(a).or_else(|| device_of(b).filter(|_| nr == eventfd::NR_DUP3))
    else {
        return svc6(nr, a, b, c, d, 0, 0);
    };
    let flags = word & FLAGS;
    match nr {
        eventfd::NR_CLOSE => {
            forget(a);
            svc6(nr, a, 0, 0, 0, 0, 0)
        }
        eventfd::NR_DUP => {
            let new = svc6(nr, a, 0, 0, 0, 0, 0);
            if !is_error(new) {
                adopt(new, word);
            }
            new
        }
        eventfd::NR_DUP3 => {
            let Some(source) = device_of(a) else {
                // Another number replaces a device number.
                let ret = if eventfd::owns(nr, a, b, c) {
                    eventfd::call(nr, a, b, c)
                } else {
                    let ret = svc6(nr, a, b, c, 0, 0, 0);
                    if !is_error(ret) {
                        super::epoll::copy_number(a, b);
                    }
                    ret
                };
                if !is_error(ret) {
                    forget(b);
                }
                return ret;
            };
            eventfd::make_room(b);
            let ret = svc6(nr, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                eventfd::forget_number(b);
                super::epoll::forget_number(b);
                adopt(b as i64, source);
            }
            ret
        }
        eventfd::NR_FCNTL => match b {
            F_GETFL => status_flags(a, word),
            F_SETFL => {
                let ret = svc6(nr, a, b, c, 0, 0, 0);
                if !is_error(ret) {
                    let keep = O_APPEND | O_NONBLOCK;
                    let next = flags & !keep | c as u32 & keep;
                    DEVICE_OF[a as usize].store(word & !FLAGS | next, Ordering::Release);
                }
                ret
            }
            F_DUPFD | F_DUPFD_CLOEXEC => {
                let new = svc6(nr, a, b, c, 0, 0, 0);
                if !is_error(new) {
                    adopt(new, word);
                }
                new
            }
            _ => svc6(nr, a, b, c, 0, 0, 0),
        },
        NR_FSTAT => fstat(a, b, word, judged),
        super::pty::NR_IOCTL => ioctl(a, b, c, judged),
        _ => transfer(nr, a, b, c, d, judged, word),
    }
}

/// F_GETFL of a device number: the Kernel's check, then the device's flags.
pub(super) fn status_flags(fd: u64, word: u32) -> i64 {
    let ret = svc6(eventfd::NR_FCNTL, fd, F_GETFL, 0, 0, 0, 0);
    if is_error(ret) {
        ret
    } else {
        i64::from(word & FLAGS)
    }
}

/// fstat of a device number: the placeholder's, then the device's metadata.
pub(super) fn fstat(fd: u64, buf: u64, word: u32, judged: bool) -> i64 {
    let ret = super::descriptor::kernel(NR_FSTAT, fd, buf, 0, 0, 0, 0, judged);
    if ret == 0 {
        write_metadata(NR_FSTAT, buf, minor_of(word));
    }
    ret
}

/// lseek, read(v), pread64, write(v) and pwrite64 on a device number with
/// device word `word`. A call from a rewritten site is issued again through
/// the redirect first, so a filter judges it.
pub(super) fn transfer(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool, word: u32) -> i64 {
    let flags = word & FLAGS;
    if is_console(word) {
        return console_transfer(nr, a, b, c, judged, flags);
    }
    if !judged {
        return super::patch::judged_call(nr, a, b, c, d, 0, 0);
    }
    if flags & O_PATH != 0 {
        return -EBADF;
    }
    match nr {
        NR_LSEEK => 0,
        eventfd::NR_READ | NR_PREAD64 if device::can_read(flags) => {
            read_device(minor_of(word), b, c as usize)
        }
        NR_READV if device::can_read(flags) => match first_iovec(b, c) {
            Some((base, len)) => read_device(minor_of(word), base, len),
            None => 0,
        },
        eventfd::NR_WRITE | NR_PWRITE64 | NR_WRITEV if device::can_write(flags) => {
            // Accepted and dropped: a memory device takes every byte.
            let memory = device::is_memory(minor_of(word));
            let len = match nr {
                NR_WRITEV if memory => iovec_total(b, c),
                NR_WRITEV => first_iovec(b, c).map_or(0, |(_, len)| len),
                _ => c as usize,
            };
            if memory {
                len.min(isize::MAX as usize) as i64
            } else {
                len.min(device::TRANSFER_MAX) as i64
            }
        }
        _ => -EBADF,
    }
}

/// Whether a device word is the console's (stage STD, `console.rs`).
pub(super) fn is_console(word: u32) -> bool {
    minor_of(word) == MINOR_CONSOLE
}

/// read(v), write(v), lseek and the positioned transfers on a console
/// number: end of file, the console's output, and ESPIPE (a terminal has no
/// position). A call from a rewritten site of a process that may have a
/// filter is issued again through the redirect first: its console write
/// stands for the call the filter judged (F1).
fn console_transfer(nr: u64, a: u64, b: u64, c: u64, judged: bool, flags: u32) -> i64 {
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, 0, 0, 0);
    }
    match nr {
        NR_LSEEK | NR_PREAD64 | NR_PWRITE64 => -ESPIPE,
        eventfd::NR_READ | NR_READV if device::can_read(flags) => 0,
        eventfd::NR_WRITE if device::can_write(flags) => super::console::write(a, b, c as usize),
        NR_WRITEV if device::can_write(flags) => super::console::writev(a, b, c),
        _ => -EBADF,
    }
}

/// A terminal request on a console number, after a filter judged it.
pub(super) fn ioctl(a: u64, b: u64, c: u64, judged: bool) -> i64 {
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(super::pty::NR_IOCTL, a, b, c, 0, 0, 0);
    }
    super::console::ioctl(b, c)
}

/// Device numbers to name in an exec hand-off note: (number, word) for each
/// number without close-on-exec (in a vfork child, its own numbers).
pub(super) fn surviving(view: Option<ChildView>, mut each: impl FnMut(i32, u32)) {
    if !any() {
        return;
    }
    for n in 0..eventfd::MAX_NUMBER as u64 {
        let shared_number = match view {
            Some(view) => view.resolve(n),
            None => Some(n),
        };
        let Some(word) = shared_number.and_then(device_of) else {
            continue;
        };
        if eventfd::survives_exec(n) {
            each(n as i32, word);
        }
    }
}

/// Marker page magic for a device number sent with SCM_RIGHTS.
const MARKER_MAGIC: u64 = u64::from_le_bytes(*b"KGURAND1");
const PAGE: u64 = 4096;
const PROT_READ: u64 = 1;
const PROT_RW: u64 = 3;
const MAP_SHARED: u64 = 1;

/// For a device number sent with SCM_RIGHTS: the second end of a new bell
/// pair (the shape of an eventfd triple's second member; its first end is
/// closed at once, nothing rings it) and a page naming the device, sent
/// after it (`rights.rs`); the sender closes both once the message is sent.
pub(super) fn marker(fd: u64) -> Option<(i32, i32)> {
    let word = device_of(fd)?;
    let bell = eventfd::bell_pair().ok()?;
    svc6(eventfd::NR_CLOSE, bell[0] as u64, 0, 0, 0, 0, 0);
    static NAME: [u8; 12] = *b"kgos-rmark\0\0";
    let m = svc6(
        NR_MEMFD_CREATE,
        (&raw const NAME) as u64,
        MFD_CLOEXEC,
        0,
        0,
        0,
        0,
    );
    let page = if is_error(m) {
        m
    } else if is_error(svc6(NR_FTRUNCATE, m as u64, PAGE, 0, 0, 0, 0)) {
        -1
    } else {
        super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0)
    };
    if is_error(page) {
        svc6(eventfd::NR_CLOSE, bell[1] as u64, 0, 0, 0, 0, 0);
        if !is_error(m) {
            svc6(eventfd::NR_CLOSE, m as u64, 0, 0, 0, 0, 0);
        }
        return None;
    }
    // SAFETY: a fresh shared page of PAGE bytes.
    unsafe {
        (page as *mut u64).write(MARKER_MAGIC);
        (page as *mut u32).add(2).write(word);
    }
    super::memory::own_unmap(page as u64, PAGE);
    Some((bell[1], m as i32))
}

/// The device word a received marker page `m` names.
pub(super) fn marker_word(m: i32) -> Option<u32> {
    if m < 0 {
        return None;
    }
    let page = super::memory::own_map(PAGE, PROT_READ, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return None;
    }
    // SAFETY: a mapped page of PAGE bytes.
    let (magic, word) = unsafe {
        (
            (page as *const u64).read(),
            (page as *const u32).add(2).read(),
        )
    };
    super::memory::own_unmap(page as u64, PAGE);
    (magic == MARKER_MAGIC && word & PRESENT != 0).then_some(word)
}
