//! statfs, fstatfs, FIONBIO (stage M, small items) and posix_fadvise (rules
//! in `linux_libos::linux_values`).
//!
//! statfs and fstatfs: a caller whose credentials were changed (the
//! own-process facts, `ids.rs`) asks the Kernel first, whose permission table
//! refuses what it refuses and sends a read-only route's description to its
//! server; so does any caller for a workspace description (its route). What
//! lies on a volume is answered by its server, with the volume's own room; a
//! name through a descriptor that only names it. The answer is otherwise the
//! libOS's from the start, as it is after the
//! Kernel's ENOSYS (it has no handler): the name must stat (through this
//! dispatch, so the libOS's own names count) or the number be open (the
//! own-process facts; 0 to 2 count as open), then the fixed `struct statfs`
//! the Kernel used to write is written, checked by the Kernel first
//! (`values::write_checked`).
//!
//! FIONBIO is F_GETFL and F_SETFL with O_NONBLOCK changed, through this
//! dispatch: a libOS object (an eventfd, a SEQPACKET end) changes its own
//! mode, a Kernel descriptor follows F_SETFL's own rules. The flag is the
//! caller's int (a fault is the caller's; a null one is EFAULT).
//!
//! posix_fadvise asks what the number is through this dispatch's own fstat,
//! so an object of the libOS is no FIFO even where a pipe carries it.
use linux_libos::linux_values as rules;

use super::svc6;

pub(super) const NR_STATFS: u64 = 43;
pub(super) const NR_FSTATFS: u64 = 44;
pub(super) const NR_FADVISE64: u64 = 223;
const NR_FSTAT: u64 = 80;
const NR_IOCTL: u64 = 29;
const NR_OPENAT: u64 = 56;
const NR_CLOSE: u64 = 57;
const O_PATH: u64 = 0o10000000;
const O_CLOEXEC: u64 = 0o2000000;
const NR_FCNTL: u64 = 25;
const NR_NEWFSTATAT: u64 = 79;
const FIONBIO: u64 = 0x5421;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const O_NONBLOCK: u64 = 0x800;
const AT_FDCWD: u64 = -100i64 as u64;
const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const ENOSYS: i64 = 38;
/// The lowest address a flag may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;
/// Bytes of a `struct stat` (the name check's own output). `st_mode` is the
/// 32-bit word at 16.
const STAT_BYTES: usize = 128;
const S_IFMT: u32 = 0o170000;
const S_IFIFO: u32 = 0o010000;

/// Whether the call is answered here (ioctl(fd, request, arg)).
pub(super) fn owns(nr: u64, b: u64) -> bool {
    matches!(nr, NR_STATFS | NR_FSTATFS | NR_FADVISE64) || (nr == NR_IOCTL && b == FIONBIO)
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    match nr {
        NR_IOCTL => fionbio(a, c, judged),
        NR_FADVISE64 => advise(a, c as i64, d as u32, judged),
        _ => statfs(nr, a, b, judged),
    }
}

fn advise(fd: u64, len: i64, advice: u32, judged: bool) -> i64 {
    // An O_PATH descriptor has a stat but no content to advise about.
    if super::descriptor::path_only(fd) {
        return -EBADF;
    }
    let mut st = [0u8; STAT_BYTES];
    let ret = super::dispatch(NR_FSTAT, fd, (&raw mut st) as u64, 0, 0, 0, 0, judged);
    if ret < 0 {
        return ret;
    }
    let mode = u32::from_le_bytes([st[16], st[17], st[18], st[19]]);
    rules::file_advice(mode & S_IFMT == S_IFIFO, len, advice)
}

/// The class of the caller's descriptor `fd` (`abi::proc_self`), or `None`
/// for a number that is not open.
fn class_of(fd: u64) -> Option<u16> {
    let ret = svc6(NR_PROC_SELF, abi::proc_self::OP_FD_NAME_V1, fd, 0, 0, 0, 0);
    abi::proc_self::split_fd_name(ret).map(|(class, _)| class)
}

/// Whether the Kernel decides first: its permission table for a caller with
/// changed credentials, a workspace description's route for any caller.
fn kernel_first(class: Option<u16>) -> bool {
    class == Some(abi::proc_self::CLASS_WORKSPACE) || super::ids::restricted()
}

