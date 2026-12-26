//! Owned page identities, irreversible seals and the lifetime of file aliases.
use super::allocator_provenance_core::AllocationIdentityV1;
use super::page_backing::{DensePages, PAGE_BYTES, SparsePages};
use super::shared_mapping_fork::SharedPageBacking;
use super::shared_mapping_owner;
use crate::cap::credentials::Credentials;
use crate::sync::Mutex;
use abi::linux_workspace::WorkspaceIdentity;
use alloc::{string::String, sync::Arc, vec::Vec};
use core::{fmt, marker::PhantomData};

const F_SEAL_SEAL: u32 = 0x0001;
const F_SEAL_SHRINK: u32 = 0x0002;
const F_SEAL_GROW: u32 = 0x0004;
const F_SEAL_WRITE: u32 = 0x0008;
const F_SEAL_FUTURE_WRITE: u32 = 0x0010;
const F_SEAL_KNOWN_MASK: u32 =
    F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_FUTURE_WRITE;

pub(crate) struct SharedObject<F> {
    name: String,
    file: PhantomData<F>,
    private_memfd_owner: Option<(u32, u32)>,
    scoped: Option<SparseBacking>,
    size: usize,
    // Long-lived ownership keeps the generation-bound identity, never a raw PA.
    pages: DensePages,
    seals: u32,
    writable_map_bytes: usize,
}

#[derive(Debug)]
struct SparseBacking {
    scope: WorkspaceIdentity,
    inode: u64,
    aliases: Arc<()>,
    admits_aliases: bool,
    pages: SparsePages,
}

impl<F> fmt::Debug for SharedObject<F> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedObject")
            .field("name", &self.name)
            .field("scoped", &self.scoped)
            .field("size", &self.size)
            .field("seals", &self.seals)
            .finish_non_exhaustive()
    }
}

impl<F> SharedObject<F> {
    pub(crate) fn new(name: String, allow_sealing: bool) -> Self {
        Self {
            name,
            file: PhantomData,
            private_memfd_owner: None,
            scoped: None,
            size: 0,
            pages: DensePages::default(),
            seals: if allow_sealing { 0 } else { F_SEAL_SEAL },
            writable_map_bytes: 0,
        }
    }

    pub(crate) fn from_frames(frames: Vec<AllocationIdentityV1>) -> Self {
        let mut object = Self::new(String::new(), false);
        object.size = frames.len() * PAGE_BYTES;
        object.pages = DensePages::from_frames(frames);
        object
    }

    pub(crate) fn new_scoped(scope: WorkspaceIdentity, inode: u64) -> Self {
        let mut object = Self::new(String::new(), false);
        object.scoped = Some(SparseBacking {
            scope,
            inode,
            aliases: Arc::new(()),
            admits_aliases: true,
            pages: SparsePages::default(),
        });
        object
    }

    pub(crate) fn reserve_extent(
        &mut self,
        offset: usize,
        len: usize,
        page_limit: usize,
    ) -> Result<(), isize> {
        let end = offset.checked_add(len).ok_or(-abi::errno::EINVAL)?;
        if len == 0 || offset % PAGE_BYTES != 0 || len % PAGE_BYTES != 0 {
            return Err(-abi::errno::EINVAL);
        }
        let backing = self.scoped.as_mut().ok_or(-abi::errno::ESTALE)?;
        backing
            .pages
            .reserve(offset / PAGE_BYTES, len / PAGE_BYTES, page_limit)?;
        self.size = self.size.max(end);
        Ok(())
    }

    pub(crate) fn scope(&self) -> Option<WorkspaceIdentity> {
        self.scoped.as_ref().map(|backing| backing.scope)
    }

    pub(crate) fn set_lending(&mut self, resume: bool) -> Result<bool, isize> {
        let backing = self.scoped.as_mut().ok_or(-abi::errno::ESTALE)?;
        if resume {
            backing.admits_aliases = true;
            return Ok(false);
        }
        if Arc::strong_count(&backing.aliases) != 1 {
            return Ok(false);
        }
        backing.admits_aliases = false;
        Ok(true)
    }

    pub(crate) fn retain_lending(&self, inode: u64) -> Result<Arc<()>, isize> {
        let backing = self.scoped.as_ref().ok_or(-abi::errno::ESTALE)?;
        if backing.inode != inode || !backing.admits_aliases {
            return Err(-abi::errno::ESTALE);
        }
        Ok(backing.aliases.clone())
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn set_owner(&mut self, owner: (u32, u32)) {
        self.private_memfd_owner = Some(owner);
    }

    pub(crate) fn owned_by(&self, owner: (u32, u32)) -> bool {
        self.private_memfd_owner == Some(owner)
    }

    pub(crate) fn len(&self) -> usize {
        self.size
    }

    pub(crate) fn accessible_memfd(&self, creds: Credentials) -> bool {
        creds == Credentials::default() || self.owned_by((creds.uid.effective, creds.gid.effective))
    }

    pub(crate) fn seals(&self) -> u32 {
        self.seals
    }

    pub(crate) fn add_seals(&mut self, seals: u32) -> Result<(), isize> {
        if (seals & !F_SEAL_KNOWN_MASK) != 0 {
            return Err(-abi::errno::EINVAL);
        }
        if (self.seals & F_SEAL_SEAL) != 0 {
            return Err(-abi::errno::EPERM);
        }
        if (seals & F_SEAL_WRITE) != 0 && self.writable_map_bytes != 0 {
            return Err(-abi::errno::EBUSY);
        }
        self.seals |= seals;
        Ok(())
    }

    pub(crate) fn write_sealed(&self) -> bool {
        (self.seals & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE)) != 0
    }

