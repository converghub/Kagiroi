//! Validate an immutable boot projection and guard access to its retained entries.
use super::boot_files::{FsNode, FsNodeData, FsNodeKind, FsNodes, public_exec_mode};
use abi::boot_view as wire;

pub(crate) fn boot_view_catalog_slot(slots: &[u8], index: u32) -> Option<u32> {
    let index = usize::try_from(index).ok()?;
    Some(u32::from_le_bytes(
        slots.as_chunks::<4>().0.get(index).copied()?,
    ))
}

pub(crate) fn boot_view_catalog_matches(
    view: &abi::boot_view::View,
    slots: &[u8],
    nodes: &FsNodes,
) -> bool {
    if usize::try_from(view.entries()).unwrap_or(0).checked_mul(4) != Some(slots.len()) {
        return false;
    }
    (0..view.entries()).all(|index| {
        let Some((path, node)) =
            boot_view_catalog_slot(slots, index).and_then(|slot| nodes.archive_entry(slot))
        else {
            return false;
        };
        let Some(entry) = view.entry(index) else {
            return false;
        };
        let archived = matches!(node.data, FsNodeData::InitramfsRange { .. });
        view.locate(path.as_bytes()).0 == Some(index)
            && entry.attributes() == attributes(&node)
            && archived == (entry.bits & abi::boot_view::BIT_ARCHIVE != 0)
            && (node.kind != FsNodeKind::Symlink || view.link(index) == Some(node.data.as_slice()))
    })
}

/// A canonical absolute key: `/`, or `/` followed by components that are
/// neither empty, `.` nor `..`. The public root's walk builds only these.
fn boot_view_canonical(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && path[1..]
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")))
}

/// A retained node supplies its own facts, even when no index is mapped.
pub(crate) fn attributes(node: &FsNode) -> wire::Attributes {
    let (uid, gid) = match node.data {
        FsNodeData::InitramfsRange { uid, gid, .. } => (uid, gid),
        FsNodeData::Inline(_) | FsNodeData::Builtin(_) => (0, 0),
    };
    wire::Attributes {
        kind: boot_view_kind(node.kind),
        mode: node.mode,
        uid,
        gid,
        size: node.data.len() as u64,
    }
}

pub(crate) fn boot_view_kind(kind: FsNodeKind) -> u8 {
    match kind {
        FsNodeKind::Dir => abi::boot_view::KIND_DIR,
        FsNodeKind::File => abi::boot_view::KIND_FILE,
        FsNodeKind::Symlink => abi::boot_view::KIND_SYMLINK,
    }
}

/// The canonical part of a key: its components up to the first empty, `.`
/// or `..` one.
fn boot_view_canonical_prefix(path: &str) -> &str {
    let mut end = 0;
    for part in path.split('/').skip(1) {
        if matches!(part, "" | "." | "..") {
            break;
        }
        end += 1 + part.len();
    }
    if end == 0 { "/" } else { &path[..end] }
}

/// Only a reachable, unchanged path yields an open entry; `search`: every
/// ancestor must let others search it (the public root's rule, not the
/// initial root's). The Kernel calls this with the filesystem locked so its
/// mutation marks and node agree.
pub(crate) fn boot_view_open_entry(
    view: &abi::boot_view::View,
    index: u32,
    search: bool,
) -> Result<abi::boot_view::Entry, isize> {
    use abi::boot_view::{KIND_DIR, MARK_SELF};
    use abi::errno::{EACCES, EINVAL, ESTALE};

    let entry = view.entry(index).ok_or(-EINVAL)?;
    let mut at = index;
    let mut node = entry;
    let mut searchable = true;
    loop {
        if view.marks(at) & MARK_SELF != 0 {
            return Err(-ESTALE);
        }
        if at == 0 {
            return if searchable || !search {
                Ok(entry)
            } else {
                Err(-EACCES)
            };
        }
        if node.parent >= at {
            return Err(-ESTALE);
        }
        at = node.parent;
        node = view.entry(at).ok_or(-ESTALE)?;
        if node.kind != KIND_DIR {
            return Err(-ESTALE);
        }
        searchable &= node.mode & 1 != 0;
    }
}

