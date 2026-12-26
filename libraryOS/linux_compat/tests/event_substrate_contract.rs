#![cfg(feature = "linux-compat-server")]

use libos_common::ipc::{
    epoll::{EPOLLIN, EPOLLOUT},
    fd_table::{FdDescriptorFlags, FdKind, FdStatusFlags},
    shm_ring::IPC_RING_CAPACITY,
    socket::LOCAL_SOCKET_HUP,
    timerfd::{TimerDuration, TimerFd, TimerSpec},
};
use linux_compat::Error;
use linux_compat::server::syscalls::dispatch::dispatch_linux_syscall;
#[cfg(target_os = "linux")]
use std::fs::File;
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::fd::IntoRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;

const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
const SOCK_NONBLOCK: u64 = 0x0000_0800;
const SOCK_CLOEXEC: u64 = 0x0008_0000;
const EFD_SEMAPHORE: u64 = 0x1;
const EFD_NONBLOCK: u64 = 0x0000_0800;
const EFD_CLOEXEC: u64 = 0x0008_0000;
const CLOCK_MONOTONIC: u64 = 1;
const TFD_NONBLOCK: u64 = 0x0000_0800;
const TFD_CLOEXEC: u64 = 0x0008_0000;
const MSG_DONTWAIT: u64 = 0x0000_0040;
const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
#[cfg(target_os = "linux")]
const SO_PASSCRED: i32 = 16;
#[cfg(target_os = "linux")]
const SCM_CREDENTIALS: i32 = 2;
#[cfg(target_os = "linux")]
const MSG_CTRUNC: i32 = 0x8;
const FUTEX_PRIVATE_FLAG: u64 = 0x80;
const FUTEX_CLOCK_REALTIME: u64 = 0x100;
const FUTEX_WAIT: u64 = 0;
const FUTEX_WAKE: u64 = 1;
const FUTEX_WAIT_BITSET: u64 = 9;
const FUTEX_WAKE_BITSET: u64 = 10;
const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;
const F_DUPFD: u64 = 0;
const F_GETFD: u64 = 1;
const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const F_DUPFD_CLOEXEC: u64 = 1030;
const FD_CLOEXEC: u64 = 1;
const O_NONBLOCK: u64 = 0x0000_0800;
const O_APPEND: u64 = 0x0000_0400;
#[cfg(target_os = "linux")]
const MAX_SCM_RIGHTS_COUNT: usize = linux_compat::unix_socket::MAX_SCM_RIGHTS_COUNT;

#[cfg(target_arch = "aarch64")]
const NR_READ: usize = 63;
#[cfg(not(target_arch = "aarch64"))]
const NR_READ: usize = 0;

#[cfg(target_arch = "aarch64")]
const NR_WRITE: usize = 64;
#[cfg(not(target_arch = "aarch64"))]
const NR_WRITE: usize = 1;

#[cfg(target_arch = "aarch64")]
const NR_FCNTL: usize = 25;
#[cfg(not(target_arch = "aarch64"))]
const NR_FCNTL: usize = 72;

#[cfg(target_arch = "aarch64")]
const NR_EPOLL_CREATE1: usize = 20;
#[cfg(not(target_arch = "aarch64"))]
const NR_EPOLL_CREATE1: usize = 291;

#[cfg(target_arch = "aarch64")]
const NR_EPOLL_CTL: usize = 21;
#[cfg(not(target_arch = "aarch64"))]
const NR_EPOLL_CTL: usize = 233;

#[cfg(target_arch = "aarch64")]
const NR_EPOLL_PWAIT: usize = 22;
#[cfg(not(target_arch = "aarch64"))]
const NR_EPOLL_PWAIT: usize = 281;

#[cfg(target_arch = "aarch64")]
const NR_PPOLL: usize = 73;
#[cfg(not(target_arch = "aarch64"))]
const NR_PPOLL: usize = 271;

#[cfg(target_arch = "aarch64")]
const NR_FUTEX: usize = 98;
#[cfg(not(target_arch = "aarch64"))]
const NR_FUTEX: usize = 202;

#[cfg(target_arch = "aarch64")]
const NR_EVENTFD2: usize = 19;
#[cfg(not(target_arch = "aarch64"))]
const NR_EVENTFD2: usize = 290;

#[cfg(not(target_arch = "aarch64"))]
const NR_EVENTFD: usize = 284;

#[cfg(target_arch = "aarch64")]
const NR_TIMERFD_CREATE: usize = 85;
#[cfg(not(target_arch = "aarch64"))]
const NR_TIMERFD_CREATE: usize = 283;

#[cfg(target_arch = "aarch64")]
const NR_TIMERFD_SETTIME: usize = 86;
#[cfg(not(target_arch = "aarch64"))]
const NR_TIMERFD_SETTIME: usize = 286;

#[cfg(target_arch = "aarch64")]
const NR_TIMERFD_GETTIME: usize = 87;
#[cfg(not(target_arch = "aarch64"))]
const NR_TIMERFD_GETTIME: usize = 287;

#[cfg(target_arch = "aarch64")]
const NR_SOCKETPAIR: usize = 199;
#[cfg(not(target_arch = "aarch64"))]
const NR_SOCKETPAIR: usize = 53;

#[cfg(target_arch = "aarch64")]
const NR_SENDMSG: usize = 211;
#[cfg(not(target_arch = "aarch64"))]
const NR_SENDMSG: usize = 46;

