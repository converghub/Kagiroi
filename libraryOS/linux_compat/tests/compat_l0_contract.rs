#![cfg(feature = "linux-compat-server")]

use linux_compat::Error;
use linux_compat::server::syscalls::dispatch::dispatch_linux_syscall;

#[cfg(target_arch = "aarch64")]
const NR_READ: usize = 63;
#[cfg(not(target_arch = "aarch64"))]
const NR_READ: usize = 0;

#[cfg(target_arch = "aarch64")]
const NR_CLOCK_GETTIME: usize = 113;
#[cfg(not(target_arch = "aarch64"))]
const NR_CLOCK_GETTIME: usize = 228;

#[cfg(target_arch = "aarch64")]
const NR_WRITE: usize = 64;
#[cfg(not(target_arch = "aarch64"))]
const NR_WRITE: usize = 1;

const CLOCK_REALTIME: u64 = 0;
const CLOCK_MONOTONIC: u64 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
struct LinuxTimespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[test]
fn l0_contract_io_invalid_args_fail_closed() {
    // read(fd, null, count>0) must fail-closed without host-side side effects.
    let read_args = [0, 0, 1, 0, 0, 0];
    assert_eq!(
        dispatch_linux_syscall(NR_READ, read_args),
        Some(Err(Error::InvalidArgument))
    );

    // write(fd, null, count>0) must fail-closed.
    let write_args = [1, 0, 4, 0, 0, 0];
    assert_eq!(
        dispatch_linux_syscall(NR_WRITE, write_args),
        Some(Err(Error::InvalidArgument))
    );
}

#[test]
fn l0_contract_unknown_syscall_is_unhandled() {
    assert_eq!(dispatch_linux_syscall(usize::MAX, [0; 6]), None);
}

#[test]
fn l0_contract_clock_gettime_requires_valid_clock_and_pointer() {
    assert_eq!(
        dispatch_linux_syscall(NR_CLOCK_GETTIME, [CLOCK_MONOTONIC, 0, 0, 0, 0, 0]),
        Some(Err(Error::InvalidArgument))
    );
    assert_eq!(
        dispatch_linux_syscall(NR_CLOCK_GETTIME, [99, 1, 0, 0, 0, 0]),
        Some(Err(Error::InvalidArgument))
    );
}

#[test]
fn l0_contract_clock_gettime_writes_non_negative_timespec() {
    let mut ts = LinuxTimespec::default();
    let args = [
        CLOCK_REALTIME,
        (&mut ts as *mut LinuxTimespec) as u64,
        0,
        0,
        0,
        0,
    ];
    assert_eq!(dispatch_linux_syscall(NR_CLOCK_GETTIME, args), Some(Ok(0)));
    assert!(ts.tv_sec >= 0);
    assert!((0..1_000_000_000).contains(&ts.tv_nsec));
}
