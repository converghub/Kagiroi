//! One filesystem that several mounts serve: the persistent `/home` of the
//! private workspace and of the programs without one (`persistent_home`).
//! Each mount keeps its own open descriptions; what they hold on to is counted
//! in the filesystem itself.
//!
//! Pages of its files that programs map ([`SharedBackend::lend`]) are kept
//! here, so every mount reads and writes the same bytes. A program changes
//! them without a word to anyone: what differs from the disk is looked for
//! and written when a program asks ([`SharedBackend::write_back`]), and from
//! time to time ([`SharedBackend::settle`]), last after the last program let
//! go of them.
use super::lent_pages::LentPages;
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::ops::Range;
use kagiroi_vfs::{
    AttributeChange, Attributes, Backend, BackendInfo, Create, DirEntry, Error, LinkKind, Match,
    Name, NodeId, PageGrant, Replace, Result, Security, Stream, Timestamp,
};
use spin::Mutex;

const PAGE: usize = 4096;
/// Pages looked through for changes in a second, over all files together.
const LOOKED_THROUGH: usize = 4096;

type Mark = [u64; 2];

/// Tells two contents of a page apart.
fn mark(page: &[u8; PAGE]) -> Mark {
    let mut mark: Mark = [0x9e37_79b9_7f4a_7c15, 0xc2b2_ae3d_27d4_eb4f];
    for word in page.chunks_exact(8) {
        let word = u64::from_le_bytes(word.try_into().unwrap());
        mark[0] = (mark[0] ^ word).wrapping_mul(0xff51_afd7_ed55_8ccd);
        mark[0] ^= mark[0] >> 32;
        mark[1] = (mark[1].rotate_left(27) ^ word).wrapping_mul(0x9fb2_1c65_1e98_df25);
        mark[1] ^= mark[1] >> 29;
    }
    mark
}

/// A file with pages programs have.
struct Lent {
    /// Held on to until the pages are back.
    node: NodeId,
    pages: LentPages,
    /// The pages by their number: what the disk has of each, where that is
    /// known to be what was lent.
    on_disk: Vec<(usize, Option<Mark>)>,
    /// A program may write to them.
    writable: bool,
}

impl Lent {
    /// Pages of `range` were written past the ones who have them.
    fn doubt(&mut self, range: Range<usize>) {
        let first = self
            .on_disk
            .partition_point(|(n, _)| (n + 1) * PAGE <= range.start);
        for (n, mark) in &mut self.on_disk[first..] {
            if *n * PAGE >= range.end {
                break;
            }
            *mark = None;
        }
    }

    /// Writes the pages that differ from what the disk has.
    fn write_back(&mut self, backend: &mut dyn Backend, now: Timestamp) -> Result<()> {
        if !self.writable {
            return Ok(());
        }
        let length = usize::try_from(backend.attributes(self.node)?.size).map_err(|_| Error::Io)?;
        let mut page = [0; PAGE];
        for (n, on_disk) in &mut self.on_disk {
            let at = *n * PAGE;
            if at >= length {
                break;
            }
            // What is written is what was looked at: a change in between is
            // a difference the next time.
            self.pages.load(at, &mut page);
            let seen = mark(&page);
            if *on_disk == Some(seen) {
                continue;
            }
            let end = PAGE.min(length - at);
            backend.write(self.node, Stream::Data, at as u64, &page[..end], now)?;
            *on_disk = Some(seen);
        }
        Ok(())
    }
}

struct Shared {
    backend: Box<dyn Backend + Send>,
    lent: Vec<Lent>,
    /// Pages the next looks may skip, from the last ones having been many.
    rested: usize,
}

impl Shared {
    fn lent(&mut self, node: NodeId) -> Option<&mut Lent> {
        self.lent.iter_mut().find(|lent| lent.node == node)
    }

    /// What programs changed in `node` is the file's before it is asked for
    /// something the lent pages do not answer.
    fn write_back(&mut self, node: NodeId, now: Option<Timestamp>) -> Result<()> {
        let Some(at) = self.lent.iter().position(|lent| lent.node == node) else {
            return Ok(());
        };
        let now = match now {
            Some(now) => now,
            None => self.backend.attributes(node)?.times.modified,
        };
        self.lent[at].write_back(&mut *self.backend, now)
    }
}

#[derive(Clone)]
pub(super) struct SharedBackend(Arc<Mutex<Shared>>, super::watch::Journal);

impl SharedBackend {
    pub(super) fn new(backend: Box<dyn Backend + Send>) -> Self {
        let shared = Shared {
            backend,
            lent: Vec::new(),
            rested: 0,
        };
        Self(Arc::new(Mutex::new(shared)), Default::default())
    }