#[cfg(target_arch = "aarch64")]
const NR_RECVMSG: usize = 212;
#[cfg(not(target_arch = "aarch64"))]
const NR_RECVMSG: usize = 47;

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxIovec {
    iov_base: u64,
    iov_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxMsghdr {
    msg_name: u64,
    msg_namelen: u32,
    __pad1: u32,
    msg_iov: u64,
    msg_iovlen: u64,
    msg_control: u64,
    msg_controllen: u64,
    msg_flags: u32,
    __pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxCmsghdr {
    cmsg_len: usize,
    cmsg_level: i32,
    cmsg_type: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LinuxTimespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LinuxItimerspec {
    it_interval: LinuxTimespec,
    it_value: LinuxTimespec,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LinuxPollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct HostIovec {
    iov_base: *mut std::ffi::c_void,
    iov_len: usize,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct HostMsghdr {
    msg_name: *mut std::ffi::c_void,
    msg_namelen: u32,
    msg_iov: *mut HostIovec,
    msg_iovlen: usize,
    msg_control: *mut std::ffi::c_void,
    msg_controllen: usize,
    msg_flags: i32,
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn sendmsg(fd: i32, msg: *const HostMsghdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut HostMsghdr, flags: i32) -> isize;
    fn setsockopt(
        fd: i32,
        level: i32,
        optname: i32,
        optval: *const std::ffi::c_void,
        optlen: u32,
    ) -> i32;
}

#[cfg(target_os = "linux")]
static RAW_RUNTIME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "linux")]
const RAW_FD_SKEW_GUARD_COUNT: usize = 16;

#[cfg(target_os = "linux")]
fn open_fd_skew_guard(count: usize) -> Vec<File> {
    (0..count)
        .map(|_| File::open("/dev/null").expect("open /dev/null fd skew guard"))
        .collect()
}

#[cfg(target_os = "linux")]
struct RawRuntimeTest {
    _guard: std::sync::MutexGuard<'static, ()>,
    _skew_guard: Vec<File>,
}

#[cfg(target_os = "linux")]
impl RawRuntimeTest {
    fn register_raw_host_fd(&self, raw_fd: i32, label: &str) -> i32 {
        let external_fd = linux_compat::register_raw_host_fd(raw_fd).expect(label);
        assert_ne!(
            external_fd, raw_fd,
            "{label}: external fd must differ from raw host fd under skew"
        );
        external_fd
    }
}

#[cfg(target_os = "linux")]
fn serialized_raw_runtime() -> RawRuntimeTest {
    let guard = RAW_RUNTIME_TEST_LOCK.lock().expect("raw runtime test lock");
    linux_compat::test_reset_all();
    linux_compat::set_native_call_for_test(host_channel_call);
    let skew_guard = open_fd_skew_guard(RAW_FD_SKEW_GUARD_COUNT);
    RawRuntimeTest {
        _guard: guard,
        _skew_guard: skew_guard,
    }
}

struct TelemetryHookGuard;

impl Drop for TelemetryHookGuard {
    fn drop(&mut self) {
        libos_common::set_query_telemetry_hook(None);
    }
}

fn telemetry_tick_2() -> libos_common::Result<abi::TelemetryV1> {
    let mut telemetry = abi::TelemetryV1::default();
    telemetry.version = 1;
    telemetry.scheduler_ticks = 2;
    Ok(telemetry)
}

fn dispatch_err(nr: usize, args: [u64; 6]) -> Error {
    match dispatch_linux_syscall(nr, args) {
        Some(Err(err)) => err,
        other => panic!("expected fail-closed dispatch for nr {nr}, got {other:?}"),
    }
}

fn assert_invalid(nr: usize, args: [u64; 6]) {
    assert_eq!(dispatch_err(nr, args), Error::InvalidArgument);
}

fn read_eventfd_u64(fd: i32) -> linux_compat::Result<u64> {
    let mut buf = [0u8; core::mem::size_of::<u64>()];
    linux_compat::fd_read(fd, &mut buf)?;
    Ok(u64::from_le_bytes(buf))
}

fn read_timerfd_u64(timerfd: &mut TimerFd, now_ms: u64) -> linux_compat::Result<u64> {
    let mut buf = [0u8; core::mem::size_of::<u64>()];
    timerfd.read_at_ms(&mut buf, now_ms)?;
    Ok(u64::from_le_bytes(buf))
}

fn fcntl(fd: i32, cmd: u64, arg: u64) -> Option<linux_compat::Result<usize>> {
    dispatch_linux_syscall(NR_FCNTL, [fd as u64, cmd, arg, 0, 0, 0])
}

fn align_up(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    (value + (align - 1)) & !(align - 1)
}

#[test]
fn epoll_event_substrate_rejects_unknown_or_incomplete_inputs() {
    assert_invalid(NR_EPOLL_CREATE1, [0xdead_beef, 0, 0, 0, 0, 0]);

    const EPOLL_CTL_ADD: u64 = 1;
    assert_invalid(NR_EPOLL_CTL, [3, EPOLL_CTL_ADD, 4, 0, 0, 0]);
    assert_invalid(NR_EPOLL_PWAIT, [3, 0, 16, 0, 0, 0]);
    assert_invalid(NR_EPOLL_PWAIT, [3, 1, 0, 0, 0, 0]);
}

#[test]
fn eventfd_and_futex_validate_before_runtime_forwarding() {
    assert_invalid(NR_EVENTFD2, [u64::from(u32::MAX) + 1, 0, 0, 0, 0, 0]);
    assert_invalid(NR_EVENTFD2, [0, 0x4, 0, 0, 0, 0]);

    #[cfg(not(target_arch = "aarch64"))]
    assert_invalid(NR_EVENTFD, [u64::from(u32::MAX) + 1, 0, 0, 0, 0, 0]);

    assert_invalid(NR_PPOLL, [0, 1, 0, 0, 0, 0]);
    assert_invalid(NR_FUTEX, [0, 0, 0, 0, 0, 0]);

    let futex_word = 0u32;
    let futex_ptr = (&futex_word as *const u32) as u64;
    assert_invalid(NR_FUTEX, [futex_ptr, 0x7f, 0, 0, 0, 0]);
    assert_invalid(NR_FUTEX, [futex_ptr, FUTEX_WAIT_BITSET, 0, 0, 0, 0]);
    assert_invalid(NR_FUTEX, [futex_ptr, 2, 0, 0, 0, 0]);
}

#[test]
fn futex_native_bounded_wait_and_wake_contract() {
    let futex_word = 7u32;
    let futex_ptr = (&futex_word as *const u32) as u64;
    let zero_timeout = LinuxTimespec::default();

    assert_eq!(
        dispatch_linux_syscall(NR_FUTEX, [futex_ptr, FUTEX_WAIT, 9, 0, 0, 0]),
        Some(Err(Error::WouldBlock))
    );
    assert_eq!(
        dispatch_linux_syscall(
            NR_FUTEX,
            [
                futex_ptr,
                FUTEX_WAIT,
                7,
                (&zero_timeout as *const LinuxTimespec) as u64,
                0,
                0,
            ],
        ),
        Some(Err(Error::WouldBlock))
    );
    assert_eq!(
        dispatch_linux_syscall(NR_FUTEX, [futex_ptr, FUTEX_WAKE, 1, 0, 0, 0]),
        Some(Ok(0))
    );
    assert_eq!(
        dispatch_linux_syscall(NR_FUTEX, [futex_ptr, FUTEX_WAKE_BITSET, 1, 0, 0, u64::MAX]),
        Some(Ok(0))
    );
}

#[test]
fn futex_rejects_misaligned_uaddr() {
    let bytes = [0u8; 8];
    let misaligned = unsafe { bytes.as_ptr().add(1) } as u64;

    assert_invalid(NR_FUTEX, [misaligned, FUTEX_WAIT, 0, 0, 0, 0]);
}

#[test]
fn futex_rejects_unknown_option_bits() {
    let futex_word = 0u32;
    let futex_ptr = (&futex_word as *const u32) as u64;
    let unknown_option = FUTEX_WAIT | 0x200;

    assert_invalid(NR_FUTEX, [futex_ptr, unknown_option, 0, 0, 0, 0]);
    assert_eq!(
        dispatch_linux_syscall(
            NR_FUTEX,
            [futex_ptr, FUTEX_WAIT | FUTEX_PRIVATE_FLAG, 1, 0, 0, 0],
        ),
        Some(Err(Error::WouldBlock))
    );
    assert_eq!(
        dispatch_linux_syscall(
            NR_FUTEX,
            [futex_ptr, FUTEX_WAIT | FUTEX_CLOCK_REALTIME, 1, 0, 0, 0,],
        ),
        Some(Err(Error::WouldBlock))
    );
    assert_invalid(
        NR_FUTEX,
        [futex_ptr, FUTEX_WAKE | FUTEX_CLOCK_REALTIME, 1, 0, 0, 0],
    );
}

#[test]
fn futex_wait_bitset_zero_rejected() {
    let futex_word = 0u32;
    let futex_ptr = (&futex_word as *const u32) as u64;

    assert_invalid(NR_FUTEX, [futex_ptr, FUTEX_WAIT_BITSET, 0, 0, 0, 0]);
}

#[test]
fn eventfd2_records_nonblock_cloexec_metadata() {
    linux_compat::ipc_init();

    let result = dispatch_linux_syscall(NR_EVENTFD2, [3, EFD_NONBLOCK | EFD_CLOEXEC, 0, 0, 0, 0]);

    let fd = match result {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected native eventfd2 fd, got {other:?}"),
    };
    let meta = linux_compat::fd_metadata(fd).expect("eventfd metadata");
    assert_eq!(meta.kind, FdKind::EventFd);
    assert!(meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_read_write_counter_roundtrip() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, false, false, false).expect("native eventfd");

    assert_eq!(linux_compat::fd_write(fd, &9u64.to_le_bytes()), Ok(8));
    assert_eq!(read_eventfd_u64(fd), Ok(9));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_write_zero_is_noop() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(4, false, false, false).expect("native eventfd");

    assert_eq!(linux_compat::fd_write(fd, &0u64.to_le_bytes()), Ok(8));
    assert_eq!(read_eventfd_u64(fd), Ok(4));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_write_u64max_returns_invalid_argument() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, false, false, false).expect("native eventfd");

    assert_eq!(
        linux_compat::fd_write(fd, &u64::MAX.to_le_bytes()),
        Err(Error::InvalidArgument)
    );
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_large_read_buffer_returns_8() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(6, false, false, false).expect("native eventfd");
    let mut buf = [0xffu8; 16];

    assert_eq!(linux_compat::fd_read(fd, &mut buf), Ok(8));
    assert_eq!(u64::from_le_bytes(buf[..8].try_into().unwrap()), 6);
    assert_eq!(&buf[8..], &[0xffu8; 8]);
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_large_write_buffer_uses_first_8_bytes() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, false, false, false).expect("native eventfd");
    let mut buf = [0xffu8; 16];
    buf[..8].copy_from_slice(&11u64.to_le_bytes());

    assert_eq!(
        dispatch_linux_syscall(
            NR_WRITE,
            [fd as u64, buf.as_ptr() as u64, buf.len() as u64, 0, 0, 0],
        ),
        Some(Ok(8))
    );
    assert_eq!(read_eventfd_u64(fd), Ok(11));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_duplicate_shares_counter_state() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, false, false, false).expect("native eventfd");
    let dup_fd = match fcntl(fd, F_DUPFD, 64) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected F_DUPFD success, got {other:?}"),
    };

    assert!(dup_fd >= 64);
    assert_eq!(linux_compat::fd_write(fd, &13u64.to_le_bytes()), Ok(8));
    assert_eq!(read_eventfd_u64(dup_fd), Ok(13));
    let mut empty_probe = [0u8; 8];
    assert_eq!(
        linux_compat::fd_read(fd, &mut empty_probe),
        Err(Error::WouldBlock)
    );

    linux_compat::fd_close(fd).expect("close eventfd");
    linux_compat::fd_close(dup_fd).expect("close duplicated eventfd");
}

#[test]
fn eventfd_nonblocking_empty_read_returns_wouldblock() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("native eventfd");
    let mut buf = [0u8; core::mem::size_of::<u64>()];

    assert_eq!(linux_compat::fd_read(fd, &mut buf), Err(Error::WouldBlock));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn fd_registry_native_and_fs_fds_do_not_alias() {
    linux_compat::ipc_init();
    libos_common::fs::reset_global_fs_to_default();
    linux_compat::posix::write_all("/fd-registry-nonalias.txt", b"fs").expect("seed fs file");

    let native_fd = match dispatch_linux_syscall(NR_EVENTFD2, [1, EFD_NONBLOCK, 0, 0, 0, 0]) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected native eventfd2 fd, got {other:?}"),
    };
    let fs_fd =
        linux_compat::posix::open_readonly("/fd-registry-nonalias.txt").expect("open fs fd");

    assert_ne!(native_fd, fs_fd);
    assert_eq!(
        linux_compat::fd_metadata(native_fd)
            .expect("native metadata")
            .kind,
        FdKind::EventFd
    );
    assert_eq!(linux_compat::fd_metadata(fs_fd), Err(Error::NotFound));

    let mut fs_buf = [0u8; 2];
    assert_eq!(linux_compat::posix::read(fs_fd, &mut fs_buf), Ok(2));
    assert_eq!(&fs_buf, b"fs");

    linux_compat::fd_close(native_fd).expect("close native fd");
    linux_compat::posix::close(fs_fd).expect("close fs fd");
}

#[test]
fn stale_external_fd_does_not_fallback_to_filesystem_fd_number() {
    libos_common::fs::reset_global_fs_to_default();
    linux_compat::posix::write_all("/fd-registry-stale.txt", b"fs").expect("seed fs file");
    let fs_fd = linux_compat::posix::open_readonly("/fd-registry-stale.txt").expect("open fs fd");

    linux_compat::posix::close(fs_fd).expect("close fs fd");

    let mut buf = [0u8; 2];
    assert_eq!(
        linux_compat::posix::read(fs_fd, &mut buf),
        Err(Error::NotFound)
    );
    assert_eq!(
        linux_compat::posix::write(fs_fd, b"x"),
        Err(Error::NotFound)
    );
    assert_eq!(linux_compat::posix::close(fs_fd), Err(Error::NotFound));
}

