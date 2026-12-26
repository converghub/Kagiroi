//! File data for one private mount. Frozen disk files pin immutable pages.
//! Offsets passed to the device are relative to its exclusive generation.
use super::shared_file::SharedFile;
use abi::{
    errno::{EACCES, EINVAL, ENOMEM, ENOSPC, EOPNOTSUPP},
    storage::workspace_image as img,
};
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use spin::Mutex;

pub const PAGE_BYTES: usize = abi::linux_workspace::IO_CHUNK;
pub type Page = [u8; PAGE_BYTES];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadSource {
    File,
    Input,
}

/// One already allocated private device extent. Its owner fences outstanding I/O
/// before returning from an error or making the extent available to another task.
pub trait WorkspaceDevice: Send + Sync {
    fn read(&self, slot: u32, output: &mut Page) -> Result<(), isize>;
    fn write(&self, slot: u32, input: &Page) -> Result<(), isize>;
    fn write_window_pages(&self) -> usize {
        1
    }
    fn write_pages(&self, first: u32, input: &[u8]) -> Result<(), isize> {
        if input.is_empty() || input.len() % PAGE_BYTES != 0 {
            return Err(-EINVAL);
        }
        for (index, chunk) in input.chunks_exact(PAGE_BYTES).enumerate() {
            let slot = first
                .checked_add(u32::try_from(index).map_err(|_| -EINVAL)?)
                .ok_or(-EINVAL)?;
            self.write(slot, chunk.try_into().map_err(|_| -EINVAL)?)?;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), isize>;
    /// The last acknowledged barrier belongs to the same live exclusive mount.
    fn permits_flush_reuse(&self) -> bool {
        false
    }
    fn permits_input_references(&self) -> bool {
        false
    }
    fn input_bytes(&self) -> usize {
        0
    }
    fn boot_parent(&self) -> Result<Option<[u8; 73]>, isize> {
        Ok(None)
    }
    fn read_input(&self, _page: u32, _target: &mut Page) -> Result<(), isize> {
        Err(-EOPNOTSUPP)
    }
    /// Number of pages the bound transport can fetch in one request.
    fn read_window_pages(&self) -> usize {
        1
    }
    fn read_pages(&self, source: ReadSource, first: u32, output: &mut [u8]) -> Result<(), isize> {
        if output.is_empty() || output.len() % PAGE_BYTES != 0 {
            return Err(-EINVAL);
        }
        for (index, chunk) in output.chunks_exact_mut(PAGE_BYTES).enumerate() {
            let slot = first
                .checked_add(u32::try_from(index).map_err(|_| -EINVAL)?)
                .ok_or(-EINVAL)?;
            let page = chunk.try_into().map_err(|_| -EINVAL)?;
            match source {
                ReadSource::File => self.read(slot, page)?,
                ReadSource::Input => self.read_input(slot, page)?,
            }
        }
        Ok(())
    }
    fn publish(&self, _op: u32, _arg: u32, _map: Option<&Page>) -> Result<(), isize> {
        Err(-EOPNOTSUPP)
    }
}

struct Allocation {
    occupied: Vec<u64>,
    next: usize,
}

pub struct WorkspaceVolume {
    device: Arc<dyn WorkspaceDevice>,
    slots: usize,
    allocation: Mutex<Allocation>,
    flushed: Mutex<bool>,
    sequential_read: Mutex<SequentialRead>,
    read_runs: Mutex<Vec<Option<ReadRun>>>,
    mapped_files: Mutex<Vec<MappedFileRead>>,
    partial_reads: Mutex<Vec<PartialPage>>,
}

impl WorkspaceVolume {
    fn cache_mapping(&self, entry: MappedFileRead) {
        let mut cache = self.mapped_files.lock();
        if cache.try_reserve(1).is_ok() {
            let available = MAPPED_FILE_CACHE_BYTES.saturating_sub(entry.cost());
            let mut used = 0;
            let keep = cache
                .iter()
                .take(MAPPED_FILE_CACHE_ENTRIES - 1)
                .take_while(|other| {
                    used += other.cost();
                    used <= available
                })
                .count();
            cache.truncate(keep);
            cache.insert(0, entry);
        }
    }

    pub fn new(device: Arc<dyn WorkspaceDevice>, slots: u32) -> Result<Arc<Self>, isize> {
        if slots == 0 {
            return Err(-EINVAL);
        }
        let slots = slots as usize;
        let words = slots.div_ceil(64);
        let mut occupied = Vec::new();
        occupied.try_reserve_exact(words).map_err(|_| -ENOMEM)?;
        occupied.resize(words, 0);
        Ok(Arc::new(Self {
            device,
            slots,
            allocation: Mutex::new(Allocation { occupied, next: 0 }),
            flushed: Mutex::new(false),
            sequential_read: Mutex::new(SequentialRead::default()),
            read_runs: Mutex::new(Vec::new()),
            mapped_files: Mutex::new(Vec::new()),
            partial_reads: Mutex::new(Vec::new()),
        }))
    }

    #[cfg(test)]
    pub(super) fn allocation_count_for_test(&self) -> u32 {
        self.allocation
            .lock()
            .occupied
            .iter()
            .map(|word| word.count_ones())
            .sum()
    }

    pub(super) fn boot_parent(&self) -> Result<Option<[u8; 73]>, isize> {
        self.device.boot_parent()
    }
    pub(super) fn input_len(&self) -> usize {
        self.device.input_bytes()
    }
    pub(super) fn sync(&self, on_close: bool) -> Result<(), isize> {
        let mut flushed = self.flushed.lock();
        // Only a close on this live generation may reuse a completed flush.
        // An explicit fsync must still observe the current device result.
        if on_close && *flushed && self.device.permits_flush_reuse() {
            return Ok(());
        }
        *flushed = false;
        self.device.flush()?;
        *flushed = true;
        Ok(())
    }

    fn device_write(
        &self,
        write: impl FnOnce(&dyn WorkspaceDevice) -> Result<(), isize>,
    ) -> Result<(), isize> {
        // A flush can overlap device I/O. Mark both ends so a flush which
        // precedes completion cannot cover the completed or uncertain write.
        *self.flushed.lock() = false;
        let result = write(self.device.as_ref());
        *self.flushed.lock() = false;
        result
    }

    fn remember_read_run(&self, slot: u32, run: ReadRun) {
        let mut cache = self.read_runs.lock();
        if cache.is_empty() {
            if cache.try_reserve_exact(READ_RUNS).is_err() {
                return;
            }
            cache.resize_with(READ_RUNS, || None);
        }
        let line = slot as usize / abi::storage::workspace_pages::READ_WINDOW_PAGES % READ_RUNS;
        cache[line] = Some(run);
    }

    fn copy_cached(&self, stored: &Arc<StoredPage>, offset: usize, out: &mut [u8]) -> bool {
        let mut cache = self.partial_reads.lock();
        let slot = stored.slot as usize;
        for (base, lines) in [
            (PARTIAL_PAGE_LINES, SMALL_FILE_LINES),
            (0, PARTIAL_PAGE_LINES),
        ] {
            let pair = PartialPage::ways(base, lines, slot);
            for (way, &index) in pair.iter().enumerate() {
                let Some(entry) = cache.get(index) else {
                    continue;
                };
                if entry.page.as_ptr() != Arc::as_ptr(stored) {
                    continue;
                }
                if !out.is_empty() {
                    let Some(bytes) = entry.bytes.get(offset..offset + out.len()) else {
                        continue;
                    };
                    out.copy_from_slice(bytes);
                }
                cache[index].recent = true;
                cache[pair[1 - way]].recent = false;
                return true;
            }
        }
        false
    }

    /// Replace the cache line only after the device has acknowledged these bytes.
    fn remember_partial(&self, stored: &Arc<StoredPage>, bytes: &[u8]) {
        let mut cache = self.partial_reads.lock();
        // A scan of full pages must not evict the source manifests and Cargo
        // fingerprints. The short class has its own fixed payload budget.
        let (base, lines) = if bytes.len() <= SMALL_FILE_BYTES {
            (PARTIAL_PAGE_LINES, SMALL_FILE_LINES)
        } else {
            (0, PARTIAL_PAGE_LINES)
        };
        let required = base + lines;
        if cache.len() < required {
            let additional = required - cache.len();
            if cache.try_reserve_exact(additional).is_err() {
                return;
            }
            cache.resize_with(required, PartialPage::default);
        }
        let pair = PartialPage::ways(base, lines, stored.slot as usize);
        let way = pair
            .iter()
            .position(|&i| cache[i].page.as_ptr() == Arc::as_ptr(stored))
            .or_else(|| pair.iter().position(|&i| cache[i].page.strong_count() == 0))
            .unwrap_or(usize::from(cache[pair[0]].recent));
        let index = pair[way];
        let entry = &mut cache[index];
        if bytes.len() > entry.bytes.len()
            && entry
                .bytes
                .try_reserve_exact(bytes.len() - entry.bytes.len())
                .is_err()
        {
            return;
        }
        entry.bytes.clear();
        entry.bytes.extend_from_slice(bytes);
        entry.page = Arc::downgrade(stored);
        entry.recent = true;
        cache[pair[1 - way]].recent = false;
    }

    fn reserve_slot(self: &Arc<Self>) -> Result<Arc<StoredPage>, isize> {
        let slot = {
            let mut a = self.allocation.lock();
            let words = a.occupied.len();
            let slot = (0..words)
                .find_map(|step| {
                    let i = (a.next + step) % words;
                    let bit = (!a.occupied[i]).trailing_zeros() as usize;
                    let slot = 64 * i + bit;
                    (bit < 64 && slot < self.slots).then_some(slot)
                })
                .ok_or(-ENOSPC)?;
            a.occupied[slot / 64] |= 1u64 << (slot % 64);
            a.next = slot / 64;
            slot as u32
        };
        Ok(Arc::new(StoredPage {
            volume: self.clone(),
            slot,
        }))
    }