    /// What the mounts of this filesystem tell inotify, together.
    pub(super) fn journal(&self) -> &super::watch::Journal {
        &self.1
    }

    /// Lends the pages of `range` of the file `node`, which the Kernel knows
    /// as `inode` of `scope` (`lent_pages::scope`), to programs that may
    /// write to them (`writable`) or not. The name it knows the pages by.
    pub(super) fn lend(
        &self,
        node: NodeId,
        (scope, inode): (u64, u64),
        range: Range<usize>,
        writable: bool,
    ) -> core::result::Result<i64, isize> {
        use super::vfs_mount::errno;
        let mut shared = self.0.lock();
        let shared = &mut *shared;
        let length = shared.backend.attributes(node).map_err(errno)?.size;
        let length = usize::try_from(length).map_err(|_| -abi::errno::ENOMEM)?;
        if shared.lent(node).is_none() {
            shared
                .lent
                .try_reserve(1)
                .map_err(|_| -abi::errno::ENOMEM)?;
            let pages = LentPages::new(scope, inode)?;
            shared.backend.retain(node).map_err(errno)?;
            shared.lent.push(Lent {
                node,
                pages,
                on_disk: Vec::new(),
                writable: false,
            });
        }
        let Shared { backend, lent, .. } = shared;
        let lent = lent.iter_mut().find(|lent| lent.node == node);
        let lent = lent.ok_or(-abi::errno::EIO)?;
        let on_disk = &mut lent.on_disk;
        let mapped = lent.pages.map_charged(
            range,
            length,
            |_| Ok(()),
            |at, page| {
                let read = backend
                    .read(node, Stream::Data, at as u64, page)
                    .map_err(errno)?;
                page[read..].fill(0);
                on_disk.try_reserve(1).map_err(|_| -abi::errno::ENOMEM)?;
                let known = (at / PAGE, Some(mark(page)));
                match on_disk.binary_search_by_key(&known.0, |(n, _)| *n) {
                    Ok(old) => on_disk[old] = known,
                    Err(new) => on_disk.insert(new, known),
                }
                Ok(read)
            },
        )?;
        lent.writable |= writable;
        Ok(mapped)
    }

    /// Writes what programs changed in the lent pages of `node`.
    pub(super) fn write_back(&self, node: NodeId, now: Timestamp) -> Result<()> {
        self.0.lock().write_back(node, Some(now))
    }

    /// Asked once a second: takes back the pages no program has any more, and
    /// writes what changed in the others, less often when they are many.
    pub(super) fn settle(&self, now: Timestamp) {
        let mut shared = self.0.lock();
        let shared = &mut *shared;
        let pages: usize = shared.lent.iter().map(|lent| lent.on_disk.len()).sum();
        shared.rested = shared.rested.saturating_add(LOOKED_THROUGH);
        let look = shared.rested >= pages;
        if look {
            shared.rested = 0;
        }
        let backend = &mut *shared.backend;
        shared.lent.retain_mut(|lent| {
            // First that nobody has them, then the last look.
            let back = lent.pages.quiesce().unwrap_or(false);
            if !back && !look {
                return true;
            }
            let written = lent.write_back(backend, now);
            if !back {
                // A disk that failed says so to the next request.
                return true;
            }
            if written.is_err() && lent.pages.resume().is_ok() {
                return true;
            }
            let _ = backend.release(lent.node);
            false
        });
    }

    /// How many files have pages lent.
    #[cfg(test)]
    pub(super) fn lent_files(&self) -> usize {
        self.0.lock().lent.len()
    }

    /// What a program that has the pages of `node` would do.
    #[cfg(test)]
    pub(super) fn poke(&self, node: NodeId, at: usize, bytes: &[u8]) {
        self.0.lock().lent(node).unwrap().pages.poke(at, bytes);
    }
}

