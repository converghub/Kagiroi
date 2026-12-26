#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::min;
use core::convert::TryInto;
use heapless::{String as HString, Vec as HVec};
use spin::Mutex;

use abi::namespace::NamespaceId;

use crate::fs::{
    BlockDevice, FileList, FileRecord, FileSystem, MAX_FILES, MAX_NAME_LEN, O_CREATE, O_READ,
    O_TRUNC, O_WRITE, is_path_allowed, make_store_key, namespace_rule_snapshot,
    parse_namespaced_key, path_matches, trace,
};
use crate::{Error, Result};

const COW_SUPER_MAGIC: u32 = 0x434F_5746; // "COWF"
const COW_CHECKPOINT_MAGIC: u32 = 0x4350_4B31; // "CPK1"
const COW_JOURNAL_MAGIC: u32 = 0x4A4E_4C31; // "JNL1"
const COW_VERSION: u32 = 1;

const SUPERBLOCK_SIZE: usize = 4096;
const JOURNAL_SIZE: usize = 4096;
const CHECKPOINT_HEADER_SIZE: usize = 24;
const JOURNAL_HEADER_SIZE: usize = 32;
const BLOCK_SIZE: usize = 4096;

#[derive(Clone, Copy)]
struct CowLayout {
    super_a_offset: usize,
    super_b_offset: usize,
    journal_offset: usize,
    journal_size: usize,
    slot0_offset: usize,
    slot1_offset: usize,
    slot_size: usize,
}

impl CowLayout {
    fn new(capacity: usize) -> Self {
        let super_a_offset = 0;
        let super_b_offset = SUPERBLOCK_SIZE;
        let journal_offset = SUPERBLOCK_SIZE * 2;
        let journal_size = JOURNAL_SIZE;
        let data_start = journal_offset + journal_size;
        let available = capacity.saturating_sub(data_start);
        let mut slot_size = available / 2;
        slot_size = align_down(slot_size, BLOCK_SIZE);
        if slot_size == 0 {
            slot_size = available / 2;
        }
        let slot0_offset = data_start;
        let slot1_offset = data_start.saturating_add(slot_size);
        Self {
            super_a_offset,
            super_b_offset,
            journal_offset,
            journal_size,
            slot0_offset,
            slot1_offset,
            slot_size,
        }
    }

    fn slot_offset(&self, slot: u8) -> usize {
        if slot == 0 {
            self.slot0_offset
        } else {
            self.slot1_offset
        }
    }
}

struct CowState {
    seq: u64,
    active_slot: u8,
    files: BTreeMap<String, Vec<u8>>,
    fd_table: CowFdTable,
}

impl CowState {
    fn new() -> Self {
        Self {
            seq: 0,
            active_slot: 0,
            files: BTreeMap::new(),
            fd_table: CowFdTable::new(),
        }
    }
}

pub struct CowFileSystem<D: BlockDevice> {
    device: D,
    layout: CowLayout,
    state: Mutex<CowState>,
}

impl<D: BlockDevice> CowFileSystem<D> {
    pub fn new_with_device(device: D, replay: bool) -> Self {
        let layout = CowLayout::new(device.capacity());
        let fs = Self {
            device,
            layout,
            state: Mutex::new(CowState::new()),
        };
        if replay {
            if fs.replay_mount().is_err() {
                let _ = fs.format_fresh();
            }
        } else {
            // Lazy mount: do not replay or format here.
            //
            // Rationale:
            // - When the block device is shared across multiple libOS processes, formatting here would
            //   destroy state written by other processes.
            // - `read_all/open_for_namespace/...` already call `refresh_from_device_if_needed()`,
            //   which will replay the latest checkpoint once the on-disk seq advances.
            //
            // Fresh disks will be initialized by the first commit (seq starts from 1).
        }
        fs
    }

    pub fn new_without_replay(device: D) -> Self {
        Self::new_with_device(device, false)
    }