    fn store_full_pages(
        self: &Arc<Self>,
        bytes: &[u8],
        file_page: usize,
        changed: &mut Vec<(usize, Arc<StoredPage>)>,
    ) -> Result<(), isize> {
        let pages = bytes.as_chunks::<PAGE_BYTES>().0;
        // Trim zero padding at the edges without splitting the device write.
        // An all-zero window still performs one ordinary acknowledged write:
        // a closed, sealed or failing device must never report a successful write.
        const ZERO: Page = [0; PAGE_BYTES];
        let data = match pages.iter().position(|page| page != &ZERO) {
            Some(start) => {
                let end = pages.iter().rposition(|page| page != &ZERO).unwrap() + 1;
                let first = if start >= 2 { start } else { 0 };
                let last = if pages.len() - end >= 2 {
                    end
                } else {
                    pages.len()
                };
                first..last
            }
            None => 0..1,
        };
        let bytes = &bytes[data.start * PAGE_BYTES..data.end * PAGE_BYTES];
        let first = changed.len();
        for index in data {
            changed.push((file_page + index, self.reserve_slot()?));
        }
        let slots = &changed[first..];
        let mut page = 0;
        while page < slots.len() {
            let start = slots[page].1.slot;
            let run = slots[page..]
                .iter()
                .enumerate()
                .take_while(|(index, next)| start.checked_add(*index as u32) == Some(next.1.slot))
                .count();
            self.device_write(|device| {
                device.write_pages(start, &bytes[page * PAGE_BYTES..(page + run) * PAGE_BYTES])
            })?;
            page += run;
        }
        Ok(())
    }
}

// A single bounded window belongs to this volume generation. Weak references
// distinguish reused physical slots without retaining the slots or the mount.
#[derive(Default)]
struct SequentialRead {
    next_slot: Option<u32>,
    run: ReadRun,
}

#[derive(Default)]
struct ReadRun {
    first_slot: u32,
    pages: Vec<Weak<StoredPage>>,
    bytes: Vec<u8>,
}

impl ReadRun {
    fn copy_range(&self, first: u32, views: &[Option<PageView>], output: &mut [u8]) -> bool {
        let Some(index) = first.checked_sub(self.first_slot).map(|n| n as usize) else {
            return false;
        };
        let Some(keys) = self
            .pages
            .get(index..)
            .and_then(|rest| rest.get(..views.len()))
        else {
            return false;
        };
        if !keys.iter().zip(views).all(|(key, view)| {
            view.as_ref().is_some_and(|v| {
                v.valid == PAGE_BYTES
                    && v.page
                        .stored()
                        .is_some_and(|p| key.as_ptr() == Arc::as_ptr(p))
            })
        }) {
            return false;
        }
        let start = index * PAGE_BYTES;
        output.copy_from_slice(&self.bytes[start..start + output.len()]);
        true
    }
}

// The device already owns the authoritative bytes. Keep at most 4 MiB of
// successful reads per volume, allocated on demand. A weak identity holds no
// physical slot after its final file view is dropped.
const READ_RUNS: usize = 64;

// Partial-page reads share these bounded lines across the volume. Only
// successful reads populate them. A truncated view may reuse a longer prefix.
const PARTIAL_PAGE_LINES: usize = 64;
const SMALL_FILE_BYTES: usize = 1024;
const SMALL_FILE_LINES: usize = 512;

#[derive(Default)]
struct PartialPage {
    page: Weak<StoredPage>,
    bytes: Vec<u8>,
    recent: bool,
}

impl PartialPage {
    /// Keep the original direct index as the preferred way. Only conflicting
    /// live slots compete for the two lines of this set.
    fn ways(base: usize, lines: usize, slot: usize) -> [usize; 2] {
        let primary = slot % lines;
        [base + primary, base + (primary ^ (lines / 2))]
    }
}

impl ReadRun {
    fn from_read(first_slot: u32, views: &[Option<PageView>], data: &[u8]) -> Option<Self> {
        let mut pages = Vec::new();
        pages.try_reserve_exact(views.len()).ok()?;
        for view in views {
            pages.push(Arc::downgrade(view.as_ref()?.page.stored()?));
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(data.len()).ok()?;
        bytes.extend_from_slice(data);
        Some(Self {
            first_slot,
            pages,
            bytes,
        })
    }
}

// A volume can hold several hot linker inputs. Their full logical page
// identities survive renames and hard links, and change on writes or truncation.
const MAPPED_FILE_CACHE_BYTES: usize = 16 << 20;
const MAPPED_FILE_CACHE_ENTRIES: usize = 8;

type MappingPageKey = Option<(Weak<StoredPage>, usize)>;

struct MappedFileRead {
    pages: Vec<MappingPageKey>,
    bytes: Vec<u8>,
}

/// An ordinary reply owns these immutable bytes until the kernel finishes
/// copying them. The cache keeps only weak references to the source slots.
pub(in crate::server) struct MappedFileReply {
    bytes: Vec<u8>,
    retention: Option<(Arc<WorkspaceVolume>, Vec<MappingPageKey>)>,
}

impl MappedFileReply {
    #[cfg(test)]
    pub(in crate::server) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(in crate::server) fn with_bytes<T>(self, use_bytes: impl FnOnce(&[u8]) -> T) -> T {
        let value = use_bytes(&self.bytes);
        if let Some((volume, pages)) = self.retention {
            volume.cache_mapping(MappedFileRead {
                pages,
                bytes: self.bytes,
            });
        }
        value
    }
}

impl MappedFileRead {
    fn page_keys(file: &DiskFile, len: usize) -> Option<Vec<MappingPageKey>> {
        let count = len.div_ceil(PAGE_BYTES);
        let mut pages = Vec::new();
        pages.try_reserve_exact(count).ok()?;
        for i in 0..count {
            let page = match file.pages.get(i).and_then(Option::as_ref) {
                None => None,
                Some(view) => Some((Arc::downgrade(view.page.stored()?), view.valid)),
            };
            pages.push(page);
        }
        Some(pages)
    }

    fn capture(file: &DiskFile, bytes: &[u8]) -> Option<Self> {
        let pages = Self::page_keys(file, bytes.len())?;
        let mut retained = Vec::new();
        retained.try_reserve_exact(bytes.len()).ok()?;
        retained.extend_from_slice(bytes);
        Some(Self {
            pages,
            bytes: retained,
        })
    }

    fn matches(&self, file: &DiskFile) -> bool {
        self.bytes.len() == file.len
            && self.pages.iter().enumerate().all(|(index, old)| {
                match (old, file.pages.get(index).and_then(Option::as_ref)) {
                    (None, None) => true,
                    (Some((key, valid)), Some(view)) => {
                        view.valid == *valid
                            && view
                                .page
                                .stored()
                                .is_some_and(|p| key.as_ptr() == Arc::as_ptr(p))
                    }
                    _ => false,
                }
            })
    }

    fn cost(&self) -> usize {
        self.bytes.capacity()
            + self.pages.capacity() * core::mem::size_of::<Option<(Weak<StoredPage>, usize)>>()
    }
}

struct StoredPage {
    volume: Arc<WorkspaceVolume>,
    slot: u32,
}

impl Drop for StoredPage {
    fn drop(&mut self) {
        let slot = self.slot as usize;
        self.volume.allocation.lock().occupied[slot / 64] &= !(1u64 << (slot % 64));
    }
}

pub(super) enum FileData {
    Shared(SharedFile),
    Input(Arc<WorkspaceVolume>),
    BootParent([u8; 73]),
    Resident(Vec<u8>),
    Stored(DiskFile),
}

pub(super) struct DiskFile {
    published: bool,
    volume: Arc<WorkspaceVolume>,
    len: usize,
    pages: Vec<Option<PageView>>,
}

#[derive(Clone)]
enum PageBacking {
    Stored(Arc<StoredPage>),
    Input(u32),
}

impl PageBacking {
    fn slot(&self) -> u32 {
        match self {
            Self::Stored(p) => p.slot,
            Self::Input(p) => img::INPUT_PAGE | p,
        }
    }
    fn stored(&self) -> Option<&Arc<StoredPage>> {
        match self {
            Self::Stored(p) => Some(p),
            Self::Input(_) => None,
        }
    }
}

#[derive(Clone)]
struct PageView {
    page: PageBacking,
    valid: usize,
}

impl DiskFile {
    fn consecutive_full_pages(&self, index: usize, limit: usize) -> Option<(u32, usize)> {
        let pages = self.pages.get(index..)?;
        let first = pages.first()?.as_ref()?.page.slot();
        let count = pages
            .iter()
            .take(limit)
            .enumerate()
            .take_while(|(i, entry)| {
                entry.as_ref().is_some_and(|view| {
                    view.valid == PAGE_BYTES
                        && first.checked_add(*i as u32) == Some(view.page.slot())
                })
            })
            .count();
        (count >= 2).then_some((first, count))
    }

    fn read_full_run(
        &self,
        index: usize,
        first: u32,
        count: usize,
        output: &mut [u8],
    ) -> Result<(), isize> {
        if count == 0 || count.checked_mul(PAGE_BYTES) != Some(output.len()) {
            return Err(-EINVAL);
        }
        let device = &self.volume.device;
        if first & img::INPUT_PAGE != 0 {
            return device.read_pages(ReadSource::Input, first ^ img::INPUT_PAGE, output);
        }
        // A legacy, closed, stale or busy channel always takes its ordinary
        // checked I/O path. Only the live negotiated window admits reuse.
        if count > device.read_window_pages() {
            return device.read_pages(ReadSource::File, first, output);
        }
        const LINE: usize = abi::storage::workspace_pages::READ_WINDOW_PAGES;
        const GROUPS: usize = abi::storage::workspace_pages::BULK_READ_WINDOW_PAGES / LINE;
        if count > GROUPS * LINE {
            return Err(-EINVAL);
        }
        let views = &self.pages[index..index + count];
        // Keep the existing four-MiB cache and its immutable 16-page owners.
        // Only consecutive misses share a device transfer.
        let mut hits = [false; GROUPS];
        let groups = count.div_ceil(LINE);
        {
            let cache = self.volume.read_runs.lock();
            for (group, target) in output.chunks_mut(LINE * PAGE_BYTES).enumerate() {
                let pos = group * LINE;
                let slot = first.checked_add(pos as u32).ok_or(-EINVAL)?;
                let end = (pos + LINE).min(count);
                let line = slot as usize / LINE % READ_RUNS;
                hits[group] = [line, (line + READ_RUNS - 1) % READ_RUNS]
                    .into_iter()
                    .any(|key| {
                        cache
                            .get(key)
                            .and_then(Option::as_ref)
                            .is_some_and(|run| run.copy_range(slot, &views[pos..end], target))
                    });
            }
        }
        let mut group = 0;
        while group < groups {
            if hits[group] {
                group += 1;
                continue;
            }
            let start = group * LINE;
            let missing = hits[group..groups].iter().take_while(|&&hit| !hit).count();
            group += missing;
            let end = (group * LINE).min(count);
            let slot = first.checked_add(start as u32).ok_or(-EINVAL)?;
            let bytes = &mut output[start * PAGE_BYTES..end * PAGE_BYTES];
            device.read_pages(ReadSource::File, slot, bytes)?;
            for (n, chunk) in bytes.chunks(LINE * PAGE_BYTES).enumerate() {
                let pos = start + n * LINE;
                let page = first.checked_add(pos as u32).ok_or(-EINVAL)?;
                let stop = (pos + LINE).min(end);
                if let Some(run) = ReadRun::from_read(page, &views[pos..stop], chunk) {
                    self.volume.remember_read_run(page, run);
                }
            }
        }
        Ok(())
    }

    fn read_page(&self, index: usize, target: &mut Page) -> Result<(), isize> {
        match self.pages.get(index).and_then(Option::as_ref) {
            Some(view) => {
                match &view.page {
                    PageBacking::Stored(p) => self.volume.device.read(p.slot, target)?,
                    PageBacking::Input(index) => self.volume.device.read_input(*index, target)?,
                }
                target[view.valid..].fill(0);
                Ok(())
            }
            None => {
                target.fill(0);
                Ok(())
            }
        }
    }

    /// Hot aligned reads can revisit the same immutable page without forming a
    /// sequential run. Reuse its verified bytes; a reused device slot alone
    /// never identifies a page.
    fn read_aligned_page(&self, index: usize, target: &mut Page) -> Result<(), isize> {
        if self.volume.device.read_window_pages() > 1
            && let Some(view) = self.pages.get(index).and_then(Option::as_ref)
            && view.valid == PAGE_BYTES
            && let Some(stored) = view.page.stored()
        {
            if !self.volume.copy_cached(stored, 0, target) {
                self.volume.device.read(stored.slot, target)?;
                self.volume.remember_partial(stored, target);
            }
            return Ok(());
        }
        self.read_page(index, target)
    }

    fn read_fragment(&self, index: usize, offset: usize, output: &mut [u8]) -> Result<(), isize> {
        let Some(view) = self.pages.get(index).and_then(Option::as_ref) else {
            output.fill(0);
            return Ok(());
        };
        let valid = output.len().min(view.valid.saturating_sub(offset));
        let mut page = [0; PAGE_BYTES];
        let Some(stored) = view
            .page
            .stored()
            .filter(|_| self.volume.device.read_window_pages() > 1)
        else {
            self.read_page(index, &mut page)?;
            output.copy_from_slice(&page[offset..offset + output.len()]);
            return Ok(());
        };
        if self
            .volume
            .copy_cached(stored, offset, &mut output[..valid])
        {
            output[valid..].fill(0);
            return Ok(());
        }
        self.volume.device.read(stored.slot, &mut page)?;
        output[..valid].copy_from_slice(&page[offset..offset + valid]);
        output[valid..].fill(0);

        let visible = view.valid.min(self.len.saturating_sub(index * PAGE_BYTES));
        self.volume.remember_partial(stored, &page[..visible]);
        Ok(())
    }

