//! One direction of a channel. Its queue, holders and waiters share a lock.
use alloc::collections::VecDeque;
use alloc::vec::Vec;

#[derive(Debug)]
pub(crate) struct Pipe {
    pub(crate) buf: VecDeque<u8>,
    pub(crate) closed_read: bool,
    pub(crate) closed_write: bool,
    pub(crate) read_end_refs: usize,
    pub(crate) write_end_refs: usize,
    pub(crate) read_waiters: Vec<u32>,
    pub(crate) write_waiters: Vec<u32>,
}

impl Pipe {
    pub(crate) fn new() -> Self {
        Self {
            buf: VecDeque::new(),
            closed_read: false,
            closed_write: false,
            read_end_refs: 0,
            write_end_refs: 0,
            read_waiters: Vec::new(),
            write_waiters: Vec::new(),
        }
    }

    pub(crate) fn register_read_waiter(&mut self, pid: u32) {
        if pid != 0 && !self.read_waiters.contains(&pid) {
            self.read_waiters.push(pid);
        }
    }

    pub(crate) fn unregister_read_waiter(&mut self, pid: u32) {
        if pid != 0 {
            self.read_waiters.retain(|waiter| *waiter != pid);
        }
    }

    pub(crate) fn register_write_waiter(&mut self, pid: u32) {
        if pid != 0 && !self.write_waiters.contains(&pid) {
            self.write_waiters.push(pid);
        }
    }

    pub(crate) fn unregister_write_waiter(&mut self, pid: u32) {
        if pid != 0 {
            self.write_waiters.retain(|waiter| *waiter != pid);
        }
    }

    pub(crate) fn read_waiters_snapshot(&self) -> Vec<u32> {
        self.read_waiters.clone()
    }

    pub(crate) fn write_waiters_snapshot(&self) -> Vec<u32> {
        self.write_waiters.clone()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PipeFdEndV1 {
    Read,
    Write,
}

impl Pipe {
    pub(crate) fn retain_fd_end(&mut self, end: PipeFdEndV1) {
        match end {
            PipeFdEndV1::Read => {
                self.read_end_refs = self.read_end_refs.saturating_add(1);
                self.closed_read = false;
            }
            PipeFdEndV1::Write => {
                self.write_end_refs = self.write_end_refs.saturating_add(1);
                self.closed_write = false;
            }
        }
    }
    pub(crate) fn release_fd_end(&mut self, end: PipeFdEndV1) -> Vec<u32> {
        match end {
            PipeFdEndV1::Read => {
                self.read_end_refs = self.read_end_refs.saturating_sub(1);
                if self.read_end_refs == 0 && !self.closed_read {
                    self.closed_read = true;
                    core::mem::take(&mut self.write_waiters)
                } else {
                    Vec::new()
                }
            }
            PipeFdEndV1::Write => {
                self.write_end_refs = self.write_end_refs.saturating_sub(1);
                if self.write_end_refs == 0 && !self.closed_write {
                    self.closed_write = true;
                    core::mem::take(&mut self.read_waiters)
                } else {
                    Vec::new()
                }
            }
        }
    }
}