#[test]
fn native_fd_error_is_not_filesystem_fallback() {
    linux_compat::ipc_init();
    libos_common::fs::reset_global_fs_to_default();
    linux_compat::posix::write_all("/fd-registry-native-terminal.txt", b"fs")
        .expect("seed fs file");
    let fs_fd = linux_compat::posix::open_readonly("/fd-registry-native-terminal.txt")
        .expect("open fs fd before native allocation");
    let native_fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("native eventfd");
    let mut buf = [0u8; core::mem::size_of::<u64>()];

    assert_eq!(
        linux_compat::posix::read(native_fd, &mut buf),
        Err(Error::WouldBlock)
    );
    assert_eq!(linux_compat::posix::read(fs_fd, &mut buf[..2]), Ok(2));
    assert_eq!(&buf[..2], b"fs");

    linux_compat::fd_close(native_fd).expect("close native fd");
    linux_compat::posix::close(fs_fd).expect("close fs fd");
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_posix_read_write_close_use_registry_under_external_raw_skew() {
    let runtime = serialized_raw_runtime();
    let (read_end, mut write_end) = UnixStream::pair().expect("raw read pair");
    let read_raw = read_end.as_raw_fd();
    let read_fd = runtime.register_raw_host_fd(read_end.into_raw_fd(), "raw read fd");

    write_end.write_all(b"rw").expect("write raw peer");
    let mut read_buf = [0u8; 2];
    assert_eq!(linux_compat::posix::read(read_fd, &mut read_buf), Ok(2));
    assert_eq!(&read_buf, b"rw");

    let (mut read_peer, write_end) = UnixStream::pair().expect("raw write pair");
    let write_raw = write_end.as_raw_fd();
    let write_fd = runtime.register_raw_host_fd(write_end.into_raw_fd(), "raw write fd");

    assert_eq!(linux_compat::posix::write(write_fd, b"ok"), Ok(2));
    let mut write_buf = [0u8; 2];
    read_peer.read_exact(&mut write_buf).expect("read raw peer");
    assert_eq!(&write_buf, b"ok");

    assert_eq!(linux_compat::posix::close(read_fd), Ok(()));
    assert!(
        !std::path::Path::new(&format!("/proc/self/fd/{read_raw}")).exists(),
        "raw host close must close the inner host fd"
    );
    assert_eq!(linux_compat::posix::close(write_fd), Ok(()));
    assert!(
        !std::path::Path::new(&format!("/proc/self/fd/{write_raw}")).exists(),
        "raw host close must close the inner host fd"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_stale_external_fd_does_not_fallback_to_filesystem_fd_number() {
    let runtime = serialized_raw_runtime();
    libos_common::fs::reset_global_fs_to_default();
    linux_compat::posix::write_all("/raw-host-stale.txt", b"fs").expect("seed fs");

    let (read_end, _write_end) = UnixStream::pair().expect("raw stream pair");
    let raw_fd = runtime.register_raw_host_fd(read_end.into_raw_fd(), "raw fd");
    linux_compat::posix::close(raw_fd).expect("close raw external fd");

    let fs_fd = linux_compat::posix::open_readonly("/raw-host-stale.txt").expect("open fs");
    let mut buf = [0u8; 2];
    assert_eq!(
        linux_compat::posix::read(raw_fd, &mut buf),
        Err(Error::NotFound)
    );
    assert_eq!(
        linux_compat::posix::write(raw_fd, b"x"),
        Err(Error::NotFound)
    );
    assert_eq!(linux_compat::posix::close(raw_fd), Err(Error::NotFound));
    assert_eq!(linux_compat::posix::read(fs_fd, &mut buf), Ok(2));
    assert_eq!(&buf, b"fs");
    linux_compat::posix::close(fs_fd).expect("close fs fd");
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_registration_rejects_negative_inner_fd() {
    let _runtime = serialized_raw_runtime();
    assert_eq!(
        linux_compat::register_raw_host_fd(-1),
        Err(Error::InvalidArgument)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_scm_rights_translates_registers_and_rejects_native_fds() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"R", &[data_a_fd]),
        Ok(1)
    );
    let mut payload = [0u8; 1];
    let (read_len, received) = linux_compat::unix_socket::recvmsg_with_fds(
        control_b_fd,
        &mut payload,
        MAX_SCM_RIGHTS_COUNT,
        true,
    )
    .expect("recv rights");
    assert_eq!(read_len, 1);
    assert_eq!(payload, [b'R']);
    assert_eq!(received.len(), 1);
    let received_raw = linux_compat::raw_host_fd(received[0]).expect("received raw fd");
    assert_ne!(
        received[0], received_raw,
        "received external fd must not be confused with the host SCM_RIGHTS payload"
    );

    assert_eq!(linux_compat::unix_socket::send(received[0], b"z"), Ok(1));
    let mut probe = [0u8; 1];
    assert_eq!(
        linux_compat::unix_socket::recv(data_b_fd, &mut probe),
        Ok(1)
    );
    assert_eq!(probe, [b'z']);

    let native = native_socketpair(SOCK_STREAM);
    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"N", &[native[0]]),
        Err(Error::InvalidArgument)
    );

    for fd in [
        control_a_fd,
        control_b_fd,
        data_a_fd,
        data_b_fd,
        received[0],
        native[0],
        native[1],
    ] {
        let _ = linux_compat::posix::close(fd);
        let _ = linux_compat::fd_close(fd);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_reports_aligned_scm_rights_controllen() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"A", &[data_a_fd]),
        Ok(1)
    );

    let mut payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: payload.as_mut_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let aligned_cmsg_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let full_cmsg_len = hdr_len + MAX_SCM_RIGHTS_COUNT * core::mem::size_of::<i32>();
    let full_control_len = align_up(full_cmsg_len, core::mem::size_of::<usize>());
    let mut recv_control = vec![0u8; full_control_len];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: recv_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };

    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_b_fd as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(1))
    );
    assert_eq!(payload, [b'A']);
    assert_eq!(recv_msg.msg_controllen, aligned_cmsg_len as u64);

    let recv_cmsg =
        unsafe { core::ptr::read_unaligned(recv_control.as_ptr() as *const LinuxCmsghdr) };
    assert_eq!(recv_cmsg.cmsg_len, cmsg_len);
    assert_eq!(recv_cmsg.cmsg_level, SOL_SOCKET);
    assert_eq!(recv_cmsg.cmsg_type, SCM_RIGHTS);

    let received_fd = i32::from_le_bytes(
        recv_control[hdr_len..hdr_len + core::mem::size_of::<i32>()]
            .try_into()
            .expect("received raw host fd bytes"),
    );
    let received_raw = linux_compat::raw_host_fd(received_fd).expect("received raw fd");
    assert_ne!(
        received_fd, received_raw,
        "recvmsg must return a registered external fd, not the host SCM_RIGHTS payload"
    );

    for fd in [
        control_a_fd,
        control_b_fd,
        data_a_fd,
        data_b_fd,
        received_fd,
    ] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn raw_host_recvmsg_reports_aligned_scm_rights_controllen() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);
    let source_meta = linux_compat::fd_metadata(data_fds[0]).expect("source metadata");

    send_one_right(control_fds[0], data_fds[0], b'A');

    let mut payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: payload.as_mut_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let aligned_cmsg_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut recv_control = vec![0u8; aligned_cmsg_len];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: recv_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };

    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_fds[1] as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(1))
    );
    assert_eq!(payload, [b'A']);
    assert_eq!(recv_msg.msg_controllen, aligned_cmsg_len as u64);

    let recv_cmsg =
        unsafe { core::ptr::read_unaligned(recv_control.as_ptr() as *const LinuxCmsghdr) };
    assert_eq!(recv_cmsg.cmsg_len, cmsg_len);
    assert_eq!(recv_cmsg.cmsg_level, SOL_SOCKET);
    assert_eq!(recv_cmsg.cmsg_type, SCM_RIGHTS);

    let received_fd = i32::from_le_bytes(
        recv_control[hdr_len..hdr_len + core::mem::size_of::<i32>()]
            .try_into()
            .expect("received fd bytes"),
    );
    let received_meta = linux_compat::fd_metadata(received_fd).expect("received metadata");
    assert_eq!(received_meta.generation, source_meta.generation);

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fd,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_short_control_fails_before_consuming_rights() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"C", &[data_a_fd]),
        Ok(1)
    );

    let mut payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: payload.as_mut_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let full_cmsg_len = hdr_len + MAX_SCM_RIGHTS_COUNT * core::mem::size_of::<i32>();
    let full_control_len = align_up(full_cmsg_len, core::mem::size_of::<usize>());

    let mut zero_control_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: 0,
        msg_controllen: 0,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_b_fd as u64,
                (&mut zero_control_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Err(Error::InvalidArgument))
    );
    assert_eq!(payload, [0]);

    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let one_right_control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut undercapacity_control = vec![0u8; one_right_control_len];
    let mut undercapacity_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: undercapacity_control.as_mut_ptr() as u64,
        msg_controllen: undercapacity_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_b_fd as u64,
                (&mut undercapacity_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Err(Error::InvalidArgument))
    );
    assert_eq!(payload, [0]);

    let mut underaligned_control = vec![0u8; cmsg_len];
    let mut underaligned_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: underaligned_control.as_mut_ptr() as u64,
        msg_controllen: underaligned_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_b_fd as u64,
                (&mut underaligned_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Err(Error::InvalidArgument))
    );
    assert_eq!(payload, [0]);

    let mut full_control = vec![0u8; full_control_len];
    let mut full_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: full_control.as_mut_ptr() as u64,
        msg_controllen: full_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    let read_len = dispatch_linux_syscall(
        NR_RECVMSG,
        [
            control_b_fd as u64,
            (&mut full_msg as *mut LinuxMsghdr) as u64,
            MSG_CMSG_CLOEXEC,
            0,
            0,
            0,
        ],
    )
    .expect("raw host full-cap recvmsg dispatched")
    .expect("raw host full-cap recvmsg");
    assert_eq!(read_len, 1);
    assert_eq!(payload, [b'C']);
    assert!(full_msg.msg_controllen > 0);
    let recv_cmsg =
        unsafe { core::ptr::read_unaligned(full_control.as_ptr() as *const LinuxCmsghdr) };
    assert_eq!(recv_cmsg.cmsg_level, SOL_SOCKET);
    assert_eq!(recv_cmsg.cmsg_type, SCM_RIGHTS);
    let received_payload_bytes = recv_cmsg.cmsg_len - hdr_len;
    assert_eq!(received_payload_bytes, core::mem::size_of::<i32>());
    let received_fd = i32::from_le_bytes(
        full_control[hdr_len..hdr_len + core::mem::size_of::<i32>()]
            .try_into()
            .expect("received raw host fd bytes"),
    );
    let received_raw = linux_compat::raw_host_fd(received_fd).expect("received raw fd");
    assert_ne!(
        received_fd, received_raw,
        "dispatched recvmsg must return an external fd, not the host SCM_RIGHTS payload"
    );
    let received = [received_fd];
    assert_eq!(received.len(), 1);

    assert_eq!(linux_compat::unix_socket::send(received[0], b"k"), Ok(1));
    let mut probe = [0u8; 1];
    assert_eq!(
        linux_compat::unix_socket::recv(data_b_fd, &mut probe),
        Ok(1)
    );
    assert_eq!(probe, [b'k']);

    for fd in [
        control_a_fd,
        control_b_fd,
        data_a_fd,
        data_b_fd,
        received_fd,
    ] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_releases_rights_beyond_the_callers_room() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    for (room, sent) in [(0, vec![data_a_fd]), (1, vec![data_a_fd, data_b_fd])] {
        assert_eq!(
            linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"M", &sent),
            Ok(1)
        );
        let before_fds = proc_fd_numbers();
        let mut payload = [0u8; 1];
        assert_eq!(
            linux_compat::unix_socket::recvmsg_with_fds(control_b_fd, &mut payload, room, true),
            Err(Error::IOError)
        );
        assert_proc_fd_numbers_unchanged(
            &before_fds,
            "descriptors beyond the caller's room must be closed",
        );
    }

    for fd in [control_a_fd, control_b_fd, data_a_fd, data_b_fd] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(target_os = "linux")]
fn first_closed_proc_fd_at_or_after(min_fd: i32) -> i32 {
    for fd in min_fd..(min_fd + 256) {
        if !std::path::Path::new(&format!("/proc/self/fd/{fd}")).exists() {
            return fd;
        }
    }
    panic!("no closed fd slot found at or after {min_fd}");
}

