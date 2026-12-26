//! Read-only page custody for a published boot index.
use super::{
    allocator_provenance_core::AllocationIdentityV1, page_backing::PAGE_BYTES,
    shared_mapping_install, shared_mapping_owner::SharedMappingOwnerV1,
    shared_object::SharedObject,
};
use crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1;
use crate::sync::Mutex;
use abi::boot_view::{View, ViewMut};
use abi::linux_memory::PROT_READ;
use alloc::{sync::Arc, vec::Vec};

type Maps<F> = Arc<Mutex<Vec<SharedMappingOwnerV1<SharedObject<F>>>>>;

pub(crate) struct BootCatalogPages<F> {
    object: Arc<Mutex<SharedObject<F>>>,
    frames: Vec<AllocationIdentityV1>,
    view: ViewMut,
}

impl<F: Clone + Send + 'static> BootCatalogPages<F> {
    pub(crate) fn prepare(index: &[u8]) -> Option<Self> {
        if index.is_empty() {
            return None;
        }
        let frames = crate::arch::aarch64::paging::alloc_user_pages_contiguous_typed(
            index.len().div_ceil(PAGE_BYTES),
        )
        .ok()?;
        let object = SharedObject::from_frames(frames.clone());
        let base = crate::arch::aarch64::paging::phys_to_virt(frames[0].physical_start());
        // SAFETY: the freshly allocated contiguous frames are still private.
        let out = unsafe { core::slice::from_raw_parts_mut(base, index.len()) };
        out.copy_from_slice(index);
        // SAFETY: these same frames stay owned for the lifetime of the view.
        let view = unsafe { ViewMut::new(base, index.len()) }?;
        Some(Self {
            object: Arc::try_new(Mutex::new(object)).ok()?,
            frames,
            view,
        })
    }

    pub(crate) fn view(&self) -> &View {
        self.view.view()
    }

    pub(crate) fn marks(&self) -> &ViewMut {
        &self.view
    }

    pub(crate) fn rounded_bytes(&self) -> usize {
        self.frames.len() * PAGE_BYTES
    }

    pub(crate) fn window(&self, maps: &Maps<F>) -> Option<(u64, usize)> {
        maps.lock()
            .iter()
            .find(|mapping| Arc::ptr_eq(&mapping.obj, &self.object))
            .map(|mapping| (mapping.start, mapping.len))
    }

    pub(crate) fn map(
        &self,
        origin: ProcExecutionAddressIdentityV1,
        maps: &Maps<F>,
    ) -> Result<u64, isize> {
        if let Some((start, _)) = self.window(maps) {
            return Ok(start);
        }
        let mut owner = SharedMappingOwnerV1::try_new_alias(
            0,
            self.rounded_bytes(),
            PROT_READ,
            self.object.clone(),
            0,
        )
        .map_err(shared_mapping_install::owner_errno)?;
        // A fork may retain the same read-only leaves.
        owner.max_prot = PROT_READ;
        shared_mapping_install::map_pinned_alias(origin, 0, owner, &self.frames, maps)
    }

    pub(crate) fn withdraw(&self, pid: u32, maps: &Maps<F>) -> u32 {
        let mut withdrawn = 0;
        while let Some((start, len)) = self.window(maps) {
            if shared_mapping_install::withdraw(pid, start, len, maps).is_err() {
                break;
            }
            withdrawn += 1;
        }
        withdrawn
    }
}
