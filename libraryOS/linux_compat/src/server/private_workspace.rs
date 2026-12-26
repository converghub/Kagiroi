//! Private directory entries and file objects owned by one LinuxCompat workspace.
//! A path names an entry, while an open handle pins the object independently.
use super::file_position::EFBIG;
use abi::errno::{EEXIST, EINVAL, EISDIR, ENOENT, ENOMEM, ENOSPC, ENOTDIR, ENOTEMPTY};
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use spin::Mutex;

#[path = "private_workspace/file.rs"]
pub mod file;
mod shared_file;
use file::{FileData, WorkspaceVolume};

#[cfg(all(target_os = "none", target_arch = "aarch64"))]
#[path = "private_workspace/native.rs"]
pub(super) mod native;

#[path = "private_workspace/mount.rs"]
pub mod mount;

const EXDEV: isize = 18;
const ENAMETOOLONG: isize = 36;
const ROOT: u64 = 1;
/// The overlay's answer for a name its upper layer lacks in a directory
/// that merges with the lower layer (`abi::compat_connection`).
pub(super) const LOWER: isize = abi::compat_connection::RESULT_LOWER_V1 as isize;

/// The largest block the server's own work takes from its heap at once, with
/// room to spare: the files mount leaves one free.
const WORK: usize = 8 << 20;
/// Bytes the files mount takes between two looks at the heap itself.
const LOOK: usize = 4 << 20;
/// Bytes a growing file is given ahead of its writes, at most.
const AHEAD: usize = 4 << 20;
const NAME_MAX: usize = 255;
/// A node's own block: the `Arc`'s two counts are before it.
const NODE: usize = block(size_of::<Inode>() + 2 * size_of::<usize>());

/// What the server's heap (`linked_list_allocator`) gives for `bytes`.
const fn block(bytes: usize) -> usize {
    match bytes {
        0 => 0,
        1..16 => 16,
        _ => bytes.next_multiple_of(8),
    }
}

/// Bytes one more entry adds to `table` (a full one doubles), and the block
/// it moves to.
fn growth<T>(table: &Vec<T>) -> [usize; 2] {
    match table.capacity() {
        held if table.len() < held => [0, 0],
        held => [held.max(4), held + held.max(4)].map(|entries| entries * size_of::<T>()),
    }
}

fn sum<const N: usize>(parts: [[usize; 2]; N]) -> [usize; 2] {
    parts.iter().fold([0, 0], |a, b| [a[0] + b[0], a[1] + b[1]])
}

fn grow<T>(table: &mut Vec<T>) -> Result<(), isize> {
    match growth(table)[0] / size_of::<T>() {
        0 => Ok(()),
        more => table.try_reserve_exact(more).map_err(|_| -ENOMEM),
    }
}

struct Usage {
    nodes: usize,
    bytes: usize,
    /// The files mount: bytes it may take before it looks at the heap again.
    unlooked: usize,
}

struct Owner {
    volume: Option<Arc<WorkspaceVolume>>,
    max_nodes: usize,
    max_bytes: usize,
    /// The files mount: `max_bytes` is its part of the server's heap, and all
    /// it keeps there counts (nodes, names, tables and what a file's block has
    /// beyond its bytes), since a block the heap cannot give ends the server.
    /// Elsewhere only the bytes of files and links count.
    whole: bool,
    usage: Mutex<Usage>,
}

impl Owner {
    fn kept(&self, bytes: usize) -> usize {
        if self.whole { bytes } else { 0 }
    }

    fn file(&self, data: &FileData) -> usize {
        if self.whole {
            data.held()
        } else {
            data.charged()
        }
    }

    fn target(&self, length: usize) -> usize {
        if self.whole { block(length) } else { length }
    }

    fn left(&self, usage: &Usage) -> usize {
        self.max_bytes.saturating_sub(usage.bytes)
    }

    /// Whether `cost` more bytes may be taken, in `blocks` new bytes of the
    /// heap; they are not counted yet.
    fn admit(&self, usage: &mut Usage, [cost, blocks]: [usize; 2]) -> Result<(), isize> {
        if cost > self.left(usage) {
            return Err(-ENOSPC);
        }
        if self.whole {
            if blocks > usage.unlooked {
                // What was given back may lie in pieces too small to be of
                // use, and the server's other tables share the heap: only the
                // heap knows whether a block to work in is left after this.
                let has = |block: &mut Vec<u8>, bytes| {
                    block.try_reserve_exact(bytes).is_ok()
                        && core::hint::black_box(block).capacity() >= bytes
                };
                let fits = |more| {
                    let (mut taken, mut work) = (Vec::new(), Vec::new());
                    has(&mut taken, blocks) && has(&mut work, WORK + more)
                };
                let more = [LOOK, 0].into_iter().find(|&more| fits(more));
                usage.unlooked = blocks + more.ok_or(-ENOSPC)?;
            }
            usage.unlooked -= blocks;
        }
        Ok(())
    }

    /// Room for `data` to be `end` bytes long; `ahead` of further writes.
    fn make_room(
        &self,
        usage: &mut Usage,
        data: &mut FileData,
        end: usize,
        ahead: bool,
    ) -> Result<(), isize> {
        if !self.whole {
            return self.admit(usage, [end.saturating_sub(data.len()), 0]);
        }
        let held = data.capacity();
        if end <= held {
            return Ok(());
        }
        let need = block(end) - block(held);
        let spare = self.left(usage).saturating_sub(need) / 2;
        let ahead = if ahead { held / 2 } else { 0 };
        for more in [ahead.min(AHEAD).min(spare) & !15, 0] {
            // A large file leaves a block to work in where it was.
            let moves = if held < WORK { block(end) + more } else { 0 };
            if self.admit(usage, [need + more, moves]).is_ok()
                && data.grow(block(end) + more).is_ok()
            {
                if held >= WORK {
                    usage.unlooked = held - WORK;
                }
                return Ok(());
            }
        }
        Err(-ENOSPC)
    }
}

#[derive(Default)]
struct DirectoryEntries {
    // Enumeration cookies follow the original link-slot order.
    slots: Vec<usize>,
    // Store the length with each slot so a different-length name requires no link load.
    by_name: Vec<(usize, usize)>,
}

impl DirectoryEntries {
    fn growth(&self) -> [usize; 2] {
        sum([growth(&self.slots), growth(&self.by_name)])
    }

    fn held(&self) -> usize {
        self.slots.capacity() * size_of::<usize>()
            + self.by_name.capacity() * size_of::<(usize, usize)>()
    }

    fn reserve(&mut self) -> Result<(), isize> {
        grow(&mut self.slots)?;
        grow(&mut self.by_name)
    }

    fn name_position(&self, links: &[Link], name: &[u8]) -> Result<usize, usize> {
        self.by_name.binary_search_by(|&(len, slot)| {
            len.cmp(&name.len())
                .then_with(|| links[slot].name.as_slice().cmp(name))
        })
    }

    fn remove_slot(&mut self, slot: usize) {
        let at = self.slots.partition_point(|&other| other < slot);
        self.slots.remove(at);
    }

    fn insert_slot(&mut self, slot: usize) {
        let at = self.slots.partition_point(|&other| other < slot);
        self.slots.insert(at, slot);
    }
}

enum Object {
    Directory {
        children: Mutex<DirectoryEntries>,
        link_slot: AtomicUsize,
    },
    File {
        data: Mutex<FileData>,
        names: AtomicU32,
    },
}

#[derive(PartialEq, Eq)]
enum SpecialFile {
    Regular,
    Fifo,
    Socket,
    Symlink(Vec<u8>),
    /// The overlay (kind Files): a removed name of the lower layer.
    Whiteout,
    /// The overlay: a directory made in the upper layer, which hides the
    /// lower layer's names below its own.
    Opaque,
}

struct Inode {
    owner: Arc<Owner>,
    number: u64,
    special: SpecialFile,
    mode: AtomicU32,
    // Unix nanoseconds. The inode (including all of its hard links)
    // owns this value, never the open description or a pathname.
    modified: AtomicU64,
    object: Object,
}

impl Drop for Inode {
    fn drop(&mut self) {
        let owner = &self.owner;
        let size = match &mut self.object {
            Object::Directory { children, .. } => owner.kept(children.get_mut().held()),
            Object::File { data, .. } => owner.file(data.get_mut()),
        };
        let mut usage = owner.usage.lock();
        // The overlay has one fixed marker, never a live file or directory.
        if self.special != SpecialFile::Whiteout {
            usage.nodes -= 1;
        }
        usage.bytes -= owner.kept(NODE)
            + size
            + match &self.special {
                SpecialFile::Symlink(value) => owner.target(value.len()),
                _ => 0,
            };
    }
}

