//! Linux file operations on one mount of the shared filesystem interface.
//! Paths, flags, error numbers and open descriptions are translated here; the
//! backend sees only directory nodes and single names.
use abi::{
    errno::*,
    linux_workspace::{TimeChange, WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest},
    vfs_mount::mount_of_root_token,
};
use alloc::{boxed::Box, string::String, vec::Vec};
use kagiroi_vfs::{
    AttributeChange, Attributes, Backend, BackendCaps, Create, Error, LinkKind, Match, Name,
    NodeId, NodeKind, Posix, Replace, Security, Stream, Timestamp,
};

use super::{
    file_position::EFBIG,
    watch::{self, At, Journal},
    watch_wire::{
        IN_ATTRIB, IN_CLOSE_WRITE, IN_CREATE, IN_DELETE, IN_DELETE_SELF, IN_ISDIR, IN_MODIFY,
        IN_MOVE_SELF,
    },
};

pub(super) const EXDEV: isize = 18;
const EROFS: isize = 30;
const EMLINK: isize = 31;
const ENAMETOOLONG: isize = 36;
const O_ACCMODE: u32 = 3;
const O_CREAT: u32 = 0o100;
const O_EXCL: u32 = 0o200;
const O_NOCTTY: u32 = 0o400;
const O_TRUNC: u32 = 0o1000;
const O_APPEND: u32 = 0o2000;
const O_NONBLOCK: u32 = 0o4000;
const O_DIRECTORY: u32 = 0o040000;
const O_NOFOLLOW: u32 = 0o100000;
const O_LARGEFILE: u32 = 0o400000;
const O_CLOEXEC: u32 = 0o2000000;
const O_PATH: u32 = abi::boot_view::O_PATH;
const AT_REMOVEDIR: u32 = 0x200;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const MAX_LINKS_FOLLOWED: usize = 40;

/// Open descriptions of mount `n` carry `n` here, so a later request names its
/// mount without the Kernel knowing what a mount is. Mount zero keeps plain tokens.
const MOUNT_SHIFT: u32 = abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT;
const MOUNT_FIELD: u64 = abi::vfs_mount::DESCRIPTION_MOUNT_MASK;
const COUNTER_LIMIT: u64 = 1 << MOUNT_SHIFT;

pub use abi::vfs_mount::mount_of_token;

pub(super) fn errno(error: Error) -> isize {
    -match error {
        Error::NotFound => ENOENT,
        Error::Exists => EEXIST,
        Error::NotDirectory => ENOTDIR,
        Error::IsDirectory => EISDIR,
        Error::NotEmpty => ENOTEMPTY,
        Error::InvalidName | Error::InvalidArgument => EINVAL,
        Error::NameTooLong => ENAMETOOLONG,
        Error::ReadOnly => EROFS,
        Error::NoSpace => ENOSPC,
        Error::NotSupported => EOPNOTSUPP,
        Error::CrossMount => EXDEV,
        Error::TooManyLinks => EMLINK,
        Error::NoMemory => ENOMEM,
        Error::Io | Error::Corrupt => EIO,
    }
}

struct Description {
    token: u64,
    node: NodeId,
    flags: u32,
    position: u64,
    /// The entries as they were when this directory was first listed, so
    /// removing files while listing neither skips nor repeats a name.
    listing: Option<Vec<(Vec<u8>, u64, u8)>>,
    /// The name a file was opened under, and has now; none for a directory,
    /// which has only one to ask for.
    at: Option<At>,
}

pub struct BackendMount {
    identity: WorkspaceIdentity,
    number: u16,
    prefix: String,
    backend: Box<dyn Backend + Send>,
    /// The directory the names start from: the filesystem's root, or the
    /// folder this mount shows ([`Self::stand`]).
    root: NodeId,
    /// The mount whose numbers the files carry, the same through each mount
    /// of one filesystem.
    inodes: u16,
    /// The filesystem, where programs may map the pages of its files.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    lends: Option<super::shared_backend::SharedBackend>,
    /// What inotify tells of the files here.
    journal: Journal,
    clock: fn() -> Timestamp,
    descriptions: Vec<Description>,
    next: u64,
    max_open: usize,
    /// Where the last name walked goes on, when it left this mount (`EXDEV`):
    /// an absolute path, else empty.
    left: Vec<u8>,
    /// The next request's group may look but not change (`abi::withheld`).
    pub(super) look_only: bool,
    /// The next request's group does not see the programs' own folders
    /// (`abi::withheld::OWN_FOLDERS`).
    pub(super) veiled: bool,
    /// Whether programs open pipes by the names here. A workspace's would
    /// wait for the other end in its own table of names, where no program
    /// outside it comes.
    fifos: bool,
}

/// The longest file: a volume counts the pages of one in 32 bits.
const MAX_FILE_BYTES: u64 = (u32::MAX as u64) << 12;

/// The programs' own folders by their name in the root.
pub(super) const FOLDERS: &[u8] = b".apps";

impl BackendMount {
    /// `prefix` is the absolute path this mount is routed from; `number` is
    /// nonzero, since mount zero is the temporary workspace.
    pub fn new(
        identity: WorkspaceIdentity,
        number: u16,
        prefix: &str,
        backend: Box<dyn Backend + Send>,
        clock: fn() -> Timestamp,
        max_open: usize,
    ) -> Result<Self, isize> {
        if !identity.valid()
            || number == 0
            || u64::from(number) > MOUNT_FIELD
            || max_open == 0
            || abi::vfs_mount::MountRoute::new(prefix, number, 0).is_err()
        {
            return Err(-EINVAL);
        }
        Ok(Self {
            identity,
            number,
            prefix: String::from(prefix),
            root: backend.root(),
            inodes: number,
            backend,
            #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
            lends: None,
            journal: Journal::default(),
            clock,
            descriptions: Vec::new(),
            next: 1,
            max_open,
            left: Vec::new(),
            look_only: false,
            veiled: false,
            fifos: false,
        })
    }

    /// This mount as one that shows a program's own folder of the filesystem
    /// that `home` mounts whole ([`Self::stand`] tells which).
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn of_folders(mut self, home: u16) -> Self {
        self.inodes = home;
        self
    }