    // Short sequential reads, including the two-page buffers used by tooling,
    // can share one verified disk request. An isolated read keeps its original size.
    fn try_stream_read(&self, index: usize, pages: usize, output: &mut [u8]) -> bool {
        let window = self
            .volume
            .device
            .read_window_pages()
            .min(abi::storage::workspace_pages::READ_WINDOW_PAGES);
        if pages >= window {
            return false;
        }
        let Some(views) = self.pages.get(index..).and_then(|v| v.get(..pages)) else {
            return false;
        };
        let Some(first_view) = views[0].as_ref().filter(|v| v.valid == PAGE_BYTES) else {
            return false;
        };
        let Some(first) = first_view.page.stored().map(|p| p.slot) else {
            return false;
        };
        {
            let mut cache = self.volume.sequential_read.lock();
            let sequential = cache.next_slot == Some(first);
            cache.next_slot = first.checked_add(pages as u32);
            if cache.run.copy_range(first, views, output) {
                return true;
            }
            if !sequential {
                return false;
            }
        }
        let remaining = (self.len / PAGE_BYTES).saturating_sub(index);
        let Some((first, count)) = self.consecutive_full_pages(index, window.min(remaining)) else {
            return false;
        };
        if count <= pages {
            return false;
        }
        let mut bytes = Vec::new();
        let mut pages = Vec::new();
        if bytes.try_reserve_exact(count * PAGE_BYTES).is_err()
            || pages.try_reserve_exact(count).is_err()
        {
            return false;
        }
        bytes.resize(count * PAGE_BYTES, 0);
        // A failed speculative neighbour cannot turn an otherwise readable
        // requested page into an error. The device fences the completed I/O.
        if self
            .volume
            .device
            .read_pages(ReadSource::File, first, &mut bytes)
            .is_err()
        {
            return false;
        }
        pages.extend(
            self.pages[index..index + count]
                .iter()
                .flatten()
                .filter_map(|view| view.page.stored().map(Arc::downgrade)),
        );
        output.copy_from_slice(&bytes[..output.len()]);
        let mut cache = self.volume.sequential_read.lock();
        cache.run = ReadRun {
            first_slot: first,
            pages,
            bytes,
        };
        true
    }

    fn punched_page(
        &self,
        index: usize,
        start: usize,
        end: usize,
    ) -> Result<Option<PageView>, isize> {
        let Some(view) = self.pages[index].as_ref() else {
            return Ok(None);
        };
        let valid = view.valid.min(self.len.saturating_sub(index * PAGE_BYTES));
        if start >= valid {
            return Ok(Some(view.clone()));
        }
        if end >= valid {
            return Ok((start > 0).then(|| PageView {
                page: view.page.clone(),
                valid: start,
            }));
        }
        let mut bytes = [0; PAGE_BYTES];
        self.read_page(index, &mut bytes)?;
        bytes[start..end].fill(0);
        let page = self.volume.reserve_slot()?;
        self.volume
            .device_write(|device| device.write(page.slot, &bytes))?;
        Ok(Some(PageView {
            page: PageBacking::Stored(page),
            valid,
        }))
    }

    /// A short write only needs the previously visible bytes outside its range.
    /// New pages, holes and unused tails start at zero.
    fn prepare_partial_write(
        &self,
        index: usize,
        start: usize,
        size: usize,
        page: &mut Page,
    ) -> Result<(), isize> {
        let Some(view) = self.pages.get(index).and_then(Option::as_ref) else {
            page.fill(0);
            return Ok(());
        };
        let keep = view.valid.min(self.len.saturating_sub(index * PAGE_BYTES));
        if keep == 0 || (start == 0 && size >= keep) {
            page.fill(0);
            return Ok(());
        }
        if let Some(stored) = view.page.stored()
            && self.volume.device.read_window_pages() > 1
            && self.volume.copy_cached(stored, 0, &mut page[..keep])
        {
            page[keep..].fill(0);
            return Ok(());
        }
        self.read_page(index, page)
    }

    fn write_page(
        &self,
        index: usize,
        start: usize,
        input: &[u8],
        new_len: usize,
    ) -> Result<Arc<StoredPage>, isize> {
        let mut scratch;
        let data = if let Ok(full) = <&Page>::try_from(input) {
            full
        } else {
            scratch = [0; PAGE_BYTES];
            self.prepare_partial_write(index, start, input.len(), &mut scratch)?;
            scratch[start..start + input.len()].copy_from_slice(input);
            &scratch
        };
        let stored = self.volume.reserve_slot()?;
        self.volume
            .device_write(|device| device.write(stored.slot, data))?;
        if new_len <= PAGE_BYTES && self.volume.device.read_window_pages() > 1 {
            self.volume.remember_partial(&stored, &data[..new_len]);
        }
        Ok(stored)
    }

    fn write(&mut self, offset: usize, input: &[u8], end: usize) -> Result<(), isize> {
        if self.published {
            return Err(-EACCES);
        }
        let first = offset / PAGE_BYTES;
        let count = end.div_ceil(PAGE_BYTES);
        self.pages
            .try_reserve(count.saturating_sub(self.pages.len()))
            .map_err(|_| -ENOMEM)?;
        if count == first + 1 && !input.is_empty() {
            let page = self.write_page(first, offset % PAGE_BYTES, input, self.len.max(end))?;
            if self.pages.len() < count {
                self.pages.resize_with(count, || None);
            }
            self.pages[first] = Some(PageView {
                page: PageBacking::Stored(page),
                valid: PAGE_BYTES,
            });
            self.len = self.len.max(end);
            return Ok(());
        }
        let mut changed = Vec::new();
        changed
            .try_reserve_exact(count - first)
            .map_err(|_| -ENOMEM)?;
        let mut pos = offset;
        let window = self
            .volume
            .device
            .write_window_pages()
            .min(abi::storage::workspace_pages::WRITE_WINDOW_PAGES);
        while pos < end {
            let start = pos % PAGE_BYTES;
            let whole = ((end - pos) / PAGE_BYTES).min(window);
            if start == 0 && whole >= 2 {
                let bytes = whole * PAGE_BYTES;
                self.volume.store_full_pages(
                    &input[pos - offset..pos - offset + bytes],
                    pos / PAGE_BYTES,
                    &mut changed,
                )?;
                pos += bytes;
                continue;
            }
            let n = (end - pos).min(PAGE_BYTES - start);
            let data = &input[pos - offset..pos - offset + n];
            let index = pos / PAGE_BYTES;
            let stored = self.write_page(index, start, data, self.len.max(end))?;
            changed.push((index, stored));
            pos += n;
        }
        // Publish only after every replacement is ready. An I/O failure drops
        // unpublished slots and leaves the old view and EOF intact.
        if count > self.pages.len() {
            self.pages.resize_with(count, || None);
        }
        let mut written = changed.into_iter().peekable();
        for (index, entry) in self.pages[first..count].iter_mut().enumerate() {
            *entry = written
                .next_if(|(at, _)| *at == first + index)
                .map(|(_, page)| PageView {
                    page: PageBacking::Stored(page),
                    valid: PAGE_BYTES,
                });
        }
        self.len = self.len.max(end);
        Ok(())
    }

    fn resize(&mut self, length: usize) -> Result<(), isize> {
        if self.published {
            return Err(-EACCES);
        }
        if length < self.len {
            let i = length / PAGE_BYTES;
            let keep = length % PAGE_BYTES;
            if keep != 0
                && let Some(Some(view)) = self.pages.get_mut(i)
            {
                view.valid = view.valid.min(keep);
            }
            self.pages.truncate(length.div_ceil(PAGE_BYTES));
        }
        self.len = length;
        Ok(())
    }
}

impl FileData {
    pub(super) fn shared_map(
        &mut self,
        scope: u64,
        inode: u64,
        range: core::ops::Range<usize>,
        writable: bool,
        mut reserve: impl FnMut([usize; 2]) -> Result<(), isize>,
    ) -> Result<i64, isize> {
        if writable && self.read_only() {
            return Err(-EACCES);
        }
        if !matches!(self, Self::Shared(_)) {
            reserve([super::block(size_of::<Self>()); 2])?;
            SharedFile::promote(self, scope, inode)?;
        }
        let Self::Shared(file) = self else {
            unreachable!()
        };
        file.map(range, reserve)
    }
    pub(super) fn has_shared_pages(&self) -> bool {
        matches!(self, Self::Shared(_))
    }
    pub(super) fn sync_shared_pages(&mut self) -> Result<(), isize> {
        if let Self::Shared(file) = self {
            if let Some(storage) = file.writeback(false)? {
                *self = storage;
            }
        }
        Ok(())
    }

    /// The lent pages are the file's again when no program has them.
    pub(super) fn take_back_pages(&mut self) {
        if let Self::Shared(file) = self
            && let Ok(Some(storage)) = file.writeback(true)
        {
            *self = storage;
        }
    }

    pub(super) fn new(volume: Option<&Arc<WorkspaceVolume>>) -> Self {
        match volume {
            Some(volume) => Self::Stored(DiskFile {
                published: false,
                volume: volume.clone(),
                len: 0,
                pages: Vec::new(),
            }),
            None => Self::Resident(Vec::new()),
        }
    }

    pub(super) fn read_only(&self) -> bool {
        if let Self::Shared(file) = self {
            return file.storage.read_only();
        }
        matches!(
            self,
            Self::Input(_)
                | Self::BootParent(_)
                | Self::Stored(DiskFile {
                    published: true,
                    ..
                })
        )
    }
    pub(super) fn charged(&self) -> usize {
        if let Self::Shared(file) = self {
            return file.storage.charged();
        }
        if matches!(self, Self::Input(_) | Self::BootParent(_)) {
            0
        } else {
            self.len()
        }
    }

    /// Bytes of the server's heap a file kept in memory takes, with the
    /// records of what programs mapped of it.
    pub(super) fn held(&self) -> usize {
        match self {
            Self::Resident(bytes) => super::block(bytes.capacity()),
            Self::Shared(file) => file.held(),
            _ => 0,
        }
    }

    /// The length a file kept in memory may have without another block.
    pub(super) fn capacity(&self) -> usize {
        match self {
            Self::Resident(bytes) => bytes.capacity(),
            Self::Shared(file) => file.storage.capacity(),
            _ => usize::MAX,
        }
    }

    pub(super) fn grow(&mut self, capacity: usize) -> Result<(), isize> {
        match self {
            Self::Resident(bytes) => bytes
                .try_reserve_exact(capacity.saturating_sub(bytes.len()))
                .map_err(|_| -ENOSPC),
            Self::Shared(file) => file.storage.grow(capacity),
            _ => Ok(()),
        }
    }