/// The mark a change of the node map at `path` needs (`FsNodes`).
pub(crate) fn boot_view_mark_change(view: &abi::boot_view::ViewMut, path: &str) {
    if boot_view_canonical(path) {
        view.mark_path(path.as_bytes());
    } else {
        // The public root never builds such a key; the other walk sees a
        // directory below its canonical part.
        let (_, deepest) = view
            .view()
            .locate(boot_view_canonical_prefix(path).as_bytes());
        view.mark(deepest, abi::boot_view::MARK_MISSING);
    }
}

/// The kernel returns one publicly traversable boot entry. The native image
/// reader interprets the whole name and the relative or absolute link target.
pub(crate) enum ComponentPayload<'a> {
    Directory,
    Symlink(&'a [u8]),
    Executable(abi::rootfs::MetadataV2),
}

impl ComponentPayload<'_> {
    pub(crate) fn bytes(&self) -> &[u8] {
        match self {
            Self::Directory => &[],
            Self::Symlink(target) => target,
            Self::Executable(metadata) => metadata.bytes(),
        }
    }
}

pub(crate) fn public_component<'a>(
    view: &'a wire::View,
    slots: &[u8],
    nodes: &FsNodes,
    coordinate: u64,
    name: &str,
) -> Result<(abi::rootfs::PublicComponentV2, ComponentPayload<'a>), isize> {
    use abi::{errno, rootfs};
    let revision = view.epoch();
    let parent = if coordinate == rootfs::PUBLIC_COMPONENT_START_V2 {
        0
    } else {
        if (coordinate >> 32) as u32 != revision {
            return Err(-errno::ESTALE);
        }
        coordinate as u32
    };
    let directory = boot_view_open_entry(view, parent, true)?;
    if directory.kind != wire::KIND_DIR {
        return Err(-errno::ENOTDIR);
    }
    if directory.mode & 1 == 0 {
        return Err(-errno::EACCES);
    }
    let entry = view.child(parent, name.as_bytes()).ok_or(-errno::ENOENT)?;
    let node = boot_view_open_entry(view, entry, true)?;
    let (kind, payload) = match node.kind {
        wire::KIND_DIR if node.mode & 1 != 0 => {
            (rootfs::KIND_DIRECTORY_V1, ComponentPayload::Directory)
        }
        wire::KIND_SYMLINK if node.bits & wire::BIT_ARCHIVE != 0 => {
            let target = view.link(entry).ok_or(-errno::ESTALE)?;
            if target.is_empty() {
                return Err(-errno::ENOENT);
            }
            if target.len() > wire::PATH_MAX_V1 {
                return Err(-errno::ENAMETOOLONG);
            }
            (rootfs::KIND_SYMLINK_V1, ComponentPayload::Symlink(target))
        }
        wire::KIND_FILE if public_exec_mode(node.mode) => {
            let slot = boot_view_catalog_slot(slots, entry).ok_or(-errno::ESTALE)?;
            let (path, pinned) = nodes.archive_entry(slot).ok_or(-errno::ESTALE)?;
            let file = pinned.public_executable(path)?;
            let metadata = rootfs::MetadataV2::build(rootfs::MetadataValuesV2 {
                kind: rootfs::KIND_FILE_V1,
                mode: node.mode,
                archive_member: file.slot + 1,
                byte_len: file.bytes.len() as u64,
                view: rootfs::PUBLIC_EXEC_VIEW_V1,
                content_digest: *file.content_digest,
            })
            .map_err(|_| -errno::EIO)?;
            (rootfs::KIND_FILE_V1, ComponentPayload::Executable(metadata))
        }
        _ => return Err(-errno::EACCES),
    };
    Ok((
        rootfs::PublicComponentV2 {
            revision,
            entry,
            kind,
            payload_len: payload.bytes().len() as u32,
        },
        payload,
    ))
}