#[cfg(target_os = "linux")]
fn proc_fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("read /proc/self/fd")
        .count()
}

#[cfg(target_os = "linux")]
fn proc_fd_numbers() -> std::collections::BTreeSet<i32> {
    let mut fds = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir("/proc/self/fd").expect("read /proc/self/fd") {
        let entry = entry.expect("read proc fd entry");
        let fd = entry
            .file_name()
            .to_string_lossy()
            .parse::<i32>()
            .expect("numeric proc fd entry");
        let target = std::fs::read_link(entry.path()).expect("read proc fd target");
        let target = target.to_string_lossy();
        if target.starts_with("/proc/") && target.ends_with("/fd") {
            continue;
        }
        fds.insert(fd);
    }
    fds
}

#[cfg(target_os = "linux")]
fn assert_proc_fd_numbers_unchanged(before: &std::collections::BTreeSet<i32>, label: &str) {
    let after = proc_fd_numbers();
    assert_eq!(
        &after,
        before,
        "{label}: proc fd set changed; added={:?} removed={:?}",
        after.difference(before).copied().collect::<Vec<_>>(),
        before.difference(&after).copied().collect::<Vec<_>>()
    );
}

/// Stands in for the Kernel's channel operations (`abi::channel`): an end is a
/// Unix socket of the Linux host, and the objects of a record are its SCM_RIGHTS.
#[cfg(target_os = "linux")]
fn host_channel_call(nr: usize, words: [usize; 6]) -> isize {
    use abi::channel as wire;
    let x = words.map(|word| word as u64);
    if nr != abi::syscall::SYS_EXO_CHANNEL_V1 {
        return -abi::errno::ENOSYS;
    }
    if wire::check_v1(&x).is_err() {
        return -abi::errno::EINVAL;
    }
    let (end, at, len, count) = (
        words[1] as i32,
        words[2],
        words[3],
        wire::count_v1(x[4]) as usize,
    );
    let moved = match x[0] {
        wire::OP_SEND_V1 => {
            let payload = unsafe { core::slice::from_raw_parts(at as *const u8, len) };
            let mut objects = vec![0i32; count];
            for (index, object) in objects.iter_mut().enumerate() {
                *object = unsafe { *(words[5] as *const i32).add(index) };
            }
            host_sendmsg(end, payload, &objects)
        }
        wire::OP_RECV_V1 => {
            let payload = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, len) };
            let close_on_exec = x[4] & wire::RECV_CLOEXEC_V1 != 0;
            let (moved, info, numbers) = host_recvmsg(end, payload, count, close_on_exec);
            if moved >= 0 && words[5] != 0 {
                let output = words[5] as *mut wire::RecvInfoV1;
                unsafe {
                    output.write(info);
                    core::ptr::copy_nonoverlapping(
                        numbers.as_ptr(),
                        output.add(1).cast::<i32>(),
                        numbers.len(),
                    );
                }
            }
            moved
        }
        _ => return -abi::errno::ENOSYS,
    };
    if moved >= 0 {
        return moved;
    }
    match std::io::Error::last_os_error() {
        error if error.kind() == std::io::ErrorKind::WouldBlock => -abi::poll_arm::WOULD_BLOCK_V1,
        error => -(error.raw_os_error().unwrap_or(abi::errno::EIO as i32) as isize),
    }
}

/// One host receive with room for `room` descriptors: the bytes taken, the
/// facts the Kernel would report and the descriptors.
#[cfg(target_os = "linux")]
fn host_recvmsg(
    fd: i32,
    payload: &mut [u8],
    room: usize,
    close_on_exec: bool,
) -> (isize, abi::channel::RecvInfoV1, Vec<i32>) {
    use abi::channel as wire;
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let word = core::mem::size_of::<usize>();
    let mut iov = HostIovec {
        iov_base: payload.as_mut_ptr().cast(),
        iov_len: payload.len(),
    };
    // The sender's credentials (three i32) can come before the descriptors.
    let mut control = vec![0u8; align_up(hdr_len + 12, word) + align_up(hdr_len + room * 4, word)];
    let mut msg = HostMsghdr {
        msg_name: core::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr().cast(),
        msg_controllen: control.len(),
        msg_flags: 0,
    };
    let flags = if close_on_exec {
        MSG_CMSG_CLOEXEC as i32
    } else {
        0
    };
    let moved = unsafe { recvmsg(fd, &mut msg, flags) };
    let mut info = wire::RecvInfoV1::default();
    let mut numbers = Vec::new();
    if moved < 0 {
        return (moved, info, numbers);
    }
    let mut offset = 0;
    while offset + hdr_len <= msg.msg_controllen {
        let cmsg =
            unsafe { core::ptr::read_unaligned(control[offset..].as_ptr().cast::<LinuxCmsghdr>()) };
        let values = control[offset + hdr_len..offset + cmsg.cmsg_len]
            .chunks_exact(4)
            .map(|value| i32::from_le_bytes(value.try_into().expect("four bytes")));
        assert_eq!(cmsg.cmsg_level, SOL_SOCKET);
        match cmsg.cmsg_type {
            SCM_RIGHTS => numbers.extend(values),
            SCM_CREDENTIALS => {
                let stamp: Vec<u32> = values.map(|value| value as u32).collect();
                (info.pid, info.uid, info.gid) = (stamp[0], stamp[1], stamp[2]);
                info.flags |= wire::RECV_STAMPED_V1;
            }
            other => panic!("unexpected control message {other}"),
        }
        offset += align_up(cmsg.cmsg_len, word);
    }
    if msg.msg_flags & MSG_CTRUNC != 0 {
        info.flags |= wire::RECV_DROPPED_V1;
    }
    if !numbers.is_empty() || info.flags != 0 {
        info.flags |= wire::RECV_RECORD_V1;
        info.record = moved as u64;
    }
    info.objects = numbers.len() as u32;
    (moved, info, numbers)
}

#[cfg(target_os = "linux")]
fn host_sendmsg(sender_raw_fd: i32, payload: &[u8], sent_raw_fds: &[i32]) -> isize {
    let mut iov = HostIovec {
        iov_base: payload.as_ptr() as *mut std::ffi::c_void,
        iov_len: payload.len(),
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of_val(sent_raw_fds);
    let control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut control = vec![0u8; control_len];
    let cmsg = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        core::ptr::write_unaligned(control.as_mut_ptr() as *mut LinuxCmsghdr, cmsg);
    }
    for (idx, raw_fd) in sent_raw_fds.iter().copied().enumerate() {
        let off = hdr_len + idx * core::mem::size_of::<i32>();
        control[off..off + core::mem::size_of::<i32>()].copy_from_slice(&raw_fd.to_le_bytes());
    }
    if sent_raw_fds.is_empty() {
        control.clear();
    }
    let msg = HostMsghdr {
        msg_name: core::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as *mut std::ffi::c_void,
        msg_controllen: control.len(),
        msg_flags: 0,
    };
    unsafe { sendmsg(sender_raw_fd, &msg, 0) }
}

