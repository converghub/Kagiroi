//! Publish and retain the native boot index and the exact extents it names.
use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind, FsNodes},
    boot_index_view::{self, ComponentPayload},
};
use crate::memory::boot_catalog_pages::BootCatalogPages;
use abi::boot_view as wire;
use abi::errno::{EACCES, ESTALE};
use alloc::string::String;

pub(crate) struct PublishedBootIndex<F> {
    pub(crate) pages: BootCatalogPages<F>,
    slots: &'static [u8],
}

impl<F: Clone + Send + 'static> PublishedBootIndex<F> {
    pub(crate) fn prepare(
        index: &[u8],
        slots: &'static [u8],
        nodes: &FsNodes,
        overrides: &[String],
    ) -> Option<Self> {
        let pages = BootCatalogPages::prepare(index)?;
        if !boot_index_view::boot_view_catalog_matches(pages.view(), slots, nodes) {
            return None;
        }
        for path in overrides {
            boot_index_view::boot_view_mark_change(pages.marks(), path);
        }
        Some(Self { pages, slots })
    }

    pub(crate) fn note_change(&self, path: &str) {
        boot_index_view::boot_view_mark_change(self.pages.marks(), path);
        self.invalidate();
    }

    pub(crate) fn invalidate(&self) {
        self.pages.marks().bump_epoch();
    }

    /// A grant already retains these executable bytes. Publish no alternate
    /// name, extent, slot, or pointer identity for it.
    pub(crate) fn pinned_entry(
        &self,
        nodes: &FsNodes,
        path: &str,
        bytes: &'static [u8],
    ) -> Option<u32> {
        let (index, _) = self.pages.view().locate(path.as_bytes());
        let index = index.filter(|index| *index != 0)?;
        let (name, node) = self.node(nodes, index)?;
        match node.data {
            FsNodeData::InitramfsRange { bytes: source, .. }
                if node.kind == FsNodeKind::File
                    && name == path
                    && core::ptr::eq(source, bytes) =>
            {
                Some(index)
            }
            _ => None,
        }
    }

    pub(crate) fn public_component(
        &self,
        nodes: &FsNodes,
        coordinate: u64,
        name: &str,
    ) -> Result<(abi::rootfs::PublicComponentV2, ComponentPayload<'_>), isize> {
        boot_index_view::public_component(self.pages.view(), self.slots, nodes, coordinate, name)
    }

    /// Resolve a retained index entry under the same name-tree guard as its
    /// change marks. The supplied access scope determines whether each
    /// ancestor must be public.
    pub(crate) fn open(
        &self,
        nodes: &FsNodes,
        index: u32,
        flags: u32,
        public: bool,
    ) -> Result<(&'static str, FsNode), isize> {
        let entry = boot_index_view::boot_view_open_entry(self.pages.view(), index, public)?;
        if let Some(errno) = wire::open_refusal(&entry, flags) {
            return Err(-(errno as isize));
        }
        if public && entry.kind != wire::KIND_DIR && entry.bits & wire::BIT_ARCHIVE == 0 {
            return Err(-EACCES);
        }
        self.node(nodes, index).ok_or(-ESTALE)
    }

    fn node(&self, nodes: &FsNodes, index: u32) -> Option<(&'static str, FsNode)> {
        let slot = boot_index_view::boot_view_catalog_slot(self.slots, index)?;
        nodes.archive_entry(slot)
    }
}
