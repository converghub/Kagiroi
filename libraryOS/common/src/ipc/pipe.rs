extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ipc::epoll::{EPOLLIN, EPOLLOUT};
use crate::ipc::fd_table::{FdKind, FdOps};
use crate::ipc::shm_ring::{IPC_RING_CAPACITY, ShmRing};
use crate::task::WaitSet;
use crate::xchan::DoorbellGovernor;
use crate::{Error, Result};

#[derive(Clone)]
pub struct Pipe;

impl Pipe {
    pub fn pair() -> (PipeEnd, PipeEnd) {
        let ring = Arc::new(ShmRing::new());
        (
            PipeEnd {
                ring: ring.clone(),
                is_read: true,
                governor: None,
            },
            PipeEnd {
                ring,
                is_read: false,
                governor: Some(ShmRing::governor()),
            },
        )
    }
}

pub struct PipeEnd {
    ring: Arc<ShmRing>,
    is_read: bool,
    governor: Option<DoorbellGovernor>,
}

// A single data operation cannot consume or publish more than the existing
// local ring's usable capacity. The scratch does not own any ring state.
fn bounded_vector_len(lengths: impl Iterator<Item = usize>) -> usize {
    lengths.fold(0usize, |total, len| {
        total.saturating_add(len).min(IPC_RING_CAPACITY - 1)
    })
}

fn vector_scratch(len: usize) -> Result<Vec<u8>> {
    let mut scratch = Vec::new();
    scratch.try_reserve_exact(len).map_err(|_| Error::IOError)?;
    Ok(scratch)
}

impl PipeEnd {
    /// Attempt one whole-buffer write on this native local writer. If the
    /// current ring has insufficient room, return zero without queuing a
    /// partial prefix. It uses the existing non-waiting local write, without
    /// changing capacity or implementing a Linux syscall/PIPE_BUF policy.
    pub fn try_write_whole(&mut self, buf: &[u8]) -> Result<usize> {
        if self.is_read {
            return Err(Error::InvalidArgument);
        }
        let Some(gov) = self.governor.as_mut() else {
            return Err(Error::InvalidArgument);
        };
        self.ring.write_whole(buf, gov)
    }

    /// Snapshot the number of ordinary queued bytes on this local read end
    /// without consuming any. A later scalar read need not see the same count
    /// if the writer has queued more bytes in the meantime. Only the native
    /// read end supports this query; it does not implement a Linux ioctl.
    pub fn readable_bytes(&self) -> Result<usize> {
        if !self.is_read || self.ring.is_read_closed() {
            return Err(Error::InvalidArgument);
        }
        self.ring.readiness_error()?;
        let count = self.ring.fill_len();
        self.ring.readiness_error()?;
        Ok(count as usize)
    }

    /// Native local scatter read: perform one existing scalar operation and
    /// distribute exactly its returned prefix. Unfilled destinations are
    /// unchanged. This is not a Linux descriptor/syscall routing change.
    pub fn read_vectored(&mut self, buffers: &mut [&mut [u8]]) -> Result<usize> {
        match buffers {
            [] => return self.read(&mut []),
            [out] => return self.read(out),
            _ => {}
        }
        if !self.is_read || self.ring.is_read_closed() {
            return Err(Error::InvalidArgument);
        }
        let len = bounded_vector_len(buffers.iter().map(|out| out.len()));
        let mut scratch = vector_scratch(len)?;
        scratch.resize(len, 0);
        let received = self.read(&mut scratch)?;
        let mut at = 0;
        for out in buffers {
            let take = (received - at).min(out.len());
            out[..take].copy_from_slice(&scratch[at..at + take]);
            at += take;
            if at == received {
                break;
            }
        }
        Ok(received)
    }

    /// Native local gather write: submit the concatenated prefix through one
    /// existing scalar write, with its usual capacity and notification rules.
    pub fn write_vectored(&mut self, buffers: &[&[u8]]) -> Result<usize> {
        match buffers {
            [] => return self.write(&[]),
            [input] => return self.write(input),
            _ => {}
        }
        if self.is_read || self.governor.is_none() {
            return Err(Error::InvalidArgument);
        }
        let len = bounded_vector_len(buffers.iter().map(|input| input.len()));
        let mut scratch = vector_scratch(len)?;
        for input in buffers {
            let take = (len - scratch.len()).min(input.len());
            scratch.extend_from_slice(&input[..take]);
            if scratch.len() == len {
                break;
            }
        }
        self.write(&scratch)
    }

    pub fn into_fd_ops(self) -> Box<dyn FdOps> {
        Box::new(self)
    }

    pub fn fd_kind(&self) -> FdKind {
        if self.is_read {
            FdKind::PipeRead
        } else {
            FdKind::PipeWrite
        }
    }

    #[doc(hidden)]
    pub fn poison_for_test_only(&self) {
        self.ring.poison_for_test_only();
    }
}

impl FdOps for PipeEnd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if !self.is_read {
            return Err(Error::InvalidArgument);
        }
        if self.ring.is_read_closed() {
            return Err(Error::InvalidArgument);
        }
        self.ring.read(buf)
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if self.is_read {
            return Err(Error::InvalidArgument);
        }
        let Some(gov) = self.governor.as_mut() else {
            return Err(Error::InvalidArgument);
        };
        self.ring.write(buf, gov)
    }

    fn poll(&self) -> Result<u32> {
        self.ring.readiness_error()?;
        if self.is_read {
            if self.ring.readable() {
                Ok(EPOLLIN)
            } else {
                Ok(0)
            }
        } else if self.ring.writable() {
            Ok(EPOLLOUT)
        } else {
            Ok(0)
        }
    }

    fn wait_hint(&self) -> Result<WaitSet> {
        self.ring.readiness_error()?;
        if self.is_read {
            self.ring.wait_hint_read()
        } else {
            Ok(WaitSet::NONE)
        }
    }

    fn close(&mut self) -> Result<()> {
        if self.is_read {
            self.ring.close_read();
        } else {
            self.ring.close_write();
        }
        Ok(())
    }
}
