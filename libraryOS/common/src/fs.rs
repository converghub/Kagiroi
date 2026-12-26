#![allow(dead_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::min;
use core::convert::TryInto;

use heapless::{String as HString, Vec as HVec};
use spin::Mutex;

use crate::bootinfo::{BootInfo, BootMountInfo, BootRootFsInfo};
use crate::cowfs::CowFileSystem;
use crate::dma::DmaRegion;
use crate::namespace_plan::FsAclDescriptor;
use crate::{Error, Result};
use abi::namespace::NamespaceId;
use abi::proof::Digest256;
use abi::spawn::{MOUNT_FLAG_RO, MountKind, RootFsKind};

pub trait FileSystem {
    fn read(&self, fd: i32, buf: &mut [u8]) -> Result<usize>;
    fn write(&self, fd: i32, buf: &[u8]) -> Result<usize>;
    fn open(&self, path: &str, flags: u32) -> Result<i32>;
    fn close(&self, fd: i32) -> Result<()>;
}

#[derive(Debug, Clone, Copy)]
pub struct FileDescriptor {
    pub fd: i32,
    pub flags: u32,
}

pub const O_READ: u32 = 1 << 0;
pub const O_WRITE: u32 = 1 << 1;
pub const O_CREATE: u32 = 1 << 2;
pub const O_TRUNC: u32 = 1 << 3;

const LOG_MAGIC: u32 = 0x4C4F_4746; // 'LOGF'
const HEADER_SIZE: usize = 16;
const FLAG_DELETE: u16 = 0x1;
const DEFAULT_DISK_SIZE: usize = 256 * 1024; // 256 KiB
pub(crate) const MAX_FILES: usize = 64;
pub(crate) const MAX_NAME_LEN: usize = 96;

#[derive(Clone)]
pub struct FileRecord {
    pub name: HString<MAX_NAME_LEN>,
    pub size: usize,
}

pub type FileList = HVec<FileRecord, MAX_FILES>;
pub type FileBytes = Vec<u8>;

pub trait BlockDevice: Send + Sync {
    fn capacity(&self) -> usize;
    fn read_into(&self, offset: usize, buf: &mut [u8]) -> bool;
    fn write_at(&self, offset: usize, bytes: &[u8]) -> bool;
    fn clear(&self);
    fn attach_dma_region(&self, _region: &DmaRegion) -> Result<()> {
        Ok(())
    }
}

impl<D: BlockDevice + ?Sized> BlockDevice for Box<D> {
    #[inline]
    fn capacity(&self) -> usize {
        (**self).capacity()
    }

    #[inline]
    fn read_into(&self, offset: usize, buf: &mut [u8]) -> bool {
        (**self).read_into(offset, buf)
    }

    #[inline]
    fn write_at(&self, offset: usize, bytes: &[u8]) -> bool {
        (**self).write_at(offset, bytes)
    }

    #[inline]
    fn clear(&self) {
        (**self).clear()
    }

    #[inline]
    fn attach_dma_region(&self, region: &DmaRegion) -> Result<()> {
        (**self).attach_dma_region(region)
    }
}

pub struct RamDisk {
    inner: Mutex<Vec<u8>>,
}

impl RamDisk {
    pub fn new(capacity: usize) -> Self {
        trace("ramdisk:new");
        let inner = Mutex::new(vec![0u8; capacity]);
        trace("ramdisk:new:done");
        Self { inner }
    }
}

impl BlockDevice for RamDisk {
    fn capacity(&self) -> usize {
        self.inner.lock().len()
    }

    fn read_into(&self, offset: usize, buf: &mut [u8]) -> bool {
        let data = self.inner.lock();
        if offset.saturating_add(buf.len()) > data.len() {
            return false;
        }
        trace("ramdisk:read_into");
        buf.copy_from_slice(&data[offset..offset + buf.len()]);
        true
    }

    fn write_at(&self, offset: usize, bytes: &[u8]) -> bool {
        let mut data = self.inner.lock();
        if offset.saturating_add(bytes.len()) > data.len() {
            return false;
        }
        trace("ramdisk:write_at");
        data[offset..offset + bytes.len()].copy_from_slice(bytes);
        true
    }

    fn clear(&self) {
        let mut data = self.inner.lock();
        for b in data.iter_mut() {
            *b = 0;
        }
    }
}

#[derive(Default)]
struct FileDescriptorTable {
    next_fd: i32,
    entries: Vec<Option<OpenFile>>,
}

struct OpenFile {
    fd: i32,
    name: String,
    store_key: String,
    offset: usize,
    flags: u32,
    namespace: NamespaceId,
}

impl FileDescriptorTable {
    fn new() -> Self {
        Self {
            next_fd: 3,
            entries: Vec::new(),
        }
    }

    fn open(
        &mut self,
        name: &str,
        store_key: &str,
        flags: u32,
        namespace: NamespaceId,
    ) -> Result<i32> {
        let fd = self.next_fd;
        self.next_fd = self.next_fd.saturating_add(1);
        let entry = OpenFile {
            fd,
            name: name.to_string(),
            store_key: store_key.to_string(),
            offset: 0,
            flags,
            namespace,
        };
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }
        Ok(fd)
    }

    fn get_mut(&mut self, fd: i32) -> Result<&mut OpenFile> {
        for open in self.entries.iter_mut().flatten() {
            if open.fd == fd {
                return Ok(open);
            }
        }
        Err(Error::NotFound)
    }

    fn remove(&mut self, fd: i32) -> Result<()> {
        for entry in self.entries.iter_mut() {
            if entry.as_ref().map(|e| e.fd == fd).unwrap_or(false) {
                *entry = None;
                return Ok(());
            }
        }
        Err(Error::NotFound)
    }

    fn is_open(&self, name: &str, namespace: NamespaceId) -> bool {
        self.entries
            .iter()
            .filter_map(|e| e.as_ref())
            .any(|of| of.name == name && of.namespace == namespace)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.next_fd = 3;
    }
}

pub struct LogFileSystem<D: BlockDevice> {
    device: D,
    state: Mutex<LogState>,
}

struct LogState {
    write_offset: usize,
    files: BTreeMap<String, Vec<u8>>,
    fd_table: FileDescriptorTable,
}

impl LogState {
    fn new() -> Self {
        Self {
            write_offset: 0,
            files: BTreeMap::new(),
            fd_table: FileDescriptorTable::new(),
        }
    }
}

#[repr(C)]
struct LogRecordHeader {
    magic: u32,
    name_len: u16,
    flags: u16,
    data_len: u32,
    checksum: u32,
}

impl LogRecordHeader {
    fn encode(&self, out: &mut [u8; HEADER_SIZE]) {
        out[..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4..6].copy_from_slice(&self.name_len.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.data_len.to_le_bytes());
        out[12..16].copy_from_slice(&self.checksum.to_le_bytes());
    }

    fn decode(buf: &[u8; HEADER_SIZE]) -> Self {
        Self {
            magic: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            name_len: u16::from_le_bytes(buf[4..6].try_into().unwrap()),
            flags: u16::from_le_bytes(buf[6..8].try_into().unwrap()),
            data_len: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
            checksum: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
        }
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, b| acc.wrapping_add(*b as u32))
}

impl<D: BlockDevice> LogFileSystem<D> {
    pub fn new_with_device(device: D) -> Self {
        Self::new_with_device_inner(device, true)
    }

    pub fn new_without_replay(device: D) -> Self {
        Self::new_with_device_inner(device, false)
    }

    fn new_with_device_inner(device: D, replay: bool) -> Self {
        let mut fs = Self {
            device,
            state: Mutex::new(LogState::new()),
        };
        trace("logfs:new_with_device");
        if replay {
            fs.replay_log();
            trace("logfs:new_with_device:after_replay");
        } else {
            trace("logfs:new_with_device:skip_replay");
        }
        fs
    }

    pub fn list(&self) -> FileList {
        self.list_for_namespace(NamespaceId::root())
    }

    pub fn list_for_namespace(&self, namespace: NamespaceId) -> FileList {
        trace("logfs:list_ns");
        let (allow_all, rules) = namespace_rule_snapshot(namespace);
        let state = self.state.lock();
        let mut out: FileList = FileList::new();
        for (key, data) in state.files.iter() {
            if let Some((ns, name)) = parse_namespaced_key(key) {
                if ns != namespace {
                    continue;
                }
                if !allow_all && !rules.iter().any(|rule| path_matches(rule, name)) {
                    continue;
                }
                let mut entry = HString::<MAX_NAME_LEN>::new();
                let _ = entry.push_str(name);
                let _ = out.push(FileRecord {
                    name: entry,
                    size: data.len(),
                });
                if out.is_full() {
                    break;
                }
            }
        }
        out
    }

