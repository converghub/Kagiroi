//! Allocator-owned backing for dense and sparse page objects.
use super::allocator_provenance_core::AllocationIdentityV1;
use alloc::vec::Vec;

pub(crate) const PAGE_BYTES: usize = 4096;

#[derive(Debug, Default)]
pub(crate) struct DensePages {
    frames: Vec<AllocationIdentityV1>,
}

impl DensePages {
    pub(crate) fn from_frames(frames: Vec<AllocationIdentityV1>) -> Self {
        Self { frames }
    }

    pub(crate) fn ensure_len(&mut self, bytes: usize) -> Result<(), isize> {
        #[cfg(target_arch = "aarch64")]
        {
            let pages = bytes.div_ceil(PAGE_BYTES);
            let additional = pages.saturating_sub(self.frames.len());
            self.frames
                .try_reserve_exact(additional)
                .map_err(|_| -abi::errno::ENOMEM)?;
            for _ in 0..additional {
                let frame = crate::arch::aarch64::paging::alloc_user_page_typed()
                    .ok_or(-abi::errno::ENOMEM)?;
                self.frames.push(frame);
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        let _ = bytes;
        // Shrinking the logical length retains the frames for the next growth.
        Ok(())
    }

    pub(crate) fn page(&self, index: usize) -> Option<AllocationIdentityV1> {
        self.frames.get(index).copied()
    }
}

impl Drop for DensePages {
    fn drop(&mut self) {
        #[cfg(target_arch = "aarch64")]
        for frame in self.frames.drain(..) {
            crate::arch::aarch64::paging::free_userhi12_page_exact(frame);
        }
    }
}

#[derive(Debug)]
struct Extent {
    first: usize,
    frames: Vec<AllocationIdentityV1>,
}

impl Drop for Extent {
    fn drop(&mut self) {
        #[cfg(target_arch = "aarch64")]
        for frame in self.frames.drain(..) {
            if !crate::arch::aarch64::paging::free_userhi12_page_exact(frame) {
                crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct SparsePages {
    extents: Vec<Extent>,
}

impl SparsePages {
    pub(crate) fn page(&self, index: usize) -> Option<AllocationIdentityV1> {
        let after = self.extents.partition_point(|extent| extent.first <= index);
        let extent = self.extents.get(after.checked_sub(1)?)?;
        extent.frames.get(index - extent.first).copied()
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn reserve(
        &mut self,
        first: usize,
        count: usize,
        limit: usize,
    ) -> Result<(), isize> {
        let end = first.checked_add(count).ok_or(-abi::errno::EINVAL)?;
        let at = self.extents.partition_point(|extent| extent.first < first);
        if self
            .extents
            .get(at)
            .is_some_and(|extent| extent.first == first && extent.frames.len() == count)
        {
            return Ok(());
        }
        if count == 0
            || end > limit
            || self
                .extents
                .get(at)
                .is_some_and(|extent| extent.first < end)
            || at > 0 && self.extents[at - 1].first + self.extents[at - 1].frames.len() > first
        {
            return Err(-abi::errno::EINVAL);
        }
        self.extents
            .try_reserve(1)
            .map_err(|_| -abi::errno::ENOMEM)?;
        let mut extent = Extent {
            first,
            frames: Vec::new(),
        };
        extent
            .frames
            .try_reserve_exact(count)
            .map_err(|_| -abi::errno::ENOMEM)?;
        for _ in 0..count {
            let frame =
                crate::arch::aarch64::paging::alloc_user_page_typed().ok_or(-abi::errno::ENOMEM)?;
            extent.frames.push(frame);
        }
        self.extents.insert(at, extent);
        Ok(())
    }
}
