use crate::server::ipc::epoll::{EpollManager, wait_with_buffer};
use crate::{Error, Result};

#[cfg(target_arch = "aarch64")]
const NR_EPOLL_CREATE1: usize = 20;
#[cfg(target_arch = "aarch64")]
const NR_EPOLL_CTL: usize = 21;
#[cfg(target_arch = "aarch64")]
const NR_EPOLL_PWAIT: usize = 22;

#[cfg(target_arch = "x86_64")]
const NR_EPOLL_CREATE1: usize = 291;
#[cfg(target_arch = "x86_64")]
const NR_EPOLL_WAIT: usize = 232;
#[cfg(target_arch = "x86_64")]
const NR_EPOLL_CTL: usize = 233;
#[cfg(target_arch = "x86_64")]
const NR_EPOLL_PWAIT: usize = 281;

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_CREATE1: usize = 291;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_WAIT: usize = 232;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_CTL: usize = 233;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_PWAIT: usize = 281;

const EPOLL_CTL_DEL: i32 = 2;
const O_CLOEXEC: u64 = 0x0008_0000;

#[inline]
fn read_epoll_events(event_ptr: u64) -> Result<u32> {
    if event_ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let events = unsafe { (event_ptr as *const u32).read_unaligned() };
    Ok(events)
}

#[inline]
fn handle_epoll_wait(args: [u64; 6]) -> Result<usize> {
    let epfd = args[0] as i32;
    let events_ptr = args[1];
    let maxevents = args[2] as i32;
    let timeout_ms = args[3] as i32;
    wait_with_buffer(epfd, events_ptr, maxevents, timeout_ms)
}

pub fn handle_net(nr: usize, args: [u64; 6]) -> Result<usize> {
    let epoll = EpollManager::default();
    match nr {
        NR_EPOLL_CREATE1 => {
            let flags = args[0];
            if (flags & !O_CLOEXEC) != 0 {
                return Err(Error::InvalidArgument);
            }
            epoll.create().map(|fd| fd as usize)
        }
        NR_EPOLL_CTL => {
            let epfd = args[0] as i32;
            let op = args[1] as i32;
            let fd = args[2] as i32;
            let events = if op == EPOLL_CTL_DEL {
                0
            } else {
                read_epoll_events(args[3])?
            };
            epoll.ctl(epfd, op, fd, events)?;
            Ok(0)
        }
        NR_EPOLL_PWAIT => handle_epoll_wait(args),
        #[cfg(not(target_arch = "aarch64"))]
        NR_EPOLL_WAIT => handle_epoll_wait(args),
        _ => Err(Error::NotFound),
    }
}