#[derive(Clone)]
pub struct Handle(Arc<Inode>);

impl Handle {
    fn link_count(&self) -> u32 {
        match &self.0.object {
            Object::Directory { link_slot, .. } => {
                u32::from(self.0.number == ROOT || link_slot.load(Ordering::Relaxed) != usize::MAX)
            }
            Object::File { names, .. } => names.load(Ordering::Relaxed),
        }
    }
    // Links always hold a directory as their parent. External handles have
    // already passed the mount's directory and liveness checks.
    fn children(&self) -> &Mutex<DirectoryEntries> {
        let Object::Directory { children, .. } = &self.0.object else {
            unreachable!("workspace link parent is a directory");
        };
        children
    }
}

enum LinkPlace {
    New { at: usize, label: Vec<u8> },
    Replace(usize),
}

struct Link {
    directory: Handle,
    name: Vec<u8>,
    target: Handle,
}

impl Drop for Link {
    fn drop(&mut self) {
        let owner = &self.target.0.owner;
        if owner.whole {
            owner.usage.lock().bytes -= block(self.name.len());
        }
        self.detach();
    }
}

impl Link {
    fn detach(&self) {
        if self.target.0.special == SpecialFile::Whiteout {
            return;
        }
        let owner = &self.target.0.owner;
        match &self.target.0.object {
            Object::Directory { link_slot, .. } => link_slot.store(usize::MAX, Ordering::Relaxed),
            Object::File { names, .. } => {
                if names.fetch_sub(1, Ordering::Relaxed) > 1 {
                    // One quota unit stays with an unlinked inode while an open description holds it.
                    owner.usage.lock().nodes -= 1;
                }
            }
        }
    }
}

// Positive directory resolution only. The base inode number is unique within
// this mount. The weak destination never keeps an unlinked directory charged.
#[derive(Default)]
struct ParentPath {
    base: u64,
    prefix: Vec<u8>,
    directory: Weak<Inode>,
}

pub struct PrivateWorkspace {
    root: Handle,
    // Live inodes and their parent's two indexes refer to slots in this table.
    links: Vec<Link>,
    last_inode: u64,
    last_parent: Mutex<ParentPath>,
    /// The upper layer of the files mount's overlay: a whiteout is no name,
    /// and a name missing from a directory that is not opaque is `LOWER`.
    /// Whiteouts are names pointing to this single marker. The marker is
    /// charged once at mount time. Removing an open file can always reuse
    /// its existing link and does not need another inode or heap block.
    marker: Option<Handle>,
    // Only the ordinary Files mount has a guest wall clock. Private
    // workspaces keep their deterministic metadata.
    clock: Option<fn() -> crate::Result<(u64, u32)>>,
}

impl PrivateWorkspace {
    fn modification_time(&self) -> Option<u64> {
        let clock = self.clock?;
        let (seconds, nanos) = clock().ok()?;
        seconds
            .checked_mul(1_000_000_000)?
            .checked_add(u64::from(nanos))
    }

    // Called under the file lock, after a successful data mutation.
    // An unavailable wall clock must not erase an earlier timestamp.
    fn modified(&self, file: &Handle) {
        if let Some(now) = self.modification_time() {
            file.0.modified.store(now, Ordering::Relaxed);
        }
    }

    /// Limits are those of the workspace grant; the root counts as one node.
    pub fn new(max_nodes: usize, max_bytes: usize) -> Result<Self, isize> {
        Self::with_volume(max_nodes, max_bytes, None)
    }

    pub fn with_volume(
        max_nodes: usize,
        max_bytes: usize,
        volume: Option<Arc<WorkspaceVolume>>,
    ) -> Result<Self, isize> {
        Self::owned(max_nodes, max_bytes, volume, false)
    }

    /// The files mount, which may take `max_bytes` of the heap (`Owner::whole`).
    pub(super) fn overlay(max_nodes: usize, max_bytes: usize) -> Result<Self, isize> {
        Self::owned(max_nodes, max_bytes, None, true)
    }

    fn owned(
        max_nodes: usize,
        max_bytes: usize,
        volume: Option<Arc<WorkspaceVolume>>,
        whole: bool,
    ) -> Result<Self, isize> {
        if max_nodes == 0 || whole && max_bytes < 2 * NODE {
            return Err(-EINVAL);
        }
        let owner = Arc::new(Owner {
            volume,
            max_nodes,
            max_bytes,
            whole,
            usage: Mutex::new(Usage {
                nodes: 1,
                bytes: if whole { 2 * NODE } else { 0 },
                unlooked: 0,
            }),
        });
        let marker = whole.then(|| {
            Handle(Arc::new(Inode {
                owner: owner.clone(),
                number: 0,
                special: SpecialFile::Whiteout,
                mode: AtomicU32::new(0),
                modified: AtomicU64::new(0),
                object: Object::File {
                    names: AtomicU32::new(0),
                    data: Mutex::new(FileData::new(None)),
                },
            }))
        });
        let root = Handle(Arc::new(Inode {
            owner,
            number: ROOT,
            special: SpecialFile::Regular,
            mode: AtomicU32::new(0o700),
            modified: AtomicU64::new(0),
            object: Object::Directory {
                link_slot: AtomicUsize::new(usize::MAX),
                children: Mutex::new(DirectoryEntries::default()),
            },
        }));
        Ok(Self {
            root,
            links: Vec::new(),
            last_inode: ROOT,
            last_parent: Mutex::new(ParentPath::default()),
            marker,
            clock: None,
        })
    }

    /// A name missing from `directory`: `LOWER` where the overlay's upper
    /// layer merges with the lower one, else ENOENT.
    fn missing(&self, directory: &Handle) -> isize {
        if self.marker.is_some() && directory.0.special != SpecialFile::Opaque {
            LOWER
        } else {
            -ENOENT
        }
    }

    pub fn root(&self) -> Handle {
        self.root.clone()
    }

    fn check_owner(&self, handle: &Handle) -> Result<(), isize> {
        if Arc::ptr_eq(&self.root.0.owner, &handle.0.owner) {
            Ok(())
        } else {
            Err(-EXDEV)
        }
    }

    fn directory_entry(&self, handle: &Handle) -> Result<Option<&Link>, isize> {
        self.check_owner(handle)?;
        if !matches!(handle.0.object, Object::Directory { .. }) {
            return Err(-ENOTDIR);
        }
        if Arc::ptr_eq(&self.root.0, &handle.0) {
            return Ok(None);
        }
        self.entry_for(handle).map(Some).ok_or(-ENOENT)
    }

    fn directory(&self, handle: &Handle) -> Result<u64, isize> {
        self.directory_entry(handle).map(|_| handle.0.number)
    }

    fn name(name: &[u8]) -> Result<(), isize> {
        if name.len() > NAME_MAX {
            return Err(-ENAMETOOLONG);
        }
        if name.is_empty() {
            return Err(-ENOENT);
        }
        if matches!(name, b"." | b"..") || name.contains(&0) || name.contains(&b'/') {
            return Err(-EINVAL);
        }
        Ok(())
    }

    fn entry_for(&self, handle: &Handle) -> Option<&Link> {
        let Object::Directory { link_slot, .. } = &handle.0.object else {
            return None;
        };
        self.links
            .get(link_slot.load(Ordering::Relaxed))
            .filter(|entry| Arc::ptr_eq(&entry.target.0, &handle.0))
    }

    #[cfg(test)]
    fn linked(&self, handle: &Handle) -> bool {
        handle.link_count() != 0
    }

    fn link(&self, directory: &Handle, name: &[u8]) -> Option<usize> {
        let children = directory.children().lock();
        let at = children.name_position(&self.links, name).ok()?;
        Some(children.by_name[at].1)
    }

    fn remove_link(&mut self, slot: usize) {
        let entry = &self.links[slot];
        {
            let mut children = entry.directory.children().lock();
            let at = children.name_position(&self.links, &entry.name).unwrap();
            children.by_name.remove(at);
            children.remove_slot(slot);
        }
        let last = self.links.len() - 1;
        if slot != last {
            let moved = &self.links[last];
            let mut children = moved.directory.children().lock();
            let at = children.name_position(&self.links, &moved.name).unwrap();
            children.by_name[at].1 = slot;
            children.remove_slot(last);
            children.insert_slot(slot);
            if let Object::Directory { link_slot, .. } = &moved.target.0.object {
                link_slot.store(slot, Ordering::Relaxed);
            }
        }
        drop(self.links.swap_remove(slot));
    }

