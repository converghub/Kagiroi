//! A persistent backend on a page device.
//!
//! File bytes are never overwritten in a page that a committed tree refers to:
//! a change goes to a free page. The tree itself (nodes, names, page maps) is
//! kept in memory; each change is also a record. `sync` appends the records
//! since the last sync to a journal as one transaction and flushes the device.
//! File pages written since the last flush are flushed first, so a transaction
//! can never be durable while a page it refers to is not.
//! When the journal is full the whole tree is written to the inactive one of
//! two checkpoint areas instead. A mount loads the newer valid checkpoint and
//! replays the transactions that follow it; an incomplete one ends the replay.
mod codec;
mod state;
#[cfg(test)]
mod tests;

use crate::{
    backend::Backend,
    caps::{BackendCaps, BackendInfo},
    error::{Error, Result},
    name::{Match, Name, NamePolicy},
    node::{
        AttributeChange, Attributes, Create, DirEntry, LinkKind, NodeId, NodeKind, Posix, Replace,
        Security, Stream, Times, Timestamp,
    },
};
use alloc::{collections::BTreeMap, vec, vec::Vec};
use codec::{DIGEST, Reader, Writer, digest};
use state::{Body, Inode, MAX_TARGET_BYTES, ROOT, Record, State};

pub const PAGE: usize = abi::storage::persistent_pages::PAGE_BYTES;
pub type Page = [u8; PAGE];

/// Pages numbered from zero. A write may be lost, whole, until the next
/// successful flush; after it, every earlier write is durable.
pub trait PageDevice {
    fn pages(&self) -> u32;
    fn read(&mut self, page: u32, output: &mut Page) -> Result<()>;
    fn write(&mut self, page: u32, input: &Page) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}

const SUPER_MAGIC: &[u8; 8] = abi::storage::persistent_pages::MAGIC;
const CHECKPOINT_MAGIC: &[u8; 8] = b"KGPVCKP1";
const JOURNAL_MAGIC: &[u8; 8] = b"KGPVJNL1";
const VERSION: u32 = abi::storage::persistent_pages::VERSION;
const SUPER_PAGES: u32 = 2;
const MIN_DATA_PAGES: u32 = 16;
const JOURNAL_HEADER: usize = 8 + 8 + 8 + 4 + 4 + 4 + 4 + DIGEST + DIGEST;
const JOURNAL_CHUNK: usize = PAGE - JOURNAL_HEADER;
const CHECKPOINT_HEADER: usize = 8 + 8 + 8 + 8 + DIGEST + DIGEST;

/// Where each area lies. Chosen at format time and stored in the superblock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub total_pages: u32,
    pub journal_pages: u32,
    /// Length of each of the two checkpoint areas, header page included.
    pub checkpoint_pages: u32,
}

impl Geometry {
    pub fn for_pages(total_pages: u32) -> Result<Self> {
        let geometry = Self {
            total_pages,
            journal_pages: (total_pages / 64).clamp(16, 2048),
            checkpoint_pages: (total_pages / 128).clamp(8, 16384),
        };
        geometry.valid().then_some(geometry).ok_or(Error::NoSpace)
    }

    fn valid(&self) -> bool {
        self.journal_pages >= 2
            && self.checkpoint_pages >= 2
            && SUPER_PAGES
                .checked_add(self.journal_pages)
                .and_then(|pages| pages.checked_add(self.checkpoint_pages.checked_mul(2)?))
                .and_then(|pages| pages.checked_add(MIN_DATA_PAGES))
                .is_some_and(|needed| needed <= self.total_pages)
    }

    /// First page of the journal, numbered within the volume.
    pub const fn journal_start(&self) -> u32 {
        SUPER_PAGES
    }

    const fn checkpoint_start(&self, second: bool) -> u32 {
        SUPER_PAGES + self.journal_pages + if second { self.checkpoint_pages } else { 0 }
    }

    /// First page file data can occupy.
    pub const fn data_start(&self) -> u32 {
        SUPER_PAGES + self.journal_pages + 2 * self.checkpoint_pages
    }

    fn checkpoint_capacity(&self) -> usize {
        (self.checkpoint_pages as usize - 1) * PAGE
    }
}

struct Bitmap(Vec<u64>);

impl Bitmap {
    fn new(bits: u32) -> Self {
        Self(vec![0; (bits as usize).div_ceil(64)])
    }
    fn get(&self, bit: u32) -> bool {
        self.0[bit as usize / 64] >> (bit % 64) & 1 != 0
    }
    fn set(&mut self, bit: u32, value: bool) {
        let word = &mut self.0[bit as usize / 64];
        if value {
            *word |= 1 << (bit % 64);
        } else {
            *word &= !(1 << (bit % 64));
        }
    }
    fn clear(&mut self) {
        self.0.fill(0);
    }
}

