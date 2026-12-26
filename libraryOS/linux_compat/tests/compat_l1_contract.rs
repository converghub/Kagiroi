#![cfg(feature = "linux-compat-server")]

use linux_compat::Error;
use linux_compat::server::syscalls::dispatch::dispatch_linux_syscall;
use linux_compat::server::syscalls::sync_wait::handle_sync_wait;

#[cfg(target_arch = "aarch64")]
const NR_EPOLL_CREATE1: usize = 20;
#[cfg(not(target_arch = "aarch64"))]
const NR_EPOLL_CREATE1: usize = 291;

#[cfg(target_arch = "aarch64")]
const NR_EVENTFD2: usize = 19;
#[cfg(not(target_arch = "aarch64"))]
const NR_EVENTFD2: usize = 290;

const EFD_SEMAPHORE: u32 = 0x1;
const EFD_NONBLOCK: u32 = 0x0000_0800;
const EFD_CLOEXEC: u32 = 0x0008_0000;
const EVENTFD_ALLOWED_FLAGS: u32 = EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC;

#[test]
fn l1_contract_epoll_create1_rejects_unknown_flags() {
    let args = [0xdead_beefu64, 0, 0, 0, 0, 0];
    assert_eq!(
        dispatch_linux_syscall(NR_EPOLL_CREATE1, args),
        Some(Err(Error::InvalidArgument))
    );
}

#[test]
fn l1_contract_eventfd2_rejects_unknown_flags() {
    let args = [0, (EVENTFD_ALLOWED_FLAGS | 0x4) as u64, 0, 0, 0, 0];
    assert_eq!(
        handle_sync_wait(NR_EVENTFD2, args),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        dispatch_linux_syscall(NR_EVENTFD2, args),
        Some(Err(Error::InvalidArgument))
    );
}
