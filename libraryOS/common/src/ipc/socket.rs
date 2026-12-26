extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ipc::epoll::{EPOLLIN, EPOLLOUT};
use crate::ipc::fd_table::{FdKind, FdOps, FdTransfer};
use crate::ipc::shm_ring::ShmRing;
use crate::task::WaitSet;
use crate::xchan::DoorbellGovernor;
use crate::{Error, Result};

pub const LOCAL_SOCKET_HUP: u32 = 0x8000_0000;

struct PendingRights {
    bytes_before: usize,
    payload_len: usize,
    rights: Vec<FdTransfer>,
}

pub struct LocalSocketEnd {
    rx: Arc<ShmRing>,
    tx: Arc<ShmRing>,
    rx_rights: Arc<spin::Mutex<VecDeque<PendingRights>>>,
    tx_rights: Arc<spin::Mutex<VecDeque<PendingRights>>>,
    endpoint_refs: Arc<spin::Mutex<usize>>,
    recvmsg_rights_armed: Arc<spin::Mutex<bool>>,
    tx_governor: DoorbellGovernor,
    closed: bool,
    last_rights_write: Option<(usize, usize)>,
    last_recvmsg_rights: Option<Vec<FdTransfer>>,
}

pub struct LocalSocket;

impl LocalSocket {
    pub fn pair() -> (LocalSocketEnd, LocalSocketEnd) {
        let a_to_b = Arc::new(ShmRing::new());
        let b_to_a = Arc::new(ShmRing::new());
        let a_to_b_rights = Arc::new(spin::Mutex::new(VecDeque::new()));
        let b_to_a_rights = Arc::new(spin::Mutex::new(VecDeque::new()));
        (
            LocalSocketEnd {
                rx: b_to_a.clone(),
                tx: a_to_b.clone(),
                rx_rights: b_to_a_rights.clone(),
                tx_rights: a_to_b_rights.clone(),
                endpoint_refs: Arc::new(spin::Mutex::new(1)),
                recvmsg_rights_armed: Arc::new(spin::Mutex::new(false)),
                tx_governor: ShmRing::governor(),
                closed: false,
                last_rights_write: None,
                last_recvmsg_rights: None,
            },
            LocalSocketEnd {
                rx: a_to_b,
                tx: b_to_a,
                rx_rights: a_to_b_rights,
                tx_rights: b_to_a_rights,
                endpoint_refs: Arc::new(spin::Mutex::new(1)),
                recvmsg_rights_armed: Arc::new(spin::Mutex::new(false)),
                tx_governor: ShmRing::governor(),
                closed: false,
                last_rights_write: None,
                last_recvmsg_rights: None,
            },
        )
    }
}

impl LocalSocketEnd {
    pub fn into_fd_ops(self) -> Box<dyn FdOps> {
        Box::new(self)
    }

    pub fn fd_kind(&self) -> FdKind {
        FdKind::LocalSocket
    }

    fn tx_free_space(&self) -> usize {
        let cap = self.tx.capacity().max(2);
        let fill = self.tx.fill_len().min(cap.saturating_sub(1));
        cap.saturating_sub(1 + fill) as usize
    }

    fn rights_read_limit(&self, requested: usize) -> Result<usize> {
        let queue = self.rx_rights.lock();
        let Some(front) = queue.front() else {
            return Ok(requested);
        };
        if front.bytes_before > 0 {
            return Ok(requested.min(front.bytes_before));
        }
        if requested < front.payload_len {
            return Err(Error::WouldBlock);
        }
        Ok(front.payload_len)
    }

    fn note_read_progress(&mut self, read_len: usize, recvmsg_armed: bool) {
        self.last_recvmsg_rights = None;
        if read_len == 0 {
            return;
        }

        let mut queue = self.rx_rights.lock();
        let front_due = queue
            .front()
            .map(|front| front.bytes_before == 0 && read_len == front.payload_len)
            .unwrap_or(false);

        for pending in queue.iter_mut() {
            pending.bytes_before = pending.bytes_before.saturating_sub(read_len);
        }

        if front_due {
            let pending = queue.pop_front().expect("front rights entry");
            if recvmsg_armed {
                self.last_recvmsg_rights = Some(pending.rights);
            }
        }
    }

    #[doc(hidden)]
    pub fn poison_rx_for_test_only(&self) {
        self.rx.poison_for_test_only();
    }
}