pub struct Volume<D: PageDevice> {
    device: D,
    geometry: Geometry,
    id: [u8; 16],
    state: State,
    /// Encoded records accepted since the last successful sync.
    pending: Vec<u8>,
    /// Pages referred to by the current tree or by the last committed one.
    used: Bitmap,
    /// Pages allocated since the last sync; no committed tree refers to them.
    fresh: Bitmap,
    /// Pages the current tree gave up but the committed tree still needs.
    deferred: Vec<u32>,
    free_pages: u32,
    cursor: u32,
    generation: u64,
    second_active: bool,
    journal_head: u32,
    sequence: u64,
    opens: BTreeMap<u64, u32>,
    /// A file page was written since the last flush.
    unsettled: bool,
    failed: bool,
}

fn superblock(geometry: &Geometry, id: &[u8; 16]) -> Page {
    let mut out = Writer::default();
    out.raw(SUPER_MAGIC);
    out.u32(VERSION);
    out.u32(geometry.total_pages);
    out.u32(geometry.journal_pages);
    out.u32(geometry.checkpoint_pages);
    out.raw(id);
    let sum = digest(&[&out.0]);
    out.raw(&sum);
    let mut page = [0; PAGE];
    page[..out.0.len()].copy_from_slice(&out.0);
    page
}

fn read_superblock(page: &Page, device_pages: u32) -> Option<(Geometry, [u8; 16])> {
    const BODY: usize = 8 + 4 + 4 + 4 + 4 + 16;
    let mut input = Reader::new(&page[..BODY + DIGEST]);
    let magic = input.raw(8).ok()?;
    let version = input.u32().ok()?;
    let geometry = Geometry {
        total_pages: input.u32().ok()?,
        journal_pages: input.u32().ok()?,
        checkpoint_pages: input.u32().ok()?,
    };
    let id: [u8; 16] = input.raw(16).ok()?.try_into().ok()?;
    let sum = input.raw(DIGEST).ok()?;
    (magic == SUPER_MAGIC
        && version == VERSION
        && sum == digest(&[&page[..BODY]])
        && geometry.valid()
        && geometry.total_pages <= device_pages)
        .then_some((geometry, id))
}

struct Checkpoint {
    generation: u64,
    sequence: u64,
    state: State,
}

impl<D: PageDevice> Volume<D> {
    /// Writes an empty volume over the whole device.
    pub fn format(mut device: D, id: [u8; 16], now: Timestamp) -> Result<Self> {
        let geometry = Geometry::for_pages(device.pages())?;
        let block = superblock(&geometry, &id);
        device.write(0, &block)?;
        device.write(1, &block)?;
        // Nothing left by an earlier use may be read as part of this volume.
        let blank = [0; PAGE];
        device.write(geometry.journal_start(), &blank)?;
        device.write(geometry.checkpoint_start(true), &blank)?;
        let mut volume = Self::assemble(
            device,
            geometry,
            id,
            Checkpoint {
                generation: 0,
                sequence: 1,
                state: State::empty(now),
            },
            true,
        )?;
        volume.checkpoint()?;
        Ok(volume)
    }

    pub fn mount(mut device: D) -> Result<Self> {
        let mut page = [0; PAGE];
        let mut found = None;
        for copy in 0..SUPER_PAGES {
            if device.read(copy, &mut page).is_ok()
                && let Some(parsed) = read_superblock(&page, device.pages())
            {
                found = Some(parsed);
                break;
            }
        }
        let (geometry, id) = found.ok_or(Error::Corrupt)?;
        let first = Self::read_checkpoint(&mut device, &geometry, false)?;
        let second = Self::read_checkpoint(&mut device, &geometry, true)?;
        let (checkpoint, second_active) = match (first, second) {
            (Some(a), Some(b)) if b.generation > a.generation => (b, true),
            (Some(a), _) => (a, false),
            (None, Some(b)) => (b, true),
            (None, None) => return Err(Error::Corrupt),
        };
        let mut volume = Self::assemble(device, geometry, id, checkpoint, second_active)?;
        volume.replay()?;
        volume.rebuild_allocation()?;
        // A node whose last name was removed while it was open has no holder now.
        let orphans: Vec<Record> = volume
            .state
            .inodes
            .iter()
            .filter(|(ino, inode)| inode.links == 0 && **ino != ROOT)
            .map(|(ino, _)| Record::Drop { ino: *ino })
            .collect();
        volume.accept(&orphans)?;
        Ok(volume)
    }

    fn assemble(
        device: D,
        geometry: Geometry,
        id: [u8; 16],
        checkpoint: Checkpoint,
        second_active: bool,
    ) -> Result<Self> {
        Ok(Self {
            device,
            geometry,
            id,
            state: checkpoint.state,
            pending: Vec::new(),
            used: Bitmap::new(geometry.total_pages),
            fresh: Bitmap::new(geometry.total_pages),
            deferred: Vec::new(),
            free_pages: geometry.total_pages - geometry.data_start(),
            cursor: geometry.data_start(),
            generation: checkpoint.generation,
            second_active,
            journal_head: 0,
            sequence: checkpoint.sequence,
            opens: BTreeMap::new(),
            unsettled: false,
            failed: false,
        })
    }

