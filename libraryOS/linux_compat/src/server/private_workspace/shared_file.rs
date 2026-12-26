//! A file whose pages programs map: normal I/O and all aliases address the
//! same bytes; the disk file keeps its ordinary commit, flush and publication
//! protocol.
use super::file::FileData;
use crate::server::lent_pages::LentPages;
use abi::errno::*;
use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;

pub(super) struct SharedFile {
    pub(super) storage: Box<FileData>,
    pages: LentPages,
}

impl SharedFile {
    pub(super) fn promote(data: &mut FileData, scope: u64, inode: u64) -> Result<(), isize> {
        let pages = LentPages::new(scope, inode)?;
        let mut storage = Box::new(FileData::Resident(Vec::new()));
        core::mem::swap(&mut *storage, data);
        *data = FileData::Shared(Self { storage, pages });
        Ok(())
    }

    pub(super) fn held(&self) -> usize {
        self.storage.held() + super::block(size_of::<FileData>()) + self.pages.held()
    }

    pub(super) fn map(
        &mut self,
        range: Range<usize>,
        reserve: impl FnMut([usize; 2]) -> Result<(), isize>,
    ) -> Result<i64, isize> {
        let storage = &self.storage;
        self.pages
            .map_charged(range, storage.len(), reserve, |at, page| {
                storage.read(at, page)
            })
    }

    pub(super) fn read(&self, offset: usize, out: &mut [u8]) -> Result<usize, isize> {
        let n = out.len().min(self.storage.len().saturating_sub(offset));
        self.pages.read(offset, &mut out[..n], |at, bytes| {
            match self.storage.read(at, bytes)? {
                read if read == bytes.len() => Ok(()),
                _ => Err(-EIO),
            }
        })?;
        Ok(n)
    }

    pub(super) fn resize(&mut self, len: usize) -> Result<(), isize> {
        let old = self.storage.len();
        self.storage.resize(len)?;
        self.pages.clear(old.min(len)..old.max(len));
        Ok(())
    }
    pub(super) fn punch(&mut self, start: usize, len: usize) -> Result<(), isize> {
        self.storage.punch_hole(start, len)?;
        let end = start.saturating_add(len).min(self.storage.len());
        self.pages.clear(start..end);
        Ok(())
    }
    pub(super) fn write(&mut self, start: usize, input: &[u8], end: usize) -> Result<(), isize> {
        let old = self.storage.len();
        self.storage.write(start, input, end)?;
        if old < start {
            self.pages.clear(old..start);
        }
        self.pages.store(start, &input[..end - start]);
        Ok(())
    }
    // A still-writable mapping may change again without a syscall. Take a new
    // snapshot on every barrier; retrying after an error covers all spans.
    fn copy_pages(pages: &LentPages, target: &mut FileData) -> Result<(), isize> {
        let max = abi::linux_workspace::BULK_FILE_WRITE_WINDOW;
        let length = target.len();
        let longest = pages.parts().map(|part| part.len()).max().unwrap_or(0);
        let chunk = max.min(longest).min(length);
        if chunk == 0 {
            return Ok(());
        }
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(chunk).map_err(|_| -ENOMEM)?;
        buffer.resize(chunk, 0);
        for part in pages.parts() {
            let end = part.end.min(length);
            for pos in (part.start..end).step_by(chunk) {
                let stop = end.min(pos + chunk);
                let bytes = &mut buffer[..stop - pos];
                pages.load(pos, bytes);
                target.write(pos, bytes, stop)?;
            }
        }
        Ok(())
    }
    pub(super) fn writeback(&mut self, must_detach: bool) -> Result<Option<FileData>, isize> {
        // Refuse new client pins before taking the last snapshot. Otherwise a
        // final store and unmap could race a copy and silently lose that store.
        let exclusive = self.pages.quiesce()?;
        if must_detach && !exclusive {
            return Err(-EBUSY);
        }
        if !self.storage.read_only()
            && let Err(error) = Self::copy_pages(&self.pages, &mut self.storage)
        {
            if exclusive {
                self.pages.resume()?;
            }
            return Err(error);
        }
        if exclusive {
            return Ok(Some(core::mem::replace(
                &mut *self.storage,
                FileData::Resident(Vec::new()),
            )));
        }
        Ok(None)
    }