    /// Programs without a workspace map the pages of the files here, which
    /// are those of `volume`.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn lending(self, volume: super::shared_backend::SharedBackend) -> Self {
        let mut mount = self.telling(&volume);
        mount.lends = Some(volume);
        mount.fifos = true;
        mount
    }

    /// Whoever watches files of `volume` hears of the changes made here.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn telling(mut self, volume: &super::shared_backend::SharedBackend) -> Self {
        self.journal = volume.journal().clone();
        self
    }

    /// Where inotify hears of the open file `token`, and its number there.
    pub(super) fn watched(&self, token: u64) -> Result<(&Journal, u64), isize> {
        if mount_of_root_token(token) == Some(self.number) {
            return Ok((&self.journal, self.root.0));
        }
        let node = self.descriptions[self.index(token)?].node;
        Ok((&self.journal, node.0))
    }

    /// `mask` happened to `node`, met as `at`.
    fn tell(&mut self, mask: u32, node: NodeId, at: Option<At>) {
        if !self.journal.watched() {
            return;
        }
        let is_directory = self
            .attributes(node)
            .is_ok_and(|attributes| attributes.kind == NodeKind::Directory);
        if is_directory {
            let own = self.own_name(node);
            let mask = mask | IN_ISDIR;
            self.journal.event(mask, Some(node.0), own.as_ref());
        } else {
            self.journal.event(mask, Some(node.0), at.as_ref());
        }
    }

    /// `mask` happened to the name `name` of `directory`.
    fn tell_name(&self, mask: u32, directory: NodeId, name: Name<'_>) {
        if self.journal.watched() {
            let at = At::new(directory.0, name.bytes());
            self.journal.event(mask, None, Some(&at));
        }
    }

    /// `mask` happened to the open file in `slot`.
    fn tell_open(&mut self, mask: u32, slot: usize) {
        if self.journal.watched() {
            let open = &self.descriptions[slot];
            let (node, at) = (open.node, open.at.clone());
            self.tell(mask, node, at);
        }
    }

    /// The one name of a directory.
    fn own_name(&mut self, directory: NodeId) -> Option<At> {
        if directory == self.backend.root() {
            return None;
        }
        let parent = self.backend.parent(directory).ok()?;
        let mut own = None;
        self.backend
            .read_directory(parent, &mut |entry| {
                if entry.node == directory {
                    own = Some(At::new(parent.0, entry.name));
                }
                Ok(())
            })
            .ok()?;
        own
    }

    /// The file is gone with its last name and its last open description.
    fn tell_gone(&mut self, node: NodeId) {
        if self.journal.watched() && self.attributes(node).is_err() {
            self.journal.event(IN_DELETE_SELF, Some(node.0), None);
        }
    }

    /// What `name` of `directory` is, and whether that is a directory.
    fn named(&mut self, directory: NodeId, name: Name<'_>) -> Option<(NodeId, bool)> {
        let node = self.backend.lookup(directory, name, Match::Exact).ok()?;
        let kind = self.attributes(node).ok()?.kind;
        Some((node, kind == NodeKind::Directory))
    }

    fn tell_moved(
        &mut self,
        (from, old): (NodeId, Name<'_>),
        (to, new): (NodeId, Name<'_>),
        (moved, is_directory): (NodeId, bool),
        replaced: Option<(NodeId, bool)>,
    ) {
        if replaced.is_some_and(|(node, _)| node == moved) {
            // Two names of one file: both stay.
            return;
        }
        let (a, b) = ((from.0, old.bytes()), (to.0, new.bytes()));
        let open = self.descriptions.iter_mut().filter_map(|v| v.at.as_mut());
        watch::renamed(open, a, Some(b));
        if !self.journal.watched() {
            return;
        }
        let kind = if is_directory { IN_ISDIR } else { 0 };
        self.journal
            .moved(kind, At::new(a.0, a.1), At::new(b.0, b.1));
        if let Some((node, false)) = replaced {
            self.journal.event(IN_ATTRIB, Some(node.0), None);
        }
        self.journal.event(IN_MOVE_SELF, Some(moved.0), None);
        if let Some((node, _)) = replaced {
            self.tell_gone(node);
        }
    }

    /// Pages of an open file for the program that asks, by the name the
    /// Kernel knows them by. It maps them only for a description of this file
    /// (its inode number, as an open reports it) opened that way.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn lend(&mut self, handle: u64, flags: u32, offset: u64, length: &[u8]) -> Result<i64, isize> {
        let volume = self.lends.clone().ok_or(-ENODEV)?;
        let (node, access) = {
            let description = &self.descriptions[self.index(handle)?];
            (description.node, description.flags & O_ACCMODE)
        };
        if access == 1 || flags & 2 != 0 && access == 0 {
            return Err(-EACCES);
        }
        if self.attributes(node)?.kind != NodeKind::File {
            return Err(-ENODEV);
        }
        let range = abi::linux_workspace::shared_map_range(offset, length).ok_or(-EINVAL)?;
        let scope = super::lent_pages::scope(self.identity, true);
        // Protection may be widened later up to what the file was opened for.
        volume.lend(node, (scope, self.inode_number(node)), range, access != 0)
    }

    /// What programs changed in the pages of an open file is the file's.
    fn write_back(&mut self, handle: u64) -> Result<(), isize> {
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        if let Some(volume) = &self.lends {
            let node = self.descriptions[self.index(handle)?].node;
            volume.write_back(node, (self.clock)()).map_err(errno)?;
        }
        let _ = handle;
        Ok(())
    }

    /// The next request is of the group whose own folder has the number
    /// `number`: its names start there, and none leads above it. The folder's
    /// name, or why there is none.
    pub(super) fn stand(&mut self, number: u64) -> Result<&[u8], isize> {
        let folders = Name::new(FOLDERS).map_err(errno)?;
        let folders = self
            .backend
            .lookup(self.backend.root(), folders, Match::Exact)
            .map_err(errno)?;
        let folder = self.folder().to_vec();
        let known = self.root.0 == number
            && Name::new(&folder).and_then(|name| self.backend.lookup(folders, name, Match::Exact))
                == Ok(self.root);
        if !known {
            let mut found = None;
            self.backend
                .read_directory(folders, &mut |entry| {
                    if entry.node.0 == number && entry.kind == NodeKind::Directory {
                        found = core::str::from_utf8(entry.name).ok().map(String::from);
                    }
                    Ok(())
                })
                .map_err(errno)?;
            let name = found.ok_or(-ENOENT)?;
            self.root = NodeId(number);
            self.prefix = alloc::format!("{}/{name}", abi::withheld::OWN_FOLDERS);
        }
        Ok(self.folder())
    }

    /// The last name of the prefix.
    fn folder(&self) -> &[u8] {
        let start = self.prefix.rfind('/').map_or(0, |at| at + 1);
        &self.prefix.as_bytes()[start..]
    }

    /// Retain the mounted filesystem across private-workspace generations.
    /// Descriptions and their retained inode references belong to the old one.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn change_workspace(&mut self, identity: WorkspaceIdentity) -> Result<(), isize> {
        if !identity.valid() {
            return Err(-EINVAL);
        }
        if self.identity != identity {
            while let Some(last) = self.descriptions.last() {
                self.backend.release(last.node).map_err(errno)?;
                self.descriptions.pop();
            }
            self.identity = identity;
        }
        Ok(())
    }

    pub fn number(&self) -> u16 {
        self.number
    }

    /// The workspace generation this mount's descriptions belong to (stage
    /// 5b-5: a direct request of another generation is not served).
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(crate) fn identity(&self) -> WorkspaceIdentity {
        self.identity
    }

    fn read_only(&self) -> bool {
        self.look_only || self.backend.info().caps.contains(BackendCaps::READ_ONLY)
    }

    fn index(&self, token: u64) -> Result<usize, isize> {
        self.descriptions
            .iter()
            .position(|description| description.token == token)
            .ok_or(-EBADF)
    }

    /// The access mode the open description `token` of this mount was
    /// opened with (stage 5b-5: the direct path adopts it).
    pub(crate) fn access_mode(&self, token: u64) -> Result<u32, isize> {
        Ok(self.descriptions[self.index(token)?].flags & (O_ACCMODE | O_PATH))
    }

    fn attributes(&mut self, node: NodeId) -> Result<Attributes, isize> {
        self.backend.attributes(node).map_err(errno)
    }

    fn mode(&mut self, node: NodeId) -> Result<u32, isize> {
        Ok(self
            .attributes(node)?
            .security
            .posix
            .map_or(0o777, |posix| u32::from(posix.mode)))
    }

    fn base(&mut self, token: u64) -> Result<NodeId, isize> {
        if mount_of_root_token(token) == Some(self.number) {
            return Ok(self.root);
        }
        let node = self.descriptions[self.index(token)?].node;
        if self.attributes(node)?.kind != NodeKind::Directory {
            return Err(-ENOTDIR);
        }
        Ok(node)
    }

    fn search(&mut self, directory: NodeId) -> Result<(), isize> {
        let attributes = self.attributes(directory)?;
        if attributes.kind != NodeKind::Directory {
            return Err(-ENOTDIR);
        }
        if attributes
            .security
            .posix
            .is_some_and(|posix| posix.mode & 0o100 == 0)
        {
            return Err(-EACCES);
        }
        Ok(())
    }

    /// The absolute path the last request's name goes on with outside this
    /// mount: a link's target or a parent of the root. Asked after `EXDEV`.
    pub(super) fn left(&mut self) -> Option<Vec<u8>> {
        Some(core::mem::take(&mut self.left)).filter(|path| !path.is_empty())
    }

    /// The name leaves for `to`, with what is `rest` of it.
    fn leaves(&mut self, to: &[u8], rest: &[u8]) -> isize {
        self.left = to.to_vec();
        if !rest.is_empty() {
            if !to.ends_with(b"/") {
                self.left.push(b'/');
            }
            self.left.extend_from_slice(rest);
        }
        if self.left.len() > abi::linux_workspace::PATH_MAX {
            self.left.clear();
            return -ENAMETOOLONG;
        }
        -EXDEV
    }

    fn component(&mut self, directory: NodeId, name: &[u8]) -> Result<NodeId, isize> {
        match name {
            b"." => Ok(directory),
            b".." if directory == self.root => {
                let end = self.prefix.rfind('/').unwrap_or(0).max(1);
                let above = self.prefix.as_bytes()[..end].to_vec();
                Err(self.leaves(&above, b""))
            }
            b".." => self.backend.parent(directory).map_err(errno),
            _ => {
                let name = Name::new(name).map_err(errno)?;
                self.backend
                    .lookup(directory, name, Match::Exact)
                    .map_err(errno)
            }
        }
    }

    /// The directory holding the last component, and that component. Links in
    /// the middle are followed; the last one only when `follow` is set. A link
    /// to an absolute path stays inside this mount or fails as another device.
    fn walk(&mut self, base: u64, path: &[u8], follow: bool) -> Result<(NodeId, Vec<u8>), isize> {
        if path.is_empty() || path.starts_with(b"/") || path.ends_with(b"/") {
            return Err(-EINVAL);
        }
        self.left.clear();
        let mut directory = self.base(base)?;
        let mut pending = path.to_vec();
        let mut start = 0;
        let mut followed = 0;
        loop {
            self.search(directory)?;
            let rest = &pending[start..];
            let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
            let name = rest[..end].to_vec();
            let last = end == rest.len();
            if name.is_empty() {
                start += end + 1;
                continue;
            }
            if self.veiled && directory == self.root && name == FOLDERS {
                return Err(-EACCES);
            }
            if last && (!follow || matches!(name.as_slice(), b"." | b"..")) {
                return Ok((directory, name));
            }
            let node = match self.component(directory, &name) {
                Ok(node) => node,
                Err(error) if error == -ENOENT && last => return Ok((directory, name)),
                Err(error) => {
                    return match self.left() {
                        Some(above) => Err(self.leaves(&above, &rest[end + 1..])),
                        None => Err(error),
                    };
                }
            };
            if self.attributes(node)?.kind == NodeKind::Link {
                followed += 1;
                if followed > MAX_LINKS_FOLLOWED {
                    return Err(-ELOOP);
                }
                let mut target = Vec::new();
                let kind = self.backend.link_target(node, &mut target).map_err(errno)?;
                if kind != LinkKind::Symbolic {
                    return Err(-ELOOP);
                }
                let relative: Vec<u8> = if target.starts_with(b"/") {
                    directory = self.root;
                    match target.strip_prefix(self.prefix.as_bytes()) {
                        Some(b"") => b".".to_vec(),
                        Some([b'/', inside @ ..]) => inside.to_vec(),
                        _ => {
                            let rest = if last { &b""[..] } else { &rest[end + 1..] };
                            return Err(self.leaves(&target, rest));
                        }
                    }
                } else {
                    target
                };
                let mut next = relative;
                if !last {
                    next.push(b'/');
                    next.extend_from_slice(&rest[end + 1..]);
                } else if next.is_empty() || next.ends_with(b"/") {
                    next.push(b'.');
                }
                if next.len() > abi::linux_workspace::PATH_MAX {
                    return Err(-ENAMETOOLONG);
                }
                pending = next;
                start = 0;
            } else if last {
                return Ok((directory, name));
            } else {
                directory = node;
                start += end + 1;
            }
        }
    }

    fn lookup(&mut self, base: u64, path: &[u8], follow: bool) -> Result<NodeId, isize> {
        let (directory, name) = self.walk(base, path, follow)?;
        self.component(directory, &name)
    }

    /// The regular file `path` leads to, which the caller may write, and the
    /// name it has there.
    fn writable_file(&mut self, base: u64, path: &[u8]) -> Result<(NodeId, At), isize> {
        let (directory, name) = self.walk(base, path, true)?;
        let node = self.component(directory, &name)?;
        match self.attributes(node)?.kind {
            NodeKind::File => {}
            NodeKind::Directory => return Err(-EISDIR),
            _ => return Err(-EINVAL),
        }
        if self.read_only() {
            return Err(-EROFS);
        }
        if self.mode(node)? & 0o200 == 0 {
            return Err(-EACCES);
        }
        Ok((node, At::new(directory.0, &name)))
    }

    fn writable_parent(&mut self, base: u64, path: &[u8]) -> Result<(NodeId, Vec<u8>), isize> {
        if self.read_only() {
            return Err(-EROFS);
        }
        let (directory, name) = self.walk(base, path, false)?;
        if self.mode(directory)? & 0o200 == 0 {
            return Err(-EACCES);
        }
        Ok((directory, name))
    }

    /// The parent and the last component of a name to be made. The mount's own
    /// root (no name left), `.` and `..` are there already.
    fn new_entry(&mut self, base: u64, path: &[u8]) -> Result<(NodeId, Vec<u8>), isize> {
        if path.is_empty() {
            self.base(base)?;
            return Err(-EEXIST);
        }
        let (directory, name) = self.writable_parent(base, path)?;
        if matches!(name.as_slice(), b"." | b"..") {
            return Err(-EEXIST);
        }
        Ok((directory, name))
    }

    /// The absolute path of a directory, ending in NUL.
    fn path_of(&mut self, directory: NodeId) -> Result<Vec<u8>, isize> {
        let mut names: Vec<Vec<u8>> = Vec::new();
        let mut node = directory;
        let root = self.root;
        while node != root {
            let parent = self.backend.parent(node).map_err(errno)?;
            let mut found = None;
            self.backend
                .read_directory(parent, &mut |entry| {
                    if entry.node == node {
                        found = Some(entry.name.to_vec());
                    }
                    Ok(())
                })
                .map_err(errno)?;
            // A removed directory has no path until its last handle closes.
            names.push(found.ok_or(-ENOENT)?);
            node = parent;
        }
        let mut path = self.prefix.clone().into_bytes();
        for name in names.iter().rev() {
            path.push(b'/');
            path.extend_from_slice(name);
        }
        if path.len() >= abi::linux_workspace::PATH_MAX {
            return Err(-ENAMETOOLONG);
        }
        path.push(0);
        Ok(path)
    }

    pub(super) fn root_inode(&self) -> u64 {
        self.inode_number(self.root)
    }

    fn inode_number(&self, node: NodeId) -> u64 {
        (u64::from(self.inodes) << MOUNT_SHIFT) | node.0
    }

    fn create(
        &mut self,
        directory: NodeId,
        name: &[u8],
        what: Create<'_>,
        mode: u32,
    ) -> Result<NodeId, isize> {
        let kind = match what {
            Create::Directory => IN_ISDIR,
            _ => 0,
        };
        let name = Name::new(name).map_err(errno)?;
        let security = Security {
            posix: Some(Posix {
                uid: 0,
                gid: 0,
                mode: (mode & 0o777) as u16,
            }),
            acl: None,
        };
        let now = (self.clock)();
        let node = self
            .backend
            .create(directory, name, what, &security, now)
            .map_err(errno)?;
        self.tell_name(IN_CREATE | kind, directory, name);
        Ok(node)
    }

    /// The new description's token and the node; a pipe has no description,
    /// only the mark of one.
    fn open(
        &mut self,
        base: u64,
        path: &[u8],
        flags: u32,
        mode: u32,
        progress: bool,
    ) -> Result<(i64, NodeId), isize> {
        let path_only = super::custody::path_open(flags)?;
        let allowed = O_ACCMODE
            | O_CREAT
            | O_EXCL
            | O_NOCTTY
            | O_TRUNC
            | O_APPEND
            | O_CLOEXEC
            | O_DIRECTORY
            | O_NOFOLLOW
            | O_LARGEFILE
            | O_NONBLOCK
            | O_PATH;
        let access = flags & O_ACCMODE;
        if flags & !allowed != 0 || access == 3 || (flags & O_TRUNC != 0 && access == 0) {
            return Err(-EINVAL);
        }
        if self.descriptions.len() >= self.max_open {
            return Err(-EMFILE);
        }
        if self.next >= COUNTER_LIMIT {
            return Err(-ENOSPC);
        }
        if self.read_only() && (access != 0 || flags & (O_CREAT | O_TRUNC) != 0) {
            return Err(-EROFS);
        }
        self.descriptions.try_reserve(1).map_err(|_| -ENOMEM)?;
        let exclusive = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
        let (directory, leaf) = self.walk(base, path, !exclusive && flags & O_NOFOLLOW == 0)?;
        let mut made = false;
        let node = match self.component(directory, &leaf) {
            Ok(_) if exclusive => return Err(-EEXIST),
            Ok(node) if path_only => node,
            Ok(node) => {
                let attributes = self.attributes(node)?;
                match attributes.kind {
                    NodeKind::Link => return Err(-ELOOP),
                    NodeKind::Socket => return Err(-ENXIO),
                    NodeKind::Device => return Err(-EOPNOTSUPP),
                    NodeKind::Fifo if !self.fifos => return Err(-EOPNOTSUPP),
                    NodeKind::Directory if access != 0 => return Err(-EISDIR),
                    NodeKind::Directory => {}
                    NodeKind::File | NodeKind::Fifo => {
                        let rights: u32 = [4, 2, 6][access as usize];
                        let mode = attributes
                            .security
                            .posix
                            .map_or(0o777, |p| u32::from(p.mode));
                        if (mode >> 6) & rights != rights {
                            return Err(-EACCES);
                        }
                    }
                }
                node
            }
            Err(error) if error == -ENOENT && flags & O_CREAT != 0 && flags & O_DIRECTORY == 0 => {
                if self.mode(directory)? & 0o200 == 0 {
                    return Err(-EACCES);
                }
                made = true;
                self.create(directory, &leaf, Create::File, mode)?
            }
            Err(error) => return Err(error),
        };
        let kind = self.attributes(node)?.kind;
        if flags & O_DIRECTORY != 0 && kind != NodeKind::Directory {
            return Err(-ENOTDIR);
        }
        if !path_only && kind == NodeKind::Fifo {
            // Its ends are the Kernel's: nothing is open here.
            return Ok((abi::linux_workspace::FIFO_DESCRIPTION as i64, node));
        }
        if flags & O_TRUNC != 0 && kind == NodeKind::File {
            let now = (self.clock)();
            self.backend
                .resize(node, Stream::Data, 0, now)
                .map_err(errno)?;
            if !made && self.journal.watched() {
                self.tell(IN_MODIFY, node, Some(At::new(directory.0, &leaf)));
            }
        }
        // Resolve and authorize each slice like a fresh open. There is
        // neither a file token nor an observable open event until the
        // complete content has checked out. A temporarily read-only view
        // of a writable mount does not meet this condition.
        if progress
            && kind == NodeKind::File
            && flags & (O_ACCMODE | O_CREAT | O_TRUNC) == 0
            && self.backend.info().caps.contains(BackendCaps::READ_ONLY)
            && !self.backend.prepare_retain(node).map_err(errno)?
        {
            return Err(abi::compat_connection::RESULT_CHECKING_V1 as isize);
        }
        self.backend.retain(node).map_err(errno)?;
        let token = (u64::from(self.number) << MOUNT_SHIFT) | self.next;
        self.next += 1;
        self.descriptions.push(Description {
            token,
            node,
            flags,
            position: 0,
            listing: None,
            at: (kind == NodeKind::File).then(|| At::new(directory.0, &leaf)),
        });
        Ok((token as i64, node))
    }

    /// Closes a description the caller never received.
    pub fn release(&mut self, token: u64) -> Result<(), isize> {
        let slot = self.index(token)?;
        if self.descriptions[slot].flags & O_ACCMODE != 0 {
            self.tell_open(IN_CLOSE_WRITE, slot);
        }
        let description = self.descriptions.swap_remove(slot);
        self.backend.release(description.node).map_err(errno)?;
        self.tell_gone(description.node);
        Ok(())
    }

    fn stat(&mut self, node: NodeId, out: &mut [u8; 128]) -> Result<(), isize> {
        let attributes = self.attributes(node)?;
        let kind: u32 = match attributes.kind {
            NodeKind::File => 0o100000,
            NodeKind::Directory => 0o040000,
            NodeKind::Link => 0o120000,
            NodeKind::Fifo => 0o010000,
            NodeKind::Socket => 0o140000,
            NodeKind::Device => 0o020000,
        };
        let posix = attributes.security.posix.unwrap_or(Posix {
            uid: 0,
            gid: 0,
            mode: 0o777,
        });
        // Linux aarch64 struct stat; padding and unused fields stay zero.
        out.fill(0);
        out[..8].copy_from_slice(
            &(self.identity.generation | abi::linux_workspace::VIEW_TAG).to_le_bytes(),
        );
        out[8..16].copy_from_slice(&self.inode_number(node).to_le_bytes());
        out[16..20].copy_from_slice(&(kind | u32::from(posix.mode)).to_le_bytes());
        out[20..24].copy_from_slice(&attributes.links.to_le_bytes());
        out[24..28].copy_from_slice(&posix.uid.to_le_bytes());
        out[28..32].copy_from_slice(&posix.gid.to_le_bytes());
        out[48..56].copy_from_slice(&attributes.size.to_le_bytes());
        out[56..60].copy_from_slice(&4096u32.to_le_bytes());
        out[64..72].copy_from_slice(&attributes.size.div_ceil(512).to_le_bytes());
        for (at, time) in [
            (72, attributes.times.accessed),
            (88, attributes.times.modified),
            (104, attributes.times.changed),
        ] {
            out[at..at + 8].copy_from_slice(&time.0.div_euclid(1_000_000_000).to_le_bytes());
            out[at + 8..at + 16].copy_from_slice(&time.0.rem_euclid(1_000_000_000).to_le_bytes());
        }
        Ok(())
    }

    fn list(&mut self, slot: usize, out: &mut [u8]) -> Result<i64, isize> {
        let node = self.descriptions[slot].node;
        if self.attributes(node)?.kind != NodeKind::Directory {
            return Err(-ENOTDIR);
        }
        if self.descriptions[slot].listing.is_none() {
            let parent = if node == self.root {
                node
            } else {
                self.backend.parent(node).map_err(errno)?
            };
            let mut rows = Vec::new();
            rows.push((b".".to_vec(), self.inode_number(node), 4));
            rows.push((b"..".to_vec(), self.inode_number(parent), 4));
            let number = self.inodes;
            self.backend
                .read_directory(node, &mut |entry| {
                    let kind = match entry.kind {
                        NodeKind::Fifo => 1,
                        NodeKind::Device => 2,
                        NodeKind::Directory => 4,
                        NodeKind::File => 8,
                        NodeKind::Link => 10,
                        NodeKind::Socket => 12,
                    };
                    rows.try_reserve(1).map_err(|_| Error::NoMemory)?;
                    rows.push((
                        entry.name.to_vec(),
                        (u64::from(number) << MOUNT_SHIFT) | entry.node.0,
                        kind,
                    ));
                    Ok(())
                })
                .map_err(errno)?;
            self.descriptions[slot].listing = Some(rows);
        }
        let description = &mut self.descriptions[slot];
        let rows = description.listing.as_ref().ok_or(-EIO)?;
        let mut used = 0;
        let mut next = description.position as usize;
        for (index, (name, inode, kind)) in rows.iter().enumerate().skip(next) {
            let Some(size) =
                abi::linux_dirent::write_record(&mut out[used..], name, *inode, *kind, index + 1)
            else {
                if used == 0 {
                    return Err(-EINVAL);
                }
                break;
            };
            next = index + 1;
            used += size;
        }
        description.position = next as u64;
        Ok(used as i64)
    }

    /// The transport has already bound the request to its origin. A request
    /// for another workspace or another mount is refused here.
    pub fn dispatch(
        &mut self,
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        self.dispatch_name(request, out, false)
    }

    /// Only participating name-ring clients can consume progress replies.
    pub(super) fn dispatch_name(
        &mut self,
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
        progress: bool,
    ) -> Result<i64, isize> {
        let h = request.header;
        if h.workspace != self.identity {
            return Err(-EXDEV);
        }
        if out.len() != h.output_limit as usize {
            return Err(-EINVAL);
        }
        if h.handle != 0
            && self.descriptions[self.index(h.handle)?].flags & O_PATH != 0
            && let Some(result) = super::custody::path_operation(&request)
        {
            return result;
        }
        let now = (self.clock)();
        match request.operation {
            Op::Mkdir => {
                let (parent, name) = self.new_entry(h.directory, request.first)?;
                self.create(parent, &name, Create::Directory, h.offset as u32)?;
                Ok(0)
            }
            Op::SymlinkAt => {
                let (parent, name) = self.new_entry(h.directory, request.first)?;
                self.create(
                    parent,
                    &name,
                    Create::Link(LinkKind::Symbolic, request.second),
                    0o777,
                )?;
                Ok(0)
            }
            Op::Link => {
                if mount_of_token(h.other_directory) != self.number {
                    return Err(-EXDEV);
                }
                if request.first.is_empty() {
                    self.new_entry(h.other_directory, request.second)?;
                    return Err(-EPERM);
                }
                let node = self.lookup(h.directory, request.first, false)?;
                let (parent, name) = self.new_entry(h.other_directory, request.second)?;
                if self.attributes(node)?.kind == NodeKind::Directory {
                    return Err(-EPERM);
                }
                let name = Name::new(&name).map_err(errno)?;
                self.backend.link(node, parent, name, now).map_err(errno)?;
                self.journal.event(IN_ATTRIB, Some(node.0), None);
                self.tell_name(IN_CREATE, parent, name);
                Ok(0)
            }
            Op::Rename => {
                if h.flags > 1 {
                    return Err(-EINVAL);
                }
                if mount_of_token(h.other_directory) != self.number {
                    return Err(-EXDEV);
                }
                // The root of a mount is an entry of the mount above it.
                match (request.first.is_empty(), request.second.is_empty()) {
                    (false, false) => {}
                    (true, true) if h.flags == 0 => return Ok(0),
                    (true, true) => return Err(-EEXIST),
                    _ => {
                        self.left.clear();
                        return Err(-EXDEV);
                    }
                }
                let (from, old) = self.writable_parent(h.directory, request.first)?;
                let (to, new) = self.writable_parent(h.other_directory, request.second)?;
                let old = Name::new(&old).map_err(errno)?;
                let new = Name::new(&new).map_err(errno)?;
                let how = if h.flags == 1 {
                    Replace::Never
                } else {
                    Replace::Allowed
                };
                let same_name_no_replace = h.flags == 1 && from == to && old == new;
                let moved = self.named(from, old);
                let replaced = self.named(to, new);
                self.backend
                    .rename((from, old), (to, new), how, now)
                    .map_err(errno)?;
                if let Some(moved) = moved {
                    self.tell_moved((from, old), (to, new), moved, replaced);
                }
                // The shared backend treats renaming a name to itself as a
                // successful no-op. Linux's NOREPLACE result for that same
                // existing name is EEXIST. Translate only the successful
                // no-op, after the unchanged parent checks and backend call.
                if same_name_no_replace {
                    Err(-EEXIST)
                } else {
                    Ok(0)
                }
            }
            Op::Unlink => {
                if !matches!(h.flags, 0 | AT_REMOVEDIR) {
                    return Err(-EINVAL);
                }
                if request.first.is_empty() {
                    let removes = h.flags == AT_REMOVEDIR;
                    return Err(if removes { -EBUSY } else { -EISDIR });
                }
                let (parent, name) = self.writable_parent(h.directory, request.first)?;
                let node = self.component(parent, &name)?;
                let is_directory = self.attributes(node)?.kind == NodeKind::Directory;
                match (is_directory, h.flags == AT_REMOVEDIR) {
                    (true, false) => return Err(-EISDIR),
                    (false, true) => return Err(-ENOTDIR),
                    _ => {}
                }
                let name = Name::new(&name).map_err(errno)?;
                self.backend.remove(parent, name, now).map_err(errno)?;
                let open = self.descriptions.iter_mut().filter_map(|v| v.at.as_mut());
                watch::renamed(open, (parent.0, name.bytes()), None);
                if !is_directory {
                    self.journal.event(IN_ATTRIB, Some(node.0), None);
                }
                let kind = if is_directory { IN_ISDIR } else { 0 };
                self.tell_name(IN_DELETE | kind, parent, name);
                self.tell_gone(node);
                Ok(0)
            }
            Op::Open => {
                if !out.is_empty() && out.len() != abi::linux_workspace::INODE_BYTES {
                    return Err(-EINVAL);
                }
                let (token, node) = self.open(
                    h.directory,
                    request.first,
                    h.flags,
                    h.offset as u32,
                    progress,
                )?;
                if !out.is_empty() {
                    let kind = self.attributes(node)?.kind;
                    let number = if matches!(kind, NodeKind::File | NodeKind::Fifo) {
                        self.inode_number(node)
                    } else {
                        0
                    };
                    out.copy_from_slice(&number.to_le_bytes());
                }
                Ok(token)
            }
            Op::Close => {
                self.release(h.handle)?;
                Ok(0)
            }
            Op::Read | Op::Write => {
                let slot = self.index(h.handle)?;
                let (node, flags, position) = {
                    let description = &self.descriptions[slot];
                    (description.node, description.flags, description.position)
                };
                let access = flags & O_ACCMODE;
                let writing = request.operation == Op::Write;
                if (!writing && access == 1) || (writing && access == 0) {
                    return Err(-EBADF);
                }
                let mut transfer =
                    crate::server::file_position::Transfer::new(position, h.flags, h.offset)?;
                let size = if writing {
                    if flags & O_APPEND != 0 {
                        transfer.append_at(self.attributes(node)?.size);
                    }
                    self.backend
                        .write(node, Stream::Data, transfer.offset(), request.input, now)
                        .map_err(errno)?;
                    request.input.len()
                } else {
                    self.backend
                        .read(node, Stream::Data, transfer.offset(), out)
                        .map_err(errno)?
                };
                if let Some(next) = transfer.cursor_after(size)? {
                    self.descriptions[slot].position = next;
                }
                if writing && size > 0 {
                    self.tell_open(IN_MODIFY, slot);
                }
                Ok(size as i64)
            }
            Op::Seek => {
                let slot = self.index(h.handle)?;
                let node = self.descriptions[slot].node;
                if h.flags == 0 && h.offset == 0 {
                    // A rewound directory is listed afresh.
                    self.descriptions[slot].listing = None;
                }
                let attributes = self.attributes(node)?;
                let size = attributes.size;
                let offset = h.offset as i64;
                let position = match h.flags {
                    0 | 1 | 2 => crate::server::file_position::seek(
                        self.descriptions[slot].position,
                        h.flags,
                        offset,
                        || size,
                    )?,
                    3 | 4 => {
                        let start = u64::try_from(offset).map_err(|_| -EINVAL)?;
                        if start >= size {
                            return Err(-ENXIO);
                        }
                        let want_data = h.flags == 3;
                        if attributes.kind == NodeKind::File {
                            match self.backend.seek_file_extent(node, start, want_data) {
                                Ok(Some(position)) => position,
                                Ok(None) => return Err(-ENXIO),
                                Err(Error::NotSupported) => {
                                    if want_data {
                                        start
                                    } else {
                                        size
                                    }
                                }
                                Err(error) => return Err(errno(error)),
                            }
                        } else if want_data {
                            start
                        } else {
                            size
                        }
                    }
                    _ => return Err(-EINVAL),
                };
                self.descriptions[slot].position = position;
                i64::try_from(position).map_err(|_| -EINVAL)
            }
            Op::Truncate => {
                let length = crate::server::file_position::truncate_length(h.offset)?;
                let (node, at) = if h.handle == 0 {
                    let (node, at) = self.writable_file(h.directory, request.first)?;
                    (node, Some(at))
                } else {
                    let description = &self.descriptions[self.index(h.handle)?];
                    if description.flags & O_ACCMODE == 0 {
                        return Err(-EBADF);
                    }
                    (description.node, description.at.clone())
                };
                if length > MAX_FILE_BYTES {
                    return Err(-EFBIG);
                }
                self.backend
                    .resize(node, Stream::Data, length, now)
                    .map_err(errno)?;
                self.tell(IN_MODIFY, node, at);
                Ok(0)
            }
            Op::Sync => {
                let description = &self.descriptions[self.index(h.handle)?];
                let read_only_close = h.flags == abi::linux_workspace::SYNC_ON_CLOSE
                    && description.flags & (O_ACCMODE | O_CREAT | O_TRUNC) == 0;
                if !read_only_close {
                    self.write_back(h.handle)?;
                    self.backend.sync().map_err(errno)?;
                }
                Ok(0)
            }
            Op::SyncMapped => {
                for token in request.input.chunks_exact(8) {
                    let handle = u64::from_le_bytes(token.try_into().unwrap());
                    if self.descriptions[self.index(handle)?].flags & O_PATH != 0 {
                        return Err(-EBADF);
                    }
                    self.write_back(handle)?;
                }
                self.backend.sync().map_err(errno)?;
                Ok(0)
            }
            Op::Chdir => {
                let node = self.lookup(h.directory, request.first, true)?;
                if self.attributes(node)?.kind != NodeKind::Directory {
                    return Err(-ENOTDIR);
                }
                let path = self.path_of(node)?;
                if path.len() > out.len() {
                    return Err(-ERANGE);
                }
                let (token, _) = self.open(h.directory, request.first, O_DIRECTORY, 0, false)?;
                out[..path.len()].copy_from_slice(&path);
                Ok(token)
            }
            Op::Getcwd => {
                let node = self.descriptions[self.index(h.handle)?].node;
                let path = self.path_of(node)?;
                if path.len() > out.len() {
                    return Err(-ERANGE);
                }
                out[..path.len()].copy_from_slice(&path);
                Ok(path.len() as i64)
            }
            Op::Readlink | Op::ReadlinkAt => {
                let node = if request.operation == Op::Readlink {
                    self.descriptions[self.index(h.handle)?].node
                } else {
                    self.lookup(h.directory, request.first, false)?
                };
                let mut target = Vec::new();
                match self.backend.link_target(node, &mut target) {
                    Ok(LinkKind::Symbolic) => {}
                    _ => return Err(-EINVAL),
                }
                if out.is_empty() {
                    return Err(-EINVAL);
                }
                let count = out.len().min(target.len());
                out[..count].copy_from_slice(&target[..count]);
                Ok(count as i64)
            }
            Op::RecordLockOrigin => {
                if out.len() != abi::linux_workspace::INODE_BYTES {
                    return Err(-EINVAL);
                }
                let (node, position) = {
                    let description = &self.descriptions[self.index(h.handle)?];
                    (description.node, description.position)
                };
                let attributes = self.attributes(node)?;
                if attributes.kind != NodeKind::File {
                    return Err(-EBADF);
                }
                let offset = match h.flags {
                    0 => 0,
                    1 => position,
                    2 => attributes.size,
                    _ => return Err(-EINVAL),
                };
                out.copy_from_slice(&offset.to_le_bytes());
                Ok(out.len() as i64)
            }
            Op::MapReadSnapshot => {
                let description = &self.descriptions[self.index(h.handle)?];
                if description.flags & O_ACCMODE == 1 {
                    return Err(-EBADF);
                }
                let node = description.node;
                let copied = self
                    .backend
                    .read(node, Stream::Data, h.offset, out)
                    .map_err(errno)?;
                if copied != out.len() {
                    return Err(-EOPNOTSUPP);
                }
                Ok(copied as i64)
            }
            Op::Stat
            | Op::StatAt
            | Op::Statx
            | Op::StatxAt
            | Op::Access
            | Op::Chmod
            | Op::ChmodAt => {
                let extended = matches!(request.operation, Op::Statx | Op::StatxAt);
                if extended {
                    if out.is_empty() {
                        return Err(-ENOSYS);
                    }
                    let mask = u32::try_from(h.offset).map_err(|_| -EINVAL)?;
                    if out.len() != abi::linux_statx::BYTES
                        || !abi::linux_statx::valid_request(h.flags, mask)
                    {
                        return Err(-EINVAL);
                    }
                }
                if matches!(request.operation, Op::Stat | Op::StatAt)
                    && h.flags & !(AT_SYMLINK_NOFOLLOW | 0x800 | 0x1000) != 0
                {
                    return Err(-EINVAL);
                }
                let mut at = None;
                let node = if matches!(request.operation, Op::Stat | Op::Statx | Op::Chmod) {
                    let open = &self.descriptions[self.index(h.handle)?];
                    if request.operation == Op::Chmod {
                        at = open.at.clone();
                    }
                    open.node
                } else {
                    let follow = !matches!(request.operation, Op::StatAt | Op::StatxAt)
                        || h.flags & AT_SYMLINK_NOFOLLOW == 0;
                    let (directory, name) = self.walk(h.directory, request.first, follow)?;
                    if request.operation == Op::ChmodAt {
                        at = Some(At::new(directory.0, &name));
                    }
                    self.component(directory, &name)?
                };
                if request.operation == Op::Access {
                    if h.flags & !7 != 0 {
                        return Err(-EINVAL);
                    }
                    if h.flags & 2 != 0 && self.read_only() {
                        return Err(-EROFS);
                    }
                    if (h.flags << 6) & !self.mode(node)? != 0 {
                        return Err(-EACCES);
                    }
                    return Ok(0);
                }
                if matches!(request.operation, Op::Chmod | Op::ChmodAt) {
                    if self.look_only {
                        return Err(-EROFS);
                    }
                    let current = self.attributes(node)?.security.posix.unwrap_or_default();
                    let change = AttributeChange {
                        posix: Some(Posix {
                            mode: (h.flags & 0o777) as u16,
                            ..current
                        }),
                        ..Default::default()
                    };
                    self.backend
                        .set_attributes(node, &change, now)
                        .map_err(errno)?;
                    self.tell(IN_ATTRIB, node, at);
                    return Ok(0);
                }
                let mut basic = [0; 128];
                self.stat(node, &mut basic)?;
                if extended {
                    let result = abi::linux_statx::from_stat(&basic);
                    out.copy_from_slice(&result);
                    return Ok(result.len() as i64);
                }
                out.copy_from_slice(&basic);
                Ok(128)
            }
            Op::SetTimes | Op::SetTimesAt => {
                let times = abi::linux_workspace::times_decode(request.second).ok_or(-EINVAL)?;
                let mask = watch::of_times(times[0], times[1]);
                let (node, at) = if request.operation == Op::SetTimes {
                    let open = &self.descriptions[self.index(h.handle)?];
                    (open.node, open.at.clone())
                } else {
                    let follow = h.flags & AT_SYMLINK_NOFOLLOW == 0;
                    let (directory, name) = self.walk(h.directory, request.first, follow)?;
                    let node = self.component(directory, &name)?;
                    (node, Some(At::new(directory.0, &name)))
                };
                if self.look_only {
                    return Err(-EROFS);
                }
                let [accessed, modified] = times.map(|time| match time {
                    TimeChange::Keep => None,
                    TimeChange::Now => Some(now),
                    TimeChange::At(at) => Some(Timestamp(at)),
                });
                let change = AttributeChange {
                    accessed,
                    modified,
                    ..Default::default()
                };
                self.backend
                    .set_attributes(node, &change, now)
                    .map_err(errno)?;
                if let Some(mask) = mask {
                    self.tell(mask, node, at);
                }
                Ok(0)
            }
            Op::List => {
                let slot = self.index(h.handle)?;
                self.list(slot, out)
            }
            // Sockets need endpoints this mount does not own, as a workspace's
            // pipes do;
            // snapshots and server-side copies need page sharing the backend
            // has not declared. The caller falls back or reports it.
            Op::BindSocket | Op::ConnectSocket => Err(-EOPNOTSUPP),
            Op::Mkfifo => {
                let (parent, name) = self.new_entry(h.directory, request.first)?;
                if !self.fifos {
                    return Err(-EOPNOTSUPP);
                }
                self.create(parent, &name, Create::Fifo, h.offset as u32)?;
                Ok(0)
            }
            #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
            Op::MapShared => self.lend(h.handle, h.flags, h.offset, request.input),
            #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
            Op::MapShared => Err(-ENODEV),
            Op::Snapshot | Op::CopyRange | Op::PunchHole => Err(-EOPNOTSUPP),
            Op::Statfs => {
                let room = room_left(self.backend.info()).ok_or(-EOPNOTSUPP)?;
                out.get_mut(..room.len())
                    .ok_or(-EINVAL)?
                    .copy_from_slice(&room);
                Ok(room.len() as i64)
            }
            Op::AccessDescription => Err(-EOPNOTSUPP),
        }
    }
}