    fn walk_parent(&self, base: Handle, prefix: &[u8]) -> Result<Handle, isize> {
        self.directory(&base)?;
        let base_number = base.0.number;
        {
            let last = self.last_parent.lock();
            if last.base == base_number
                && last.prefix == prefix
                && let Some(directory) = last.directory.upgrade()
            {
                return Ok(Handle(directory));
            }
        }
        let mut dir = &base;
        for part in prefix.split(|&b| b == b'/') {
            if dir.0.mode.load(Ordering::Relaxed) & 0o100 == 0 {
                return Err(-abi::errno::EACCES);
            }
            match part {
                b"" | b"." => continue,
                b".." if dir.0.number == ROOT => return Err(-EXDEV),
                b".." => dir = &self.directory_entry(dir)?.ok_or(-EXDEV)?.directory,
                _ => {
                    Self::name(part)?;
                    let slot = self.link(dir, part).ok_or_else(|| self.missing(dir))?;
                    dir = &self.links[slot].target;
                    if dir.0.special == SpecialFile::Whiteout {
                        return Err(-ENOENT);
                    }
                    if !matches!(dir.0.object, Object::Directory { .. }) {
                        return Err(-ENOTDIR);
                    }
                }
            }
        }
        if prefix.len() <= abi::linux_workspace::PATH_MAX {
            let mut last = self.last_parent.lock();
            let growth = prefix.len().saturating_sub(last.prefix.len());
            if last.prefix.try_reserve_exact(growth).is_ok() {
                last.prefix.clear();
                last.prefix.extend_from_slice(prefix);
                last.directory = Arc::downgrade(&dir.0);
                last.base = base_number;
            }
        }
        Ok(dir.clone())
    }

    fn invalidate_parent_paths(&mut self) {
        self.last_parent.get_mut().directory = Weak::new();
    }

    pub fn lookup(&self, parent: &Handle, name: &[u8]) -> Result<Handle, isize> {
        match self.entry(parent, name)? {
            Some(target) if target.0.special == SpecialFile::Whiteout => Err(-ENOENT),
            Some(target) => Ok(target),
            None => Err(self.missing(parent)),
        }
    }

    /// The node `name` of `parent` links, a whiteout included.
    fn entry(&self, parent: &Handle, name: &[u8]) -> Result<Option<Handle>, isize> {
        self.directory(parent)?;
        Self::name(name)?;
        Ok(self
            .link(parent, name)
            .map(|i| self.links[i].target.clone()))
    }

    pub fn create(
        &mut self,
        parent: &Handle,
        name: &[u8],
        directory: bool,
    ) -> Result<Handle, isize> {
        self.create_node(parent, name, directory, SpecialFile::Regular)
    }

    fn create_node(
        &mut self,
        parent: &Handle,
        name: &[u8],
        directory: bool,
        special: SpecialFile,
    ) -> Result<Handle, isize> {
        let number = self.last_inode.checked_add(1).ok_or(-ENOSPC)?;
        let owner = self.root.0.owner.clone();
        let charge = owner.kept(NODE)
            + match &special {
                SpecialFile::Symlink(target) => owner.target(target.len()),
                _ => 0,
            };
        let place = self.prepare_link(parent, name, charge, true)?;
        let modified = if !directory && special == SpecialFile::Regular {
            self.modification_time().unwrap_or(0)
        } else {
            0
        };
        let object = if directory {
            Object::Directory {
                link_slot: AtomicUsize::new(usize::MAX),
                children: Mutex::new(DirectoryEntries::default()),
            }
        } else {
            Object::File {
                names: AtomicU32::new(1),
                data: Mutex::new(FileData::new(owner.volume.as_ref())),
            }
        };
        let handle = Handle(Arc::new(Inode {
            owner,
            number,
            special,
            mode: AtomicU32::new(if directory { 0o700 } else { 0o600 }),
            modified: AtomicU64::new(modified),
            object,
        }));
        self.install_link(parent, place, &handle);
        self.last_inode = number;
        Ok(handle)
    }

    /// Prepare a new name or reuse a whiteout, without making any name
    /// visible until all fallible work has succeeded. Moving a link and
    /// hiding a lower name require no additional live inode.
    fn prepare_link(
        &mut self,
        parent: &Handle,
        name: &[u8],
        charge: usize,
        node: bool,
    ) -> Result<LinkPlace, isize> {
        self.directory(parent)?;
        Self::name(name)?;
        let mut children = parent.children().lock();
        let owner = &self.root.0.owner;
        let mut usage = owner.usage.lock();
        let at = match children.name_position(&self.links, name) {
            Ok(at) => {
                let slot = children.by_name[at].1;
                if self.links[slot].target.0.special != SpecialFile::Whiteout {
                    return Err(-EEXIST);
                }
                if node && usage.nodes >= owner.max_nodes {
                    return Err(-ENOSPC);
                }
                owner.admit(&mut usage, [charge; 2])?;
                usage.bytes += charge;
                usage.nodes += usize::from(node);
                return Ok(LinkPlace::Replace(slot));
            }
            Err(at) => at,
        };
        if self.links.len() >= owner.max_nodes || node && usage.nodes >= owner.max_nodes {
            return Err(-ENOSPC);
        }
        let label_bytes = owner.kept(block(name.len()));
        let tables = sum([growth(&self.links), children.growth()]).map(|n| owner.kept(n));
        owner.admit(&mut usage, sum([[charge + label_bytes; 2], tables]))?;
        let mut label = Vec::new();
        label.try_reserve_exact(name.len()).map_err(|_| -ENOMEM)?;
        label.extend_from_slice(name);
        // A table that has grown keeps its size, whatever comes after it.
        let held = |links: &Vec<Link>, children: &DirectoryEntries| {
            links.capacity() * size_of::<Link>() + children.held()
        };
        let before = held(&self.links, &children);
        let reserved = grow(&mut self.links).and_then(|()| children.reserve());
        usage.bytes += owner.kept(held(&self.links, &children) - before);
        reserved?;
        usage.bytes += charge + label_bytes;
        usage.nodes += usize::from(node);
        Ok(LinkPlace::New { at, label })
    }

    fn install_link(&mut self, parent: &Handle, place: LinkPlace, target: &Handle) {
        let slot = match place {
            LinkPlace::Replace(i) => i,
            LinkPlace::New { .. } => self.links.len(),
        };
        if let Object::Directory { link_slot, .. } = &target.0.object {
            link_slot.store(slot, Ordering::Relaxed);
        }
        let LinkPlace::New { at, label } = place else {
            self.links[slot].detach();
            self.links[slot].target = target.clone();
            return;
        };
        let len = label.len();
        self.links.push(Link {
            directory: parent.clone(),
            name: label,
            target: target.clone(),
        });
        let mut children = parent.children().lock();
        children.by_name.insert(at, (len, slot));
        children.slots.push(slot);
    }

    fn publication_name(&self, parent: &Handle, name: &[u8]) -> bool {
        parent.0.number == ROOT
            && name == abi::storage::workspace_image::OUTPUT_NAME
            && self
                .root
                .0
                .owner
                .volume
                .as_ref()
                .is_some_and(|volume| volume.input_len() > 0)
    }

    fn hard_link(
        &mut self,
        old_dir: &Handle,
        old: &[u8],
        new_dir: &Handle,
        new: &[u8],
    ) -> Result<(), isize> {
        let file = self.lookup(old_dir, old)?;
        let Object::File { names, .. } = &file.0.object else {
            return Err(-abi::errno::EPERM);
        };
        if self.immutable(&file)
            || self.publication_name(old_dir, old)
            || self.publication_name(new_dir, new)
        {
            return Err(-abi::errno::EACCES);
        }
        if names.load(Ordering::Relaxed) == u32::MAX {
            return Err(-ENOSPC);
        }
        let place = self.prepare_link(new_dir, new, 0, true)?;
        names.fetch_add(1, Ordering::Relaxed);
        self.install_link(new_dir, place, &file);
        Ok(())
    }

    fn immutable(&self, handle: &Handle) -> bool {
        matches!(&handle.0.object, Object::File {data, ..} if data.lock().read_only())
    }

