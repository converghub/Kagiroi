extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::ipc::epoll::EPOLLIN;
use crate::ipc::fd_table::{FdKind, FdOps};
use crate::task::WaitSet;
use crate::{Error, Result};

const TIMERFD_IO_SIZE: usize = core::mem::size_of::<u64>();
const NS_PER_SEC: i64 = 1_000_000_000;
const NS_PER_MS: i64 = 1_000_000;
const MS_PER_SEC: u64 = 1_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TimerDuration {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

impl TimerDuration {
    pub const fn new(tv_sec: i64, tv_nsec: i64) -> Self {
        Self { tv_sec, tv_nsec }
    }

    pub const fn zero() -> Self {
        Self {
            tv_sec: 0,
            tv_nsec: 0,
        }
    }

    pub fn is_zero(self) -> bool {
        self.tv_sec == 0 && self.tv_nsec == 0
    }

    pub fn to_coarse_ms_ceil(self) -> Result<u64> {
        if self.tv_sec < 0 || self.tv_nsec < 0 || self.tv_nsec >= NS_PER_SEC {
            return Err(Error::InvalidArgument);
        }
        let sec_ms = (self.tv_sec as u64)
            .checked_mul(MS_PER_SEC)
            .ok_or(Error::InvalidArgument)?;
        let nsec_ms = ((self.tv_nsec + NS_PER_MS - 1) / NS_PER_MS) as u64;
        sec_ms.checked_add(nsec_ms).ok_or(Error::InvalidArgument)
    }

    pub fn from_coarse_ms(ms: u64) -> Self {
        let ms = ms.min(i64::MAX as u64);
        Self {
            tv_sec: (ms / MS_PER_SEC) as i64,
            tv_nsec: ((ms % MS_PER_SEC) as i64) * NS_PER_MS,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TimerSpec {
    pub interval: TimerDuration,
    pub value: TimerDuration,
}

impl TimerSpec {
    pub const fn new(interval: TimerDuration, value: TimerDuration) -> Self {
        Self { interval, value }
    }

    pub const fn disarmed() -> Self {
        Self {
            interval: TimerDuration::zero(),
            value: TimerDuration::zero(),
        }
    }

    pub fn validate(self) -> Result<()> {
        let _ = self.interval.to_coarse_ms_ceil()?;
        let _ = self.value.to_coarse_ms_ceil()?;
        Ok(())
    }
}

pub struct TimerFd {
    state: Arc<spin::Mutex<TimerFdState>>,
}

struct TimerFdState {
    interval_ms: u64,
    next_expiration_ms: Option<u64>,
    expirations: u64,
}

impl TimerFd {
    pub fn new(_nonblock: bool) -> Self {
        Self {
            state: Arc::new(spin::Mutex::new(TimerFdState {
                interval_ms: 0,
                next_expiration_ms: None,
                expirations: 0,
            })),
        }
    }

    pub fn into_fd_ops(self) -> Box<dyn FdOps> {
        Box::new(self)
    }

    pub const fn fd_kind(&self) -> FdKind {
        FdKind::TimerFd
    }

    pub fn settime_at_ms(
        &mut self,
        flags: u32,
        new_value: TimerSpec,
        now_ms: u64,
    ) -> Result<TimerSpec> {
        if flags != 0 {
            return Err(Error::InvalidArgument);
        }
        new_value.validate()?;
        let mut state = self.state.lock();
        state.update_expirations(now_ms);
        let old_value = state.gettime_at_ms(now_ms)?;
        state.expirations = 0;

        let value_ms = new_value.value.to_coarse_ms_ceil()?;
        if value_ms == 0 {
            state.interval_ms = 0;
            state.next_expiration_ms = None;
            return Ok(old_value);
        }

        state.interval_ms = new_value.interval.to_coarse_ms_ceil()?;
        state.next_expiration_ms =
            Some(now_ms.checked_add(value_ms).ok_or(Error::InvalidArgument)?);
        Ok(old_value)
    }

    pub fn gettime_at_ms(&mut self, now_ms: u64) -> Result<TimerSpec> {
        let mut state = self.state.lock();
        state.gettime_at_ms(now_ms)
    }

    pub fn read_at_ms(&mut self, buf: &mut [u8], now_ms: u64) -> Result<usize> {
        if buf.len() < TIMERFD_IO_SIZE {
            return Err(Error::InvalidArgument);
        }
        let mut state = self.state.lock();
        state.update_expirations(now_ms);
        if state.expirations == 0 {
            return Err(Error::WouldBlock);
        }
        let expirations = state.expirations;
        state.expirations = 0;
        buf[..TIMERFD_IO_SIZE].copy_from_slice(&expirations.to_le_bytes());
        Ok(TIMERFD_IO_SIZE)
    }

    pub fn poll_at_ms(&mut self, now_ms: u64) -> Result<u32> {
        let mut state = self.state.lock();
        state.update_expirations(now_ms);
        if state.expirations > 0 {
            Ok(EPOLLIN)
        } else {
            Ok(0)
        }
    }
}

impl TimerFdState {
    fn gettime_at_ms(&mut self, now_ms: u64) -> Result<TimerSpec> {
        self.update_expirations(now_ms);
        let remaining_ms = self
            .next_expiration_ms
            .map(|deadline| deadline.saturating_sub(now_ms))
            .unwrap_or(0);
        Ok(TimerSpec::new(
            TimerDuration::from_coarse_ms(self.interval_ms),
            TimerDuration::from_coarse_ms(remaining_ms),
        ))
    }

    fn update_expirations(&mut self, now_ms: u64) {
        let Some(deadline) = self.next_expiration_ms else {
            return;
        };
        if now_ms < deadline {
            return;
        }

        if self.interval_ms == 0 {
            self.expirations = self.expirations.saturating_add(1);
            self.next_expiration_ms = None;
            return;
        }

        let elapsed = now_ms.saturating_sub(deadline);
        let periods = elapsed / self.interval_ms + 1;
        self.expirations = self.expirations.saturating_add(periods);
        self.next_expiration_ms = deadline.checked_add(periods.saturating_mul(self.interval_ms));
    }
}

#[inline]
fn current_monotonic_ms() -> u64 {
    crate::query_telemetry()
        .map(|telemetry| telemetry.scheduler_ticks)
        .unwrap_or(0)
}

impl FdOps for TimerFd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.read_at_ms(buf, current_monotonic_ms())
    }

    fn poll(&self) -> Result<u32> {
        let mut state = self.state.lock();
        state.update_expirations(current_monotonic_ms());
        if state.expirations > 0 {
            Ok(EPOLLIN)
        } else {
            Ok(0)
        }
    }

    fn wait_hint(&self) -> Result<WaitSet> {
        let mut state = self.state.lock();
        state.update_expirations(current_monotonic_ms());
        if state.expirations == 0 && state.next_expiration_ms.is_some() {
            Ok(WaitSet::TIMER0)
        } else {
            Ok(WaitSet::NONE)
        }
    }

    fn duplicate_for_rights_transfer(&self) -> Result<Box<dyn FdOps>> {
        Ok(Box::new(Self {
            state: self.state.clone(),
        }))
    }

    fn timerfd_settime(
        &mut self,
        flags: u32,
        new_value: TimerSpec,
        now_ms: u64,
    ) -> Result<TimerSpec> {
        self.settime_at_ms(flags, new_value, now_ms)
    }

    fn timerfd_gettime(&mut self, now_ms: u64) -> Result<TimerSpec> {
        self.gettime_at_ms(now_ms)
    }
}
