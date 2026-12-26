extern crate alloc;

use alloc::vec::Vec;

use crate::task::WaitSet;
use crate::{Error, Result};

pub const EPOLLIN: u32 = 0x001;
pub const EPOLLOUT: u32 = 0x004;

pub struct EpollItem {
    pub fd: i32,
    pub events: u32,
}

pub struct Epoll {
    items: Vec<EpollItem>,
}

impl Epoll {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn add(&mut self, fd: i32, events: u32) -> Result<()> {
        self.items.push(EpollItem { fd, events });
        Ok(())
    }

    pub fn del(&mut self, fd: i32) -> Result<()> {
        if let Some(idx) = self.items.iter().position(|e| e.fd == fd) {
            self.items.swap_remove(idx);
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    pub fn poll<F>(&self, mut table: F) -> Result<Vec<EpollItem>>
    where
        F: FnMut(i32) -> Result<u32>,
    {
        let mut out = Vec::new();
        for item in self.items.iter() {
            let mask = table(item.fd)?;
            if mask & item.events != 0 {
                out.push(EpollItem {
                    fd: item.fd,
                    events: mask & item.events,
                });
            }
        }
        Ok(out)
    }

    pub fn wait_hint<F>(&self, mut table: F) -> Result<WaitSet>
    where
        F: FnMut(i32) -> Result<WaitSet>,
    {
        let mut ws = WaitSet::NONE;
        for item in self.items.iter() {
            ws |= table(item.fd)?;
        }
        if ws.is_empty() {
            Ok(WaitSet::TIMER0)
        } else {
            Ok(ws)
        }
    }
}

impl Default for Epoll {
    fn default() -> Self {
        Self::new()
    }
}