    pub fn read_all(&self, path: &str) -> Result<FileBytes> {
        self.read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn read_all_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<FileBytes> {
        let store_key = make_store_key(namespace, path);
        let state = self.state.lock();
        let data = state.files.get(&store_key).ok_or(Error::NotFound)?;
        Ok(data.clone())
    }

    pub fn try_read_all(&self, path: &str) -> Result<FileBytes> {
        self.try_read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn try_read_all_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
    ) -> Result<FileBytes> {
        let store_key = make_store_key(namespace, path);
        let state = self.state.try_lock().ok_or(Error::WouldBlock)?;
        let data = state.files.get(&store_key).ok_or(Error::NotFound)?;
        Ok(data.clone())
    }

    fn create_or_verify(&self, namespace: NamespaceId, path: &str, bytes: &[u8]) -> Result<bool> {
        let key = make_store_key(namespace, path);
        let mut state = self.state.lock();
        if let Some(existing) = state.files.get(&key) {
            return Ok(existing.as_slice() == bytes);
        }
        self.append_record(&mut state, &key, bytes, 0)?;
        state.files.insert(key, bytes.to_vec());
        Ok(true)
    }

    pub fn write_all(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let fd =
            self.open_for_namespace(path, O_CREATE | O_TRUNC | O_WRITE, NamespaceId::root())?;
        self.write(fd, bytes)?;
        self.close(fd)?;
        Ok(())
    }

    pub fn write_all_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
        bytes: &[u8],
    ) -> Result<()> {
        let fd = self.open_for_namespace(path, O_CREATE | O_TRUNC | O_WRITE, namespace)?;
        self.write(fd, bytes)?;
        self.close(fd)?;
        Ok(())
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        self.remove_for_namespace(NamespaceId::root(), path)
    }

    pub fn remove_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<()> {
        let store_key = make_store_key(namespace, path);
        let mut state = self.state.lock();
        if state.fd_table.is_open(path, namespace) {
            return Err(Error::IOError);
        }
        if state.files.remove(&store_key).is_none() {
            return Err(Error::NotFound);
        }
        self.append_record(&mut state, &store_key, &[], FLAG_DELETE)?;
        Ok(())
    }

    pub fn clear(&self) {
        let mut state = self.state.lock();
        state.files.clear();
        state.fd_table.clear();
        self.device.clear();
        state.write_offset = 0;
    }

    pub fn open_for_namespace(
        &self,
        path: &str,
        flags: u32,
        namespace: NamespaceId,
    ) -> Result<i32> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let store_key = make_store_key(namespace, clean);

        let mut state = self.state.lock();
        if !state.files.contains_key(&store_key) {
            if (flags & O_CREATE) == 0 {
                return Err(Error::NotFound);
            }
            state.files.insert(store_key.clone(), Vec::new());
            self.append_record(&mut state, &store_key, &[], 0)?;
        }
        if (flags & O_TRUNC) != 0 {
            if let Some(data) = state.files.get_mut(&store_key) {
                data.clear();
            }
            let snapshot = state
                .files
                .get(&store_key)
                .cloned()
                .ok_or(Error::NotFound)?;
            self.append_record(&mut state, &store_key, &snapshot, 0)?;
        }
        state.fd_table.open(clean, &store_key, flags, namespace)
    }

    fn append_record(
        &self,
        state: &mut LogState,
        name: &str,
        data: &[u8],
        flags: u16,
    ) -> Result<()> {
        trace("logfs:append_record");
        let name_bytes = name.as_bytes();
        let total_len = HEADER_SIZE + name_bytes.len() + data.len();
        if total_len > self.device.capacity() {
            return Err(Error::IOError);
        }
        if state.write_offset + total_len > self.device.capacity() {
            self.compact_locked(state)?;
        }
        if state.write_offset + total_len > self.device.capacity() {
            return Err(Error::IOError);
        }
        let mut header = [0u8; HEADER_SIZE];
        let chk = checksum(name_bytes) ^ checksum(data);
        LogRecordHeader {
            magic: LOG_MAGIC,
            name_len: name_bytes.len() as u16,
            flags,
            data_len: data.len() as u32,
            checksum: chk,
        }
        .encode(&mut header);
        let offset = state.write_offset;
        if !self.device.write_at(offset, &header) {
            return Err(Error::IOError);
        }
        if !name_bytes.is_empty() && !self.device.write_at(offset + HEADER_SIZE, name_bytes) {
            return Err(Error::IOError);
        }
        if !data.is_empty()
            && !self
                .device
                .write_at(offset + HEADER_SIZE + name_bytes.len(), data)
        {
            return Err(Error::IOError);
        }
        state.write_offset = offset + total_len;
        Ok(())
    }

    fn compact_locked(&self, state: &mut LogState) -> Result<()> {
        trace("logfs:compact_locked");
        self.device.clear();
        state.write_offset = 0;
        let files: Vec<(String, Vec<u8>)> = state
            .files
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, data) in files {
            self.append_record(state, &name, &data, 0)?;
        }
        Ok(())
    }

    fn replay_log(&mut self) {
        trace("logfs:replay_log");
        let mut state = self.state.lock();
        trace("logfs:replay_log:locked");
        let mut offset = 0usize;
        let capacity = self.device.capacity();
        let mut header_buf = [0u8; HEADER_SIZE];
        while offset + HEADER_SIZE <= capacity {
            trace("logfs:replay_log:loop");
            if !self.device.read_into(offset, &mut header_buf) {
                trace("logfs:replay_log:read_fail");
                break;
            }
            let header = LogRecordHeader::decode(&header_buf);
            trace("logfs:replay_log:header");
            if header.magic != LOG_MAGIC {
                trace("logfs:replay_log:bad_magic");
                break;
            }
            let name_len = header.name_len as usize;
            let data_len = header.data_len as usize;
            let rec_total = HEADER_SIZE + name_len + data_len;
            if offset + rec_total > capacity {
                break;
            }
            let mut name = vec![0u8; name_len];
            if name_len > 0 && !self.device.read_into(offset + HEADER_SIZE, &mut name) {
                break;
            }
            let mut data = vec![0u8; data_len];
            if data_len > 0
                && !self
                    .device
                    .read_into(offset + HEADER_SIZE + name_len, &mut data)
            {
                break;
            }
            let chk = checksum(&name) ^ checksum(&data);
            if chk != header.checksum {
                break;
            }
            if let Ok(name_str) = core::str::from_utf8(&name) {
                if (header.flags & FLAG_DELETE) != 0 {
                    state.files.remove(name_str);
                } else {
                    state.files.insert(name_str.to_string(), data);
                }
            }
            offset += rec_total;
        }
        state.write_offset = offset;
        trace("logfs:replay_log:exit");
    }
}

impl LogFileSystem<RamDisk> {
    pub fn new() -> Self {
        Self::new_with_device(RamDisk::new(DEFAULT_DISK_SIZE))
    }
}

impl Default for LogFileSystem<RamDisk> {
    fn default() -> Self {
        Self::new()
    }
}

impl<D: BlockDevice> FileSystem for LogFileSystem<D> {
    fn read(&self, fd: i32, buf: &mut [u8]) -> Result<usize> {
        let mut state = self.state.lock();
        let (store_key, mut offset) = {
            let handle = state.fd_table.get_mut(fd)?;
            if (handle.flags & O_READ) == 0 {
                return Err(Error::PermissionDenied);
            }
            (handle.store_key.clone(), handle.offset)
        };
        let data = state.files.get(&store_key).ok_or(Error::NotFound)?;
        let remaining = data.len().saturating_sub(offset);
        let take = min(remaining, buf.len());
        buf[..take].copy_from_slice(&data[offset..offset + take]);
        offset += take;
        {
            let handle = state.fd_table.get_mut(fd)?;
            handle.offset = offset;
        }
        Ok(take)
    }

    fn write(&self, fd: i32, buf: &[u8]) -> Result<usize> {
        let mut state = self.state.lock();
        let (store_key, mut offset) = {
            let handle = state.fd_table.get_mut(fd)?;
            if (handle.flags & O_WRITE) == 0 {
                return Err(Error::PermissionDenied);
            }
            (handle.store_key.clone(), handle.offset)
        };
        {
            let data = state.files.get_mut(&store_key).ok_or(Error::NotFound)?;
            if offset > data.len() {
                data.resize(offset, 0);
            }
            if offset + buf.len() > data.len() {
                data.resize(offset + buf.len(), 0);
            }
            data[offset..offset + buf.len()].copy_from_slice(buf);
        }
        offset += buf.len();
        let snapshot = state
            .files
            .get(&store_key)
            .cloned()
            .ok_or(Error::NotFound)?;
        self.append_record(&mut state, &store_key, &snapshot, 0)?;
        {
            let handle = state.fd_table.get_mut(fd)?;
            handle.offset = offset;
        }
        Ok(buf.len())
    }

    fn open(&self, path: &str, flags: u32) -> Result<i32> {
        self.open_for_namespace(path, flags, NamespaceId::root())
    }

    fn close(&self, fd: i32) -> Result<()> {
        let mut state = self.state.lock();
        state.fd_table.remove(fd)
    }
}

const DEFAULT_TMPFS_SIZE: usize = DEFAULT_DISK_SIZE;

pub struct Vfs {
    root: CowFileSystem<DynBlockDevice>,
    state: Mutex<VfsState>,
}

struct VfsState {
    fds: VfsFdTable,
    rootfs: RootFsConfig,
    mounts: Vec<MountEntry>,
}

#[derive(Clone, Default)]
struct RootFsConfig {
    kind: RootFsKind,
    flags: u32,
    source: String,
    options: String,
}

enum MountBackend {
    Bind { source: String },
    Tmpfs { fs: LogFileSystem<RamDisk> },
    Proc { fs: ProcFs },
}

struct MountEntry {
    target: String,
    flags: u32,
    fstype: String,
    options: String,
    backend: MountBackend,
}

struct VfsFdTable {
    next_fd: i32,
    entries: Vec<Option<VfsOpen>>,
}

struct VfsOpen {
    vfd: i32,
    backend: VfsBackend,
    fd: i32,
}

#[derive(Clone, Copy)]
enum VfsBackend {
    Root,
    Mount(usize),
}

