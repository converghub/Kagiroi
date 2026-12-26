//! Immutable boot extents and the live overrides that shadow their names.
use alloc::{collections::BTreeMap, string::String, vec::Vec};

const DIRECTORY_MODE: u32 = 0o040000;
const SYMBOLIC_LINK_MODE: u32 = 0o120000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsNodeKind {
    File,
    Dir,
    Symlink,
}

#[derive(Clone, Debug)]
pub enum FsNodeData {
    Inline(Vec<u8>),
    Builtin(&'static [u8]),
    InitramfsRange {
        slot: u32,
        bytes: &'static [u8],
        content_digest: &'static [u8; 32],
        uid: u32,
        gid: u32,
        readonly_export: bool,
    },
}

impl FsNodeData {
    #[inline]
    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline(bytes) => bytes.as_slice(),
            Self::Builtin(bytes) | Self::InitramfsRange { bytes, .. } => bytes,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FsNode {
    pub kind: FsNodeKind,
    pub data: FsNodeData,
    pub mode: u32,
}

/// Each field comes from the same mounted regular file. Neither an inline
/// override nor a built-in byte slice carries an archive grant.
pub(crate) struct ArchiveFile {
    pub(crate) slot: u32,
    pub(crate) bytes: &'static [u8],
    pub(crate) content_digest: &'static [u8; 32],
    pub(crate) readonly_export: bool,
}

impl FsNode {
    pub(crate) fn archive_file(&self) -> Result<ArchiveFile, isize> {
        if self.kind != FsNodeKind::File {
            return Err(-abi::errno::EACCES);
        }
        let FsNodeData::InitramfsRange {
            slot,
            bytes,
            content_digest,
            readonly_export,
            ..
        } = self.data
        else {
            return Err(-abi::errno::EACCES);
        };
        Ok(ArchiveFile {
            slot,
            bytes,
            content_digest,
            readonly_export,
        })
    }

    pub(crate) fn public_executable(&self, path: &str) -> Result<ArchiveFile, isize> {
        if path == "/tmp" || path.starts_with("/tmp/") || !public_exec_mode(self.mode) {
            return Err(-abi::errno::EACCES);
        }
        self.archive_file()
    }
}

pub(crate) fn public_exec_mode(mode: u32) -> bool {
    mode & 0o005 == 0o005 && mode & 0o6000 == 0
}

pub(crate) fn directory_prefix(path: &str) -> String {
    let mut prefix = String::with_capacity(path.len() + 1);
    prefix.push_str(path);
    if !path.ends_with('/') {
        prefix.push('/');
    }
    prefix
}

/// Live changes over the read-only catalog produced by LinuxCompat. The
/// catalog keeps the archive's names and extents in borrowed memory. Only
/// new or overridden nodes need a mutable kernel entry.
pub struct FsNodes {
    on_change: fn(&str),
    archive: Option<BootCatalog>,
    changes: BTreeMap<String, FsNode>,
}

#[derive(Clone, Copy)]
struct BootCatalog {
    names: abi::boot_archive::Catalog<'static>,
    bytes: &'static [u8],
}

impl BootCatalog {
    fn node(self, entry: abi::boot_archive::Record<'static>) -> FsNode {
        let kind = match (
            entry.archived || entry.builtin.is_some(),
            entry.mode & 0o170000,
        ) {
            (false, _) | (true, DIRECTORY_MODE) => FsNodeKind::Dir,
            (true, SYMBOLIC_LINK_MODE) => FsNodeKind::Symlink,
            _ => FsNodeKind::File,
        };
        let data = if entry.archived {
            // Catalog::record bound this extent to the exact mounted archive.
            let offset = entry.offset as usize;
            FsNodeData::InitramfsRange {
                slot: entry.slot,
                bytes: &self.bytes[offset..offset + entry.len as usize],
                content_digest: entry.content_digest,
                uid: entry.uid,
                gid: entry.gid,
                readonly_export: entry.readonly_export,
            }
        } else if let Some(bytes) = entry.builtin {
            FsNodeData::Builtin(bytes)
        } else {
            FsNodeData::Inline(Vec::new())
        };
        FsNode {
            kind,
            data,
            mode: entry.node_mode(),
        }
    }
}

impl FsNodes {
    pub const fn with_observer(on_change: fn(&str)) -> Self {
        Self {
            on_change,
            archive: None,
            changes: BTreeMap::new(),
        }
    }

    /// Publish a catalog only for the immutable bytes it describes.
    pub fn mount_archive(
        &mut self,
        archive: &'static [u8],
        catalog: &'static [u8],
        digest: [u8; 32],
    ) -> Option<()> {
        if self.archive.is_some() {
            return None;
        }
        let names = abi::boot_archive::Catalog::new(catalog, archive.len())?;
        if *names.archive_digest() != digest {
            return None;
        }
        self.archive = Some(BootCatalog {
            names,
            bytes: archive,
        });
        Some(())
    }

    pub fn get(&self, path: &str) -> Option<alloc::borrow::Cow<'_, FsNode>> {
        use alloc::borrow::Cow;

        if let Some(change) = self.changes.get(path) {
            return Some(Cow::Borrowed(change));
        }
        let archive = self.archive?;
        archive
            .names
            .get(path)
            .map(|entry| Cow::Owned(archive.node(entry)))
    }

    pub fn archive_entry(&self, slot: u32) -> Option<(&'static str, FsNode)> {
        let archive = self.archive?;
        let entry = archive.names.record(slot)?;
        Some((entry.path, archive.node(entry)))
    }

