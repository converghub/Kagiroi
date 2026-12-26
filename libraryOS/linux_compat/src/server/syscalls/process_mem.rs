use crate::{Error, Result};

#[cfg(target_arch = "aarch64")]
const NR_CLOCK_GETTIME: usize = 113;
#[cfg(target_arch = "aarch64")]
const NR_GETPID: usize = 172;
#[cfg(target_arch = "aarch64")]
const NR_GETTID: usize = 178;

#[cfg(target_arch = "x86_64")]
const NR_CLOCK_GETTIME: usize = 228;
#[cfg(target_arch = "x86_64")]
const NR_GETPID: usize = 39;
#[cfg(target_arch = "x86_64")]
const NR_GETTID: usize = 186;

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_CLOCK_GETTIME: usize = 228;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_GETPID: usize = 39;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_GETTID: usize = 186;

const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const NS_PER_MS: i64 = 1_000_000;
const MS_PER_SEC: i64 = 1_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct LinuxTimespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[inline]
fn monotonic_time_ms() -> u64 {
    libos_common::query_telemetry()
        .map(|telemetry| telemetry.scheduler_ticks)
        .unwrap_or(0)
}

#[inline]
fn timespec_from_ms(ms: u64) -> LinuxTimespec {
    let ms = ms.min(i64::MAX as u64) as i64;
    LinuxTimespec {
        tv_sec: ms / MS_PER_SEC,
        tv_nsec: (ms % MS_PER_SEC) * NS_PER_MS,
    }
}

#[inline]
fn handle_clock_gettime(args: [u64; 6]) -> Result<usize> {
    let clock_id = i32::try_from(args[0]).map_err(|_| Error::InvalidArgument)?;
    let timespec_ptr = args[1] as *mut LinuxTimespec;
    if timespec_ptr.is_null() {
        return Err(Error::InvalidArgument);
    }
    match clock_id {
        CLOCK_REALTIME | CLOCK_MONOTONIC => {}
        _ => return Err(Error::InvalidArgument),
    }
    unsafe {
        timespec_ptr.write_unaligned(timespec_from_ms(monotonic_time_ms()));
    }
    Ok(0)
}

pub fn handle_process_mem(nr: usize, _args: [u64; 6]) -> Result<usize> {
    match nr {
        NR_CLOCK_GETTIME => handle_clock_gettime(_args),
        NR_GETPID | NR_GETTID => crate::sys_getpid().map(|pid| pid as usize),
        _ => Err(Error::NotFound),
    }
}
