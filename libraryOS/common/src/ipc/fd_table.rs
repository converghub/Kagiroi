extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::task::WaitSet;
use crate::{Error, Result};

use super::timerfd::TimerSpec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FdDescriptorFlags(u32);

impl FdDescriptorFlags {
    pub const EMPTY: Self = Self(0);
    pub const CLOEXEC: Self = Self(1 << 0);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::CLOEXEC.bits())
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl Default for FdDescriptorFlags {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FdStatusFlags(u32);

impl FdStatusFlags {
    pub const EMPTY: Self = Self(0);
    pub const NONBLOCK: Self = Self(1 << 0);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::NONBLOCK.bits())
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl Default for FdStatusFlags {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FdKind {
    Unknown,
    PipeRead,
    PipeWrite,
    LocalSocket,
    EventFd,
    TimerFd,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FdMetadata {
    pub kind: FdKind,
    pub descriptor_flags: FdDescriptorFlags,
    pub status_flags: FdStatusFlags,
    pub generation: u64,
}

impl FdMetadata {
    pub const fn new(kind: FdKind) -> Self {
        Self {
            kind,
            descriptor_flags: FdDescriptorFlags::EMPTY,
            status_flags: FdStatusFlags::EMPTY,
            generation: 0,
        }
    }

    pub const fn with_flags(
        kind: FdKind,
        descriptor_flags: FdDescriptorFlags,
        status_flags: FdStatusFlags,
    ) -> Self {
        Self {
            kind,
            descriptor_flags,
            status_flags,
            generation: 0,
        }
    }
}

impl Default for FdMetadata {
    fn default() -> Self {
        Self::new(FdKind::Unknown)
    }
}

pub trait FdOps: Send + Sync {
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize> {
        Err(Error::InvalidArgument)
    }
    fn write(&mut self, _buf: &[u8]) -> Result<usize> {
        Err(Error::InvalidArgument)
    }
    fn sendmsg_write_payload(&mut self, buf: &[u8], _rights_present: bool) -> Result<usize> {
        self.write(buf)
    }
    fn poll(&self) -> Result<u32> {
        Ok(0)
    }
    fn wait_hint(&self) -> Result<WaitSet> {
        Ok(WaitSet::NONE)
    }
    fn close(&mut self) -> Result<()> {
        Ok(())
    }
    fn duplicate_for_rights_transfer(&self) -> Result<Box<dyn FdOps>> {
        Err(Error::InvalidArgument)
    }
    fn enqueue_rights_for_sendmsg(&mut self, rights: Vec<FdTransfer>) -> Result<()> {
        if rights.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidArgument)
        }
    }
    fn recvmsg_preflight_rights_capacity(&self, _max_rights: usize) -> Result<()> {
        Ok(())
    }
    fn recvmsg_dequeue_rights(&mut self, _max_rights: usize) -> Result<Vec<FdTransfer>> {
        Ok(Vec::new())
    }
    fn timerfd_settime(
        &mut self,
        _flags: u32,
        _new_value: TimerSpec,
        _now_ms: u64,
    ) -> Result<TimerSpec> {
        Err(Error::InvalidArgument)
    }
    fn timerfd_gettime(&mut self, _now_ms: u64) -> Result<TimerSpec> {
        Err(Error::InvalidArgument)
    }
}

pub struct FdTransfer {
    ops: Option<Box<dyn FdOps>>,
    pub meta: FdMetadata,
}

impl FdTransfer {
    fn new(ops: Box<dyn FdOps>, meta: FdMetadata) -> Self {
        Self {
            ops: Some(ops),
            meta,
        }
    }

    fn into_parts(mut self) -> Result<(Box<dyn FdOps>, FdMetadata)> {
        let ops = self.ops.take().ok_or(Error::InvalidArgument)?;
        Ok((ops, self.meta))
    }
}

impl Drop for FdTransfer {
    fn drop(&mut self) {
        if let Some(mut ops) = self.ops.take() {
            let _ = ops.close();
        }
    }
}

pub struct FdEntry {
    pub fd: i32,
    pub ops: Box<dyn FdOps>,
    pub meta: FdMetadata,
}

pub struct FdTable {
    next_fd: i32,
    next_generation: u64,
    entries: Vec<Option<FdEntry>>,
}

impl FdTable {
    pub fn new() -> Self {
        Self {
            next_fd: 3,
            next_generation: 1,
            entries: Vec::new(),
        }
    }

    pub fn insert(&mut self, ops: Box<dyn FdOps>) -> Result<i32> {
        self.insert_with_meta(ops, FdMetadata::default())
    }

    pub fn insert_with_meta(&mut self, ops: Box<dyn FdOps>, mut meta: FdMetadata) -> Result<i32> {
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).ok_or(Error::IOError)?;
        meta.generation = self.allocate_generation()?;
        self.insert_entry_preserving_generation(fd, ops, meta)
    }

    pub fn clone_for_rights_transfer(
        &mut self,
        source_fd: i32,
        ops: Box<dyn FdOps>,
        descriptor_flags: FdDescriptorFlags,
    ) -> Result<i32> {
        let mut meta = *self.get_meta(source_fd)?;
        meta.descriptor_flags = descriptor_flags;
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).ok_or(Error::IOError)?;
        self.insert_entry_preserving_generation(fd, ops, meta)
    }

    pub fn insert_transferred_fd(
        &mut self,
        transfer: FdTransfer,
        descriptor_flags: FdDescriptorFlags,
    ) -> Result<i32> {
        let (ops, mut meta) = transfer.into_parts()?;
        meta.descriptor_flags = descriptor_flags;
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).ok_or(Error::IOError)?;
        self.insert_entry_preserving_generation(fd, ops, meta)
    }

    pub fn duplicate_for_rights_transfer(&self, source_fd: i32) -> Result<FdTransfer> {
        let entry = self.get(source_fd)?;
        Ok(FdTransfer::new(
            entry.ops.duplicate_for_rights_transfer()?,
            entry.meta,
        ))
    }

    pub fn get_meta(&self, fd: i32) -> Result<&FdMetadata> {
        for entry in self.entries.iter().flatten() {
            if entry.fd == fd {
                return Ok(&entry.meta);
            }
        }
        Err(Error::NotFound)
    }

    pub fn get_meta_mut(&mut self, fd: i32) -> Result<&mut FdMetadata> {
        for entry in self.entries.iter_mut().flatten() {
            if entry.fd == fd {
                return Ok(&mut entry.meta);
            }
        }
        Err(Error::NotFound)
    }

    pub fn set_status_flags(&mut self, fd: i32, flags: FdStatusFlags) -> Result<()> {
        self.get_meta_mut(fd)?.status_flags = flags;
        Ok(())
    }

    pub fn set_status_flags_for_generation(
        &mut self,
        generation: u64,
        flags: FdStatusFlags,
    ) -> Result<()> {
        let mut updated = false;
        for entry in self.entries.iter_mut().flatten() {
            if entry.meta.generation == generation {
                entry.meta.status_flags = flags;
                updated = true;
            }
        }
        if updated {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    pub fn set_descriptor_flags(&mut self, fd: i32, flags: FdDescriptorFlags) -> Result<()> {
        self.get_meta_mut(fd)?.descriptor_flags = flags;
        Ok(())
    }

    pub fn duplicate_open_file_description(
        &mut self,
        source_fd: i32,
        descriptor_flags: FdDescriptorFlags,
    ) -> Result<i32> {
        let entry = self.get(source_fd)?;
        let ops = entry.ops.duplicate_for_rights_transfer()?;
        let mut meta = entry.meta;
        meta.descriptor_flags = descriptor_flags;
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).ok_or(Error::IOError)?;
        self.insert_entry_preserving_generation(fd, ops, meta)
    }

    /// Sweeps Kagiroi-native descriptors only; host/raw close-on-exec is owned by the host fd table.
    pub fn close_on_exec_sweep(&mut self) -> Result<Vec<i32>> {
        let mut closed = Vec::new();
        for entry in self.entries.iter_mut() {
            let should_close = entry
                .as_ref()
                .map(|e| e.meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC))
                .unwrap_or(false);
            if should_close {
                if let Some(mut removed) = entry.take() {
                    removed.ops.close()?;
                    closed.push(removed.fd);
                }
            }
        }
        Ok(closed)
    }

    fn allocate_generation(&mut self) -> Result<u64> {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.checked_add(1).ok_or(Error::IOError)?;
        Ok(generation)
    }

    fn insert_entry_preserving_generation(
        &mut self,
        fd: i32,
        ops: Box<dyn FdOps>,
        meta: FdMetadata,
    ) -> Result<i32> {
        if fd < 0 || self.entries.iter().flatten().any(|entry| entry.fd == fd) {
            return Err(Error::InvalidArgument);
        }
        let entry = FdEntry { fd, ops, meta };
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }
        Ok(fd)
    }

    pub fn get_mut(&mut self, fd: i32) -> Result<&mut FdEntry> {
        for entry in self.entries.iter_mut().flatten() {
            if entry.fd == fd {
                return Ok(entry);
            }
        }
        Err(Error::NotFound)
    }

    pub fn get(&self, fd: i32) -> Result<&FdEntry> {
        for entry in self.entries.iter().flatten() {
            if entry.fd == fd {
                return Ok(entry);
            }
        }
        Err(Error::NotFound)
    }

    /// Removes `fd` from the table without invoking `FdOps::close`.
    ///
    /// Use this only when ownership of the live descriptor object is being
    /// transferred to another path. Dropping the returned entry without
    /// closing it is intentionally the caller's responsibility.
    pub fn take(&mut self, fd: i32) -> Result<FdEntry> {
        for entry in self.entries.iter_mut() {
            if entry.as_ref().map(|e| e.fd == fd).unwrap_or(false) {
                return entry.take().ok_or(Error::IOError);
            }
        }
        Err(Error::NotFound)
    }

    pub fn remove(&mut self, fd: i32) -> Result<()> {
        let _ = self.take(fd)?;
        Ok(())
    }

    /// Removes `fd` and invokes `FdOps::close` exactly once on the removed entry.
    ///
    /// After this returns, later remove/close attempts for the same descriptor
    /// fail with `NotFound` and must not call the backend close operation again.
    pub fn remove_and_close(&mut self, fd: i32) -> Result<()> {
        let mut entry = self.take(fd)?;
        entry.ops.close()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.next_fd = 3;
        self.next_generation = 1;
    }
}

impl Default for FdTable {
    fn default() -> Self {
        Self::new()
    }
}