    pub(super) fn publish(&mut self) -> Result<(), isize> {
        if let Self::Shared(file) = self {
            *self = file.writeback(true)?.ok_or(-abi::errno::EBUSY)?;
        }
        let Self::Stored(file) = self else {
            return Err(-EOPNOTSUPP);
        };
        // Linux close also syncs a workspace file. A repeated sync of this
        // sealed inode acknowledges the original commit without changing it.
        if file.published {
            return Ok(());
        }
        if file.len == 0 || file.len as u64 > img::ARTIFACT_MAX {
            return Err(-EINVAL);
        }
        let size = file.len as u32;
        let publish = |op, arg, map: Option<&Page>| {
            file.volume
                .device_write(|device| device.publish(op, arg, map))
        };
        publish(img::BEGIN, size, None)?;
        let count = file.len.div_ceil(PAGE_BYTES);
        for start in (0..count).step_by(img::MAP_ENTRIES) {
            let mut packet = [0u8; PAGE_BYTES];
            for (offset, dst) in packet.chunks_exact_mut(8).take(count - start).enumerate() {
                let entry = match file.pages.get(start + offset).and_then(Option::as_ref) {
                    Some(view) => img::Entry {
                        slot: view.page.slot(),
                        valid: view.valid as u16,
                    },
                    None => img::Entry {
                        slot: img::HOLE,
                        valid: 0,
                    },
                };
                dst.copy_from_slice(&entry.encode());
            }
            publish(img::MAP, (start / img::MAP_ENTRIES) as u32, Some(&packet))?;
        }
        publish(img::SEAL, size, None)?;
        file.published = true;
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Input(volume) => volume.input_len(),
            Self::BootParent(body) => {
                if &body[..8] == b"KGBP0001" {
                    72
                } else {
                    73
                }
            }
            Self::Resident(bytes) => bytes.len(),
            Self::Stored(file) => file.len,
            Self::Shared(file) => file.storage.len(),
        }
    }

    pub(super) fn punch_hole(&mut self, start: usize, length: usize) -> Result<(), isize> {
        if self.read_only() {
            return Err(-EACCES);
        }
        let end = start.checked_add(length).ok_or(-EINVAL)?.min(self.len());
        if start >= end {
            return Ok(());
        }
        match self {
            Self::Shared(file) => return file.punch(start, length),
            Self::Resident(bytes) => bytes[start..end].fill(0),
            Self::Stored(file) => {
                let end = end.min(file.pages.len() * PAGE_BYTES);
                if start >= end {
                    return Ok(());
                }
                let first = start / PAGE_BYTES;
                let last = (end - 1) / PAGE_BYTES;
                let stop = (end - 1) % PAGE_BYTES + 1;
                if first == last {
                    file.pages[first] = file.punched_page(first, start % PAGE_BYTES, stop)?;
                } else {
                    // Allocate any replacement edges before retiring visible data.
                    let head = file.punched_page(first, start % PAGE_BYTES, PAGE_BYTES)?;
                    let tail = file.punched_page(last, 0, stop)?;
                    file.pages[first] = head;
                    file.pages[first + 1..last].fill(None);
                    file.pages[last] = tail;
                }
            }
            _ => return Err(-EACCES),
        }
        Ok(())
    }

    /// A stored page has data even if its bytes happen to be zero. Unallocated
    /// pages are holes, including the implicit suffix after the final stored page.
    pub(super) fn seek_extent(&self, offset: usize, want_data: bool) -> Result<usize, isize> {
        let len = self.len();
        if offset >= len {
            return Err(-abi::errno::ENXIO);
        }
        let Self::Stored(file) = self else {
            return Ok(if want_data { offset } else { len });
        };
        let first = offset / PAGE_BYTES;
        let pages = file.pages.get(first..).unwrap_or_default();
        if let Some(delta) = pages.iter().position(|view| view.is_some() == want_data) {
            return Ok(if delta == 0 {
                offset
            } else {
                (first + delta) * PAGE_BYTES
            });
        }
        if want_data {
            Err(-abi::errno::ENXIO)
        } else {
            Ok(offset.max((file.pages.len() * PAGE_BYTES).min(len)))
        }
    }

    /// The caller holds this inode once and has bounded the source, quota,
    /// and destination. Freeze only the source pages covered by this request.
    pub(super) fn copy_disjoint_within(
        &mut self,
        from: usize,
        to: usize,
        count: usize,
    ) -> Result<usize, isize> {
        let source_end = from.checked_add(count).ok_or(-EINVAL)?;
        let end = to.checked_add(count).ok_or(-ENOSPC)?;
        if source_end > self.len() || from.abs_diff(to) < count {
            return Err(-EINVAL);
        }
        if count == 0 {
            return Ok(0);
        }
        if self.has_shared_pages() {
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(count).map_err(|_| -ENOMEM)?;
            bytes.resize(count, 0);
            if self.read(from, &mut bytes)? != count {
                return Err(-EINVAL);
            }
            self.write(to, &bytes, end)?;
            return Ok(count);
        }
        match self {
            Self::Resident(bytes) => {
                if end > bytes.len() {
                    bytes
                        .try_reserve_exact(end - bytes.len())
                        .map_err(|_| -ENOMEM)?;
                    bytes.resize(end, 0);
                }
                bytes.copy_within(from..source_end, to);
                Ok(count)
            }
            Self::Stored(file) if !file.published => {
                let first = from / PAGE_BYTES;
                let last = source_end.div_ceil(PAGE_BYTES).min(file.pages.len());
                let covered = file.pages.get(first..last).unwrap_or_default();
                let mut pages = Vec::new();
                pages
                    .try_reserve_exact(covered.len())
                    .map_err(|_| -ENOMEM)?;
                pages.extend_from_slice(covered);
                let offset = from % PAGE_BYTES;
                let snapshot = Self::Stored(DiskFile {
                    published: false,
                    volume: file.volume.clone(),
                    len: offset + count,
                    pages,
                });
                self.copy_from(&snapshot, offset, to, count)
            }
            _ => Err(-EACCES),
        }
    }

    /// Each stored slot is immutable until its last strong owner is released.
    /// Reuse whole slots, preserving the untouched bytes of any boundary page.
    /// That write observes the live device's writable state, including sealing.
    pub(super) fn copy_from(
        &mut self,
        source: &Self,
        from: usize,
        to: usize,
        count: usize,
    ) -> Result<usize, isize> {
        if self.read_only() {
            return Err(-EACCES);
        }
        if let Self::Stored(dst) = &mut *self
            && match source {
                Self::Stored(src) => Arc::ptr_eq(&src.volume, &dst.volume),
                Self::Input(volume) => {
                    Arc::ptr_eq(volume, &dst.volume)
                        && volume.device.permits_input_references()
                        && from
                            .checked_add(count)
                            .is_some_and(|end| end <= volume.input_len())
                }
                _ => false,
            }
            && to % PAGE_BYTES == from % PAGE_BYTES
            && count > PAGE_BYTES
        {
            let end = to.checked_add(count).ok_or(-ENOSPC)?;
            let first = to / PAGE_BYTES;
            let last = (end - 1) / PAGE_BYTES;
            let source_first = from / PAGE_BYTES;
            dst.pages
                .try_reserve((last + 1).saturating_sub(dst.pages.len()))
                .map_err(|_| -ENOMEM)?;
            // Prepare both edges before touching the live vector. A failed
            // second write drops the first temporary slot and every old view survives.
            let make_edge = |index: usize, start: usize, stop: usize| -> Result<PageView, isize> {
                let source_index = source_first + (index - first);
                let mut bytes = [0; PAGE_BYTES];
                match source {
                    Self::Stored(src) => src.read_page(source_index, &mut bytes)?,
                    Self::Input(volume) => {
                        volume.device.read_input(source_index as u32, &mut bytes)?
                    }
                    _ => unreachable!(),
                }
                let old_valid = dst.len.saturating_sub(index * PAGE_BYTES).min(PAGE_BYTES);
                if start > 0 || stop < old_valid {
                    let mut old = [0; PAGE_BYTES];
                    dst.prepare_partial_write(index, start, stop - start, &mut old)?;
                    bytes[..start].copy_from_slice(&old[..start]);
                    bytes[stop..].copy_from_slice(&old[stop..]);
                } else {
                    bytes[stop..].fill(0);
                }
                let page = dst.volume.reserve_slot()?;
                dst.volume.device_write(|d| d.write(page.slot, &bytes))?;
                Ok(PageView {
                    page: PageBacking::Stored(page),
                    valid: old_valid.max(stop),
                })
            };
            let head_offset = to % PAGE_BYTES;
            let head = if head_offset != 0 {
                Some(make_edge(first, head_offset, PAGE_BYTES)?)
            } else {
                None
            };
            // Materializing the last page also checks that the volume still accepts writes.
            let tail = make_edge(last, 0, (end - 1) % PAGE_BYTES + 1)?;
            if dst.pages.len() <= last {
                dst.pages.resize_with(last + 1, || None);
            }
            let interior = first + usize::from(head.is_some());
            if let Some(head) = head {
                dst.pages[first] = Some(head);
            }
            for index in interior..last {
                let page = source_first + (index - first);
                dst.pages[index] = match source {
                    Self::Stored(src) => src.pages.get(page).cloned().flatten(),
                    Self::Input(_) => Some(PageView {
                        page: PageBacking::Input(page as u32),
                        valid: PAGE_BYTES,
                    }),
                    _ => unreachable!(),
                };
            }
            dst.pages[last] = Some(tail);
            dst.len = dst.len.max(end);
            return Ok(count);
        }

        // Existing bytes outside the request must survive unaligned overwrites.
        let size = count.min(abi::linux_workspace::FILE_WRITE_WINDOW);
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| -ENOMEM)?;
        bytes.resize(size, 0);
        let amount = source.read(from, &mut bytes)?;
        if amount != size {
            return Err(-abi::errno::EIO);
        }
        self.write(to, &bytes, to + size)?;
        Ok(size)
    }

    pub(super) fn resize(&mut self, length: usize) -> Result<(), isize> {
        match self {
            Self::Input(_) | Self::BootParent(_) => Err(-EACCES),
            Self::Resident(bytes) => {
                bytes
                    .try_reserve_exact(length.saturating_sub(bytes.len()))
                    .map_err(|_| -ENOMEM)?;
                bytes.resize(length, 0);
                // A block mostly unused goes back, where a smaller one is had.
                if length == 0 {
                    *bytes = Vec::new();
                } else if length < bytes.capacity() / 2 {
                    let mut less = Vec::new();
                    if less.try_reserve_exact(length).is_ok() {
                        less.extend_from_slice(bytes);
                        *bytes = less;
                    }
                }
                Ok(())
            }
            Self::Stored(file) => file.resize(length),
            Self::Shared(file) => file.resize(length),
        }
    }

    pub(super) fn write(&mut self, offset: usize, input: &[u8], end: usize) -> Result<(), isize> {
        match self {
            Self::Input(_) | Self::BootParent(_) => Err(-EACCES),
            Self::Resident(bytes) => {
                if end > bytes.len() {
                    let growth = end - bytes.len();
                    bytes
                        .try_reserve(growth)
                        .or_else(|_| bytes.try_reserve_exact(growth))
                        .map_err(|_| -ENOMEM)?;
                    bytes.resize(end, 0);
                }
                bytes[offset..end].copy_from_slice(input);
                Ok(())
            }
            Self::Stored(file) => file.write(offset, input, end),
            Self::Shared(file) => file.write(offset, input, end),
        }
    }

    fn mapping_cache_source(&self, offset: usize, len: usize) -> Option<&DiskFile> {
        let Self::Stored(file) = self else {
            return None;
        };
        (offset == 0
            && len == file.len
            && (256 * 1024..=8 * 1024 * 1024).contains(&len)
            && file.volume.device.read_window_pages() > 1)
            .then_some(file)
    }

    fn take_cached_mapping(file: &DiskFile) -> Option<MappedFileReply> {
        let mut cache = file.volume.mapped_files.lock();
        let pos = cache.iter().position(|entry| entry.matches(file))?;
        let MappedFileRead { pages, bytes } = cache.remove(pos);
        Some(MappedFileReply {
            bytes,
            retention: Some((file.volume.clone(), pages)),
        })
    }

