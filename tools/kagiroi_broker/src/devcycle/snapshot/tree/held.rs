//! Witness checks through descriptors held since the witness's complete read
//! (`NativeSnapshotTreeWitnessV1`). Each pass resolves every recorded name
//! from its held parent directory without following symlinks, requires the
//! exact listed roster and the recorded identity of every node, and reads
//! every current byte through the held descriptor of that same inode. It
//! replaces the per-node path walk (lstat, canonicalize, open, close) of
//! `Binding::scan`, not any of its checks.
use super::{Binding, Node, Witness, compare_file, data, hash, rename_exclusive, workers};
use crate::fsio;
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, OsStr, OsString},
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, RawFd},
        unix::ffi::{OsStrExt, OsStringExt},
        unix::fs::FileExt,
    },
    path::{Path, PathBuf},
};

/// How a held pass treats file contents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    /// Roster and identity of every node only.
    Identity,
    /// Additionally every current byte against the retained bytes.
    Compare,
    /// Additionally the SHA-256 of every current byte against the binding.
    Hash,
}

/// The descriptor budget a phase needs is checked before any is opened:
/// the soft `RLIMIT_NOFILE` (capped by `kern.maxfilesperproc`) minus the
/// descriptors already open. The limit itself is never changed.
pub(crate) fn require_descriptor_budget(needed: usize) -> io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let cap = { limit.rlim_cur }.min(per_process_cap()?);
    let open = fs::read_dir("/dev/fd")?.count() as u64;
    if (needed as u64).saturating_add(open) > cap {
        return Err(data::invalid(
            "snapshot_tree_witness_descriptor_budget_exceeded",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn per_process_cap() -> io::Result<u64> {
    let mut per_process: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let name = c"kern.maxfilesperproc";
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            &mut per_process as *mut libc::c_int as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(per_process.max(0) as u64)
}
#[cfg(not(target_os = "macos"))]
fn per_process_cap() -> io::Result<u64> {
    Ok(u64::MAX)
}

/// One `fstat`/`fstatat` observation. `birth_ns` is filled only for a held
/// descriptor (the name's observation must be the same object as it).
pub(super) struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub uid: u32,
    pub nlink: u64,
    pub size: u64,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
    pub birth_ns: u64,
}
impl Stat {
    fn of(st: &libc::stat) -> Self {
        Self {
            dev: st.st_dev as u64,
            ino: st.st_ino,
            mode: st.st_mode as u32,
            uid: st.st_uid,
            nlink: st.st_nlink as u64,
            size: st.st_size as u64,
            mtime: (st.st_mtime, st.st_mtime_nsec),
            ctime: (st.st_ctime, st.st_ctime_nsec),
            birth_ns: 0,
        }
    }
    fn same_object(&self, other: &Self) -> bool {
        (
            self.dev, self.ino, self.mode, self.uid, self.nlink, self.size, self.mtime, self.ctime,
        ) == (
            other.dev,
            other.ino,
            other.mode,
            other.uid,
            other.nlink,
            other.size,
            other.mtime,
            other.ctime,
        )
    }
}
pub(super) fn stat_at(directory: RawFd, name: &CStr) -> io::Result<Stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(directory, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Stat::of(&st))
}
/// One `fstat` of a held descriptor, with the creation time that
/// `Metadata::created` reports (`st_birthtime`) and the same validation as
/// `super::birth`.
pub(super) fn stat_fd(file: &File) -> io::Result<Stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut stat = Stat::of(&st);
    stat.birth_ns = birth_ns(&st, file)?;
    Ok(stat)
}
#[cfg(target_os = "macos")]
fn birth_ns(st: &libc::stat, _: &File) -> io::Result<u64> {
    let (seconds, nanos) = (st.st_birthtime, st.st_birthtime_nsec);
    if seconds < 0 || !(0..1_000_000_000).contains(&nanos) {
        return Err(data::invalid("snapshot_tree_creation_time_invalid"));
    }
    u64::try_from(seconds as u128 * 1_000_000_000 + nanos as u128)
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| data::invalid("snapshot_tree_creation_time_invalid"))
}
#[cfg(not(target_os = "macos"))]
fn birth_ns(_: &libc::stat, file: &File) -> io::Result<u64> {
    super::birth(&file.metadata()?)
}
/// The names of one held directory, sorted, without "." and "..".
pub(super) fn list(directory: &File) -> io::Result<Vec<OsString>> {
    let duplicate = unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes != b"." && bytes != b".." {
            names.push(OsString::from_vec(bytes.to_vec()));
        }
        if names.len() > super::MAX_NODES {
            break;
        }
    }
    unsafe { libc::closedir(stream) };
    names.sort();
    Ok(names)
}
pub(super) fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| data::invalid("snapshot_tree_node_name_invalid"))
}