struct ProcFs {
    state: Mutex<ProcFsState>,
}

struct ProcFsState {
    next_fd: i32,
    entries: Vec<Option<ProcOpen>>,
}

struct ProcOpen {
    fd: i32,
    path: String,
    offset: usize,
    flags: u32,
}

impl ProcFs {
    fn new() -> Self {
        Self {
            state: Mutex::new(ProcFsState::new()),
        }
    }

    fn open(&self, path: &str, flags: u32) -> Result<i32> {
        if (flags & O_WRITE) != 0 || (flags & O_CREATE) != 0 || (flags & O_TRUNC) != 0 {
            return Err(Error::PermissionDenied);
        }
        let clean = if path.is_empty() { "/" } else { path };
        let mut state = self.state.lock();
        state.open(clean, flags)
    }

    fn read(&self, fd: i32, buf: &mut [u8]) -> Result<usize> {
        let mut state = self.state.lock();
        let handle = state.get_mut(fd)?;
        if (handle.flags & O_READ) == 0 {
            return Err(Error::PermissionDenied);
        }
        let data = procfs_content(handle.path.as_str());
        let remaining = data.len().saturating_sub(handle.offset);
        let take = min(remaining, buf.len());
        buf[..take].copy_from_slice(&data[handle.offset..handle.offset + take]);
        handle.offset = handle.offset.saturating_add(take);
        Ok(take)
    }

    fn close(&self, fd: i32) -> Result<()> {
        let mut state = self.state.lock();
        state.remove(fd)
    }

    fn read_all(&self, path: &str) -> Result<FileBytes> {
        let clean = if path.is_empty() { "/" } else { path };
        Ok(procfs_content(clean).to_vec())
    }
}

impl ProcFsState {
    fn new() -> Self {
        Self {
            next_fd: 3,
            entries: Vec::new(),
        }
    }

    fn open(&mut self, path: &str, flags: u32) -> Result<i32> {
        let fd = self.next_fd;
        self.next_fd = self.next_fd.saturating_add(1);
        let entry = ProcOpen {
            fd,
            path: path.to_string(),
            offset: 0,
            flags,
        };
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }
        Ok(fd)
    }

    fn get_mut(&mut self, fd: i32) -> Result<&mut ProcOpen> {
        for open in self.entries.iter_mut().flatten() {
            if open.fd == fd {
                return Ok(open);
            }
        }
        Err(Error::NotFound)
    }

    fn remove(&mut self, fd: i32) -> Result<()> {
        for entry in self.entries.iter_mut() {
            if entry.as_ref().map(|e| e.fd == fd).unwrap_or(false) {
                *entry = None;
                return Ok(());
            }
        }
        Err(Error::NotFound)
    }
}

impl VfsFdTable {
    fn new() -> Self {
        Self {
            next_fd: 3,
            entries: Vec::new(),
        }
    }

    fn alloc(&mut self, backend: VfsBackend, fd: i32) -> i32 {
        let vfd = self.next_fd;
        self.next_fd = self.next_fd.saturating_add(1);
        let entry = VfsOpen { vfd, backend, fd };
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }
        vfd
    }

    fn get(&self, fd: i32) -> Result<&VfsOpen> {
        for open in self.entries.iter().flatten() {
            if open.vfd == fd {
                return Ok(open);
            }
        }
        Err(Error::NotFound)
    }

    fn remove(&mut self, fd: i32) -> Result<VfsOpen> {
        for entry in self.entries.iter_mut() {
            if entry.as_ref().map(|e| e.vfd == fd).unwrap_or(false) {
                return Ok(entry.take().unwrap());
            }
        }
        Err(Error::NotFound)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.next_fd = 3;
    }
}

impl VfsState {
    fn new() -> Self {
        Self {
            fds: VfsFdTable::new(),
            rootfs: RootFsConfig::default(),
            mounts: Vec::new(),
        }
    }
}

impl Vfs {
    fn new_with_device(device: DynBlockDevice, replay: bool) -> Self {
        let root = CowFileSystem::new_with_device(device, replay);
        Self {
            root,
            state: Mutex::new(VfsState::new()),
        }
    }

    pub fn apply_mounts(
        &self,
        rootfs: Option<BootRootFsInfo>,
        mounts: Vec<BootMountInfo>,
    ) -> Result<()> {
        let mut state = self.state.lock();
        state.rootfs = RootFsConfig::default();
        state.mounts.clear();
        state.fds.clear();
        if let Some(root) = rootfs {
            if root.kind == RootFsKind::PATH.0 && !root.source.is_empty() {
                state.rootfs.kind = RootFsKind::PATH;
                state.rootfs.flags = root.flags;
                state.rootfs.source = root.source;
                state.rootfs.options = root.options;
            }
        }
        for mount in mounts {
            let kind = MountKind(mount.kind);
            let target = normalize_mount_target(&mount.target);
            if target.is_empty() {
                continue;
            }
            match kind {
                MountKind::BIND => {
                    if mount.source.is_empty() {
                        continue;
                    }
                    state.mounts.push(MountEntry {
                        target,
                        flags: mount.flags,
                        fstype: mount.fstype,
                        options: mount.options,
                        backend: MountBackend::Bind {
                            source: mount.source,
                        },
                    });
                }
                MountKind::TMPFS => {
                    let size = parse_tmpfs_size(&mount.options).unwrap_or(DEFAULT_TMPFS_SIZE);
                    let fs = LogFileSystem::new_without_replay(RamDisk::new(size));
                    state.mounts.push(MountEntry {
                        target,
                        flags: mount.flags,
                        fstype: mount.fstype,
                        options: mount.options,
                        backend: MountBackend::Tmpfs { fs },
                    });
                }
                MountKind::PROC => {
                    state.mounts.push(MountEntry {
                        target,
                        flags: mount.flags,
                        fstype: mount.fstype,
                        options: mount.options,
                        backend: MountBackend::Proc { fs: ProcFs::new() },
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn list(&self) -> FileList {
        self.list_for_namespace(NamespaceId::root())
    }

    pub fn list_for_namespace(&self, namespace: NamespaceId) -> FileList {
        self.root.list_for_namespace(namespace)
    }

    pub fn read_all(&self, path: &str) -> Result<FileBytes> {
        self.read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn read_all_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<FileBytes> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.lock();
        let (backend, mapped, _flags) = resolve_mount_locked(&mut state, clean, &norm);
        match backend {
            VfsBackend::Root => self.root.read_all_for_namespace(namespace, mapped.as_str()),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => fs.read_all_for_namespace(namespace, mapped.as_str()),
                MountBackend::Proc { fs } => fs.read_all(mapped.as_str()),
                MountBackend::Bind { .. } => {
                    self.root.read_all_for_namespace(namespace, mapped.as_str())
                }
            },
        }
    }

    pub fn try_read_all(&self, path: &str) -> Result<FileBytes> {
        self.try_read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn try_read_all_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
    ) -> Result<FileBytes> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.try_lock().ok_or(Error::WouldBlock)?;
        let (backend, mapped, _flags) = resolve_mount_locked(&mut state, clean, &norm);
        match backend {
            VfsBackend::Root => self
                .root
                .try_read_all_for_namespace(namespace, mapped.as_str()),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => {
                    fs.try_read_all_for_namespace(namespace, mapped.as_str())
                }
                MountBackend::Proc { fs } => fs.read_all(mapped.as_str()),
                MountBackend::Bind { .. } => self
                    .root
                    .try_read_all_for_namespace(namespace, mapped.as_str()),
            },
        }
    }

    /// Create a file in the supplied namespace, or verify that an existing file already
    /// holds the same bytes. A different destination is preserved.
    pub fn create_or_verify_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
        bytes: &[u8],
    ) -> Result<bool> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if namespace.is_unbound() || !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.lock();
        let (backend, mapped, flags) = resolve_mount_locked(&mut state, clean, &norm);
        if is_readonly(flags) {
            return Err(Error::PermissionDenied);
        }
        if let VfsBackend::Mount(idx) = backend {
            match &state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => {
                    return fs.create_or_verify(namespace, &mapped, bytes);
                }
                MountBackend::Proc { .. } => return Err(Error::PermissionDenied),
                MountBackend::Bind { .. } => {}
            }
        }
        self.root.create_or_verify(namespace, &mapped, bytes)
    }

    pub fn write_all(&self, path: &str, bytes: &[u8]) -> Result<()> {
        self.write_all_for_namespace(NamespaceId::root(), path, bytes)
    }