    /// The projection's cached snapshot reply (stage 5c-4: kept for the
    /// cache's own tests; a mapping's private copy is the libOS's reads).
    #[cfg(test)]
    pub(super) fn mapping_reply(
        &self,
        offset: usize,
        len: usize,
    ) -> Result<Option<MappedFileReply>, isize> {
        let Some(file) = self.mapping_cache_source(offset, len) else {
            return Ok(None);
        };
        if let Some(cached) = Self::take_cached_mapping(file) {
            return Ok(Some(cached));
        }

        // Read once into the allocation lent for this synchronous reply. Only
        // successful complete reads may enter the cache after that copy ends.
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| -ENOMEM)?;
        bytes.resize(len, 0);
        if self.read(offset, &mut bytes)? != len {
            return Err(-EOPNOTSUPP);
        }
        let retention =
            MappedFileRead::page_keys(file, len).map(|keys| (file.volume.clone(), keys));
        Ok(Some(MappedFileReply { bytes, retention }))
    }

    pub(super) fn read_for_mapping(
        &self,
        offset: usize,
        output: &mut [u8],
    ) -> Result<usize, isize> {
        let Some(file) = self.mapping_cache_source(offset, output.len()) else {
            return self.read(offset, output);
        };
        if let Some(cached) = Self::take_cached_mapping(file) {
            return Ok(cached.with_bytes(|bytes| {
                output.copy_from_slice(bytes);
                bytes.len()
            }));
        }
        let n = self.read(offset, output)?;
        if n == output.len()
            && let Some(entry) = MappedFileRead::capture(file, output)
        {
            file.volume.cache_mapping(entry);
        }
        Ok(n)
    }

    pub(super) fn read(&self, offset: usize, output: &mut [u8]) -> Result<usize, isize> {
        let n = output.len().min(self.len().saturating_sub(offset));
        if n == 0 {
            return Ok(0);
        }
        match self {
            Self::Input(volume) => {
                let window = volume.device.read_window_pages().clamp(
                    abi::storage::workspace_pages::READ_WINDOW_PAGES,
                    abi::storage::workspace_pages::BULK_READ_WINDOW_PAGES,
                );
                let mut page = [0; PAGE_BYTES];
                let mut copied = 0;
                while copied < n {
                    let pos = offset + copied;
                    let whole = ((n - copied) / PAGE_BYTES).min(window);
                    if pos % PAGE_BYTES == 0 && whole >= 2 {
                        let bytes = whole * PAGE_BYTES;
                        volume.device.read_pages(
                            ReadSource::Input,
                            (pos / PAGE_BYTES) as u32,
                            &mut output[copied..copied + bytes],
                        )?;
                        copied += bytes;
                        continue;
                    }
                    volume
                        .device
                        .read_input((pos / PAGE_BYTES) as u32, &mut page)?;
                    let start = pos % PAGE_BYTES;
                    let len = (n - copied).min(PAGE_BYTES - start);
                    output[copied..copied + len].copy_from_slice(&page[start..start + len]);
                    copied += len;
                }
            }
            Self::BootParent(body) => output[..n].copy_from_slice(&body[offset..offset + n]),
            Self::Shared(file) => return file.read(offset, output),
            Self::Resident(bytes) => output[..n].copy_from_slice(&bytes[offset..offset + n]),
            Self::Stored(file) => {
                let window = file.volume.device.read_window_pages().clamp(
                    abi::storage::workspace_pages::READ_WINDOW_PAGES,
                    abi::storage::workspace_pages::BULK_READ_WINDOW_PAGES,
                );
                let mut copied = 0;
                while copied < n {
                    let pos = offset + copied;
                    let start = pos % PAGE_BYTES;
                    let whole = ((n - copied) / PAGE_BYTES).min(window);
                    if start == 0
                        && whole >= 2
                        && let Some((slot, count)) =
                            file.consecutive_full_pages(pos / PAGE_BYTES, whole)
                    {
                        let bytes = count * PAGE_BYTES;
                        let target = &mut output[copied..copied + bytes];
                        if count >= abi::storage::workspace_pages::READ_WINDOW_PAGES
                            || !file.try_stream_read(pos / PAGE_BYTES, count, target)
                        {
                            file.read_full_run(pos / PAGE_BYTES, slot, count, target)?;
                        }
                        copied += bytes;
                        continue;
                    }
                    let size = (n - copied).min(PAGE_BYTES - start);
                    let target = &mut output[copied..copied + size];
                    if start == 0 && size == PAGE_BYTES && file.len > PAGE_BYTES {
                        if !file.try_stream_read(pos / PAGE_BYTES, 1, target) {
                            file.read_aligned_page(
                                pos / PAGE_BYTES,
                                target.try_into().map_err(|_| -EINVAL)?,
                            )?;
                        }
                    } else {
                        file.read_fragment(pos / PAGE_BYTES, start, target)?;
                    }
                    copied += size;
                }
            }
        }
        Ok(n)
    }

    pub(super) fn freeze(&self) -> Result<Self, isize> {
        match self {
            Self::Shared(file) => file.freeze(),
            Self::Input(volume) => Ok(Self::Input(volume.clone())),
            Self::BootParent(body) => Ok(Self::BootParent(*body)),
            Self::Resident(bytes) => {
                let mut copy = Vec::new();
                copy.try_reserve_exact(bytes.len()).map_err(|_| -ENOMEM)?;
                copy.extend_from_slice(bytes);
                Ok(Self::Resident(copy))
            }
            Self::Stored(file) => {
                let mut pages = Vec::new();
                pages
                    .try_reserve_exact(file.pages.len())
                    .map_err(|_| -ENOMEM)?;
                pages.extend_from_slice(&file.pages);
                Ok(Self::Stored(DiskFile {
                    published: false,
                    volume: file.volume.clone(),
                    len: file.len,
                    pages,
                }))
            }
        }
    }
}

#[cfg(test)]
mod read_window_tests {
    use super::*;
    use abi::errno::EIO;
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

    #[derive(Default)]
    struct Disk {
        pages: Mutex<alloc::collections::BTreeMap<u32, Vec<u8>>>,
        batches: Mutex<Vec<(ReadSource, u32, usize)>>,
        writes: Mutex<Vec<(u32, usize)>>,
        fail_write_at: Mutex<Option<u32>>,
        input_references: AtomicBool,
        single: AtomicUsize,
        window: AtomicUsize,
        fail: AtomicBool,
    }
    impl WorkspaceDevice for Disk {
        fn permits_input_references(&self) -> bool {
            self.input_references.load(Relaxed)
        }
        fn read_window_pages(&self) -> usize {
            self.window.load(Relaxed)
        }
        fn read(&self, slot: u32, output: &mut Page) -> Result<(), isize> {
            self.single.fetch_add(1, Relaxed);
            output.copy_from_slice(self.pages.lock().get(&slot).ok_or(-EIO)?);
            Ok(())
        }
        fn read_input(&self, slot: u32, output: &mut Page) -> Result<(), isize> {
            self.single.fetch_add(1, Relaxed);
            output.fill(slot as u8);
            Ok(())
        }
        fn input_bytes(&self) -> usize {
            32 * PAGE_BYTES
        }
        fn write(&self, slot: u32, data: &Page) -> Result<(), isize> {
            if *self.fail_write_at.lock() == Some(slot) {
                return Err(-EIO);
            }
            self.pages.lock().insert(slot, data.to_vec());
            Ok(())
        }
        fn write_window_pages(&self) -> usize {
            self.window.load(Relaxed).max(1)
        }
        fn write_pages(&self, first: u32, data: &[u8]) -> Result<(), isize> {
            self.writes.lock().push((first, data.len() / PAGE_BYTES));
            if *self.fail_write_at.lock() == Some(first) {
                return Err(-EIO);
            }
            for (i, page) in data.chunks_exact(PAGE_BYTES).enumerate() {
                self.write(first + i as u32, page.try_into().unwrap())?;
            }
            Ok(())
        }
        fn flush(&self) -> Result<(), isize> {
            Ok(())
        }
        fn read_pages(
            &self,
            source: ReadSource,
            first: u32,
            output: &mut [u8],
        ) -> Result<(), isize> {
            self.batches
                .lock()
                .push((source, first, output.len() / PAGE_BYTES));
            if self.fail.load(Relaxed) {
                return Err(-EIO);
            }
            for (i, chunk) in output.chunks_exact_mut(PAGE_BYTES).enumerate() {
                let slot = first + i as u32;
                match source {
                    ReadSource::File => {
                        chunk.copy_from_slice(self.pages.lock().get(&slot).ok_or(-EIO)?)
                    }
                    ReadSource::Input => chunk.fill(slot as u8),
                }
            }
            Ok(())
        }
    }