    pub(super) fn freeze(&self) -> Result<FileData, isize> {
        let mut data = self.storage.freeze()?;
        if !self.storage.read_only() {
            Self::copy_pages(&self.pages, &mut data)?;
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::super::file::PAGE_BYTES;
    use super::*;
    use alloc::vec;
    use core::sync::atomic::Ordering::Relaxed;

    #[test]
    fn failed_writeback_keeps_the_mapped_bytes_for_a_later_barrier() {
        use super::super::file::{Page, WorkspaceDevice, WorkspaceVolume};
        use alloc::sync::Arc;
        use core::sync::atomic::AtomicBool;
        use spin::Mutex;

        struct Disk {
            refuse: AtomicBool,
            pages: Mutex<Vec<Page>>,
        }
        impl WorkspaceDevice for Disk {
            fn read(&self, slot: u32, out: &mut Page) -> Result<(), isize> {
                *out = self.pages.lock()[slot as usize];
                Ok(())
            }
            fn write(&self, slot: u32, data: &Page) -> Result<(), isize> {
                if self.refuse.load(Relaxed) {
                    return Err(-EIO);
                }
                self.pages.lock()[slot as usize] = *data;
                Ok(())
            }
            fn flush(&self) -> Result<(), isize> {
                Ok(())
            }
        }
        let disk = Arc::new(Disk {
            refuse: AtomicBool::new(false),
            pages: Mutex::new(vec![[0; PAGE_BYTES]; 8]),
        });
        let volume = WorkspaceVolume::new(disk.clone(), 8).unwrap();
        let mut file = FileData::new(Some(&volume));
        file.resize(PAGE_BYTES).unwrap();
        file.shared_map(1, 1, 0..PAGE_BYTES, true, |_| Ok(()))
            .unwrap();
        let FileData::Shared(shared) = &file else {
            unreachable!()
        };
        shared.pages.poke(128, b"mapped");
        disk.refuse.store(true, Relaxed);
        assert_eq!(file.sync_shared_pages(), Err(-EIO));
        let mut observed = [0; 6];
        file.read(128, &mut observed).unwrap();
        assert_eq!(&observed, b"mapped");
        disk.refuse.store(false, Relaxed);
        file.sync_shared_pages().unwrap();
        assert!(matches!(file, FileData::Stored(_)));
        assert!(
            disk.pages
                .lock()
                .iter()
                .any(|page| &page[128..134] == b"mapped")
        );
    }

    #[test]
    fn overlapping_mappings_share_visible_bytes_and_flush_only_the_file_length() {
        let len = 3 * PAGE_BYTES + 19;
        let mut file = FileData::Resident(vec![0x43; len]);
        let key = file
            .shared_map(1, 1, PAGE_BYTES..3 * PAGE_BYTES, true, |_| Ok(()))
            .unwrap();
        assert_eq!(file.shared_map(1, 1, 0..len, true, |_| Ok(())), Ok(key));
        let FileData::Shared(shared) = &file else {
            unreachable!()
        };
        assert_eq!(
            shared.pages.parts().map(|part| part.len()).sum::<usize>(),
            4 * PAGE_BYTES
        );
        let pos = PAGE_BYTES + 5;
        shared.pages.poke(pos, b"alias");
        let mut seen = [0; 5];
        assert_eq!(file.read(pos, &mut seen), Ok(5));
        assert_eq!(&seen, b"alias");
        file.write(pos, b"write", pos + 5).unwrap();
        let FileData::Shared(shared) = &file else {
            unreachable!()
        };
        shared.pages.load(pos, &mut seen);
        assert_eq!(&seen, b"write");
        let frozen = file.freeze().unwrap();
        shared.pages.poke(pos, b"later");
        file.sync_shared_pages().unwrap();
        assert!(matches!(file, FileData::Resident(_)));
        assert_eq!(file.len(), len);
        file.read(pos, &mut seen).unwrap();
        assert_eq!(&seen, b"later");
        frozen.read(pos, &mut seen).unwrap();
        assert_eq!(&seen, b"write");
        file.resize(pos).unwrap();
        file.resize(len).unwrap();
        file.read(pos, &mut seen).unwrap();
        assert_eq!(seen, [0; 5]);
    }
}