    pub fn into_device(self) -> D {
        self.device
    }

    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    pub fn geometry(&self) -> Geometry {
        self.geometry
    }

    fn read_checkpoint(
        device: &mut D,
        geometry: &Geometry,
        second: bool,
    ) -> Result<Option<Checkpoint>> {
        let start = geometry.checkpoint_start(second);
        let mut page = [0; PAGE];
        device.read(start, &mut page)?;
        let mut input = Reader::new(&page[..CHECKPOINT_HEADER]);
        let magic = input.raw(8)?;
        let generation = input.u64()?;
        let sequence = input.u64()?;
        let length = input.u64()?;
        let payload_sum = input.raw(DIGEST)?;
        let header_sum = input.raw(DIGEST)?;
        if magic != CHECKPOINT_MAGIC
            || header_sum != digest(&[&page[..CHECKPOINT_HEADER - DIGEST]])
            || generation == 0
            || length > geometry.checkpoint_capacity() as u64
        {
            return Ok(None);
        }
        let length = length as usize;
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(length.next_multiple_of(PAGE))
            .map_err(|_| Error::NoMemory)?;
        for index in 0..length.div_ceil(PAGE) {
            let mut next = [0; PAGE];
            device.read(start + 1 + index as u32, &mut next)?;
            payload.extend_from_slice(&next);
        }
        payload.truncate(length);
        if payload_sum != digest(&[&payload]) {
            return Ok(None);
        }
        Ok(State::decode(&payload).ok().map(|state| Checkpoint {
            generation,
            sequence,
            state,
        }))
    }

    /// Applies every complete transaction that follows the loaded checkpoint.
    fn replay(&mut self) -> Result<()> {
        let mut page = [0; PAGE];
        loop {
            if self.journal_head >= self.geometry.journal_pages {
                return Ok(());
            }
            let Some((count, total, sum)) =
                self.read_journal_page(self.journal_head, 0, &mut page)?
            else {
                return Ok(());
            };
            if count == 0
                || count > self.geometry.journal_pages - self.journal_head
                || total as usize > count as usize * JOURNAL_CHUNK
                || (total as usize).div_ceil(JOURNAL_CHUNK) != count as usize
            {
                return Ok(());
            }
            let mut payload = Vec::new();
            payload
                .try_reserve_exact(count as usize * JOURNAL_CHUNK)
                .map_err(|_| Error::NoMemory)?;
            payload.extend_from_slice(&page[JOURNAL_HEADER..]);
            for index in 1..count {
                match self.read_journal_page(self.journal_head + index, index, &mut page)? {
                    Some(same) if same == (count, total, sum) => {
                        payload.extend_from_slice(&page[JOURNAL_HEADER..]);
                    }
                    _ => return Ok(()),
                }
            }
            payload.truncate(total as usize);
            if digest(&[&payload]) != sum {
                return Ok(());
            }
            let mut records = Vec::new();
            let mut input = Reader::new(&payload);
            while !input.done() {
                match Record::decode(&mut input) {
                    Ok(record) => records.push(record),
                    Err(_) => return Ok(()),
                }
            }
            // A transaction was applied to a copy first when it was written,
            // so one that carries a valid digest but does not fit is damage.
            let mut released = Vec::new();
            for record in &records {
                self.state.apply(record, &mut released)?;
            }
            self.journal_head += count;
            self.sequence += 1;
        }
    }

    /// The page's transaction fields if it belongs at `index` of the expected
    /// transaction of this checkpoint generation.
    fn read_journal_page(
        &mut self,
        position: u32,
        index: u32,
        page: &mut Page,
    ) -> Result<Option<(u32, u32, [u8; DIGEST])>> {
        self.device
            .read(self.geometry.journal_start() + position, page)?;
        let mut input = Reader::new(&page[..JOURNAL_HEADER]);
        let magic = input.raw(8)?;
        let epoch = input.u64()?;
        let sequence = input.u64()?;
        let stored_index = input.u32()?;
        let count = input.u32()?;
        let total = input.u32()?;
        let length = input.u32()?;
        let sum: [u8; DIGEST] = input.raw(DIGEST)?.try_into().map_err(|_| Error::Corrupt)?;
        let page_sum = input.raw(DIGEST)?;
        let expected_length = (total as usize)
            .saturating_sub(index as usize * JOURNAL_CHUNK)
            .min(JOURNAL_CHUNK);
        Ok((magic == JOURNAL_MAGIC
            && epoch == self.generation
            && sequence == self.sequence
            && stored_index == index
            && length as usize == expected_length
            && page_sum
                == digest(&[
                    &page[..JOURNAL_HEADER - DIGEST],
                    &page[JOURNAL_HEADER..JOURNAL_HEADER + expected_length],
                ]))
        .then_some((count, total, sum)))
    }

