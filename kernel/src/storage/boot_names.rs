//! Resolve only within the retained boot names and before a private leaf.
#[cfg(not(test))]
use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind},
    boot_namespace::BootNamespace,
    name_walk,
};
#[cfg(test)]
use crate::{
    boot_files::{FsNode, FsNodeData, FsNodeKind},
    boot_namespace::BootNamespace,
    name_walk,
};
use alloc::{string::String, vec::Vec};
use name_walk::PathIdentity;

pub(crate) fn resolve_path_components_with_fs_mode(
    fs: &BootNamespace,
    base: &str,
    raw: &str,
    follow_final: bool,
    max_depth: usize,
    allow_missing_tail: bool,
) -> Result<String, isize> {
    name_walk::resolve_path_components_with_fs_mode(
        &fs.nodes,
        base,
        raw,
        follow_final,
        max_depth,
        allow_missing_tail,
    )
}

pub(crate) fn linux_compat_ephemeral_private_leaf_path_identity_conflicts_with_fs_v1(
    fs: &BootNamespace,
    identity: &PathIdentity,
) -> bool {
    fs.private_names
        .blocks_lookup(&identity.namespace_identities())
}

pub(crate) fn linux_compat_path_identity_with_fs_v1(
    fs: &BootNamespace,
    base: &str,
    requested: &str,
) -> Result<PathIdentity, isize> {
    name_walk::protected_path_identity(&fs.nodes, base, requested)
}

pub(crate) fn get_node_with_fs(fs: &BootNamespace, path: &str) -> Option<FsNode> {
    fs.nodes.get(path).map(alloc::borrow::Cow::into_owned)
}

pub(crate) fn is_dir_with_fs(fs: &BootNamespace, path: &str) -> bool {
    fs.nodes.contains_directory(path)
}

/// Snapshot a raw Linux fallback lookup before taking any descriptor locks.
pub(crate) fn initial_lookup(
    fs: &BootNamespace,
    base: &str,
    raw: &str,
    follow: bool,
) -> Result<(String, Option<FsNode>, bool), isize> {
    let path = resolve_path_components_with_fs_mode(fs, base, raw, follow, 8, false)?;
    let identity = linux_compat_path_identity_with_fs_v1(fs, base, raw)?;
    let leaf = identity.resolved();
    let private =
        fs.private_names.generation(leaf).is_some() && identity.is_exact_private_leaf(leaf);
    if !private
        && linux_compat_ephemeral_private_leaf_path_identity_conflicts_with_fs_v1(&fs, &identity)
    {
        return Err(-abi::errno::EPERM);
    }
    let node = get_node_with_fs(fs, &path).or_else(|| {
        is_dir_with_fs(fs, &path).then(|| FsNode {
            kind: FsNodeKind::Dir,
            data: FsNodeData::Inline(Vec::new()),
            mode: 0o755,
        })
    });
    Ok((path, node, private))
}