fn statfs(nr: u64, target: u64, buf: u64, judged: bool) -> i64 {
    let class = (nr == NR_FSTATFS).then(|| class_of(target)).flatten();
    // A bound workspace description's is its server's answer (stage 5c-4).
    // A writable mount has none (EOPNOTSUPP): the values below.
    if class == Some(abi::proc_self::CLASS_WORKSPACE)
        && let Some(ret) = super::direct::call(nr, target, buf, 0, 0, 0, judged)
        && ret != -(abi::errno::EOPNOTSUPP as i64)
    {
        return ret;
    }
    if kernel_first(class) {
        let ret = svc6(nr, target, buf, 0, 0, 0, 0);
        if ret != -ENOSYS {
            return ret;
        }
    }
    if nr == NR_STATFS {
        let mut st = [0u8; STAT_BYTES];
        let ret = super::dispatch(
            NR_NEWFSTATAT,
            AT_FDCWD,
            target,
            (&raw mut st) as u64,
            0,
            0,
            0,
            judged,
        );
        if ret < 0 {
            return ret;
        }
        let named = O_PATH | O_CLOEXEC;
        let fd = super::dispatch(NR_OPENAT, AT_FDCWD, target, named, 0, 0, 0, judged);
        if fd >= 0 {
            let ret = statfs(NR_FSTATFS, fd as u64, buf, judged);
            super::dispatch(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0, judged);
            return ret;
        }
    } else {
        if let Some(ret) = super::files::fd_call(nr, target, buf, 0, 0, 0, 0) {
            return ret;
        }
        let fd = target as i32;
        if fd < 0 || (fd > 2 && class.is_none()) {
            return -EBADF;
        }
    }
    if buf == 0 {
        return -EFAULT;
    }
    super::values::write_checked(buf, &rules::STATFS)
}

fn fionbio(fd: u64, arg: u64, judged: bool) -> i64 {
    if arg < FIRST_PAGE {
        return -EFAULT;
    }
    // SAFETY: the caller's int (a fault is the caller's).
    let on = unsafe { (arg as *const i32).read_unaligned() } != 0;
    let flags = super::dispatch(NR_FCNTL, fd, F_GETFL, 0, 0, 0, 0, judged);
    if flags < 0 {
        return flags;
    }
    let flags = flags as u64;
    let next = if on {
        flags | O_NONBLOCK
    } else {
        flags & !O_NONBLOCK
    };
    let ret = super::dispatch(NR_FCNTL, fd, F_SETFL, next, 0, 0, 0, judged);
    if ret < 0 { ret } else { 0 }
}

pub(super) const NR_SYNC_FILE_RANGE: u64 = 84;
const NR_FSYNC: u64 = 82;
const NR_FDATASYNC: u64 = 83;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const EINVAL: i64 = 22;
/// sync_file_range's flags: WAIT_BEFORE, WRITE and WAIT_AFTER.
const SYNC_FILE_RANGE_FLAGS: u64 = 1 | 2 | 4;

/// fsync, fdatasync and sync_file_range of a descriptor no server of the
/// libOS holds (`direct.rs` comes first).
pub(super) fn flushes(nr: u64) -> bool {
    matches!(nr, NR_FSYNC | NR_FDATASYNC | NR_SYNC_FILE_RANGE)
}

/// The Kernel decides first only as for statfs (`kernel_first`); otherwise,
/// as after its ENOSYS, nothing is flushed, as before: a file, directory or
/// memory file of the caller's table is 0, another kind EINVAL, a number
/// not open EBADF (the class from the Kernel's own-process facts, 674).
/// sync_file_range checks its range and flags first and is then fdatasync
/// through this dispatch, so a description a server holds (a file of the
/// LinuxCompat mount, `direct.rs`) is that server's, as its fsync is. Never
/// a persistence proof.
pub(super) fn flush(nr: u64, fd: u64, offset: u64, len: u64, flags: u64, judged: bool) -> i64 {
    if nr == NR_SYNC_FILE_RANGE
        && ((offset as i64) < 0 || (len as i64) < 0 || flags & !SYNC_FILE_RANGE_FLAGS != 0)
    {
        return -EINVAL;
    }
    if super::descriptor::path_only(fd) {
        return -EBADF;
    }
    let class = class_of(fd);
    if kernel_first(class) {
        let ret = svc6(nr, fd, offset, len, flags, 0, 0);
        if ret != -ENOSYS {
            return ret;
        }
    }
    if nr == NR_SYNC_FILE_RANGE {
        return super::dispatch(NR_FDATASYNC, fd, 0, 0, 0, 0, 0, judged);
    }
    match class {
        None => -EBADF,
        Some(class) if rules::flushes_class(class) => 0,
        Some(_) => -EINVAL,
    }
}