    pub(crate) fn contains_directory(&self, path: &str) -> bool {
        if let Some(node) = self.get(path) {
            return node.kind == FsNodeKind::Dir;
        }
        let prefix = directory_prefix(path);
        self.range_from(&prefix)
            .next()
            .is_some_and(|(key, _)| key.starts_with(&prefix))
    }

    /// Retain only an unchanged, exact archive extent, including empty ones.
    pub(crate) fn retains_archive_node(&self, path: &str, pinned: &FsNode) -> bool {
        matches!((&pinned.data, self.get(path).as_deref()),
            (FsNodeData::InitramfsRange { bytes: old, .. }, Some(current))
                if current.kind == pinned.kind
                    && matches!(current.data, FsNodeData::InitramfsRange { bytes, .. } if core::ptr::eq(bytes, *old)))
    }

    /// Expose immediate named children in catalog order, including implicit
    /// directories. Presentation entries belong to the caller.
    pub(crate) fn directory_entries<'a>(&'a self, path: &str) -> Vec<(&'a str, FsNodeKind)> {
        let mut names = alloc::vec![(".", FsNodeKind::Dir), ("..", FsNodeKind::Dir)];
        names.extend(self.children(path));
        names
    }

    pub(crate) fn children<'a>(&'a self, path: &str) -> Vec<(&'a str, FsNodeKind)> {
        let prefix = directory_prefix(path);
        let mut names = Vec::new();
        let mut implicit_directory = false;
        let mut range = self.range_from(&prefix);
        let mut past = String::new();
        while let Some((key, node)) = range.next() {
            let Some(rest) = key.strip_prefix(&prefix) else {
                break;
            };
            let Some((child, _)) = rest.split_once('/') else {
                if !rest.is_empty() {
                    names.push((rest, node.kind));
                }
                continue;
            };
            if child.is_empty() {
                continue;
            }
            // Explicit objects were already visited in key order. Only a directory
            // without its own entry can appear after a lexically later sibling.
            let direct = &key[..prefix.len() + child.len()];
            if !self.contains_key(direct) {
                names.push((child, FsNodeKind::Dir));
                implicit_directory = true;
            }
            // All keys starting with "child/" contribute exactly the same name.
            // Replacing the final slash by its byte successor gives the first
            // possible key after that subtree, including a sibling named "child0".
            past.clear();
            past.push_str(&prefix);
            past.push_str(child);
            past.push(char::from(b'/' + 1));
            range = self.range_from(&past);
        }
        if implicit_directory {
            names.sort_unstable_by(|a, b| a.0.cmp(b.0));
        }
        names
    }

    /// Retain a file only at the exact unshadowed archive member and digest.
    pub(crate) fn archive_member_bytes(
        &self,
        member: u32,
        expected: &[u8; 32],
    ) -> Result<&'static [u8], isize> {
        use abi::errno::{EINVAL, ENOENT, ESTALE};

        let slot = member.checked_sub(1).ok_or(-EINVAL)?;
        let (path, pinned) = self.archive_entry(slot).ok_or(-ENOENT)?;
        let ArchiveFile {
            bytes,
            content_digest,
            ..
        } = pinned.archive_file()?;
        if content_digest != expected || !self.retains_archive_node(path, &pinned) {
            return Err(-ESTALE);
        }
        for (end, _) in path.match_indices('/').skip(1) {
            if !self.contains_directory(&path[..end]) {
                return Err(-ESTALE);
            }
        }
        Ok(bytes)
    }

    pub fn contains_key(&self, path: &str) -> bool {
        self.get(path).is_some()
    }

    pub fn insert(&mut self, path: String, node: FsNode) {
        (self.on_change)(&path);
        self.changes.insert(path, node);
    }

    /// Test fixtures can retire an injected node. The archive is read-only.
    #[cfg(test)]
    pub fn remove(&mut self, path: &str) {
        if self.changes.contains_key(path) {
            (self.on_change)(path);
            self.changes.remove(path);
        }
    }

    /// Merge the sorted ranges. An override consumes the matching archive
    /// key, so listing agrees with point lookup.
    pub fn range_from<'a>(
        &'a self,
        start: &str,
    ) -> impl Iterator<Item = (&'a str, alloc::borrow::Cow<'a, FsNode>)> + use<'a> {
        use alloc::borrow::Cow;
        use core::ops::Bound::{Included, Unbounded};

        let mut changes = self
            .changes
            .range::<str, _>((Included(start), Unbounded))
            .peekable();
        let mut archived = self
            .archive
            .map(|archive| {
                archive
                    .names
                    .from_path(start)
                    .map(move |entry| (entry.path, archive.node(entry)))
            })
            .into_iter()
            .flatten()
            .peekable();
        core::iter::from_fn(move || {
            let Some(&(path, _)) = changes.peek() else {
                return archived.next().map(|(path, node)| (path, Cow::Owned(node)));
            };
            if let Some((archived_path, _)) = archived.peek() {
                match archived_path.cmp(&path.as_str()) {
                    core::cmp::Ordering::Less => {
                        return archived.next().map(|(path, node)| (path, Cow::Owned(node)));
                    }
                    core::cmp::Ordering::Equal => {
                        archived.next();
                    }
                    core::cmp::Ordering::Greater => {}
                }
            }
            changes
                .next()
                .map(|(path, node)| (path.as_str(), Cow::Borrowed(node)))
        })
    }
}
