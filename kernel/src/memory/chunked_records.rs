//! Fixed-size blocks for dense, pre-reserved ownership records.
use alloc::{collections::TryReserveError, vec::Vec};

pub(crate) const CHUNK_ENTRIES: usize = 128;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum CapacityError {
    CapacityOverflow,
    AllocationFailed,
}

/// Dense page metadata whose payloads never move during growth.
/// The directory may still relocate its small Vec headers. Swap removal keeps
/// its explicit last-row move; neither operation grants or retires authority.
#[derive(Debug)]
pub(crate) struct ChunkedRecords<T> {
    chunks: Vec<Vec<T>>,
    len: usize,
}

impl<T> ChunkedRecords<T> {
    pub(crate) const fn new() -> Self {
        // This inventory stores actual ownership records, never zero-size marks.
        assert!(core::mem::size_of::<T>() != 0);
        Self {
            chunks: Vec::new(),
            len: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn capacity(&self) -> usize {
        self.chunks.len() * CHUNK_ENTRIES
    }

    /// Discard only entirely empty chunks above both live and promised rows.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn trim_spare_after(&mut self, promised_rows: usize) {
        let keep = self.len.max(promised_rows).div_ceil(CHUNK_ENTRIES);
        self.chunks.truncate(keep);
    }

    /// Size of the new row storage, excluding the small directory of chunks.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn additional_row_bytes(&self, pending: usize) -> Option<usize> {
        let required = self.len.checked_add(pending)?;
        required
            .div_ceil(CHUNK_ENTRIES)
            .saturating_sub(self.chunks.len())
            .checked_mul(CHUNK_ENTRIES)?
            .checked_mul(core::mem::size_of::<T>())
    }

    #[cfg(test)]
    pub(super) fn as_ptr(&self) -> *const T {
        self.chunks.first().map_or(
            core::ptr::NonNull::<T>::dangling().as_ptr().cast_const(),
            |chunk| chunk.as_ptr(),
        )
    }

    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        (index < self.len).then(|| &self[index])
    }

    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index < self.len {
            Some(&mut self[index])
        } else {
            None
        }
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + Clone {
        self.chunks
            .iter()
            .take(self.len.div_ceil(CHUNK_ENTRIES))
            .flat_map(|chunk| chunk.iter())
    }

    /// Reserve the entire uncommitted batch before descriptor effects. On Err,
    /// even logical capacity is unchanged: only unpublished empty chunks drop.
    /// After success, a later transaction abort may retain the empty spare.
    pub(crate) fn reserve_slots(&mut self, pending: usize) -> Result<(), CapacityError> {
        self.reserve_with(
            pending,
            |directory, additional| {
                directory
                    .try_reserve(additional)
                    .or_else(|_| directory.try_reserve_exact(additional))
            },
            Vec::try_reserve_exact,
        )
    }

    pub(super) fn reserve_with(
        &mut self,
        pending: usize,
        mut reserve_directory: impl FnMut(&mut Vec<Vec<T>>, usize) -> Result<(), TryReserveError>,
        mut reserve_rows: impl FnMut(&mut Vec<T>, usize) -> Result<(), TryReserveError>,
    ) -> Result<(), CapacityError> {
        use CapacityError::{AllocationFailed, CapacityOverflow};
        if pending <= self.capacity() - self.len {
            return Ok(());
        }
        let needed = self.len.checked_add(pending).ok_or(CapacityOverflow)?;
        let needed_chunks = needed.div_ceil(CHUNK_ENTRIES);
        let capacity = needed_chunks
            .checked_mul(CHUNK_ENTRIES)
            .ok_or(CapacityOverflow)?;
        if capacity
            .checked_mul(core::mem::size_of::<T>())
            .is_none_or(|bytes| bytes > isize::MAX as usize)
        {
            return Err(CapacityOverflow);
        }
        let additional = needed_chunks - self.chunks.len();
        // A page fault usually needs one new chunk. Its local Vec is enough
        // staging until both allocations succeed, with no temporary directory.
        if additional == 1 {
            let mut chunk = Vec::new();
            reserve_rows(&mut chunk, CHUNK_ENTRIES).map_err(|_| AllocationFailed)?;
            assert!(chunk.capacity() >= CHUNK_ENTRIES);
            reserve_directory(&mut self.chunks, 1).map_err(|_| AllocationFailed)?;
            assert!(self.chunks.len() < self.chunks.capacity());
            self.chunks.push(chunk);
            return Ok(());
        }
        let mut prepared = Vec::new();
        reserve_directory(&mut prepared, additional).map_err(|_| AllocationFailed)?;
        assert!(prepared.capacity() >= additional);
        for _ in 0..additional {
            let mut chunk = Vec::new();
            reserve_rows(&mut chunk, CHUNK_ENTRIES).map_err(|_| AllocationFailed)?;
            assert!(chunk.capacity() >= CHUNK_ENTRIES);
            prepared.push(chunk);
        }
        reserve_directory(&mut self.chunks, additional).map_err(|_| AllocationFailed)?;
        assert!(self.chunks.capacity() - self.chunks.len() >= additional);
        self.chunks.append(&mut prepared);
        Ok(())
    }

    /// Consume all live records in insertion order, or in reverse for rollback.
    /// Moving the chunks also releases their payload storage as they are drained.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn drain_all(&mut self) -> impl DoubleEndedIterator<Item = T> {
        self.len = 0;
        core::mem::take(&mut self.chunks).into_iter().flatten()
    }

    /// The caller has already reserved every row before its effects begin.
    pub(crate) fn push_reserved(&mut self, value: T) {
        assert!(self.len < self.capacity());
        let chunk = &mut self.chunks[self.len / CHUNK_ENTRIES];
        assert_eq!(chunk.len(), self.len % CHUNK_ENTRIES);
        assert!(chunk.len() < chunk.capacity());
        chunk.push(value);
        self.len += 1;
    }

    /// Return exactly one owner without allocating or dropping its payload.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn swap_remove(&mut self, index: usize) -> T {
        assert!(index < self.len);
        self.len -= 1;
        let last = self.chunks[self.len / CHUNK_ENTRIES]
            .pop()
            .expect("dense dependency inventory");
        if index == self.len {
            last
        } else {
            core::mem::replace(
                &mut self.chunks[index / CHUNK_ENTRIES][index % CHUNK_ENTRIES],
                last,
            )
        }
    }

    /// Drop a logical suffix while preserving all allocated row storage.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn truncate(&mut self, len: usize) {
        if len >= self.len {
            return;
        }
        let first = len / CHUNK_ENTRIES;
        let stop = self.len.div_ceil(CHUNK_ENTRIES);
        for (offset, chunk) in self.chunks[first..stop].iter_mut().enumerate() {
            let start = (first + offset) * CHUNK_ENTRIES;
            chunk.truncate(len.saturating_sub(start));
        }
        self.len = len;
    }
}

