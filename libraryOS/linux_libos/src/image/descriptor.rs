//! fstat and lseek of a Kernel descriptor (stage FD; rules in
//! `linux_libos::descriptor`).
//!
//! fstat, and newfstatat of an empty name with AT_EMPTY_PATH, read the
//! descriptor's record (674 `OP_FDS_V1`) and write the `struct stat` here,
//! after the Kernel's own check of the output (EFAULT for an output the
//! caller cannot write). A caller whose credentials were changed asks the
//! Kernel's fstat, whose permission table decides what it may see, as does
//! any caller for a device or another object the Kernel answers itself (a
//! claimed authenticator). lseek decodes whence against the record and
//! moves the position with the Kernel's one form (SEEK_SET, the previous
//! position returned); a position another holder of the description moved
//! in between is taken as the new base. statx of an empty name is fstat's
//! answer in statx's layout until statx is the libOS's newfstatat (stage M).
//! ioctl of a Kernel descriptor is ENOTTY (EBADF for a number not open)
//! from the same record (stage DISPATCH); a caller whose credentials were
//! changed keeps the ordinary refusal for a non-device. For a claimed
//! device, this image renders only the field its request is allowed to read.
//!
//! The application's own call is judged by a filter first: through the
//! redirect, or issued again through it from a rewritten site.
use abi::proc_self as wire;
use linux_libos::descriptor as rules;

use super::svc6;

const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const ENOSYS: i64 = 38;
/// How often a SEEK_CUR follows a position another holder moved.
const SEEK_TRIES: usize = 8;