    fn rebuild_allocation(&mut self) -> Result<()> {
        self.used.clear();
        self.fresh.clear();
        self.deferred.clear();
        let data = self.geometry.data_start()..self.geometry.total_pages;
        let mut used = 0u32;
        for page in self.state.mapped_pages() {
            if !data.contains(&page) || self.used.get(page) {
                return Err(Error::Corrupt);
            }
            self.used.set(page, true);
            used += 1;
        }
        self.free_pages = data.len() as u32 - used;
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if self.failed { Err(Error::Io) } else { Ok(()) }
    }

    fn fail<T>(&mut self) -> Result<T> {
        self.failed = true;
        Err(Error::Io)
    }

    /// Refuses a change that could make the tree too long for a checkpoint.
    fn admit(&self, records: &[Record]) -> Result<()> {
        self.admit_growth(records.iter().map(Record::growth).sum())
    }

    fn admit_growth(&self, growth: usize) -> Result<()> {
        if self.state.bytes.saturating_add(growth) > self.geometry.checkpoint_capacity() {
            return Err(Error::NoSpace);
        }
        Ok(())
    }

    /// Applies records the caller has already validated against the tree.
    fn accept(&mut self, records: &[Record]) -> Result<()> {
        let mut released = Vec::new();
        let mut encoded = Writer(core::mem::take(&mut self.pending));
        for record in records {
            if self.state.apply(record, &mut released).is_err() {
                self.pending = encoded.0;
                return self.fail();
            }
            record.encode(&mut encoded);
        }
        self.pending = encoded.0;
        for page in released {
            if self.fresh.get(page) {
                self.fresh.set(page, false);
                self.used.set(page, false);
                self.free_pages += 1;
            } else {
                self.deferred.push(page);
            }
        }
        Ok(())
    }

    fn allocate(&mut self) -> Result<u32> {
        if self.free_pages == 0 {
            return Err(Error::NoSpace);
        }
        let start = self.geometry.data_start();
        let span = self.geometry.total_pages - start;
        for step in 0..span {
            let page = start + (self.cursor - start + step) % span;
            if !self.used.get(page) {
                self.used.set(page, true);
                self.fresh.set(page, true);
                self.free_pages -= 1;
                self.cursor = start + (page - start + 1) % span;
                return Ok(page);
            }
        }
        Err(Error::NoSpace)
    }

    fn write_checkpoint_area(&mut self, payload: &[u8]) -> Result<()> {
        let start = self.geometry.checkpoint_start(!self.second_active);
        for (index, chunk) in payload.chunks(PAGE).enumerate() {
            let mut page = [0; PAGE];
            page[..chunk.len()].copy_from_slice(chunk);
            self.device.write(start + 1 + index as u32, &page)?;
        }
        let mut header = Writer::default();
        header.raw(CHECKPOINT_MAGIC);
        header.u64(self.generation + 1);
        header.u64(self.sequence);
        header.u64(payload.len() as u64);
        header.raw(&digest(&[payload]));
        let sum = digest(&[&header.0]);
        header.raw(&sum);
        let mut page = [0; PAGE];
        page[..header.0.len()].copy_from_slice(&header.0);
        // The header is the last write: without it the area is not a checkpoint.
        self.device.write(start, &page)?;
        self.device.flush()
    }

    /// File pages become durable before anything that refers to them is written.
    fn settle(&mut self) -> Result<()> {
        if self.unsettled {
            if self.device.flush().is_err() {
                return self.fail();
            }
            self.unsettled = false;
        }
        Ok(())
    }

    /// Stores the whole current tree and starts an empty journal.
    fn checkpoint(&mut self) -> Result<()> {
        let mut payload = Writer::default();
        self.state.encode(&mut payload);
        if payload.0.len() > self.geometry.checkpoint_capacity() {
            return Err(Error::NoSpace);
        }
        self.settle()?;
        if self.write_checkpoint_area(&payload.0).is_err() {
            return self.fail();
        }
        self.generation += 1;
        self.second_active = !self.second_active;
        self.journal_head = 0;
        self.committed();
        Ok(())
    }

    fn write_transaction(&mut self, count: u32) -> Result<()> {
        let total = self.pending.len() as u32;
        let sum = digest(&[&self.pending]);
        for index in 0..count {
            let chunk_start = index as usize * JOURNAL_CHUNK;
            let chunk =
                &self.pending[chunk_start..(chunk_start + JOURNAL_CHUNK).min(self.pending.len())];
            let mut header = Writer::default();
            header.raw(JOURNAL_MAGIC);
            header.u64(self.generation);
            header.u64(self.sequence);
            header.u32(index);
            header.u32(count);
            header.u32(total);
            header.u32(chunk.len() as u32);
            header.raw(&sum);
            let page_sum = digest(&[&header.0, chunk]);
            header.raw(&page_sum);
            let mut page = [0; PAGE];
            page[..JOURNAL_HEADER].copy_from_slice(&header.0);
            page[JOURNAL_HEADER..JOURNAL_HEADER + chunk.len()].copy_from_slice(chunk);
            self.device.write(
                self.geometry.journal_start() + self.journal_head + index,
                &page,
            )?;
        }
        self.device.flush()
    }

