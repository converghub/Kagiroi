//! Service-side decoding for exactly one admitted private mount. Names in the
//! wire message are relative to this mount; a missing name never hits rootfs.
use super::{Handle, LOWER, Object, PrivateWorkspace, SpecialFile};
use crate::server::{
    file_position::EFBIG,
    lent_pages,
    watch::{self, At, Journal},
    watch_wire::{
        IN_ATTRIB, IN_CLOSE_WRITE, IN_CREATE, IN_DELETE, IN_DELETE_SELF, IN_ISDIR, IN_MODIFY,
        IN_MOVE_SELF,
    },
};
use abi::compat_connection as ring;
use abi::{
    errno::*,
    linux_workspace::{TimeChange, WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest},
    withheld::Place,
};
use alloc::{borrow::Cow, vec::Vec};
use core::sync::atomic::Ordering;

const EXDEV: isize = 18;
const O_ACCMODE: u32 = 3;
const O_PATH: u32 = abi::boot_view::O_PATH;
// The overlay uses disjoint offsets for entries of the immutable archive.
const LOWER_COOKIE: usize = 1 << 30;
const O_CREAT: u32 = 0o100;
const O_EXCL: u32 = 0o200;
const O_NOCTTY: u32 = 0o400;
const O_TRUNC: u32 = 0o1000;
const O_APPEND: u32 = 0o2000;
const O_CLOEXEC: u32 = 0o2000000;
// The projection carries the Linux AArch64 UAPI bits without translation.
const O_DIRECTORY: u32 = 0o040000;
const O_NOFOLLOW: u32 = 0o100000;
const O_LARGEFILE: u32 = 0o400000;
const O_NONBLOCK: u32 = 0o4000;
const EMFILE: isize = 24;

struct Description {
    token: u64,
    object: Handle,
    flags: u32,
    position: usize,
    /// Boot directory at open time. The open description, including the
    /// cursor for both layers, stays the same on dup, fork and adoption.
    lower: Option<u32>,
    // Only this private copy handle populates the lower file's existing
    // bytes. An application's own write, even to the same inode, counts.
    copying_lower: bool,
    /// The name a file was opened under, and has now (a directory has only
    /// one name to ask for).
    at: Option<At>,
}

pub struct WorkspaceMount {
    identity: WorkspaceIdentity,
    fs: PrivateWorkspace,
    descriptions: Vec<Description>,
    pub(in crate::server) repeat_queries: bool,
    next: u64,
    max_open: usize,
    has_symlinks: bool,
    /// The files mount (stage 5c): its root is `/`, holding the roots of
    /// `abi::compat_connection::FILES_ROOTS_V1`. The temporary mount's root
    /// is `/tmp`.
    files: bool,
    /// What inotify tells of the files here.
    journal: Journal,
    /// The files mount is the upper layer of the overlay over the boot
    /// archive (`abi::compat_connection::OPEN_MERGED_V1`): the request's
    /// facts about the lower layer (`FILES_MODE_*`), the name to look up
    /// below after a link (`LOWER`), and the changed directories.
    overlay: Overlay,
    /// Protected index of the shared files mount only.
    pub(in crate::server) boot: Option<abi::boot_view::View>,
    /// The public inode of /home once its disk has been mounted.
    pub(in crate::server) home_inode: Option<u64>,
}

struct Overlay {
    /// The request's `FILES_MODE_*` bits.
    facts: u64,
    /// What the request's group may not do with names (`abi::withheld`).
    withheld: u32,
    lower_path: spin::Mutex<Vec<u8>>,
    bits: [u64; ring::CHANGED_WORDS_V1],
    generation: u64,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            facts: 0,
            withheld: 0,
            lower_path: spin::Mutex::new(Vec::new()),
            bits: [0; ring::CHANGED_WORDS_V1],
            generation: 0,
        }
    }
}

impl WorkspaceMount {
    /// The files mount shared by the groups the files kind admits (stage
    /// 5c): its roots exist from the start, with their Linux modes.
    pub fn files(
        identity: WorkspaceIdentity,
        max_nodes: usize,
        max_bytes: usize,
        max_open: usize,
    ) -> Result<Self, isize> {
        let fs = PrivateWorkspace::overlay(max_nodes, max_bytes)?;
        let mut mount = Self::over(identity, fs, max_open)?;
        mount.files = true;
        mount.fs.clock = Some(crate::clock_realtime);
        mount.overlay.generation = 1;
        let root = mount.fs.root();
        root.0.mode.store(0o755, Ordering::Relaxed);
        for (name, mode) in abi::compat_connection::FILES_ROOTS_V1 {
            mount
                .fs
                .create(&root, name, true)?
                .0
                .mode
                .store(mode, Ordering::Relaxed);
        }
        Ok(mount)
    }

    pub fn new(
        identity: WorkspaceIdentity,
        max_nodes: usize,
        max_bytes: usize,
        max_open: usize,
    ) -> Result<Self, isize> {
        Self::with_volume(identity, max_nodes, max_bytes, max_open, None)
    }

    pub fn with_volume(
        identity: WorkspaceIdentity,
        max_nodes: usize,
        max_bytes: usize,
        max_open: usize,
        volume: Option<alloc::sync::Arc<super::file::WorkspaceVolume>>,
    ) -> Result<Self, isize> {
        let mut fs = PrivateWorkspace::with_volume(max_nodes, max_bytes, volume.clone())?;
        if let Some(source) = volume.filter(|v| v.input_len() > 0) {
            let input = fs.create(&fs.root(), abi::storage::workspace_image::INPUT_NAME, false)?;
            let parent = source.boot_parent()?;
            *fs.file(&input)?.lock() = super::FileData::Input(source);
            if let Some(body) = parent {
                let file = fs.create(
                    &fs.root(),
                    abi::storage::workspace_image::PARENT_NAME,
                    false,
                )?;
                *fs.file(&file)?.lock() = super::FileData::BootParent(body);
                file.0.mode.store(0o400, Ordering::Relaxed);
            }
            input.0.mode.store(0o400, Ordering::Relaxed);
        }
        Self::over(identity, fs, max_open)
    }

    fn over(
        identity: WorkspaceIdentity,
        fs: PrivateWorkspace,
        max_open: usize,
    ) -> Result<Self, isize> {
        if !identity.valid() || max_open == 0 {
            return Err(-EINVAL);
        }
        Ok(Self {
            identity,
            fs,
            descriptions: Vec::new(),
            repeat_queries: false,
            next: 1,
            max_open,
            has_symlinks: false,
            files: false,
            journal: Journal::default(),
            overlay: Overlay::default(),
            boot: None,
            home_inode: None,
        })
    }

    /// The next requests are of a group that withholds `withheld` from
    /// itself (the files mount).
    pub(in crate::server) fn withhold(&mut self, withheld: u32) {
        self.overlay.withheld = withheld;
    }

    /// Whether the request's group may see (`writes`: change) `name` of
    /// `directory`, the place a name led to after every link.
    fn admit(&self, directory: &Handle, name: &[u8], writes: bool) -> Result<(), isize> {
        if self.overlay.withheld == 0 || !self.files {
            return Ok(());
        }
        self.place(directory, name)?
            .admits(self.overlay.withheld, writes)
    }

    /// Whose names `name` of `directory` is among (the files mount).
    fn place(&self, directory: &Handle, name: &[u8]) -> Result<Place, isize> {
        let path = self.files_path(directory).ok_or(-ENOENT)?;
        Ok(match path.as_slice() {
            b"/" => Place::of(name),
            path => Place::of(path),
        })
    }

    /// `admit` for a request that only asks what a name is: the names of the
    /// root itself are no secret.
    fn admit_asking(&self, directory: &Handle, name: &[u8]) -> Result<(), isize> {
        if directory.0.number == super::ROOT {
            return Ok(());
        }
        self.admit(directory, name, false)
    }

    /// The regular file `path` leads to, which the caller may write, and the
    /// name it has there.
    fn writable_file(&self, base: u64, path: &[u8]) -> Result<(Handle, At), isize> {
        let (directory, name) = self.walk(base, path, true)?;
        self.admit(&directory, &name, false)?;
        let file = self.component(&directory, &name)?;
        if matches!(file.0.object, Object::Directory { .. }) {
            return Err(-EISDIR);
        }
        if !matches!(file.0.special, SpecialFile::Regular | SpecialFile::Opaque) {
            return Err(-EINVAL);
        }
        self.admit(&directory, &name, true)?;
        if file.0.mode.load(Ordering::Relaxed) & 0o200 == 0 {
            return Err(-EACCES);
        }
        let at = At::new(directory.0.number, &name);
        Ok((file, at))
    }

    fn search(&self, directory: &Handle) -> Result<(), isize> {
        self.admit(directory, b".", false)?;
        self.fs.directory(directory)?;
        if directory.0.mode.load(Ordering::Relaxed) & 0o100 == 0 {
            Err(-EACCES)
        } else {
            Ok(())
        }
    }

    fn component(&self, directory: &Handle, name: &[u8]) -> Result<Handle, isize> {
        match name {
            b"." => Ok(directory.clone()),
            // The overlay's root is `/`: its parent is itself.
            b".." if directory.0.number == super::ROOT && self.files => Ok(directory.clone()),
            b".." if directory.0.number == super::ROOT => Err(-EXDEV),
            b".." => self.fs.parent(directory),
            _ => self.fs.lookup(directory, name),
        }
    }