/// Final socket result, after the networking, channel and monitor owners.
/// A vfork child cannot consult its parent's cached filter state.
pub(super) fn unclaimed_socket(nr: u64, args: [u64; 6], judged: bool, child: bool) -> i64 {
    let [a, b, c, d, e, f] = args;
    if !judged && (child || super::arm::rejudges()) {
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    rules::unclaimed_socket(
        nr,
        e,
        super::jail::jailed(),
        nr == 269 && super::ids::restricted(),
        || super::pipe::record_of(u64::from(a as u32)).is_some(),
    )
}

/// A Kernel descriptor's call: fstat, the empty name's stat and lseek are
/// answered here, any other is the Kernel's own. `judged` as `dispatch`'s:
/// a call answered here from a rewritten site is judged by a filter first.
#[allow(clippy::too_many_arguments)]
pub(super) fn kernel(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    if nr == linux_libos::direct_read::NR_GETDENTS64 {
        if !judged && (super::arm::rejudges() || super::clone::child().is_some()) {
            return super::patch::judged_call(nr, a, b, c, d, e, f);
        }
        return directory(a, b, c);
    }
    if nr == u64::from(abi::linux_descriptor::NR_FCNTL) && matches!(b, 5 | 6) {
        if !judged && (super::arm::rejudges() || super::clone::child().is_some()) {
            return super::patch::judged_call(nr, a, b, c, d, e, f);
        }
        return file_range(a, b, c);
    }
    let here = match nr {
        rules::NR_FSTAT | rules::NR_LSEEK | rules::NR_IOCTL => true,
        rules::NR_NEWFSTATAT => rules::empty_name_is_descriptor(nr, a, d, empty(b)),
        rules::NR_STATX => rules::empty_name_is_descriptor(nr, a, c, empty(b)),
        _ => false,
    };
    if !here {
        return svc6(nr, a, b, c, d, e, f);
    }
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    match nr {
        rules::NR_FSTAT => fstat(a, b),
        rules::NR_LSEEK => lseek(a, b as i64, c),
        rules::NR_IOCTL => ioctl(a, b, c),
        rules::NR_NEWFSTATAT => fstat(a, c),
        _ => {
            if !abi::linux_statx::valid_request(c as u32, d as u32) {
                return -rules::EINVAL;
            }
            let mut st = [0u8; abi::linux_stat::BYTES];
            let ret = fstat(a, st.as_mut_ptr() as u64);
            if ret != 0 {
                return ret;
            }
            super::values::write_checked(e, &abi::linux_statx::from_stat(&st))
        }
    }
}

/// Whether the caller's name at `at` is empty (a fault is the caller's).
fn empty(at: u64) -> bool {
    // SAFETY: the caller's name, its first byte.
    at >= 0x1000 && unsafe { (at as *const u8).read_volatile() } == 0
}

/// Descriptor `fd`'s record, or EBADF.
fn record(fd: u64) -> Result<wire::FdRecordV1, i64> {
    let number = i32::try_from(fd).map_err(|_| -rules::EBADF)?;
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
    if n < 0 {
        return Err(n);
    }
    (n == 1)
        .then(|| wire::FdRecordV1::from_bytes(&raw))
        .flatten()
        .filter(|record| record.number == number)
        .ok_or(-rules::EBADF)
}

// Only a successful claim enables an extra held-device probe on restricted
// fstat. A miss takes the original checked syscall, including inherited FDs.
static HAS_CLAIM: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The application sees the effective IDs of the same thread as its
/// other credential queries. Never write a stat before the device check.
fn hidraw_stat(out: u64) -> Option<i64> {
    let ids = super::ids::credentials().ok()?;
    let bytes = abi::linux_fido_sysfs::hidraw_stat(ids.uid[1], ids.gid[1]);
    Some(super::procself::copy_out(out, &bytes))
}

/// Only the residual path route calls this. Leave rewritten sites
/// requiring judgment and a shared vfork image on the original path.
pub(super) fn hidraw_path(nr: u64, name: u64, argument: u64, judged: bool) -> Option<i64> {
    use abi::fido_device as device;
    use rules::HidrawPath::*;
    if (!judged && super::arm::rejudges())
        || super::eventfd::filtered()
        || super::clone::vfork_active()
    {
        return None;
    }
    const N: usize = abi::linux_fido_sysfs::HIDRAW_NODE.len() + 1;
    let bytes = super::bootfs::short_name::<N>(name)?;
    let request = rules::hidraw_path(nr, &bytes, argument)?;
    let (op, word) = match request.claim() {
        Some(flags) => (device::CLAIM_V1, u64::from(flags)),
        None => (device::PROBE_V1, 0),
    };
    let ret = svc6(
        abi::syscall::SYS_EXO_FIDO_DEVICE_V1 as u64,
        device::OP_ENDPOINT_V1,
        op,
        word,
        0,
        0,
        0,
    );
    if ret < 0 {
        // An absent device may leave a boot name at this path. A disabled
        // endpoint or a newly installed filter also needs the ordinary call.
        return match -(ret as isize) {
            abi::errno::ENOENT
            | abi::errno::EOPNOTSUPP
            | abi::errno::EPERM
            | abi::errno::ENOSYS => None,
            _ => Some(ret),
        };
    }
    match request {
        Claim(_) => {
            HAS_CLAIM.store(true, core::sync::atomic::Ordering::Relaxed);
            Some(ret)
        }
        Metadata => hidraw_stat(argument),
        Reply(answer) => Some(answer),
    }
}

fn held_hidraw_stat(fd: u64, out: u64) -> Option<i64> {
    use abi::fido_device as device;
    if super::arm::rejudges() || super::clone::vfork_active() {
        return None;
    }
    // A descriptor class alone does not identify this device. The existing
    // field operation verifies the held claim, owner and generation.
    let ret = svc6(
        abi::syscall::SYS_EXO_FIDO_DEVICE_V1 as u64,
        device::OP_HANDLE_V1,
        fd,
        device::FIELD_PRESENT,
        0,
        0,
        0,
    );
    if ret == 0 { hidraw_stat(out) } else { None }
}

/// fstat(fd, out) of a Kernel descriptor.
pub(super) fn fstat(fd: u64, out: u64) -> i64 {
    if super::ids::restricted() {
        return super::procself::namespace_fd_stat(fd, out, 0)
            .or_else(|| {
                if HAS_CLAIM.load(core::sync::atomic::Ordering::Relaxed) {
                    held_hidraw_stat(fd, out)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| svc6(rules::NR_FSTAT, fd, out, 0, 0, 0, 0));
    }
    let record = match record(fd) {
        Ok(record) => record,
        Err(errno) => return errno,
    };
    if record.class == wire::CLASS_CHAR
        && let Some(ret) = held_hidraw_stat(fd, out)
    {
        return ret;
    }
    if matches!(record.class, wire::CLASS_CHAR | wire::CLASS_OTHER) {
        let ret = svc6(rules::NR_FSTAT, fd, out, 0, 0, 0, 0);
        if ret != -ENOSYS {
            return ret;
        }
    }
    match rules::stat(&record) {
        Ok(st) => super::values::write_checked(out, &st),
        Err(errno) => errno,
    }
}

/// ioctl(fd, request, arg) of a Kernel descriptor (`rules::ioctl`). The
/// number is Linux's unsigned int.
fn ioctl(fd: u64, request: u64, arg: u64) -> i64 {
    let class = match record(u64::from(fd as u32)) {
        Ok(record) => Some(record.class),
        Err(errno) if errno == -rules::EBADF => None,
        Err(errno) => return errno,
    };
    if let Some(answer) = rules::ioctl(class) {
        return if super::ids::restricted() {
            svc6(rules::NR_IOCTL, fd, request, arg, 0, 0, 0)
        } else {
            answer
        };
    }
    use abi::fido_device as device;
    let Some(field) = abi::linux_fido_sysfs::handle_field(request) else {
        return -rules::ENOTTY;
    };
    let query = |out, count| {
        svc6(
            abi::syscall::SYS_EXO_FIDO_DEVICE_V1 as u64,
            device::OP_HANDLE_V1,
            fd,
            field,
            out,
            count,
            0,
        )
    };
    if field == device::FIELD_DESCRIPTOR {
        let mut size = [0u8; 4];
        if super::procself::copy_in(arg, &mut size) != 0 {
            return -(abi::errno::EFAULT as i64);
        }
        let size = u32::from_le_bytes(size);
        if size > 4096 {
            return -rules::EINVAL;
        }
        let Some(out) = arg.checked_add(4) else {
            return -(abi::errno::EFAULT as i64);
        };
        return query(out, u64::from(size));
    }
    let value = query(0, 0);
    if value < 0 {
        return value;
    }
    let mut bytes = [0u8; 32];
    let Some((n, result)) = rules::hidraw_reply(request, value as u32, &mut bytes) else {
        return -rules::ENOTTY;
    };
    match super::procself::copy_out(arg, &bytes[..n]) {
        0 => result,
        errno => errno,
    }
}

/// lseek(fd, offset, whence) of a Kernel descriptor.
fn lseek(fd: u64, offset: i64, whence: u64) -> i64 {
    let record = match record(fd) {
        Ok(record) => record,
        Err(errno) => return errno,
    };
    if rules::unseekable(record.class) {
        return -rules::ESPIPE;
    }
    if record.class == wire::CLASS_FILE && record.state & wire::FD_STATE_STALE_V1 != 0 {
        return -rules::ESTALE;
    }
    // The position the next move should find, and the base of the target.
    let (mut expected, mut base) = (record.position, record.position);
    let mut target = 0;
    for _ in 0..SEEK_TRIES {
        target = match rules::seek_target(whence, offset, base, record.size) {
            Ok(target) => target,
            Err(errno) => return errno,
        };
        let previous = svc6(rules::NR_LSEEK, fd, target, rules::SEEK_SET, 0, 0, 0);
        if previous < 0 {
            return previous;
        }
        if whence != rules::SEEK_CUR || previous as u64 == expected {
            break;
        }
        // Another holder of the description moved it first: from there.
        (expected, base) = (target, previous as u64);
    }
    target as i64
}

/// A service file is handled before this fallback. Only boot descriptors
/// can reach the native byte-range table.
pub(super) fn file_range(fd: u64, cmd: u64, ptr: u64) -> i64 {
    let mut flock = [0u8; 32];
    if super::procself::copy_in(ptr, &mut flock) != 0 {
        return -(abi::errno::EFAULT as i64);
    }
    let Some(mut range) = rules::range_request(cmd, &flock) else {
        return -rules::EINVAL;
    };
    let result = svc6(
        NR_SELF,
        wire::OP_FILE_RANGE_V1,
        fd,
        cmd,
        ptr,
        range.as_mut_ptr() as u64,
        0,
    );
    if result < 0 || cmd != 5 {
        return result;
    }
    rules::range_reply(&mut flock, (result == 1).then_some(&range));
    super::procself::copy_out(ptr, &flock)
}

/// A shared cursor may move between the snapshot and commit. Only one
/// successful commit advances it, after copying complete rows to the caller.
#[inline(never)]
fn directory(fd: u64, dest: u64, count: u64) -> i64 {
    let mut snapshot = [0u8; wire::DIRECTORY_BYTES_V1];
    let mut answer = [0u8; wire::DIRECTORY_BYTES_V1];
    let room = (count as usize).min(answer.len() - wire::DIRECTORY_HEADER_V1);
    for _ in 0..8 {
        let n = svc6(
            NR_SELF,
            wire::OP_DIRECTORY_V1,
            fd,
            dest,
            count,
            snapshot.as_mut_ptr() as u64,
            0,
        );
        if n <= 0 {
            return n;
        }
        let Some(batch) = snapshot.get(..n as usize) else {
            return -rules::EINVAL;
        };
        let Some(progress) =
            rules::directory_records(batch, &mut answer[wire::DIRECTORY_HEADER_V1..][..room])
        else {
            return -rules::EINVAL;
        };
        answer[..wire::DIRECTORY_HEADER_V1].copy_from_slice(&snapshot[..wire::DIRECTORY_HEADER_V1]);
        let result = svc6(
            NR_SELF,
            wire::OP_DIRECTORY_V1,
            fd,
            dest,
            count,
            answer.as_ptr() as u64,
            progress,
        );
        if result != -(abi::errno::EAGAIN as i64) {
            return result;
        }
    }
    -(abi::errno::EAGAIN as i64)
}