    /// The pages only the previous committed tree needed are free again.
    fn committed(&mut self) {
        self.pending.clear();
        for page in core::mem::take(&mut self.deferred) {
            self.used.set(page, false);
            self.free_pages += 1;
        }
        self.fresh.clear();
    }

    fn file(&self, node: NodeId, stream: Stream<'_>) -> Result<(u64, &[u32])> {
        if stream != Stream::Data {
            return Err(Error::NotSupported);
        }
        match &self.state.inode(node.0)?.body {
            Body::File { size, map } => Ok((*size, map)),
            Body::Directory(_) => Err(Error::IsDirectory),
            _ => Err(Error::InvalidArgument),
        }
    }

    fn header(&self, ino: u64, change: impl FnOnce(&mut Inode)) -> Result<Record> {
        let mut inode = self.state.inode(ino)?.clone_header();
        change(&mut inode);
        Ok(Record::Inode {
            ino,
            kind: inode.kind,
            posix: inode.posix,
            times: inode.times,
            links: inode.links,
        })
    }

    /// Records that take one name away from `ino`, already looked up.
    fn unlink(&self, ino: u64, now: Timestamp, records: &mut Vec<Record>) -> Result<()> {
        let inode = self.state.inode(ino)?;
        let links = if inode.kind == NodeKind::Directory {
            0
        } else {
            inode.links.saturating_sub(1)
        };
        if links == 0 && !self.opens.contains_key(&ino) {
            records.push(Record::Drop { ino });
        } else {
            records.push(self.header(ino, |inode| {
                inode.links = links;
                inode.times.changed = now;
            })?);
        }
        Ok(())
    }

    fn touched(&self, directory: u64, now: Timestamp) -> Result<Record> {
        self.header(directory, |inode| {
            inode.times.modified = now;
            inode.times.changed = now;
        })
    }

    /// Stores `page` for map entry `current` of a file: in place when no
    /// committed tree can see that page, otherwise in a newly allocated one.
    fn store(&mut self, current: u32, page: &Page) -> Result<Option<u32>> {
        let (target, moved) = if current != 0 && self.fresh.get(current) {
            (current, None)
        } else {
            let fresh = self.allocate()?;
            (fresh, Some(fresh))
        };
        if self.device.write(target, page).is_err() {
            return self.fail();
        }
        self.unsettled = true;
        Ok(moved)
    }

    fn load(&mut self, page: u32, output: &mut Page) -> Result<()> {
        if page == 0 {
            output.fill(0);
            return Ok(());
        }
        if self.device.read(page, output).is_err() {
            return self.fail();
        }
        Ok(())
    }
}

impl Inode {
    fn clone_header(&self) -> Inode {
        Inode {
            kind: self.kind,
            posix: self.posix,
            times: self.times,
            links: self.links,
            body: Body::Special,
        }
    }
}

fn map_records(ino: u64, changes: &[(u32, u32)], records: &mut Vec<Record>) {
    let mut run: Option<(u32, Vec<u32>)> = None;
    for (index, page) in changes {
        match &mut run {
            Some((start, pages)) if *start + pages.len() as u32 == *index => pages.push(*page),
            _ => {
                if let Some((index, pages)) = run.take() {
                    records.push(Record::MapSet { ino, index, pages });
                }
                run = Some((*index, vec![*page]));
            }
        }
    }
    if let Some((index, pages)) = run {
        records.push(Record::MapSet { ino, index, pages });
    }
}

impl<D: PageDevice> Backend for Volume<D> {
    fn info(&self) -> BackendInfo {
        let data_pages = self.geometry.total_pages - self.geometry.data_start();
        BackendInfo {
            caps: BackendCaps::PERSISTENT
                .union(BackendCaps::DURABLE_SYNC)
                .union(BackendCaps::HARD_LINKS)
                .union(BackendCaps::LINKS)
                .union(BackendCaps::ATOMIC_RENAME)
                .union(BackendCaps::POSIX_SECURITY)
                .union(BackendCaps::SPARSE)
                .union(BackendCaps::STABLE_NODES)
                .union(BackendCaps::SPECIAL_NODES),
            names: NamePolicy::BYTES,
            time_granularity_ns: 1,
            total_bytes: data_pages as u64 * PAGE as u64,
            free_bytes: self.free_pages as u64 * PAGE as u64,
        }
    }

    fn root(&self) -> NodeId {
        NodeId(ROOT)
    }

    fn lookup(&mut self, directory: NodeId, name: Name<'_>, how: Match) -> Result<NodeId> {
        if how != Match::Exact {
            return Err(Error::NotSupported);
        }
        self.state
            .directory(directory.0)?
            .get(name.bytes())
            .map(|ino| NodeId(*ino))
            .ok_or(Error::NotFound)
    }