    pub fn write_all_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
        bytes: &[u8],
    ) -> Result<()> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.lock();
        let (backend, mapped, flags) = resolve_mount_locked(&mut state, clean, &norm);
        if is_readonly(flags) {
            return Err(Error::PermissionDenied);
        }
        match backend {
            VfsBackend::Root => {
                self.root
                    .write_all_for_namespace(namespace, mapped.as_str(), bytes)
            }
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => {
                    fs.write_all_for_namespace(namespace, mapped.as_str(), bytes)
                }
                MountBackend::Proc { .. } => Err(Error::PermissionDenied),
                MountBackend::Bind { .. } => {
                    self.root
                        .write_all_for_namespace(namespace, mapped.as_str(), bytes)
                }
            },
        }
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        self.remove_for_namespace(NamespaceId::root(), path)
    }

    pub fn remove_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<()> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.lock();
        let (backend, mapped, flags) = resolve_mount_locked(&mut state, clean, &norm);
        if is_readonly(flags) {
            return Err(Error::PermissionDenied);
        }
        match backend {
            VfsBackend::Root => self.root.remove_for_namespace(namespace, mapped.as_str()),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => fs.remove_for_namespace(namespace, mapped.as_str()),
                MountBackend::Proc { .. } => Err(Error::PermissionDenied),
                MountBackend::Bind { .. } => {
                    self.root.remove_for_namespace(namespace, mapped.as_str())
                }
            },
        }
    }

    pub fn clear(&self) {
        self.root.clear();
        let mut state = self.state.lock();
        for entry in state.mounts.iter_mut() {
            if let MountBackend::Tmpfs { fs } = &mut entry.backend {
                fs.clear();
            }
        }
        state.fds.clear();
    }

    pub fn open_for_namespace(
        &self,
        path: &str,
        flags: u32,
        namespace: NamespaceId,
    ) -> Result<i32> {
        let clean = path.trim();
        if clean.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if !is_path_allowed(namespace, clean) {
            return Err(Error::PermissionDenied);
        }
        let norm = normalize_mount_path(clean);
        let mut state = self.state.lock();
        let (backend, mapped, mflags) = resolve_mount_locked(&mut state, clean, &norm);
        if is_readonly(mflags) && (flags & (O_WRITE | O_CREATE | O_TRUNC)) != 0 {
            return Err(Error::PermissionDenied);
        }
        let backend_fd = match backend {
            VfsBackend::Root => self
                .root
                .open_for_namespace(mapped.as_str(), flags, namespace)?,
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => {
                    fs.open_for_namespace(mapped.as_str(), flags, namespace)?
                }
                MountBackend::Proc { fs } => {
                    if (flags & (O_WRITE | O_CREATE | O_TRUNC)) != 0 {
                        return Err(Error::PermissionDenied);
                    }
                    fs.open(mapped.as_str(), flags)?
                }
                MountBackend::Bind { .. } => {
                    self.root
                        .open_for_namespace(mapped.as_str(), flags, namespace)?
                }
            },
        };
        Ok(state.fds.alloc(backend, backend_fd))
    }
}

impl FileSystem for Vfs {
    fn read(&self, fd: i32, buf: &mut [u8]) -> Result<usize> {
        let mut state = self.state.lock();
        let (backend, backend_fd) = {
            let open = state.fds.get(fd)?;
            (open.backend, open.fd)
        };
        match backend {
            VfsBackend::Root => self.root.read(backend_fd, buf),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => fs.read(backend_fd, buf),
                MountBackend::Proc { fs } => fs.read(backend_fd, buf),
                MountBackend::Bind { .. } => self.root.read(backend_fd, buf),
            },
        }
    }

    fn write(&self, fd: i32, buf: &[u8]) -> Result<usize> {
        let mut state = self.state.lock();
        let (backend, backend_fd) = {
            let open = state.fds.get(fd)?;
            (open.backend, open.fd)
        };
        match backend {
            VfsBackend::Root => self.root.write(backend_fd, buf),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => fs.write(backend_fd, buf),
                MountBackend::Proc { .. } => Err(Error::PermissionDenied),
                MountBackend::Bind { .. } => self.root.write(backend_fd, buf),
            },
        }
    }

    fn open(&self, path: &str, flags: u32) -> Result<i32> {
        self.open_for_namespace(path, flags, NamespaceId::root())
    }

    fn close(&self, fd: i32) -> Result<()> {
        let mut state = self.state.lock();
        let open = state.fds.remove(fd)?;
        match open.backend {
            VfsBackend::Root => self.root.close(open.fd),
            VfsBackend::Mount(idx) => match &mut state.mounts[idx].backend {
                MountBackend::Tmpfs { fs } => fs.close(open.fd),
                MountBackend::Proc { fs } => fs.close(open.fd),
                MountBackend::Bind { .. } => self.root.close(open.fd),
            },
        }
    }
}

pub type DynBlockDevice = Box<dyn BlockDevice>;
pub type GlobalLogFileSystem = Vfs;

static GLOBAL_FS_PTR: Mutex<Option<&'static GlobalLogFileSystem>> = Mutex::new(None);
static DEFAULT_FS_PTR: Mutex<Option<&'static GlobalLogFileSystem>> = Mutex::new(None);
static NAMESPACE_ACL: Mutex<BTreeMap<u32, NamespaceFsAcl>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NamespaceAclPublicationStateV1 {
    Prepared,
    Published,
    QuarantinedDenyAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceAclPostTeardownReclaimDispositionV1 {
    RootNoop,
    ReleasedPublished,
    CleanedQuarantinedDenyAll,
}

/// Explicit ACL scope selected by the owning libOS. Root is a typed no-op;
/// dynamic namespaces are registry-backed. Callers cannot acquire dynamic
/// cleanup authority by passing a raw root-like namespace value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceAclScopeV1 {
    Root {
        lease_generation: u64,
        plan_digest: Digest256,
    },
    Dynamic {
        namespace: NamespaceId,
        lease_generation: u64,
        plan_digest: Digest256,
    },
}

impl NamespaceAclScopeV1 {
    pub const fn root(lease_generation: u64, plan_digest: Digest256) -> Self {
        Self::Root {
            lease_generation,
            plan_digest,
        }
    }

    pub const fn dynamic(
        namespace: NamespaceId,
        lease_generation: u64,
        plan_digest: Digest256,
    ) -> Self {
        Self::Dynamic {
            namespace,
            lease_generation,
            plan_digest,
        }
    }

    pub const fn namespace(self) -> NamespaceId {
        match self {
            Self::Root { .. } => NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
            Self::Dynamic { namespace, .. } => namespace,
        }
    }

    pub const fn lease_generation(self) -> u64 {
        match self {
            Self::Root {
                lease_generation, ..
            }
            | Self::Dynamic {
                lease_generation, ..
            } => lease_generation,
        }
    }

    pub const fn plan_digest(self) -> Digest256 {
        match self {
            Self::Root { plan_digest, .. } | Self::Dynamic { plan_digest, .. } => plan_digest,
        }
    }

    const fn registry_backed(self) -> bool {
        matches!(self, Self::Dynamic { .. })
    }
}

#[cfg_attr(test, derive(Clone, Debug, PartialEq, Eq))]
struct NamespaceFsAcl {
    lease_generation: u64,
    plan_digest: Digest256,
    state: NamespaceAclPublicationStateV1,
    allow_all: bool,
    rules: Vec<String>,
}

impl NamespaceFsAcl {
    fn has_identity(&self, lease_generation: u64, plan_digest: &Digest256) -> bool {
        self.lease_generation == lease_generation && self.plan_digest == *plan_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceAclPublicationErrorV1 {
    InvalidLeaseGeneration,
    InvalidPlanDigest,
    RootNamespaceMustAllowAll,
    NamespaceOccupied,
    MissingPublication,
    PublicationIdentityMismatch,
    PublicationStateMismatch,
}

trait NamespaceAclAllocationObserverV1 {
    fn allocation_frontier(&mut self);
}

struct IgnoreNamespaceAclAllocationsV1;

impl NamespaceAclAllocationObserverV1 for IgnoreNamespaceAclAllocationsV1 {
    #[inline]
    fn allocation_frontier(&mut self) {}
}

/// Linear publication authority for one exact deny-closed Prepared entry.
/// It exposes no post-teardown removal operation.
#[must_use = "prepared namespace ACL custody must be published, aborted, or quarantined"]
pub struct PreparedNamespaceAclOwner {
    scope: NamespaceAclScopeV1,
    active: bool,
}

/// Linear cleanup authority produced only by a consuming Prepared transition.
/// Raw identity fields are guards and cannot recreate this non-Copy owner.
#[must_use = "namespace ACL cleanup custody must remain retained until exact target teardown"]
pub struct NamespaceAclCleanupOwnerV1 {
    scope: NamespaceAclScopeV1,
    active: bool,
}

pub enum NamespaceAclCleanupAttemptV1 {
    Reclaimed(NamespaceAclPostTeardownReclaimDispositionV1),
    Retained {
        owner: NamespaceAclCleanupOwnerV1,
        error: NamespaceAclPublicationErrorV1,
    },
}

/// Consuming transition result for one exact Prepared ACL owner.
///
/// Every recoverable error returns the same non-Copy owner without mutating
/// the registry. Callers can therefore retry, quarantine, or retain custody
/// without relying on a panicking `Drop` to recover a moved value.
pub enum PreparedNamespaceAclTransitionAttemptV1 {
    Published(NamespaceAclCleanupOwnerV1),
    Aborted,
    Quarantined(NamespaceAclCleanupOwnerV1),
    Retained {
        owner: PreparedNamespaceAclOwner,
        error: NamespaceAclPublicationErrorV1,
    },
}

impl core::fmt::Debug for PreparedNamespaceAclOwner {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("PreparedNamespaceAclOwner")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl PreparedNamespaceAclOwner {
    pub const fn scope(&self) -> NamespaceAclScopeV1 {
        self.scope
    }

    const fn namespace(&self) -> NamespaceId {
        self.scope.namespace()
    }

    const fn lease_generation(&self) -> u64 {
        self.scope.lease_generation()
    }

    const fn plan_digest(&self) -> Digest256 {
        self.scope.plan_digest()
    }

    /// Validate that this linear owner still names the exact deny-closed
    /// `Prepared` policy that a caller intends to publish.
    ///
    /// This is an allocation-free pre-commit check. Once it succeeds, the
    /// owner is the only production path that can transition the slot to
    /// `Published`; registry cleanup cannot remove a `Prepared` slot.
    pub fn validate_prepared_exact(
        &self,
        expected_scope: NamespaceAclScopeV1,
    ) -> core::result::Result<(), NamespaceAclPublicationErrorV1> {
        if !self.active {
            return Err(NamespaceAclPublicationErrorV1::PublicationStateMismatch);
        }
        if self.scope != expected_scope {
            return Err(NamespaceAclPublicationErrorV1::PublicationIdentityMismatch);
        }
        if !self.scope.registry_backed() {
            return Ok(());
        }

        let guard = NAMESPACE_ACL.lock();
        let acl = guard
            .get(&self.namespace().raw())
            .ok_or(NamespaceAclPublicationErrorV1::MissingPublication)?;
        if !acl.has_identity(self.lease_generation(), &self.plan_digest()) {
            return Err(NamespaceAclPublicationErrorV1::PublicationIdentityMismatch);
        }
        if acl.state != NamespaceAclPublicationStateV1::Prepared {
            return Err(NamespaceAclPublicationErrorV1::PublicationStateMismatch);
        }
        Ok(())
    }

    /// Publish the exact prepared ACL. This path performs only a registry lock,
    /// identity/state validation, and an in-place state flip. It has no
    /// allocation or deallocation frontier.
    pub fn publish(mut self) -> PreparedNamespaceAclTransitionAttemptV1 {
        let expected_scope = self.scope;
        if let Err(error) = self.validate_prepared_exact(expected_scope) {
            return PreparedNamespaceAclTransitionAttemptV1::Retained { owner: self, error };
        }
        if !self.scope.registry_backed() {
            self.active = false;
            return PreparedNamespaceAclTransitionAttemptV1::Published(
                NamespaceAclCleanupOwnerV1 {
                    scope: self.scope,
                    active: true,
                },
            );
        }

        let mut guard = NAMESPACE_ACL.lock();
        let Some(acl) = guard.get_mut(&self.namespace().raw()) else {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::MissingPublication,
            };
        };
        if !acl.has_identity(self.lease_generation(), &self.plan_digest()) {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationIdentityMismatch,
            };
        }
        if acl.state != NamespaceAclPublicationStateV1::Prepared {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationStateMismatch,
            };
        }
        acl.state = NamespaceAclPublicationStateV1::Published;
        drop(guard);
        self.active = false;
        PreparedNamespaceAclTransitionAttemptV1::Published(NamespaceAclCleanupOwnerV1 {
            scope: self.scope,
            active: true,
        })
    }

