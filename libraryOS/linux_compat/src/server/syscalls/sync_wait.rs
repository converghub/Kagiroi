use crate::api::errno_translate;
use crate::arch::{linux_abi_syscall2, linux_abi_syscall6};
use crate::fd_registry::FdTarget;
use crate::raw_linux_syscall::NR_PPOLL;
use crate::{Error, Result};
use libos_common::ipc::epoll::{EPOLLIN, EPOLLOUT};
use libos_common::ipc::socket::LOCAL_SOCKET_HUP;
use libos_common::ipc::timerfd::{TimerDuration, TimerSpec};

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "wasm32"
)))]
compile_error!("linux_compat sync_wait raw syscall constants need explicit target support");

#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_FUTEX: usize = 98;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_SET_ROBUST_LIST: usize = 99;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_EVENTFD2: usize = 19;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_TIMERFD_CREATE: usize = 85;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_TIMERFD_SETTIME: usize = 86;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_TIMERFD_GETTIME: usize = 87;

#[cfg(target_arch = "x86_64")]
const NR_FUTEX: usize = 202;
#[cfg(target_arch = "x86_64")]
const NR_SET_ROBUST_LIST: usize = 273;
#[cfg(target_arch = "x86_64")]
const NR_EVENTFD: usize = 284;
#[cfg(target_arch = "x86_64")]
const NR_EVENTFD2: usize = 290;
#[cfg(target_arch = "x86_64")]
const NR_TIMERFD_CREATE: usize = 283;
#[cfg(target_arch = "x86_64")]
const NR_TIMERFD_SETTIME: usize = 286;
#[cfg(target_arch = "x86_64")]
const NR_TIMERFD_GETTIME: usize = 287;

const FUTEX_CMD_MASK: u32 = 0x7f;
const FUTEX_PRIVATE_FLAG: u32 = 0x80;
const FUTEX_CLOCK_REALTIME: u32 = 0x100;
const FUTEX_WAIT: u32 = 0;
const FUTEX_WAKE: u32 = 1;
const FUTEX_WAIT_BITSET: u32 = 9;
const FUTEX_WAKE_BITSET: u32 = 10;

const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;

const EFD_SEMAPHORE: u32 = 0x1;
const EFD_NONBLOCK: u32 = 0x0000_0800;
const EFD_CLOEXEC: u32 = 0x0008_0000;
const EVENTFD_ALLOWED_FLAGS: u32 = EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC;
const CLOCK_MONOTONIC: i32 = 1;
const TFD_NONBLOCK: u32 = 0x0000_0800;
const TFD_CLOEXEC: u32 = 0x0008_0000;
const TIMERFD_CREATE_ALLOWED_FLAGS: u32 = TFD_NONBLOCK | TFD_CLOEXEC;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
struct LinuxTimespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
struct LinuxItimerspec {
    it_interval: LinuxTimespec,
    it_value: LinuxTimespec,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
struct LinuxPollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

impl LinuxTimespec {
    fn validate(self) -> Result<()> {
        if self.tv_sec < 0 || self.tv_nsec < 0 || self.tv_nsec >= 1_000_000_000 {
            return Err(Error::InvalidArgument);
        }
        Ok(())
    }

    fn is_zero(self) -> bool {
        self.tv_sec == 0 && self.tv_nsec == 0
    }

    fn into_timer_duration(self) -> TimerDuration {
        TimerDuration::new(self.tv_sec, self.tv_nsec)
    }

    fn from_timer_duration(duration: TimerDuration) -> Self {
        Self {
            tv_sec: duration.tv_sec,
            tv_nsec: duration.tv_nsec,
        }
    }
}

impl LinuxItimerspec {
    fn into_timer_spec(self) -> TimerSpec {
        TimerSpec::new(
            self.it_interval.into_timer_duration(),
            self.it_value.into_timer_duration(),
        )
    }