/// What a node must look like at every pass, from the signed binding.
#[derive(Clone, Copy)]
struct Expected {
    directory: bool,
    /// The signed mode is the only one a node may have (0700 / 0600).
    signed_mode_valid: bool,
    dev: u64,
    ino: u64,
    uid: u32,
    birth_ns: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl Expected {
    fn of(node: &Node) -> Self {
        match node {
            Node::Directory {
                identity,
                created_unix_ns,
            } => Self {
                directory: true,
                signed_mode_valid: identity.mode == 0o700,
                dev: identity.device,
                ino: identity.inode,
                uid: identity.uid,
                birth_ns: *created_unix_ns,
                size: 0,
                mtime: (0, 0),
                ctime: (0, 0),
            },
            Node::File {
                identity,
                created_unix_ns,
                byte_len,
                mtime,
                ctime,
                ..
            } => Self {
                directory: false,
                signed_mode_valid: identity.mode == 0o600,
                dev: identity.device,
                ino: identity.inode,
                uid: identity.uid,
                birth_ns: *created_unix_ns,
                size: *byte_len,
                mtime: *mtime,
                ctime: *ctime,
            },
        }
    }
    /// The checks of the signed node against one held observation: kind and
    /// exact mode, inode, owner (also the effective uid), creation time and,
    /// for a file, one link, length, mtime and ctime.
    fn matches(&self, current: &Stat, euid: u32) -> bool {
        let kind = if self.directory {
            current.mode & libc::S_IFMT as u32 == libc::S_IFDIR as u32
                && current.mode & 0o7777 == 0o700
        } else {
            current.mode & libc::S_IFMT as u32 == libc::S_IFREG as u32
                && current.mode & 0o7777 == 0o600
                && current.nlink == 1
                && current.size == self.size
                && current.mtime == self.mtime
                && current.ctime == self.ctime
        };
        kind && self.signed_mode_valid
            && (self.dev, self.ino, self.uid) == (current.dev, current.ino, current.uid)
            && self.birth_ns == current.birth_ns
            && current.uid == euid
    }
}
/// One child name of a held directory and the node it must name.
struct Probe {
    name: CString,
    handle: usize,
    expected: Expected,
}
/// One directory node: its exact sorted roster and a probe per child.
struct DirectoryLayout {
    handle: usize,
    names: Vec<OsString>,
    probes: Vec<Probe>,
}
/// The pass order of a witness, precomputed once from the signed binding:
/// handles are indexed in roster order, so a pass never looks a path up.
pub(super) struct Layout {
    root: usize,
    root_expected: Expected,
    directories: Vec<DirectoryLayout>,
}
/// Index of every node in roster (binding) order.
pub(super) fn indices(binding: &Binding) -> BTreeMap<&Path, usize> {
    binding
        .nodes
        .keys()
        .enumerate()
        .map(|(index, relative)| (relative.as_path(), index))
        .collect()
}
pub(super) fn layout(binding: &Binding) -> io::Result<Layout> {
    let index = indices(binding);
    let mut children: BTreeMap<&Path, Vec<&Path>> = binding
        .nodes
        .iter()
        .filter(|(_, node)| matches!(node, Node::Directory { .. }))
        .map(|(relative, _)| (relative.as_path(), Vec::new()))
        .collect();
    for relative in binding.nodes.keys() {
        if let Some(parent) = relative.parent()
            && let Some(list) = children.get_mut(parent)
        {
            list.push(relative.as_path());
        }
    }
    let mut directories = Vec::with_capacity(children.len());
    for (relative, mut members) in children {
        members.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        let mut names = Vec::with_capacity(members.len());
        let mut probes = Vec::with_capacity(members.len());
        for child in members {
            let name = child
                .file_name()
                .ok_or_else(|| data::invalid("snapshot_tree_node_name_invalid"))?;
            names.push(name.to_os_string());
            probes.push(Probe {
                name: c_name(name)?,
                handle: index[child],
                expected: Expected::of(&binding.nodes[child]),
            });
        }
        directories.push(DirectoryLayout {
            handle: index[relative],
            names,
            probes,
        });
    }
    let root = *index
        .get(Path::new(""))
        .ok_or_else(|| data::invalid("snapshot_tree_original_binding_mismatch"))?;
    Ok(Layout {
        root,
        root_expected: Expected::of(&binding.nodes[Path::new("")]),
        directories,
    })
}

impl Witness {
    /// Root path, roster and identity of every node, by name from each held
    /// parent. Returns the observation for the closing comparison.
    fn identity_pass(&self, root: &Path) -> io::Result<Vec<Stat>> {
        if root.parent() != Some(self.binding.parent.path.as_path())
            || !self.binding.parent.unchanged(false)
        {
            return Err(data::invalid("snapshot_tree_witness_changed"));
        }
        data::Directory::private(root)?;
        let euid = unsafe { libc::geteuid() };
        let changed = || data::invalid("snapshot_tree_witness_changed");
        let root_stat = {
            let metadata = fs::symlink_metadata(root)?;
            let held = stat_fd(&self.handles[self.layout.root])?;
            use std::os::unix::fs::MetadataExt;
            let named = Stat {
                dev: metadata.dev(),
                ino: metadata.ino(),
                mode: metadata.mode(),
                uid: metadata.uid(),
                nlink: metadata.nlink(),
                size: metadata.size(),
                mtime: (metadata.mtime(), metadata.mtime_nsec()),
                ctime: (metadata.ctime(), metadata.ctime_nsec()),
                birth_ns: held.birth_ns,
            };
            if metadata.file_type().is_symlink()
                || !named.same_object(&held)
                || !self.layout.root_expected.matches(&held, euid)
            {
                return Err(changed());
            }
            held
        };
        let mut observed = Vec::with_capacity(self.handles.len());
        observed.push(root_stat);
        for directory in &self.layout.directories {
            let held_directory = &self.handles[directory.handle];
            if list(held_directory)? != directory.names {
                return Err(changed());
            }
            for probe in &directory.probes {
                let named = stat_at(held_directory.as_raw_fd(), &probe.name)?;
                let held = stat_fd(&self.handles[probe.handle])?;
                if !named.same_object(&held) || !probe.expected.matches(&held, euid) {
                    return Err(changed());
                }
                observed.push(held);
            }
        }
        Ok(observed)
    }
    /// One complete held pass. An identity pass observes the roster and
    /// every identity once. A content pass reads every file between two
    /// identity passes that must observe the same objects with the same
    /// metadata (nothing changed while the contents were read).
    pub(super) fn held_pass(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
        pass: Pass,
    ) -> io::Result<()> {
        fence()?;
        if pass == Pass::Identity {
            self.identity_pass(root)?;
            return fence();
        }
        let before = self.identity_pass(root)?;
        fence()?;
        match pass {
            Pass::Identity => unreachable!("an identity pass returned above"),
            Pass::Compare => self.compare_files()?,
            Pass::Hash => self.hash_files()?,
        }
        fence()?;
        let after = self.identity_pass(root)?;
        if before.len() != after.len()
            || before
                .iter()
                .zip(&after)
                .any(|(a, b)| !a.same_object(b) || a.birth_ns != b.birth_ns)
        {
            return Err(data::invalid("snapshot_tree_changed_during_read"));
        }
        fence()
    }
    fn files(&self) -> Vec<(&PathBuf, &File, &Vec<u8>)> {
        self.files
            .iter()
            .map(|file| (&file.relative, &self.handles[file.handle], &file.bytes))
            .collect()
    }
    /// Every current byte of every held file against the retained bytes.
    /// The identity passes that `held_pass` runs before and after this read
    /// observe every held descriptor's metadata (length, mtime, ctime,
    /// creation time) and require it unchanged, so no per-file bracket is
    /// repeated here.
    fn compare_files(&self) -> io::Result<()> {
        for_each_parallel(self.files(), |(_, file, kept)| compare_file(file, kept))
    }
    fn hash_files(&self) -> io::Result<()> {
        let check = |relative: &Path, file: &File| -> io::Result<()> {
            let Some(Node::File {
                digest, byte_len, ..
            }) = self.binding.nodes.get(relative)
            else {
                return Err(data::invalid("snapshot_tree_witness_node_not_file"));
            };
            let before = stat_fd(file)?;
            let mut sha = hash::Hasher::new()?;
            let mut buffer = vec![0; (*byte_len as usize).clamp(1, 1 << 20)];
            let mut offset = 0u64;
            loop {
                let n = file.read_at(&mut buffer, offset)?;
                if n == 0 {
                    break;
                }
                offset += n as u64;
                if offset > *byte_len {
                    return Err(data::invalid("snapshot_tree_file_grew"));
                }
                sha.update(&buffer[..n])?;
            }
            if offset != *byte_len
                || format!("sha256:{}", hex::encode(sha.finalize()?)) != *digest
                || !before.same_object(&stat_fd(file)?)
            {
                return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
            }
            Ok(())
        };
        for_each_parallel(self.files(), |(relative, file, _)| check(relative, file))
    }
    /// The no-replace move with a complete SHA-256 of every current byte
    /// before and after the rename (§6.9), through the held descriptors.
    pub(crate) fn move_guarded(
        &self,
        from: &Path,
        to: &Path,
        read_fence: &mut impl FnMut() -> io::Result<()>,
        effect_fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if from == to
            || to.parent() != Some(self.binding.parent.path.as_path())
            || fsio::lexists(to)
        {
            return Err(data::invalid("snapshot_tree_destination_invalid"));
        }
        self.held_pass(from, read_fence, Pass::Hash)?;
        effect_fence()?;
        if !self.binding.parent.unchanged(false) {
            return Err(data::invalid("snapshot_tree_parent_changed_before_rename"));
        }
        rename_exclusive(from, to)?;
        fsio::fsync_dir(&self.binding.parent.path)?;
        effect_fence()?;
        self.held_pass(to, read_fence, Pass::Hash)?;
        effect_fence()
    }
    /// Every descriptor this witness holds, for close-on-exec checks.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn held_descriptors(&self) -> Vec<RawFd> {
        self.handles.iter().map(|f| f.as_raw_fd()).collect()
    }
}

/// Run `check` over `items` on at most four scoped workers.
pub(crate) fn for_each_parallel<T: Send + Copy>(
    items: Vec<T>,
    check: impl Fn(T) -> io::Result<()> + Sync,
) -> io::Result<()> {
    let count = workers(items.len());
    if count <= 1 {
        return items.into_iter().try_for_each(&check);
    }
    let mut groups: Vec<Vec<T>> = (0..count).map(|_| Vec::new()).collect();
    for (index, item) in items.into_iter().enumerate() {
        groups[index % count].push(item);
    }
    std::thread::scope(|scope| {
        let check = &check;
        let handles = groups
            .into_iter()
            .map(|group| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || group.into_iter().try_for_each(check))
            })
            .collect::<io::Result<Vec<_>>>()?;
        for handle in handles {
            handle
                .join()
                .map_err(|_| data::invalid("snapshot_tree_witness_worker_failed"))??;
        }
        Ok(())
    })
}