#[cfg(target_os = "linux")]
fn send_host_scm_right(sender_raw_fd: i32, payload: &[u8], sent_raw_fd: i32) {
    assert_eq!(
        host_sendmsg(sender_raw_fd, payload, &[sent_raw_fd]),
        payload.len() as isize
    );
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_dupfd_registration_failure_closes_raw_duplicate() {
    let runtime = serialized_raw_runtime();
    let (read_end, _write_end) = UnixStream::pair().expect("raw stream pair");
    let read_fd = runtime.register_raw_host_fd(read_end.into_raw_fd(), "raw read fd");
    let min_fd = first_closed_proc_fd_at_or_after(200);

    linux_compat::set_raw_host_registration_failpoint_for_test(1);
    assert_eq!(
        fcntl(read_fd, F_DUPFD_CLOEXEC, min_fd as u64),
        Some(Err(Error::IOError))
    );
    linux_compat::set_raw_host_registration_failpoint_for_test(0);
    assert!(
        !std::path::Path::new(&format!("/proc/self/fd/{min_fd}")).exists(),
        "failed raw duplicate fd must be closed during rollback"
    );

    linux_compat::posix::close(read_fd).expect("close raw read fd");
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_registration_failure_rolls_back_without_raw_fd_leak() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"L", &[data_a_fd, data_b_fd]),
        Ok(1)
    );

    let before = proc_fd_count();
    let before_fds = proc_fd_numbers();
    linux_compat::set_raw_host_registration_failpoint_for_test(1);
    let mut payload = [0u8; 1];
    assert_eq!(
        linux_compat::unix_socket::recvmsg_with_fds(
            control_b_fd,
            &mut payload,
            MAX_SCM_RIGHTS_COUNT,
            true,
        ),
        Err(Error::IOError)
    );
    linux_compat::set_raw_host_registration_failpoint_for_test(0);
    assert_eq!(
        proc_fd_count(),
        before,
        "failed recvmsg registration must close all received host fds"
    );
    assert_proc_fd_numbers_unchanged(
        &before_fds,
        "failed recvmsg registration must not leave a new fd number",
    );

    for fd in [control_a_fd, control_b_fd, data_a_fd, data_b_fd] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_proc_fd_set_diff_no_leak_after_registration_error() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, data_b) = UnixStream::pair().expect("data pair");
    let control_a_fd = runtime.register_raw_host_fd(control_a.into_raw_fd(), "control a");
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");
    let data_a_fd = runtime.register_raw_host_fd(data_a.into_raw_fd(), "data a");
    let data_b_fd = runtime.register_raw_host_fd(data_b.into_raw_fd(), "data b");

    assert_eq!(
        linux_compat::unix_socket::sendmsg_with_fds(control_a_fd, b"S", &[data_a_fd, data_b_fd]),
        Ok(1)
    );

    let before_fds = proc_fd_numbers();
    linux_compat::set_raw_host_registration_failpoint_for_test(1);
    let mut payload = [0u8; 1];
    assert_eq!(
        linux_compat::unix_socket::recvmsg_with_fds(
            control_b_fd,
            &mut payload,
            MAX_SCM_RIGHTS_COUNT,
            true,
        ),
        Err(Error::IOError)
    );
    linux_compat::set_raw_host_registration_failpoint_for_test(0);
    assert_proc_fd_numbers_unchanged(
        &before_fds,
        "failed recvmsg registration must not change proc fd set",
    );

    for fd in [control_a_fd, control_b_fd, data_a_fd, data_b_fd] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_recvmsg_parses_scm_rights_after_host_credentials_cmsg() {
    let runtime = serialized_raw_runtime();
    let (control_a, control_b) = UnixStream::pair().expect("control pair");
    let (data_a, mut data_b) = UnixStream::pair().expect("data pair");
    let passcred = 1i32;
    assert_eq!(
        unsafe {
            setsockopt(
                control_b.as_raw_fd(),
                SOL_SOCKET,
                SO_PASSCRED,
                (&passcred as *const i32).cast(),
                core::mem::size_of::<i32>() as u32,
            )
        },
        0
    );
    let sender_raw = control_a.as_raw_fd();
    let data_raw = data_a.as_raw_fd();
    let control_b_fd = runtime.register_raw_host_fd(control_b.into_raw_fd(), "control b");

    send_host_scm_right(sender_raw, b"G", data_raw);

    let mut payload = [0u8; 1];
    let (read_len, received) = linux_compat::unix_socket::recvmsg_with_fds(
        control_b_fd,
        &mut payload,
        MAX_SCM_RIGHTS_COUNT,
        true,
    )
    .expect("recv credentials plus rights");
    assert_eq!(read_len, 1);
    assert_eq!(payload, [b'G']);
    assert_eq!(received.len(), 1);
    let received_raw = linux_compat::raw_host_fd(received[0]).expect("received raw fd");
    assert_ne!(
        received[0], received_raw,
        "credential-prefixed recvmsg must return an external fd, not the host SCM_RIGHTS payload"
    );

    assert_eq!(linux_compat::unix_socket::send(received[0], b"c"), Ok(1));
    let mut probe = [0u8; 1];
    data_b.read_exact(&mut probe).expect("read data peer");
    assert_eq!(probe, [b'c']);

    for fd in [control_b_fd, received[0]] {
        let _ = linux_compat::posix::close(fd);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn fd_backed_mmap_resolves_raw_host_fd_and_rejects_native_fd() {
    let runtime = serialized_raw_runtime();
    let path = format!(
        "/tmp/kagiroi-raw-mmap-{}-{}.bin",
        std::process::id(),
        line!()
    );
    std::fs::write(&path, b"mmap-ok").expect("seed mmap file");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(&path)
        .expect("open mmap file");
    let raw_file_fd = file.as_raw_fd();
    let fd = runtime.register_raw_host_fd(file.into_raw_fd(), "raw file fd");
    assert_ne!(fd, raw_file_fd);

    let mapped = linux_compat::linux_mmap::mmap(
        0,
        4096,
        linux_compat::linux_mmap::PROT_READ,
        linux_compat::linux_mmap::MAP_PRIVATE,
        fd,
        0,
    )
    .expect("raw fd-backed mmap");
    let first = unsafe { *(mapped as *const u8) };
    assert_eq!(first, b'm');
    linux_compat::linux_mmap::munmap(mapped, 4096).expect("munmap");

    let native_fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("native eventfd");
    assert_eq!(
        linux_compat::linux_mmap::mmap(
            0,
            4096,
            linux_compat::linux_mmap::PROT_READ,
            linux_compat::linux_mmap::MAP_PRIVATE,
            native_fd,
            0,
        ),
        Err(Error::InvalidArgument)
    );

    linux_compat::posix::close(fd).expect("close raw file fd");
    linux_compat::fd_close(native_fd).expect("close native fd");
    std::fs::remove_file(path).expect("remove mmap file");
}

#[test]
fn read_syscall_eventfd_empty_nonblock_returns_wouldblock() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("native eventfd");
    let mut buf = [0u8; core::mem::size_of::<u64>()];

    assert_eq!(
        dispatch_linux_syscall(
            NR_READ,
            [
                fd as u64,
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Err(Error::WouldBlock))
    );

    linux_compat::fd_close(fd).expect("close native fd");
}

#[test]
fn eventfd_semaphore_read_decrements_one() {
    linux_compat::ipc_init();
    let fd = match dispatch_linux_syscall(NR_EVENTFD2, [2, EFD_SEMAPHORE, 0, 0, 0, 0]) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected native semaphore eventfd2 fd, got {other:?}"),
    };

    assert_eq!(read_eventfd_u64(fd), Ok(1));
    assert_eq!(read_eventfd_u64(fd), Ok(1));
    let mut buf = [0u8; core::mem::size_of::<u64>()];
    assert_eq!(linux_compat::fd_read(fd, &mut buf), Err(Error::WouldBlock));
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn eventfd_poll_reports_readable_and_writable() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(1, false, false, false).expect("native eventfd");
    let mut ep = linux_compat::epoll_create();

    linux_compat::epoll_add(&mut ep, fd, EPOLLIN | EPOLLOUT).expect("epoll add eventfd");
    let ready = linux_compat::epoll_wait(&ep).expect("epoll wait eventfd");

    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].fd, fd);
    assert_eq!(ready[0].events, EPOLLIN | EPOLLOUT);
    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn timerfd_create_records_nonblock_cloexec_metadata() {
    linux_compat::ipc_init();

    let fd = linux_compat::timerfd_create_with_flags(CLOCK_MONOTONIC as i32, true, true)
        .expect("native timerfd");

    let meta = linux_compat::fd_metadata(fd).expect("timerfd metadata");
    assert_eq!(meta.kind, FdKind::TimerFd);
    assert!(meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC));
    linux_compat::fd_close(fd).expect("close timerfd");
}

#[test]
fn timerfd_settime_gettime_roundtrip() {
    linux_compat::ipc_init();
    let fd = linux_compat::timerfd_create_with_flags(CLOCK_MONOTONIC as i32, true, false)
        .expect("native timerfd");
    let spec = TimerSpec::new(
        TimerDuration::new(0, 7_000_000),
        TimerDuration::new(0, 42_000_000),
    );
    let mut old = TimerSpec::new(TimerDuration::new(9, 0), TimerDuration::new(9, 0));

    linux_compat::timerfd_settime(fd, 0, spec, Some(&mut old)).expect("settime");

    assert_eq!(old, TimerSpec::disarmed());
    assert_eq!(linux_compat::timerfd_gettime(fd), Ok(spec));
    linux_compat::fd_close(fd).expect("close timerfd");
}

