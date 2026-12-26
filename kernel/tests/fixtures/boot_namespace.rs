// The host fixture supplies a change observer. Production supplies its
// own observer when publishing the resident catalog.
pub use crate::boot_files::{FsNode, FsNodeData, FsNodeKind};
pub(crate) use crate::boot_namespace::BootNamespace as KernelFs;

impl Default for KernelFs {
    fn default() -> Self {
        Self::new(fs_nodes_changed)
    }
}

impl KernelFs {
    pub(crate) fn ensure_root(&mut self) {
        if !self.nodes.contains_key("/") {
            self.nodes.insert(
                "/".to_string(),
                FsNode {
                    kind: FsNodeKind::Dir,
                    data: FsNodeData::Inline(Vec::new()),
                    mode: 0o755,
                },
            );
        }
    }
}