    fn parent(&mut self, directory: NodeId) -> Result<NodeId> {
        self.state.directory(directory.0)?;
        Ok(NodeId(
            self.state
                .parents
                .get(&directory.0)
                .copied()
                .unwrap_or(ROOT),
        ))
    }

    fn attributes(&mut self, node: NodeId) -> Result<Attributes> {
        let inode = self.state.inode(node.0)?;
        Ok(Attributes {
            kind: inode.kind,
            size: match &inode.body {
                Body::File { size, .. } => *size,
                Body::Link(_, bytes) => bytes.len() as u64,
                Body::Directory(_) | Body::Special => 0,
            },
            links: inode.links,
            times: inode.times,
            security: Security {
                posix: Some(inode.posix),
                acl: None,
            },
            device: None,
        })
    }

    fn set_attributes(
        &mut self,
        node: NodeId,
        change: &AttributeChange,
        now: Timestamp,
    ) -> Result<()> {
        self.check()?;
        if change.acl.is_some() {
            return Err(Error::NotSupported);
        }
        if change.posix.is_some_and(|posix| posix.mode & !0o7777 != 0) {
            return Err(Error::InvalidArgument);
        }
        let record = self.header(node.0, |inode| {
            if let Some(posix) = change.posix {
                inode.posix = posix;
            }
            if let Some(time) = change.accessed {
                inode.times.accessed = time;
            }
            if let Some(time) = change.modified {
                inode.times.modified = time;
            }
            if let Some(time) = change.created {
                inode.times.created = time;
            }
            inode.times.changed = now;
        })?;
        self.accept(&[record])
    }

    fn create(
        &mut self,
        directory: NodeId,
        name: Name<'_>,
        what: Create<'_>,
        security: &Security,
        now: Timestamp,
    ) -> Result<NodeId> {
        self.check()?;
        if self
            .state
            .directory(directory.0)?
            .contains_key(name.bytes())
        {
            return Err(Error::Exists);
        }
        if security.acl.is_some() {
            return Err(Error::NotSupported);
        }
        let posix = security.posix.unwrap_or(Posix {
            uid: 0,
            gid: 0,
            mode: if what == Create::Directory {
                0o755
            } else {
                0o644
            },
        });
        if posix.mode & !0o7777 != 0 {
            return Err(Error::InvalidArgument);
        }
        let ino = self.state.next;
        if ino == u64::MAX {
            return Err(Error::NoSpace);
        }
        let kind = match what {
            Create::File => NodeKind::File,
            Create::Directory => NodeKind::Directory,
            Create::Fifo => NodeKind::Fifo,
            Create::Socket => NodeKind::Socket,
            Create::Link(..) => NodeKind::Link,
            Create::Device(_) => return Err(Error::NotSupported),
        };
        let mut records = vec![Record::Inode {
            ino,
            kind,
            posix,
            times: Times {
                accessed: now,
                modified: now,
                changed: now,
                created: now,
            },
            links: 1,
        }];
        if let Create::Link(link, target) = what {
            if target.len() > MAX_TARGET_BYTES {
                return Err(Error::NameTooLong);
            }
            records.push(Record::Target {
                ino,
                kind: link,
                bytes: target.to_vec(),
            });
        }
        records.push(Record::DirSet {
            dir: directory.0,
            name: name.bytes().to_vec(),
            ino,
        });
        records.push(self.touched(directory.0, now)?);
        self.admit(&records)?;
        self.accept(&records)?;
        Ok(NodeId(ino))
    }

    fn link(
        &mut self,
        node: NodeId,
        directory: NodeId,
        name: Name<'_>,
        now: Timestamp,
    ) -> Result<()> {
        self.check()?;
        let inode = self.state.inode(node.0)?;
        if inode.kind == NodeKind::Directory || inode.links == 0 {
            return Err(Error::InvalidArgument);
        }
        if inode.links == u32::MAX {
            return Err(Error::TooManyLinks);
        }
        if self
            .state
            .directory(directory.0)?
            .contains_key(name.bytes())
        {
            return Err(Error::Exists);
        }
        let records = [
            self.header(node.0, |inode| {
                inode.links += 1;
                inode.times.changed = now;
            })?,
            Record::DirSet {
                dir: directory.0,
                name: name.bytes().to_vec(),
                ino: node.0,
            },
            self.touched(directory.0, now)?,
        ];
        self.admit(&records)?;
        self.accept(&records)
    }

    fn remove(&mut self, directory: NodeId, name: Name<'_>, now: Timestamp) -> Result<()> {
        self.check()?;
        let ino = *self
            .state
            .directory(directory.0)?
            .get(name.bytes())
            .ok_or(Error::NotFound)?;
        if let Body::Directory(entries) = &self.state.inode(ino)?.body
            && !entries.is_empty()
        {
            return Err(Error::NotEmpty);
        }
        let mut records = vec![Record::DirRemove {
            dir: directory.0,
            name: name.bytes().to_vec(),
        }];
        self.unlink(ino, now, &mut records)?;
        records.push(self.touched(directory.0, now)?);
        self.accept(&records)
    }