#[test]
fn timerfd_server_path_claims_create_settime_gettime() {
    linux_compat::ipc_init();

    let fd = match dispatch_linux_syscall(
        NR_TIMERFD_CREATE,
        [CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC, 0, 0, 0, 0],
    ) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected native timerfd fd, got {other:?}"),
    };
    let new_value = LinuxItimerspec {
        it_interval: LinuxTimespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        },
        it_value: LinuxTimespec {
            tv_sec: 0,
            tv_nsec: 25_000_000,
        },
    };
    let mut old_value = LinuxItimerspec::default();
    let mut current = LinuxItimerspec::default();

    assert_eq!(
        dispatch_linux_syscall(
            NR_TIMERFD_SETTIME,
            [
                fd as u64,
                0,
                (&new_value as *const LinuxItimerspec) as u64,
                (&mut old_value as *mut LinuxItimerspec) as u64,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(old_value, LinuxItimerspec::default());
    assert_eq!(
        dispatch_linux_syscall(
            NR_TIMERFD_GETTIME,
            [
                fd as u64,
                (&mut current as *mut LinuxItimerspec) as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(current, new_value);
    linux_compat::fd_close(fd).expect("close timerfd");
}

#[test]
fn ppoll_native_eventfd_timerfd_and_socket_hup_readiness() {
    linux_compat::ipc_init();
    let event_fd =
        linux_compat::eventfd_create_with_flags(1, true, false, false).expect("native eventfd");
    let timer_fd = linux_compat::timerfd_create_with_flags(CLOCK_MONOTONIC as i32, true, false)
        .expect("native timerfd");
    let mut socket_fds = [-1i32; 2];
    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [
                AF_UNIX,
                SOCK_STREAM,
                0,
                socket_fds.as_mut_ptr() as u64,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    let timer_spec = LinuxItimerspec {
        it_interval: LinuxTimespec::default(),
        it_value: LinuxTimespec {
            tv_sec: 0,
            tv_nsec: 1_000_000,
        },
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_TIMERFD_SETTIME,
            [
                timer_fd as u64,
                0,
                (&timer_spec as *const LinuxItimerspec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    let _telemetry_guard = TelemetryHookGuard;
    libos_common::set_query_telemetry_hook(Some(telemetry_tick_2));
    linux_compat::fd_close(socket_fds[0]).expect("close socket peer");

    let mut pollfds = [
        LinuxPollFd {
            fd: event_fd,
            events: POLLIN | POLLOUT,
            revents: -1,
        },
        LinuxPollFd {
            fd: timer_fd,
            events: POLLIN,
            revents: -1,
        },
        LinuxPollFd {
            fd: socket_fds[1],
            events: POLLIN,
            revents: -1,
        },
    ];
    let zero_timeout = LinuxTimespec::default();

    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&zero_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(3))
    );
    assert_eq!(pollfds[0].revents, POLLIN | POLLOUT);
    assert_eq!(pollfds[1].revents, POLLIN);
    assert_eq!(pollfds[2].revents, POLLHUP);

    linux_compat::fd_close(event_fd).expect("close eventfd");
    linux_compat::fd_close(timer_fd).expect("close timerfd");
    linux_compat::fd_close(socket_fds[1]).expect("close socket receiver");
}

#[test]
fn ppoll_native_zero_nfds_and_null_array_contract() {
    assert_eq!(
        dispatch_linux_syscall(NR_PPOLL, [0, 0, 0, 0, 0, 0]),
        Some(Ok(0))
    );
    assert_invalid(NR_PPOLL, [0, 1, 0, 0, 0, 0]);
}

#[test]
fn ppoll_invalid_fd_sets_pollnval_without_failing_other_fds() {
    linux_compat::ipc_init();
    let ready_fd =
        linux_compat::eventfd_create_with_flags(1, true, false, false).expect("ready eventfd");
    let invalid_fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("invalid eventfd");
    linux_compat::fd_close(invalid_fd).expect("close invalid eventfd");

    let mut pollfds = [
        LinuxPollFd {
            fd: invalid_fd,
            events: POLLIN,
            revents: -1,
        },
        LinuxPollFd {
            fd: ready_fd,
            events: POLLIN,
            revents: -1,
        },
    ];
    let zero_timeout = LinuxTimespec::default();

    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&zero_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(2))
    );
    assert_eq!(pollfds[0].revents, POLLNVAL);
    assert_eq!(pollfds[1].revents, POLLIN);

    linux_compat::fd_close(ready_fd).expect("close ready eventfd");
}

#[test]
fn ppoll_negative_fd_is_ignored_and_revents_zero() {
    let mut pollfds = [LinuxPollFd {
        fd: -1,
        events: POLLIN,
        revents: -1,
    }];
    let zero_timeout = LinuxTimespec::default();

    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&zero_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(pollfds[0].revents, 0);
}

#[test]
fn ppoll_zero_timeout_returns_immediately_when_none_ready() {
    linux_compat::ipc_init();
    let event_fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("empty eventfd");
    let mut pollfds = [LinuxPollFd {
        fd: event_fd,
        events: POLLIN,
        revents: -1,
    }];
    let zero_timeout = LinuxTimespec::default();

    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&zero_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(pollfds[0].revents, 0);

    linux_compat::fd_close(event_fd).expect("close eventfd");
}

#[test]
fn ppoll_finite_timeout_has_no_false_event_loop_progress() {
    linux_compat::ipc_init();
    let event_fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("empty eventfd");
    let mut pollfds = [LinuxPollFd {
        fd: event_fd,
        events: POLLIN,
        revents: -1,
    }];
    let finite_timeout = LinuxTimespec {
        tv_sec: 0,
        tv_nsec: 1_000_000,
    };

    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&finite_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(pollfds[0].revents, 0);

    let one = 1u64.to_le_bytes();
    assert_eq!(linux_compat::fd_write(event_fd, &one), Ok(one.len()));
    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(1))
    );
    assert_eq!(pollfds[0].revents, POLLIN);

    linux_compat::fd_close(event_fd).expect("close eventfd");
}

#[cfg(target_os = "linux")]
#[test]
fn raw_host_ppoll_and_fcntl_use_registry_backed_host_fd() {
    let runtime = serialized_raw_runtime();
    let (read_end, mut write_end) = UnixStream::pair().expect("raw stream pair");
    let read_raw = read_end.as_raw_fd();
    let read_fd = runtime.register_raw_host_fd(read_end.into_raw_fd(), "raw read fd");
    assert_ne!(read_fd, read_raw);

    // The standard library creates the pair close-on-exec. The registry must report that.
    assert_eq!(fcntl(read_fd, F_GETFD, 0), Some(Ok(FD_CLOEXEC as usize)));
    assert_eq!(fcntl(read_fd, F_SETFD, 0), Some(Ok(0)));
    assert_eq!(fcntl(read_fd, F_GETFD, 0), Some(Ok(0)));
    assert_eq!(fcntl(read_fd, F_SETFD, FD_CLOEXEC), Some(Ok(0)));
    assert_eq!(fcntl(read_fd, F_GETFD, 0), Some(Ok(FD_CLOEXEC as usize)));
    let before_flags = match fcntl(read_fd, F_GETFL, 0) {
        Some(Ok(flags)) => flags,
        other => panic!("expected raw F_GETFL success, got {other:?}"),
    };
    assert_eq!(before_flags & O_NONBLOCK as usize, 0);
    assert_eq!(fcntl(read_fd, F_SETFL, O_NONBLOCK), Some(Ok(0)));
    assert_eq!(
        fcntl(read_fd, F_SETFL, before_flags as u64 | O_NONBLOCK),
        Some(Ok(0))
    );
    assert_eq!(
        fcntl(read_fd, F_SETFL, O_APPEND | O_NONBLOCK),
        Some(Err(Error::InvalidArgument))
    );
    let after_flags = match fcntl(read_fd, F_GETFL, 0) {
        Some(Ok(flags)) => flags,
        other => panic!("expected raw F_GETFL after set success, got {other:?}"),
    };
    assert_ne!(after_flags & O_NONBLOCK as usize, 0);
    let dup_fd = match fcntl(read_fd, F_DUPFD_CLOEXEC, 64) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected raw F_DUPFD_CLOEXEC success, got {other:?}"),
    };
    assert!(dup_fd >= 64);
    assert!(linux_compat::raw_host_fd(dup_fd).is_ok());

    let mut pollfds = [LinuxPollFd {
        fd: read_fd,
        events: POLLIN,
        revents: -1,
    }];
    let finite_timeout = LinuxTimespec {
        tv_sec: 0,
        tv_nsec: 1_000_000,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&finite_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(pollfds[0].revents, 0);

    write_end.write_all(b"p").expect("write peer");
    assert_eq!(
        dispatch_linux_syscall(
            NR_PPOLL,
            [
                pollfds.as_mut_ptr() as u64,
                pollfds.len() as u64,
                (&finite_timeout as *const LinuxTimespec) as u64,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(1))
    );
    assert_eq!(pollfds[0].revents & POLLIN, POLLIN);

    linux_compat::posix::close(read_fd).expect("close raw read fd");
    linux_compat::posix::close(dup_fd).expect("close raw dup fd");
}

#[test]
fn timerfd_readiness_runtime_behavior() {
    let mut timerfd = TimerFd::new(true);
    let spec = TimerSpec::new(TimerDuration::zero(), TimerDuration::new(0, 3_000_000));

    timerfd.settime_at_ms(0, spec, 10).expect("settime");

    assert_eq!(timerfd.poll_at_ms(12), Ok(0));
    assert_eq!(timerfd.poll_at_ms(13), Ok(EPOLLIN));
}

#[test]
fn timerfd_read_returns_expiration_count_once_for_oneshot() {
    let mut timerfd = TimerFd::new(true);
    let spec = TimerSpec::new(TimerDuration::zero(), TimerDuration::new(0, 1_000_000));

    timerfd.settime_at_ms(0, spec, 0).expect("settime");

    assert_eq!(read_timerfd_u64(&mut timerfd, 1), Ok(1));
    let mut buf = [0u8; core::mem::size_of::<u64>()];
    assert_eq!(timerfd.read_at_ms(&mut buf, 1), Err(Error::WouldBlock));
}

#[test]
fn timerfd_large_read_buffer_returns_8() {
    let mut timerfd = TimerFd::new(true);
    let spec = TimerSpec::new(TimerDuration::zero(), TimerDuration::new(0, 1_000_000));
    let mut buf = [0xffu8; 16];

    timerfd.settime_at_ms(0, spec, 0).expect("settime");

    assert_eq!(timerfd.read_at_ms(&mut buf, 1), Ok(8));
    assert_eq!(u64::from_le_bytes(buf[..8].try_into().unwrap()), 1);
    assert_eq!(&buf[8..], &[0xffu8; 8]);
}

#[test]
fn timerfd_duplicate_shares_expiration_state() {
    linux_compat::ipc_init();
    let fd = linux_compat::timerfd_create_with_flags(CLOCK_MONOTONIC as i32, true, false)
        .expect("native timerfd");
    let dup_fd = match fcntl(fd, F_DUPFD, 64) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected F_DUPFD success, got {other:?}"),
    };
    let spec = TimerSpec::new(TimerDuration::zero(), TimerDuration::new(0, 1_000_000));

    linux_compat::timerfd_settime(fd, 0, spec, None).expect("settime");

    let _telemetry_guard = TelemetryHookGuard;
    libos_common::set_query_telemetry_hook(Some(telemetry_tick_2));
    assert_eq!(read_eventfd_u64(dup_fd), Ok(1));
    let mut buf = [0u8; 8];
    assert_eq!(linux_compat::fd_read(fd, &mut buf), Err(Error::WouldBlock));

    linux_compat::fd_close(fd).expect("close timerfd");
    linux_compat::fd_close(dup_fd).expect("close duplicated timerfd");
}

#[test]
fn socketpair_validates_domain_type_and_fd_array_before_claiming_success() {
    assert_invalid(NR_SOCKETPAIR, [2, SOCK_STREAM, 0, 0, 0, 0]);
    assert_invalid(NR_SOCKETPAIR, [AF_UNIX, SOCK_STREAM | 0x4000, 0, 0, 0, 0]);

    linux_compat::ipc_init();
    assert_invalid(
        NR_SOCKETPAIR,
        [
            AF_UNIX,
            SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC,
            0,
            0,
            0,
            0,
        ],
    );
}

#[test]
fn socketpair_nonblock_cloexec_flags_are_recorded() {
    linux_compat::ipc_init();
    let mut fds = [-1i32; 2];
    let result = dispatch_linux_syscall(
        NR_SOCKETPAIR,
        [
            AF_UNIX,
            SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr() as u64,
            0,
            0,
        ],
    );

    assert_eq!(result, Some(Ok(0)));
    for fd in fds {
        let meta = linux_compat::fd_metadata(fd).expect("socketpair fd metadata");
        assert_eq!(meta.kind, FdKind::LocalSocket);
        assert!(meta.status_flags.contains(FdStatusFlags::NONBLOCK));
        assert!(meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC));
        linux_compat::fd_close(fd).expect("close socketpair fd");
    }
}

#[test]
fn fcntl_getfd_setfd_roundtrip_native_eventfd() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, false, false, false).expect("native eventfd");

    assert_eq!(fcntl(fd, F_GETFD, 0), Some(Ok(0)));
    assert_eq!(fcntl(fd, F_SETFD, FD_CLOEXEC), Some(Ok(0)));
    assert_eq!(fcntl(fd, F_GETFD, 0), Some(Ok(FD_CLOEXEC as usize)));
    let meta = linux_compat::fd_metadata(fd).expect("eventfd metadata");
    assert!(meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC));

    linux_compat::fd_close(fd).expect("close eventfd");
}

#[test]
fn fcntl_getfl_setfl_nonblock_roundtrip_native_socket() {
    linux_compat::ipc_init();
    let mut fds = [-1i32; 2];
    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [AF_UNIX, SOCK_STREAM, 0, fds.as_mut_ptr() as u64, 0, 0],
        ),
        Some(Ok(0))
    );

    let before_flags = match fcntl(fds[0], F_GETFL, 0) {
        Some(Ok(flags)) => flags,
        other => panic!("expected native F_GETFL success, got {other:?}"),
    };
    assert_eq!(before_flags, 0);
    assert_eq!(fcntl(fds[0], F_SETFL, O_NONBLOCK), Some(Ok(0)));
    assert_eq!(
        fcntl(fds[0], F_SETFL, before_flags as u64 | O_NONBLOCK),
        Some(Ok(0))
    );
    assert_eq!(
        fcntl(fds[0], F_SETFL, O_APPEND | O_NONBLOCK),
        Some(Err(Error::InvalidArgument))
    );
    assert_eq!(fcntl(fds[0], F_GETFL, 0), Some(Ok(O_NONBLOCK as usize)));
    let meta = linux_compat::fd_metadata(fds[0]).expect("socket metadata");
    assert!(meta.status_flags.contains(FdStatusFlags::NONBLOCK));

    for fd in fds {
        linux_compat::fd_close(fd).expect("close socket fd");
    }
}