impl<T> core::ops::Index<usize> for ChunkedRecords<T> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        assert!(index < self.len);
        &self.chunks[index / CHUNK_ENTRIES][index % CHUNK_ENTRIES]
    }
}

impl<T> core::ops::IndexMut<usize> for ChunkedRecords<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        assert!(index < self.len);
        &mut self.chunks[index / CHUNK_ENTRIES][index % CHUNK_ENTRIES]
    }
}

/// A linear hash directory for dense, pre-reserved page records. A head is
/// encoded as slot + 1; zero is empty. Only the caller's rows own resources.
/// Growth splits one old chain at a time, leaving all other records in place.
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct PageHashDirectory {
    heads: ChunkedRecords<u32>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl PageHashDirectory {
    pub(super) const fn new() -> Self {
        Self {
            heads: ChunkedRecords::new(),
        }
    }

    fn bucket(&self, hash: u64) -> usize {
        let count = self.heads.len();
        let width = count.next_power_of_two();
        let slot = (hash as usize) & (width - 1);
        if slot < count { slot } else { slot - width / 2 }
    }

    pub(super) fn head(&self, hash: u64) -> u32 {
        if self.heads.len() == 0 {
            return 0;
        }
        self.heads[self.bucket(hash)]
    }

    pub(super) fn head_mut(&mut self, hash: u64) -> &mut u32 {
        let bucket = self.bucket(hash);
        &mut self.heads[bucket]
    }

    pub(super) fn prepend(&mut self, hash: u64, link: u32) -> u32 {
        core::mem::replace(self.head_mut(hash), link)
    }

    /// Reserve all head space before splitting. After success inserting the
    /// promised records, removing them or rekeying them needs no allocation.
    pub(super) fn reserve_for(
        &mut self,
        rows: usize,
        mut reinsert_chain: impl FnMut(&mut Self, u32),
    ) -> Result<(), CapacityError> {
        let wanted = rows.div_ceil(4);
        if wanted <= self.heads.len() {
            return Ok(());
        }
        self.heads.reserve_slots(wanted - self.heads.len())?;
        while self.heads.len() < wanted {
            let new = self.heads.len();
            self.heads.push_reserved(0);
            if new > 0 {
                // The new bucket is the upper half of exactly one old bucket.
                let split = new ^ (1 << new.ilog2());
                let old = core::mem::take(&mut self.heads[split]);
                if old != 0 {
                    reinsert_chain(self, old);
                }
            }
        }
        Ok(())
    }
}

/// Mix all key bits before using the low directory bits. Sequential pages of
/// unrelated owners or root generations must not create identical chains.
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) fn mix_page_key(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

// Like Vec, equality compares the logical records, including their order.
// Unpublished capacity retained after an aborted reservation is immaterial.
#[cfg(test)]
impl<T: PartialEq> PartialEq for ChunkedRecords<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

#[cfg(test)]
impl<T: Clone> Clone for ChunkedRecords<T> {
    fn clone(&self) -> Self {
        let mut copy = Self::new();
        copy.reserve_slots(self.capacity()).unwrap();
        for row in self.iter() {
            copy.push_reserved(row.clone());
        }
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::{CapacityError, ChunkedRecords};
    use alloc::vec::Vec;

    #[test]
    fn one_chunk_growth_only_publishes_after_rows_and_directory_are_reserved() {
        let rejected_reservation = || Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err();
        let mut registry = ChunkedRecords::<usize>::new();
        registry.reserve_slots(1).unwrap();
        let live = registry.capacity();
        for value in 0..live {
            registry.push_reserved(value);
        }
        let first = &registry[0] as *const usize;
        for fail_rows in [true, false] {
            let result = registry.reserve_with(
                1,
                |_, n| {
                    assert!(!fail_rows);
                    assert_eq!(n, 1);
                    Err(rejected_reservation())
                },
                |rows, count| {
                    if fail_rows {
                        Err(rejected_reservation())
                    } else {
                        rows.try_reserve_exact(count)
                    }
                },
            );
            assert_eq!(result, Err(CapacityError::AllocationFailed));
            assert_eq!((registry.len(), registry.capacity()), (live, live));
            assert_eq!(&registry[0] as *const usize, first);
        }
        registry.reserve_slots(1).unwrap();
        registry.push_reserved(live);
        assert!(registry.iter().copied().eq(0..=live));
    }
}