    fn rename(
        &mut self,
        from: (NodeId, Name<'_>),
        to: (NodeId, Name<'_>),
        how: Replace,
        now: Timestamp,
    ) -> Result<()> {
        self.check()?;
        let source = *self
            .state
            .directory(from.0.0)?
            .get(from.1.bytes())
            .ok_or(Error::NotFound)?;
        let target = self.state.directory(to.0.0)?.get(to.1.bytes()).copied();
        if target == Some(source) {
            // Keep the backend's exact self-name no-op. A distinct existing
            // name still collides for Never even when it names the same node.
            if how == Replace::Never && (from.0 != to.0 || from.1.bytes() != to.1.bytes()) {
                return Err(Error::Exists);
            }
            return Ok(());
        }
        let source_is_directory = self.state.inode(source)?.kind == NodeKind::Directory;
        if source_is_directory {
            // A directory cannot become its own descendant.
            let mut ancestor = to.0.0;
            loop {
                if ancestor == source {
                    return Err(Error::InvalidArgument);
                }
                match self.state.parents.get(&ancestor) {
                    Some(parent) => ancestor = *parent,
                    None => break,
                }
            }
        }
        let mut records = Vec::new();
        if let Some(target) = target {
            if how == Replace::Never {
                return Err(Error::Exists);
            }
            match (&self.state.inode(target)?.body, source_is_directory) {
                (Body::Directory(entries), true) if entries.is_empty() => {}
                (Body::Directory(_), true) => return Err(Error::NotEmpty),
                (Body::Directory(_), false) => return Err(Error::IsDirectory),
                (_, true) => return Err(Error::NotDirectory),
                (_, false) => {}
            }
            records.push(Record::DirRemove {
                dir: to.0.0,
                name: to.1.bytes().to_vec(),
            });
            self.unlink(target, now, &mut records)?;
        }
        records.push(Record::DirRemove {
            dir: from.0.0,
            name: from.1.bytes().to_vec(),
        });
        records.push(Record::DirSet {
            dir: to.0.0,
            name: to.1.bytes().to_vec(),
            ino: source,
        });
        records.push(self.header(source, |inode| inode.times.changed = now)?);
        records.push(self.touched(from.0.0, now)?);
        if to.0 != from.0 {
            records.push(self.touched(to.0.0, now)?);
        }
        self.admit(&records)?;
        self.accept(&records)
    }

    fn read_directory(
        &mut self,
        directory: NodeId,
        entry: &mut dyn FnMut(DirEntry<'_>) -> Result<()>,
    ) -> Result<()> {
        for (name, ino) in self.state.directory(directory.0)? {
            entry(DirEntry {
                name,
                node: NodeId(*ino),
                kind: self.state.inode(*ino)?.kind,
            })?;
        }
        Ok(())
    }

    fn link_target(&mut self, node: NodeId, target: &mut Vec<u8>) -> Result<LinkKind> {
        match &self.state.inode(node.0)?.body {
            Body::Link(kind, bytes) => {
                target.clear();
                target.extend_from_slice(bytes);
                Ok(*kind)
            }
            _ => Err(Error::InvalidArgument),
        }
    }

    fn read(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize> {
        self.check()?;
        let (size, _) = self.file(node, stream)?;
        let count = size.saturating_sub(offset).min(output.len() as u64) as usize;
        let mut done = 0;
        let mut page = [0; PAGE];
        while done < count {
            let at = offset + done as u64;
            let index = (at / PAGE as u64) as usize;
            let within = (at % PAGE as u64) as usize;
            let part = (PAGE - within).min(count - done);
            let (_, map) = self.file(node, stream)?;
            let stored = map.get(index).copied().unwrap_or(0);
            self.load(stored, &mut page)?;
            output[done..done + part].copy_from_slice(&page[within..within + part]);
            done += part;
        }
        Ok(count)
    }

    fn seek_file_extent(
        &mut self,
        node: NodeId,
        offset: u64,
        want_data: bool,
    ) -> Result<Option<u64>> {
        let (size, map) = self.file(node, Stream::Data)?;
        if offset >= size {
            return Ok(None);
        }
        // Only the logical presence of a stored page is relevant. This query
        // returns no device page identifier and changes no allocation.
        let first = usize::try_from(offset / PAGE as u64).map_err(|_| Error::InvalidArgument)?;
        let pages = map.get(first..).unwrap_or_default();
        if let Some(delta) = pages.iter().position(|&page| (page != 0) == want_data) {
            let position = if delta == 0 {
                offset
            } else {
                ((first + delta) as u64).saturating_mul(PAGE as u64)
            };
            if position < size {
                return Ok(Some(position));
            }
        }
        // A file can end with unwritten logical pages beyond its map.
        Ok(if want_data {
            None
        } else {
            Some(offset.max((map.len() as u64).saturating_mul(PAGE as u64).min(size)))
        })
    }

    fn write(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        data: &[u8],
        now: Timestamp,
    ) -> Result<()> {
        self.check()?;
        let (size, map) = self.file(node, stream)?;
        if data.is_empty() {
            return Ok(());
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(Error::NoSpace)?;
        let first = offset / PAGE as u64;
        let last = (end - 1) / PAGE as u64;
        if last >= u32::MAX as u64 {
            return Err(Error::NoSpace);
        }
        // Decide everything that can be refused before the device is touched.
        let existing: Vec<u32> = (first..=last)
            .map(|index| map.get(index as usize).copied().unwrap_or(0))
            .collect();
        let needed = existing
            .iter()
            .filter(|page| **page == 0 || !self.fresh.get(**page))
            .count();
        if needed > self.free_pages as usize {
            return Err(Error::NoSpace);
        }
        let growth = (last as usize + 1).saturating_sub(map.len());
        self.admit_growth(4 * growth)?;

        let mut changes = Vec::new();
        let mut page = [0; PAGE];
        let mut done = 0;
        for (step, current) in existing.into_iter().enumerate() {
            let at = offset + done as u64;
            let within = (at % PAGE as u64) as usize;
            let part = (PAGE - within).min(data.len() - done);
            if part == PAGE {
                page.copy_from_slice(&data[done..done + PAGE]);
            } else {
                self.load(current, &mut page)?;
                page[within..within + part].copy_from_slice(&data[done..done + part]);
            }
            if let Some(moved) = self.store(current, &page)? {
                changes.push((first as u32 + step as u32, moved));
            }
            done += part;
        }
        let mut records = Vec::new();
        map_records(node.0, &changes, &mut records);
        if end > size {
            records.push(Record::Size {
                ino: node.0,
                size: end,
            });
        }
        records.push(self.touched(node.0, now)?);
        self.accept(&records)
    }

    fn resize(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        length: u64,
        now: Timestamp,
    ) -> Result<()> {
        self.check()?;
        let (size, map) = self.file(node, stream)?;
        if length == size {
            return Ok(());
        }
        let mut records = Vec::new();
        if length < size {
            let keep = length.div_ceil(PAGE as u64);
            let within = (length % PAGE as u64) as usize;
            // Bytes past the end must read as zero if the file grows again.
            let tail = if within != 0 {
                map.get(keep as usize - 1).copied().unwrap_or(0)
            } else {
                0
            };
            if (keep as usize) < map.len() {
                records.push(Record::MapTrim {
                    ino: node.0,
                    len: keep as u32,
                });
            }
            if tail != 0 {
                if !self.fresh.get(tail) && self.free_pages == 0 {
                    return Err(Error::NoSpace);
                }
                let mut page = [0; PAGE];
                self.load(tail, &mut page)?;
                page[within..].fill(0);
                if let Some(moved) = self.store(tail, &page)? {
                    records.push(Record::MapSet {
                        ino: node.0,
                        index: keep as u32 - 1,
                        pages: vec![moved],
                    });
                }
            }
        }
        records.push(Record::Size {
            ino: node.0,
            size: length,
        });
        records.push(self.touched(node.0, now)?);
        self.accept(&records)
    }

    fn sync(&mut self) -> Result<()> {
        self.check()?;
        if self.pending.is_empty() {
            return Ok(());
        }
        let count = self.pending.len().div_ceil(JOURNAL_CHUNK) as u32;
        if count > self.geometry.journal_pages - self.journal_head {
            return self.checkpoint();
        }
        self.settle()?;
        if self.write_transaction(count).is_err() {
            return self.fail();
        }
        self.journal_head += count;
        self.sequence += 1;
        self.committed();
        Ok(())
    }

    fn retain(&mut self, node: NodeId) -> Result<()> {
        self.state.inode(node.0)?;
        *self.opens.entry(node.0).or_insert(0) += 1;
        Ok(())
    }

    fn release(&mut self, node: NodeId) -> Result<()> {
        let count = self.opens.get_mut(&node.0).ok_or(Error::InvalidArgument)?;
        *count -= 1;
        if *count != 0 {
            return Ok(());
        }
        self.opens.remove(&node.0);
        if self.state.inode(node.0)?.links == 0 && !self.failed {
            return self.accept(&[Record::Drop { ino: node.0 }]);
        }
        Ok(())
    }
}

/// A device in memory, for a backend that need not outlive its mount.
pub struct RamDevice(Vec<Page>);

impl RamDevice {
    pub fn new(pages: u32) -> Self {
        Self(vec![[0; PAGE]; pages as usize])
    }
}

impl PageDevice for RamDevice {
    fn pages(&self) -> u32 {
        self.0.len() as u32
    }
    fn read(&mut self, page: u32, output: &mut Page) -> Result<()> {
        *output = *self.0.get(page as usize).ok_or(Error::Io)?;
        Ok(())
    }
    fn write(&mut self, page: u32, input: &Page) -> Result<()> {
        *self.0.get_mut(page as usize).ok_or(Error::Io)? = *input;
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
