//! `/opt/kagiroi/pkg` as a read-only file tree for LinuxCompat's mount
//! (`kagiroi_vfs::Backend` behind its `BackendMount`): the prefix packages of
//! the store image's current generations, each package's tree under its name.
//! A name found in the user generation hides the same name in the system
//! generation (the order `ImageReader::current_package` resolves in).
//!
//! The packages, their manifests and trees are read at the first look and
//! again when another generation became current (`ImageReader` holds each to
//! the image's index). A name looked up from the root is then the new
//! version; what a running program already opened, or its working directory,
//! stays the version it opened, whole (the image keeps old content). A file's content is never
//! handed out before the whole file was held to its tree digest: the first
//! open or read of a file streams it once. A caller that can retry an open
//! may split this work across requests. The exec resolver shares only the
//! completed checks. Every change is refused
//! (`ReadOnly`, EROFS in LinuxCompat).
extern crate alloc;

use crate::pkg_store::{self, StoreError, StoreImage, StoreSource};
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use kagiroi_compat_rt::kagiroi_vfs::{
    AttributeChange, Attributes, Backend, BackendCaps, BackendInfo, Create, DirEntry, Error,
    LinkKind, Match, Name, NamePolicy, NodeId, NodeKind, Posix, Replace, Result, Security, Stream,
    Times, Timestamp,
};
use kagiroi_pkg_format::{
    Sha256Digest,
    generation::Profile,
    manifest::{Layout, Manifest},
    tree::{Tree, TreeEntryKind},
};

/// How the mount reaches the store image: the shared reader behind
/// LinuxCompat's window in the guest, an owned one in tests.
pub trait Access {
    type Source: StoreSource;
    /// True only when the provider validated a home-only disk.
    fn store_absent(&self) -> bool {
        false
    }

    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut StoreImage<Self::Source>) -> core::result::Result<T, StoreError>,
    ) -> core::result::Result<T, StoreError>;
}

/// The shared reader behind LinuxCompat's window (`pkg_store::with_shared`).
pub struct Shared;

impl Access for Shared {
    type Source = pkg_store::WindowSource<pkg_store::CompatLink>;
    fn store_absent(&self) -> bool {
        kagiroi_compat_rt::workspace_client::store_window_link()
            .is_some_and(|link| link.control.store_absent())
    }

    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut pkg_store::SharedImage) -> core::result::Result<T, StoreError>,
    ) -> core::result::Result<T, StoreError> {
        pkg_store::with_shared(f)
    }
}

/// The backend LinuxCompat mounts (`workspace_client::install_store_mount`).
pub fn shared_backend() -> Option<alloc::boxed::Box<dyn Backend + Send>> {
    Some(alloc::boxed::Box::new(PkgTree::new(Shared)))
}

struct Package {
    id: Sha256Digest,
    name: String,
    manifest: Manifest,
    tree: Tree,
}

const ROOT: NodeId = NodeId(1);
const DIRECTORY_MODE: u16 = 0o555;
// A retain is checked in bounded requests. Avoid batching sixteen
// potentially slow provider round trips into a single name-ring reply.
// Scale up only for files too big for the ordinary 1024 progress replies
// in linux_libos::files_name::checked_open, preserving the prior ceiling.
const WINDOWS_PER_PREPARE: usize = 16;

fn windows_per_reply(size: u64) -> usize {
    let budget = 1024 * pkg_store::CHECK_WINDOW as u64;
    size.div_ceil(budget).clamp(1, WINDOWS_PER_PREPARE as u64) as usize
}

const MAX_PENDING_CHECKS: usize = 8;

/// The mount's tree. Node 1 is `/opt/kagiroi/pkg`; every other node is a
/// package (its root, path "") or a path in a package's tree, numbered when
/// first named.
pub struct PkgTree<A> {
    access: A,
    /// Every package seen since the start, in the order seen: a node names
    /// its package by its place here, so nothing is taken out.
    packages: Vec<Package>,
    /// The packages of the current generations, in the root's order.
    current: Vec<usize>,
    /// The superblock `current` was read under.
    sequence: Option<u64>,
    nodes: Vec<(usize, String)>,
    numbers: BTreeMap<(usize, String), u64>,
    /// Least recently advanced first. Eviction discards only work, never a handle.
    pending: Vec<pkg_store::ContentCheck>,
    window: pkg_store::CheckedWindow,
}

