extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::ipc::epoll::{EPOLLIN, EPOLLOUT};
use crate::ipc::fd_table::{FdKind, FdOps};
use crate::{Error, Result};

const EVENTFD_IO_SIZE: usize = core::mem::size_of::<u64>();
const EVENTFD_COUNTER_MAX: u64 = u64::MAX - 1;

pub struct EventFd {
    state: Arc<spin::Mutex<EventFdState>>,
    semaphore: bool,
}

struct EventFdState {
    counter: u64,
}

impl EventFd {
    pub fn new(counter: u64, _nonblock: bool, semaphore: bool) -> Self {
        Self {
            state: Arc::new(spin::Mutex::new(EventFdState { counter })),
            semaphore,
        }
    }

    pub fn into_fd_ops(self) -> Box<dyn FdOps> {
        Box::new(self)
    }

    pub const fn fd_kind(&self) -> FdKind {
        FdKind::EventFd
    }
}

impl FdOps for EventFd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.len() < EVENTFD_IO_SIZE {
            return Err(Error::InvalidArgument);
        }
        let mut state = self.state.lock();
        if state.counter == 0 {
            return Err(Error::WouldBlock);
        }

        let value = if self.semaphore {
            state.counter -= 1;
            1
        } else {
            let value = state.counter;
            state.counter = 0;
            value
        };
        buf[..EVENTFD_IO_SIZE].copy_from_slice(&value.to_le_bytes());
        Ok(EVENTFD_IO_SIZE)
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if buf.len() < EVENTFD_IO_SIZE {
            return Err(Error::InvalidArgument);
        }
        let value = u64::from_le_bytes(
            buf[..EVENTFD_IO_SIZE]
                .try_into()
                .map_err(|_| Error::InvalidArgument)?,
        );
        if value == 0 {
            return Ok(EVENTFD_IO_SIZE);
        }
        if value == u64::MAX {
            return Err(Error::InvalidArgument);
        }
        let mut state = self.state.lock();
        let Some(next) = state.counter.checked_add(value) else {
            return Err(Error::WouldBlock);
        };
        if next > EVENTFD_COUNTER_MAX {
            return Err(Error::WouldBlock);
        }

        state.counter = next;
        Ok(EVENTFD_IO_SIZE)
    }

    fn poll(&self) -> Result<u32> {
        let state = self.state.lock();
        let mut readiness = 0;
        if state.counter > 0 {
            readiness |= EPOLLIN;
        }
        if state.counter < EVENTFD_COUNTER_MAX {
            readiness |= EPOLLOUT;
        }
        Ok(readiness)
    }

    fn duplicate_for_rights_transfer(&self) -> Result<Box<dyn FdOps>> {
        Ok(Box::new(Self {
            state: self.state.clone(),
            semaphore: self.semaphore,
        }))
    }
}