#[test]
fn fcntl_dupfd_cloexec_preserves_generation_and_sets_descriptor_flag() {
    linux_compat::ipc_init();
    let fd =
        linux_compat::eventfd_create_with_flags(0, true, false, false).expect("native eventfd");
    let source_meta = linux_compat::fd_metadata(fd).expect("source metadata");

    let dup_fd = match fcntl(fd, F_DUPFD_CLOEXEC, 64) {
        Some(Ok(fd)) => fd as i32,
        other => panic!("expected F_DUPFD_CLOEXEC success, got {other:?}"),
    };

    assert!(dup_fd >= 64);
    let dup_meta = linux_compat::fd_metadata(dup_fd).expect("dup metadata");
    assert_eq!(dup_meta.kind, FdKind::EventFd);
    assert_eq!(dup_meta.generation, source_meta.generation);
    assert!(dup_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        dup_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    assert_eq!(linux_compat::fd_write(fd, &21u64.to_le_bytes()), Ok(8));
    assert_eq!(read_eventfd_u64(dup_fd), Ok(21));

    linux_compat::fd_close(fd).expect("close source eventfd");
    linux_compat::fd_close(dup_fd).expect("close duplicated eventfd");
}

#[test]
fn sendmsg_recvmsg_reject_nonblocking_shortcuts_and_malformed_scm_rights() {
    assert_invalid(NR_SENDMSG, [0, 0, MSG_DONTWAIT, 0, 0, 0]);
    assert_invalid(NR_RECVMSG, [0, 0, MSG_DONTWAIT, 0, 0, 0]);

    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut control = [0u8; 64];
    let cmsg = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        core::ptr::write_unaligned(control.as_mut_ptr() as *mut LinuxCmsghdr, cmsg);
    }
    control[hdr_len..hdr_len + 4].copy_from_slice(&7i32.to_le_bytes());
    let sendmsg_empty_payload_with_rights = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: 0,
        msg_iovlen: 0,
        msg_control: control.as_mut_ptr() as u64,
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_invalid(
        NR_SENDMSG,
        [
            0,
            (&sendmsg_empty_payload_with_rights as *const LinuxMsghdr) as u64,
            0,
            0,
            0,
            0,
        ],
    );

    let recvmsg_control_len_without_buffer = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: 0,
        msg_iovlen: 0,
        msg_control: 0,
        msg_controllen: hdr_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_invalid(
        NR_RECVMSG,
        [
            0,
            (&recvmsg_control_len_without_buffer as *const LinuxMsghdr) as u64,
            0,
            0,
            0,
            0,
        ],
    );
}

fn native_socketpair(sock_type: u64) -> [i32; 2] {
    let mut fds = [-1i32; 2];
    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [AF_UNIX, sock_type, 0, fds.as_mut_ptr() as u64, 0, 0],
        ),
        Some(Ok(0))
    );
    fds
}

fn send_one_right(sender_fd: i32, sent_fd: i32, payload: u8) {
    send_rights_payload(sender_fd, &[sent_fd], &[payload]).expect("send one right");
}

fn send_payload(sender_fd: i32, payload: &[u8]) -> linux_compat::Result<usize> {
    let send_iov = LinuxIovec {
        iov_base: payload.as_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let send_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&send_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: 0,
        msg_controllen: 0,
        msg_flags: 0,
        __pad2: 0,
    };
    dispatch_linux_syscall(
        NR_SENDMSG,
        [
            sender_fd as u64,
            (&send_msg as *const LinuxMsghdr) as u64,
            0,
            0,
            0,
            0,
        ],
    )
    .expect("sendmsg dispatched")
}

fn send_rights_payload(
    sender_fd: i32,
    sent_fds: &[i32],
    payload: &[u8],
) -> linux_compat::Result<usize> {
    send_rights_payload_with_flags(sender_fd, sent_fds, payload, 0)
}

fn send_rights_payload_with_flags(
    sender_fd: i32,
    sent_fds: &[i32],
    payload: &[u8],
    flags: u64,
) -> linux_compat::Result<usize> {
    let send_iov = LinuxIovec {
        iov_base: payload.as_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of_val(sent_fds);
    let control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut send_control = [0u8; 64];
    let cmsg = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        core::ptr::write_unaligned(send_control.as_mut_ptr() as *mut LinuxCmsghdr, cmsg);
    }
    for (idx, sent_fd) in sent_fds.iter().copied().enumerate() {
        let off = hdr_len + idx * core::mem::size_of::<i32>();
        send_control[off..off + 4].copy_from_slice(&sent_fd.to_le_bytes());
    }
    let send_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&send_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: send_control.as_mut_ptr() as u64,
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    dispatch_linux_syscall(
        NR_SENDMSG,
        [
            sender_fd as u64,
            (&send_msg as *const LinuxMsghdr) as u64,
            flags,
            0,
            0,
            0,
        ],
    )
    .expect("sendmsg dispatched")
}

fn recv_one_right(receiver_fd: i32, flags: u64) -> (i32, [u8; 1]) {
    let (received_fds, recv_payload) =
        recv_payload_and_rights(receiver_fd, 1, 1, flags).expect("recv one right");
    assert_eq!(received_fds.len(), 1);
    (received_fds[0], [recv_payload[0]])
}