impl Backend for SharedBackend {
    fn info(&self) -> BackendInfo {
        self.0.lock().backend.info()
    }
    fn root(&self) -> NodeId {
        self.0.lock().backend.root()
    }
    fn lookup(&mut self, directory: NodeId, name: Name<'_>, how: Match) -> Result<NodeId> {
        self.0.lock().backend.lookup(directory, name, how)
    }
    fn parent(&mut self, directory: NodeId) -> Result<NodeId> {
        self.0.lock().backend.parent(directory)
    }
    fn attributes(&mut self, node: NodeId) -> Result<Attributes> {
        self.0.lock().backend.attributes(node)
    }
    fn set_attributes(
        &mut self,
        node: NodeId,
        change: &AttributeChange,
        now: Timestamp,
    ) -> Result<()> {
        self.0.lock().backend.set_attributes(node, change, now)
    }
    fn create(
        &mut self,
        directory: NodeId,
        name: Name<'_>,
        what: Create<'_>,
        security: &Security,
        now: Timestamp,
    ) -> Result<NodeId> {
        self.0
            .lock()
            .backend
            .create(directory, name, what, security, now)
    }
    fn link(
        &mut self,
        node: NodeId,
        directory: NodeId,
        name: Name<'_>,
        now: Timestamp,
    ) -> Result<()> {
        self.0.lock().backend.link(node, directory, name, now)
    }
    fn remove(&mut self, directory: NodeId, name: Name<'_>, now: Timestamp) -> Result<()> {
        self.0.lock().backend.remove(directory, name, now)
    }
    fn rename(
        &mut self,
        from: (NodeId, Name<'_>),
        to: (NodeId, Name<'_>),
        how: Replace,
        now: Timestamp,
    ) -> Result<()> {
        self.0.lock().backend.rename(from, to, how, now)
    }
    fn read_directory(
        &mut self,
        directory: NodeId,
        entry: &mut dyn FnMut(DirEntry<'_>) -> Result<()>,
    ) -> Result<()> {
        self.0.lock().backend.read_directory(directory, entry)
    }
    fn link_target(&mut self, node: NodeId, target: &mut Vec<u8>) -> Result<LinkKind> {
        self.0.lock().backend.link_target(node, target)
    }
    fn read(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize> {
        let mut shared = self.0.lock();
        let shared = &mut *shared;
        let read = shared.backend.read(node, stream, offset, output)?;
        if matches!(stream, Stream::Data)
            && let Some(lent) = shared.lent(node)
            && let Ok(offset) = usize::try_from(offset)
        {
            lent.pages.load(offset, &mut output[..read]);
        }
        Ok(read)
    }
    fn seek_file_extent(
        &mut self,
        node: NodeId,
        offset: u64,
        want_data: bool,
    ) -> Result<Option<u64>> {
        let mut shared = self.0.lock();
        shared.write_back(node, None)?;
        shared.backend.seek_file_extent(node, offset, want_data)
    }
    fn write(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        data: &[u8],
        now: Timestamp,
    ) -> Result<()> {
        let mut shared = self.0.lock();
        let shared = &mut *shared;
        let lent = matches!(stream, Stream::Data) && shared.lent(node).is_some();
        let old = match lent {
            true => shared.backend.attributes(node)?.size,
            false => 0,
        };
        shared.backend.write(node, stream, offset, data, now)?;
        if lent
            && let Some(lent) = shared.lent(node)
            && let (Ok(old), Ok(offset)) = (usize::try_from(old), usize::try_from(offset))
        {
            lent.doubt(old.min(offset)..offset + data.len());
            if old < offset {
                lent.pages.clear(old..offset);
            }
            lent.pages.store(offset, data);
        }
        Ok(())
    }
    fn resize(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        length: u64,
        now: Timestamp,
    ) -> Result<()> {
        let mut shared = self.0.lock();
        let shared = &mut *shared;
        let lent = matches!(stream, Stream::Data) && shared.lent(node).is_some();
        let old = match lent {
            true => shared.backend.attributes(node)?.size,
            false => 0,
        };
        shared.backend.resize(node, stream, length, now)?;
        if lent
            && let Some(lent) = shared.lent(node)
            && let (Ok(old), Ok(length)) = (usize::try_from(old), usize::try_from(length))
        {
            let changed = old.min(length)..old.max(length);
            lent.doubt(changed.clone());
            lent.pages.clear(changed);
        }
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        self.0.lock().backend.sync()
    }
    fn retain(&mut self, node: NodeId) -> Result<()> {
        self.0.lock().backend.retain(node)
    }
    fn release(&mut self, node: NodeId) -> Result<()> {
        self.0.lock().backend.release(node)
    }
    fn map(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        first: u64,
        pages: u32,
        writable: bool,
        grant: &mut dyn FnMut(PageGrant) -> Result<()>,
    ) -> Result<()> {
        self.0
            .lock()
            .backend
            .map(node, stream, first, pages, writable, grant)
    }
    fn snapshot(&mut self, node: NodeId) -> Result<NodeId> {
        let mut shared = self.0.lock();
        shared.write_back(node, None)?;
        shared.backend.snapshot(node)
    }
    fn control(
        &mut self,
        node: NodeId,
        request: u32,
        input: &[u8],
        output: &mut Vec<u8>,
    ) -> Result<()> {
        self.0.lock().backend.control(node, request, input, output)
    }
}