    #[test]
    fn input_clone_retains_only_accepted_pages_and_truncation_never_revives_bytes() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 64).unwrap();
        let input = FileData::Input(volume.clone());
        let length = 7 * PAGE_BYTES + 17;
        for enabled in [false, true] {
            disk.input_references.store(enabled, Relaxed);
            let mut dest = FileData::new(Some(&volume));
            assert_eq!(dest.copy_from(&input, PAGE_BYTES, 0, length), Ok(length));
            assert_eq!(
                volume.allocation_count_for_test(),
                if enabled { 1 } else { 8 }
            );
            let frozen = dest.freeze().unwrap();
            let mut bytes = alloc::vec![0; length];
            frozen.read(0, &mut bytes).unwrap();
            assert!(
                bytes
                    .iter()
                    .enumerate()
                    .all(|(at, b)| *b == (at / PAGE_BYTES + 1) as u8)
            );
            dest.resize(PAGE_BYTES + 9).unwrap();
            dest.resize(3 * PAGE_BYTES).unwrap();
            dest.write(2, b"changed", 9).unwrap();
            let mut altered = alloc::vec![0xff; dest.len()];
            dest.read(0, &mut altered).unwrap();
            assert_eq!(&altered[2..9], b"changed");
            assert!(altered[PAGE_BYTES + 9..].iter().all(|b| *b == 0));
            let mut probe = [0; 8];
            frozen.read(2, &mut probe).unwrap();
            assert_eq!(probe, [1; 8]);
        }
        assert_eq!(volume.allocation_count_for_test(), 0);
    }

    #[test]
    fn close_only_reuses_an_acknowledged_flush_until_another_device_effect() {
        #[derive(Default)]
        struct BarrierDisk {
            flushes: AtomicUsize,
            reject: AtomicBool,
            live: AtomicBool,
        }
        impl WorkspaceDevice for BarrierDisk {
            fn read(&self, _: u32, _: &mut Page) -> Result<(), isize> {
                unreachable!()
            }
            fn write(&self, _: u32, _: &Page) -> Result<(), isize> {
                Ok(())
            }
            fn permits_flush_reuse(&self) -> bool {
                self.live.load(Relaxed)
            }
            fn flush(&self) -> Result<(), isize> {
                self.flushes.fetch_add(1, Relaxed);
                if self.reject.load(Relaxed) {
                    Err(-EIO)
                } else {
                    Ok(())
                }
            }
        }
        let disk = Arc::new(BarrierDisk::default());
        disk.live.store(true, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 16).unwrap();
        assert_eq!(volume.sync(true), Ok(()));
        assert_eq!(volume.sync(true), Ok(()));
        assert_eq!(disk.flushes.load(Relaxed), 1);
        disk.reject.store(true, Relaxed);
        assert_eq!(volume.sync(false), Err(-EIO));
        assert_eq!(volume.sync(true), Err(-EIO));
        disk.reject.store(false, Relaxed);
        assert_eq!(volume.sync(true), Ok(()));
        // The write finishes after a successful intervening flush.
        volume.device_write(|_| volume.sync(true)).unwrap();
        assert_eq!(volume.sync(true), Ok(()));
        assert_eq!(disk.flushes.load(Relaxed), 6);
        assert_eq!(volume.device_write(|_| Err(-EIO)), Err(-EIO));
        disk.reject.store(true, Relaxed);
        assert_eq!(volume.sync(true), Err(-EIO));
        disk.reject.store(false, Relaxed);
        volume.sync(false).unwrap();
        disk.live.store(false, Relaxed);
        disk.reject.store(true, Relaxed);
        assert_eq!(volume.sync(true), Err(-EIO));
    }

    #[test]
    fn range_copy_shares_only_immutable_pages_and_preserves_both_files_on_failure() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 128).unwrap();
        let mut src = FileData::new(Some(&volume));
        let mut dst = FileData::new(Some(&volume));
        let n = 10 * PAGE_BYTES + 307;
        let bytes: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
        src.write(0, &bytes, n).unwrap();
        let before = volume.allocation_count_for_test();
        assert_eq!(dst.copy_from(&src, 0, 0, n), Ok(n));
        assert_eq!(volume.allocation_count_for_test(), before + 1);
        let mut out = alloc::vec![0;n];
        dst.read(0, &mut out).unwrap();
        assert_eq!(out, bytes);
        src.write(0, b"XYZ", 3).unwrap();
        assert_eq!(dst.read(0, &mut out[..3]), Ok(3));
        assert_eq!(&out[..3], &bytes[..3]);
        dst.write(PAGE_BYTES, b"ABC", PAGE_BYTES + 3).unwrap();
        src.read(PAGE_BYTES, &mut out[..3]).unwrap();
        assert_eq!(&out[..3], &bytes[PAGE_BYTES..PAGE_BYTES + 3]);
        let mut failed = FileData::new(Some(&volume));
        let limit = volume.allocation_count_for_test();
        struct Reject;
        impl WorkspaceDevice for Reject {
            fn read(&self, _: u32, _: &mut Page) -> Result<(), isize> {
                Err(-EIO)
            }
            fn write(&self, _: u32, _: &Page) -> Result<(), isize> {
                Err(-EACCES)
            }
            fn flush(&self) -> Result<(), isize> {
                Ok(())
            }
        }
        // Even a sparse source must consult the device before publishing a shared run.
        let sealed = WorkspaceVolume::new(Arc::new(Reject), 128).unwrap();
        let mut holes = FileData::new(Some(&sealed));
        holes.resize(n).unwrap();
        let mut rejected = FileData::new(Some(&sealed));
        assert_eq!(rejected.copy_from(&holes, 0, 0, n), Err(-EACCES));
        assert_eq!(rejected.len(), 0);
        assert_eq!(sealed.allocation_count_for_test(), 0);
        // A failed source read cannot publish a partially shared destination.
        disk.pages.lock().remove(&10);
        assert_eq!(failed.copy_from(&src, 0, 0, n), Err(-EIO));
        assert_eq!(failed.len(), 0);
        assert_eq!(volume.allocation_count_for_test(), limit);
    }

    #[test]
    fn punch_retains_eof_edges_and_frozen_bytes_on_success_and_disk_failure() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk.clone(), 32).unwrap();
        let mut file = FileData::new(Some(&volume));
        let data: Vec<_> = (0..6 * PAGE_BYTES + 37).map(|i| (i % 251) as u8).collect();
        file.write(0, &data, data.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let start = PAGE_BYTES + 19;
        let end = 5 * PAGE_BYTES + 29;
        let mut out = alloc::vec![0;data.len()];
        *disk.fail_write_at.lock() = Some(7);
        assert_eq!(file.punch_hole(start, end - start), Err(-EIO));
        file.read(0, &mut out).unwrap();
        assert_eq!(out, data);
        *disk.fail_write_at.lock() = None;
        file.punch_hole(start, end - start).unwrap();
        let mut expected = data.clone();
        expected[start..end].fill(0);
        file.read(0, &mut out).unwrap();
        assert_eq!(out, expected);
        assert_eq!(file.len(), data.len());
        assert_eq!(file.seek_extent(2 * PAGE_BYTES, true), Ok(5 * PAGE_BYTES));
        frozen.read(0, &mut out).unwrap();
        assert_eq!(out, data);
        file.punch_hole(0, usize::MAX).unwrap();
        assert_eq!(file.seek_extent(0, true), Err(-abi::errno::ENXIO));
        assert_eq!(file.len(), data.len());
    }

    #[test]
    fn sparse_seek_distinguishes_unallocated_pages_from_allocated_zeros_and_eof() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk, 10).unwrap();
        let mut file = FileData::new(Some(&volume));
        let end = 8 * PAGE_BYTES + 13;
        file.resize(end).unwrap();
        file.write(2 * PAGE_BYTES, &[0; 11], 2 * PAGE_BYTES + 11)
            .unwrap();
        file.write(3 * PAGE_BYTES, &[1; 11], 3 * PAGE_BYTES + 11)
            .unwrap();
        assert_eq!(file.seek_extent(1, false), Ok(1));
        assert_eq!(file.seek_extent(1, true), Ok(2 * PAGE_BYTES));
        assert_eq!(
            file.seek_extent(2 * PAGE_BYTES + 30, true),
            Ok(2 * PAGE_BYTES + 30)
        );
        assert_eq!(
            file.seek_extent(2 * PAGE_BYTES + 30, false),
            Ok(4 * PAGE_BYTES)
        );
        assert_eq!(file.seek_extent(end - 1, false), Ok(end - 1));
        assert_eq!(file.seek_extent(end - 1, true), Err(-abi::errno::ENXIO));
        assert_eq!(file.seek_extent(end, false), Err(-abi::errno::ENXIO));
        file.resize(3 * PAGE_BYTES + 5).unwrap();
        assert_eq!(
            file.seek_extent(3 * PAGE_BYTES, false),
            Ok(3 * PAGE_BYTES + 5)
        );
    }

    #[test]
    fn disjoint_copy_freezes_only_the_source_extent_and_preserves_holes() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk, 64).unwrap();
        for mut file in [FileData::new(Some(&volume)), FileData::new(None)] {
            let data: Vec<_> = (0..7 * PAGE_BYTES + 19).map(|i| (i % 251) as u8).collect();
            file.write(0, &data, data.len()).unwrap();
            let from = 2 * PAGE_BYTES + 17;
            let to = 12 * PAGE_BYTES + 17;
            let count = 4 * PAGE_BYTES + 1;
            assert_eq!(
                file.copy_disjoint_within(from, from + count - 1, count),
                Err(-EINVAL)
            );
            assert_eq!(file.len(), data.len());
            assert_eq!(file.copy_disjoint_within(from, to, count), Ok(count));
            let mut expected = data.clone();
            expected.resize(to + count, 0);
            expected.copy_within(from..from + count, to);
            file.write(from, &[17], from + 1).unwrap();
            expected[from] = 17;
            assert_eq!(file.copy_disjoint_within(to, 0, count), Ok(count));
            expected.copy_within(to..to + count, 0);
            let mut out = alloc::vec![0xff;expected.len()];
            assert_eq!(file.read(0, &mut out), Ok(out.len()));
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn unaligned_replacement_keeps_both_edges_old_readers_and_failure_atomicity() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk.clone(), 100).unwrap();
        let mut src = FileData::new(Some(&volume));
        let mut dst = FileData::new(Some(&volume));
        let content: Vec<_> = (0..8 * PAGE_BYTES).map(|i| (i % 251) as u8).collect();
        let original = alloc::vec![0xcc; 9 * PAGE_BYTES];
        src.write(0, &content, content.len()).unwrap();
        dst.write(0, &original, original.len()).unwrap();
        let frozen = dst.freeze().unwrap();
        let n = 5 * PAGE_BYTES + 89;
        let from = 217;
        let to = from + PAGE_BYTES;
        let mut out = alloc::vec![0; original.len()];
        *disk.fail_write_at.lock() = Some(18);
        assert_eq!(dst.copy_from(&src, from, to, n), Err(-EIO));
        dst.read(0, &mut out).unwrap();
        assert_eq!(out, original);
        *disk.fail_write_at.lock() = None;
        assert_eq!(dst.copy_from(&src, from, to, n), Ok(n));
        let mut expected = original.clone();
        expected[to..to + n].copy_from_slice(&content[from..from + n]);
        assert_eq!(dst.len(), original.len());
        dst.read(0, &mut out).unwrap();
        assert_eq!(out, expected);
        frozen.read(0, &mut out).unwrap();
        assert_eq!(out, original);
    }

    #[test]
    fn zero_padding_replaces_old_extents_only_after_the_device_acknowledges() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 64).unwrap();
        let mut file = FileData::new(Some(&volume));
        let old = alloc::vec![71; 16 * PAGE_BYTES];
        file.write(0, &old, old.len()).unwrap();
        let snapshot = file.freeze().unwrap();
        let mut padded = alloc::vec![0; old.len()];
        padded[3 * PAGE_BYTES..11 * PAGE_BYTES].fill(23);
        file.write(0, &padded, padded.len()).unwrap();
        assert_eq!(disk.writes.lock().as_slice(), &[(0, 16), (16, 8)]);
        assert_eq!(volume.allocation_count_for_test(), 24);
        let mut output = alloc::vec![0; old.len()];
        file.read(0, &mut output).unwrap();
        assert_eq!(output, padded);
        snapshot.read(0, &mut output).unwrap();
        assert_eq!(output, old);
        let zeros = alloc::vec![0; old.len()];
        *disk.fail_write_at.lock() = Some(24);
        assert_eq!(file.write(0, &zeros, zeros.len()), Err(-EIO));
        file.read(0, &mut output).unwrap();
        assert_eq!(output, padded);
        assert_eq!(volume.allocation_count_for_test(), 24);
        *disk.fail_write_at.lock() = None;
        file.write(0, &zeros, zeros.len()).unwrap();
        assert_eq!(disk.writes.lock().last(), Some(&(24, 1)));
        file.read(0, &mut output).unwrap();
        assert_eq!(output, zeros);
        assert_eq!(file.len(), old.len());
        drop(snapshot);
        assert_eq!(volume.allocation_count_for_test(), 1);
    }

    #[test]
    fn bulk_write_uses_one_granted_window_and_preserves_data_after_a_partial_device_error() {
        const WIDTH: usize = abi::storage::workspace_pages::WRITE_WINDOW_PAGES;
        let disk = Arc::new(Disk::default());
        disk.window.store(WIDTH, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), (3 * WIDTH) as u32).unwrap();
        let mut file = FileData::new(Some(&volume));
        let original: Vec<_> = (0..WIDTH * PAGE_BYTES)
            .map(|i| (1 + i % 251) as u8)
            .collect();
        file.write(0, &original, original.len()).unwrap();
        assert_eq!(&*disk.writes.lock(), &[(0, WIDTH)]);
        let frozen = file.freeze().unwrap();
        let replacement = alloc::vec![0x7a; (WIDTH + 1) * PAGE_BYTES];
        // The disk consumed part of the first new run, but no replacement
        // extent or extended EOF may be published on a failed write.
        *disk.fail_write_at.lock() = Some((WIDTH + 33) as u32);
        assert_eq!(file.write(0, &replacement, replacement.len()), Err(-EIO));
        assert_eq!(volume.allocation_count_for_test(), WIDTH as u32);
        for view in [&file, &frozen] {
            let mut output = alloc::vec![0; replacement.len()];
            assert_eq!(view.read(0, &mut output), Ok(original.len()));
            assert_eq!(output[..original.len()], original);
        }
    }

    #[test]
    fn failed_later_write_run_preserves_old_pages_frozen_views_and_eof() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 96).unwrap();
        let mut file = FileData::new(Some(&volume));
        let original: Vec<_> = (0..32 * PAGE_BYTES + 7)
            .map(|i| (i / PAGE_BYTES) as u8)
            .collect();
        file.write(0, &original, original.len()).unwrap();
        assert_eq!(&*disk.writes.lock(), &[(0, 16), (16, 16)]);
        let frozen = file.freeze().unwrap();
        disk.writes.lock().clear();
        *disk.fail_write_at.lock() = Some(49);
        let replacement = alloc::vec![0x7a; 33 * PAGE_BYTES];
        assert_eq!(file.write(0, &replacement, replacement.len()), Err(-EIO));
        assert_eq!(&*disk.writes.lock(), &[(33, 16), (49, 16)]);
        assert_eq!(volume.allocation_count_for_test(), 33);
        for view in [&file, &frozen] {
            let mut output = alloc::vec![0; replacement.len()];
            assert_eq!(view.read(0, &mut output), Ok(original.len()));
            assert_eq!(output[..original.len()], original);
        }
        *disk.fail_write_at.lock() = None;
        // Force a hole in the allocation bitmap. Adjacent file pages on
        // opposite sides must go to two separate device requests.
        let low = volume.reserve_slot().unwrap();
        let gap = volume.reserve_slot().unwrap();
        let first_slot = low.slot;
        assert_eq!(gap.slot, first_slot + 1);
        drop(low);
        disk.writes.lock().clear();
        file.write(0, &replacement[..4 * PAGE_BYTES], 4 * PAGE_BYTES)
            .unwrap();
        assert_eq!(
            &*disk.writes.lock(),
            &[(first_slot, 1), (first_slot + 2, 3)]
        );
        drop(gap);
        let mut output = [0; PAGE_BYTES];
        assert_eq!(file.read(0, &mut output), Ok(PAGE_BYTES));
        assert_eq!(output, [0x7a; PAGE_BYTES]);
        assert_eq!(frozen.read(0, &mut output), Ok(PAGE_BYTES));
        assert_eq!(output, [0; PAGE_BYTES]);
    }

    #[test]
    fn sequential_stream_reads_share_a_volume_window_without_retaining_recycled_slots() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 64).unwrap();
        let mut file = FileData::new(Some(&volume));
        let original: Vec<u8> = (0..49 * PAGE_BYTES)
            .map(|i| (i / PAGE_BYTES) as u8)
            .collect();
        file.write(0, &original, original.len()).unwrap();
        let mut page = [0; PAGE_BYTES];
        for (index, expected) in original.chunks_exact(PAGE_BYTES).enumerate() {
            assert_eq!(file.read(index * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
            assert_eq!(page.as_slice(), expected);
        }
        assert_eq!(disk.single.load(Relaxed), 1);
        assert_eq!(
            disk.batches.lock().as_slice(),
            &[
                (ReadSource::File, 1, 16),
                (ReadSource::File, 17, 16),
                (ReadSource::File, 33, 16)
            ]
        );
        let frozen = file.freeze().unwrap();
        let patch = [93; PAGE_BYTES];
        file.write(47 * PAGE_BYTES, &patch, 48 * PAGE_BYTES)
            .unwrap();
        assert_eq!(file.read(47 * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert_eq!(page, patch);
        assert_eq!(frozen.read(47 * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert_eq!(page, [47; PAGE_BYTES]);
        file.resize(46 * PAGE_BYTES + 17).unwrap();
        file.resize(47 * PAGE_BYTES).unwrap();
        assert_eq!(file.read(46 * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert!(page[..17].iter().all(|b| *b == 46) && page[17..].iter().all(|b| *b == 0));
        disk.window.store(1, Relaxed);
        let before = disk.single.load(Relaxed);
        assert_eq!(frozen.read(48 * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert_eq!(disk.single.load(Relaxed), before + 1);
        drop(file);
        drop(frozen);
        assert_eq!(volume.allocation_count_for_test(), 0);
        let mut reused = FileData::new(Some(&volume));
        let new = alloc::vec![117; 49*PAGE_BYTES];
        reused.write(0, &new, new.len()).unwrap();
        disk.window.store(16, Relaxed);
        assert_eq!(reused.read(48 * PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert_eq!(page, [117; PAGE_BYTES]);
    }

    #[test]
    fn aligned_repeated_reads_share_only_the_same_stored_version() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 16).unwrap();
        let mut file = FileData::new(Some(&volume));
        let initial = vec![0x4a; PAGE_BYTES * 3];
        file.write(0, &initial, initial.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let mut out = [0; PAGE_BYTES];
        for _ in 0..8 {
            assert_eq!(file.read(0, &mut out), Ok(PAGE_BYTES));
            assert_eq!(out, [0x4a; PAGE_BYTES]);
        }
        assert_eq!(disk.single.load(Relaxed), 1);
        let changed = [0x7b; PAGE_BYTES];
        file.write(0, &changed, changed.len()).unwrap();
        assert_eq!(file.read(0, &mut out), Ok(PAGE_BYTES));
        assert_eq!(out, changed);
        assert_eq!(frozen.read(0, &mut out), Ok(PAGE_BYTES));
        assert_eq!(out, [0x4a; PAGE_BYTES]);
        assert_eq!(disk.single.load(Relaxed), 2);
    }

    #[test]
    fn repeated_full_reads_use_only_verified_immutable_page_identities() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 32).unwrap();
        let mut file = FileData::new(Some(&volume));
        let bytes: Vec<_> = (0..32 * PAGE_BYTES)
            .map(|i| (i / PAGE_BYTES) as u8)
            .collect();
        let mut output = alloc::vec![0; bytes.len()];
        file.write(0, &bytes, bytes.len()).unwrap();
        let frozen = file.freeze().unwrap();
        for view in [&file, &frozen] {
            output.fill(99);
            assert_eq!(view.read(0, &mut output), Ok(bytes.len()));
            assert_eq!(output, bytes);
        }
        assert_eq!(
            &*disk.batches.lock(),
            &[(ReadSource::File, 0, 16), (ReadSource::File, 16, 16)]
        );

        disk.window.store(1, Relaxed);
        disk.fail.store(true, Relaxed);
        assert_eq!(frozen.read(0, &mut output), Err(-EIO));
        drop(file);
        drop(frozen);
        assert_eq!(volume.allocation_count_for_test(), 0);

        // Same volume and same numbered slots, with newly allocated identities.
        let mut replacement = FileData::new(Some(&volume));
        let changed = alloc::vec![0xe7; bytes.len()];
        disk.window.store(16, Relaxed);
        replacement.write(0, &changed, changed.len()).unwrap();
        assert_eq!(replacement.read(0, &mut output), Err(-EIO));
        disk.fail.store(false, Relaxed);
        assert_eq!(replacement.read(0, &mut output), Ok(changed.len()));
        assert_eq!(output, changed);
        replacement.resize(PAGE_BYTES + 7).unwrap();
        replacement.resize(bytes.len()).unwrap();
        assert_eq!(replacement.read(0, &mut output), Ok(bytes.len()));
        assert!(output[..PAGE_BYTES + 7].iter().all(|&b| b == 0xe7));
        assert!(output[PAGE_BYTES + 7..].iter().all(|&b| b == 0));
    }

    #[test]
    fn wide_reads_join_adjacent_misses_and_reuse_only_the_exact_old_pages() {
        let disk = Arc::new(Disk::default());
        disk.window.store(64, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 128).unwrap();
        let mut file = FileData::new(Some(&volume));
        let bytes: Vec<u8> = (0..64 * PAGE_BYTES)
            .map(|i| (i / PAGE_BYTES + 1) as u8)
            .collect();
        file.write(0, &bytes, bytes.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let mut middle = alloc::vec![0; 16 * PAGE_BYTES];
        assert_eq!(file.read(16 * PAGE_BYTES, &mut middle), Ok(middle.len()));
        assert_eq!(middle, bytes[16 * PAGE_BYTES..32 * PAGE_BYTES]);
        disk.batches.lock().clear();
        let mut output = alloc::vec![0; bytes.len()];
        assert_eq!(file.read(0, &mut output), Ok(bytes.len()));
        assert_eq!(output, bytes);
        assert_eq!(
            &*disk.batches.lock(),
            &[(ReadSource::File, 0, 16), (ReadSource::File, 32, 32)]
        );
        disk.batches.lock().clear();
        assert_eq!(frozen.read(0, &mut output), Ok(bytes.len()));
        assert!(disk.batches.lock().is_empty());
        volume.read_runs.lock().clear();
        disk.fail.store(true, Relaxed);
        assert_eq!(file.read(0, &mut output), Err(-EIO));
        disk.fail.store(false, Relaxed);
        assert_eq!(file.read(0, &mut output), Ok(bytes.len()));
        assert_eq!(
            &*disk.batches.lock(),
            &[(ReadSource::File, 0, 64), (ReadSource::File, 0, 64)]
        );
        assert_eq!(output, bytes);
    }

    #[test]
    fn mixed_read_widths_consume_verified_windows_and_preserve_frozen_subranges() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 64).unwrap();
        let mut file = FileData::new(Some(&volume));
        let original: Vec<u8> = (0..32 * PAGE_BYTES)
            .map(|i| (i / PAGE_BYTES) as u8)
            .collect();
        file.write(0, &original, original.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let read = |file: &FileData, first: usize, pages: usize| {
            let mut out = alloc::vec![255; pages * PAGE_BYTES];
            assert_eq!(file.read(first * PAGE_BYTES, &mut out), Ok(out.len()));
            out
        };
        let mut pos = 0;
        for count in [2, 2, 4, 1, 1, 8] {
            assert_eq!(
                read(&file, pos, count),
                original[pos * PAGE_BYTES..(pos + count) * PAGE_BYTES]
            );
            pos += count;
        }
        assert_eq!(
            &*disk.batches.lock(),
            &[(ReadSource::File, 0, 2), (ReadSource::File, 2, 16)]
        );
        assert_eq!(disk.single.load(Relaxed), 0);
        let patch = alloc::vec![83; 2 * PAGE_BYTES];
        file.write(8 * PAGE_BYTES, &patch, 10 * PAGE_BYTES).unwrap();
        assert_eq!(read(&file, 8, 2), patch);
        assert_eq!(
            read(&frozen, 8, 2),
            original[8 * PAGE_BYTES..10 * PAGE_BYTES]
        );
        disk.window.store(1, Relaxed);
        disk.fail.store(true, Relaxed);
        let mut short = [0; 2 * PAGE_BYTES];
        assert_eq!(frozen.read(8 * PAGE_BYTES, &mut short), Err(-EIO));
    }

    #[test]
    fn short_reads_match_frozen_identity_and_obey_the_current_channel() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 2).unwrap();
        let mut file = FileData::new(Some(&volume));
        file.write(0, b"abcdef", 6).unwrap();
        let frozen = file.freeze().unwrap();
        let mut output = [0xcc; 6];
        file.read(0, &mut output).unwrap();
        assert_eq!(&output, b"abcdef");
        file.resize(3).unwrap();
        file.resize(6).unwrap();
        file.read(2, &mut output[..4]).unwrap();
        assert_eq!(&output[..4], b"c\0\0\0");
        frozen.read(0, &mut output).unwrap();
        assert_eq!(&output, b"abcdef");
        assert_eq!(disk.single.load(Relaxed), 0);

        disk.window.store(1, Relaxed);
        frozen.read(1, &mut output[..2]).unwrap();
        assert_eq!(disk.single.load(Relaxed), 1);
        disk.window.store(16, Relaxed);
        drop(frozen);
        drop(file);
        assert_eq!(volume.allocation_count_for_test(), 0);
        let mut reused = FileData::new(Some(&volume));
        reused.write(0, b"second", 6).unwrap();
        reused.read(0, &mut output).unwrap();
        assert_eq!(&output, b"second");
        assert_eq!(disk.single.load(Relaxed), 1);
    }

    #[test]
    fn unaligned_reads_share_pages_across_headers_and_recheck_the_current_view() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 32).unwrap();
        let mut file = FileData::new(Some(&volume));
        let data: Vec<_> = (0..4 * PAGE_BYTES).map(|i| (i % 239 + 1) as u8).collect();
        file.write(0, &data, data.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let pos = 2 * PAGE_BYTES - 17;
        let mut header = [0; 64];
        for _ in 0..3 {
            assert_eq!(file.read(pos, &mut header), Ok(64));
            assert_eq!(header.as_slice(), &data[pos..pos + 64]);
        }
        assert_eq!(disk.single.load(Relaxed), 2);

        file.resize(pos + 5).unwrap();
        file.resize(pos + 64).unwrap();
        assert_eq!(file.read(pos, &mut header), Ok(64));
        assert_eq!(&header[..5], &data[pos..pos + 5]);
        assert_eq!(&header[5..], &[0; 59]);
        file.write(pos, &[0xef; 64], pos + 64).unwrap();
        assert_eq!(file.read(pos, &mut header), Ok(64));
        assert_eq!(header, [0xef; 64]);
        assert_eq!(frozen.read(pos, &mut header), Ok(64));
        assert_eq!(header.as_slice(), &data[pos..pos + 64]);

        // A closed or legacy channel cannot use a cached page, even if the
        // current file and the immutable cache entry still share its identity.
        disk.window.store(1, Relaxed);
        disk.pages.lock().clear();
        assert_eq!(frozen.read(pos, &mut header), Err(-EIO));
    }

    #[test]
    fn partial_overwrite_and_append_keep_only_visible_old_bytes() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 12).unwrap();
        let mut live = FileData::new(Some(&volume));
        live.write(0, b"before", 6).unwrap();
        let original = live.freeze().unwrap();
        // The overwrite covers every live byte even when its cache line is gone.
        volume.partial_reads.lock().clear();
        live.write(0, b"second", 6).unwrap();
        live.write(10, b"z", 11).unwrap();
        live.write(2, b"xy", 4).unwrap();
        let mut bytes = [255; 11];
        live.read(0, &mut bytes).unwrap();
        assert_eq!(&bytes, b"sexynd\0\0\0\0z");
        assert_eq!(disk.single.load(Relaxed), 0);
        original.read(0, &mut bytes[..6]).unwrap();
        assert_eq!(&bytes[..6], b"before");
        assert_eq!(disk.single.load(Relaxed), 1);
    }

    #[test]
    fn short_cache_refetches_a_frozen_view_with_more_valid_bytes() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 1).unwrap();
        let mut file = FileData::new(Some(&volume));
        file.write(0, b"abcdef", 6).unwrap();
        let frozen = file.freeze().unwrap();
        // A later read populates a cold line from the shortened view.
        volume.partial_reads.lock().clear();
        file.resize(2).unwrap();
        file.resize(6).unwrap();
        let mut bytes = [0xff; 6];
        assert_eq!(file.read(3, &mut bytes[..3]), Ok(3));
        assert_eq!(&bytes[..3], &[0; 3]);
        assert_eq!(file.read(3, &mut bytes[..3]), Ok(3));
        assert_eq!(disk.single.load(Relaxed), 1);
        assert_eq!(frozen.read(0, &mut bytes), Ok(6));
        assert_eq!(&bytes, b"abcdef");
        assert_eq!(disk.single.load(Relaxed), 2);
        assert_eq!(file.read(0, &mut bytes), Ok(6));
        assert_eq!(&bytes, b"ab\0\0\0\0");
        assert_eq!(disk.single.load(Relaxed), 2);
    }

    #[test]
    fn reply_can_keep_cached_bytes_after_the_file_changes_and_slots_are_reused() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk, 256).unwrap();
        let mut file = FileData::new(Some(&volume));
        let bytes = alloc::vec![71; 256 * 1024];
        file.write(0, &bytes, bytes.len()).unwrap();
        assert!(
            file.mapping_reply(PAGE_BYTES, bytes.len())
                .unwrap()
                .is_none()
        );
        let first = file.mapping_reply(0, bytes.len()).unwrap().unwrap();
        assert_eq!(first.len(), bytes.len());
        let original_allocation = first.with_bytes(|data| {
            assert_eq!(data, bytes.as_slice());
            data.as_ptr() as usize
        });
        let loan = file.mapping_reply(0, bytes.len()).unwrap().unwrap();
        file.write(0, &[22; PAGE_BYTES], PAGE_BYTES).unwrap();
        loan.with_bytes(|data| {
            assert_eq!(data.as_ptr() as usize, original_allocation);
            assert_eq!(data, bytes.as_slice());
        });
        let current = file.mapping_reply(0, bytes.len()).unwrap().unwrap();
        current.with_bytes(|data| {
            assert_eq!(data[0], 22);
            assert_eq!(&data[PAGE_BYTES..], &bytes[PAGE_BYTES..]);
        });
        drop(file);
        assert_eq!(volume.allocation_count_for_test(), 0);
    }

    #[test]
    fn mapped_files_reuse_exact_pages_without_pinning_slots_or_hiding_truncation() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 192).unwrap();
        let mut file = FileData::new(Some(&volume));
        let original = (0..64 * PAGE_BYTES)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>();
        file.write(0, &original, original.len()).unwrap();
        let mut out = alloc::vec![0;original.len()];
        assert_eq!(file.read_for_mapping(0, &mut out), Ok(original.len()));
        assert_eq!(out, original);
        volume.read_runs.lock().clear();
        let calls = disk.batches.lock().len();
        out.fill(0);
        assert_eq!(file.read_for_mapping(0, &mut out), Ok(original.len()));
        assert_eq!(out, original);
        assert_eq!(disk.batches.lock().len(), calls);
        file.write(7, &[81], 8).unwrap();
        file.resize(original.len() - 29).unwrap();
        file.resize(original.len()).unwrap();
        assert_eq!(file.read_for_mapping(0, &mut out), Ok(original.len()));
        assert_eq!(out[7], 81);
        assert_eq!(&out[original.len() - 29..], &[0; 29]);
        assert!(disk.batches.lock().len() > calls);
        drop(file);
        assert_eq!(volume.allocation_count_for_test(), 0);
    }

    #[test]
    fn smaller_full_reads_can_reuse_a_verified_run_across_its_line_boundary() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 96).unwrap();
        let mut file = FileData::new(Some(&volume));
        let bytes: Vec<_> = (0..48 * PAGE_BYTES)
            .map(|i| (1 + i / PAGE_BYTES) as u8)
            .collect();
        file.write(0, &bytes, bytes.len()).unwrap();
        let mut full = alloc::vec![0;16*PAGE_BYTES];
        let mut part = alloc::vec![0;4*PAGE_BYTES];
        file.read(8 * PAGE_BYTES, &mut full).unwrap();
        for page in [16, 12, 18] {
            assert_eq!(file.read(page * PAGE_BYTES, &mut part), Ok(part.len()));
            assert_eq!(part, bytes[page * PAGE_BYTES..(page + 4) * PAGE_BYTES]);
        }
        assert_eq!(disk.batches.lock().as_slice(), &[(ReadSource::File, 8, 16)]);
        file.write(17 * PAGE_BYTES, &[217; PAGE_BYTES], 18 * PAGE_BYTES)
            .unwrap();
        file.read(16 * PAGE_BYTES, &mut part).unwrap();
        assert_eq!(&part[PAGE_BYTES..2 * PAGE_BYTES], &[217; PAGE_BYTES]);
    }

    #[test]
    fn replacing_the_valid_prefix_skips_old_io_and_preserves_frozen_bytes() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk.clone(), 16).unwrap();
        let mut file = FileData::new(Some(&volume));
        file.write(0, &[9; PAGE_BYTES], PAGE_BYTES).unwrap();
        let frozen = file.freeze().unwrap();
        file.resize(23).unwrap();
        file.resize(PAGE_BYTES).unwrap();
        file.write(0, &[7; 23], 23).unwrap();
        assert_eq!(disk.single.load(Relaxed), 0);
        file.write(2, &[3; 4], 6).unwrap();
        assert_eq!(disk.single.load(Relaxed), 1);
        let mut expected = [0; PAGE_BYTES];
        expected[..23].fill(7);
        expected[2..6].fill(3);
        let mut out = [0; PAGE_BYTES];
        assert_eq!(file.read(0, &mut out), Ok(PAGE_BYTES));
        assert_eq!(out, expected);
        assert_eq!(frozen.read(0, &mut out), Ok(PAGE_BYTES));
        assert_eq!(out, [9; PAGE_BYTES]);
    }

    #[test]
    fn failed_read_ahead_returns_the_requested_page_and_respects_eof() {
        let disk = Arc::new(Disk::default());
        disk.window.store(16, Relaxed);
        let volume = WorkspaceVolume::new(disk.clone(), 16).unwrap();
        let mut file = FileData::new(Some(&volume));
        let data = alloc::vec![13; 3*PAGE_BYTES+7];
        file.write(0, &data, data.len()).unwrap();
        let mut page = [0; PAGE_BYTES];
        assert_eq!(file.read(0, &mut page), Ok(PAGE_BYTES));
        disk.fail.store(true, Relaxed);
        assert_eq!(file.read(PAGE_BYTES, &mut page), Ok(PAGE_BYTES));
        assert_eq!(disk.batches.lock().as_slice(), &[(ReadSource::File, 1, 2)]);
        assert_eq!(disk.single.load(Relaxed), 2);
        assert_eq!(page, [13; PAGE_BYTES]);
        assert_eq!(file.read(3 * PAGE_BYTES, &mut page), Ok(7));
        assert_eq!(file.read(data.len(), &mut page), Ok(0));
    }

    #[test]
    fn full_pages_share_a_request_and_a_frozen_view_keeps_its_original_bytes() {
        let disk = Arc::new(Disk::default());
        let volume = WorkspaceVolume::new(disk.clone(), 64).unwrap();
        let input = FileData::Input(volume.clone());
        let mut file = FileData::new(Some(&volume));
        let original: Vec<u8> = (0..16 * PAGE_BYTES)
            .map(|i| (i / PAGE_BYTES) as u8)
            .collect();
        file.write(0, &original, original.len()).unwrap();
        let frozen = file.freeze().unwrap();
        let mut bytes = alloc::vec![0; original.len()];
        for (object, source) in [(&frozen, ReadSource::File), (&input, ReadSource::Input)] {
            disk.batches.lock().clear();
            assert_eq!(object.read(0, &mut bytes), Ok(original.len()));
            assert_eq!(bytes, original);
            assert_eq!(disk.batches.lock().as_slice(), &[(source, 0, 16)]);
        }
        assert_eq!(disk.single.load(Relaxed), 0);
        let patch = [99; PAGE_BYTES];
        file.write(5 * PAGE_BYTES, &patch, 6 * PAGE_BYTES).unwrap();
        let mut expected = original.clone();
        expected[5 * PAGE_BYTES..6 * PAGE_BYTES].copy_from_slice(&patch);
        disk.batches.lock().clear();
        assert_eq!(file.read(0, &mut bytes), Ok(original.len()));
        assert_eq!(bytes, expected);
        assert_eq!(
            disk.batches.lock().as_slice(),
            &[(ReadSource::File, 0, 5), (ReadSource::File, 6, 10)]
        );
        file.resize(PAGE_BYTES + 7).unwrap();
        file.resize(5 * PAGE_BYTES).unwrap();
        let mut sparse = alloc::vec![99; 5*PAGE_BYTES - 3];
        file.read(3, &mut sparse).unwrap();
        assert_eq!(&sparse[..PAGE_BYTES + 4], &original[3..PAGE_BYTES + 7]);
        assert!(sparse[PAGE_BYTES + 4..].iter().all(|b| *b == 0));
        assert_eq!(frozen.read(0, &mut bytes), Ok(original.len()));
        assert_eq!(bytes, original);
        disk.fail.store(true, Relaxed);
        assert_eq!(frozen.read(0, &mut bytes), Err(-EIO));
    }
}
