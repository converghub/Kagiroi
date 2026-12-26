//! Hold shared allocation sources across child address-space creation.
use super::allocator_provenance_core::AllocationIdentityV1;
use super::page_backing::PAGE_BYTES;
use super::shared_mapping_owner::{SharedMappingAccountingV1, SharedMappingOwnerV1};
use crate::sync::Mutex;
use alloc::{sync::Arc, vec::Vec};

pub(crate) trait SharedPageBacking: SharedMappingAccountingV1 + Send + 'static {
    fn page_identity(&self, index: usize) -> Option<AllocationIdentityV1>;
}

pub(crate) struct PreparedForkSharedMemory<T: SharedPageBacking> {
    maps: Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
    pages: Vec<crate::memory::proc_mem::ForkSharedAllocatorPageV1>,
    populates_on_touch: bool,
}

impl<T: SharedPageBacking> PreparedForkSharedMemory<T>
where
    T::File: Send + 'static,
{
    pub(crate) fn prepare(
        source: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
    ) -> Result<Self, isize> {
        let maps =
            SharedMappingOwnerV1::try_fork_mapset(source).map_err(|_| -abi::errno::ENOMEM)?;
        let snapshot = maps.lock();
        // Eager aliases have a binding per page. Deferred aliases retain their
        // own source across fork, including splits and moves of either kind.
        let populates_on_touch = snapshot.iter().any(|map| map.fault_on_touch);
        let count = snapshot.iter().try_fold(0usize, |n, map| {
            if map.len == 0
                || map.len % PAGE_BYTES != 0
                || map.start % PAGE_BYTES as u64 != 0
                || map.prot & !7 != 0
            {
                return Err(-abi::errno::EBUSY);
            }
            if map.fault_on_touch {
                return Ok(n);
            }
            n.checked_add(map.len / PAGE_BYTES)
                .ok_or(-abi::errno::ENOMEM)
        })?;
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(count)
            .map_err(|_| -abi::errno::ENOMEM)?;
        for map in snapshot.iter() {
            if map.fault_on_touch {
                continue;
            }
            let object = map.obj.lock();
            for n in 0..map.len / PAGE_BYTES {
                let index = map.obj_page_off.checked_add(n).ok_or(-abi::errno::EBUSY)?;
                let allocation = object.page_identity(index).ok_or(-abi::errno::EBUSY)?;
                let va = map
                    .start
                    .checked_add(
                        (n as u64)
                            .checked_mul(PAGE_BYTES as u64)
                            .ok_or(-abi::errno::EBUSY)?,
                    )
                    .ok_or(-abi::errno::EBUSY)?;
                pages.push(crate::memory::proc_mem::ForkSharedAllocatorPageV1 {
                    va,
                    allocation,
                    permissions: map.prot,
                });
            }
        }
        pages.sort_unstable_by_key(|page| page.va);
        crate::memory::proc_mem::ForkSharedAllocatorBindingsV1::from_sorted(&pages)
            .map_err(|_| -abi::errno::EBUSY)?;
        drop(snapshot);
        Ok(Self {
            maps,
            pages,
            populates_on_touch,
        })
    }

    pub(crate) fn bindings(&self) -> crate::memory::proc_mem::ForkSharedAllocatorBindingsV1<'_> {
        // Sorted, exact source bindings were validated before any fork effects.
        let bindings =
            crate::memory::proc_mem::ForkSharedAllocatorBindingsV1::from_sorted(&self.pages)
                .expect("prepared shared fork bindings");
        if self.populates_on_touch {
            return bindings.with_lazy_source(self.maps.clone());
        }
        bindings
    }

    /// Called once the copy is built and before the child can run: the
    /// child's copy of a fork-private owner is dropped, so it lends no page and keeps
    /// none of the parent's connection pages alive.
    pub(crate) fn into_maps(self) -> Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>> {
        SharedMappingOwnerV1::drop_fork_private(&mut self.maps.lock());
        self.maps
    }
}

/// The mapset lends the pages of its own live owners. Each owner keeps its
/// object, and the object keeps every page it ever allocated, for as long as
/// the range is published; only short leaf locks are taken here.
impl<T: SharedPageBacking> crate::memory::proc_mem::LazySharedPageSourceV1
    for Mutex<Vec<SharedMappingOwnerV1<T>>>
where
    T::File: Send + 'static,
{
    fn page_at(
        &self,
        va: u64,
    ) -> Option<(
        crate::memory::allocator_provenance_core::AllocationIdentityV1,
        u32,
    )> {
        let (object, index, ceiling) = SharedMappingOwnerV1::shared_page_at(&self.lock(), va)?;
        let identity = object.lock().page_identity(index)?;
        Some((identity, ceiling))
    }
}