fn recv_payload_and_rights(
    receiver_fd: i32,
    payload_len: usize,
    max_fds: usize,
    flags: u64,
) -> linux_compat::Result<(Vec<i32>, Vec<u8>)> {
    let mut recv_payload = vec![0u8; payload_len];
    let recv_iov = LinuxIovec {
        iov_base: recv_payload.as_mut_ptr() as u64,
        iov_len: recv_payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + max_fds * core::mem::size_of::<i32>();
    let control_len = if max_fds == 0 {
        0
    } else {
        align_up(cmsg_len, core::mem::size_of::<usize>())
    };
    let mut recv_control = vec![0u8; control_len.max(1)];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: if max_fds == 0 {
            0
        } else {
            recv_control.as_mut_ptr() as u64
        },
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    let read_len = dispatch_linux_syscall(
        NR_RECVMSG,
        [
            receiver_fd as u64,
            (&mut recv_msg as *mut LinuxMsghdr) as u64,
            flags,
            0,
            0,
            0,
        ],
    )
    .expect("recvmsg dispatched")?;
    recv_payload.truncate(read_len);

    let mut received_fds = Vec::new();
    if recv_msg.msg_controllen > 0 {
        let recv_cmsg =
            unsafe { core::ptr::read_unaligned(recv_control.as_ptr() as *const LinuxCmsghdr) };
        assert_eq!(recv_cmsg.cmsg_level, SOL_SOCKET);
        assert_eq!(recv_cmsg.cmsg_type, SCM_RIGHTS);
        let payload_bytes = recv_cmsg.cmsg_len - hdr_len;
        assert_eq!(payload_bytes % core::mem::size_of::<i32>(), 0);
        for chunk in recv_control[hdr_len..hdr_len + payload_bytes].chunks_exact(4) {
            received_fds.push(i32::from_le_bytes(
                chunk.try_into().expect("received fd chunk"),
            ));
        }
    }

    Ok((received_fds, recv_payload))
}

fn recv_payload_without_rights(receiver_fd: i32, payload_len: usize) -> Vec<u8> {
    let (received_fds, recv_payload) =
        recv_payload_and_rights(receiver_fd, payload_len, 1, 0).expect("recv payload");
    assert!(received_fds.is_empty());
    recv_payload
}

#[test]
fn close_on_exec_and_nonblocking_state_must_survive_fd_transfer() {
    linux_compat::ipc_init();
    let mut control_fds = [-1i32; 2];
    let mut data_fds = [-1i32; 2];

    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [
                AF_UNIX,
                SOCK_STREAM,
                0,
                control_fds.as_mut_ptr() as u64,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );
    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [
                AF_UNIX,
                SOCK_STREAM | SOCK_NONBLOCK,
                0,
                data_fds.as_mut_ptr() as u64,
                0,
                0,
            ],
        ),
        Some(Ok(0))
    );

    let source_meta = linux_compat::fd_metadata(data_fds[0]).expect("source metadata");
    assert_eq!(source_meta.kind, FdKind::LocalSocket);
    assert!(source_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        !source_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    let payload = [b'F'];
    let send_iov = LinuxIovec {
        iov_base: payload.as_ptr() as u64,
        iov_len: payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut send_control = [0u8; 64];
    let cmsg = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        core::ptr::write_unaligned(send_control.as_mut_ptr() as *mut LinuxCmsghdr, cmsg);
    }
    send_control[hdr_len..hdr_len + 4].copy_from_slice(&data_fds[0].to_le_bytes());
    let send_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&send_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: send_control.as_mut_ptr() as u64,
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_SENDMSG,
            [
                control_fds[0] as u64,
                (&send_msg as *const LinuxMsghdr) as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(payload.len()))
    );

    let mut recv_payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: recv_payload.as_mut_ptr() as u64,
        iov_len: recv_payload.len() as u64,
    };
    let mut recv_control = [0u8; 64];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    assert_eq!(
        dispatch_linux_syscall(
            NR_RECVMSG,
            [
                control_fds[1] as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        ),
        Some(Ok(payload.len()))
    );
    assert_eq!(recv_payload, payload);

    let recv_cmsg =
        unsafe { core::ptr::read_unaligned(recv_control.as_ptr() as *const LinuxCmsghdr) };
    assert_eq!(recv_cmsg.cmsg_len, cmsg_len);
    assert_eq!(recv_cmsg.cmsg_level, SOL_SOCKET);
    assert_eq!(recv_cmsg.cmsg_type, SCM_RIGHTS);
    let received_fd = i32::from_le_bytes(
        recv_control[hdr_len..hdr_len + 4]
            .try_into()
            .expect("received fd bytes"),
    );
    let received_meta = linux_compat::fd_metadata(received_fd).expect("received metadata");
    assert_eq!(received_meta.kind, FdKind::LocalSocket);
    assert_eq!(received_meta.generation, source_meta.generation);
    assert!(received_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        received_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    linux_compat::fd_close(data_fds[0]).expect("close original transferred fd");
    assert_eq!(linux_compat::fd_write(data_fds[1], b"z"), Ok(1));
    let mut identity_probe = [0u8; 1];
    assert_eq!(
        linux_compat::fd_read(received_fd, &mut identity_probe),
        Ok(1)
    );
    assert_eq!(identity_probe, [b'z']);

    for fd in [control_fds[0], control_fds[1], data_fds[1], received_fd] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_without_cmsg_cloexec_preserves_generation_status_but_clears_descriptor_flags() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC);

    let source_meta = linux_compat::fd_metadata(data_fds[0]).expect("source metadata");
    assert!(source_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        source_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    // A send-side CMSG_CLOEXEC has no effect on flags installed by the receiver.
    send_rights_payload_with_flags(control_fds[0], &[data_fds[0]], b"N", MSG_CMSG_CLOEXEC)
        .expect("send with receiver-only flag");
    let (received_fd, recv_payload) = recv_one_right(control_fds[1], 0);
    assert_eq!(recv_payload, [b'N']);

    let received_meta = linux_compat::fd_metadata(received_fd).expect("received metadata");
    assert_eq!(received_meta.kind, FdKind::LocalSocket);
    assert_eq!(received_meta.generation, source_meta.generation);
    assert!(received_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        !received_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fd,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_two_messages_preserve_order() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let first_fd =
        linux_compat::eventfd_create_with_flags(11, false, false, false).expect("first eventfd");
    let second_fd =
        linux_compat::eventfd_create_with_flags(22, false, false, false).expect("second eventfd");
    let first_meta = linux_compat::fd_metadata(first_fd).expect("first metadata");
    let second_meta = linux_compat::fd_metadata(second_fd).expect("second metadata");

    send_one_right(control_fds[0], first_fd, b'A');
    send_one_right(control_fds[0], second_fd, b'B');

    let (received_first, first_payload) = recv_one_right(control_fds[1], 0);
    let (received_second, second_payload) = recv_one_right(control_fds[1], 0);

    assert_eq!(first_payload, [b'A']);
    assert_eq!(second_payload, [b'B']);
    assert_eq!(
        linux_compat::fd_metadata(received_first)
            .expect("received first metadata")
            .generation,
        first_meta.generation
    );
    assert_eq!(
        linux_compat::fd_metadata(received_second)
            .expect("received second metadata")
            .generation,
        second_meta.generation
    );

    for fd in [
        control_fds[0],
        control_fds[1],
        first_fd,
        second_fd,
        received_first,
        received_second,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_payload_without_rights_before_rights_does_not_steal_control() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);

    assert_eq!(send_payload(control_fds[0], b"A"), Ok(1));
    send_one_right(control_fds[0], data_fds[0], b'B');

    assert_eq!(recv_payload_without_rights(control_fds[1], 1), b"A");
    let (received_fd, recv_payload) = recv_one_right(control_fds[1], 0);
    assert_eq!(recv_payload, [b'B']);
    assert_eq!(
        linux_compat::fd_metadata(received_fd)
            .expect("received metadata")
            .generation,
        linux_compat::fd_metadata(data_fds[0])
            .expect("source metadata")
            .generation
    );

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fd,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_partial_recv_does_not_detach_rights_from_payload() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);

    assert_eq!(
        send_rights_payload(control_fds[0], &[data_fds[0]], b"CD"),
        Ok(2)
    );

    let mut one_byte = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: one_byte.as_mut_ptr() as u64,
        iov_len: one_byte.len() as u64,
    };
    let mut recv_control = [0u8; 64];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: recv_control.len() as u64,
        msg_flags: 0,
        __pad2: 0,
    };

    assert_eq!(
        dispatch_err(
            NR_RECVMSG,
            [
                control_fds[1] as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Error::WouldBlock
    );
    assert_eq!(one_byte, [0]);
    assert!(recv_control.iter().all(|byte| *byte == 0));

    let (received_fds, recv_payload) =
        recv_payload_and_rights(control_fds[1], 2, 1, 0).expect("retry full payload");
    assert_eq!(recv_payload, b"CD");
    assert_eq!(received_fds.len(), 1);

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fds[0],
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_plain_read_discards_rights_and_does_not_block_later_payload() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);

    send_one_right(control_fds[0], data_fds[0], b'R');

    let mut plain_read = [0u8; 1];
    assert_eq!(
        linux_compat::fd_read(control_fds[1], &mut plain_read),
        Ok(1)
    );
    assert_eq!(plain_read, [b'R']);

    assert_eq!(send_payload(control_fds[0], b"L"), Ok(1));
    let (received_fds, recv_payload) =
        recv_payload_and_rights(control_fds[1], 1, 1, 0).expect("later recvmsg");
    assert_eq!(recv_payload, b"L");
    assert!(received_fds.is_empty());

    for fd in [control_fds[0], control_fds[1], data_fds[0], data_fds[1]] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_short_control_fails_without_consuming_payload() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);
    let source_meta = linux_compat::fd_metadata(data_fds[0]).expect("source metadata");

    send_one_right(control_fds[0], data_fds[0], b'T');

    let mut recv_payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: recv_payload.as_mut_ptr() as u64,
        iov_len: recv_payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let mut recv_control = [0u8; core::mem::size_of::<LinuxCmsghdr>()];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: hdr_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };

    assert_eq!(
        dispatch_err(
            NR_RECVMSG,
            [
                control_fds[1] as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Error::InvalidArgument
    );
    assert_eq!(recv_payload, [0]);
    assert!(recv_control.iter().all(|byte| *byte == 0));

    let (received_fd, retry_payload) = recv_one_right(control_fds[1], 0);
    assert_eq!(retry_payload, [b'T']);
    let received_meta = linux_compat::fd_metadata(received_fd).expect("received metadata");
    assert_eq!(received_meta.generation, source_meta.generation);
    assert!(received_meta.status_flags.contains(FdStatusFlags::NONBLOCK));
    assert!(
        !received_meta
            .descriptor_flags
            .contains(FdDescriptorFlags::CLOEXEC)
    );

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fd,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_cmsg_space_alignment_fails_without_consuming_payload() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);

    send_one_right(control_fds[0], data_fds[0], b'A');

    let mut recv_payload = [0u8; 1];
    let recv_iov = LinuxIovec {
        iov_base: recv_payload.as_mut_ptr() as u64,
        iov_len: recv_payload.len() as u64,
    };
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    let cmsg_len = hdr_len + core::mem::size_of::<i32>();
    let mut recv_control = [0u8; 64];
    let mut recv_msg = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&recv_iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: recv_control.as_mut_ptr() as u64,
        msg_controllen: cmsg_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };

    assert_eq!(
        dispatch_err(
            NR_RECVMSG,
            [
                control_fds[1] as u64,
                (&mut recv_msg as *mut LinuxMsghdr) as u64,
                0,
                0,
                0,
                0,
            ],
        ),
        Error::InvalidArgument
    );
    assert_eq!(recv_payload, [0]);
    assert!(recv_control.iter().all(|byte| *byte == 0));

    let (received_fd, retry_payload) = recv_one_right(control_fds[1], 0);
    assert_eq!(retry_payload, [b'A']);

    for fd in [
        control_fds[0],
        control_fds[1],
        data_fds[0],
        data_fds[1],
        received_fd,
    ] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn scm_rights_send_requires_atomic_payload_when_rights_present() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let data_fds = native_socketpair(SOCK_STREAM | SOCK_NONBLOCK);
    let filler = vec![b'X'; IPC_RING_CAPACITY - 2];

    assert_eq!(
        linux_compat::fd_write(control_fds[0], &filler),
        Ok(filler.len())
    );
    assert_eq!(
        send_rights_payload(control_fds[0], &[data_fds[0]], b"YZ"),
        Err(Error::WouldBlock)
    );

    let mut drained = vec![0u8; filler.len()];
    assert_eq!(
        linux_compat::fd_read(control_fds[1], &mut drained),
        Ok(filler.len())
    );
    assert_eq!(drained, filler);

    let (received_fds, recv_payload) =
        recv_payload_and_rights(control_fds[1], 2, 1, 0).expect("empty recv after failed send");
    assert!(received_fds.is_empty());
    assert!(recv_payload.is_empty());

    for fd in [control_fds[0], control_fds[1], data_fds[0], data_fds[1]] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn socket_payload_only_write_preserves_partial_stream_semantics() {
    linux_compat::ipc_init();
    let control_fds = native_socketpair(SOCK_STREAM);
    let filler = vec![b'X'; IPC_RING_CAPACITY - 2];

    assert_eq!(
        linux_compat::fd_write(control_fds[0], &filler),
        Ok(filler.len())
    );
    assert_eq!(linux_compat::fd_write(control_fds[0], b"YZ"), Ok(1));

    let mut drained = vec![0u8; filler.len() + 1];
    assert_eq!(
        linux_compat::fd_read(control_fds[1], &mut drained),
        Ok(filler.len() + 1)
    );
    assert_eq!(&drained[..filler.len()], filler.as_slice());
    assert_eq!(drained[filler.len()], b'Y');

    for fd in control_fds {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn pipe_scm_rights_transfer_is_fail_closed() {
    linux_compat::ipc_init();
    let (read_fd, write_fd) = linux_compat::pipe_create().expect("pipe");
    let event_fd =
        linux_compat::eventfd_create_with_flags(1, false, false, false).expect("eventfd");

    assert_eq!(
        send_rights_payload(write_fd, &[event_fd], b"P"),
        Err(Error::InvalidArgument)
    );

    let mut probe = [0u8; 1];
    assert_eq!(linux_compat::fd_read(read_fd, &mut probe), Ok(0));
    assert_eq!(probe, [0]);

    for fd in [read_fd, write_fd, event_fd] {
        linux_compat::fd_close(fd).expect("close fd");
    }
}

#[test]
fn peer_hangup_must_be_classified_as_hup_or_eof_not_generic_readiness() {
    linux_compat::ipc_init();
    let mut fds = [-1i32; 2];
    assert_eq!(
        dispatch_linux_syscall(
            NR_SOCKETPAIR,
            [AF_UNIX, SOCK_STREAM, 0, fds.as_mut_ptr() as u64, 0, 0,],
        ),
        Some(Ok(0))
    );

    assert_eq!(linux_compat::fd_write(fds[0], b"abc"), Ok(3));
    linux_compat::fd_close(fds[0]).expect("close peer");

    let mut ep = linux_compat::epoll_create();
    linux_compat::epoll_add(&mut ep, fds[1], EPOLLIN | LOCAL_SOCKET_HUP)
        .expect("epoll add local socket");
    let ready_with_buffer = linux_compat::epoll_wait(&ep).expect("ready with buffered data");
    assert_eq!(ready_with_buffer.len(), 1);
    assert_eq!(ready_with_buffer[0].events, EPOLLIN | LOCAL_SOCKET_HUP);

    let mut first = [0u8; 2];
    assert_eq!(linux_compat::fd_read(fds[1], &mut first), Ok(2));
    assert_eq!(first, *b"ab");
    let ready_while_buffered = linux_compat::epoll_wait(&ep).expect("ready while still buffered");
    assert_eq!(ready_while_buffered[0].events, EPOLLIN | LOCAL_SOCKET_HUP);

    let mut last = [0u8; 1];
    assert_eq!(linux_compat::fd_read(fds[1], &mut last), Ok(1));
    assert_eq!(last, [b'c']);
    let mut eof_probe = [0u8; 1];
    assert_eq!(linux_compat::fd_read(fds[1], &mut eof_probe), Ok(0));

    let ready_after_drain = linux_compat::epoll_wait(&ep).expect("hup after drain");
    assert_eq!(ready_after_drain.len(), 1);
    assert_eq!(ready_after_drain[0].events, LOCAL_SOCKET_HUP);

    linux_compat::fd_close(fds[1]).expect("close receiver");
}