    fn refresh_from_device_if_needed(&self) {
        let Some((disk_seq, _)) = self.read_best_superblock() else {
            return;
        };
        if disk_seq == 0 {
            return;
        }
        let (state_seq, has_open) = {
            let state = self.state.lock();
            let has_open = state.fd_table.entries.iter().any(|slot| slot.is_some());
            (state.seq, has_open)
        };
        if disk_seq > state_seq && !has_open {
            let _ = self.replay_mount();
        }
    }

    pub fn list(&self) -> FileList {
        self.list_for_namespace(NamespaceId::root())
    }

    pub fn list_for_namespace(&self, namespace: NamespaceId) -> FileList {
        self.refresh_from_device_if_needed();
        let (allow_all, rules) = namespace_rule_snapshot(namespace);
        let state = self.state.lock();
        let mut out: FileList = HVec::new();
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

    pub fn read_all(&self, path: &str) -> Result<Vec<u8>> {
        self.read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn read_all_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<Vec<u8>> {
        self.refresh_from_device_if_needed();
        let store_key = make_store_key(namespace, path);
        let state = self.state.lock();
        let data = state.files.get(&store_key).ok_or(Error::NotFound)?;
        Ok(data.clone())
    }

    pub fn try_read_all(&self, path: &str) -> Result<Vec<u8>> {
        self.try_read_all_for_namespace(NamespaceId::root(), path)
    }

    pub fn try_read_all_for_namespace(
        &self,
        namespace: NamespaceId,
        path: &str,
    ) -> Result<Vec<u8>> {
        let store_key = make_store_key(namespace, path);
        let state = self.state.try_lock().ok_or(Error::WouldBlock)?;
        let data = state.files.get(&store_key).ok_or(Error::NotFound)?;
        Ok(data.clone())
    }

    /// Publish the complete file in a single checkpoint. A retry with exactly
    /// the same bytes succeeds without another write.
    pub(crate) fn create_or_verify(
        &self,
        namespace: NamespaceId,
        path: &str,
        bytes: &[u8],
    ) -> Result<bool> {
        self.refresh_from_device_if_needed();
        let key = make_store_key(namespace, path);
        let mut state = self.state.lock();
        if let Some(existing) = state.files.get(&key) {
            return Ok(existing.as_slice() == bytes);
        }
        state.files.insert(key.clone(), bytes.to_vec());
        if let Err(error) = self.commit_state(&mut state) {
            state.files.remove(&key);
            return Err(error);
        }
        Ok(true)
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
        let fd = self.open_for_namespace(path, O_CREATE | O_TRUNC | O_WRITE, namespace)?;
        self.write(fd, bytes)?;
        self.close(fd)?;
        Ok(())
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        self.remove_for_namespace(NamespaceId::root(), path)
    }

    pub fn remove_for_namespace(&self, namespace: NamespaceId, path: &str) -> Result<()> {
        self.refresh_from_device_if_needed();
        let store_key = make_store_key(namespace, path);
        let mut state = self.state.lock();
        if state.fd_table.is_open(path, namespace) {
            return Err(Error::IOError);
        }
        let prev = state.files.remove(&store_key).ok_or(Error::NotFound)?;
        if let Err(err) = self.commit_state(&mut state) {
            state.files.insert(store_key, prev);
            return Err(err);
        }
        Ok(())
    }

    pub fn clear(&self) {
        let mut state = self.state.lock();
        state.files.clear();
        state.fd_table.clear();
        let _ = self.format_fresh_locked(&mut state);
    }

    pub fn open_for_namespace(
        &self,
        path: &str,
        flags: u32,
        namespace: NamespaceId,
    ) -> Result<i32> {
        self.refresh_from_device_if_needed();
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
            if let Err(err) = self.commit_state(&mut state) {
                state.files.remove(&store_key);
                return Err(err);
            }
        }
        if (flags & O_TRUNC) != 0 {
            let prev = state.files.get(&store_key).cloned().unwrap_or_default();
            if let Some(data) = state.files.get_mut(&store_key) {
                data.clear();
            }
            if let Err(err) = self.commit_state(&mut state) {
                if let Some(data) = state.files.get_mut(&store_key) {
                    *data = prev;
                }
                return Err(err);
            }
        }
        state.fd_table.open(clean, &store_key, flags, namespace)
    }

    fn replay_mount(&self) -> Result<()> {
        trace("logfs:replay_log");
        if let Some((seq, slot, files)) = self.try_load_from_journal() {
            let mut state = self.state.lock();
            state.seq = seq;
            state.active_slot = slot;
            state.files = files;
            state.fd_table.clear();
            trace("logfs:replay_log:exit");
            return Ok(());
        }
        if let Some((seq, slot, files)) = self.try_load_from_superblock() {
            let mut state = self.state.lock();
            state.seq = seq;
            state.active_slot = slot;
            state.files = files;
            state.fd_table.clear();
            trace("logfs:replay_log:exit");
            return Ok(());
        }
        if let Some((seq, slot, files)) = self.scan_slots_for_latest() {
            let mut state = self.state.lock();
            state.seq = seq;
            state.active_slot = slot;
            state.files = files;
            state.fd_table.clear();
            let _ = self.write_superblocks(seq, slot);
            trace("logfs:replay_log:exit");
            return Ok(());
        }
        let res = self.format_fresh();
        trace("logfs:replay_log:exit");
        res
    }

    fn format_fresh(&self) -> Result<()> {
        let mut state = self.state.lock();
        self.format_fresh_locked(&mut state)
    }

    fn format_fresh_locked(&self, state: &mut CowState) -> Result<()> {
        state.files.clear();
        state.fd_table.clear();
        state.seq = 1;
        state.active_slot = 0;
        let payload = serialize_files(&state.files)?;
        let checksum = checksum(&payload);
        self.write_checkpoint(state.active_slot, state.seq, &payload, checksum)?;
        self.write_journal(state.seq, state.active_slot, payload.len() as u32, checksum)?;
        self.write_superblocks(state.seq, state.active_slot)?;
        Ok(())
    }

    fn commit_state(&self, state: &mut CowState) -> Result<()> {
        let payload = serialize_files(&state.files)?;
        if payload.len() + CHECKPOINT_HEADER_SIZE > self.layout.slot_size {
            return Err(Error::IOError);
        }
        let next_seq = state.seq.saturating_add(1);
        let next_slot = if state.active_slot == 0 { 1 } else { 0 };
        let checksum = checksum(&payload);
        self.write_checkpoint(next_slot, next_seq, &payload, checksum)?;
        self.write_journal(next_seq, next_slot, payload.len() as u32, checksum)?;
        self.write_superblocks(next_seq, next_slot)?;
        state.seq = next_seq;
        state.active_slot = next_slot;
        Ok(())
    }

    fn try_load_from_journal(&self) -> Option<(u64, u8, BTreeMap<String, Vec<u8>>)> {
        let entry = self.read_journal()?;
        let (seq, slot, payload_len, payload_checksum) = entry;
        let checkpoint = self.read_checkpoint(slot)?;
        if checkpoint.seq != seq {
            return None;
        }
        if checkpoint.payload.len() != payload_len as usize {
            return None;
        }
        if checksum(&checkpoint.payload) != payload_checksum {
            return None;
        }
        deserialize_files(&checkpoint.payload)
            .ok()
            .map(|files| (seq, slot, files))
    }

    fn try_load_from_superblock(&self) -> Option<(u64, u8, BTreeMap<String, Vec<u8>>)> {
        let (seq, slot) = self.read_best_superblock()?;
        let checkpoint = self.read_checkpoint(slot)?;
        if checkpoint.seq != seq {
            return None;
        }
        deserialize_files(&checkpoint.payload)
            .ok()
            .map(|files| (seq, slot, files))
    }

    fn scan_slots_for_latest(&self) -> Option<(u64, u8, BTreeMap<String, Vec<u8>>)> {
        let mut best: Option<(u64, u8, BTreeMap<String, Vec<u8>>)> = None;
        for slot in 0u8..=1 {
            if let Some(checkpoint) = self.read_checkpoint(slot) {
                if let Ok(files) = deserialize_files(&checkpoint.payload) {
                    let candidate = (checkpoint.seq, slot, files);
                    match best {
                        None => best = Some(candidate),
                        Some((best_seq, _, _)) if checkpoint.seq > best_seq => {
                            best = Some(candidate)
                        }
                        _ => {}
                    }
                }
            }
        }
        best
    }

    fn read_best_superblock(&self) -> Option<(u64, u8)> {
        let a = self.read_superblock(self.layout.super_a_offset);
        let b = self.read_superblock(self.layout.super_b_offset);
        match (a, b) {
            (Some(sa), Some(sb)) => {
                if sa.seq >= sb.seq {
                    Some((sa.seq, sa.active_slot))
                } else {
                    Some((sb.seq, sb.active_slot))
                }
            }
            (Some(sa), None) => Some((sa.seq, sa.active_slot)),
            (None, Some(sb)) => Some((sb.seq, sb.active_slot)),
            (None, None) => None,
        }
    }

    fn read_superblock(&self, offset: usize) -> Option<CowSuperblock> {
        let mut buf = [0u8; SUPERBLOCK_SIZE];
        if !self.device.read_into(offset, &mut buf) {
            return None;
        }
        CowSuperblock::decode(&buf)
    }

    fn write_superblocks(&self, seq: u64, active_slot: u8) -> Result<()> {
        let sb = CowSuperblock {
            seq,
            active_slot,
            slot_size: self.layout.slot_size as u64,
            journal_offset: self.layout.journal_offset as u64,
            journal_size: self.layout.journal_size as u64,
        };
        let mut buf = [0u8; SUPERBLOCK_SIZE];
        sb.encode(&mut buf);
        if !self.device.write_at(self.layout.super_a_offset, &buf) {
            return Err(Error::IOError);
        }
        if !self.device.write_at(self.layout.super_b_offset, &buf) {
            return Err(Error::IOError);
        }
        Ok(())
    }

    fn read_checkpoint(&self, slot: u8) -> Option<CowCheckpoint> {
        if slot > 1 {
            return None;
        }
        let slot_offset = self.layout.slot_offset(slot);
        if self.layout.slot_size < CHECKPOINT_HEADER_SIZE {
            return None;
        }
        let mut header_buf = [0u8; CHECKPOINT_HEADER_SIZE];
        if !self.device.read_into(slot_offset, &mut header_buf) {
            return None;
        }
        let header = CowCheckpointHeader::decode(&header_buf)?;
        if header.payload_len as usize + CHECKPOINT_HEADER_SIZE > self.layout.slot_size {
            return None;
        }
        let mut payload = vec![0u8; header.payload_len as usize];
        if !payload.is_empty()
            && !self
                .device
                .read_into(slot_offset + CHECKPOINT_HEADER_SIZE, &mut payload)
        {
            return None;
        }
        if checksum(&payload) != header.checksum {
            return None;
        }
        Some(CowCheckpoint {
            seq: header.seq,
            payload,
        })
    }

    fn write_checkpoint(
        &self,
        slot: u8,
        seq: u64,
        payload: &[u8],
        payload_checksum: u32,
    ) -> Result<()> {
        let slot_offset = self.layout.slot_offset(slot);
        if payload.len() + CHECKPOINT_HEADER_SIZE > self.layout.slot_size {
            return Err(Error::IOError);
        }
        let header = CowCheckpointHeader {
            seq,
            payload_len: payload.len() as u32,
            checksum: payload_checksum,
        };
        let mut header_buf = [0u8; CHECKPOINT_HEADER_SIZE];
        header.encode(&mut header_buf);
        if !self.device.write_at(slot_offset, &header_buf) {
            return Err(Error::IOError);
        }
        if !payload.is_empty()
            && !self
                .device
                .write_at(slot_offset + CHECKPOINT_HEADER_SIZE, payload)
        {
            return Err(Error::IOError);
        }
        Ok(())
    }

    fn read_journal(&self) -> Option<(u64, u8, u32, u32)> {
        let mut buf = [0u8; JOURNAL_HEADER_SIZE];
        if !self.device.read_into(self.layout.journal_offset, &mut buf) {
            return None;
        }
        CowJournalEntry::decode(&buf).map(|entry| {
            (
                entry.seq,
                entry.slot,
                entry.payload_len,
                entry.payload_checksum,
            )
        })
    }

    fn write_journal(
        &self,
        seq: u64,
        slot: u8,
        payload_len: u32,
        payload_checksum: u32,
    ) -> Result<()> {
        let entry = CowJournalEntry {
            seq,
            slot,
            payload_len,
            payload_checksum,
        };
        let mut buf = [0u8; JOURNAL_HEADER_SIZE];
        entry.encode(&mut buf);
        if !self.device.write_at(self.layout.journal_offset, &buf) {
            return Err(Error::IOError);
        }
        Ok(())
    }
}

impl<D: BlockDevice> FileSystem for CowFileSystem<D> {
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
        let (store_key, mut offset, flags) = {
            let handle = state.fd_table.get_mut(fd)?;
            if (handle.flags & O_WRITE) == 0 {
                return Err(Error::PermissionDenied);
            }
            (handle.store_key.clone(), handle.offset, handle.flags)
        };
        let prev = state
            .files
            .get(&store_key)
            .cloned()
            .ok_or(Error::NotFound)?;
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
        if let Err(err) = self.commit_state(&mut state) {
            if let Some(data) = state.files.get_mut(&store_key) {
                *data = prev;
            }
            return Err(err);
        }
        {
            let handle = state.fd_table.get_mut(fd)?;
            handle.offset = offset;
            handle.flags = flags;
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

struct CowCheckpoint {
    seq: u64,
    payload: Vec<u8>,
}

struct CowSuperblock {
    seq: u64,
    active_slot: u8,
    slot_size: u64,
    journal_offset: u64,
    journal_size: u64,
}

impl CowSuperblock {
    fn encode(&self, out: &mut [u8; SUPERBLOCK_SIZE]) {
        out.fill(0);
        out[0..4].copy_from_slice(&COW_SUPER_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&COW_VERSION.to_le_bytes());
        out[8..16].copy_from_slice(&self.seq.to_le_bytes());
        out[16] = self.active_slot;
        out[24..32].copy_from_slice(&self.slot_size.to_le_bytes());
        out[32..40].copy_from_slice(&self.journal_offset.to_le_bytes());
        out[40..48].copy_from_slice(&self.journal_size.to_le_bytes());
        let checksum = checksum(&out[..48]);
        out[48..52].copy_from_slice(&checksum.to_le_bytes());
    }

    fn decode(buf: &[u8; SUPERBLOCK_SIZE]) -> Option<Self> {
        if u32::from_le_bytes(buf[0..4].try_into().ok()?) != COW_SUPER_MAGIC {
            return None;
        }
        if u32::from_le_bytes(buf[4..8].try_into().ok()?) != COW_VERSION {
            return None;
        }
        let checksum_read = u32::from_le_bytes(buf[48..52].try_into().ok()?);
        if checksum(&buf[..48]) != checksum_read {
            return None;
        }
        let seq = u64::from_le_bytes(buf[8..16].try_into().ok()?);
        let active_slot = buf[16];
        if active_slot > 1 {
            return None;
        }
        let slot_size = u64::from_le_bytes(buf[24..32].try_into().ok()?);
        let journal_offset = u64::from_le_bytes(buf[32..40].try_into().ok()?);
        let journal_size = u64::from_le_bytes(buf[40..48].try_into().ok()?);
        Some(Self {
            seq,
            active_slot,
            slot_size,
            journal_offset,
            journal_size,
        })
    }
}

struct CowCheckpointHeader {
    seq: u64,
    payload_len: u32,
    checksum: u32,
}

impl CowCheckpointHeader {
    fn encode(&self, out: &mut [u8; CHECKPOINT_HEADER_SIZE]) {
        out.fill(0);
        out[0..4].copy_from_slice(&COW_CHECKPOINT_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&COW_VERSION.to_le_bytes());
        out[8..16].copy_from_slice(&self.seq.to_le_bytes());
        out[16..20].copy_from_slice(&self.payload_len.to_le_bytes());
        out[20..24].copy_from_slice(&self.checksum.to_le_bytes());
    }

    fn decode(buf: &[u8; CHECKPOINT_HEADER_SIZE]) -> Option<Self> {
        if u32::from_le_bytes(buf[0..4].try_into().ok()?) != COW_CHECKPOINT_MAGIC {
            return None;
        }
        if u32::from_le_bytes(buf[4..8].try_into().ok()?) != COW_VERSION {
            return None;
        }
        let seq = u64::from_le_bytes(buf[8..16].try_into().ok()?);
        let payload_len = u32::from_le_bytes(buf[16..20].try_into().ok()?);
        let checksum = u32::from_le_bytes(buf[20..24].try_into().ok()?);
        Some(Self {
            seq,
            payload_len,
            checksum,
        })
    }
}

struct CowJournalEntry {
    seq: u64,
    slot: u8,
    payload_len: u32,
    payload_checksum: u32,
}

impl CowJournalEntry {
    fn encode(&self, out: &mut [u8; JOURNAL_HEADER_SIZE]) {
        out.fill(0);
        out[0..4].copy_from_slice(&COW_JOURNAL_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&COW_VERSION.to_le_bytes());
        out[8..16].copy_from_slice(&self.seq.to_le_bytes());
        out[16] = self.slot;
        out[20..24].copy_from_slice(&self.payload_len.to_le_bytes());
        out[24..28].copy_from_slice(&self.payload_checksum.to_le_bytes());
        let checksum = checksum(&out[..28]);
        out[28..32].copy_from_slice(&checksum.to_le_bytes());
    }

    fn decode(buf: &[u8; JOURNAL_HEADER_SIZE]) -> Option<Self> {
        if u32::from_le_bytes(buf[0..4].try_into().ok()?) != COW_JOURNAL_MAGIC {
            return None;
        }
        if u32::from_le_bytes(buf[4..8].try_into().ok()?) != COW_VERSION {
            return None;
        }
        let checksum_read = u32::from_le_bytes(buf[28..32].try_into().ok()?);
        if checksum(&buf[..28]) != checksum_read {
            return None;
        }
        let seq = u64::from_le_bytes(buf[8..16].try_into().ok()?);
        let slot = buf[16];
        if slot > 1 {
            return None;
        }
        let payload_len = u32::from_le_bytes(buf[20..24].try_into().ok()?);
        let payload_checksum = u32::from_le_bytes(buf[24..28].try_into().ok()?);
        Some(Self {
            seq,
            slot,
            payload_len,
            payload_checksum,
        })
    }
}

fn serialize_files(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>> {
    if files.len() > MAX_FILES {
        return Err(Error::IOError);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, data) in files.iter() {
        let name_bytes = name.as_bytes();
        if name_bytes.len() > MAX_NAME_LEN {
            return Err(Error::InvalidArgument);
        }
        if data.len() > u32::MAX as usize {
            return Err(Error::IOError);
        }
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
    }
    Ok(out)
}

fn deserialize_files(payload: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    if payload.len() < 4 {
        return Err(Error::IOError);
    }
    let mut cursor = 0usize;
    let count = u32::from_le_bytes(payload[cursor..cursor + 4].try_into().unwrap()) as usize;
    cursor += 4;
    if count > MAX_FILES {
        return Err(Error::IOError);
    }
    let mut files = BTreeMap::new();
    for _ in 0..count {
        if cursor + 6 > payload.len() {
            return Err(Error::IOError);
        }
        let name_len = u16::from_le_bytes(payload[cursor..cursor + 2].try_into().unwrap()) as usize;
        cursor += 2;
        let data_len = u32::from_le_bytes(payload[cursor..cursor + 4].try_into().unwrap()) as usize;
        cursor += 4;
        if name_len > MAX_NAME_LEN {
            return Err(Error::IOError);
        }
        if cursor + name_len + data_len > payload.len() {
            return Err(Error::IOError);
        }
        let name_bytes = &payload[cursor..cursor + name_len];
        cursor += name_len;
        let data_bytes = &payload[cursor..cursor + data_len];
        cursor += data_len;
        let name = core::str::from_utf8(name_bytes)
            .map_err(|_| Error::InvalidArgument)?
            .to_string();
        files.insert(name, data_bytes.to_vec());
    }
    Ok(files)
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, b| acc.wrapping_add(*b as u32))
}

fn align_down(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    value & !(align - 1)
}

struct CowFdTable {
    next_fd: i32,
    entries: Vec<Option<CowOpenFile>>,
}

struct CowOpenFile {
    fd: i32,
    name: String,
    store_key: String,
    offset: usize,
    flags: u32,
    namespace: NamespaceId,
}

impl CowFdTable {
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
        let entry = CowOpenFile {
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

    fn get_mut(&mut self, fd: i32) -> Result<&mut CowOpenFile> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use spin::Mutex as SpinMutex;

    #[derive(Clone)]
    struct SharedDisk {
        inner: Arc<SpinMutex<Vec<u8>>>,
    }

    impl SharedDisk {
        fn new(capacity: usize) -> Self {
            Self {
                inner: Arc::new(SpinMutex::new(vec![0u8; capacity])),
            }
        }
    }

    impl BlockDevice for SharedDisk {
        fn capacity(&self) -> usize {
            self.inner.lock().len()
        }

        fn read_into(&self, offset: usize, buf: &mut [u8]) -> bool {
            let data = self.inner.lock();
            if offset.saturating_add(buf.len()) > data.len() {
                return false;
            }
            buf.copy_from_slice(&data[offset..offset + buf.len()]);
            true
        }

        fn write_at(&self, offset: usize, bytes: &[u8]) -> bool {
            let mut data = self.inner.lock();
            if offset.saturating_add(bytes.len()) > data.len() {
                return false;
            }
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

    #[test]
    fn cowfs_binary_import_preserves_destination_and_replays_complete_file() {
        let disk = SharedDisk::new(256 * 1024);
        let namespace = NamespaceId::new(73);
        let fs = CowFileSystem::new_with_device(disk.clone(), false);
        assert!(
            fs.create_or_verify(namespace, "panel.wasm", &vec![3; 256 * 1024])
                .is_err()
        );
        assert!(matches!(
            fs.read_all_for_namespace(namespace, "panel.wasm"),
            Err(Error::NotFound)
        ));
        let bytes = vec![0x80; 512];
        assert_eq!(
            fs.create_or_verify(namespace, "panel.wasm", &bytes),
            Ok(true)
        );
        assert_eq!(
            fs.create_or_verify(namespace, "panel.wasm", b"other"),
            Ok(false)
        );
        let reloaded = CowFileSystem::new_with_device(disk, true);
        assert_eq!(
            reloaded.create_or_verify(namespace, "panel.wasm", &bytes),
            Ok(true)
        );
        assert_eq!(
            reloaded
                .read_all_for_namespace(namespace, "panel.wasm")
                .unwrap(),
            bytes
        );
    }

    #[test]
    fn cowfs_persist_roundtrip() {
        let disk = SharedDisk::new(256 * 1024);
        let fs = CowFileSystem::new_with_device(disk.clone(), false);
        fs.write_all("persist.txt", b"PERSIST").unwrap();
        drop(fs);

        let fs2 = CowFileSystem::new_with_device(disk.clone(), true);
        let data = fs2.read_all("persist.txt").unwrap();
        assert_eq!(data, b"PERSIST");
    }

    #[test]
    fn cowfs_remove_persists() {
        let disk = SharedDisk::new(256 * 1024);
        let fs = CowFileSystem::new_with_device(disk.clone(), false);
        fs.write_all("remove.txt", b"bye").unwrap();
        fs.remove("remove.txt").unwrap();
        drop(fs);

        let fs2 = CowFileSystem::new_with_device(disk, true);
        assert!(matches!(fs2.read_all("remove.txt"), Err(Error::NotFound)));
    }
}