impl FdOps for LocalSocketEnd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.rx.is_read_closed() {
            return Err(Error::InvalidArgument);
        }
        let limit = match self.rights_read_limit(buf.len()) {
            Ok(limit) => limit,
            Err(err) => {
                *self.recvmsg_rights_armed.lock() = false;
                return Err(err);
            }
        };
        let recvmsg_armed = {
            let mut armed = self.recvmsg_rights_armed.lock();
            let was_armed = *armed;
            *armed = false;
            was_armed
        };
        let read_len = self.rx.read(&mut buf[..limit])?;
        self.note_read_progress(read_len, recvmsg_armed);
        Ok(read_len)
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        self.last_rights_write = None;
        self.tx.write(buf, &mut self.tx_governor)
    }

    fn sendmsg_write_payload(&mut self, buf: &[u8], rights_present: bool) -> Result<usize> {
        self.last_rights_write = None;
        if rights_present && !buf.is_empty() && self.tx_free_space() < buf.len() {
            return Err(Error::WouldBlock);
        }
        let fill_before = self.tx.fill_len() as usize;
        let wrote = self.tx.write(buf, &mut self.tx_governor)?;
        if rights_present {
            self.last_rights_write = Some((fill_before, wrote));
        }
        Ok(wrote)
    }

    fn poll(&self) -> Result<u32> {
        self.rx.readiness_error()?;
        self.tx.readiness_error()?;
        let mut readiness = 0;
        if self.rx.readable() {
            readiness |= EPOLLIN;
        }
        if self.tx.writable() {
            readiness |= EPOLLOUT;
        }
        if self.rx.is_write_closed() {
            readiness |= LOCAL_SOCKET_HUP;
        }
        Ok(readiness)
    }

    fn wait_hint(&self) -> Result<WaitSet> {
        self.rx.readiness_error()?;
        self.tx.readiness_error()?;
        if self.rx.is_write_closed() {
            return Ok(WaitSet::NONE);
        }
        self.rx.wait_hint_read()
    }

    fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let should_close = {
            let mut refs = self.endpoint_refs.lock();
            *refs = refs.saturating_sub(1);
            *refs == 0
        };
        if should_close {
            self.rx.close_read();
            self.tx.close_write();
        }
        Ok(())
    }

    fn duplicate_for_rights_transfer(&self) -> Result<Box<dyn FdOps>> {
        {
            let mut refs = self.endpoint_refs.lock();
            *refs = refs.saturating_add(1);
        }
        Ok(Box::new(Self {
            rx: self.rx.clone(),
            tx: self.tx.clone(),
            rx_rights: self.rx_rights.clone(),
            tx_rights: self.tx_rights.clone(),
            endpoint_refs: self.endpoint_refs.clone(),
            recvmsg_rights_armed: Arc::new(spin::Mutex::new(false)),
            tx_governor: ShmRing::governor(),
            closed: false,
            last_rights_write: None,
            last_recvmsg_rights: None,
        }))
    }

    fn enqueue_rights_for_sendmsg(&mut self, rights: Vec<FdTransfer>) -> Result<()> {
        if !rights.is_empty() {
            let Some((bytes_before, payload_len)) = self.last_rights_write.take() else {
                return Err(Error::InvalidArgument);
            };
            if payload_len == 0 {
                return Err(Error::InvalidArgument);
            }
            self.tx_rights.lock().push_back(PendingRights {
                bytes_before,
                payload_len,
                rights,
            });
        }
        Ok(())
    }

    fn recvmsg_preflight_rights_capacity(&self, max_rights: usize) -> Result<()> {
        let queue = self.rx_rights.lock();
        let mut arm = false;
        if let Some(front) = queue.front().filter(|front| front.bytes_before == 0) {
            if front.rights.len() > max_rights {
                *self.recvmsg_rights_armed.lock() = false;
                return Err(Error::InvalidArgument);
            }
            arm = true;
        }
        *self.recvmsg_rights_armed.lock() = arm;
        Ok(())
    }

    fn recvmsg_dequeue_rights(&mut self, max_rights: usize) -> Result<Vec<FdTransfer>> {
        let Some(rights) = self.last_recvmsg_rights.take() else {
            return Ok(Vec::new());
        };
        if rights.len() > max_rights {
            return Err(Error::InvalidArgument);
        }
        Ok(rights)
    }
}