    fn from_timer_spec(spec: TimerSpec) -> Self {
        Self {
            it_interval: LinuxTimespec::from_timer_duration(spec.interval),
            it_value: LinuxTimespec::from_timer_duration(spec.value),
        }
    }
}

#[inline]
fn validate_ppoll_args(args: [u64; 6]) -> Result<()> {
    let fds_ptr = args[0];
    let nfds = args[1] as usize;
    if nfds > 0 && fds_ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

#[inline]
fn host_poll_snapshot(raw_fd: i32, events: i16) -> Result<i16> {
    let mut host_item = LinuxPollFd {
        fd: raw_fd,
        events,
        revents: 0,
    };
    let zero_timeout = LinuxTimespec::default();
    let ret = unsafe {
        linux_abi_syscall6(
            NR_PPOLL,
            (&mut host_item as *mut LinuxPollFd) as usize,
            1,
            (&zero_timeout as *const LinuxTimespec) as usize,
            0,
            0,
            0,
        )
    };
    match errno_translate(ret) {
        Ok(_) => Ok(host_item.revents),
        Err(Error::InvalidArgument) | Err(Error::NotFound) => Ok(POLLNVAL),
        Err(err) => Err(err),
    }
}

#[inline]
fn validate_futex_args(args: [u64; 6]) -> Result<()> {
    if args[0] == 0 {
        return Err(Error::InvalidArgument);
    }
    if (args[0] & 0b11) != 0 {
        return Err(Error::InvalidArgument);
    }
    let op = u32::try_from(args[1]).map_err(|_| Error::InvalidArgument)?;
    let cmd = op & FUTEX_CMD_MASK;
    let option_bits = op & !FUTEX_CMD_MASK;
    if (option_bits & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME)) != 0 {
        return Err(Error::InvalidArgument);
    }
    if (option_bits & FUTEX_CLOCK_REALTIME) != 0 && !matches!(cmd, FUTEX_WAIT | FUTEX_WAIT_BITSET) {
        return Err(Error::InvalidArgument);
    }
    match cmd {
        FUTEX_WAIT | FUTEX_WAKE | FUTEX_WAIT_BITSET | FUTEX_WAKE_BITSET => {}
        _ => return Err(Error::InvalidArgument),
    }
    if matches!(cmd, FUTEX_WAIT_BITSET | FUTEX_WAKE_BITSET) && args[5] == 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

#[inline]
fn validate_eventfd_initval(initval: u64) -> Result<u32> {
    u32::try_from(initval).map_err(|_| Error::InvalidArgument)
}

#[inline]
fn validate_eventfd2_args(args: [u64; 6]) -> Result<(u32, u32)> {
    let initval = validate_eventfd_initval(args[0])?;
    let flags = u32::try_from(args[1]).map_err(|_| Error::InvalidArgument)?;
    if (flags & !EVENTFD_ALLOWED_FLAGS) != 0 {
        return Err(Error::InvalidArgument);
    }
    Ok((initval, flags))
}

#[inline]
fn validate_timerfd_create_args(args: [u64; 6]) -> Result<(i32, u32)> {
    let clock_id = i32::try_from(args[0]).map_err(|_| Error::InvalidArgument)?;
    let flags = u32::try_from(args[1]).map_err(|_| Error::InvalidArgument)?;
    if clock_id != CLOCK_MONOTONIC {
        return Err(Error::InvalidArgument);
    }
    if (flags & !TIMERFD_CREATE_ALLOWED_FLAGS) != 0 {
        return Err(Error::InvalidArgument);
    }
    Ok((clock_id, flags))
}

#[inline]
fn handle_ppoll(args: [u64; 6]) -> Result<usize> {
    validate_ppoll_args(args)?;
    let fds_ptr = args[0] as *mut LinuxPollFd;
    let nfds = usize::try_from(args[1]).map_err(|_| Error::InvalidArgument)?;
    if nfds == 0 {
        return Ok(0);
    }
    if args[3] != 0 || args[4] != 0 {
        return Err(Error::InvalidArgument);
    }
    if args[2] != 0 {
        let timeout = unsafe { (args[2] as *const LinuxTimespec).read_unaligned() };
        timeout.validate()?;
    }

    let mut ready = 0usize;
    for idx in 0..nfds {
        let item_ptr = unsafe { fds_ptr.add(idx) };
        let mut item = unsafe { item_ptr.read_unaligned() };
        item.revents = 0;

        if item.fd >= 0 {
            match crate::fd_registry::resolve(item.fd) {
                Ok(FdTarget::NativeIpc(_)) => {
                    let readiness = crate::fd_poll_readiness(item.fd)?;
                    item.revents = native_readiness_to_poll(readiness, item.events);
                }
                Ok(FdTarget::RawHost(raw_fd)) | Ok(FdTarget::Stdio(raw_fd)) => {
                    item.revents = host_poll_snapshot(raw_fd, item.events)?;
                }
                Ok(FdTarget::Fs(_)) | Err(Error::NotFound) => {
                    item.revents = POLLNVAL;
                }
                Err(err) => return Err(err),
            }
            if item.revents != 0 {
                ready = ready.checked_add(1).ok_or(Error::InvalidArgument)?;
            }
        }

        unsafe {
            item_ptr.write_unaligned(item);
        }
    }
    Ok(ready)
}

#[inline]
fn handle_futex(args: [u64; 6]) -> Result<usize> {
    validate_futex_args(args)?;
    let cmd = (args[1] as u32) & FUTEX_CMD_MASK;
    match cmd {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => handle_futex_wait(args),
        FUTEX_WAKE | FUTEX_WAKE_BITSET => Ok(0),
        _ => Err(Error::InvalidArgument),
    }
}

#[inline]
fn handle_futex_wait(args: [u64; 6]) -> Result<usize> {
    let actual = unsafe { (args[0] as *const u32).read_unaligned() };
    let expected = u32::try_from(args[2]).map_err(|_| Error::InvalidArgument)?;
    if actual != expected {
        return Err(Error::WouldBlock);
    }
    if args[3] != 0 {
        let timeout = unsafe { (args[3] as *const LinuxTimespec).read_unaligned() };
        timeout.validate()?;
        if timeout.is_zero() {
            return Err(Error::WouldBlock);
        }
    }
    Err(Error::WouldBlock)
}

#[inline]
fn native_readiness_to_poll(readiness: u32, requested: i16) -> i16 {
    let mut out = 0i16;
    if (requested & POLLIN) != 0 && (readiness & EPOLLIN) != 0 {
        out |= POLLIN;
    }
    if (requested & POLLOUT) != 0 && (readiness & EPOLLOUT) != 0 {
        out |= POLLOUT;
    }
    if (readiness & LOCAL_SOCKET_HUP) != 0 {
        out |= POLLHUP;
    }
    out
}

#[inline]
#[cfg(target_arch = "x86_64")]
fn handle_eventfd(args: [u64; 6]) -> Result<usize> {
    let initval = validate_eventfd_initval(args[0])?;
    crate::eventfd_create_with_flags(u64::from(initval), false, false, false).map(|fd| fd as usize)
}

#[inline]
fn handle_eventfd2(args: [u64; 6]) -> Result<usize> {
    let (initval, flags) = validate_eventfd2_args(args)?;
    crate::eventfd_create_with_flags(
        u64::from(initval),
        (flags & EFD_NONBLOCK) != 0,
        (flags & EFD_CLOEXEC) != 0,
        (flags & EFD_SEMAPHORE) != 0,
    )
    .map(|fd| fd as usize)
}

#[inline]
fn handle_timerfd_create(args: [u64; 6]) -> Result<usize> {
    let (clock_id, flags) = validate_timerfd_create_args(args)?;
    crate::timerfd_create_with_flags(
        clock_id,
        (flags & TFD_NONBLOCK) != 0,
        (flags & TFD_CLOEXEC) != 0,
    )
    .map(|fd| fd as usize)
}

#[inline]
fn handle_timerfd_settime(args: [u64; 6]) -> Result<usize> {
    let fd = i32::try_from(args[0]).map_err(|_| Error::InvalidArgument)?;
    let flags = u32::try_from(args[1]).map_err(|_| Error::InvalidArgument)?;
    if flags != 0 {
        return Err(Error::InvalidArgument);
    }
    let new_value_ptr = args[2] as *const LinuxItimerspec;
    let old_value_ptr = args[3] as *mut LinuxItimerspec;
    if new_value_ptr.is_null() {
        return Err(Error::InvalidArgument);
    }

    let new_value = unsafe { new_value_ptr.read_unaligned() }.into_timer_spec();
    let mut old_value = TimerSpec::disarmed();
    let old_out = if old_value_ptr.is_null() {
        None
    } else {
        Some(&mut old_value)
    };
    crate::timerfd_settime(fd, flags, new_value, old_out)?;
    if !old_value_ptr.is_null() {
        unsafe {
            old_value_ptr.write_unaligned(LinuxItimerspec::from_timer_spec(old_value));
        }
    }
    Ok(0)
}

#[inline]
fn handle_timerfd_gettime(args: [u64; 6]) -> Result<usize> {
    let fd = i32::try_from(args[0]).map_err(|_| Error::InvalidArgument)?;
    let curr_value_ptr = args[1] as *mut LinuxItimerspec;
    if curr_value_ptr.is_null() {
        return Err(Error::InvalidArgument);
    }
    let current = crate::timerfd_gettime(fd)?;
    unsafe {
        curr_value_ptr.write_unaligned(LinuxItimerspec::from_timer_spec(current));
    }
    Ok(0)
}

#[inline]
fn handle_set_robust_list(args: [u64; 6]) -> Result<usize> {
    let head_ptr = args[0];
    let len = args[1] as usize;
    let robust_head_len = core::mem::size_of::<usize>() * 3;
    if head_ptr == 0 || len != robust_head_len {
        return Err(Error::InvalidArgument);
    }
    let ret = unsafe { linux_abi_syscall2(NR_SET_ROBUST_LIST, head_ptr as usize, len) };
    errno_translate(ret)
}

pub fn handle_sync_wait(nr: usize, args: [u64; 6]) -> Result<usize> {
    #[cfg(target_arch = "x86_64")]
    if nr == NR_EVENTFD {
        return handle_eventfd(args);
    }
    if nr == NR_EVENTFD2 {
        return handle_eventfd2(args);
    }
    if nr == NR_TIMERFD_CREATE {
        return handle_timerfd_create(args);
    }
    if nr == NR_TIMERFD_SETTIME {
        return handle_timerfd_settime(args);
    }
    if nr == NR_TIMERFD_GETTIME {
        return handle_timerfd_gettime(args);
    }

    match nr {
        NR_PPOLL => handle_ppoll(args),
        NR_FUTEX => handle_futex(args),
        NR_SET_ROBUST_LIST => handle_set_robust_list(args),
        _ => Err(Error::NotFound),
    }
}