    /// Remove only this exact `Prepared` slot. Abort is a pre-commit operation;
    /// unlike `publish`, it may deallocate the prepared BTreeMap node and ACL
    /// payload.
    pub fn abort(mut self) -> PreparedNamespaceAclTransitionAttemptV1 {
        if !self.scope.registry_backed() {
            self.active = false;
            return PreparedNamespaceAclTransitionAttemptV1::Aborted;
        }

        let mut guard = NAMESPACE_ACL.lock();
        let Some(acl) = guard.get(&self.namespace().raw()) else {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::MissingPublication,
            };
        };
        if !acl.has_identity(self.lease_generation(), &self.plan_digest()) {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationIdentityMismatch,
            };
        }
        if acl.state != NamespaceAclPublicationStateV1::Prepared {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationStateMismatch,
            };
        }
        guard.remove(&self.namespace().raw());
        drop(guard);
        self.active = false;
        PreparedNamespaceAclTransitionAttemptV1::Aborted
    }

    /// Convert an exact still-Prepared entry into deny-all quarantine while
    /// retaining this same cleanup authority in the caller's ledger.
    pub fn quarantine(mut self) -> PreparedNamespaceAclTransitionAttemptV1 {
        let expected_scope = self.scope;
        if let Err(error) = self.validate_prepared_exact(expected_scope) {
            return PreparedNamespaceAclTransitionAttemptV1::Retained { owner: self, error };
        }
        if !self.scope.registry_backed() {
            self.active = false;
            return PreparedNamespaceAclTransitionAttemptV1::Quarantined(
                NamespaceAclCleanupOwnerV1 {
                    scope: self.scope,
                    active: true,
                },
            );
        }
        let mut guard = NAMESPACE_ACL.lock();
        let Some(acl) = guard.get_mut(&self.namespace().raw()) else {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::MissingPublication,
            };
        };
        if !acl.has_identity(self.lease_generation(), &self.plan_digest()) {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationIdentityMismatch,
            };
        }
        if acl.state != NamespaceAclPublicationStateV1::Prepared {
            drop(guard);
            return PreparedNamespaceAclTransitionAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationStateMismatch,
            };
        }
        acl.state = NamespaceAclPublicationStateV1::QuarantinedDenyAll;
        drop(guard);
        self.active = false;
        PreparedNamespaceAclTransitionAttemptV1::Quarantined(NamespaceAclCleanupOwnerV1 {
            scope: self.scope,
            active: true,
        })
    }
}

impl core::fmt::Debug for NamespaceAclCleanupOwnerV1 {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("NamespaceAclCleanupOwnerV1")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl NamespaceAclCleanupOwnerV1 {
    pub const fn scope(&self) -> NamespaceAclScopeV1 {
        self.scope
    }

    const fn namespace(&self) -> NamespaceId {
        self.scope.namespace()
    }

    const fn lease_generation(&self) -> u64 {
        self.scope.lease_generation()
    }

    const fn plan_digest(&self) -> Digest256 {
        self.scope.plan_digest()
    }

    /// Consume the owner only after the caller's state machine has established
    /// exact target teardown. On any mismatch/error the authority is returned
    /// unchanged, making replay and wrong-identity attempts mutation-zero.
    pub fn reclaim_after_target_teardown_exact(
        mut self,
        expected_scope: NamespaceAclScopeV1,
    ) -> NamespaceAclCleanupAttemptV1 {
        if self.scope != expected_scope {
            return NamespaceAclCleanupAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationIdentityMismatch,
            };
        }
        if !self.active {
            return NamespaceAclCleanupAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationStateMismatch,
            };
        }
        if !self.scope.registry_backed() {
            self.active = false;
            return NamespaceAclCleanupAttemptV1::Reclaimed(
                NamespaceAclPostTeardownReclaimDispositionV1::RootNoop,
            );
        }

        let mut guard = NAMESPACE_ACL.lock();
        let Some(acl) = guard.get(&self.namespace().raw()) else {
            drop(guard);
            return NamespaceAclCleanupAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::MissingPublication,
            };
        };
        if !acl.has_identity(self.lease_generation(), &self.plan_digest()) {
            drop(guard);
            return NamespaceAclCleanupAttemptV1::Retained {
                owner: self,
                error: NamespaceAclPublicationErrorV1::PublicationIdentityMismatch,
            };
        }
        let disposition = match acl.state {
            NamespaceAclPublicationStateV1::Published => {
                NamespaceAclPostTeardownReclaimDispositionV1::ReleasedPublished
            }
            NamespaceAclPublicationStateV1::QuarantinedDenyAll => {
                NamespaceAclPostTeardownReclaimDispositionV1::CleanedQuarantinedDenyAll
            }
            NamespaceAclPublicationStateV1::Prepared => {
                drop(guard);
                return NamespaceAclCleanupAttemptV1::Retained {
                    owner: self,
                    error: NamespaceAclPublicationErrorV1::PublicationStateMismatch,
                };
            }
        };
        guard.remove(&self.namespace().raw());
        self.active = false;
        NamespaceAclCleanupAttemptV1::Reclaimed(disposition)
    }
}

impl Drop for PreparedNamespaceAclOwner {
    fn drop(&mut self) {
        if self.active {
            panic!(
                "active prepared namespace ACL owner dropped without transferring cleanup custody"
            );
        }
    }
}

impl Drop for NamespaceAclCleanupOwnerV1 {
    fn drop(&mut self) {
        if self.active {
            panic!("active namespace ACL cleanup owner dropped before exact target teardown");
        }
    }
}

pub(crate) fn make_store_key(namespace: NamespaceId, path: &str) -> String {
    if namespace == NamespaceId::root() {
        path.to_string()
    } else {
        alloc::format!("{:08X}:{}", namespace.raw(), path)
    }
}

pub(crate) fn parse_namespaced_key(key: &str) -> Option<(NamespaceId, &str)> {
    if let Some(idx) = key.find(':') {
        if idx == 8 {
            if let Ok(raw) = u32::from_str_radix(&key[..idx], 16) {
                return Some((NamespaceId::new(raw), &key[idx + 1..]));
            }
        }
        None
    } else {
        Some((NamespaceId::root(), key))
    }
}

pub(crate) fn path_matches(rule: &str, path: &str) -> bool {
    let rule = rule.trim();
    let path = path.trim();
    let rule_norm = rule.trim_start_matches('/');
    let path_norm = path.trim_start_matches('/');
    if rule_norm == "*" {
        return true;
    }
    if let Some(prefix) = rule_norm.strip_suffix("/*") {
        let cmp = prefix.trim_matches('/');
        if cmp.is_empty() {
            return true;
        }
        return path_norm == cmp
            || path_norm
                .strip_prefix(cmp)
                .map(|suffix| suffix.starts_with('/'))
                .unwrap_or(false);
    }
    let exact = rule_norm.trim_matches('/');
    path_norm == exact
}