fn store_error(error: StoreError) -> Error {
    match error {
        StoreError::Digest { .. } | StoreError::Inconsistent { .. } => Error::Corrupt,
        _ => Error::Io,
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn child_of(path: &str, name: &str) -> String {
    if path.is_empty() {
        String::from(name)
    } else {
        let mut child = String::from(path);
        child.push('/');
        child.push_str(name);
        child
    }
}

fn attributes(kind: NodeKind, size: u64, mode: u16) -> Attributes {
    Attributes {
        kind,
        size,
        links: if kind == NodeKind::Directory { 2 } else { 1 },
        times: Times::default(),
        security: Security {
            posix: Some(Posix {
                uid: 0,
                gid: 0,
                mode,
            }),
            acl: None,
        },
        device: None,
    }
}

impl<A: Access> PkgTree<A> {
    pub fn new(access: A) -> Self {
        Self {
            access,
            packages: Vec::new(),
            current: Vec::new(),
            sequence: None,
            nodes: Vec::new(),
            numbers: BTreeMap::new(),
            pending: Vec::new(),
            window: pkg_store::CheckedWindow::default(),
        }
    }

    /// Brings `current` up to the image's superblock. The first look must
    /// succeed; a later one that fails leaves the packages as they were, to
    /// be looked at again (what is shown is still what was checked).
    fn refresh(&mut self) -> Result<()> {
        // A valid disk may end at /home. Keep the root mounted read-only,
        // without opening a nonexistent image or caching an I/O failure.
        if self.sequence.is_none() && self.access.store_absent() {
            return Ok(());
        }
        let (known, seen) = (self.sequence, &self.packages);
        let loaded = self.access.with(|image| {
            let sequence = image.superblock().sequence;
            if known == Some(sequence) {
                return Ok(None);
            }
            let mut names: Vec<String> = Vec::new();
            let mut current = Vec::new();
            let mut added: Vec<Package> = Vec::new();
            for profile in [Profile::User, Profile::System] {
                let generation = image.current(profile)?;
                for package in &generation.packages {
                    if names.contains(&package.name) {
                        continue;
                    }
                    names.push(package.name.clone());
                    if let Some(place) = seen.iter().position(|p| p.id == package.id) {
                        current.push(place);
                        continue;
                    }
                    let manifest = image.manifest(&package.id)?;
                    if manifest.layout != Layout::Prefix {
                        continue;
                    }
                    let tree = image.tree(&manifest.tree.ok_or(StoreError::Inconsistent {
                        what: "説明書きの木",
                    })?)?;
                    current.push(seen.len() + added.len());
                    added.push(Package {
                        id: package.id,
                        name: package.name.clone(),
                        manifest,
                        tree,
                    });
                }
            }
            Ok(Some((sequence, current, added)))
        });
        match loaded {
            Ok(None) => {}
            Ok(Some((sequence, current, added))) => {
                self.packages.extend(added);
                self.current = current;
                self.sequence = Some(sequence);
            }
            // Attaching the reader may have consumed a late boot-probe
            // reply. Check the provider's explicit status again once idle.
            Err(StoreError::Read) if known.is_none() && self.access.store_absent() => {}
            Err(error) if known.is_none() => return Err(store_error(error)),
            Err(_) => {}
        }
        Ok(())
    }

    fn number(&mut self, package: usize, path: String) -> NodeId {
        let key = (package, path);
        if let Some(number) = self.numbers.get(&key) {
            return NodeId(*number);
        }
        let number = self.nodes.len() as u64 + 2;
        self.nodes.push(key.clone());
        self.numbers.insert(key, number);
        NodeId(number)
    }

    /// `None` for the root.
    fn place(&self, node: NodeId) -> Result<Option<(usize, String)>> {
        if node == ROOT {
            return Ok(None);
        }
        let index = node.0.checked_sub(2).ok_or(Error::NotFound)? as usize;
        self.nodes
            .get(index)
            .cloned()
            .map(Some)
            .ok_or(Error::NotFound)
    }

    /// What a node is: its kind, size and mode, and for a file its digest,
    /// for a link its target.
    fn describe(&mut self, node: NodeId) -> Result<Described> {
        let Some((package, path)) = self.place(node)? else {
            return Ok(Described::Directory);
        };
        let package = self.packages.get(package).ok_or(Error::NotFound)?;
        if path.is_empty() {
            return Ok(Described::Directory);
        }
        let entry = package.tree.get(&path).ok_or(Error::NotFound)?;
        Ok(match &entry.kind {
            TreeEntryKind::Directory => Described::Directory,
            TreeEntryKind::Symlink { target } => Described::Link(target.clone()),
            TreeEntryKind::File {
                size,
                sha256,
                executable,
            } => Described::File {
                size: *size,
                sha256: *sha256,
                mode: (package.manifest.file_mode(&path, *executable) & 0o7555) as u16,
            },
        })
    }

    fn take_check(&mut self, sha256: &Sha256Digest, size: u64) -> Option<pkg_store::ContentCheck> {
        let index = self.pending.iter().position(|p| p.matches(sha256, size))?;
        Some(self.pending.remove(index))
    }

    fn prepare(&mut self, node: NodeId, max_windows: usize) -> Result<bool> {
        let Described::File { sha256, size, .. } = self.describe(node)? else {
            return Ok(true);
        };
        // Remove before entering the reader: even a failed attach drops this prefix.
        let check = self
            .take_check(&sha256, size)
            .unwrap_or_else(|| pkg_store::ContentCheck::new(sha256, size));
        let next = self
            .access
            .with(|image| check.advance(image, max_windows.min(windows_per_reply(size))))
            .map_err(store_error)?;
        let Some(next) = next else {
            return Ok(true);
        };
        if self.pending.len() == MAX_PENDING_CHECKS {
            self.pending.remove(0);
        }
        self.pending.push(next);
        Ok(false)
    }

    fn check(&mut self, sha256: &Sha256Digest, size: u64) -> Result<()> {
        // A synchronous open or read supersedes any unfinished preparation.
        self.pending.retain(|check| !check.matches(sha256, size));
        if pkg_store::is_checked(&sha256.0, size) {
            return Ok(());
        }
        self.access
            .with(|image| pkg_store::check_content(image, sha256, size))
            .map_err(store_error)
    }
}

enum Described {
    Directory,
    Link(String),
    File {
        size: u64,
        sha256: Sha256Digest,
        mode: u16,
    },
}

impl<A: Access> Backend for PkgTree<A> {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            caps: BackendCaps::READ_ONLY
                .union(BackendCaps::LINKS)
                .union(BackendCaps::POSIX_SECURITY)
                .union(BackendCaps::STABLE_NODES),
            names: NamePolicy::BYTES,
            time_granularity_ns: 1_000_000_000,
            total_bytes: 0,
            free_bytes: 0,
        }
    }

    fn root(&self) -> NodeId {
        ROOT
    }

    fn lookup(&mut self, directory: NodeId, name: Name<'_>, how: Match) -> Result<NodeId> {
        if how != Match::Exact {
            return Err(Error::NotSupported);
        }
        // `Name` is never empty, `.`, `..`, or holds `/`.
        let name = core::str::from_utf8(name.bytes()).map_err(|_| Error::NotFound)?;
        if !matches!(self.describe(directory)?, Described::Directory) {
            return Err(Error::NotDirectory);
        }
        let Some((package, path)) = self.place(directory)? else {
            self.refresh()?;
            let index = self
                .current
                .iter()
                .copied()
                .find(|&index| self.packages[index].name == name)
                .ok_or(Error::NotFound)?;
            return Ok(self.number(index, String::new()));
        };
        let child = child_of(&path, name);
        if self
            .packages
            .get(package)
            .and_then(|p| p.tree.get(&child))
            .is_none()
        {
            return Err(Error::NotFound);
        }
        Ok(self.number(package, child))
    }

    fn parent(&mut self, directory: NodeId) -> Result<NodeId> {
        match self.place(directory)? {
            None => Ok(ROOT),
            Some((_, path)) if path.is_empty() => Ok(ROOT),
            Some((package, path)) => Ok(self.number(package, String::from(parent_of(&path)))),
        }
    }

    fn attributes(&mut self, node: NodeId) -> Result<Attributes> {
        Ok(match self.describe(node)? {
            Described::Directory => attributes(NodeKind::Directory, 0, DIRECTORY_MODE),
            Described::Link(target) => attributes(NodeKind::Link, target.len() as u64, 0o777),
            Described::File { size, mode, .. } => attributes(NodeKind::File, size, mode),
        })
    }

    fn set_attributes(&mut self, _: NodeId, _: &AttributeChange, _: Timestamp) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn create(
        &mut self,
        _: NodeId,
        _: Name<'_>,
        _: Create<'_>,
        _: &Security,
        _: Timestamp,
    ) -> Result<NodeId> {
        Err(Error::ReadOnly)
    }

    fn link(&mut self, _: NodeId, _: NodeId, _: Name<'_>, _: Timestamp) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn remove(&mut self, _: NodeId, _: Name<'_>, _: Timestamp) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn rename(
        &mut self,
        _: (NodeId, Name<'_>),
        _: (NodeId, Name<'_>),
        _: Replace,
        _: Timestamp,
    ) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn read_directory(
        &mut self,
        directory: NodeId,
        entry: &mut dyn FnMut(DirEntry<'_>) -> Result<()>,
    ) -> Result<()> {
        if !matches!(self.describe(directory)?, Described::Directory) {
            return Err(Error::NotDirectory);
        }
        let place = self.place(directory)?;
        // Names first, numbers after: numbering needs the tree mutably.
        let mut listed: Vec<(usize, String, NodeKind)> = Vec::new();
        match &place {
            None => {
                self.refresh()?;
                for &index in &self.current {
                    listed.push((index, String::new(), NodeKind::Directory));
                }
            }
            Some((package, path)) => {
                let tree = &self.packages.get(*package).ok_or(Error::NotFound)?.tree;
                for item in tree.entries() {
                    if item.path.is_empty() || parent_of(&item.path) != path.as_str() {
                        continue;
                    }
                    let kind = match item.kind {
                        TreeEntryKind::Directory => NodeKind::Directory,
                        TreeEntryKind::Symlink { .. } => NodeKind::Link,
                        TreeEntryKind::File { .. } => NodeKind::File,
                    };
                    listed.push((*package, item.path.clone(), kind));
                }
            }
        }
        for (package, path, kind) in listed {
            let name = if path.is_empty() {
                self.packages
                    .get(package)
                    .ok_or(Error::NotFound)?
                    .name
                    .clone()
            } else {
                String::from(path.rsplit('/').next().unwrap_or(&path))
            };
            let node = self.number(package, path);
            entry(DirEntry {
                name: name.as_bytes(),
                node,
                kind,
            })?;
        }
        Ok(())
    }

    fn link_target(&mut self, node: NodeId, target: &mut Vec<u8>) -> Result<LinkKind> {
        match self.describe(node)? {
            Described::Link(to) => {
                target.extend_from_slice(to.as_bytes());
                Ok(LinkKind::Symbolic)
            }
            _ => Err(Error::InvalidArgument),
        }
    }

    fn read(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize> {
        if !matches!(stream, Stream::Data) {
            return Err(Error::NotSupported);
        }
        let (size, sha256) = match self.describe(node)? {
            Described::File { size, sha256, .. } => (size, sha256),
            Described::Directory => return Err(Error::IsDirectory),
            Described::Link(_) => return Err(Error::InvalidArgument),
        };
        self.check(&sha256, size)?;
        self.access
            .with(|image| self.window.read(image, &sha256, size, offset, output))
            .map_err(store_error)
    }

    fn write(&mut self, _: NodeId, _: Stream<'_>, _: u64, _: &[u8], _: Timestamp) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn resize(&mut self, _: NodeId, _: Stream<'_>, _: u64, _: Timestamp) -> Result<()> {
        Err(Error::ReadOnly)
    }

    fn sync(&mut self) -> Result<()> {
        Ok(())
    }

    fn prepare_retain(&mut self, node: NodeId) -> Result<bool> {
        self.prepare(node, WINDOWS_PER_PREPARE)
    }

    /// Opening a file holds its whole content to the tree digest first.
    fn retain(&mut self, node: NodeId) -> Result<()> {
        if let Described::File { size, sha256, .. } = self.describe(node)? {
            self.check(&sha256, size)?;
        }
        Ok(())
    }

    fn release(&mut self, _: NodeId) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "pkg_mount/tests.rs"]
mod tests;