/// The AArch64 `struct statfs` of a backend that knows its size: blocks of
/// 4 KiB, and no count of files, which none of them limits by itself.
fn room_left(info: kagiroi_vfs::BackendInfo) -> Option<[u8; abi::linux_workspace::STATFS_BYTES]> {
    const BLOCK: u64 = 4096;
    let (all, free) = (info.total_bytes / BLOCK, info.free_bytes / BLOCK);
    let words = [0xEF53, BLOCK, all, free, free, 0, 0, 1, 255, BLOCK];
    let mut out = [0; abi::linux_workspace::STATFS_BYTES];
    for (place, word) in out.chunks_exact_mut(8).zip(words) {
        place.copy_from_slice(&word.to_le_bytes());
    }
    (all != 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::{
        linux_workspace::{VERSION, WorkspaceRequestHeader},
        vfs_mount::mount_root_token,
    };
    use kagiroi_vfs::volume::{PAGE, PageDevice, RamDevice, Volume};

    const MOUNT: u16 = 1;
    const ROOT: u64 = mount_root_token(MOUNT);
    const O_RDONLY: u32 = 0;
    const O_WRONLY: u32 = 1;
    const O_RDWR: u32 = 2;

    fn identity() -> WorkspaceIdentity {
        WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 7,
            generation: 9,
        }
    }

    fn clock() -> Timestamp {
        Timestamp(1_700_000_000_123_456_789)
    }

    fn mount_on<D: PageDevice + Send + 'static>(volume: Volume<D>) -> BackendMount {
        BackendMount::new(identity(), MOUNT, "/home", Box::new(volume), clock, 8).unwrap()
    }

    fn fresh() -> BackendMount {
        mount_on(Volume::format(RamDevice::new(256), [1; 16], clock()).unwrap())
    }

    #[test]
    fn a_path_handle_reads_the_held_link_after_unlink() {
        let mut fs = fresh();
        let link = b"link".as_slice();
        call(
            &mut fs,
            Call {
                op: Op::SymlinkAt,
                first: link,
                second: b"target",
                ..Default::default()
            },
            &mut [],
        )
        .unwrap();
        let handle = open(&mut fs, link, O_PATH | O_NOFOLLOW).unwrap();
        call(
            &mut fs,
            Call {
                op: Op::Unlink,
                first: link,
                ..Default::default()
            },
            &mut [],
        )
        .unwrap();
        let read = || Call {
            op: Op::Readlink,
            handle,
            ..Default::default()
        };
        let mut out = [b'?'; 7];
        assert_eq!(call(&mut fs, read(), &mut out[..3]), Ok(3));
        assert_eq!(&out, b"tar????");
        assert_eq!(call(&mut fs, read(), &mut out), Ok(6));
        assert_eq!(&out, b"target?");
        close(&mut fs, handle);
        assert_eq!(call(&mut fs, read(), &mut out), Err(-EBADF));
    }

    #[test]
    fn a_path_handle_preserves_identity_and_never_adopts_read_access() {
        let mut fs = fresh();
        put(&mut fs, b"note", b"abc");
        assert_eq!(open(&mut fs, b"note", O_PATH | O_TRUNC), Err(-EINVAL));
        let handle = open(&mut fs, b"note", O_PATH | O_CLOEXEC).unwrap();
        assert_eq!(fs.access_mode(handle), Ok(O_PATH));
        let mut guard = [0xa5; 8];
        for op in [
            Op::Read,
            Op::List,
            Op::MapReadSnapshot,
            Op::RecordLockOrigin,
        ] {
            assert_eq!(
                call(
                    &mut fs,
                    Call {
                        op,
                        handle,
                        ..Default::default()
                    },
                    &mut guard
                ),
                Err(-EBADF),
                "{op:?}"
            );
            assert_eq!(guard, [0xa5; 8]);
        }
        let mut stat = [0; 128];
        assert_eq!(
            call(
                &mut fs,
                Call {
                    op: Op::Stat,
                    handle,
                    ..Default::default()
                },
                &mut stat
            ),
            Ok(128)
        );
        assert_eq!(&stat[48..56], &3u64.to_le_bytes());
        close(&mut fs, handle);
        assert_eq!(read_all(&mut fs, b"note").unwrap(), b"abc");
    }

    #[test]
    fn replacing_workspace_keeps_home_bytes_and_retires_old_descriptions() {
        let mut fs = fresh();
        put(&mut fs, b"kept", b"previous workspace");
        let old = open(&mut fs, b"kept", O_RDONLY).unwrap();
        let next = WorkspaceIdentity {
            generation: identity().generation + 1,
            ..identity()
        };
        fs.change_workspace(next).unwrap();
        assert_eq!(fs.index(old), Err(-EBADF));
        assert_eq!(fs.identity(), next);
        fs.change_workspace(identity()).unwrap();
        assert_eq!(read_all(&mut fs, b"kept").unwrap(), b"previous workspace");
        assert_eq!(fs.index(old), Err(-EBADF));
    }

    struct Call<'a> {
        op: Op,
        handle: u64,
        directory: u64,
        other_directory: u64,
        first: &'a [u8],
        second: &'a [u8],
        input: &'a [u8],
        flags: u32,
        offset: u64,
    }

    impl Default for Call<'_> {
        fn default() -> Self {
            Self {
                op: Op::Close,
                handle: 0,
                directory: ROOT,
                other_directory: ROOT,
                first: b"",
                second: b"",
                input: b"",
                flags: 0,
                offset: 0,
            }
        }
    }

    fn call(mount: &mut BackendMount, call: Call<'_>, out: &mut [u8]) -> Result<i64, isize> {
        let header = WorkspaceRequestHeader {
            version: VERSION,
            operation: call.op as u16,
            subject_pid: identity().root_pid,
            workspace: identity(),
            request_id: 12,
            handle: call.handle,
            offset: call.offset,
            flags: call.flags,
            first_len: call.first.len() as u16,
            second_len: call.second.len() as u16,
            input_len: call.input.len() as u32,
            output_limit: out.len() as u32,
            // The wire admits a directory only beside a name, and a second
            // directory only for the two-name operations.
            directory: if call.first.is_empty() {
                0
            } else {
                call.directory
            },
            other_directory: if matches!(call.op, Op::Rename | Op::Link) {
                call.other_directory
            } else {
                0
            },
        };
        let data = [call.first, call.second, call.input].concat();
        mount.dispatch(header.parse(&data).ok_or(-EINVAL)?, out)
    }

    fn open(mount: &mut BackendMount, path: &[u8], flags: u32) -> Result<u64, isize> {
        call(
            mount,
            Call {
                op: Op::Open,
                first: path,
                flags,
                offset: 0o644,
                ..Default::default()
            },
            &mut [],
        )
        .map(|token| token as u64)
    }

    fn close(mount: &mut BackendMount, handle: u64) {
        call(
            mount,
            Call {
                op: Op::Close,
                handle,
                ..Default::default()
            },
            &mut [],
        )
        .unwrap();
    }

    fn write(mount: &mut BackendMount, handle: u64, bytes: &[u8]) -> Result<i64, isize> {
        call(
            mount,
            Call {
                op: Op::Write,
                handle,
                input: bytes,
                ..Default::default()
            },
            &mut [],
        )
    }

    fn read_all(mount: &mut BackendMount, path: &[u8]) -> Result<Vec<u8>, isize> {
        let handle = open(mount, path, O_RDONLY)?;
        let mut all = Vec::new();
        loop {
            let mut out = [0; 1000];
            let count = call(
                mount,
                Call {
                    op: Op::Read,
                    handle,
                    ..Default::default()
                },
                &mut out,
            )?;
            if count == 0 {
                break;
            }
            all.extend_from_slice(&out[..count as usize]);
        }
        close(mount, handle);
        Ok(all)
    }

    fn put(mount: &mut BackendMount, path: &[u8], bytes: &[u8]) {
        let handle = open(mount, path, O_WRONLY | O_CREAT | O_TRUNC).unwrap();
        assert_eq!(write(mount, handle, bytes), Ok(bytes.len() as i64));
        close(mount, handle);
    }

    fn mkdir(mount: &mut BackendMount, path: &[u8]) -> Result<i64, isize> {
        call(
            mount,
            Call {
                op: Op::Mkdir,
                first: path,
                offset: 0o755,
                ..Default::default()
            },
            &mut [],
        )
    }

    fn stat(mount: &mut BackendMount, path: &[u8], flags: u32) -> Result<[u8; 128], isize> {
        let mut out = [0; 128];
        call(
            mount,
            Call {
                op: Op::StatAt,
                first: path,
                flags,
                ..Default::default()
            },
            &mut out,
        )?;
        Ok(out)
    }

    fn mode_of(stat: &[u8; 128]) -> u32 {
        u32::from_le_bytes(stat[16..20].try_into().unwrap())
    }

    fn size_of(stat: &[u8; 128]) -> u64 {
        u64::from_le_bytes(stat[48..56].try_into().unwrap())
    }

    #[test]
    fn a_volume_tells_the_room_that_is_left_on_it() {
        let mut fs = fresh();
        put(&mut fs, b"file", b"");
        let mut room = || {
            let handle = open(&mut fs, b"file", O_WRONLY).unwrap();
            let mut out = [0; abi::linux_workspace::STATFS_BYTES];
            let asked = Call {
                op: Op::Statfs,
                handle,
                ..Default::default()
            };
            assert_eq!(call(&mut fs, asked, &mut out), Ok(out.len() as i64));
            assert_eq!(write(&mut fs, handle, &[1; 5 * PAGE]), Ok(5 * PAGE as i64));
            close(&mut fs, handle);
            let word = |at: usize| u64::from_le_bytes(out[at * 8..][..8].try_into().unwrap());
            assert_eq!((word(0), word(1), word(3)), (0xef53, 4096, word(4)));
            (word(2), word(3))
        };
        let ((all, before), (still, after)) = (room(), room());
        assert!(all <= 256 && all == still && before <= all);
        assert!(after + 5 <= before, "{before} {after}");
    }

    /// The persistent backend supplies the same ordinary metadata to the
    /// old basic-stat reply and to its existing extended-stat operation.
    /// Both path and descriptor forms remain usable by the old callers.
    #[test]
    fn persistent_basic_and_extended_stat_v1_answers_agree() {
        let mut mount = fresh();
        put(&mut mount, b"file", b"metadata example");
        mkdir(&mut mount, b"dir").unwrap();
        for (name, flags, kind) in [
            (&b"file"[..], O_RDONLY, 0o100000u32),
            (&b"dir"[..], O_RDONLY | O_DIRECTORY, 0o040000),
        ] {
            let handle = open(&mut mount, name, flags).unwrap();
            let mut basic = [0u8; abi::linux_stat::BYTES];
            assert_eq!(
                call(
                    &mut mount,
                    Call {
                        op: Op::Stat,
                        handle,
                        ..Default::default()
                    },
                    &mut basic,
                ),
                Ok(128)
            );
            assert_eq!(basic, stat(&mut mount, name, 0).unwrap());
            assert_eq!(mode_of(&basic) & 0o170000, kind);
            assert_eq!(&basic[56..60], &4096u32.to_le_bytes());
            if name == b"file" {
                assert_eq!(size_of(&basic), b"metadata example".len() as u64);
                assert_eq!(&basic[64..72], &1u64.to_le_bytes());
                // The actual volume's fixed clock, including the fractional
                // second, must survive both ordinary record formats.
                for at in [72, 88, 104] {
                    assert_eq!(
                        &basic[at..at + 8],
                        &clock().0.div_euclid(1_000_000_000).to_le_bytes()
                    );
                    assert_eq!(
                        &basic[at + 8..at + 16],
                        &clock().0.rem_euclid(1_000_000_000).to_le_bytes()
                    );
                }
            }

            // Existing old callers ask the basic stat and apply the
            // shared ABI conversion. The already existing extended service
            // operation must return exactly that record, not another policy.
            let expected = abi::linux_statx::from_stat(&basic);
            for (op, token, path) in [(Op::Statx, handle, &b""[..]), (Op::StatxAt, 0, name)] {
                let mut extended = [0u8; abi::linux_statx::BYTES];
                assert_eq!(
                    call(
                        &mut mount,
                        Call {
                            op,
                            handle: token,
                            first: path,
                            offset: 0x7ff,
                            ..Default::default()
                        },
                        &mut extended,
                    ),
                    Ok(256)
                );
                assert_eq!(extended, expected);
                // Legacy extended frames with no reply room still use
                // their existing ENOSYS and basic-stat retry contract.
                assert_eq!(
                    call(
                        &mut mount,
                        Call {
                            op,
                            handle: token,
                            first: path,
                            ..Default::default()
                        },
                        &mut [],
                    ),
                    Err(-ENOSYS)
                );
            }
            close(&mut mount, handle);
        }
    }

    fn list(mount: &mut BackendMount, path: &[u8], window: usize) -> Vec<(Vec<u8>, u8)> {
        let handle = open(mount, path, O_RDONLY | O_DIRECTORY).unwrap();
        let mut names = Vec::new();
        loop {
            let mut out = alloc::vec![0; window];
            let used = call(
                mount,
                Call {
                    op: Op::List,
                    handle,
                    ..Default::default()
                },
                &mut out,
            )
            .unwrap();
            if used == 0 {
                break;
            }
            let mut at = 0;
            while at < used as usize {
                let size = u16::from_le_bytes(out[at + 16..at + 18].try_into().unwrap()) as usize;
                let name = &out[at + 19..at + size];
                let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
                names.push((name[..end].to_vec(), out[at + 18]));
                at += size;
            }
        }
        close(mount, handle);
        names
    }

    #[test]
    fn tokens_name_their_mount_and_never_collide_with_the_temporary_one() {
        assert_eq!(mount_of_token(0), 0);
        assert_eq!(mount_of_token(57), 0);
        assert_eq!(
            mount_of_token(abi::linux_workspace::fifo_description(9, 4).unwrap()),
            0
        );
        assert_eq!(mount_of_token(ROOT), MOUNT);
        assert_eq!(mount_of_token(mount_root_token(3)), 3);
        let mut mount = fresh();
        let handle = open(&mut mount, b"file", O_WRONLY | O_CREAT).unwrap();
        assert_eq!(mount_of_token(handle), MOUNT);
        assert_ne!(handle, ROOT);
        close(&mut mount, handle);
        assert!(
            BackendMount::new(
                identity(),
                0,
                "/home",
                Box::new(Volume::format(RamDevice::new(64), [1; 16], clock()).unwrap()),
                clock,
                8
            )
            .is_err()
        );
    }

    #[test]
    fn ordinary_file_work_follows_linux_rules_for_flags_positions_and_errors() {
        let mut mount = fresh();
        assert_eq!(open(&mut mount, b"missing", O_RDONLY), Err(-ENOENT));
        assert_eq!(
            open(&mut mount, b"missing/x", O_WRONLY | O_CREAT),
            Err(-ENOENT)
        );
        assert_eq!(open(&mut mount, b"/abs", O_RDONLY), Err(-EINVAL));
        put(&mut mount, b"notes", b"hello world");
        assert_eq!(
            open(&mut mount, b"notes", O_WRONLY | O_CREAT | O_EXCL),
            Err(-EEXIST)
        );
        assert_eq!(open(&mut mount, b"notes/x", O_RDONLY), Err(-ENOTDIR));
        assert_eq!(
            open(&mut mount, b"notes", O_RDONLY | O_DIRECTORY),
            Err(-ENOTDIR)
        );
        assert_eq!(open(&mut mount, b"notes", O_RDONLY | O_TRUNC), Err(-EINVAL));

        let handle = open(&mut mount, b"notes", O_RDWR).unwrap();
        let mut out = [0; 5];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Read,
                    handle,
                    ..Default::default()
                },
                &mut out
            ),
            Ok(5)
        );
        assert_eq!(&out, b"hello");
        // A positioned write leaves the description where the read left it.
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Write,
                    handle,
                    input: b"J",
                    flags: 1,
                    offset: 0,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(1)
        );
        assert_eq!(write(&mut mount, handle, b"_"), Ok(1));
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Seek,
                    handle,
                    flags: 2,
                    offset: (-5i64) as u64,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(6)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Seek,
                    handle,
                    flags: 1,
                    offset: 100,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(106)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Seek,
                    handle,
                    flags: 0,
                    offset: (-1i64) as u64,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EINVAL)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Truncate,
                    handle,
                    offset: 7,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(0)
        );
        close(&mut mount, handle);
        assert_eq!(read_all(&mut mount, b"notes").unwrap(), b"Jello_w");

        let appender = open(&mut mount, b"notes", O_WRONLY | O_APPEND).unwrap();
        assert_eq!(write(&mut mount, appender, b"!!"), Ok(2));
        let mut out = [0; 4];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Read,
                    handle: appender,
                    ..Default::default()
                },
                &mut out
            ),
            Err(-EBADF)
        );
        close(&mut mount, appender);
        assert_eq!(read_all(&mut mount, b"notes").unwrap(), b"Jello_w!!");
        let reader = open(&mut mount, b"notes", O_RDONLY).unwrap();
        // Stage 5b-5: the direct path adopts with the description's own mode.
        assert_eq!(mount.access_mode(reader), Ok(O_RDONLY));
        assert_eq!(mount.access_mode(reader + 1000), Err(-EBADF));
        assert_eq!(write(&mut mount, reader, b"x"), Err(-EBADF));
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Truncate,
                    handle: reader,
                    offset: 0,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EBADF)
        );
        close(&mut mount, reader);
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Close,
                    handle: reader,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EBADF)
        );

        let info = stat(&mut mount, b"notes", 0).unwrap();
        assert_eq!(mode_of(&info), 0o100644);
        assert_eq!(size_of(&info), 9);
        assert_eq!(
            u64::from_le_bytes(info[8..16].try_into().unwrap()) >> 48,
            u64::from(MOUNT)
        );
        assert_eq!(
            i64::from_le_bytes(info[88..96].try_into().unwrap()),
            1_700_000_000
        );
        assert_eq!(
            i64::from_le_bytes(info[96..104].try_into().unwrap()),
            123_456_789
        );
    }

    #[test]
    fn directories_links_and_renames_resolve_inside_the_mount_only() {
        let mut mount = fresh();
        assert_eq!(mkdir(&mut mount, b"dawn"), Ok(0));
        assert_eq!(mkdir(&mut mount, b"dawn"), Err(-EEXIST));
        assert_eq!(mkdir(&mut mount, b"dawn/.config"), Ok(0));
        for there in [&b"."[..], b"..", b"dawn/.", b"dawn/.."] {
            assert_eq!(mkdir(&mut mount, there), Err(-EEXIST));
        }
        assert_eq!(mkdir(&mut mount, b"missing/."), Err(-ENOENT));
        put(&mut mount, b"dawn/.config/app.toml", b"a = 1\n");
        let link = |mount: &mut BackendMount, name: &[u8], target: &[u8]| {
            call(
                mount,
                Call {
                    op: Op::SymlinkAt,
                    first: name,
                    second: target,
                    ..Default::default()
                },
                &mut [],
            )
        };
        assert_eq!(link(&mut mount, b"conf", b"dawn/.config"), Ok(0));
        assert_eq!(
            link(&mut mount, b"abs", b"/home/dawn/.config/app.toml"),
            Ok(0)
        );
        assert_eq!(link(&mut mount, b"outside", b"/etc/passwd"), Ok(0));
        assert_eq!(link(&mut mount, b"loop", b"loop"), Ok(0));
        assert_eq!(read_all(&mut mount, b"conf/app.toml").unwrap(), b"a = 1\n");
        assert_eq!(read_all(&mut mount, b"abs").unwrap(), b"a = 1\n");
        assert_eq!(
            read_all(&mut mount, b"dawn/../dawn/./.config/app.toml").unwrap(),
            b"a = 1\n"
        );
        assert_eq!(link(&mut mount, b"dawn/up", b"../../opt"), Ok(0));
        assert_eq!(link(&mut mount, b"alike", b"/homes/x"), Ok(0));
        for (name, goes_on) in [
            (&b"outside"[..], &b"/etc/passwd"[..]),
            (b"outside/x/y", b"/etc/passwd/x/y"),
            (b"../etc/passwd", b"/etc/passwd"),
            (b"..", b"/"),
            (b"dawn/up", b"/opt"),
            (b"dawn/up/a", b"/opt/a"),
            (b"alike", b"/homes/x"),
        ] {
            assert_eq!(read_all(&mut mount, name), Err(-EXDEV));
            assert_eq!(mount.left().as_deref(), Some(goes_on));
        }
        assert_eq!(read_all(&mut mount, b"nosuch/x"), Err(-ENOENT));
        assert_eq!(mount.left(), None);
        assert_eq!(read_all(&mut mount, b"loop"), Err(-ELOOP));
        assert_eq!(
            open(&mut mount, b"conf", O_RDONLY | O_NOFOLLOW),
            Err(-ELOOP)
        );
        assert_eq!(
            mode_of(&stat(&mut mount, b"conf", AT_SYMLINK_NOFOLLOW).unwrap()),
            0o120777
        );
        assert_eq!(mode_of(&stat(&mut mount, b"conf", 0).unwrap()), 0o040755);
        let mut target = [0; 64];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::ReadlinkAt,
                    first: b"abs",
                    ..Default::default()
                },
                &mut target
            ),
            Ok(27)
        );
        assert_eq!(&target[..27], b"/home/dawn/.config/app.toml");
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::ReadlinkAt,
                    first: b"dawn",
                    ..Default::default()
                },
                &mut target
            ),
            Err(-EINVAL)
        );

        // A directory handle is a base for relative names, and reports its path.
        let mut path = [0; 64];
        let cwd = call(
            &mut mount,
            Call {
                op: Op::Chdir,
                first: b"conf",
                ..Default::default()
            },
            &mut path,
        )
        .unwrap() as u64;
        assert_eq!(&path[..19], b"/home/dawn/.config\0");
        let relative = call(
            &mut mount,
            Call {
                op: Op::Open,
                directory: cwd,
                first: b"app.toml",
                ..Default::default()
            },
            &mut [],
        )
        .unwrap() as u64;
        close(&mut mount, relative);
        let mut again = [0; 64];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Getcwd,
                    handle: cwd,
                    ..Default::default()
                },
                &mut again
            ),
            Ok(19)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Getcwd,
                    handle: cwd,
                    ..Default::default()
                },
                &mut [0; 4]
            ),
            Err(-ERANGE)
        );

        let rename = |mount: &mut BackendMount, old: &[u8], new: &[u8], flags: u32| {
            call(
                mount,
                Call {
                    op: Op::Rename,
                    first: old,
                    second: new,
                    flags,
                    ..Default::default()
                },
                &mut [],
            )
        };
        put(&mut mount, b"draft", b"a = 2\n");
        assert_eq!(
            rename(&mut mount, b"draft", b"dawn/.config/app.toml", 1),
            Err(-EEXIST)
        );
        assert_eq!(
            rename(&mut mount, b"draft", b"dawn/.config/app.toml", 0),
            Ok(0)
        );
        assert_eq!(read_all(&mut mount, b"abs").unwrap(), b"a = 2\n");
        assert_eq!(
            rename(&mut mount, b"dawn", b"dawn/.config/inside", 0),
            Err(-EINVAL)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Rename,
                    first: b"abs",
                    second: b"x",
                    other_directory: 0,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EXDEV)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Link,
                    first: b"dawn/.config/app.toml",
                    second: b"hard",
                    ..Default::default()
                },
                &mut []
            ),
            Ok(0)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Link,
                    first: b"dawn",
                    second: b"dirlink",
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EPERM)
        );
        let info = stat(&mut mount, b"hard", 0).unwrap();
        assert_eq!(u32::from_le_bytes(info[20..24].try_into().unwrap()), 2);

        let unlink = |mount: &mut BackendMount, name: &[u8], flags: u32| {
            call(
                mount,
                Call {
                    op: Op::Unlink,
                    first: name,
                    flags,
                    ..Default::default()
                },
                &mut [],
            )
        };
        assert_eq!(unlink(&mut mount, b"dawn", 0), Err(-EISDIR));
        assert_eq!(unlink(&mut mount, b"hard", AT_REMOVEDIR), Err(-ENOTDIR));
        assert_eq!(unlink(&mut mount, b"dawn", AT_REMOVEDIR), Err(-ENOTEMPTY));
        assert_eq!(unlink(&mut mount, b"hard", 0), Ok(0));
        // The current directory keeps working after it is removed, but has no path.
        assert_eq!(unlink(&mut mount, b"dawn/.config/app.toml", 0), Ok(0));
        assert_eq!(unlink(&mut mount, b"dawn/.config", AT_REMOVEDIR), Ok(0));
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Getcwd,
                    handle: cwd,
                    ..Default::default()
                },
                &mut again
            ),
            Err(-ENOENT)
        );
        close(&mut mount, cwd);
    }

    #[test]
    fn a_listing_is_stable_while_entries_are_removed_and_fresh_after_a_rewind() {
        let mut mount = fresh();
        mkdir(&mut mount, b"d").unwrap();
        for index in 0..20u8 {
            put(
                &mut mount,
                &[b"d/file-".as_slice(), &[b'a' + index]].concat(),
                b"x",
            );
        }
        mkdir(&mut mount, b"d/sub").unwrap();
        let all = list(&mut mount, b"d", 4096);
        assert_eq!(all.len(), 23);
        assert_eq!(all[0], (b".".to_vec(), 4));
        assert_eq!(all[1], (b"..".to_vec(), 4));
        assert!(all.contains(&(b"sub".to_vec(), 4)));
        assert!(all.contains(&(b"file-a".to_vec(), 8)));
        // A small window returns the same rows in the same order.
        assert_eq!(list(&mut mount, b"d", 64), all);

        // The usual removal loop: list a little, remove what was listed, list on.
        let handle = open(&mut mount, b"d", O_RDONLY | O_DIRECTORY).unwrap();
        let mut seen = 0;
        loop {
            let mut out = [0; 96];
            let used = call(
                &mut mount,
                Call {
                    op: Op::List,
                    handle,
                    ..Default::default()
                },
                &mut out,
            )
            .unwrap() as usize;
            if used == 0 {
                break;
            }
            let mut at = 0;
            while at < used {
                let size = u16::from_le_bytes(out[at + 16..at + 18].try_into().unwrap()) as usize;
                let name = &out[at + 19..at + size];
                let name = &name[..name.iter().position(|b| *b == 0).unwrap()];
                if name.starts_with(b"file-") {
                    call(
                        &mut mount,
                        Call {
                            op: Op::Unlink,
                            directory: handle,
                            first: name,
                            ..Default::default()
                        },
                        &mut [],
                    )
                    .unwrap();
                    seen += 1;
                }
                at += size;
            }
        }
        assert_eq!(seen, 20);
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Seek,
                    handle,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(0)
        );
        let mut out = [0; 4096];
        let used = call(
            &mut mount,
            Call {
                op: Op::List,
                handle,
                ..Default::default()
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(used, 3 * 24);
        close(&mut mount, handle);
    }

    /// 2026-12-24: utimensat had no answer at all, so `cp -p`, `touch` and
    /// every copy that keeps the times failed with ENOSYS.
    #[test]
    fn a_program_sets_the_times_of_a_file_or_of_the_link_to_it() {
        use abi::linux_workspace::{TimeChange::*, times_encode};
        let mut mount = fresh();
        put(&mut mount, b"f", b"x");
        let link = Call {
            op: Op::SymlinkAt,
            first: b"l",
            second: b"f",
            ..Default::default()
        };
        call(&mut mount, link, &mut []).unwrap();
        let set = |mount: &mut BackendMount, first: &[u8], flags, times| {
            let second = &times_encode(times)[..];
            let op = Op::SetTimesAt;
            let asked = Call {
                op,
                first,
                second,
                flags,
                ..Default::default()
            };
            call(mount, asked, &mut [])
        };
        let times = |mount: &mut BackendMount, name: &[u8]| {
            let info = stat(mount, name, AT_SYMLINK_NOFOLLOW).unwrap();
            [72, 88].map(|at| {
                let word = |at: usize| i64::from_le_bytes(info[at..at + 8].try_into().unwrap());
                (word(at), word(at + 8))
            })
        };
        let now = (1_700_000_000, 123_456_789);
        let long_ago = At(7_000_000_005);
        assert_eq!(set(&mut mount, b"l", 0, [long_ago, Keep]), Ok(0));
        assert_eq!(times(&mut mount, b"f"), [(7, 5), now]);
        assert_eq!(times(&mut mount, b"l"), [now, now]);
        assert_eq!(set(&mut mount, b"f", 0, [Now, long_ago]), Ok(0));
        assert_eq!(times(&mut mount, b"f"), [now, (7, 5)]);
        let of_link = AT_SYMLINK_NOFOLLOW;
        assert_eq!(set(&mut mount, b"l", of_link, [Keep, long_ago]), Ok(0));
        assert_eq!(times(&mut mount, b"l"), [now, (7, 5)]);
        assert_eq!(set(&mut mount, b"none", 0, [Now, Now]), Err(-ENOENT));

        // futimens, also of a description that only reads.
        let handle = open(&mut mount, b"f", O_RDONLY).unwrap();
        let second = &times_encode([long_ago, Now])[..];
        let asked = Call {
            op: Op::SetTimes,
            handle,
            second,
            ..Default::default()
        };
        assert_eq!(call(&mut mount, asked, &mut []), Ok(0));
        assert_eq!(times(&mut mount, b"f"), [(7, 5), now]);
        let nonsense = Call {
            op: Op::SetTimesAt,
            first: b"f",
            second: b"tomorrow",
            ..Default::default()
        };
        assert_eq!(call(&mut mount, nonsense, &mut []), Err(-EINVAL));
    }

    #[test]
    fn permission_bits_of_the_owner_gate_search_write_and_open() {
        let mut mount = fresh();
        mkdir(&mut mount, b"d").unwrap();
        put(&mut mount, b"d/f", b"x");
        let chmod = |mount: &mut BackendMount, name: &[u8], mode: u32| {
            call(
                mount,
                Call {
                    op: Op::ChmodAt,
                    first: name,
                    flags: mode,
                    ..Default::default()
                },
                &mut [],
            )
        };
        let access = |mount: &mut BackendMount, name: &[u8], want: u32| {
            call(
                mount,
                Call {
                    op: Op::Access,
                    first: name,
                    flags: want,
                    ..Default::default()
                },
                &mut [],
            )
        };
        assert_eq!(chmod(&mut mount, b"d/f", 0o400), Ok(0));
        assert_eq!(open(&mut mount, b"d/f", O_WRONLY), Err(-EACCES));
        assert_eq!(access(&mut mount, b"d/f", 4), Ok(0));
        assert_eq!(access(&mut mount, b"d/f", 2), Err(-EACCES));
        assert_eq!(chmod(&mut mount, b"d", 0o500), Ok(0));
        assert_eq!(open(&mut mount, b"d/new", O_WRONLY | O_CREAT), Err(-EACCES));
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Unlink,
                    first: b"d/f",
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EACCES)
        );
        assert_eq!(chmod(&mut mount, b"d", 0o600), Ok(0));
        assert_eq!(open(&mut mount, b"d/f", O_RDONLY), Err(-EACCES));
        assert_eq!(mode_of(&stat(&mut mount, b"d", 0).unwrap()), 0o040600);
    }

    #[test]
    fn a_removed_file_lives_until_its_last_description_closes_and_open_count_is_bounded() {
        let mut mount = fresh();
        put(&mut mount, b"f", b"kept");
        let handle = open(&mut mount, b"f", O_RDWR).unwrap();
        call(
            &mut mount,
            Call {
                op: Op::Unlink,
                first: b"f",
                ..Default::default()
            },
            &mut [],
        )
        .unwrap();
        assert_eq!(open(&mut mount, b"f", O_RDONLY), Err(-ENOENT));
        let mut out = [0; 8];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Read,
                    handle,
                    ..Default::default()
                },
                &mut out
            ),
            Ok(4)
        );
        let mut info = [0; 128];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Stat,
                    handle,
                    ..Default::default()
                },
                &mut info
            ),
            Ok(128)
        );
        assert_eq!(u32::from_le_bytes(info[20..24].try_into().unwrap()), 0);
        close(&mut mount, handle);

        let handles: Vec<u64> = (0..8)
            .map(|_| open(&mut mount, b".", O_RDONLY).unwrap())
            .collect();
        assert_eq!(open(&mut mount, b".", O_RDONLY), Err(-EMFILE));
        for handle in handles {
            close(&mut mount, handle);
        }
    }

    #[test]
    fn what_was_synced_is_there_after_the_volume_is_mounted_again() {
        struct Shared(alloc::sync::Arc<spin::Mutex<RamDevice>>);
        impl PageDevice for Shared {
            fn pages(&self) -> u32 {
                self.0.lock().pages()
            }
            fn read(&mut self, page: u32, out: &mut [u8; PAGE]) -> kagiroi_vfs::Result<()> {
                self.0.lock().read(page, out)
            }
            fn write(&mut self, page: u32, input: &[u8; PAGE]) -> kagiroi_vfs::Result<()> {
                self.0.lock().write(page, input)
            }
            fn flush(&mut self) -> kagiroi_vfs::Result<()> {
                self.0.lock().flush()
            }
        }
        let disk = alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256)));
        let mut mount = mount_on(Volume::format(Shared(disk.clone()), [1; 16], clock()).unwrap());
        mkdir(&mut mount, b"dawn").unwrap();
        let handle = open(&mut mount, b"dawn/history", O_WRONLY | O_CREAT).unwrap();
        write(&mut mount, handle, b"line 1\n").unwrap();
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Sync,
                    handle,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(0)
        );
        write(&mut mount, handle, b"line 2 (never synced)\n").unwrap();
        drop(mount);

        let mut mount = mount_on(Volume::mount(Shared(disk.clone())).unwrap());
        assert_eq!(read_all(&mut mount, b"dawn/history").unwrap(), b"line 1\n");
        // Closing a written file commits it; closing a read-only one does not write.
        put(&mut mount, b"dawn/history", b"rewritten\n");
        let handle = open(&mut mount, b"dawn/history", O_WRONLY).unwrap();
        write(&mut mount, handle, b"RE").unwrap();
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Sync,
                    handle,
                    flags: abi::linux_workspace::SYNC_ON_CLOSE,
                    ..Default::default()
                },
                &mut []
            ),
            Ok(0)
        );
        close(&mut mount, handle);
        drop(mount);
        let mut mount = mount_on(Volume::mount(Shared(disk)).unwrap());
        assert_eq!(
            read_all(&mut mount, b"dawn/history").unwrap(),
            b"REwritten\n"
        );
    }

    #[test]
    fn operations_the_backend_cannot_serve_fail_with_a_definite_error() {
        let mut mount = fresh();
        put(&mut mount, b"f", &[7; 5000]);
        let handle = open(&mut mount, b"f", O_RDWR).unwrap();
        let length = 4096u64.to_le_bytes();
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::MapShared,
                    handle,
                    input: &length,
                    flags: 1,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-ENODEV)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::PunchHole,
                    handle,
                    flags: 4096,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EOPNOTSUPP)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::CopyRange,
                    handle,
                    offset: handle,
                    flags: 16,
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EOPNOTSUPP)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Mkfifo,
                    first: b"pipe",
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EOPNOTSUPP)
        );
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::Snapshot,
                    first: b"f",
                    ..Default::default()
                },
                &mut []
            ),
            Err(-EOPNOTSUPP)
        );
        // A private read-only mapping is a plain read of whole pages.
        let mut page = [0; 4096];
        assert_eq!(
            call(
                &mut mount,
                Call {
                    op: Op::MapReadSnapshot,
                    handle,
                    ..Default::default()
                },
                &mut page
            ),
            Ok(4096)
        );
        assert_eq!(page, [7; 4096]);
        close(&mut mount, handle);

        let mut other = identity();
        other.generation += 1;
        let header = WorkspaceRequestHeader {
            version: VERSION,
            operation: Op::Mkdir as u16,
            subject_pid: other.root_pid,
            workspace: other,
            request_id: 1,
            handle: 0,
            offset: 0,
            flags: 0,
            first_len: 1,
            second_len: 0,
            input_len: 0,
            output_limit: 0,
            directory: ROOT,
            other_directory: 0,
        };
        assert_eq!(
            mount.dispatch(header.parse(b"x").unwrap(), &mut []),
            Err(-EXDEV)
        );
    }
}