    // Keep the common link-free path borrowed and eligible for the directory cache.
    fn walk<'a>(
        &self,
        base: u64,
        path: &'a [u8],
        follow: bool,
    ) -> Result<(Handle, Cow<'a, [u8]>), isize> {
        if path.is_empty() || path.starts_with(b"/") || path.ends_with(b"/") {
            return Err(-EINVAL);
        }
        let mut directory = if base == 0 {
            self.fs.root()
        } else {
            self.descriptions[self.index(base)?].object.clone()
        };
        // What is not above after a step up is looked for by its plain name:
        // it may lie in a mount beside the overlay.
        let climbs = self.files && path.split(|&b| b == b'/').any(|part| part == b"..");
        if !self.has_symlinks && self.overlay.withheld == 0 && !climbs {
            let leaf = if let Some(split) = path.iter().rposition(|&b| b == b'/') {
                directory = self.fs.walk_parent(directory, &path[..split])?;
                &path[split + 1..]
            } else {
                path
            };
            self.search(&directory)?;
            return Ok((directory, Cow::Borrowed(leaf)));
        }
        let mut pending = path.to_vec();
        let mut traversed = 0;
        let mut start = 0;
        loop {
            self.search(&directory)?;
            let rest = &pending[start..];
            let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
            let name = &rest[..end];
            let tail = rest.get(end + 1..);
            if tail.is_none() && (!follow || matches!(name, b"." | b"..")) {
                return Ok((directory, Cow::Owned(name.to_vec())));
            }
            if name.is_empty() && tail.is_some() {
                start += end + 1;
                continue;
            }
            let node = match self.component(&directory, name) {
                Ok(node) => node,
                Err(e) if (e == -ENOENT || e == LOWER) && tail.is_none() => {
                    if e == LOWER && (traversed > 0 || climbs) {
                        self.lower_below(&directory, &[name]);
                    }
                    return Ok((directory, Cow::Owned(name.to_vec())));
                }
                Err(e) if e == LOWER && (traversed > 0 || climbs) => {
                    self.lower_below(&directory, &[name, tail.unwrap_or_default()]);
                    return Err(e);
                }
                Err(e) => return Err(e),
            };
            if let SpecialFile::Symlink(target) = &node.0.special {
                traversed += 1;
                if traversed > 40 {
                    return Err(-ELOOP);
                }
                let target = if target.starts_with(b"/") {
                    directory = self.fs.root();
                    if self.files {
                        let inside = target
                            .iter()
                            .position(|&b| b != b'/')
                            .map(|at| &target[at..]);
                        let first = inside.and_then(|rest| rest.split(|&b| b == b'/').next());
                        match first {
                            // The overlay's root.
                            None => b".".as_slice(),
                            // A tree the overlay keeps apart: looked up below.
                            Some(first) if ring::OVERLAY_APART_V1.contains(&first) => {
                                let mut lower = self.overlay.lower_path.lock();
                                lower.clear();
                                lower.extend_from_slice(target);
                                if let Some(suffix) = tail {
                                    lower.push(b'/');
                                    lower.extend_from_slice(suffix);
                                }
                                return Err(LOWER);
                            }
                            Some(_) => inside.unwrap_or(b"."),
                        }
                    } else if target == b"/tmp" {
                        b".".as_slice()
                    } else {
                        target.strip_prefix(b"/tmp/").ok_or(-EXDEV)?
                    }
                } else {
                    target.as_slice()
                };
                let count = target.len()
                    + tail.map_or(0, |suffix| 1 + suffix.len())
                    + usize::from(target.ends_with(b"/") && tail.is_none());
                if count > abi::linux_workspace::PATH_MAX {
                    return Err(-super::ENAMETOOLONG);
                }
                let mut next = Vec::new();
                next.try_reserve_exact(count).map_err(|_| -ENOMEM)?;
                next.extend_from_slice(target);
                if let Some(suffix) = tail {
                    next.push(b'/');
                    next.extend_from_slice(suffix);
                } else if next.ends_with(b"/") || next.is_empty() {
                    next.push(b'.');
                }
                pending = next;
                start = 0;
            } else if tail.is_none() {
                return Ok((directory, Cow::Owned(name.to_vec())));
            } else {
                directory = node;
                start += end + 1;
            }
        }
    }

    fn lookup(&self, base: u64, path: &[u8]) -> Result<Handle, isize> {
        let (directory, name) = self.walk(base, path, true)?;
        self.component(&directory, &name)
    }

    /// The overlay's absolute name of `directory` (`/` for the root).
    fn files_path(&self, directory: &Handle) -> Option<Vec<u8>> {
        let mut path = self.fs.path_of(directory).ok()?;
        path.pop();
        path.drain(..b"/tmp".len());
        if path.is_empty() {
            path.push(b'/');
        }
        Some(path)
    }

    /// After a link, the upper layer lacks `parts` below `directory`: the
    /// absolute name the libOS looks up below instead.
    fn lower_below(&self, directory: &Handle, parts: &[&[u8]]) {
        let mut lower = self.overlay.lower_path.lock();
        lower.clear();
        if let Some(path) = self.files_path(directory) {
            lower.extend_from_slice(&path);
            for part in parts.iter().filter(|part| !part.is_empty()) {
                if lower.last() != Some(&b'/') {
                    lower.push(b'/');
                }
                lower.extend_from_slice(part);
            }
        }
    }

    /// The overlay: the request's facts about the lower layer
    /// (`ring::FILES_MODE_*`), for the next dispatch.
    pub(in crate::server) fn overlay_facts(&mut self, facts: u64) {
        self.overlay.facts = facts & ring::FILES_MODES_V1;
        self.overlay.lower_path.lock().clear();
    }

    /// The name to look up below after the last `LOWER` (empty: the asked
    /// name itself).
    pub(in crate::server) fn lower_path(&self) -> spin::MutexGuard<'_, Vec<u8>> {
        self.overlay.lower_path.lock()
    }

    /// The changed directories' table and its generation.
    pub(in crate::server) fn changed(&self) -> (u64, &[u64; ring::CHANGED_WORDS_V1]) {
        (self.overlay.generation, &self.overlay.bits)
    }

    /// Whether the open description `token` is a directory that merges with
    /// the lower layer.
    pub(in crate::server) fn merged_directory(&self, token: u64) -> bool {
        self.files
            && self.index(token).is_ok_and(|i| {
                let object = &self.descriptions[i].object;
                matches!(object.0.object, Object::Directory { .. })
                    && object.0.special != SpecialFile::Opaque
            })
    }

    fn lower_directory(&self, directory: &Handle) -> Option<u32> {
        if !self.files
            || !matches!(directory.0.object, Object::Directory { .. })
            || directory.0.special == SpecialFile::Opaque
        {
            return None;
        }
        let view = self.boot?;
        let path = self.files_path(directory)?;
        let mut index = 0;
        for part in path.split(|&b| b == b'/').filter(|s| !s.is_empty()) {
            index = view.child(index, part)?;
        }
        (view.entry(index)?.kind == abi::boot_view::KIND_DIR).then_some(index)
    }

    /// The root is also the directory a stat of `/` finds on the lower
    /// layer. Use its public identity for stat and for the '.' and '..'
    /// entries. Internal references and watch registrations use our own ID.
    fn public_identity(&self, object: &Handle) -> (u64, u64) {
        if self.files && object.0.number == super::ROOT {
            (1, abi::boot_view::path_inode(b"/"))
        } else {
            (
                self.identity.generation | abi::linux_workspace::VIEW_TAG,
                object.0.number,
            )
        }
    }

    /// Whether the open description `token` is the root itself.
    pub(in crate::server) fn is_root(&self, token: u64) -> bool {
        self.index(token)
            .is_ok_and(|i| self.descriptions[i].object.0.number == super::ROOT)
    }

    fn fact(&self, bit: u64) -> bool {
        self.files && self.overlay.facts & bit != 0
    }

    /// The entries of `directory` changed (a name made, removed or
    /// replaced): its bit, unless a directory above it (or a root of
    /// `ring::FILES_ROOTS_V1`, always the upper layer's) already has one.
    fn note_changed(&mut self, directory: &Handle) {
        if !self.files {
            return;
        }
        let Some(path) = self.files_path(directory) else {
            return;
        };
        self.claim(&path);
    }

    /// Names below the absolute `path` are asked here from now on.
    pub(in crate::server) fn claim(&mut self, path: &[u8]) {
        if ring::files_relative_v1(path).is_some() {
            return;
        }
        let covered = (0..=path.len())
            .filter(|&end| end == path.len() || path[end] == b'/')
            .any(|end| {
                let prefix = if end == 0 { &b"/"[..] } else { &path[..end] };
                // The client's table is monotonic. A collision already sends
                // every lookup below this prefix here, too. No separate set
                // of all paths ever changed needs to stay in the heap.
                let bit = ring::changed_bit_v1(ring::changed_hash_v1(prefix));
                self.overlay.bits[bit / 64] & (1 << (bit % 64)) != 0
            });
        if covered {
            return;
        }
        let bit = ring::changed_bit_v1(ring::changed_hash_v1(path));
        self.overlay.bits[bit / 64] |= 1 << (bit % 64);
        self.overlay.generation += 1;
    }

    /// An unknown lower name needs the caller's lookup before creation.
    /// A whiteout remains in place until the replacement has been prepared.
    fn check_new_name(&self, parent: &Handle, name: &[u8]) -> Result<(), isize> {
        if self.files
            && !self.fact(ring::FILES_MODE_NEW_V1 | ring::FILES_MODE_COPY_UP_V1)
            && matches!(self.fs.lookup(parent, name), Err(LOWER))
        {
            return Err(LOWER);
        }
        Ok(())
    }

    fn writable_parent<'a>(
        &self,
        base: u64,
        path: &'a [u8],
    ) -> Result<(Handle, Cow<'a, [u8]>), isize> {
        let (directory, name) = self.walk(base, path, false)?;
        self.admit(&directory, &name, true)?;
        if directory.0.mode.load(Ordering::Relaxed) & 0o200 == 0 {
            return Err(-EACCES);
        }
        Ok((directory, name))
    }

    pub(crate) fn directory_path(&self, token: u64) -> Result<alloc::string::String, isize> {
        let dir = &self.descriptions[self.index(token)?].object;
        let mut raw = self.fs.path_of(dir)?;
        if raw.pop() != Some(0) {
            return Err(-EINVAL);
        }
        alloc::string::String::from_utf8(raw).map_err(|_| -EINVAL)
    }
    /// The caller holds the mount lock while checking size and copying the same file.
    pub(crate) fn image_bytes(&self, path: &[u8], limit: usize) -> Result<Vec<u8>, isize> {
        let object = self.lookup(0, path)?;
        if object.0.mode.load(Ordering::Relaxed) & 0o111 == 0 {
            return Err(-EACCES);
        }
        let data = self.fs.file(&object)?.lock();
        if data.len() > limit {
            return Err(-E2BIG);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(data.len()).map_err(|_| -ENOMEM)?;
        bytes.resize(data.len(), 0);
        data.read(0, &mut bytes)?;
        Ok(bytes)
    }

    /// Where inotify hears of the open file `token`, and its number there.
    pub(in crate::server) fn watched(&self, token: u64) -> Result<(&Journal, u64), isize> {
        let object = &self.descriptions[self.index(token)?].object;
        Ok((&self.journal, object.0.number))
    }

    /// The same for the absolute `path`, if the upper layer has it.
    pub(in crate::server) fn watched_name(&self, path: &[u8]) -> Result<(&Journal, u64), isize> {
        let object = match path.strip_prefix(b"/").ok_or(-EINVAL)? {
            b"" => self.fs.root(),
            path => self.lookup(0, path)?,
        };
        if object.0.mode.load(Ordering::Relaxed) & 0o400 == 0 {
            return Err(-EACCES);
        }
        Ok((&self.journal, object.0.number))
    }

    pub(in crate::server) fn journal(&self) -> &Journal {
        &self.journal
    }

    /// `mask` happened to `object`, met as `name` of `directory`.
    fn tell(&self, mask: u32, object: &Handle, name: Option<(&Handle, &[u8])>) {
        if self.journal.watched() {
            let at = name.map(|(directory, name)| At::new(directory.0.number, name));
            self.tell_at(mask, object, at.as_ref());
        }
    }

    /// `mask` happened to `object`, an open file known as `at`.
    fn tell_at(&self, mask: u32, object: &Handle, at: Option<&At>) {
        if !self.journal.watched() {
            return;
        }
        let number = Some(object.0.number);
        if !matches!(object.0.object, Object::Directory { .. }) {
            return self.journal.event(mask, number, at);
        }
        let own = self.fs.directory_entry(object).ok().flatten();
        let own = own.map(|link| At::new(link.directory.0.number, &link.name));
        self.journal.event(mask | IN_ISDIR, number, own.as_ref());
    }

    /// `object` has the new name `name` of `directory`.
    fn tell_made(&self, directory: &Handle, name: &[u8], object: &Handle) {
        if self.journal.watched() {
            let kind = match object.0.object {
                Object::Directory { .. } => IN_ISDIR,
                Object::File { .. } => 0,
            };
            let at = At::new(directory.0.number, name);
            self.journal.event(IN_CREATE | kind, None, Some(&at));
        }
    }

    /// A lower file is `object` of this layer from now on: nothing happened
    /// to it, and who watches it goes on doing so.
    fn tell_raised(&self, directory: &Handle, name: &[u8], object: &Handle) {
        let path = || self.absolute(directory, name);
        self.journal.raised(path, object.0.number);
    }

    fn absolute(&self, directory: &Handle, name: &[u8]) -> Vec<u8> {
        let mut path = self.files_path(directory).unwrap_or_default();
        if path != b"/" {
            path.push(b'/');
        }
        path.extend_from_slice(name);
        path
    }

    fn tell_moved(
        &mut self,
        (from, old): (&Handle, &[u8]),
        (to, new): (&Handle, &[u8]),
        moved: &Handle,
        replaced: Option<Handle>,
    ) {
        let (a, b) = ((from.0.number, old), (to.0.number, new));
        let open = self.descriptions.iter_mut().filter_map(|v| v.at.as_mut());
        watch::renamed(open, a, Some(b));
        if !self.journal.watched() {
            return;
        }
        let kind = match moved.0.object {
            Object::Directory { .. } => IN_ISDIR,
            Object::File { .. } => 0,
        };
        self.journal
            .moved(kind, At::new(a.0, a.1), At::new(b.0, b.1));
        if let Some(replaced) = &replaced
            && matches!(replaced.0.object, Object::File { .. })
        {
            self.tell(IN_ATTRIB, replaced, None);
        }
        let number = Some(moved.0.number);
        self.journal.event(IN_MOVE_SELF, number, None);
        match &replaced {
            Some(replaced) => self.tell_gone(replaced),
            // One of the lower layer's, if there was any.
            None => self.journal.hidden(|| self.absolute(to, new), kind != 0),
        }
        let places = (self.place(from, old), self.place(to, new));
        if let (Ok(before), Ok(after)) = places
            && before != after
        {
            // Who may not look there hears of these files no more.
            let mut nodes = Vec::new();
            let mut left = alloc::vec![moved.clone()];
            while let Some(node) = left.pop() {
                nodes.push(node.0.number);
                if let Object::Directory { children, .. } = &node.0.object {
                    let slots = &children.lock().slots;
                    left.extend(slots.iter().map(|&slot| self.fs.links[slot].target.clone()));
                }
            }
            self.journal.crossed(nodes, after);
        }
    }

    /// `name` of `directory` was removed: the file `removed` of this layer, or
    /// one only the lower layer had.
    fn tell_removed(
        &self,
        directory: &Handle,
        name: &[u8],
        removed: Option<Handle>,
        is_directory: bool,
    ) {
        if let Some(file) = removed.as_ref().filter(|_| !is_directory) {
            self.tell(IN_ATTRIB, file, None);
        }
        let kind = if is_directory { IN_ISDIR } else { 0 };
        let at = At::new(directory.0.number, name);
        self.journal.event(IN_DELETE | kind, None, Some(&at));
        match &removed {
            Some(removed) => self.tell_gone(removed),
            None => {
                let path = || self.absolute(directory, name);
                self.journal.hidden(path, is_directory);
            }
        }
    }

    /// The file is gone with its last name and its last open description.
    fn tell_gone(&self, object: &Handle) {
        if self.journal.watched() && object.link_count() == 0 {
            let same = |open: &Description| alloc::sync::Arc::ptr_eq(&open.object.0, &object.0);
            if !self.descriptions.iter().any(same) {
                let number = Some(object.0.number);
                self.journal.event(IN_DELETE_SELF, number, None);
            }
        }
    }

    /// An open file is let go of.
    fn closed(&mut self, slot: usize) -> Description {
        let closed = self.descriptions.swap_remove(slot);
        // The ends of a FIFO are the Kernel's: they are open when this goes.
        let written = !closed.copying_lower && closed.object.0.special != SpecialFile::Fifo;
        if closed.flags & O_ACCMODE != 0 && written {
            self.tell_at(IN_CLOSE_WRITE, &closed.object, closed.at.as_ref());
        }
        self.tell_gone(&closed.object);
        closed
    }

    pub(crate) fn release(&mut self, token: u64) -> Result<(), isize> {
        let slot = self.index(token)?;
        let closed = self.closed(slot);
        // A mapping holds the description it was made with: with the last of
        // them the file needs its pages no more. (A workspace on a disk takes
        // them back when it writes them.)
        if self.files
            && let Ok(file) = self.fs.file(&closed.object)
        {
            let mut data = file.lock();
            if data.has_shared_pages() {
                self.fs.change_locked(&mut data, |_, _, data| {
                    data.take_back_pages();
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Open descriptions of this mount, for the custody diagnostic.
    #[cfg(test)]
    pub(crate) fn open_descriptions(&self) -> usize {
        self.descriptions.len()
    }

    #[cfg(any(
        test,
        all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        )
    ))]
    pub(in crate::server) fn unlinked_cursor(&self, token: u64) -> Option<(u64, u32)> {
        let description = &self.descriptions[self.index(token).ok()?];
        if !self.files
            || description.object.link_count() != 0
            || !matches!(description.object.0.object, Object::File { .. })
        {
            return None;
        }
        Some((
            description.object.0.number,
            u32::try_from(description.position).ok()?,
        ))
    }

    /// The access mode an open description `token` was opened with (stage
    /// 5b-2: the rights an adopted reference gets).
    pub(crate) fn access_mode(&self, token: u64) -> Result<u32, isize> {
        Ok(self.descriptions[self.index(token)?].flags & (O_ACCMODE | O_PATH))
    }
    fn index(&self, token: u64) -> Result<usize, isize> {
        self.descriptions
            .iter()
            .position(|v| v.token == token)
            .ok_or(-EBADF)
    }

    fn reserve_description(&mut self) -> Result<(u64, u64), isize> {
        if self.descriptions.len() >= self.max_open {
            return Err(-EMFILE);
        }
        let token = self.next;
        let next = token
            .checked_add(1)
            .filter(|n| *n < abi::linux_workspace::FIFO_DESCRIPTION)
            .ok_or(-ENOSPC)?;
        self.descriptions.try_reserve(1).map_err(|_| -ENOMEM)?;
        Ok((token, next))
    }

    /// Open the same file object with its own position, including after
    /// unlink or rename. A fresh name lookup could select a different object.
    pub(in crate::server) fn reopen_reader(
        &mut self,
        base: u64,
        flags: u32,
    ) -> Result<(u64, u64), isize> {
        // A write-only restriction cannot prohibit an independent read.
        // An unlinked handle alone cannot prove which path is still visible.
        use abi::withheld::{HOME_WRITE, SYSTEM_WRITE, TMP_WRITE, WORK_WRITE};
        let writes = HOME_WRITE | SYSTEM_WRITE | TMP_WRITE | WORK_WRITE;
        if !self.files || self.overlay.withheld & !writes != 0 {
            return Err(-EACCES);
        }
        if flags & !(O_LARGEFILE | O_CLOEXEC) != 0 {
            return Err(-EINVAL);
        }
        let held = &self.descriptions[self.index(base)?];
        if held.copying_lower || !matches!(held.flags & (O_ACCMODE | O_PATH), 0 | 2) {
            return Err(-EBADF);
        }
        if held.object.0.special != SpecialFile::Regular
            || !matches!(held.object.0.object, Object::File { .. })
        {
            return Err(-ENOENT);
        }
        if held.object.0.mode.load(Ordering::Relaxed) & 0o400 == 0 {
            return Err(-EACCES);
        }
        let object = held.object.clone();
        let inode = object.0.number;
        let at = held.at.clone();
        let (token, next) = self.reserve_description()?;
        self.descriptions.push(Description {
            token,
            object,
            flags,
            position: 0,
            lower: None,
            copying_lower: false,
            at,
        });
        self.next = next;
        Ok((token, inode))
    }

    fn open(
        &mut self,
        base: u64,
        path: &[u8],
        flags: u32,
        mode: u32,
        freeze: bool,
    ) -> Result<i64, isize> {
        let path_only = crate::server::custody::path_open(flags)?;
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
        let (token, next) = self.reserve_description()?;
        if path.is_empty() {
            // A handle to the directory itself (the mount root when `base` is
            // zero). The libOS opens the overlay root this way so a getdents
            // merges the upper layer's entries with the lower one's; without
            // it the root lists only the boot archive. A path handle also
            // identifies this directory without requiring O_DIRECTORY.
            if (!path_only && flags & O_DIRECTORY == 0)
                || access != 0
                || flags & (O_CREAT | O_TRUNC) != 0
            {
                return Err(-EINVAL);
            }
            let object = if base == 0 {
                self.fs.root()
            } else {
                self.descriptions[self.index(base)?].object.clone()
            };
            self.fs.directory(&object)?;
            self.descriptions.push(Description {
                token,
                lower: self.lower_directory(&object),
                object,
                flags,
                position: 0,
                copying_lower: false,
                at: None,
            });
            self.next = next;
            return Ok(token as i64);
        }
        let exclusive = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
        let (directory, leaf) = self.walk(base, path, !exclusive && flags & O_NOFOLLOW == 0)?;
        self.admit(&directory, &leaf, access != 0 || flags & O_TRUNC != 0)?;
        let mut copying_lower = false;
        let mut made = false;
        let mut object = match self.component(&directory, &leaf) {
            Ok(_) if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL => return Err(-EEXIST),
            Ok(file) if path_only => file,
            Ok(file) if matches!(file.0.special, SpecialFile::Symlink(_)) => return Err(-ELOOP),
            Ok(file) => {
                if matches!(file.0.special, SpecialFile::Regular | SpecialFile::Opaque) {
                    let rights = [4, 2, 6][access as usize];
                    if (file.0.mode.load(Ordering::Relaxed) >> 6) & rights != rights {
                        return Err(-EACCES);
                    }
                }
                file
            }
            Err(n)
                if (n == -ENOENT || n == LOWER)
                    && flags & O_CREAT != 0
                    && flags & O_DIRECTORY == 0 =>
            {
                self.admit(&directory, &leaf, true)?;
                if directory.0.mode.load(Ordering::Relaxed) & 0o200 == 0 {
                    return Err(-EACCES);
                }
                self.check_new_name(&directory, &leaf)?;
                let file = self.fs.create(&directory, &leaf, false)?;
                // copy_up_bytes in the libOS materializes the boot inode
                // through an exclusive, write-only description. The boot
                // index reports zero times (abi::linux_stat::Stat).
                copying_lower =
                    self.fact(ring::FILES_MODE_COPY_UP_V1) && flags == (O_CREAT | O_EXCL | 1);
                if copying_lower {
                    file.0.modified.store(0, Ordering::Relaxed);
                }
                file.0.mode.store(mode & 0o777, Ordering::Relaxed);
                self.note_changed(&directory);
                if self.fact(ring::FILES_MODE_COPY_UP_V1) {
                    self.tell_raised(&directory, &leaf, &file);
                } else {
                    self.tell_made(&directory, &leaf, &file);
                }
                made = true;
                file
            }
            Err(n) => return Err(n),
        };
        if freeze {
            object = self.fs.freeze_file(&object)?;
        }
        if flags & O_DIRECTORY != 0 {
            self.fs.directory(&object)?;
        }
        if !path_only && object.0.special == SpecialFile::Socket {
            return Err(-ENXIO);
        }
        let token = if !path_only && object.0.special == SpecialFile::Fifo {
            let rights = [4, 2, 6][access as usize];
            if (object.0.mode.load(Ordering::Relaxed) >> 6) & rights != rights {
                return Err(-EACCES);
            }
            abi::linux_workspace::fifo_description(object.0.number, token).ok_or(-ENOSPC)?
        } else {
            token
        };
        if access != 0
            && object.0.special != SpecialFile::Fifo
            && self.fs.file(&object)?.lock().read_only()
        {
            return Err(-EACCES);
        }
        if flags & O_TRUNC != 0 && object.0.special != SpecialFile::Fifo {
            self.fs.truncate(&object, 0)?;
            if !made {
                self.tell(IN_MODIFY, &object, Some((&directory, &leaf)));
            }
        }
        let at = matches!(object.0.object, Object::File { .. })
            .then(|| At::new(directory.0.number, &leaf));
        self.descriptions.push(Description {
            token,
            lower: self.lower_directory(&object),
            object,
            flags,
            position: 0,
            copying_lower,
            at,
        });
        self.next = next;
        Ok(token as i64)
    }

    /// The endpoint has already authenticated the origin and fd-to-handle
    /// projection. Wrong mount identities cannot select another instance.
    pub fn dispatch(
        &mut self,
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        self.dispatch_with_reply_hint(request, out, &mut false)
    }

    fn mapping_file(
        &self,
        header: abi::linux_workspace::WorkspaceRequestHeader,
    ) -> Result<(&spin::Mutex<super::FileData>, usize), isize> {
        if header.workspace != self.identity {
            return Err(-EXDEV);
        }
        let desc = &self.descriptions[self.index(header.handle)?];
        if desc.flags & O_PATH != 0 || desc.flags & O_ACCMODE == 1 {
            return Err(-EBADF);
        }
        let offset = usize::try_from(header.offset).map_err(|_| -EINVAL)?;
        Ok((self.fs.file(&desc.object)?, offset))
    }

    pub(in crate::server) fn dispatch_with_reply_hint(
        &mut self,
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
        may_repeat: &mut bool,
    ) -> Result<i64, isize> {
        *may_repeat = false;
        let h = request.header;
        if h.workspace != self.identity {
            return Err(-EXDEV);
        }
        if out.len() != h.output_limit as usize {
            return Err(-EINVAL);
        }
        if h.handle != 0
            && self.descriptions[self.index(h.handle)?].flags & O_PATH != 0
            && let Some(result) = crate::server::custody::path_operation(&request)
        {
            return result;
        }
        *may_repeat = self.repeat_queries
            && request.operation != Op::Sync
            && request
                .operation
                .permits_exact_repeat(h.flags, h.offset, h.output_limit);
        match request.operation {
            Op::BindSocket | Op::ConnectSocket => {
                let obj = if request.operation == Op::BindSocket {
                    let (directory, leaf) = self.writable_parent(h.directory, request.first)?;
                    self.check_new_name(&directory, &leaf)?;
                    let obj = self
                        .fs
                        .create_node(&directory, &leaf, false, SpecialFile::Socket)
                        .map_err(|err| if err == -EEXIST { -EADDRINUSE } else { err })?;
                    let mode = if h.flags == abi::linux_workspace::SOCKET_CREATION_MODE {
                        h.offset as u32
                    } else {
                        0o755
                    };
                    obj.0.mode.store(mode, Ordering::Relaxed);
                    self.tell_made(&directory, &leaf, &obj);
                    obj
                } else {
                    let (directory, leaf) = self.walk(h.directory, request.first, true)?;
                    // Talking to a program is no change of the image's files.
                    let writes = self.overlay.withheld != 0
                        && self.place(&directory, &leaf)? != Place::System;
                    self.admit(&directory, &leaf, writes)?;
                    let obj = self.component(&directory, &leaf)?;
                    if obj.0.special != SpecialFile::Socket {
                        return Err(-ECONNREFUSED);
                    }
                    if obj.0.mode.load(Ordering::Relaxed) & 0o200 == 0 {
                        return Err(-EACCES);
                    }
                    obj
                };
                i64::try_from(obj.0.number).map_err(|_| -ENOSPC)
            }
            Op::SymlinkAt => {
                let (directory, leaf) = self.writable_parent(h.directory, request.first)?;
                self.check_new_name(&directory, &leaf)?;
                let mut target = Vec::new();
                target
                    .try_reserve_exact(request.second.len())
                    .map_err(|_| -ENOMEM)?;
                target.extend_from_slice(request.second);
                let link =
                    self.fs
                        .create_node(&directory, &leaf, false, SpecialFile::Symlink(target))?;
                link.0.mode.store(0o777, Ordering::Relaxed);
                self.has_symlinks = true;
                self.note_changed(&directory);
                self.tell_made(&directory, &leaf, &link);
                Ok(0)
            }
            Op::Mkfifo => {
                let (parent, name) = self.writable_parent(h.directory, request.first)?;
                self.check_new_name(&parent, &name)?;
                let node = self
                    .fs
                    .create_node(&parent, &name, false, SpecialFile::Fifo)?;
                node.0
                    .mode
                    .store(h.offset as u32 & 0o777, Ordering::Relaxed);
                self.note_changed(&parent);
                self.tell_made(&parent, &name, &node);
                Ok(0)
            }
            Op::Mkdir => {
                let (p, n) = self.writable_parent(h.directory, request.first)?;
                let mode = h.offset as u32 & 0o777;
                if self.fact(ring::FILES_MODE_COPY_UP_V1) {
                    // The lower layer's directory, merged: its parent's
                    // names do not change.
                    return match self.fs.lookup(&p, &n) {
                        Ok(dir) if matches!(dir.0.object, Object::Directory { .. }) => Ok(0),
                        Ok(_) => Err(-EEXIST),
                        Err(e) if e == LOWER => {
                            let dir = self.fs.create(&p, &n, true)?;
                            dir.0.mode.store(mode, Ordering::Relaxed);
                            self.tell_raised(&p, &n, &dir);
                            Ok(0)
                        }
                        Err(e) => Err(e),
                    };
                }
                self.check_new_name(&p, &n)?;
                // A directory made in the overlay's upper layer hides the
                // lower one of its name.
                let special = if self.files {
                    SpecialFile::Opaque
                } else {
                    SpecialFile::Regular
                };
                let dir = self.fs.create_node(&p, &n, true, special)?;
                dir.0.mode.store(mode, Ordering::Relaxed);
                self.note_changed(&p);
                self.tell_made(&p, &n, &dir);
                Ok(0)
            }
            Op::Link => {
                let (old, name) = self.walk(h.directory, request.first, false)?;
                // The other name changes the same file.
                self.admit(&old, &name, true)?;
                let (new, alias) = self.writable_parent(h.other_directory, request.second)?;
                self.check_new_name(&new, &alias)?;
                self.fs.hard_link(&old, &name, &new, &alias)?;
                self.note_changed(&new);
                if self.journal.watched() {
                    let file = self.fs.lookup(&new, &alias)?;
                    self.tell(IN_ATTRIB, &file, None);
                    self.tell_made(&new, &alias, &file);
                }
                Ok(0)
            }
            Op::Rename => {
                if h.flags > 1 {
                    return Err(-EINVAL);
                }
                let (a, old) = self.writable_parent(h.directory, request.first)?;
                let (b, new) = self.writable_parent(h.other_directory, request.second)?;
                let moved = self.fs.lookup(&a, &old).ok();
                let replaced = self.fs.lookup(&b, &new).ok();
                if !self.fs.move_name(
                    (&a, &old),
                    (&b, &new),
                    h.flags == 1,
                    self.fact(ring::FILES_MODE_WHITEOUT_V1),
                )? {
                    return Ok(0);
                }
                self.note_changed(&a);
                self.note_changed(&b);
                if let Some(moved) = moved {
                    self.tell_moved((&a, &old), (&b, &new), &moved, replaced);
                }
                Ok(0)
            }
            Op::Unlink => {
                if !matches!(h.flags, 0 | 0x200) {
                    return Err(-EINVAL);
                }
                let (p, n) = self.writable_parent(h.directory, request.first)?;
                let watched = self.journal.watched();
                let removed = watched.then(|| self.fs.lookup(&p, &n).ok()).flatten();
                if self.fact(ring::FILES_MODE_WHITEOUT_V1) {
                    // The lower layer has the name: a whiteout takes its
                    // place (a directory's: as many lower names as it hid).
                    // The low half of the mode: the lower node is a
                    // directory (bit 31) and its names.
                    let lower = h.offset as u32;
                    let hidden = (h.flags != 0).then_some((lower & 0x7fff_ffff) as usize);
                    self.fs.whiteout(&p, &n, hidden, lower & 1 << 31 != 0)?;
                } else {
                    self.fs.unlink(&p, &n, h.flags != 0)?;
                }
                self.note_changed(&p);
                let open = self.descriptions.iter_mut().filter_map(|v| v.at.as_mut());
                watch::renamed(open, (p.0.number, &n), None);
                if watched {
                    self.tell_removed(&p, &n, removed, h.flags != 0);
                }
                Ok(0)
            }
            Op::Open => {
                if !out.is_empty() && out.len() != abi::linux_workspace::INODE_BYTES {
                    return Err(-EINVAL);
                }
                let token =
                    self.open(h.directory, request.first, h.flags, h.offset as u32, false)?;
                if !out.is_empty() {
                    let object = &self.descriptions[self.index(token as u64)?].object;
                    let number = if object.0.special == SpecialFile::Regular
                        && matches!(&object.0.object, Object::File { .. })
                    {
                        object.0.number
                    } else {
                        0
                    };
                    out.copy_from_slice(&number.to_le_bytes());
                }
                Ok(token)
            }
            Op::RecordLockOrigin => {
                if out.len() != abi::linux_workspace::INODE_BYTES {
                    return Err(-EINVAL);
                }
                let desc = &self.descriptions[self.index(h.handle)?];
                if desc.object.0.special != SpecialFile::Regular {
                    return Err(-EBADF);
                }
                let file = self.fs.file(&desc.object)?;
                let offset = match h.flags {
                    0 => 0,
                    1 => desc.position,
                    2 => file.lock().len(),
                    _ => return Err(-EINVAL),
                };
                out.copy_from_slice(&(offset as u64).to_le_bytes());
                Ok(out.len() as i64)
            }
            Op::MapShared => {
                let desc = &self.descriptions[self.index(h.handle)?];
                let writable = h.flags & 2 != 0;
                if desc.flags & O_ACCMODE == 1 || writable && desc.flags & O_ACCMODE == 0 {
                    return Err(-EACCES);
                }
                let range = abi::linux_workspace::shared_map_range(h.offset, request.input)
                    .ok_or(-EINVAL)?;
                // The Kernel maps the pages only for a description of this
                // file (its inode, as an open reports it).
                let inode = desc.object.0.number;
                let scope = lent_pages::scope(self.identity, self.files);
                self.fs
                    .map_shared(&desc.object, scope, inode, range, writable)
            }
            Op::SyncMapped => {
                for token in request.input.chunks_exact(8) {
                    let handle = u64::from_le_bytes(token.try_into().map_err(|_| -EINVAL)?);
                    let description = &self.descriptions[self.index(handle)?];
                    if description.flags & O_PATH != 0 {
                        return Err(-EBADF);
                    }
                    let object = &description.object;
                    self.fs
                        .change(object, |_, _, data| data.sync_shared_pages())?;
                }
                if let Some(volume) = &self.fs.root.0.owner.volume {
                    volume.sync(false)?;
                }
                Ok(0)
            }
            Op::MapReadSnapshot => {
                let (data, offset) = self.mapping_file(h)?;
                let data = data.lock();
                *may_repeat &= !data.has_shared_pages();
                // A mapping never moves the shared open-description position.
                let copied = data.read_for_mapping(offset, out)?;
                if copied != out.len() {
                    return Err(-abi::errno::EOPNOTSUPP);
                }
                Ok(copied as i64)
            }
            Op::CopyRange => {
                let input = self.index(h.handle)?;
                let output = self.index(h.offset)?;
                let src = &self.descriptions[input];
                let dst = &self.descriptions[output];
                if src.flags & O_ACCMODE == 1
                    || dst.flags & O_ACCMODE == 0
                    || dst.flags & O_APPEND != 0
                {
                    return Err(-EBADF);
                }
                let (from, to) = (src.position, dst.position);
                let count =
                    self.fs
                        .copy_between(&src.object, from, &dst.object, to, h.flags as usize)?;
                self.descriptions[input].position = from + count;
                self.descriptions[output].position = to + count;
                if count > 0 {
                    let to = &self.descriptions[output];
                    self.tell_at(IN_MODIFY, &to.object, to.at.as_ref());
                }
                Ok(count as i64)
            }
            Op::Close => {
                let slot = self.index(h.handle)?;
                self.closed(slot);
                Ok(0)
            }
            Op::Read | Op::Write => {
                let i = self.index(h.handle)?;
                let desc = &mut self.descriptions[i];
                let access = desc.flags & O_ACCMODE;
                if (request.operation == Op::Read && access == 1)
                    || (request.operation == Op::Write && access == 0)
                {
                    return Err(-EBADF);
                }
                // Only the already admitted operation's offset and cursor are planned here.
                let mut transfer = crate::server::file_position::Transfer::new(
                    desc.position as u64,
                    h.flags,
                    h.offset,
                )?;
                let mut offset = usize::try_from(transfer.offset()).map_err(|_| -EINVAL)?;
                let size = if request.operation == Op::Read {
                    if *may_repeat && self.fs.file(&desc.object)?.lock().has_shared_pages() {
                        *may_repeat = false;
                    }
                    match self.fs.read_at(&desc.object, offset, out) {
                        Err(_) if out.len() > abi::linux_workspace::IO_CHUNK => {
                            // read_at does not move the open description. A failed
                            // neighbour must not hide a still-readable first chunk.
                            self.fs.read_at(
                                &desc.object,
                                offset,
                                &mut out[..abi::linux_workspace::IO_CHUNK],
                            )?
                        }
                        result => result?,
                    }
                } else {
                    if desc.flags & O_APPEND != 0 {
                        offset = self.fs.file(&desc.object)?.lock().len();
                        transfer.append_at(offset as u64);
                    }
                    let write = |bytes: &[u8]| {
                        self.fs
                            .write_data(&desc.object, offset, bytes, desc.copying_lower)
                    };
                    match write(request.input) {
                        Err(errno)
                            if request.input.len() > abi::linux_workspace::IO_CHUNK
                                && (errno == -ENOSPC || errno == -ENOMEM) =>
                        {
                            // The file publishes only fully staged writes. Preserve the
                            // previous short-write result when the larger allocation fails.
                            write(&request.input[..abi::linux_workspace::IO_CHUNK])?
                        }
                        result => result?,
                    }
                };
                if let Some(next) = transfer.cursor_after(size)? {
                    desc.position = usize::try_from(next).map_err(|_| -EINVAL)?;
                }
                if request.operation == Op::Write && size > 0 {
                    let desc = &self.descriptions[i];
                    if !desc.copying_lower {
                        self.tell_at(IN_MODIFY, &desc.object, desc.at.as_ref());
                    }
                }
                Ok(size as i64)
            }
            Op::Seek => {
                let i = self.index(h.handle)?;
                let desc = &mut self.descriptions[i];
                // A live directory has a listing cursor, not regular file
                // data. List emits the next ordinal as its cookie. Accept
                // a cookie in the current listing (including rewind), or
                // report the existing cursor for SEEK_CUR without changing
                // it. Other seek forms keep their original path.
                if (h.flags == 0 || h.flags == 1 && h.offset == 0)
                    && matches!(&desc.object.0.object, Object::Directory { .. })
                    && self.fs.directory(&desc.object).is_ok()
                {
                    let position = match h.flags {
                        0 if h.offset == 0 => Some(0),
                        0 => usize::try_from(h.offset as i64).ok().filter(|&cookie| {
                            cookie <= desc.object.children().lock().slots.len().saturating_add(2)
                                || desc
                                    .lower
                                    .and_then(|dir| self.boot?.entry(dir))
                                    .is_some_and(|e| {
                                        (LOWER_COOKIE..=LOWER_COOKIE + e.b as usize)
                                            .contains(&cookie)
                                    })
                        }),
                        1 => Some(desc.position),
                        _ => None,
                    };
                    if let Some(position) = position
                        && let Ok(result) = i64::try_from(position)
                    {
                        desc.position = position;
                        return Ok(result);
                    }
                }
                let file = self.fs.file(&desc.object)?.lock();
                let offset = h.offset as i64;
                let pos = if matches!(h.flags, 3 | 4) {
                    file.seek_extent(usize::try_from(offset).map_err(|_| -EINVAL)?, h.flags == 3)?
                } else {
                    let position = crate::server::file_position::seek(
                        desc.position as u64,
                        h.flags,
                        offset,
                        || file.len() as u64,
                    )?;
                    usize::try_from(position).map_err(|_| -EINVAL)?
                };
                let result = i64::try_from(pos).map_err(|_| -EINVAL)?;
                desc.position = pos;
                Ok(result)
            }
            Op::Chdir => {
                let dir = self.lookup(h.directory, request.first)?;
                let path = self.fs.path_of(&dir)?;
                let dst = out.get_mut(..path.len()).ok_or(-34isize)?; // ERANGE
                let token = self.open(h.directory, request.first, O_DIRECTORY, 0, false)?;
                dst.copy_from_slice(&path);
                Ok(token)
            }
            Op::Sync => {
                let desc = &self.descriptions[self.index(h.handle)?];
                let object = &desc.object;
                let read_only_close = h.flags == abi::linux_workspace::SYNC_ON_CLOSE
                    && desc.flags & (O_ACCMODE | O_CREAT | O_TRUNC) == 0;
                if let Some(volume) = &self.fs.root.0.owner.volume {
                    let publish = volume.input_len() > 0
                        && self
                            .fs
                            .lookup(&self.fs.root(), abi::storage::workspace_image::OUTPUT_NAME)
                            .is_ok_and(|named| alloc::sync::Arc::ptr_eq(&named.0, &object.0));
                    if publish {
                        self.fs.file(object)?.lock().publish()?;
                        return Ok(0);
                    }
                    if !read_only_close {
                        if let Ok(data) = self.fs.file(object) {
                            data.lock().sync_shared_pages()?;
                        }
                        volume.sync(h.flags == abi::linux_workspace::SYNC_ON_CLOSE)?;
                    }
                }
                *may_repeat = self.repeat_queries && read_only_close;
                Ok(0)
            }
            Op::Getcwd => {
                let dir = &self.descriptions[self.index(h.handle)?].object;
                let mut path = self.fs.path_of(dir)?;
                if self.files {
                    // The files mount's root is `/`, not the temporary
                    // mount's `/tmp`: drop that prefix (the root is `/`).
                    path.drain(..b"/tmp".len());
                    if path.first() != Some(&b'/') {
                        path.insert(0, b'/');
                    }
                }
                if path.len() > out.len() {
                    return Err(-34);
                } // Linux ERANGE
                out[..path.len()].copy_from_slice(&path);
                Ok(path.len() as i64)
            }
            Op::PunchHole => {
                let desc = &self.descriptions[self.index(h.handle)?];
                if desc.flags & O_ACCMODE == 0 {
                    return Err(-EBADF);
                }
                let offset = usize::try_from(h.offset).map_err(|_| -EINVAL)?;
                self.fs
                    .file(&desc.object)?
                    .lock()
                    .punch_hole(offset, h.flags as usize)?;
                self.tell_at(IN_MODIFY, &desc.object, desc.at.as_ref());
                Ok(0)
            }
            Op::Truncate => {
                let len = crate::server::file_position::truncate_length(h.offset)?;
                let len = usize::try_from(len).map_err(|_| -EFBIG)?;
                let (file, at) = if h.handle == 0 {
                    let (file, at) = self.writable_file(h.directory, request.first)?;
                    (file, Some(at))
                } else {
                    let desc = &self.descriptions[self.index(h.handle)?];
                    if desc.flags & O_ACCMODE == 0 {
                        return Err(-EBADF);
                    }
                    (desc.object.clone(), desc.at.clone())
                };
                self.fs.truncate(&file, len)?;
                self.tell_at(IN_MODIFY, &file, at.as_ref());
                Ok(0)
            }
            Op::Readlink | Op::ReadlinkAt => {
                let link = if request.operation == Op::Readlink {
                    // An empty name selects the retained link, even after unlink.
                    self.descriptions[self.index(h.handle)?].object.clone()
                } else {
                    let (directory, name) = self.walk(h.directory, request.first, false)?;
                    self.admit_asking(&directory, &name)?;
                    self.component(&directory, &name)?
                };
                let SpecialFile::Symlink(target) = &link.0.special else {
                    return Err(-EINVAL);
                };
                if out.is_empty() {
                    return Err(-EINVAL);
                }
                let count = out.len().min(target.len());
                out[..count].copy_from_slice(&target[..count]);
                Ok(count as i64)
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
                    // Original statx frames offered no output destination and their
                    // callers require ENOSYS to retry using the basic stat frame.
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
                    && h.flags & !(0x100 | 0x800 | 0x1000) != 0
                {
                    return Err(-EINVAL);
                }
                let mut at = None;
                let obj = if matches!(request.operation, Op::Stat | Op::Statx | Op::Chmod) {
                    let desc = &self.descriptions[self.index(h.handle)?];
                    // A description to write with was admitted where it lies.
                    if request.operation == Op::Chmod
                        && self.overlay.withheld != 0
                        && desc.flags & O_ACCMODE == 0
                    {
                        self.files_path(&desc.object)
                            .map_or(Err(-abi::errno::EROFS), |path| {
                                Place::of(&path).admits(self.overlay.withheld, true)
                            })?;
                    }
                    at = desc.at.clone().filter(|_| request.operation == Op::Chmod);
                    desc.object.clone()
                } else {
                    let follow = !matches!(request.operation, Op::StatAt | Op::StatxAt)
                        || h.flags & 0x100 == 0;
                    let (directory, name) = self.walk(h.directory, request.first, follow)?;
                    match request.operation {
                        Op::ChmodAt => self.admit(&directory, &name, true)?,
                        Op::Access if h.flags & 2 != 0 => self.admit(&directory, &name, true)?,
                        _ => self.admit_asking(&directory, &name)?,
                    }
                    if request.operation == Op::ChmodAt {
                        at = Some(At::new(directory.0.number, &name));
                    }
                    self.component(&directory, &name)?
                };
                let mode = obj.0.mode.load(Ordering::Relaxed);
                if request.operation == Op::Access {
                    if h.flags & !7 != 0 {
                        return Err(-EINVAL);
                    }
                    if (h.flags << 6) & !mode != 0 {
                        return Err(-EACCES);
                    }
                    return Ok(0);
                }
                if matches!(request.operation, Op::Chmod | Op::ChmodAt) {
                    if self.fs.immutable(&obj) {
                        return Err(-EACCES);
                    }
                    if matches!(obj.0.object, Object::Directory { .. }) {
                        self.fs.invalidate_parent_paths();
                    }
                    obj.0.mode.store(h.flags & 0o777, Ordering::Relaxed);
                    self.tell_at(IN_ATTRIB, &obj, at.as_ref());
                    return Ok(0);
                }
                let mut scratch = [0; 128];
                let basic: &mut [u8; 128] = if extended {
                    &mut scratch
                } else {
                    (&mut *out).try_into().map_err(|_| -EINVAL)?
                };
                // Linux aarch64 struct stat, all padding and unused fields zero.
                let (kind, size) = match (&obj.0.special, &obj.0.object) {
                    (SpecialFile::Symlink(target), _) => (0o120000, target.len() as u64),
                    (SpecialFile::Socket, _) => (0o140000, 0),
                    (SpecialFile::Fifo, _) => (0o010000, 0),
                    (_, Object::File { data, .. }) => (0o100000, data.lock().len() as u64),
                    (_, Object::Directory { .. }) => (0o040000, 0),
                };
                let modified = obj.0.modified.load(Ordering::Relaxed);
                let links = obj.link_count();
                let (device, inode) = self.public_identity(&obj);
                basic.fill(0);
                basic[..8].copy_from_slice(&device.to_le_bytes());
                basic[8..16].copy_from_slice(&inode.to_le_bytes());
                basic[16..20].copy_from_slice(&(kind | mode).to_le_bytes());
                basic[20..24].copy_from_slice(&links.to_le_bytes());
                basic[48..56].copy_from_slice(&size.to_le_bytes());
                basic[56..60].copy_from_slice(&4096u32.to_le_bytes());
                basic[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
                basic[88..96].copy_from_slice(&(modified / 1_000_000_000).to_le_bytes());
                basic[96..104].copy_from_slice(&(modified % 1_000_000_000).to_le_bytes());
                if extended {
                    let result = abi::linux_statx::from_stat(basic);
                    out.copy_from_slice(&result);
                    return Ok(result.len() as i64);
                }
                Ok(128)
            }
            // This mount keeps when a file changed, not when it was read.
            Op::SetTimes | Op::SetTimesAt => {
                let [accessed, modified] =
                    abi::linux_workspace::times_decode(request.second).ok_or(-EINVAL)?;
                let (obj, at) = if request.operation == Op::SetTimes {
                    let desc = &self.descriptions[self.index(h.handle)?];
                    if self.overlay.withheld != 0 && desc.flags & O_ACCMODE == 0 {
                        self.files_path(&desc.object)
                            .map_or(Err(-abi::errno::EROFS), |path| {
                                Place::of(&path).admits(self.overlay.withheld, true)
                            })?;
                    }
                    (desc.object.clone(), desc.at.clone())
                } else {
                    let follow = h.flags & 0x100 == 0;
                    let (directory, name) = self.walk(h.directory, request.first, follow)?;
                    self.admit(&directory, &name, true)?;
                    let obj = self.component(&directory, &name)?;
                    (obj, Some(At::new(directory.0.number, &name)))
                };
                if self.fs.immutable(&obj) {
                    return Err(-EACCES);
                }
                match modified {
                    TimeChange::Keep => {}
                    TimeChange::Now => self.fs.modified(&obj),
                    // It holds no time before 1970.
                    TimeChange::At(at) => obj.0.modified.store(at.max(0) as u64, Ordering::Relaxed),
                }
                if let Some(mask) = watch::of_times(accessed, modified) {
                    self.tell_at(mask, &obj, at.as_ref());
                }
                Ok(0)
            }
            Op::List => {
                let i = self.index(h.handle)?;
                let desc = &self.descriptions[i];
                self.fs.directory(&desc.object)?;
                let start = desc.position;
                let mut used = 0;
                let mut next = start;
                let parent = self.fs.parent(&desc.object)?;
                let children = desc.object.children().lock();
                let slots = &children.slots;
                for index in start..2 + slots.len() {
                    let (name, obj) = match index {
                        0 => (b".".as_slice(), &desc.object),
                        1 => (b"..".as_slice(), &parent),
                        n => {
                            let link = &self.fs.links[slots[n - 2]];
                            (link.name.as_slice(), &link.target)
                        }
                    };
                    let kind = if matches!(obj.0.special, SpecialFile::Symlink(_)) {
                        10
                    } else if obj.0.special == SpecialFile::Whiteout {
                        // This name excludes the lower one. Neither is visible.
                        next = index + 1;
                        continue;
                    } else if obj.0.special == SpecialFile::Socket {
                        12
                    } else if obj.0.special == SpecialFile::Fifo {
                        1
                    } else if matches!(&obj.0.object, Object::Directory { .. }) {
                        4
                    } else {
                        8
                    };
                    let mut ino = self.public_identity(obj).1;
                    if desc.object.0.number == super::ROOT
                        && name == b"home"
                        && let Some(home) = self.home_inode
                    {
                        ino = home;
                    }
                    let Some(size) = abi::linux_dirent::write_record(
                        &mut out[used..],
                        name,
                        ino,
                        kind,
                        index + 1,
                    ) else {
                        if used == 0 {
                            return Err(-EINVAL);
                        }
                        break;
                    };
                    next = index + 1;
                    used += size;
                }
                // Only after the complete upper listing. A whiteout suppresses
                // the exact same name just like a visible upper entry. Consult
                // the live table under the same lock, with no fd-local cache.
                if next >= 2 + slots.len()
                    && let Some((view, dir)) = self.boot.zip(desc.lower)
                {
                    use abi::boot_view as boot;
                    let mut k = next.saturating_sub(LOWER_COOKIE) as u32;
                    while let Some(child) = view.nth_child(dir, k) {
                        let name = view.name(child).ok_or(-EIO)?;
                        if children.name_position(&self.fs.links, name).is_err() {
                            let entry = view.entry(child).ok_or(-EIO)?;
                            let kind = match entry.kind {
                                boot::KIND_DIR => 4,
                                boot::KIND_SYMLINK => 10,
                                boot::KIND_SOCKET => 12,
                                _ => 8,
                            };
                            let cookie = LOWER_COOKIE + k as usize + 1;
                            let Some(size) = abi::linux_dirent::write_record(
                                &mut out[used..],
                                name,
                                entry.ino,
                                kind,
                                cookie,
                            ) else {
                                if used == 0 {
                                    return Err(-EINVAL);
                                }
                                break;
                            };
                            used += size;
                        }
                        k += 1;
                        next = LOWER_COOKIE + k as usize;
                    }
                }
                drop(children);
                self.descriptions[i].position = next;
                Ok(used as i64)
            }
            Op::Snapshot => {
                if h.flags != 0 {
                    return Err(-EINVAL);
                }
                self.open(h.directory, request.first, 0, 0, true)
            }
            // The Kernel sends these only for a read-only route.
            Op::Statfs | Op::AccessDescription => Err(-abi::errno::EOPNOTSUPP),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::linux_workspace::{VERSION, WorkspaceRequestHeader};

    fn call(
        fs: &mut WorkspaceMount,
        op: Op,
        handle: u64,
        names: (&[u8], &[u8]),
        input: &[u8],
        out: &mut [u8],
        flags: u32,
    ) -> Result<i64, isize> {
        let header = WorkspaceRequestHeader {
            version: VERSION,
            operation: op as u16,
            subject_pid: fs.identity.root_pid,
            workspace: fs.identity,
            request_id: 12,
            handle,
            offset: if op == Op::Open {
                0o600
            } else if op == Op::Mkdir {
                0o700
            } else {
                0
            },
            flags,
            first_len: names.0.len() as u16,
            second_len: names.1.len() as u16,
            input_len: input.len() as u32,
            output_limit: out.len() as u32,
            directory: 0,
            other_directory: 0,
        };
        let data = [names.0, names.1, input].concat();
        fs.dispatch(header.parse(&data).ok_or(-EINVAL)?, out)
    }

    #[test]
    fn path_handles_keep_the_root_flags_and_the_original_link() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        // The names ring represents the overlay root by its empty suffix.
        assert_eq!(fs.open(0, b"", 0, 0, false), Err(-EINVAL));
        for flags in [O_PATH, O_PATH | O_DIRECTORY] {
            let root = fs.open(0, b"", flags, 0, false).unwrap() as u64;
            assert_eq!(fs.descriptions[fs.index(root).unwrap()].flags, flags);
        }
        let link = b"tmp/link".as_slice();
        let empty = (b"".as_slice(), b"".as_slice());
        fs.overlay_facts(ring::FILES_MODE_NEW_V1);
        call(&mut fs, Op::SymlinkAt, 0, (link, b"left"), b"", &mut [], 0).unwrap();
        fs.overlay_facts(0);
        let held = fs.open(0, link, O_PATH | O_NOFOLLOW, 0, false).unwrap() as u64;
        call(&mut fs, Op::Unlink, 0, (link, b""), b"", &mut [], 0).unwrap();
        fs.overlay_facts(ring::FILES_MODE_NEW_V1);
        call(&mut fs, Op::SymlinkAt, 0, (link, b"right"), b"", &mut [], 0).unwrap();
        fs.overlay_facts(0);
        let mut out = [b'?'; 6];
        assert_eq!(
            call(&mut fs, Op::Readlink, held, empty, b"", &mut out[..2], 0),
            Ok(2)
        );
        assert_eq!(&out, b"le????");
        assert_eq!(
            call(&mut fs, Op::Readlink, held, empty, b"", &mut out, 0),
            Ok(4)
        );
        assert_eq!(&out, b"left??");
        assert_eq!(
            call(&mut fs, Op::ReadlinkAt, 0, (link, b""), b"", &mut out, 0),
            Ok(5)
        );
        assert_eq!(&out, b"right?");
    }

    #[test]
    fn path_descriptions_identify_the_inode_without_opening_its_data() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        let name = (b"note".as_slice(), b"".as_slice());
        let empty = (b"".as_slice(), b"".as_slice());
        // The caller has checked the lower layer before creating this name.
        fs.overlay_facts(ring::FILES_MODE_NEW_V1);
        let writer = call(&mut fs, Op::Open, 0, name, b"", &mut [], O_CREAT | 2).unwrap() as u64;
        fs.overlay_facts(0);
        assert_eq!(
            call(&mut fs, Op::Write, writer, empty, b"abc", &mut [], 0),
            Ok(3)
        );
        for extra in [O_TRUNC, O_CREAT, O_APPEND, 1, 2] {
            assert_eq!(
                call(&mut fs, Op::Open, 0, name, b"", &mut [], O_PATH | extra),
                Err(-EINVAL)
            );
        }
        let path =
            call(&mut fs, Op::Open, 0, name, b"", &mut [], O_PATH | O_CLOEXEC).unwrap() as u64;
        assert_eq!(fs.access_mode(path), Ok(O_PATH));
        let mut guard = [0xa5; 8];
        for op in [
            Op::Read,
            Op::List,
            Op::MapReadSnapshot,
            Op::RecordLockOrigin,
        ] {
            assert_eq!(
                call(&mut fs, op, path, empty, b"", &mut guard, 0),
                Err(-EBADF),
                "{op:?}"
            );
            assert_eq!(guard, [0xa5; 8]);
        }
        for op in [Op::Seek, Op::Sync, Op::Truncate, Op::Chmod] {
            assert_eq!(
                call(&mut fs, op, path, empty, b"", &mut [], 0),
                Err(-EBADF),
                "{op:?}"
            );
        }
        let mut stat = [0; 128];
        assert_eq!(
            call(&mut fs, Op::Stat, path, empty, b"", &mut stat, 0),
            Ok(128)
        );
        assert_eq!(&stat[48..56], &3u64.to_le_bytes());
        assert_eq!(
            call(
                &mut fs,
                Op::Sync,
                path,
                empty,
                b"",
                &mut [],
                abi::linux_workspace::SYNC_ON_CLOSE
            ),
            Ok(0)
        );
        assert_eq!(
            call(&mut fs, Op::Close, path, empty, b"", &mut [], 0),
            Ok(0)
        );
        assert_eq!(fs.access_mode(path), Err(-EBADF));
    }

    #[test]
    fn changed_directories_take_only_the_fixed_table() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut mount = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        let bit = |path: &[u8]| ring::changed_bit_v1(ring::changed_hash_v1(path));
        for i in 0..2 * ring::CHANGED_BITS_V1 {
            let path = format!("/d{i}");
            mount.claim(path.as_bytes());
            let (generation, bits) = mount.changed();
            let set = |bit: usize| bits[bit / 64] & (1 << (bit % 64)) != 0;
            assert!(set(bit(b"/")) || set(bit(path.as_bytes())));
            assert!(generation <= 1 + ring::CHANGED_BITS_V1 as u64);
            mount.claim(format!("{path}/other").as_bytes());
            assert_eq!(mount.changed().0, generation);
        }
    }

    #[test]
    fn copying_a_lower_file_does_not_advance_its_mtime() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut mount = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        mount.fs.clock = Some(|| Ok((90, 123)));
        let path = b"tmp/copied";
        mount.overlay_facts(ring::FILES_MODE_COPY_UP_V1);
        let copy = mount
            .open(0, path, O_CREAT | O_EXCL | 1, 0o600, false)
            .unwrap() as u64;
        mount.overlay_facts(0);
        let write = |m: &mut WorkspaceMount, fd| {
            call(m, Op::Write, fd, (b"", b""), b"new", &mut [], 0).unwrap()
        };
        let mtime = |m: &mut WorkspaceMount| {
            let mut stat = [0; 128];
            call(m, Op::StatAt, 0, (path, b""), b"", &mut stat, 0).unwrap();
            <[u8; 16]>::try_from(&stat[88..104]).unwrap()
        };
        let boot = abi::linux_stat::Stat::new(0o100600, 1, 3, 1).to_le_bytes();
        assert_eq!(mtime(&mut mount), boot[88..104]);
        assert_eq!(write(&mut mount, copy), 3);
        let client = mount.open(0, path, 2, 0, false).unwrap() as u64;
        assert_eq!(mtime(&mut mount), boot[88..104]);
        mount.fs.clock = Some(|| Ok((91, 456)));
        assert_eq!(write(&mut mount, client), 3);
        let changed = mtime(&mut mount);
        assert_eq!(&changed[..8], &91u64.to_le_bytes());
        assert_eq!(&changed[8..], &456u64.to_le_bytes());
        // Copying another chunk must not reset a concurrent client's stamp.
        assert_eq!(write(&mut mount, copy), 3);
        assert_eq!(mtime(&mut mount), changed);
    }

    #[test]
    fn a_program_sets_when_a_file_or_a_directory_changed() {
        use abi::linux_workspace::{TimeChange::*, times_encode};
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut mount = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        mount.fs.clock = Some(|| Ok((90, 123)));
        mount.overlay_facts(ring::FILES_MODE_NEW_V1);
        let (file, dir) = (&b"tmp/f"[..], &b"tmp/d"[..]);
        call(&mut mount, Op::Mkdir, 0, (dir, b""), b"", &mut [], 0).unwrap();
        let fd = mount.open(0, file, O_CREAT | 1, 0o600, false).unwrap() as u64;
        let set = |mount: &mut WorkspaceMount, op, handle, name, times| {
            let names = (name, &times_encode(times)[..]);
            call(mount, op, handle, names, b"", &mut [], 0)
        };
        let changed = |mount: &mut WorkspaceMount, name| {
            let mut stat = [0; 128];
            call(mount, Op::StatAt, 0, (name, b""), b"", &mut stat, 0).unwrap();
            [88, 96].map(|at| u64::from_le_bytes(stat[at..at + 8].try_into().unwrap()))
        };
        for name in [file, dir] {
            let times = [Keep, At(7_000_000_005)];
            assert_eq!(set(&mut mount, Op::SetTimesAt, 0, name, times), Ok(0));
            assert_eq!(changed(&mut mount, name), [7, 5]);
        }
        assert_eq!(set(&mut mount, Op::SetTimes, fd, b"", [Now, Keep]), Ok(0));
        assert_eq!(changed(&mut mount, file), [7, 5]);
        assert_eq!(set(&mut mount, Op::SetTimes, fd, b"", [Keep, Now]), Ok(0));
        assert_eq!(changed(&mut mount, file), [90, 123]);
        assert_eq!(
            set(&mut mount, Op::SetTimesAt, 0, dir, [Now, At(-1)]),
            Ok(0)
        );
        assert_eq!(changed(&mut mount, dir), [0, 0]);
        let none = &b"tmp/none"[..];
        // Not here: whoever asked looks at the image below.
        let absent = set(&mut mount, Op::SetTimesAt, 0, none, [Now, Now]);
        assert_eq!(absent, Err(LOWER));
    }

    #[test]
    fn files_mtime_tracks_the_inode_across_writes_copies_and_aliases() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut mount = WorkspaceMount::files(identity, 32, 1 << 14, 8).unwrap();
        assert!(mount.fs.clock.is_some());
        let tmp = mount.fs.lookup(&mount.fs.root(), b"tmp").unwrap();
        mount.fs.clock = Some(|| Ok((90, 1)));
        let a = mount.fs.create(&tmp, b"a", false).unwrap();
        let b = mount.fs.create(&tmp, b"b", false).unwrap();
        mount.fs.hard_link(&tmp, b"a", &tmp, b"link").unwrap();
        fn read_mtime(mount: &mut WorkspaceMount, name: &[u8]) -> (u64, u64) {
            let mut stat = [0; 128];
            let mut ext = [0; 256];
            let names = (name, b"".as_slice());
            assert_eq!(
                call(mount, Op::StatAt, 0, names, b"", &mut stat, 0),
                Ok(128)
            );
            assert_eq!(
                call(mount, Op::StatxAt, 0, names, b"", &mut ext, 0),
                Ok(256)
            );
            assert_eq!(ext, abi::linux_statx::from_stat(&stat));
            assert_eq!(&ext[112..124], &stat[88..100]);
            (
                u64::from_le_bytes(stat[88..96].try_into().unwrap()),
                u64::from_le_bytes(stat[96..104].try_into().unwrap()),
            )
        }
        assert_eq!(read_mtime(&mut mount, b"tmp/a"), (90, 1));
        mount.fs.clock = Some(|| Ok((91, 8)));
        let writable_empty = call(
            &mut mount,
            Op::Open,
            0,
            (b"tmp/a", b""),
            b"",
            &mut [],
            O_TRUNC | 2,
        )
        .unwrap();
        assert!(writable_empty > 0);
        assert_eq!(read_mtime(&mut mount, b"tmp/link"), (91, 8));
        mount.fs.clock = Some(|| Ok((100, 123_456_789)));
        assert_eq!(mount.fs.write_at(&a, 0, b"data"), Ok(4));
        assert_eq!(read_mtime(&mut mount, b"tmp/link"), (100, 123_456_789));
        mount.fs.clock = Some(|| Ok((101, 9)));
        assert_eq!(mount.fs.write_at(&a, 0, b""), Ok(0));
        // Filling the remaining heap budget leaves a's 16-byte block.
        // A failed extension must not advance the mtime on either name.
        let filler = mount.fs.create(&tmp, b"filler", false).unwrap();
        let free = (1 << 14) - tmp.0.owner.usage.lock().bytes;
        mount.fs.truncate(&filler, free).unwrap();
        assert_eq!(tmp.0.owner.usage.lock().bytes, 1 << 14);
        assert_eq!(mount.fs.write_at(&a, 16, b"x"), Err(-ENOSPC));
        assert_eq!(mount.fs.write_at(&a, 1 << 14, b"x"), Err(-ENOSPC));
        mount.fs.truncate(&filler, 0).unwrap();
        assert_eq!(mount.fs.copy_between(&a, 0, &b, 0, 4), Ok(4));
        assert_eq!(read_mtime(&mut mount, b"tmp/a"), (100, 123_456_789));
        assert_eq!(read_mtime(&mut mount, b"tmp/b"), (101, 9));
        mount.fs.clock = Some(|| Ok((102, 99)));
        mount.fs.truncate(&b, 1).unwrap();
        mount.fs.clock = Some(|| Err(crate::Error::IOError));
        assert_eq!(mount.fs.write_at(&b, 0, b"x"), Ok(1));
        assert_eq!(read_mtime(&mut mount, b"tmp/b"), (102, 99));
        let private = WorkspaceMount::new(identity, 8, 128, 8).unwrap();
        assert!(private.fs.clock.is_none());
    }

    #[test]
    fn a_new_temporary_generation_cannot_reopen_the_previous_profile() {
        let old = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let next = WorkspaceIdentity {
            generation: 32,
            ..old
        };
        let make = |id| WorkspaceMount::new(id, 12, 256, 8).unwrap();
        let mut first = make(old);
        let directory = b"codex-login".as_slice();
        let sentinel = b"codex-login/marker".as_slice();
        call(&mut first, Op::Mkdir, 0, (directory, b""), b"", &mut [], 0).unwrap();
        let fd = call(
            &mut first,
            Op::Open,
            0,
            (sentinel, b""),
            b"",
            &mut [],
            O_CREAT | 2,
        )
        .unwrap();
        assert!(fd > 0);
        drop(first);
        // The same numerical PID and namespace may be reused at a later launch.
        let mut second = make(next);
        assert_eq!(
            call(&mut second, Op::Open, 0, (directory, b""), b"", &mut [], 0),
            Err(-ENOENT)
        );
        call(&mut second, Op::Mkdir, 0, (directory, b""), b"", &mut [], 0).unwrap();
        assert_eq!(
            call(&mut second, Op::Open, 0, (sentinel, b""), b"", &mut [], 0),
            Err(-ENOENT)
        );
    }

    #[test]
    fn pathname_stream_keeps_inode_identity_across_rename_unlink_and_reuse() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::new(identity, 20, 256, 16).unwrap();
        let call_name = |fs: &mut WorkspaceMount, op, name: &[u8], flags| {
            call(fs, op, 0, (name, b""), b"", &mut [], flags)
        };
        let first = call_name(&mut fs, Op::BindSocket, b"socket", 0).unwrap();
        assert!(first > 0);
        assert_eq!(
            call_name(&mut fs, Op::BindSocket, b"socket", 0),
            Err(-EADDRINUSE)
        );
        assert_eq!(
            call_name(&mut fs, Op::ConnectSocket, b"socket", 0),
            Ok(first)
        );
        assert_eq!(call_name(&mut fs, Op::Open, b"socket", 0), Err(-ENXIO));
        assert_eq!(
            call(
                &mut fs,
                Op::Rename,
                0,
                (b"socket", b"moved"),
                b"",
                &mut [],
                0
            ),
            Ok(0)
        );
        assert_eq!(
            call_name(&mut fs, Op::ConnectSocket, b"socket", 0),
            Err(-ENOENT)
        );
        assert_eq!(
            call_name(&mut fs, Op::ConnectSocket, b"moved", 0),
            Ok(first)
        );
        assert_eq!(call_name(&mut fs, Op::ChmodAt, b"moved", 0o400), Ok(0));
        assert_eq!(
            call_name(&mut fs, Op::ConnectSocket, b"moved", 0),
            Err(-EACCES)
        );
        assert_eq!(call_name(&mut fs, Op::Unlink, b"moved", 0), Ok(0));
        let replacement = call_name(&mut fs, Op::BindSocket, b"moved", 0).unwrap();
        assert_ne!(first, replacement);
        assert_eq!(
            call_name(&mut fs, Op::ConnectSocket, b"moved", 0),
            Ok(replacement)
        );
        assert_eq!(call_name(&mut fs, Op::Mkdir, b"d", 0), Ok(0));
        assert_eq!(call_name(&mut fs, Op::ChmodAt, b"d", 0), Ok(0));
        assert_eq!(call_name(&mut fs, Op::BindSocket, b"d/s", 0), Err(-EACCES));
        assert_eq!(call_name(&mut fs, Op::ChmodAt, b"d", 0o500), Ok(0));
        assert_eq!(call_name(&mut fs, Op::BindSocket, b"d/s", 0), Err(-EACCES));
        assert_eq!(
            call_name(&mut fs, Op::BindSocket, b"../outside", 0),
            Err(-EXDEV)
        );
    }

    #[test]
    fn singleton_links_retain_literal_bytes_and_resolve_only_inside_the_private_mount() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::new(identity, 32, 256, 16).unwrap();
        let unnamed = |fs: &mut WorkspaceMount, op, name: &[u8], flags| {
            call(fs, op, 0, (name, b""), b"", &mut [], flags)
        };
        let symlink = |fs: &mut WorkspaceMount, name: &[u8], target: &[u8]| {
            call(fs, Op::SymlinkAt, 0, (name, target), b"", &mut [], 0)
        };
        let root = fs.fs.root();
        fs.fs.create(&root, b"profile", true).unwrap();
        fs.fs.create(&root, b"run", true).unwrap();
        let socket = unnamed(&mut fs, Op::BindSocket, b"run/socket", 0).unwrap();
        assert_eq!(symlink(&mut fs, b"profile/socket", b"../run/socket"), Ok(0));
        assert_eq!(symlink(&mut fs, b"absolute", b"/tmp/profile/socket"), Ok(0));
        assert_eq!(
            unnamed(&mut fs, Op::ConnectSocket, b"absolute", 0),
            Ok(socket)
        );
        assert_eq!(symlink(&mut fs, b"directory", b"run"), Ok(0));
        assert_eq!(
            unnamed(&mut fs, Op::ConnectSocket, b"directory/socket", 0),
            Ok(socket)
        );
        assert_eq!(
            unnamed(&mut fs, Op::BindSocket, b"profile/socket", 0),
            Err(-EADDRINUSE)
        );
        let mut result = [0xff; 4];
        assert_eq!(
            call(
                &mut fs,
                Op::ReadlinkAt,
                0,
                (b"profile/socket", b""),
                b"",
                &mut result,
                0
            ),
            Ok(4)
        );
        assert_eq!(&result, b"../r");
        let mut stat = [0; 128];
        assert_eq!(
            call(
                &mut fs,
                Op::StatAt,
                0,
                (b"absolute", b""),
                b"",
                &mut stat,
                0x100
            ),
            Ok(128)
        );
        assert_eq!(
            u32::from_le_bytes(stat[16..20].try_into().unwrap()),
            0o120777
        );
        assert_eq!(u64::from_le_bytes(stat[48..56].try_into().unwrap()), 19);
        assert_eq!(
            call(
                &mut fs,
                Op::StatAt,
                0,
                (b"absolute", b""),
                b"",
                &mut stat,
                0
            ),
            Ok(128)
        );
        assert_eq!(
            u64::from_le_bytes(stat[8..16].try_into().unwrap()),
            socket as u64
        );
        assert_eq!(symlink(&mut fs, b"dangling", b"created"), Ok(0));
        assert_eq!(
            unnamed(&mut fs, Op::Open, b"dangling", O_CREAT | O_EXCL),
            Err(-EEXIST)
        );
        assert_eq!(
            unnamed(&mut fs, Op::Open, b"dangling", O_NOFOLLOW),
            Err(-ELOOP)
        );
        assert!(unnamed(&mut fs, Op::Open, b"dangling", O_CREAT).unwrap() > 0);
        assert!(fs.fs.lookup(&root, b"created").is_ok());
        assert_eq!(unnamed(&mut fs, Op::ChmodAt, b"created", 0o400), Ok(0));
        assert_eq!(unnamed(&mut fs, Op::Open, b"dangling", 1), Err(-EACCES));
        assert!(unnamed(&mut fs, Op::Open, b"dangling", 0).unwrap() > 0);
        assert_eq!(symlink(&mut fs, b"external", b"/run/wayland-0"), Ok(0));
        assert_eq!(
            unnamed(&mut fs, Op::ConnectSocket, b"external", 0),
            Err(-EXDEV)
        );
        assert_eq!(symlink(&mut fs, b"escape", b"../outside"), Ok(0));
        assert_eq!(unnamed(&mut fs, Op::Open, b"escape", O_CREAT), Err(-EXDEV));
        assert_eq!(symlink(&mut fs, b"loop", b"loop"), Ok(0));
        assert_eq!(unnamed(&mut fs, Op::Open, b"loop", 0), Err(-ELOOP));
        assert_eq!(unnamed(&mut fs, Op::ChmodAt, b"run", 0o600), Ok(0));
        assert_eq!(
            unnamed(&mut fs, Op::ConnectSocket, b"absolute", 0),
            Err(-EACCES)
        );
        assert_eq!(
            unnamed(&mut fs, Op::Unlink, b"directory/socket", 0),
            Err(-EACCES)
        );
        let tiny = WorkspaceIdentity {
            generation: 99,
            ..identity
        };
        let mut limited = WorkspaceMount::new(tiny, 8, 5, 4).unwrap();
        assert_eq!(symlink(&mut limited, b"x", b"123456"), Err(-ENOSPC));
        assert_eq!(symlink(&mut limited, b"x", b"12345"), Ok(0));
        assert_eq!(symlink(&mut limited, b"y", b"123"), Err(-ENOSPC));
        assert_eq!(unnamed(&mut limited, Op::Unlink, b"x", 0), Ok(0));
        assert_eq!(symlink(&mut limited, b"y", b"123"), Ok(0));
    }

    #[test]
    fn record_lock_origin_is_bound_to_an_open_inode_across_unlink() {
        let scope = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 7,
            generation: 3,
        };
        let mut mount = WorkspaceMount::new(scope, 32, 16384, 16).unwrap();
        let mut first = [0; 8];
        let mut alias = [0; 8];
        let a = call(
            &mut mount,
            Op::Open,
            0,
            (b"db", b""),
            &[],
            &mut first,
            O_CREAT | 2,
        )
        .unwrap() as u64;
        let b = call(&mut mount, Op::Open, 0, (b"db", b""), &[], &mut alias, 2).unwrap() as u64;
        assert_ne!(a, b);
        assert_eq!(first, alias);
        assert_ne!(u64::from_le_bytes(first), 0);
        call(&mut mount, Op::Write, a, (b"", b""), b"abc", &mut [], 0).unwrap();
        let mut origin = [0u8; 8];
        for (handle, whence, expected) in [(a, 1, 3), (b, 1, 0), (b, 2, 3), (a, 0, 0)] {
            assert_eq!(
                call(
                    &mut mount,
                    Op::RecordLockOrigin,
                    handle,
                    (b"", b""),
                    &[],
                    &mut origin,
                    whence
                ),
                Ok(8)
            );
            assert_eq!(u64::from_le_bytes(origin), expected);
        }
        call(&mut mount, Op::Unlink, 0, (b"db", b""), &[], &mut [], 0).unwrap();
        let mut replacement = [0; 8];
        call(
            &mut mount,
            Op::Open,
            0,
            (b"db", b""),
            &[],
            &mut replacement,
            O_CREAT | 2,
        )
        .unwrap();
        assert_ne!(first, replacement);
        assert_eq!(
            call(
                &mut mount,
                Op::RecordLockOrigin,
                b,
                (b"", b""),
                &[],
                &mut origin,
                2
            ),
            Ok(8)
        );
        assert_eq!(u64::from_le_bytes(origin), 3);
    }

    #[test]
    fn fifo_descriptions_keep_the_inode_across_unlink_and_never_reopen_the_replacement() {
        use abi::linux_workspace::{VERSION, WorkspaceRequestHeader, fifo_inode};
        let id = WorkspaceIdentity {
            root_pid: 8200,
            fs_namespace: 7,
            generation: 3,
        };
        let mut mount = WorkspaceMount::new(id, 32, 4096, 16).unwrap();
        let make = |m: &mut WorkspaceMount| {
            let header = WorkspaceRequestHeader {
                version: VERSION,
                operation: Op::Mkfifo as u16,
                subject_pid: m.identity.root_pid,
                workspace: m.identity,
                request_id: 1,
                handle: 0,
                directory: 0,
                other_directory: 0,
                offset: 0o600,
                flags: 0,
                first_len: 1,
                second_len: 0,
                input_len: 0,
                output_limit: 0,
            };
            m.dispatch(header.parse(b"j").unwrap(), &mut [])
        };
        assert_eq!(make(&mut mount), Ok(0));
        assert_eq!(make(&mut mount), Err(-EEXIST));
        let open = |m: &mut WorkspaceMount| {
            call(m, Op::Open, 0, (b"j", b""), b"", &mut [], 2).unwrap() as u64
        };
        let a = open(&mut mount);
        let b = open(&mut mount);
        assert_ne!(a, b);
        assert!(fifo_inode(a).is_some());
        assert_eq!(fifo_inode(a), fifo_inode(b));
        call(&mut mount, Op::Unlink, 0, (b"j", b""), b"", &mut [], 0).unwrap();
        make(&mut mount).unwrap();
        let c = open(&mut mount);
        assert_ne!(fifo_inode(a), fifo_inode(c));
        for fd in [a, b, c] {
            call(&mut mount, Op::Close, fd, (b"", b""), b"", &mut [], 0).unwrap();
        }
    }

    #[test]
    fn copy_request_advances_both_descriptions_only_for_bytes_copied() {
        fn copy(
            mount: &mut WorkspaceMount,
            source: u64,
            dest: u64,
            count: u32,
        ) -> Result<i64, isize> {
            let h = WorkspaceRequestHeader {
                version: VERSION,
                operation: Op::CopyRange as u16,
                subject_pid: mount.identity.root_pid,
                workspace: mount.identity,
                request_id: 41,
                handle: source,
                offset: dest,
                flags: count,
                first_len: 0,
                second_len: 0,
                input_len: 0,
                output_limit: 0,
                directory: 0,
                other_directory: 0,
            };
            mount.dispatch(h.parse(&[]).ok_or(-EINVAL)?, &mut [])
        }
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 11,
        };
        let mut m = WorkspaceMount::new(identity, 12, 15, 12).unwrap();
        let a = m.open(0, b"src", O_CREAT | 2, 0o600, false).unwrap() as u64;
        let b = m.open(0, b"dst", O_CREAT | 2, 0o600, false).unwrap() as u64;
        call(&mut m, Op::Write, a, (b"", b""), b"123456789", &mut [], 0).unwrap();
        let rd = m.open(0, b"src", 0, 0, false).unwrap() as u64;
        let bad = m.open(0, b"dst", 1 | O_APPEND, 0, false).unwrap() as u64;
        assert_eq!(copy(&mut m, rd, bad, 9), Err(-EBADF));
        assert_eq!(copy(&mut m, rd, 0, 9), Err(-EINVAL));
        assert_eq!(copy(&mut m, rd, b, u32::MAX), Err(-EINVAL));
        assert_eq!(copy(&mut m, a, b, 9), Ok(0));
        assert_eq!(copy(&mut m, rd, b, 9), Ok(6));
        assert_eq!(copy(&mut m, rd, b, 9), Err(-ENOSPC));
        for fd in [rd, b] {
            assert_eq!(m.descriptions[m.index(fd).unwrap()].position, 6);
        }
        let view = m.open(0, b"dst", 0, 0, false).unwrap() as u64;
        let mut buf = [0; 8];
        assert_eq!(
            call(&mut m, Op::Read, view, (b"", b""), b"", &mut buf, 0),
            Ok(6)
        );
        assert_eq!(&buf[..6], b"123456");
        call(&mut m, Op::Link, 0, (b"src", b"alias"), b"", &mut [], 0).unwrap();
        let alias = m.open(0, b"alias", 2, 0, false).unwrap() as u64;
        let slot = m.index(alias).unwrap();
        m.descriptions[slot].position = 5;
        assert_eq!(copy(&mut m, rd, alias, 3), Err(-EINVAL));
        assert_eq!(m.descriptions[m.index(rd).unwrap()].position, 6);
        assert_eq!(m.descriptions[slot].position, 5);
        m.descriptions[slot].position = 0;
        assert_eq!(copy(&mut m, rd, alias, 3), Ok(3));
        assert_eq!(m.descriptions[slot].position, 3);
        assert_eq!(m.descriptions[m.index(rd).unwrap()].position, 9);
        m.descriptions[slot].position = 0;
        assert_eq!(
            call(&mut m, Op::Read, alias, (b"", b""), b"", &mut buf, 0),
            Ok(8)
        );
        assert_eq!(&buf, b"78945678");
    }

    #[test]
    fn link_request_exposes_both_names_and_the_same_stat_to_ordinary_fds() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 11,
        };
        let mut mount = WorkspaceMount::new(identity, 16, 65536, 5).unwrap();
        let src = mount.open(0, b"hashed", O_CREAT | 2, 0o600, false).unwrap() as u64;
        assert_eq!(
            call(&mut mount, Op::Write, src, (b"", b""), b"ELF", &mut [], 0),
            Ok(3)
        );
        assert_eq!(
            call(
                &mut mount,
                Op::Link,
                0,
                (b"hashed", b"public"),
                b"",
                &mut [],
                0
            ),
            Ok(0)
        );
        assert_eq!(
            call(
                &mut mount,
                Op::Link,
                0,
                (b"hashed", b"public"),
                b"",
                &mut [],
                0
            ),
            Err(-EEXIST)
        );
        assert_eq!(
            call(
                &mut mount,
                Op::Link,
                0,
                (b"hashed", b"bad"),
                b"",
                &mut [],
                1
            ),
            Err(-EINVAL)
        );
        let dst = mount.open(0, b"public", 0, 0, false).unwrap() as u64;
        let mut a = [0; 128];
        let mut b = [0; 128];
        assert_eq!(
            call(&mut mount, Op::Stat, src, (b"", b""), b"", &mut a, 0),
            Ok(128)
        );
        assert_eq!(
            call(&mut mount, Op::Stat, dst, (b"", b""), b"", &mut b, 0),
            Ok(128)
        );
        assert_eq!(a, b);
        assert_eq!(&a[20..24], &2u32.to_le_bytes());
        let mut result = [0; 3];
        assert_eq!(
            call(&mut mount, Op::Read, dst, (b"", b""), b"", &mut result, 0),
            Ok(3)
        );
        assert_eq!(&result, b"ELF");
        call(&mut mount, Op::Unlink, 0, (b"hashed", b""), b"", &mut [], 0).unwrap();
        call(&mut mount, Op::Stat, src, (b"", b""), b"", &mut a, 0).unwrap();
        assert_eq!(&a[20..24], &1u32.to_le_bytes());
    }

    #[test]
    fn parent_cache_rebinds_after_rename_unlink_and_base_change() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 7,
            generation: 9,
        };
        let mut mount = WorkspaceMount::new(identity, 64, 4096, 16).unwrap();
        let root = mount.fs.root();
        let a = mount.fs.create(&root, b"a", true).unwrap();
        let b = mount.fs.create(&root, b"b", true).unwrap();
        let x = mount.fs.create(&a, b"x", true).unwrap();
        let y = mount.fs.create(&b, b"x", true).unwrap();
        let first = mount.fs.create(&x, b"file", false).unwrap();
        let second = mount.fs.create(&y, b"file", false).unwrap();
        let left = mount.open(0, b"a", O_DIRECTORY, 0, false).unwrap() as u64;
        let right = mount.open(0, b"b", O_DIRECTORY, 0, false).unwrap() as u64;
        for _ in 0..2 {
            assert_eq!(
                mount.lookup(left, b"x/file").unwrap().0.number,
                first.0.number
            );
            assert_eq!(
                mount.lookup(right, b"x/file").unwrap().0.number,
                second.0.number
            );
        }
        assert_eq!(
            mount.lookup(0, b"a/x/file").unwrap().0.number,
            first.0.number
        );
        mount
            .fs
            .rename(&root, b"a", &root, b"moved", false)
            .unwrap();
        assert!(matches!(mount.lookup(0,b"a/x/file"),Err(e) if e == -ENOENT));
        assert_eq!(
            mount.lookup(left, b"x/../x/file").unwrap().0.number,
            first.0.number
        );
        assert!(matches!(mount.lookup(0,b"moved/../../x/file"),Err(e) if e == -EXDEV));
        mount.fs.unlink(&x, b"file", false).unwrap();
        assert!(matches!(mount.lookup(0,b"moved/x/file"),Err(e) if e == -ENOENT));
        mount.fs.unlink(&a, b"x", true).unwrap();
        let replacement = mount.fs.create(&a, b"x", true).unwrap();
        let fresh = mount.fs.create(&replacement, b"file", false).unwrap();
        assert_eq!(
            mount.lookup(0, b"moved/x/file").unwrap().0.number,
            fresh.0.number
        );
    }

    #[test]
    fn window_write_preserves_offsets_eof_and_short_writes_at_the_quota() {
        use abi::linux_workspace::{FILE_WRITE_WINDOW, IO_CHUNK};
        let id = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 9,
        };
        let mut fs = WorkspaceMount::new(id, 16, FILE_WRITE_WINDOW + IO_CHUNK, 8).unwrap();
        let writer = fs
            .open(0, b"file", O_CREAT | O_NOCTTY | O_CLOEXEC | 2, 0o600, false)
            .unwrap() as u64;
        let reader = fs.open(0, b"file", 0, 0, false).unwrap() as u64;
        let body: Vec<_> = (0..FILE_WRITE_WINDOW)
            .map(|offset| (offset / IO_CHUNK) as u8)
            .collect();
        let write = |mount: &mut WorkspaceMount| {
            call(mount, Op::Write, writer, (b"", b""), &body, &mut [], 0)
        };
        assert_eq!(write(&mut fs), Ok(FILE_WRITE_WINDOW as i64));
        assert_eq!(write(&mut fs), Ok(IO_CHUNK as i64));
        assert_eq!(write(&mut fs), Err(-ENOSPC));
        // A window-sized pread uses the requested offset and leaves this
        // open description at the start for subsequent page-sized reads.
        let mut window = alloc::vec![0; abi::linux_workspace::FILE_READ_WINDOW];
        assert_eq!(
            call(&mut fs, Op::Read, reader, (b"", b""), b"", &mut window, 1),
            Ok(window.len() as i64)
        );
        assert_eq!(window, body);
        let mut page = [0; IO_CHUNK];
        for expected in body.chunks_exact(IO_CHUNK).chain([&body[..IO_CHUNK]]) {
            assert_eq!(
                call(&mut fs, Op::Read, reader, (b"", b""), b"", &mut page, 0),
                Ok(IO_CHUNK as i64)
            );
            assert_eq!(page.as_slice(), expected);
        }
        assert_eq!(
            call(&mut fs, Op::Read, reader, (b"", b""), b"", &mut page, 0),
            Ok(0)
        );
    }

    #[test]
    fn closing_a_batch_of_sources_acknowledges_all_prior_writes_with_one_flush() {
        use super::super::file::{Page, WorkspaceDevice, WorkspaceVolume};
        use core::sync::atomic::AtomicUsize;
        #[derive(Default)]
        struct Disk {
            writes: AtomicUsize,
            flushes: AtomicUsize,
        }
        impl WorkspaceDevice for Disk {
            fn read(&self, _: u32, _: &mut Page) -> Result<(), isize> {
                unreachable!()
            }
            fn write(&self, _: u32, page: &Page) -> Result<(), isize> {
                assert_eq!(page[0], self.writes.fetch_add(1, Ordering::Relaxed) as u8);
                Ok(())
            }
            fn permits_flush_reuse(&self) -> bool {
                true
            }
            fn flush(&self) -> Result<(), isize> {
                self.flushes.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        }
        for width in [1, 16] {
            let disk = alloc::sync::Arc::new(Disk::default());
            let volume = WorkspaceVolume::new(disk.clone(), 128).unwrap();
            let id = WorkspaceIdentity {
                root_pid: 4103,
                fs_namespace: 7,
                generation: 9,
            };
            let mut mount =
                WorkspaceMount::with_volume(id, 128, 1 << 20, 32, Some(volume)).unwrap();
            for first in (0..96).step_by(width) {
                let mut handles = Vec::new();
                for n in first..first + width {
                    let name = alloc::format!("input-{n}");
                    let token = mount
                        .open(0, name.as_bytes(), O_CREAT | 1, 0o600, false)
                        .unwrap() as u64;
                    assert_eq!(
                        call(
                            &mut mount,
                            Op::Write,
                            token,
                            (b"", b""),
                            &[n as u8],
                            &mut [],
                            0
                        ),
                        Ok(1)
                    );
                    handles.push(token);
                }
                for token in handles {
                    call(
                        &mut mount,
                        Op::Sync,
                        token,
                        (b"", b""),
                        b"",
                        &mut [],
                        abi::linux_workspace::SYNC_ON_CLOSE,
                    )
                    .unwrap();
                    mount.release(token).unwrap();
                }
            }
            assert_eq!(disk.writes.load(Ordering::Relaxed), 96);
            assert_eq!(disk.flushes.load(Ordering::Relaxed), 96 / width);
        }
    }

    #[test]
    fn read_only_close_preserves_candidate_publication_and_explicit_flush_errors() {
        use super::super::file::{Page, WorkspaceDevice, WorkspaceVolume};
        use abi::{linux_workspace::SYNC_ON_CLOSE, storage::workspace_image as image};
        use alloc::sync::Arc;
        use core::sync::atomic::AtomicUsize;

        #[derive(Default)]
        struct Device {
            flushes: AtomicUsize,
            publication: spin::Mutex<Vec<u32>>,
        }
        impl WorkspaceDevice for Device {
            fn read(&self, _: u32, _: &mut Page) -> Result<(), isize> {
                Err(-EIO)
            }
            fn write(&self, _: u32, _: &Page) -> Result<(), isize> {
                Ok(())
            }
            fn flush(&self) -> Result<(), isize> {
                self.flushes.fetch_add(1, Ordering::Relaxed);
                Err(-EIO)
            }
            fn input_bytes(&self) -> usize {
                4096
            }
            fn publish(&self, op: u32, _: u32, _: Option<&Page>) -> Result<(), isize> {
                self.publication.lock().push(op);
                Ok(())
            }
        }
        let device = Arc::new(Device::default());
        let volume = WorkspaceVolume::new(device.clone(), 8).unwrap();
        let id = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 7,
        };
        let mut fs = WorkspaceMount::with_volume(id, 16, 65536, 8, Some(volume)).unwrap();
        let writer = fs.open(0, b"file", O_CREAT | 2, 0o600, false).unwrap() as u64;
        let reader = fs.open(0, b"file", 0, 0, false).unwrap() as u64;
        let creator = fs.open(0, b"new", O_CREAT, 0o600, false).unwrap() as u64;
        let sync = |fs: &mut WorkspaceMount, token, flags| {
            let header = WorkspaceRequestHeader {
                version: VERSION,
                operation: Op::Sync as u16,
                subject_pid: fs.identity.root_pid,
                workspace: fs.identity,
                request_id: 12,
                handle: token,
                flags,
                offset: 0,
                first_len: 0,
                second_len: 0,
                input_len: 0,
                output_limit: 0,
                directory: 0,
                other_directory: 0,
            };
            let mut hint = false;
            let result = header
                .parse(&[])
                .ok_or(-EINVAL)
                .and_then(|request| fs.dispatch_with_reply_hint(request, &mut [], &mut hint));
            (result, hint)
        };
        assert_eq!(sync(&mut fs, reader, SYNC_ON_CLOSE), (Ok(0), false));
        fs.repeat_queries = true;
        assert_eq!(
            sync(&mut fs, reader, SYNC_ON_CLOSE + 1),
            (Err(-EINVAL), false)
        );
        assert_eq!(sync(&mut fs, reader, SYNC_ON_CLOSE), (Ok(0), true));
        assert_eq!(device.flushes.load(Ordering::Relaxed), 0);
        assert_eq!(sync(&mut fs, reader, 0), (Err(-EIO), false));
        assert_eq!(sync(&mut fs, writer, SYNC_ON_CLOSE), (Err(-EIO), false));
        assert_eq!(sync(&mut fs, creator, SYNC_ON_CLOSE), (Err(-EIO), false));
        assert_eq!(device.flushes.load(Ordering::Relaxed), 3);
        call(&mut fs, Op::Write, writer, (b"", b""), b"x", &mut [], 0).unwrap();
        call(
            &mut fs,
            Op::Rename,
            0,
            (b"file", image::OUTPUT_NAME),
            b"",
            &mut [],
            0,
        )
        .unwrap();
        assert_eq!(sync(&mut fs, reader, SYNC_ON_CLOSE), (Ok(0), false));
        assert_eq!(sync(&mut fs, reader, 0), (Ok(0), false));
        assert_eq!(
            device.publication.lock().as_slice(),
            &[image::BEGIN, image::MAP, image::SEAL]
        );
        assert_eq!(device.flushes.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn map_snapshot_uses_the_retained_readable_file_and_keeps_its_position() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 7,
        };
        let mut fs = WorkspaceMount::new(identity, 8, 128, 8).unwrap();
        let writer = call(
            &mut fs,
            Op::Open,
            0,
            (b"file", b""),
            b"",
            &mut [],
            O_CREAT | 1,
        )
        .unwrap() as u64;
        call(
            &mut fs,
            Op::Write,
            writer,
            (b"", b""),
            b"file-data",
            &mut [],
            0,
        )
        .unwrap();
        let reader = call(&mut fs, Op::Open, 0, (b"file", b""), b"", &mut [], 0).unwrap() as u64;
        let mut snapshot = [0; 9];
        assert_eq!(
            call(
                &mut fs,
                Op::MapReadSnapshot,
                writer,
                (b"", b""),
                b"",
                &mut snapshot,
                0
            ),
            Err(-EBADF)
        );
        assert_eq!(
            call(
                &mut fs,
                Op::MapReadSnapshot,
                reader,
                (b"", b""),
                b"",
                &mut [0; 10],
                0
            ),
            Err(-abi::errno::EOPNOTSUPP)
        );
        assert_eq!(
            call(
                &mut fs,
                Op::MapReadSnapshot,
                reader,
                (b"", b""),
                b"",
                &mut snapshot,
                0
            ),
            Ok(9)
        );
        let mut bytes = [0; 4];
        assert_eq!(
            call(&mut fs, Op::Read, reader, (b"", b""), b"", &mut bytes, 0),
            Ok(4)
        );
        assert_eq!(&bytes, b"file");
        call(
            &mut fs,
            Op::Write,
            writer,
            (b"", b""),
            b"changed",
            &mut [],
            1,
        )
        .unwrap();
        assert_eq!(&snapshot, b"file-data");
    }

    #[test]
    fn directory_windows_pack_the_same_entries_offsets_and_eof() {
        let id = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 7,
            generation: 9,
        };
        let mut mount = WorkspaceMount::new(id, 2048, 8 << 20, 16).unwrap();
        let dir = mount
            .fs
            .create(&mount.fs.root.clone(), b"deps", true)
            .unwrap();
        for i in 0..1024 {
            mount
                .fs
                .create(
                    &dir,
                    alloc::format!("libexample-{i:016x}.rmeta").as_bytes(),
                    i % 7 == 0,
                )
                .unwrap();
        }
        let mut expected = None;
        let mut counts = [0; 2];
        for (arm, limit) in [
            abi::linux_workspace::IO_CHUNK,
            abi::linux_workspace::DIRECTORY_READ_WINDOW,
        ]
        .into_iter()
        .enumerate()
        {
            let handle = mount.open(0, b"deps", O_DIRECTORY, 0, false).unwrap() as u64;
            let mut buf = alloc::vec![0xff; limit];
            let mut stream = Vec::new();
            loop {
                let n = call(&mut mount, Op::List, handle, (b"", b""), b"", &mut buf, 0).unwrap()
                    as usize;
                counts[arm] += 1;
                if n == 0 {
                    break;
                }
                stream.extend_from_slice(&buf[..n]);
            }
            mount.release(handle).unwrap();
            if let Some(bytes) = &expected {
                assert_eq!(&stream, bytes);
            } else {
                expected = Some(stream);
            }
        }
        assert_eq!(expected.unwrap().len(), 57_392);
        assert_eq!(counts, [16, 3], "directory reads including EOF");
    }

    #[test]
    fn paged_list_preserves_offsets_and_link_order_after_swap_removal_and_moves() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 9,
        };
        let mut mount = WorkspaceMount::new(identity, 16, 128, 4).unwrap();
        let root = mount.fs.root();
        let left = mount.fs.create(&root, b"left", true).unwrap();
        let right = mount.fs.create(&root, b"right", true).unwrap();
        for (directory, name) in [(&left, b"z"), (&right, b"x"), (&left, b"b"), (&right, b"y")] {
            mount.fs.create(directory, name, false).unwrap();
        }
        fn listed(mount: &mut WorkspaceMount, path: &[u8]) -> Vec<Vec<u8>> {
            let handle = mount.open(0, path, O_DIRECTORY, 0, false).unwrap() as u64;
            let mut names = Vec::new();
            let mut row = [0; 24];
            loop {
                let size = call(mount, Op::List, handle, (b"", b""), b"", &mut row, 0).unwrap();
                if size == 0 {
                    break;
                }
                assert_eq!(size, 24);
                assert_eq!(
                    u64::from_le_bytes(row[8..16].try_into().unwrap()),
                    names.len() as u64 + 1
                );
                let end = row[19..].iter().position(|b| *b == 0).unwrap();
                names.push(row[19..19 + end].to_vec());
            }
            mount.release(handle).unwrap();
            names
        }
        assert_eq!(
            listed(&mut mount, b"left"),
            [b".".as_slice(), b"..", b"z", b"b"]
        );
        // Removing z moves y into z's global slot, ahead of its sibling x.
        mount.fs.unlink(&left, b"z", false).unwrap();
        assert_eq!(
            listed(&mut mount, b"right"),
            [b".".as_slice(), b"..", b"y", b"x"]
        );
        // Replacing y moves b into its slot before reindexing it under right.
        mount.fs.rename(&left, b"b", &right, b"y", false).unwrap();
        assert_eq!(
            listed(&mut mount, b"right"),
            [b".".as_slice(), b"..", b"y", b"x"]
        );
        assert_eq!(listed(&mut mount, b"left"), [b".".as_slice(), b".."]);
    }

    #[test]
    fn detached_directory_rejects_list_getcwd_and_parent_until_its_fd_closes() {
        fn check_detached(mount: &mut WorkspaceMount, handle: &Handle, fd: u64) {
            let mut out = [0; 48];
            for op in [Op::List, Op::Getcwd] {
                assert_eq!(
                    call(mount, op, fd, (b"", b""), b"", &mut out, 0),
                    Err(-ENOENT)
                );
            }
            assert_eq!(mount.fs.parent(handle).err(), Some(-ENOENT));
        }
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 9,
        };
        let mut mount = WorkspaceMount::new(identity, 12, 128, 4).unwrap();
        let root = mount.fs.root();
        let parent = mount.fs.create(&root, b"parent", true).unwrap();
        let child = mount.fs.create(&parent, b"child", true).unwrap();
        let fd = mount
            .open(0, b"parent/child", O_DIRECTORY, 0, false)
            .unwrap() as u64;
        let mut out = [0; 48];
        assert_eq!(
            call(&mut mount, Op::List, fd, (b"", b""), b"", &mut out, 0),
            Ok(48)
        );
        assert_eq!(
            call(&mut mount, Op::List, fd, (b"", b""), b"", &mut out, 0),
            Ok(0)
        );
        mount.fs.unlink(&parent, b"child", true).unwrap();
        check_detached(&mut mount, &child, fd);
        mount.fs.unlink(&root, b"parent", true).unwrap();
        check_detached(&mut mount, &child, fd);
        mount.release(fd).unwrap();

        let replaced = mount.fs.create(&root, b"old", true).unwrap();
        let replacement = mount.fs.create(&root, b"new", true).unwrap();
        let fd = mount.open(0, b"old", O_DIRECTORY, 0, false).unwrap() as u64;
        mount
            .fs
            .rename(&root, b"new", &root, b"old", false)
            .unwrap();
        check_detached(&mut mount, &replaced, fd);
        assert!(alloc::sync::Arc::ptr_eq(
            &mount.fs.parent(&replacement).unwrap().0,
            &root.0
        ));
        mount.release(fd).unwrap();
    }

    #[test]
    fn private_queries_use_the_mount_namespace_and_validate_stat_flags() {
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::new(identity, 8, 128, 8).unwrap();
        let fd = call(&mut fs, Op::Open, 0, (b"f", b""), b"", &mut [], O_CREAT).unwrap() as u64;
        assert_eq!(
            call(&mut fs, Op::ReadlinkAt, 0, (b"f", b""), b"", &mut [], 0),
            Err(-EINVAL)
        );
        assert_eq!(
            call(
                &mut fs,
                Op::ReadlinkAt,
                0,
                (b"missing", b""),
                b"",
                &mut [],
                0
            ),
            Err(-ENOENT)
        );
        assert_eq!(
            call(&mut fs, Op::Statx, fd, (b"", b""), b"", &mut [], 0),
            Err(-ENOSYS)
        );
        assert_eq!(
            call(&mut fs, Op::StatxAt, 0, (b"f", b""), b"", &mut [], 0),
            Err(-ENOSYS)
        );
        let mut stat = [0; 128];
        assert_eq!(
            call(&mut fs, Op::Stat, fd, (b"", b""), b"", &mut stat, 0),
            Ok(128)
        );
        for (op, token, path) in [(Op::Statx, fd, &b""[..]), (Op::StatxAt, 0, &b"f"[..])] {
            let mut ext = [0xaa; abi::linux_statx::BYTES];
            assert_eq!(
                call(&mut fs, op, token, (path, b""), b"", &mut ext, 0),
                Ok(256)
            );
            assert_eq!(ext, abi::linux_statx::from_stat(&stat));
        }
        assert_eq!(
            call(&mut fs, Op::StatAt, 0, (b"f", b""), b"", &mut stat, 2),
            Err(-EINVAL)
        );
        assert_eq!(
            call(&mut fs, Op::Stat, fd, (b"", b""), b"", &mut stat, 2),
            Err(-EINVAL)
        );
    }

    #[test]
    fn private_stat_and_executable_snapshot_follow_the_retained_object() {
        let id = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 31,
        };
        let mut fs = WorkspaceMount::new(id, 12, 128, 10).unwrap();
        let fd = call(
            &mut fs,
            Op::Open,
            0,
            (b"program", b""),
            b"",
            &mut [],
            O_CREAT | 2,
        )
        .unwrap() as u64;
        assert_eq!(
            call(&mut fs, Op::Write, fd, (b"", b""), b"old", &mut [], 0),
            Ok(3)
        );
        assert_eq!(fs.image_bytes(b"program", 3), Err(-EACCES));
        assert_eq!(
            call(&mut fs, Op::Chmod, fd, (b"", b""), b"", &mut [], 0o700),
            Ok(0)
        );
        assert_eq!(fs.image_bytes(b"program", 2), Err(-E2BIG));
        let bytes = fs.image_bytes(b"program", 3).unwrap();
        let mut meta = [0u8; 128];
        assert_eq!(
            call(&mut fs, Op::Stat, fd, (b"", b""), b"", &mut meta, 0),
            Ok(128)
        );
        assert_eq!(u64::from_le_bytes(meta[48..56].try_into().unwrap()), 3);
        assert_eq!(
            u32::from_le_bytes(meta[16..20].try_into().unwrap()),
            0o100700
        );
        assert_eq!(
            call(
                &mut fs,
                Op::Rename,
                0,
                (b"program", b"moved"),
                b"",
                &mut [],
                0
            ),
            Ok(0)
        );
        assert_eq!(fs.image_bytes(b"program", 3), Err(-ENOENT));
        assert_eq!(
            call(&mut fs, Op::Write, fd, (b"", b""), b"new", &mut [], 1),
            Ok(3)
        );
        assert_eq!(fs.image_bytes(b"moved", 3).unwrap(), b"new");
        assert_eq!(bytes, b"old");
        assert_eq!(
            call(&mut fs, Op::Mkdir, 0, (b"dir", b""), b"", &mut [], 0),
            Ok(0)
        );
        assert_eq!(
            call(&mut fs, Op::Chdir, 0, (b"dir", b""), b"", &mut [0; 3], 0),
            Err(-34)
        );
        call(&mut fs, Op::ChmodAt, 0, (b"dir", b""), b"", &mut [], 0o700).unwrap();
        call(&mut fs, Op::Mkdir, 0, (b"dir/src", b""), b"", &mut [], 0).unwrap();
        let mut path = [0; 32];
        let nested = call(&mut fs, Op::Chdir, 0, (b"dir/src", b""), b"", &mut path, 0).unwrap();
        assert_eq!(
            abi::linux_workspace::chdir_path(nested, &path[..13]),
            Some("/tmp/dir/src")
        );
        let dir = call(&mut fs, Op::Chdir, 0, (b"dir", b""), b"", &mut path, 0).unwrap() as u64;
        assert_eq!(&path[..9], b"/tmp/dir\0");
        assert_eq!(
            call(&mut fs, Op::Rename, 0, (b"dir", b"again"), b"", &mut [], 0),
            Ok(0)
        );
        assert_eq!(fs.directory_path(dir).unwrap(), "/tmp/again");
    }

    #[test]
    fn scoped_dispatch_keeps_snapshot_immutable_and_survives_name_reuse() {
        let id = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 17,
            generation: 3,
        };
        let mut fs = WorkspaceMount::new(id, 8, 16, 6).unwrap();
        let fd = call(
            &mut fs,
            Op::Open,
            0,
            (b"source", b""),
            b"",
            &mut [],
            O_CREAT | 2,
        )
        .unwrap() as u64;
        assert_eq!(
            call(&mut fs, Op::Write, fd, (b"", b""), b"old", &mut [], 0),
            Ok(3)
        );
        let pinned =
            call(&mut fs, Op::Snapshot, 0, (b"source", b""), b"", &mut [], 0).unwrap() as u64;
        assert_eq!(
            call(
                &mut fs,
                Op::Rename,
                0,
                (b"source", b"output"),
                b"",
                &mut [],
                0
            ),
            Ok(0)
        );
        assert!(
            matches!(call(&mut fs,Op::Open,0,(b"source",b""),b"",&mut [],0),Err(n) if n==-ENOENT)
        );
        assert_eq!(
            call(&mut fs, Op::Write, fd, (b"", b""), b"new", &mut [], 1),
            Ok(3)
        );
        let mut read = [0u8; 3];
        assert_eq!(
            call(&mut fs, Op::Read, pinned, (b"", b""), b"", &mut read, 0),
            Ok(3)
        );
        assert_eq!(&read, b"old");
        assert_eq!(
            call(&mut fs, Op::Read, fd, (b"", b""), b"", &mut read, 1),
            Ok(3)
        );
        assert_eq!(&read, b"new");
        assert_eq!(
            call(&mut fs, Op::Write, pinned, (b"", b""), b"x", &mut [], 0),
            Err(-EBADF)
        );
        assert_eq!(
            call(&mut fs, Op::Close, pinned, (b"", b""), b"", &mut [], 0),
            Ok(0)
        );
        assert_eq!(
            call(&mut fs, Op::Read, pinned, (b"", b""), b"", &mut read, 1),
            Err(-EBADF)
        );
        assert_eq!(
            call(
                &mut fs,
                Op::Open,
                0,
                (b"../outside", b""),
                b"",
                &mut [],
                O_CREAT | 2
            ),
            Err(-EXDEV)
        );
    }
}