fn procfs_content(path: &str) -> &'static [u8] {
    match path {
        "" | "/" => b"",
        "cpuinfo" | "/cpuinfo" => b"processor\t: 0\nvendor_id\t: kagiroi\n",
        "meminfo" | "/meminfo" => b"MemTotal: 0 kB\nMemFree: 0 kB\n",
        "self/status" | "/self/status" => b"Name:\tkagiroi\nState:\tR\n",
        "self/cgroup" | "/self/cgroup" => b"0::/\n",
        _ => b"",
    }
}

fn normalize_mount_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        alloc::format!("/{}", path)
    }
}

fn normalize_mount_target(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = if raw.starts_with('/') {
        raw.to_string()
    } else {
        alloc::format!("/{}", raw)
    };
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

fn mount_matches(target: &str, path: &str) -> bool {
    if target == "/" {
        return path.starts_with('/');
    }
    if path == target {
        return true;
    }
    if path.starts_with(target) {
        return path.as_bytes().get(target.len()) == Some(&b'/');
    }
    false
}

fn join_paths(base: &str, rel: &str) -> String {
    if base.is_empty() {
        return rel.trim_start_matches('/').to_string();
    }
    let base_clean = base.trim_end_matches('/');
    let rel_clean = rel.trim_start_matches('/');
    if rel_clean.is_empty() {
        return base_clean.to_string();
    }
    alloc::format!("{}/{}", base_clean, rel_clean)
}

fn resolve_mount_locked(state: &mut VfsState, raw: &str, norm: &str) -> (VfsBackend, String, u32) {
    let mut best_idx = None;
    let mut best_len = 0usize;
    for (idx, entry) in state.mounts.iter().enumerate() {
        if mount_matches(entry.target.as_str(), norm) {
            let len = entry.target.len();
            if len > best_len {
                best_len = len;
                best_idx = Some(idx);
            }
        }
    }
    if let Some(idx) = best_idx {
        let entry = &state.mounts[idx];
        let mut rel = if norm.len() == entry.target.len() {
            ""
        } else {
            &norm[entry.target.len()..]
        };
        rel = rel.strip_prefix('/').unwrap_or(rel);
        let mapped = match &entry.backend {
            MountBackend::Bind { source } => join_paths(source.as_str(), rel),
            MountBackend::Tmpfs { .. } | MountBackend::Proc { .. } => rel.to_string(),
        };
        let backend = if matches!(&entry.backend, MountBackend::Bind { .. }) {
            VfsBackend::Root
        } else {
            VfsBackend::Mount(idx)
        };
        return (backend, mapped, entry.flags);
    }
    if state.rootfs.kind == RootFsKind::PATH && !state.rootfs.source.is_empty() {
        let rel = norm.trim_start_matches('/');
        let mapped = join_paths(state.rootfs.source.as_str(), rel);
        return (VfsBackend::Root, mapped, state.rootfs.flags);
    }
    (VfsBackend::Root, raw.to_string(), 0)
}

fn parse_tmpfs_size(options: &str) -> Option<usize> {
    for opt in options.split(',') {
        let opt = opt.trim();
        if let Some(val) = opt.strip_prefix("size=") {
            return parse_size_literal(val.trim());
        }
    }
    None
}

fn parse_size_literal(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut idx = 0usize;
    for (i, ch) in trimmed.char_indices() {
        if !ch.is_ascii_digit() {
            break;
        }
        idx = i + ch.len_utf8();
    }
    if idx == 0 {
        return None;
    }
    let (num_part, suffix_part) = trimmed.split_at(idx);
    let mut value = num_part.parse::<usize>().ok()?;
    let suffix = suffix_part.trim().to_ascii_lowercase();
    if suffix.is_empty() {
        return Some(value);
    }
    match suffix.as_str() {
        "k" | "kb" => value = value.saturating_mul(1024),
        "m" | "mb" => value = value.saturating_mul(1024 * 1024),
        "g" | "gb" => value = value.saturating_mul(1024 * 1024 * 1024),
        _ => return None,
    }
    Some(value)
}

fn is_readonly(flags: u32) -> bool {
    (flags & MOUNT_FLAG_RO) != 0
}

pub(crate) fn is_path_allowed(namespace: NamespaceId, path: &str) -> bool {
    if namespace == NamespaceId::root() {
        return true;
    }
    let guard = NAMESPACE_ACL.lock();
    match guard.get(&namespace.raw()) {
        Some(acl) if acl.state == NamespaceAclPublicationStateV1::Published => {
            if acl.allow_all {
                true
            } else {
                acl.rules.iter().any(|rule| path_matches(rule, path))
            }
        }
        // Prepared policy is not authority. Unknown ownership is retained as a
        // deny-all quarantine rather than falling through to staging defaults.
        Some(_) => false,
        None => path_matches("user/*", path),
    }
}

pub(crate) fn namespace_rule_snapshot(namespace: NamespaceId) -> (bool, Vec<String>) {
    if namespace == NamespaceId::root() {
        return (true, Vec::new());
    }
    let guard = NAMESPACE_ACL.lock();
    match guard.get(&namespace.raw()) {
        Some(acl) if acl.state == NamespaceAclPublicationStateV1::Published => {
            if acl.allow_all {
                (true, Vec::new())
            } else {
                (false, acl.rules.clone())
            }
        }
        Some(_) => (false, Vec::new()),
        None => (false, Vec::new()),
    }
}

fn prepare_namespace_acl_publication_v1_with_observer<Observer>(
    scope: NamespaceAclScopeV1,
    desc: FsAclDescriptor<'_>,
    observer: &mut Observer,
) -> core::result::Result<PreparedNamespaceAclOwner, NamespaceAclPublicationErrorV1>
where
    Observer: NamespaceAclAllocationObserverV1,
{
    let namespace = scope.namespace();
    let lease_generation = scope.lease_generation();
    let plan_digest = scope.plan_digest();
    if lease_generation == 0 {
        return Err(NamespaceAclPublicationErrorV1::InvalidLeaseGeneration);
    }
    if plan_digest.is_zero() {
        return Err(NamespaceAclPublicationErrorV1::InvalidPlanDigest);
    }
    match scope {
        NamespaceAclScopeV1::Root { .. } => {
            if !desc.allow_all {
                return Err(NamespaceAclPublicationErrorV1::RootNamespaceMustAllowAll);
            }
            return Ok(PreparedNamespaceAclOwner {
                scope,
                active: true,
            });
        }
        NamespaceAclScopeV1::Dynamic { namespace, .. }
            if namespace == NamespaceId::new(abi::namespace::NAMESPACE_ROOT)
                || namespace == NamespaceId::unbound() =>
        {
            return Err(NamespaceAclPublicationErrorV1::PublicationIdentityMismatch);
        }
        NamespaceAclScopeV1::Dynamic { .. } => {}
    }

    let mut rules = if desc.allow_all || desc.rules.is_empty() {
        Vec::new()
    } else {
        observer.allocation_frontier();
        Vec::with_capacity(desc.rules.len())
    };
    if !desc.allow_all {
        for rule in desc.rules {
            observer.allocation_frontier();
            rules.push(rule.as_str().to_string());
        }
    }

    let prepared = NamespaceFsAcl {
        lease_generation,
        plan_digest,
        state: NamespaceAclPublicationStateV1::Prepared,
        allow_all: desc.allow_all,
        rules,
    };
    let mut guard = NAMESPACE_ACL.lock();
    if guard.contains_key(&namespace.raw()) {
        return Err(NamespaceAclPublicationErrorV1::NamespaceOccupied);
    }
    // BTreeMap node allocation is part of prepare, never publish.
    observer.allocation_frontier();
    guard.insert(namespace.raw(), prepared);
    Ok(PreparedNamespaceAclOwner {
        scope,
        active: true,
    })
}

/// Allocate and install an exact namespace ACL as deny-closed `Prepared`
/// policy. The explicit scope prevents root policy from being inferred from a
/// raw namespace number. Publication or quarantine consumes this owner and
/// produces the distinct cleanup owner.
pub fn prepare_namespace_acl_publication_v1(
    scope: NamespaceAclScopeV1,
    desc: FsAclDescriptor<'_>,
) -> core::result::Result<PreparedNamespaceAclOwner, NamespaceAclPublicationErrorV1> {
    prepare_namespace_acl_publication_v1_with_observer(
        scope,
        desc,
        &mut IgnoreNamespaceAclAllocationsV1,
    )
}

#[cfg(test)]
fn namespace_acl_publication_state_v1(
    namespace: NamespaceId,
) -> Option<NamespaceAclPublicationStateV1> {
    NAMESPACE_ACL
        .lock()
        .get(&namespace.raw())
        .map(|acl| acl.state)
}

pub fn apply_bootinfo_mounts(boot_info: &BootInfo) -> Result<()> {
    let rootfs = boot_info.rootfs_info();
    let mounts = boot_info.mount_table().unwrap_or_default();
    global_fs().apply_mounts(rootfs, mounts)
}

pub fn init_global_fs_with_device(device: DynBlockDevice) -> &'static GlobalLogFileSystem {
    let mut guard = GLOBAL_FS_PTR.lock();
    // Storage デバイスが未起動の場合のハングを避けるため、デフォルトは CowFS replay を省略する。
    // 永続化検証などで必要な場合のみ feature で replay を有効化する。
    let fs = if cfg!(feature = "logfs-replay") {
        Vfs::new_with_device(device, true)
    } else {
        Vfs::new_with_device(device, false)
    };
    let fs_ref = Box::leak(Box::new(fs));
    *guard = Some(fs_ref);
    fs_ref
}