    fn note_mapping(&mut self, prot: u32, len: usize) {
        self.writable_map_bytes =
            shared_mapping_owner::retain_writable_bytes(self.writable_map_bytes, prot, len)
                .expect("SHM writable alias owner overflow");
    }

    fn note_unmapping(&mut self, prot: u32, len: usize) {
        self.writable_map_bytes =
            shared_mapping_owner::release_writable_bytes(self.writable_map_bytes, prot, len)
                .expect("SHM writable alias owner underflow");
    }

    pub(crate) fn ensure_len(&mut self, new_len: usize) -> Result<(), isize> {
        if self.scoped.is_some() {
            return if new_len <= self.size {
                Ok(())
            } else {
                Err(-abi::errno::EINVAL)
            };
        }
        if new_len > self.size && (self.seals & F_SEAL_GROW) != 0 {
            return Err(-abi::errno::EPERM);
        }
        if new_len < self.size && (self.seals & F_SEAL_SHRINK) != 0 {
            return Err(-abi::errno::EPERM);
        }
        self.pages.ensure_len(new_len)?;
        self.size = new_len;
        Ok(())
    }

    /// Snapshot the held frames before a caller delivers bytes to its address space.
    pub(crate) fn read_at(&self, offset: usize, count: usize) -> Result<Vec<u8>, isize> {
        let take = count.min(self.size.saturating_sub(offset));
        let mut data = Vec::new();
        data.try_reserve_exact(take)
            .map_err(|_| -abi::errno::ENOMEM)?;
        data.resize(take, 0);
        self.visit(offset, take, |source, range| {
            // SAFETY: the visitor bounds the slice to a retained frame.
            let source = unsafe { core::slice::from_raw_parts(source, range.len()) };
            data[range].copy_from_slice(source);
        })?;
        Ok(data)
    }

    pub(crate) fn write_at(&mut self, offset: usize, bytes: &[u8]) -> Result<(), isize> {
        if self.write_sealed() {
            return Err(-abi::errno::EPERM);
        }
        let end = offset.checked_add(bytes.len()).ok_or(-abi::errno::EINVAL)?;
        if end > self.size {
            self.ensure_len(end)?;
        }
        self.visit(offset, bytes.len(), |destination, range| {
            // SAFETY: the visitor bounds the slice to a retained frame.
            let destination = unsafe { core::slice::from_raw_parts_mut(destination, range.len()) };
            destination.copy_from_slice(&bytes[range]);
        })
    }

    /// Bounds every slice by a live retained frame. A user copy happens only
    /// after the caller has released this object's lock.
    fn visit(
        &self,
        mut offset: usize,
        count: usize,
        mut visit: impl FnMut(*mut u8, core::ops::Range<usize>),
    ) -> Result<(), isize> {
        let mut copied = 0;
        while copied < count {
            let page_off = offset % PAGE_BYTES;
            let chunk = (count - copied).min(PAGE_BYTES - page_off);
            let physical = self
                .page_phys(offset / PAGE_BYTES)
                .ok_or(-abi::errno::EFAULT)?;
            let page = crate::arch::aarch64::paging::phys_to_virt(physical);
            // SAFETY: offset and chunk stay inside the page held by this object.
            visit(unsafe { page.add(page_off) }, copied..copied + chunk);
            copied += chunk;
            offset += chunk;
        }
        Ok(())
    }

    pub(crate) fn page_phys(&self, page_index: usize) -> Option<u64> {
        self.page_identity(page_index)
            .map(|identity| identity.physical_start())
    }

    pub(crate) fn page_identity(
        &self,
        index: usize,
    ) -> Option<crate::memory::allocator_provenance_core::AllocationIdentityV1> {
        match &self.scoped {
            Some(backing) => backing.pages.page(index),
            None => self.pages.page(index),
        }
    }
}

impl<F: Clone> shared_mapping_owner::SharedMappingAccountingV1 for SharedObject<F> {
    type File = F;
    fn retain_mapping(&mut self, prot: u32, len: usize) {
        self.note_mapping(prot, len);
    }
    fn release_mapping(&mut self, prot: u32, len: usize) {
        self.note_unmapping(prot, len);
    }
    fn permits_new_writable_mapping(&self) -> bool {
        !self.write_sealed()
    }
}

/// Pins the object, and hence its allocation identities, through the device's
/// UNMAP acknowledgement. A logical resize never frees resident pages.
#[cfg(target_arch = "aarch64")]
impl<F: Send> crate::iommu::dma::SharedDmaBacking for Mutex<SharedObject<F>> {
    fn read_prefix(&self, offset: u64, bytes: u64) -> Option<(u64, u64, u64, u64)> {
        let file = self.lock();
        shared_mapping_owner::shared_read_prefix(
            offset,
            bytes,
            file.len() as u64,
            abi::iommu_control::MAX_DMA_REGISTRATION_PAGES_V2 as u64,
            |i| file.page_phys(i),
        )
    }
}

#[cfg(target_arch = "aarch64")]
impl<F: Clone + Send + 'static> SharedPageBacking for SharedObject<F> {
    fn page_identity(
        &self,
        index: usize,
    ) -> Option<crate::memory::allocator_provenance_core::AllocationIdentityV1> {
        SharedObject::page_identity(self, index)
    }
}