    fn file<'a>(&self, handle: &'a Handle) -> Result<&'a Mutex<FileData>, isize> {
        self.check_owner(handle)?;
        if matches!(handle.0.special, SpecialFile::Symlink(_)) {
            return Err(-abi::errno::ELOOP);
        }
        if handle.0.special == SpecialFile::Socket {
            return Err(-abi::errno::ENXIO);
        }
        if handle.0.special == SpecialFile::Fifo {
            const ESPIPE: isize = 29;
            return Err(-ESPIPE);
        }
        match &handle.0.object {
            Object::File { data, .. } => Ok(data),
            Object::Directory { .. } => Err(-EISDIR),
        }
    }

    fn truncate(&self, handle: &Handle, length: usize) -> Result<(), isize> {
        self.change(handle, |owner, usage, data| {
            // More than all of this filesystem could hold.
            if length > owner.max_bytes {
                return Err(-EFBIG);
            }
            owner.make_room(usage, data, length, false)?;
            if length != 0 && length < data.len() {
                // It may move to a smaller block.
                usage.unlooked = 0;
            }
            data.resize(length)?;
            // O_TRUNC also marks an existing empty file for update.
            self.modified(handle);
            Ok(())
        })
    }

    /// `change` a file, and count what it takes afterwards.
    fn change<R>(
        &self,
        handle: &Handle,
        change: impl FnOnce(&Owner, &mut Usage, &mut FileData) -> Result<R, isize>,
    ) -> Result<R, isize> {
        let mut data = self.file(handle)?.lock();
        self.change_locked(&mut data, change)
    }

    fn change_locked<R>(
        &self,
        data: &mut FileData,
        change: impl FnOnce(&Owner, &mut Usage, &mut FileData) -> Result<R, isize>,
    ) -> Result<R, isize> {
        let owner = &self.root.0.owner;
        let mut usage = owner.usage.lock();
        let before = owner.file(data);
        let result = change(owner, &mut usage, data);
        usage.bytes = usage.bytes - before + owner.file(data);
        result
    }

    fn map_shared(
        &self,
        object: &Handle,
        scope: u64,
        inode: u64,
        range: core::ops::Range<usize>,
        writable: bool,
    ) -> Result<i64, isize> {
        self.change(object, |owner, usage, data| {
            let mut admitted = 0;
            data.shared_map(scope, inode, range, writable, |[growth, block]| {
                // change() accounts for actual capacity on return, including
                // partial failures. Keep this request's total private until then.
                admitted += owner.kept(growth);
                owner.admit(usage, [admitted, owner.kept(block)])
            })
        })
    }

    fn freeze_file(&mut self, file: &Handle) -> Result<Handle, isize> {
        let data = self.file(file)?.lock();
        let owner = &self.root.0.owner;
        let mut usage = owner.usage.lock();
        let id = self.last_inode.checked_add(1).ok_or(-ENOSPC)?;
        if usage.nodes >= owner.max_nodes {
            return Err(-ENOSPC);
        }
        let node = owner.kept(NODE);
        owner.admit(&mut usage, [node + owner.file(&data); 2])?;
        let snapshot = data.freeze()?;
        usage.nodes += 1;
        usage.bytes += node + owner.file(&snapshot);
        self.last_inode = id;
        Ok(Handle(Arc::new(Inode {
            owner: owner.clone(),
            number: id,
            special: SpecialFile::Regular,
            mode: AtomicU32::new(file.0.mode.load(Ordering::Relaxed)),
            modified: AtomicU64::new(file.0.modified.load(Ordering::Relaxed)),
            object: Object::File {
                names: AtomicU32::new(0),
                data: Mutex::new(snapshot),
            },
        })))
    }

    pub fn read_at(
        &self,
        handle: &Handle,
        offset: usize,
        output: &mut [u8],
    ) -> Result<usize, isize> {
        self.file(handle)?.lock().read(offset, output)
    }

    pub fn write_at(&self, handle: &Handle, offset: usize, input: &[u8]) -> Result<usize, isize> {
        self.write_data(handle, offset, input, false)
    }

    fn write_data(
        &self,
        handle: &Handle,
        offset: usize,
        input: &[u8],
        copying_lower: bool,
    ) -> Result<usize, isize> {
        self.change(handle, |owner, usage, data| {
            if input.is_empty() {
                return Ok(0);
            }
            let end = offset.checked_add(input.len()).ok_or(-ENOSPC)?;
            owner.make_room(usage, data, end, true)?;
            data.write(offset, input, end)?;
            if !copying_lower {
                self.modified(handle);
            }
            Ok(input.len())
        })
    }

    fn copy_between(
        &mut self,
        input: &Handle,
        from: usize,
        output: &Handle,
        to: usize,
        limit: usize,
    ) -> Result<usize, isize> {
        let source = self.file(input)?;
        let destination = self.file(output)?;
        // Two opens (including hard links) may designate the same inode.
        // Acquire it once. Distinct inodes keep their existing lock order.
        let source = (!Arc::ptr_eq(&input.0, &output.0)).then(|| source.lock());
        let mut destination = destination.lock();
        if destination.read_only() {
            return Err(-abi::errno::EACCES);
        }
        let source_len = source
            .as_deref()
            .map_or_else(|| destination.len(), FileData::len);
        let available = source_len.saturating_sub(from).min(limit);
        if available == 0 {
            return Ok(0);
        }
        if source.is_none() && from.abs_diff(to) < available {
            return Err(-EINVAL);
        }
        let owner = &self.root.0.owner;
        let mut usage = owner.usage.lock();
        let before = owner.file(&destination);
        let room = before.saturating_add(owner.left(&usage)).saturating_sub(to);
        let count = available.min(room);
        if count == 0 {
            return Err(-ENOSPC);
        }
        owner.make_room(&mut usage, &mut destination, to + count, true)?;
        let copied = match source {
            Some(source) => destination.copy_from(&source, from, to, count),
            None => destination.copy_disjoint_within(from, to, count),
        };
        usage.bytes = usage.bytes - before + owner.file(&destination);
        drop(usage);
        let copied = copied?;
        if copied != 0 {
            self.modified(output);
        }
        Ok(copied)
    }

    fn path_of(&self, handle: &Handle) -> Result<Vec<u8>, isize> {
        let leaf = self.directory_entry(handle)?;
        let mut next = leaf;
        let mut len = b"/tmp".len();
        while let Some(entry) = next {
            len += 1 + entry.name.len();
            if len >= abi::linux_workspace::PATH_MAX {
                return Err(-ENAMETOOLONG);
            }
            next = self.directory_entry(&entry.directory)?;
        }

        // Fill from the end so only the returned buffer needs an allocation.
        let mut path = Vec::new();
        path.try_reserve_exact(len + 1).map_err(|_| -ENOMEM)?;
        path.resize(len + 1, 0);
        let mut next = leaf;
        while let Some(entry) = next {
            let start = len - entry.name.len();
            path[start..len].copy_from_slice(&entry.name);
            len = start - 1;
            path[len] = b'/';
            next = self.directory_entry(&entry.directory)?;
        }
        path[..len].copy_from_slice(b"/tmp");
        Ok(path)
    }

    pub fn parent(&self, dir: &Handle) -> Result<Handle, isize> {
        Ok(match self.directory_entry(dir)? {
            Some(entry) => entry.directory.clone(),
            None => self.root(),
        })
    }

    /// Both names are checked before changing either one. Unrelated open
    /// objects keep their original bytes, including an unlinked destination.
    pub fn rename(
        &mut self,
        old_dir: &Handle,
        old: &[u8],
        new_dir: &Handle,
        new: &[u8],
        no_replace: bool,
    ) -> Result<(), isize> {
        self.move_name((old_dir, old), (new_dir, new), no_replace, false)
            .map(|_| ())
    }

    /// Returns false for two names of the same file. In that case there is
    /// no notification, no reservation and no whiteout.
    fn move_name(
        &mut self,
        (old_dir, old): (&Handle, &[u8]),
        (new_dir, new): (&Handle, &[u8]),
        no_replace: bool,
        hide_old: bool,
    ) -> Result<bool, isize> {
        let a = self.directory(old_dir)?;
        let b = self.directory(new_dir)?;
        Self::name(old)?;
        Self::name(new)?;
        let src = self
            .link(old_dir, old)
            .ok_or_else(|| self.missing(old_dir))?;
        if self.links[src].target.0.special == SpecialFile::Whiteout {
            return Err(-ENOENT);
        }
        let dst = self.link(new_dir, new);
        let visible = dst.filter(|&i| self.links[i].target.0.special != SpecialFile::Whiteout);
        if no_replace && visible.is_some() {
            return Err(-EEXIST);
        }
        let moved = self.links[src].target.clone();
        if visible.is_some_and(|i| Arc::ptr_eq(&self.links[i].target.0, &moved.0)) {
            return Ok(false);
        }
        if moved.link_count() > 1 && self.publication_name(new_dir, new) {
            return Err(-abi::errno::EACCES);
        }
        if self.immutable(&moved) || dst.is_some_and(|i| self.immutable(&self.links[i].target)) {
            return Err(-abi::errno::EACCES);
        }
        let is_dir = matches!(moved.0.object, Object::Directory { .. });
        if is_dir {
            let mut at = new_dir.clone();
            loop {
                if at.0.number == moved.0.number {
                    return Err(-EINVAL);
                }
                if at.0.number == ROOT {
                    break;
                }
                at = self.parent(&at)?;
            }
        }
        if let Some(i) = visible {
            let replaced = &self.links[i].target.0;
            match (is_dir, &replaced.object) {
                (true, Object::File { .. }) => return Err(-ENOTDIR),
                (false, Object::Directory { .. }) => return Err(-EISDIR),
                (true, Object::Directory { children, .. }) if !children.lock().slots.is_empty() => {
                    return Err(-ENOTEMPTY);
                }
                _ => {}
            }
        }
        // Preserve the original name in its slot as a whiteout. Prepare
        // the destination first so neither name can disappear on failure.
        if hide_old && old_dir.0.special != SpecialFile::Opaque {
            let marker = self.marker.clone().ok_or(-EINVAL)?;
            let place = match dst {
                Some(slot) => LinkPlace::Replace(slot),
                None => self.prepare_link(new_dir, new, 0, false)?,
            };
            if is_dir {
                self.invalidate_parent_paths();
            }
            self.install_link(new_dir, place, &moved);
            self.links[src].target = marker;
            return Ok(true);
        }
        let owner = &self.root.0.owner;
        let (was, is) = (block(old.len()), block(new.len()));
        let mut name = Vec::new();
        {
            let mut children = new_dir.children().lock();
            let mut usage = owner.usage.lock();
            let table = a != b && dst.is_none();
            let more = if table { children.growth() } else { [0; 2] };
            let cost = sum([[is.saturating_sub(was), is], more]);
            owner.admit(&mut usage, cost.map(|n| owner.kept(n)))?;
            name.try_reserve_exact(new.len()).map_err(|_| -ENOMEM)?;
            name.extend_from_slice(new);
            if table {
                let before = children.held();
                let reserved = children.reserve();
                usage.bytes += owner.kept(children.held() - before);
                reserved?;
            }
            usage.bytes = usage.bytes + owner.kept(is) - owner.kept(was);
        }
        if is_dir {
            self.invalidate_parent_paths();
        }
        // Exclusive access covers namespace edits; all fallible work is done.
        // swap_remove moves the final entry, which may be the source name.
        let mut src = src;
        if let Some(slot) = dst {
            if src == self.links.len() - 1 {
                src = slot;
            }
            self.remove_link(slot);
        }
        {
            let mut children = old_dir.children().lock();
            let at = children.name_position(&self.links, old).unwrap();
            children.by_name.remove(at);
            if a != b {
                children.remove_slot(src);
            }
        }
        let mut children = new_dir.children().lock();
        let at = children.name_position(&self.links, new).unwrap_err();
        if a != b {
            children.insert_slot(src);
        }
        self.links[src].directory = new_dir.clone();
        self.links[src].name = name;
        children.by_name.insert(at, (new.len(), src));
        Ok(true)
    }

    /// The overlay: leave a whiteout at `name` of `parent`, removing what the
    /// upper layer had there first. A directory goes only when it holds no
    /// name but whiteouts, `hidden` at least of them when it merges with the
    /// lower directory (the lower layer's names there: each one hidden).
    /// Where the upper layer has no node, the lower one's kind decides
    /// (`lower_directory`).
    pub(super) fn whiteout(
        &mut self,
        parent: &Handle,
        name: &[u8],
        directory: Option<usize>,
        lower_directory: bool,
    ) -> Result<(), isize> {
        let marker = self.marker.clone().ok_or(-EINVAL)?;
        self.directory(parent)?;
        Self::name(name)?;
        if let Some(i) = self.link(parent, name) {
            let target = self.links[i].target.clone();
            match (&target.0.object, directory) {
                _ if target.0.special == SpecialFile::Whiteout => return Err(-ENOENT),
                (Object::Directory { .. }, None) => return Err(-EISDIR),
                (Object::File { .. }, Some(_)) => return Err(-ENOTDIR),
                (Object::Directory { children, .. }, Some(hidden)) => {
                    let (count, only_whiteouts) = {
                        let slots = &children.lock().slots;
                        let only = slots.iter().all(|&slot| {
                            self.links[slot].target.0.special == SpecialFile::Whiteout
                        });
                        (slots.len(), only)
                    };
                    let merged = target.0.special != SpecialFile::Opaque;
                    if !only_whiteouts || merged && count < hidden {
                        return Err(-ENOTEMPTY);
                    }
                    // Each removal may move another link into a freed slot:
                    // read the directory's first slot again every time.
                    loop {
                        let first = children.lock().slots.first().copied();
                        let Some(slot) = first else { break };
                        self.remove_link(slot);
                    }
                    self.invalidate_parent_paths();
                }
                _ => {
                    if self.immutable(&target) {
                        return Err(-abi::errno::EACCES);
                    }
                }
            }
            let i = self.link(parent, name).ok_or(-ENOENT)?;
            self.install_link(parent, LinkPlace::Replace(i), &marker);
            return Ok(());
        } else if parent.0.special == SpecialFile::Opaque {
            // Nothing of the lower layer shows below this directory.
            return Err(-ENOENT);
        } else {
            match (directory, lower_directory) {
                (Some(_), false) => return Err(-ENOTDIR),
                (None, true) => return Err(-EISDIR),
                (Some(hidden), true) if hidden > 0 => return Err(-ENOTEMPTY),
                _ => {}
            }
        }
        let place = self.prepare_link(parent, name, 0, false)?;
        self.install_link(parent, place, &marker);
        Ok(())
    }

    pub fn unlink(&mut self, parent: &Handle, name: &[u8], directory: bool) -> Result<(), isize> {
        self.directory(parent)?;
        Self::name(name)?;
        let i = self
            .link(parent, name)
            .ok_or_else(|| self.missing(parent))?;
        if self.links[i].target.0.special == SpecialFile::Whiteout {
            return Err(-ENOENT);
        }
        if self.immutable(&self.links[i].target) {
            return Err(-abi::errno::EACCES);
        }
        let target = &self.links[i].target.0;
        match (&target.object, directory) {
            (Object::Directory { .. }, false) => return Err(-EISDIR),
            (Object::File { .. }, true) => return Err(-ENOTDIR),
            (Object::Directory { children, .. }, true) if !children.lock().slots.is_empty() => {
                return Err(-ENOTEMPTY);
            }
            _ => {}
        }
        if directory {
            self.invalidate_parent_paths();
        }
        self.remove_link(i);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files mount counts all it keeps in the heap: whatever a program
    /// fills it with ends in ENOSPC within the bound, and comes back.
    #[test]
    fn the_files_mount_counts_nodes_names_tables_and_blocks() {
        const MAX: usize = 1 << 20;
        let mut fs = PrivateWorkspace::overlay(1 << 16, MAX).unwrap();
        let root = fs.root();
        let used = |fs: &PrivateWorkspace| fs.root.0.owner.usage.lock().bytes;
        let clear = |fs: &mut PrivateWorkspace, dir: &Handle, n: usize| {
            for i in 0..n {
                fs.unlink(dir, format!("{i:0200}").as_bytes(), false)
                    .unwrap();
            }
        };
        // Names alone, then bytes beside what the emptied directory keeps.
        let dir = fs.create(&root, b"dir", true).unwrap();
        let mut names = 0;
        let error = loop {
            match fs.create(&dir, format!("{names:0200}").as_bytes(), false) {
                Ok(_) => names += 1,
                Err(error) => break error,
            }
        };
        assert_eq!(error, -ENOSPC);
        assert!(names > 1500 && names < MAX / 200 && used(&fs) <= MAX);
        clear(&mut fs, &dir, names);
        assert!(used(&fs) >= names * size_of::<Link>() && used(&fs) < MAX / 3);
        fs.unlink(&root, b"dir", true).unwrap();
        drop(dir);
        let empty = used(&fs);

        // A file's block counts whole, also the part no byte lies in yet.
        let file = fs.create(&root, b"file", false).unwrap();
        let mut end = 0;
        let error = loop {
            match fs.write_at(&file, end, &[1; 1000]) {
                Ok(n) => end += n,
                Err(error) => break error,
            }
            let held = fs.file(&file).unwrap().lock().capacity();
            assert!(held >= end && used(&fs) >= empty + held && used(&fs) <= MAX);
        };
        assert_eq!(error, -ENOSPC);
        assert!(MAX - empty - end < 2000);
        assert_eq!(fs.create(&root, &[b'n'; 255], false).err(), Some(-ENOSPC));
        // The whiteout can reuse an existing link even at capacity. A
        // move needing an extra name is checked before either name changes.
        let before = used(&fs);
        fs.whiteout(&root, b"file", None, false).unwrap();
        assert_eq!(used(&fs), before);
        assert!(used(&fs) <= MAX);
        assert_eq!(fs.lookup(&root, b"file").err(), Some(-ENOENT));
        // Cut short it gives the rest back; gone, all of it.
        fs.truncate(&file, 100).unwrap();
        assert!(used(&fs) < empty + 1000);
        fs.create(&root, b"file", false).unwrap();
        fs.unlink(&root, b"file", false).unwrap();
        let copy = fs.create(&root, b"copy", false).unwrap();
        assert_eq!(fs.copy_between(&file, 0, &copy, 0, 100), Ok(100));
        fs.rename(&root, b"copy", &root, &[b'n'; 255], false)
            .unwrap();
        fs.unlink(&root, &[b'n'; 255], false).unwrap();
        drop((file, copy));
        assert_eq!(used(&fs), empty);
    }

    #[test]
    fn overwrites_and_extension_within_a_charged_block_respect_both_quota_modes() {
        const MAX: usize = 64 * 1024;
        let mut fs = PrivateWorkspace::overlay(8, MAX).unwrap();
        let root = fs.root();
        let file = fs.create(&root, b"file", false).unwrap();
        let filler = fs.create(&root, b"other", false).unwrap();
        let used = || root.0.owner.usage.lock().bytes;
        fs.write_at(&file, 0, &[9; 4096]).unwrap();
        fs.write_at(&file, 4096, &[7; 4096]).unwrap();
        let end = fs.file(&file).unwrap().lock().capacity();
        assert!(end > 8192);
        fs.truncate(&filler, MAX - used()).unwrap();
        assert_eq!(used(), MAX);
        assert_eq!(fs.write_at(&file, 0, b"X"), Ok(1));
        assert_eq!(fs.write_at(&file, end - 1, b"Y"), Ok(1));
        assert_eq!(fs.write_at(&file, end, b"Z"), Err(-ENOSPC));
        assert_eq!(used(), MAX);
        let mut buf = [1; 2];
        assert_eq!(fs.read_at(&file, end - 2, &mut buf), Ok(2));
        assert_eq!(buf, [0, b'Y']);

        // A private workspace counts file length, even with spare capacity.
        let mut private = PrivateWorkspace::new(2, 2).unwrap();
        let file = private.create(&private.root(), b"f", false).unwrap();
        assert_eq!(private.write_at(&file, 0, b"x"), Ok(1));
        assert_eq!(private.write_at(&file, 1, b"y"), Ok(1));
        assert_eq!(private.write_at(&file, 2, b"z"), Err(-ENOSPC));
        assert_eq!(private.write_at(&file, 1, b"w"), Ok(1));
        assert_eq!(private.root.0.owner.usage.lock().bytes, 2);
    }

    #[test]
    fn the_files_mount_charges_disjoint_mappings_and_releases_their_table() {
        let mut fs = PrivateWorkspace::overlay(20, 1 << 20).unwrap();
        let root = fs.root();
        let file = fs.create(&root, b"mapped", false).unwrap();
        let fill = fs.create(&root, b"other", false).unwrap();
        let used = || root.0.owner.usage.lock().bytes;
        fs.truncate(&file, 40 * 4096).unwrap();
        let before = used();
        let map =
            |n: usize| fs.map_shared(&file, 1, file.0.number, n * 8192..n * 8192 + 4096, true);
        for i in 0..16 {
            map(i).unwrap();
        }
        let full = used();
        assert!(full > before + 256);
        map(7).unwrap();
        assert_eq!(used(), full);
        fs.truncate(&fill, (1 << 20) - full).unwrap();
        assert_eq!(map(16), Err(-ENOSPC));
        assert_eq!(used(), 1 << 20);
        map(7).unwrap();
        fs.truncate(&fill, 0).unwrap();
        map(16).unwrap();
        assert!(used() > full);
        fs.change(&file, |_, _, data| data.sync_shared_pages())
            .unwrap();
        assert_eq!(used(), before);
    }

    #[test]
    fn hiding_an_open_file_at_the_node_limit_does_not_admit_another_inode() {
        let mut fs = PrivateWorkspace::overlay(2, 8192).unwrap();
        let root = fs.root();
        let open = fs.create(&root, b"file", false).unwrap();
        let usage = || {
            let u = root.0.owner.usage.lock();
            (u.bytes, u.nodes)
        };
        let before = usage();
        assert_eq!(before.1, 2);
        fs.whiteout(&root, b"file", None, false).unwrap();
        assert_eq!(usage(), before);
        assert_eq!(fs.create(&root, b"file", false).err(), Some(-ENOSPC));
        assert_eq!(fs.lookup(&root, b"file").err(), Some(-ENOENT));
        assert_eq!(usage(), before);
        drop(open);
        assert_eq!(usage(), (before.0 - NODE, 1));
        fs.create(&root, b"file", false).unwrap();
        assert_eq!(usage(), before);
    }

    #[test]
    fn refused_replacements_preserve_marker_usage_and_next_request() {
        let mut fs = PrivateWorkspace::overlay(20, 4096).unwrap();
        let root = fs.root();
        let dir = fs.create(&root, b"dir", true).unwrap();
        fs.whiteout(&dir, b"hidden", None, false).unwrap();
        let visible = fs.create(&dir, b"visible", false).unwrap();
        fs.hard_link(&dir, b"visible", &dir, b"alias").unwrap();
        let used = || root.0.owner.usage.lock().bytes;
        fs.truncate(&visible, 4096 - used()).unwrap();
        assert_eq!(used(), 4096);
        assert_eq!(
            fs.move_name((&dir, b"visible"), (&dir, b"not_there"), false, true),
            Err(-ENOSPC)
        );
        assert_eq!(fs.lookup(&dir, b"not_there").err(), Some(LOWER));
        for name in [b"visible".as_slice(), b"alias"] {
            assert_eq!(
                fs.move_name((&dir, b"visible"), (&dir, name), false, true),
                Ok(false)
            );
            assert_eq!(
                fs.move_name((&dir, b"visible"), (&dir, name), true, true),
                Err(-EEXIST)
            );
            assert_eq!(fs.lookup(&dir, name).unwrap().0.number, visible.0.number);
            assert_eq!(visible.link_count(), 2);
        }
        assert_eq!(
            fs.rename(&root, b"dir", &dir, b"hidden", true),
            Err(-EINVAL)
        );
        assert_eq!(
            fs.create_node(
                &dir,
                b"hidden",
                false,
                SpecialFile::Symlink(vec![b'x'; 512])
            )
            .err(),
            Some(-ENOSPC)
        );
        assert_eq!(used(), 4096);
        assert_eq!(fs.lookup(&dir, b"hidden").err(), Some(-ENOENT));
        assert_eq!(fs.create(&dir, b"next", false).err(), Some(-ENOSPC));
        assert_eq!(
            fs.move_name((&dir, b"visible"), (&dir, b"hidden"), true, true),
            Ok(true)
        );
        assert_eq!(fs.lookup(&dir, b"visible").err(), Some(-ENOENT));
        assert_eq!(
            fs.lookup(&dir, b"hidden").unwrap().0.number,
            visible.0.number
        );
        assert_eq!(visible.link_count(), 2);
        assert_eq!(used(), 4096);
    }

    #[test]
    fn hard_links_share_the_inode_charge_and_survive_name_replacement() {
        let mut fs = PrivateWorkspace::new(5, 8).unwrap();
        let root = fs.root();
        let dir = fs.create(&root, b"deps", true).unwrap();
        let src = fs.create(&dir, b"bin", false).unwrap();
        fs.write_at(&src, 0, b"original").unwrap();
        fs.hard_link(&dir, b"bin", &root, b"alias").unwrap();
        let alias = fs.lookup(&root, b"alias").unwrap();
        assert!(Arc::ptr_eq(&src.0, &alias.0));
        assert_eq!(alias.link_count(), 2);
        assert_eq!(fs.root.0.owner.usage.lock().bytes, 8);
        fs.write_at(&alias, 0, b"next").unwrap();
        let mut out = [0; 8];
        fs.read_at(&src, 0, &mut out).unwrap();
        assert_eq!(&out, b"nextinal");
        fs.rename(&dir, b"bin", &root, b"alias", false).unwrap();
        assert!(fs.lookup(&dir, b"bin").is_ok());
        assert_eq!(fs.rename(&dir, b"bin", &root, b"alias", true), Err(-EEXIST));

        let other = fs.create(&root, b"other", false).unwrap();
        assert_eq!(fs.hard_link(&dir, b"bin", &root, b"full"), Err(-ENOSPC));
        assert_eq!(
            fs.hard_link(&root, b"deps", &root, b"cycle"),
            Err(-abi::errno::EPERM)
        );
        // Destination removal swap-moves another directory slot.
        fs.rename(&root, b"alias", &root, b"other", false).unwrap();
        assert_eq!(other.link_count(), 0);
        assert!(Arc::ptr_eq(&fs.lookup(&root, b"other").unwrap().0, &src.0));
        fs.unlink(&dir, b"bin", false).unwrap();
        assert_eq!(src.link_count(), 1);
        fs.unlink(&root, b"other", false).unwrap();
        assert_eq!(src.link_count(), 0);
        assert_eq!(fs.read_at(&alias, 0, &mut out), Ok(8));
        drop(other);
        drop(src);
        drop(alias);
        assert_eq!(fs.root.0.owner.usage.lock().nodes, 2);
        assert_eq!(fs.root.0.owner.usage.lock().bytes, 0);
    }

    #[test]
    fn image_publication_keeps_one_name_and_one_mounted_generation() {
        struct Seed;
        impl file::WorkspaceDevice for Seed {
            fn read(&self, _: u32, _: &mut file::Page) -> Result<(), isize> {
                unreachable!()
            }
            fn write(&self, _: u32, _: &file::Page) -> Result<(), isize> {
                unreachable!()
            }
            fn flush(&self) -> Result<(), isize> {
                Ok(())
            }
            fn input_bytes(&self) -> usize {
                4096
            }
        }
        let volume = WorkspaceVolume::new(Arc::new(Seed), 10).unwrap();
        let mut fs = PrivateWorkspace::with_volume(12, 128, Some(volume)).unwrap();
        let root = fs.root();
        let output = abi::storage::workspace_image::OUTPUT_NAME;
        fs.create(&root, b"file", false).unwrap();
        assert_eq!(
            fs.hard_link(&root, b"file", &root, output),
            Err(-abi::errno::EACCES)
        );
        fs.hard_link(&root, b"file", &root, b"alias").unwrap();
        assert_eq!(
            fs.rename(&root, b"alias", &root, output, false),
            Err(-abi::errno::EACCES)
        );
        fs.unlink(&root, b"file", false).unwrap();
        fs.rename(&root, b"alias", &root, output, false).unwrap();
        assert_eq!(
            fs.hard_link(&root, output, &root, b"premature"),
            Err(-abi::errno::EACCES)
        );
        let foreign = PrivateWorkspace::new(1, 1).unwrap().root();
        fs.create(&root, b"ordinary", false).unwrap();
        assert_eq!(
            fs.hard_link(&root, b"ordinary", &foreign, b"foreign"),
            Err(-EXDEV)
        );
    }

    #[test]
    fn namespace_slots_follow_renames_replacement_and_removal() {
        let mut fs = PrivateWorkspace::new(12, 16).unwrap();
        let root = fs.root();
        let a = fs.create(&root, b"a", true).unwrap();
        let b = fs.create(&root, b"b", true).unwrap();
        let replaced = fs.create(&a, b"entry", true).unwrap();
        let sibling = fs.create(&a, b"entry-next", false).unwrap();
        let moved = fs.create(&b, b"entry", true).unwrap();

        assert_eq!(fs.rename(&b, b"entry", &a, b"entry", true), Err(-EEXIST));
        assert!(fs.linked(&replaced) && fs.linked(&moved));
        fs.rename(&b, b"entry", &a, b"entry", false).unwrap();
        assert!(!fs.linked(&replaced));
        assert_eq!(fs.directory(&replaced), Err(-ENOENT));
        assert!(Arc::ptr_eq(&fs.lookup(&a, b"entry").unwrap().0, &moved.0));
        assert!(fs.lookup(&b, b"entry").is_err());
        assert!(fs.linked(&sibling));

        let child = fs.create(&moved, b"child", false).unwrap();
        assert_eq!(fs.unlink(&a, b"entry", true), Err(-ENOTEMPTY));
        fs.rename(&moved, b"child", &b, b"entry", false).unwrap();
        fs.unlink(&a, b"entry", true).unwrap();
        assert!(!fs.linked(&moved));
        let reused = fs.create(&a, b"entry", false).unwrap();
        assert!(fs.linked(&reused) && !fs.linked(&moved) && !fs.linked(&replaced));
        fs.rename(&b, b"entry", &a, b"entry", false).unwrap();
        assert!(fs.linked(&child) && !fs.linked(&reused));

        // Iteration still uses enumeration slots; the name index is a separate ordering.
        let listed: Vec<_> = fs
            .links
            .iter()
            .map(|l| (l.directory.0.number, l.name.as_slice()))
            .collect();
        assert_eq!(
            listed,
            [
                (ROOT, b"a".as_slice()),
                (ROOT, b"b"),
                (a.0.number, b"entry"),
                (a.0.number, b"entry-next")
            ]
        );
        for (slot, entry) in fs.links.iter().enumerate() {
            if let Object::Directory { link_slot, .. } = &entry.target.0.object {
                assert_eq!(link_slot.load(Ordering::Relaxed), slot);
            }
            assert_eq!(entry.target.link_count(), 1);
            assert_eq!(fs.link(&entry.directory, &entry.name), Some(slot));
        }
    }

    #[test]
    fn same_length_names_stay_distinct_when_a_slot_moves_between_directories() {
        let mut fs = PrivateWorkspace::new(12, 8).unwrap();
        let root = fs.root();
        let dir = fs.create(&root, b"sub", true).unwrap();
        let prefix = fs.create(&root, b"a", false).unwrap();
        let left = fs.create(&root, b"a\xfe", false).unwrap();
        let replaced = fs.create(&dir, b"a\xff", false).unwrap();
        let right = fs.create(&root, b"a\xff", false).unwrap();
        assert!(matches!(fs.create(&root, b"a\xfe", false), Err(e) if e == -EEXIST));
        fs.rename(&root, b"a\xff", &dir, b"a\xff", false).unwrap();
        assert!(!fs.linked(&replaced));
        fs.rename(&root, b"a", &dir, b"a-long", true).unwrap();
        for (parent, name, expected) in [
            (&dir, &b"a-long"[..], &prefix),
            (&dir, &b"a\xff"[..], &right),
            (&root, &b"a\xfe"[..], &left),
        ] {
            assert!(Arc::ptr_eq(
                &fs.lookup(parent, name).unwrap().0,
                &expected.0
            ));
        }
        assert!(matches!(fs.lookup(&root, b"a\xff"), Err(e) if e == -ENOENT));
    }

    #[test]
    fn rename_preserves_both_open_files_and_releases_only_the_last_reference() {
        let mut fs = PrivateWorkspace::new(4, 6).unwrap();
        let root = fs.root();
        let a = fs.create(&root, b"new", false).unwrap();
        let b = fs.create(&root, b"old", false).unwrap();
        fs.write_at(&a, 0, b"abc").unwrap();
        fs.write_at(&b, 0, b"xyz").unwrap();
        assert_eq!(fs.rename(&root, b"new", &root, b"old", true), Err(-EEXIST));
        fs.rename(&root, b"new", &root, b"old", false).unwrap();
        assert!(matches!(fs.lookup(&root,b"new"),Err(e) if e==-ENOENT));
        let mut bytes = [0; 3];
        let current = fs.lookup(&root, b"old").unwrap();
        fs.read_at(&current, 0, &mut bytes).unwrap();
        assert_eq!(&bytes, b"abc");
        fs.read_at(&b, 0, &mut bytes).unwrap();
        assert_eq!(&bytes, b"xyz");
        assert_eq!(fs.write_at(&a, 3, b"!"), Err(-ENOSPC));
        drop(b);
        fs.write_at(&a, 3, b"!").unwrap();
        fs.unlink(&root, b"old", false).unwrap();
        assert_eq!(fs.read_at(&a, 3, &mut bytes).unwrap(), 1);
        assert_eq!(bytes[0], b'!');
    }
    #[test]
    fn directory_handles_follow_ancestor_moves_and_reject_detached_names() {
        let mut fs = PrivateWorkspace::new(24, 16).unwrap();
        let root = fs.root();
        let top = fs.create(&root, b"a", true).unwrap();
        let target = fs.create(&root, b"b", true).unwrap();
        let child = fs.create(&top, b"sub", true).unwrap();
        let file = fs.create(&child, b"file", false).unwrap();
        let old_name = fs.create(&target, b"moved", true).unwrap();
        fs.rename(&root, b"a", &target, b"moved", false).unwrap();
        assert_eq!(fs.path_of(&root).unwrap(), b"/tmp\0");
        assert!(Arc::ptr_eq(&fs.parent(&root).unwrap().0, &root.0));
        assert_eq!(fs.path_of(&child).unwrap(), b"/tmp/b/moved/sub\0");
        assert!(Arc::ptr_eq(&fs.parent(&top).unwrap().0, &target.0));
        assert_eq!(fs.path_of(&old_name), Err(-ENOENT));
        assert!(matches!(fs.parent(&old_name), Err(e) if e == -ENOENT));
        assert_eq!(fs.path_of(&file), Err(-ENOTDIR));
        let unrelated = PrivateWorkspace::new(1, 0).unwrap();
        assert_eq!(unrelated.path_of(&child), Err(-EXDEV));

        let name = [b'd'; 255];
        let mut dir = root;
        for _ in 0..16 {
            dir = fs.create(&dir, &name, true).unwrap();
        }
        assert_eq!(fs.path_of(&dir), Err(-ENAMETOOLONG));
    }

    #[test]
    fn cannot_move_a_directory_into_its_child_or_cross_workspace_owners() {
        let mut fs = PrivateWorkspace::new(6, 8).unwrap();
        let other = PrivateWorkspace::new(6, 8).unwrap();
        let root = fs.root();
        let foreign = other.root();
        let a = fs.create(&root, b"a", true).unwrap();
        let b = fs.create(&a, b"b", true).unwrap();
        assert_eq!(fs.rename(&root, b"a", &b, b"x", false), Err(-EINVAL));
        assert_eq!(fs.rename(&root, b"a", &foreign, b"x", false), Err(-EXDEV));
        assert!(matches!(fs.create(&foreign,b"x",false),Err(e) if e==-EXDEV));
        fs.rename(&a, b"b", &root, b"moved", false).unwrap();
        assert_eq!(fs.parent(&b).unwrap().0.number, root.0.number);
        assert!(fs.lookup(&a, b"b").is_err());
        assert!(fs.lookup(&root, b"moved").is_ok());
    }

    #[cfg(unix)]
    mod disk_tests {
        use super::file::{PAGE_BYTES, Page, WorkspaceDevice};
        use super::*;
        use abi::errno::EIO;
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::{
            fs::{File, OpenOptions},
            os::unix::fs::FileExt,
        };

        #[test]
        fn repeated_sync_keeps_the_sealed_inode_and_rejects_later_changes() {
            struct CommitCount(AtomicUsize);
            impl WorkspaceDevice for CommitCount {
                fn read(&self, _: u32, _: &mut Page) -> Result<(), isize> {
                    unreachable!()
                }
                fn write(&self, _: u32, _: &Page) -> Result<(), isize> {
                    Ok(())
                }
                fn flush(&self) -> Result<(), isize> {
                    Ok(())
                }
                fn publish(&self, op: u32, _: u32, _: Option<&Page>) -> Result<(), isize> {
                    if op == abi::storage::workspace_image::SEAL {
                        assert_eq!(self.0.fetch_add(1, Ordering::SeqCst), 0);
                    }
                    Ok(())
                }
            }
            let device = Arc::new(CommitCount(AtomicUsize::new(0)));
            let volume = WorkspaceVolume::new(device.clone(), 2).unwrap();
            let mut fs = PrivateWorkspace::with_volume(4, 32, Some(volume)).unwrap();
            let root = fs.root();
            let output = fs.create(&root, b"output", false).unwrap();
            fs.write_at(&output, 0, b"published").unwrap();
            fs.file(&output).unwrap().lock().publish().unwrap();
            fs.file(&output).unwrap().lock().publish().unwrap();
            assert_eq!(device.0.load(Ordering::SeqCst), 1);
            assert_eq!(
                fs.write_at(&output, 0, b"changed"),
                Err(-abi::errno::EACCES)
            );
            assert_eq!(fs.truncate(&output, 0), Err(-abi::errno::EACCES));
            assert_eq!(
                fs.rename(&root, b"output", &root, b"other", false),
                Err(-abi::errno::EACCES)
            );
            assert_eq!(fs.unlink(&root, b"output", false), Err(-abi::errno::EACCES));
            assert_eq!(fs.file(&output).unwrap().lock().charged(), 9);
        }
        struct Disk {
            file: File,
            writes: AtomicUsize,
            fail_write: AtomicUsize,
            flushes: AtomicUsize,
        }

        impl WorkspaceDevice for Disk {
            fn read(&self, slot: u32, page: &mut Page) -> Result<(), isize> {
                self.file
                    .read_exact_at(page, u64::from(slot) * PAGE_BYTES as u64)
                    .map_err(|_| -EIO)
            }
            fn write(&self, slot: u32, page: &Page) -> Result<(), isize> {
                let count = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
                if self.fail_write.load(Ordering::SeqCst) == count {
                    return Err(-EIO);
                }
                self.file
                    .write_all_at(page, u64::from(slot) * PAGE_BYTES as u64)
                    .map_err(|_| -EIO)
            }
            fn flush(&self) -> Result<(), isize> {
                self.file.sync_all().map_err(|_| -EIO)?;
                self.flushes.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        #[test]
        fn private_disk_preserves_snapshots_sparse_holes_and_atomic_failed_writes() {
            use std::os::unix::fs::OpenOptionsExt;
            let path = std::env::temp_dir().join(std::format!(
                "kagiroi-private-disk-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            std::fs::remove_file(path).unwrap();
            file.set_len(4 * PAGE_BYTES as u64).unwrap();
            let disk = Arc::new(Disk {
                file,
                writes: AtomicUsize::new(0),
                fail_write: AtomicUsize::new(0),
                flushes: AtomicUsize::new(0),
            });
            let volume = WorkspaceVolume::new(disk.clone(), 4).unwrap();
            let mut fs = PrivateWorkspace::with_volume(8, 512 << 20, Some(volume.clone())).unwrap();
            let live = fs.create(&fs.root(), b"output", false).unwrap();
            // The offset exceeds the RAM-profile grant. A hole never allocates device pages.
            let offset = (128 << 20) + PAGE_BYTES - 3;
            fs.write_at(&live, offset, b"ABCDEF").unwrap();
            let frozen = fs.freeze_file(&live).unwrap();
            assert_eq!(disk.writes.load(Ordering::SeqCst), 2);
            let mut bytes = [0; 8];
            fs.read_at(&frozen, offset - 2, &mut bytes).unwrap();
            assert_eq!(&bytes, b"\0\0ABCDEF");
            disk.fail_write.store(4, Ordering::SeqCst);
            assert_eq!(fs.write_at(&live, offset, b"broken"), Err(-EIO));
            fs.read_at(&live, offset - 2, &mut bytes).unwrap();
            assert_eq!(&bytes, b"\0\0ABCDEF");
            fs.write_at(&live, offset, b"abcdef").unwrap();
            fs.truncate(&live, offset + 1).unwrap();
            fs.truncate(&live, offset + 6).unwrap();
            fs.read_at(&live, offset - 2, &mut bytes).unwrap();
            assert_eq!(&bytes, b"\0\0a\0\0\0\0\0");
            fs.read_at(&frozen, offset - 2, &mut bytes).unwrap();
            assert_eq!(&bytes, b"\0\0ABCDEF");
            fs.rename(&fs.root(), b"output", &fs.root(), b"published", true)
                .unwrap();
            fs.unlink(&fs.root(), b"published", false).unwrap();
            fs.write_at(&live, offset + 2, b"!").unwrap();
            volume.sync(false).unwrap();
            assert_eq!(disk.flushes.load(Ordering::SeqCst), 1);
            drop(live);
            drop(frozen);
            assert_eq!(volume.allocation_count_for_test(), 0);
        }
    }
}