fn default_fs_ref() -> &'static GlobalLogFileSystem {
    let mut guard = DEFAULT_FS_PTR.lock();
    if let Some(fs) = *guard {
        fs
    } else {
        let default_device: DynBlockDevice = Box::new(RamDisk::new(DEFAULT_DISK_SIZE));
        let fs_ref = Box::leak(Box::new(Vfs::new_with_device(default_device, false)));
        *guard = Some(fs_ref);
        fs_ref
    }
}

pub fn reset_global_fs_to_default() -> &'static GlobalLogFileSystem {
    let fs_ref = default_fs_ref();
    let mut guard = GLOBAL_FS_PTR.lock();
    *guard = Some(fs_ref);
    fs_ref
}

fn ensure_default_fs() -> &'static GlobalLogFileSystem {
    let mut guard = GLOBAL_FS_PTR.lock();
    if let Some(fs) = *guard {
        fs
    } else {
        let fs_ref = default_fs_ref();
        *guard = Some(fs_ref);
        fs_ref
    }
}

pub fn global_fs() -> &'static GlobalLogFileSystem {
    ensure_default_fs()
}

pub fn try_global_fs() -> Option<&'static GlobalLogFileSystem> {
    let mut guard = GLOBAL_FS_PTR.try_lock()?;
    if let Some(fs) = *guard {
        Some(fs)
    } else {
        let fs_ref = default_fs_ref();
        *guard = Some(fs_ref);
        Some(fs_ref)
    }
}
pub type RamFileSystem = LogFileSystem<RamDisk>;
type TraceHook = fn(&str);
static TRACE_HOOK: Mutex<Option<TraceHook>> = Mutex::new(None);

pub(crate) fn trace(msg: &str) {
    if let Some(hook) = *TRACE_HOOK.lock() {
        hook(msg);
    }
}

pub fn set_trace_hook(hook: Option<TraceHook>) {
    let mut guard = TRACE_HOOK.lock();
    *guard = hook;
}

#[cfg(test)]
mod tests {
    use super::{
        NamespaceAclAllocationObserverV1, NamespaceAclCleanupAttemptV1,
        NamespaceAclPostTeardownReclaimDispositionV1, NamespaceAclPublicationErrorV1,
        NamespaceAclPublicationStateV1, NamespaceAclScopeV1,
        PreparedNamespaceAclTransitionAttemptV1, is_path_allowed,
        namespace_acl_publication_state_v1, path_matches, prepare_namespace_acl_publication_v1,
        prepare_namespace_acl_publication_v1_with_observer, procfs_content,
    };
    use crate::namespace_plan::NamespaceProvisioningPlan;
    use abi::namespace::NamespaceId;
    use abi::proof::Digest256;

