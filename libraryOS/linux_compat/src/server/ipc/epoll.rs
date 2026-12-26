use crate::api::errno_translate;
use crate::arch::{linux_abi_syscall1, linux_abi_syscall4, linux_abi_syscall6};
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
const NR_EPOLL_CTL: usize = 233;
#[cfg(target_arch = "x86_64")]
const NR_EPOLL_PWAIT: usize = 281;

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_CREATE1: usize = 291;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_CTL: usize = 233;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_EPOLL_PWAIT: usize = 281;

#[cfg_attr(any(target_arch = "x86_64", target_arch = "x86"), repr(C, packed))]
#[cfg_attr(not(any(target_arch = "x86_64", target_arch = "x86")), repr(C))]
#[derive(Clone, Copy, Default)]
struct LinuxEpollEvent {
    events: u32,
    data: u64,
}

#[derive(Default)]
pub struct EpollManager;

impl EpollManager {
    #[inline]
    pub fn create(&self) -> Result<i32> {
        let ret = unsafe { linux_abi_syscall1(NR_EPOLL_CREATE1, 0) };
        errno_translate(ret).map(|fd| fd as i32)
    }

    #[inline]
    pub fn ctl(&self, epfd: i32, op: i32, fd: i32, events: u32) -> Result<()> {
        let mut event = LinuxEpollEvent {
            events,
            data: fd as u64,
        };
        let event_ptr = if op == 2 {
            0
        } else {
            (&mut event as *mut LinuxEpollEvent) as usize
        };
        let ret = unsafe {
            linux_abi_syscall4(
                NR_EPOLL_CTL,
                epfd as usize,
                op as usize,
                fd as usize,
                event_ptr,
            )
        };
        errno_translate(ret).map(|_| ())
    }

    #[inline]
    pub fn wait(&self, epfd: i32, timeout_ms: i32) -> Result<usize> {
        let mut scratch = [LinuxEpollEvent::default(); 16];
        wait_with_buffer(
            epfd,
            scratch.as_mut_ptr() as u64,
            scratch.len() as i32,
            timeout_ms,
        )
    }
}

#[inline]
pub(crate) fn wait_with_buffer(
    epfd: i32,
    events_ptr: u64,
    maxevents: i32,
    timeout_ms: i32,
) -> Result<usize> {
    if events_ptr == 0 || maxevents <= 0 {
        return Err(Error::InvalidArgument);
    }
    let ret = unsafe {
        linux_abi_syscall6(
            NR_EPOLL_PWAIT,
            epfd as usize,
            events_ptr as usize,
            maxevents as usize,
            timeout_ms as usize,
            0,
            0,
        )
    };
    errno_translate(ret)
}