    fn exact_plan(namespace: NamespaceId, rule: &str) -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
            namespace,
            NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
            NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
        );
        plan.allow_fs_path(rule).expect("bounded ACL rule");
        plan
    }

    fn dynamic_scope(
        namespace: NamespaceId,
        generation: u64,
        digest: Digest256,
    ) -> NamespaceAclScopeV1 {
        NamespaceAclScopeV1::dynamic(namespace, generation, digest)
    }

    fn reclaim(
        owner: super::NamespaceAclCleanupOwnerV1,
        scope: NamespaceAclScopeV1,
    ) -> NamespaceAclPostTeardownReclaimDispositionV1 {
        match owner.reclaim_after_target_teardown_exact(scope) {
            NamespaceAclCleanupAttemptV1::Reclaimed(disposition) => disposition,
            NamespaceAclCleanupAttemptV1::Retained { owner, error } => {
                core::mem::forget(owner);
                panic!("exact cleanup unexpectedly retained: {error:?}")
            }
        }
    }

    fn publish(owner: super::PreparedNamespaceAclOwner) -> super::NamespaceAclCleanupOwnerV1 {
        match owner.publish() {
            PreparedNamespaceAclTransitionAttemptV1::Published(owner) => owner,
            PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                core::mem::forget(owner);
                panic!("exact publish unexpectedly retained: {error:?}")
            }
            PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
                core::mem::forget(owner);
                panic!("publish returned the wrong terminal transition")
            }
            PreparedNamespaceAclTransitionAttemptV1::Aborted => {
                panic!("publish returned the wrong terminal transition")
            }
        }
    }

    fn quarantine(owner: super::PreparedNamespaceAclOwner) -> super::NamespaceAclCleanupOwnerV1 {
        match owner.quarantine() {
            PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => owner,
            PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                core::mem::forget(owner);
                panic!("exact quarantine unexpectedly retained: {error:?}")
            }
            PreparedNamespaceAclTransitionAttemptV1::Published(owner) => {
                core::mem::forget(owner);
                panic!("quarantine returned the wrong terminal transition")
            }
            PreparedNamespaceAclTransitionAttemptV1::Aborted => {
                panic!("quarantine returned the wrong terminal transition")
            }
        }
    }

    #[derive(Clone, Copy)]
    enum PreparedTransitionUnderTestV1 {
        Publish,
        Abort,
        Quarantine,
    }

    #[derive(Clone, Copy)]
    enum PreparedTransitionCorruptionV1 {
        Missing,
        WrongIdentity,
        WrongState,
    }

    fn assert_prepared_transition_error_retains_owner_mutation_zero_v1(
        case: u32,
        transition: PreparedTransitionUnderTestV1,
        corruption: PreparedTransitionCorruptionV1,
    ) {
        let namespace = NamespaceId::new(0xA4_1100 + case);
        let digest = Digest256::from_bytes([case as u8; 32]);
        let scope = dynamic_scope(namespace, u64::from(case) + 1, digest);
        let plan = exact_plan(namespace, "apps/transition-errors/*");
        let owner = prepare_namespace_acl_publication_v1(scope, plan.fs_acl())
            .expect("prepare transition-error fixture");

        let removed = {
            let mut registry = super::NAMESPACE_ACL.lock();
            match corruption {
                PreparedTransitionCorruptionV1::Missing => registry.remove(&namespace.raw()),
                PreparedTransitionCorruptionV1::WrongIdentity => {
                    registry
                        .get_mut(&namespace.raw())
                        .expect("prepared fixture")
                        .lease_generation += 1;
                    None
                }
                PreparedTransitionCorruptionV1::WrongState => {
                    registry
                        .get_mut(&namespace.raw())
                        .expect("prepared fixture")
                        .state = NamespaceAclPublicationStateV1::Published;
                    None
                }
            }
        };
        let before = super::NAMESPACE_ACL.lock().get(&namespace.raw()).cloned();
        let expected_error = match corruption {
            PreparedTransitionCorruptionV1::Missing => {
                NamespaceAclPublicationErrorV1::MissingPublication
            }
            PreparedTransitionCorruptionV1::WrongIdentity => {
                NamespaceAclPublicationErrorV1::PublicationIdentityMismatch
            }
            PreparedTransitionCorruptionV1::WrongState => {
                NamespaceAclPublicationErrorV1::PublicationStateMismatch
            }
        };

        let attempt = match transition {
            PreparedTransitionUnderTestV1::Publish => owner.publish(),
            PreparedTransitionUnderTestV1::Abort => owner.abort(),
            PreparedTransitionUnderTestV1::Quarantine => owner.quarantine(),
        };
        let owner = match attempt {
            PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                assert_eq!(error, expected_error);
                owner
            }
            PreparedNamespaceAclTransitionAttemptV1::Published(owner)
            | PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
                core::mem::forget(owner);
                panic!("corrupted transition unexpectedly succeeded")
            }
            PreparedNamespaceAclTransitionAttemptV1::Aborted => {
                panic!("corrupted transition unexpectedly succeeded")
            }
        };
        assert_eq!(
            super::NAMESPACE_ACL.lock().get(&namespace.raw()).cloned(),
            before,
            "failed transition must not mutate the registry"
        );

        {
            let mut registry = super::NAMESPACE_ACL.lock();
            match corruption {
                PreparedTransitionCorruptionV1::Missing => {
                    registry.insert(namespace.raw(), removed.expect("removed prepared fixture"));
                }
                PreparedTransitionCorruptionV1::WrongIdentity => {
                    registry
                        .get_mut(&namespace.raw())
                        .expect("prepared fixture")
                        .lease_generation = scope.lease_generation();
                }
                PreparedTransitionCorruptionV1::WrongState => {
                    registry
                        .get_mut(&namespace.raw())
                        .expect("prepared fixture")
                        .state = NamespaceAclPublicationStateV1::Prepared;
                }
            }
        }
        assert!(matches!(
            owner.abort(),
            PreparedNamespaceAclTransitionAttemptV1::Aborted
        ));
    }

    #[test]
    fn path_matches_normalizes_and_preserves_segment_boundaries() {
        assert!(path_matches("user/*", "/user/h.bundle"));
        assert!(path_matches("/user/*", "user/h.bundle/config.json"));
        assert!(path_matches("/user/h.bundle", "user/h.bundle"));
        assert!(!path_matches("user/*", "/users/h.bundle"));
        assert!(!path_matches("user/*", "/userland/h.bundle"));
        assert!(!path_matches(
            "/user/h.bundle",
            "/user/h.bundle/config.json"
        ));
    }

    #[test]
    fn unregistered_namespace_allows_only_user_staging_paths() {
        let namespace = NamespaceId::new(0x4040);
        assert!(is_path_allowed(namespace, "/user/h.bundle/config.json"));
        assert!(is_path_allowed(namespace, "user/h.bundle/rootfs/hello.elf"));
        assert!(!is_path_allowed(namespace, "/logs/hint.txt"));
        assert!(!is_path_allowed(namespace, "/apps/h.bundle/config.json"));
    }

    #[test]
    fn prepared_publish_returns_distinct_cleanup_owner() {
        let namespace = NamespaceId::new(0xA4_1001);
        let digest = Digest256::from_bytes([0x11; 32]);
        let scope = dynamic_scope(namespace, 11, digest);
        let plan = exact_plan(namespace, "apps/codex/*");
        let prepared =
            prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare ACL");

        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::Prepared)
        );
        assert!(!is_path_allowed(namespace, "apps/codex/config.json"));
        prepared
            .validate_prepared_exact(scope)
            .expect("exact prepared identity");

        let cleanup = publish(prepared);
        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::Published)
        );
        assert!(is_path_allowed(namespace, "apps/codex/config.json"));
        assert_eq!(
            reclaim(cleanup, scope),
            NamespaceAclPostTeardownReclaimDispositionV1::ReleasedPublished
        );
        assert_eq!(namespace_acl_publication_state_v1(namespace), None);
    }

    #[test]
    fn every_prepared_transition_error_is_mutation_zero_and_returns_owner() {
        let transitions = [
            PreparedTransitionUnderTestV1::Publish,
            PreparedTransitionUnderTestV1::Abort,
            PreparedTransitionUnderTestV1::Quarantine,
        ];
        let corruptions = [
            PreparedTransitionCorruptionV1::Missing,
            PreparedTransitionCorruptionV1::WrongIdentity,
            PreparedTransitionCorruptionV1::WrongState,
        ];
        let mut case = 1u32;
        for transition in transitions {
            for corruption in corruptions {
                assert_prepared_transition_error_retains_owner_mutation_zero_v1(
                    case, transition, corruption,
                );
                case += 1;
            }
        }
    }

    #[test]
    fn prepared_quarantine_and_published_cleanup_share_cleanup_typestate() {
        let namespace = NamespaceId::new(0xA4_1002);
        let digest = Digest256::from_bytes([0x22; 32]);
        let scope = dynamic_scope(namespace, 22, digest);
        let plan = exact_plan(namespace, "user/codex/*");
        let prepared =
            prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare ACL");

        let cleanup = quarantine(prepared);
        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::QuarantinedDenyAll)
        );
        assert!(!is_path_allowed(namespace, "user/codex/rootfs"));
        assert_eq!(
            reclaim(cleanup, scope),
            NamespaceAclPostTeardownReclaimDispositionV1::CleanedQuarantinedDenyAll
        );
    }

    #[test]
    fn wrong_identity_cleanup_is_mutation_zero_and_returns_owner() {
        let namespace = NamespaceId::new(0xA4_1003);
        let digest = Digest256::from_bytes([0x31; 32]);
        let scope = dynamic_scope(namespace, 31, digest);
        let wrong_scope = dynamic_scope(namespace, 32, digest);
        let plan = exact_plan(namespace, "apps/exact/*");
        let cleanup =
            publish(prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare"));

        let cleanup = match cleanup.reclaim_after_target_teardown_exact(wrong_scope) {
            NamespaceAclCleanupAttemptV1::Retained { owner, error } => {
                assert_eq!(
                    error,
                    NamespaceAclPublicationErrorV1::PublicationIdentityMismatch
                );
                owner
            }
            NamespaceAclCleanupAttemptV1::Reclaimed(_) => {
                panic!("wrong identity must not reclaim")
            }
        };
        let cleanup = match cleanup.reclaim_after_target_teardown_exact(wrong_scope) {
            NamespaceAclCleanupAttemptV1::Retained { owner, error } => {
                assert_eq!(
                    error,
                    NamespaceAclPublicationErrorV1::PublicationIdentityMismatch
                );
                owner
            }
            NamespaceAclCleanupAttemptV1::Reclaimed(_) => {
                panic!("replayed wrong identity must remain mutation-zero")
            }
        };
        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::Published)
        );
        assert!(is_path_allowed(namespace, "apps/exact/config.json"));
        reclaim(cleanup, scope);
        assert_eq!(namespace_acl_publication_state_v1(namespace), None);
    }

    #[test]
    fn active_cleanup_owner_drop_fails_stop_without_registry_mutation() {
        let namespace = NamespaceId::new(0xA4_1008);
        let digest = Digest256::from_bytes([0x81; 32]);
        let scope = dynamic_scope(namespace, 81, digest);
        let plan = exact_plan(namespace, "apps/cleanup-drop/*");
        let cleanup =
            publish(prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare"));

        let outcome = std::panic::catch_unwind(|| drop(cleanup));
        assert!(outcome.is_err(), "active cleanup Drop must fail-stop");
        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::Published),
            "Drop must not mutate a published registry entry"
        );
    }

    #[test]
    fn unexpected_prepared_drop_fails_stop_without_creating_unowned_quarantine() {
        let namespace = NamespaceId::new(0xA4_1004);
        let digest = Digest256::from_bytes([0x41; 32]);
        let scope = dynamic_scope(namespace, 41, digest);
        let plan = exact_plan(namespace, "apps/drop/*");
        let prepared = prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare");

        let outcome = std::panic::catch_unwind(|| drop(prepared));
        assert!(outcome.is_err(), "unexpected Drop must fail-stop");
        assert_eq!(
            namespace_acl_publication_state_v1(namespace),
            Some(NamespaceAclPublicationStateV1::Prepared),
            "Drop must not fabricate an unowned cleanup quarantine"
        );
    }

    #[test]
    fn occupied_namespace_rejects_replacement_without_mutation() {
        let namespace = NamespaceId::new(0xA4_1005);
        let first_scope = dynamic_scope(namespace, 51, Digest256::from_bytes([0x51; 32]));
        let replacement_scope = dynamic_scope(namespace, 52, Digest256::from_bytes([0x52; 32]));
        let plan = exact_plan(namespace, "apps/occupied/*");
        let first = prepare_namespace_acl_publication_v1(first_scope, plan.fs_acl())
            .expect("prepare first");
        assert!(matches!(
            prepare_namespace_acl_publication_v1(replacement_scope, plan.fs_acl()),
            Err(NamespaceAclPublicationErrorV1::NamespaceOccupied)
        ));
        let cleanup = quarantine(first);
        reclaim(cleanup, first_scope);
    }

    #[test]
    fn publish_does_not_cross_injected_allocation_frontier() {
        struct CountingObserver(usize);
        impl NamespaceAclAllocationObserverV1 for CountingObserver {
            fn allocation_frontier(&mut self) {
                self.0 += 1;
            }
        }

        let namespace = NamespaceId::new(0xA4_1006);
        let scope = dynamic_scope(namespace, 61, Digest256::from_bytes([0x61; 32]));
        let plan = exact_plan(namespace, "apps/allocation/*");
        let mut observer = CountingObserver(0);
        let prepared =
            prepare_namespace_acl_publication_v1_with_observer(scope, plan.fs_acl(), &mut observer)
                .expect("prepare ACL");
        let prepare_frontiers = observer.0;
        assert!(prepare_frontiers >= 3, "Vec, String, and BTreeMap node");

        let cleanup = publish(prepared);
        assert_eq!(observer.0, prepare_frontiers);
        reclaim(cleanup, scope);
    }

    #[test]
    fn root_scope_is_explicit_typed_noop() {
        let digest = Digest256::from_bytes([0x71; 32]);
        let scope = NamespaceAclScopeV1::root(71, digest);
        let plan = NamespaceProvisioningPlan::root();
        let prepared =
            prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare root");
        assert_eq!(prepared.scope(), scope);
        assert_eq!(
            namespace_acl_publication_state_v1(NamespaceId::new(abi::namespace::NAMESPACE_ROOT,)),
            None
        );
        let cleanup = publish(prepared);
        assert_eq!(
            reclaim(cleanup, scope),
            NamespaceAclPostTeardownReclaimDispositionV1::RootNoop
        );
    }

    #[test]
    fn invalid_scope_fails_closed() {
        let namespace = NamespaceId::new(0xA4_1007);
        let plan = exact_plan(namespace, "apps/invalid/*");
        assert!(matches!(
            prepare_namespace_acl_publication_v1(
                dynamic_scope(namespace, 0, Digest256::from_bytes([0x72; 32])),
                plan.fs_acl(),
            ),
            Err(NamespaceAclPublicationErrorV1::InvalidLeaseGeneration)
        ));
        assert!(matches!(
            prepare_namespace_acl_publication_v1(
                dynamic_scope(namespace, 72, Digest256::zero()),
                plan.fs_acl(),
            ),
            Err(NamespaceAclPublicationErrorV1::InvalidPlanDigest)
        ));
        assert!(matches!(
            prepare_namespace_acl_publication_v1(
                NamespaceAclScopeV1::root(72, Digest256::from_bytes([0x72; 32])),
                plan.fs_acl(),
            ),
            Err(NamespaceAclPublicationErrorV1::RootNamespaceMustAllowAll)
        ));
    }

    #[test]
    fn procfs_content_exposes_cgroup_stub() {
        assert_eq!(procfs_content("/self/cgroup"), b"0::/\n");
        assert_eq!(procfs_content("self/cgroup"), b"0::/\n");
    }
}
