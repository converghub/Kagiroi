//! The descriptor table holds the native object and its retirement obligations.
use super::descriptor_retirement;
use super::descriptor_table::{
    DescriptorTable, DetachedBatch, DetachedEntry, TableEntry, Transfer,
};
use crate::arch::aarch64::fido_device::Handle;
use crate::cap::credentials::Credentials;
use crate::cap::user_domain::NamespaceDescription;
use crate::ipc::bell::End;
use crate::ipc::{bell, channel as object};
use crate::memory::shared_object::SharedObject;
use crate::storage::boot_files::{FsNode, FsNodeData, FsNodeKind};
use crate::storage::byte_range_lock::{FILE_LOCKS, File};
use crate::storage::read_only_description::{
    Directory as PublicDirectory, Entries, File as PublicFile,
};
use crate::storage::service_file::{MappedDescription, ServiceFile};
use crate::sync::Mutex;
use alloc::{
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const O_CLOEXEC: u32 = abi::proc_self::O_CLOEXEC;
static NEXT_FD_RESOURCE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn pipe_signal_waiter(waiter: u32) {
    crate::sched::waitset::signal_and_publish(waiter);
}

pub(crate) fn pipe_signal_waiters(waiters: Vec<u32>) {
    descriptor_retirement::dispatch_waiters(waiters, pipe_signal_waiter);
}

/// Sender at enqueue time, in the outer ID coordinate system. Queued records
/// survive an exit, setresuid, unshare, or reuse of a numeric process slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScmSender {
    pub pids: super::pid_domain::Numbers,
    pub pid_namespace: u32,
    pub uid: u32,
    pub gid: u32,
}

/// The sender a stamp names: its process as namespaces see it, its uid and
/// gid, and the Kernel's own number of its group (which a reserved native
/// reader sees).
#[derive(Clone, Debug)]
pub(crate) struct Stamp {
    pub(crate) sender: ScmSender,
    pub(crate) tgid: u32,
}

pub(crate) type Channel = object::Channel<FdEntry, Stamp>;

/// The table of names (stage U-3).
pub(crate) static NAMES: Mutex<object::Names<FdEntry, Stamp>> = Mutex::new(object::Names::new());

pub(crate) fn channel_end(entry: &FdEntry) -> Option<(&Arc<Channel>, End)> {
    match &entry.kind {
        FdKind::Channel { channel, end } => Some((channel, *end)),
        _ => None,
    }
}
pub(crate) fn release_end(channel: &Channel, end: End) -> Vec<u32> {
    object::Names::release_end(&NAMES, channel, end, channel_end, |entry| {
        pipe_note_fd_table_remove(&entry.kind)
    })
}

pub(crate) type ShmObject = SharedObject<MappedDescription>;

#[derive(Clone, Debug)]
pub(crate) enum FdKind {
    #[cfg(target_arch = "aarch64")]
    FidoRaw {
        handle: Arc<Handle>,
    },
    #[cfg(target_arch = "aarch64")]
    PublicFile {
        file: PublicFile,
    },
    #[cfg(target_arch = "aarch64")]
    PublicDirectory {
        directory: PublicDirectory,
    },
    #[cfg(target_arch = "aarch64")]
    UserMapping {
        description: Arc<NamespaceDescription>,
    },
    Workspace {
        file: Arc<ServiceFile>,
    },
    // A private mount barrier. The retained object can never be used as a dirfd.
    WorkspaceSync {
        file: Arc<ServiceFile>,
    },
    EphemeralPrivateFile {
        path: String,
        generation: u64,
        consumer_tgid: u32,
        len: usize,
    },
    /// One end of a bell pair (stage 4c-1, `bell.rs`): no bytes, only rings.
    Bell {
        bell: Arc<Mutex<bell::Bell>>,
        end: bell::End,
    },
    /// One end of a channel (stage U-0, `channel.rs`): bytes and rights.
    Channel {
        channel: Arc<Channel>,
        end: bell::End,
    },
    Shm {
        obj: Arc<Mutex<ShmObject>>,
    },
    PidFd {
        target_pid: u32,
    },
}

// Every table entry of a bell or channel end is counted here: insertion (open,
// dup, fork's copy, SCM_RIGHTS receipt) and removal (close, replacement, exec
// close-on-exec, the table's end). The last removal of an end returns the
// threads to wake: a channel's waiting other side, a bell end's enrolled
// peer.
pub(crate) fn pipe_note_fd_table_insert(kind: &FdKind) {
    match kind {
        FdKind::Bell { bell, end } => bell.lock().retain(*end),
        FdKind::Channel { channel, end } => channel.retain(*end),
        _ => {}
    }
}

fn pipe_note_fd_table_remove(kind: &FdKind) -> Vec<u32> {
    match kind {
        FdKind::Bell { bell, end } => bell.lock().release(*end),
        FdKind::Channel { channel, end } => release_end(channel, *end),
        _ => Vec::new(),
    }
}

/// A duplicate, a transferred handle and a copied table keep this identity.
/// A fresh open gets a new state even if the underlying object is identical.
#[derive(Debug)]
pub(crate) struct OpenState {
    /// Only present in a retained observation descriptor. The source
    /// state follows duplicate numbers, transferred handles and copied
    /// tables. Clones of the observer must never prolong that lifetime.
    observed: Option<Weak<OpenState>>,
    status: AtomicU32,
    pub(crate) position: crate::storage::read_cursor::ReadCursor,
}

#[derive(Clone, Debug)]
pub(crate) struct FdEntry {
    pub(crate) kind: FdKind,
    /// Immutable access bits and the per-slot exec mark.
    pub(crate) flags: u32,
    pub(crate) shared: Arc<OpenState>,
    /// Only the two original companion entries have this link. Neither
    /// should prolong the public description or follow its number on reuse.
    member_of: Option<Weak<OpenState>>,
    /// Queue metadata, consumed before the receiver publishes this entry.
    pub(crate) transfer: Transfer,
    /// Private inputs use their generation-bound commit path.
    pub(crate) offset: usize,
    pub(crate) resource_id: u64,
}

impl FdEntry {
    /// Test the immutable right on the held object. Device and channel
    /// words have their own encodings and are not filesystem open flags.
    pub(crate) fn name_only(&self) -> bool {
        self.flags & abi::boot_view::O_PATH != 0
            && matches!(
                &self.kind,
                FdKind::PublicFile { .. }
                    | FdKind::PublicDirectory { .. }
                    | FdKind::Workspace { .. }
            )
    }

    pub(crate) fn word(&self) -> u32 {
        self.flags | self.shared.status.load(Ordering::Acquire)
    }

    pub(crate) fn set_word(&self, bits: u32) {
        self.shared
            .status
            .store(abi::linux_descriptor::set_word(0, bits), Ordering::Release);
    }

    pub(crate) fn fresh(kind: FdKind, flags: u32) -> Self {
        Self {
            kind,
            flags: flags & !abi::linux_descriptor::WRITABLE,
            shared: Arc::new(OpenState {
                observed: None,
                status: AtomicU32::new(flags & abi::linux_descriptor::WRITABLE),
                position: crate::storage::read_cursor::ReadCursor::new(),
            }),
            member_of: None,
            transfer: Transfer::Single,
            offset: 0,
            resource_id: 0,
        }
    }

    /// Split only this new companion's state while its table is still
    /// locked. Keeping a bell endpoint for enrollment must not keep an
    /// application description alive. A weak reference follows identity
    /// even when the same public number is immediately reused.
    pub(crate) fn observe_source(&mut self) {
        self.shared = Arc::new(OpenState {
            observed: Some(Arc::downgrade(&self.shared)),
            status: AtomicU32::new(self.shared.status.load(Ordering::Acquire)),
            position: crate::storage::read_cursor::ReadCursor::new(),
        });
    }

    /// Includes a handle retained in transit. A transient reference may
    /// delay a negative reply, but after zero the source cannot reappear.
    pub(crate) fn source_live(&self) -> Option<bool> {
        self.shared
            .observed
            .as_ref()
            .map(|source| source.strong_count() != 0)
    }

    pub(crate) fn private_member(&self) -> bool {
        self.member_of.is_some() || self.shared.observed.is_some()
    }

    /// Exact original triple, including the storage identity. Merely
    /// possessing three descriptors of the right kinds is insufficient.
    pub(crate) fn native_group(reader: &Self, writer: &Self, storage: &Self) -> bool {
        let source = Arc::downgrade(&reader.shared);
        let linked = |member: &Self| {
            member
                .member_of
                .as_ref()
                .is_some_and(|link| Weak::ptr_eq(link, &source))
        };
        !reader.private_member()
            && linked(writer)
            && linked(storage)
            && matches!(
                (&reader.kind, &writer.kind, &storage.kind),
                (FdKind::Bell { bell: a, end: End::First },
                 FdKind::Bell { bell: b, end: End::Second },
                 FdKind::Shm { .. }) if Arc::ptr_eq(a, b)
            )
    }

    fn directory(&self) -> Option<&PublicDirectory> {
        match &self.kind {
            FdKind::PublicDirectory { directory } => Some(directory),
            _ => None,
        }
    }

    /// Bind an exact live PID before entering the caller's table. A later
    /// wait or signal reads the retained identity, never a pathname.
    pub(crate) fn process_reference(target_pid: u32) -> Result<Self, isize> {
        if crate::proc::PROC_TABLE.lock().get_opt(target_pid).is_none() {
            return Err(-abi::errno::ESRCH);
        }
        Ok(Self::fresh(FdKind::PidFd { target_pid }, O_CLOEXEC))
    }

    /// Preserve the exact publication identity for every later read.
    pub(crate) fn private_input(
        path: String,
        generation: u64,
        consumer_tgid: u32,
        len: usize,
        flags: u32,
    ) -> Self {
        Self::fresh(
            FdKind::EphemeralPrivateFile {
                path,
                generation,
                consumer_tgid,
                len,
            },
            flags,
        )
    }

    /// Set ownership before publishing the first reference to a memory object.
    pub(crate) fn memory_file(
        name: String,
        allow_sealing: bool,
        owner: Option<Credentials>,
        flags: u32,
    ) -> Self {
        let mut object = ShmObject::new(name, allow_sealing);
        if let Some(ids) = owner {
            object.set_owner((ids.uid.effective, ids.gid.effective));
        }
        let obj = Arc::new(Mutex::new(object));
        Self::fresh(FdKind::Shm { obj }, flags)
    }
}

pub(crate) type DetachedFdEntryV1 = DetachedEntry<FdEntry>;
pub(crate) type DetachedFdBatchV1 = DetachedBatch<FdEntry>;

/// A process's table of native descriptions. Lock order:
/// PROC_STATE, then a table, then an endpoint's own lock (bell, channel,
/// FIFO). A table is locked only with PROC_STATE held, so the PROC_STATE
/// guard freezes every table, and nothing under a table's lock touches user
/// memory or waits.
pub(crate) type FdTable = DescriptorTable<FdEntry, 3>;
pub(crate) type SharedFdTable = Arc<Mutex<FdTable>>;

pub(crate) fn shared_fd_table(table: FdTable) -> SharedFdTable {
    Arc::new(Mutex::new(table))
}

impl TableEntry for FdEntry {
    fn bind_companion(&mut self, source: &Self) {
        self.member_of = Some(Arc::downgrade(&source.shared));
    }
    fn marked(&self) -> bool {
        self.flags & O_CLOEXEC != 0
    }
    fn set_marked(&mut self, mark: bool) {
        self.flags = if mark {
            self.flags | O_CLOEXEC
        } else {
            self.flags & !O_CLOEXEC
        };
    }
    fn held(&mut self) {
        if self.resource_id == 0 {
            self.resource_id = next_fd_resource_id();
        }
        pipe_note_fd_table_insert(&self.kind);
    }
    fn released(&self) -> Vec<u32> {
        pipe_note_fd_table_remove(&self.kind)
    }
    fn wake(threads: Vec<u32>) {
        pipe_signal_waiters(threads);
    }
}

impl FdTable {
    pub(crate) fn held_directory(&self, fd: i32) -> Option<&PublicFile> {
        self.get(fd)?.directory().map(|directory| &directory.file)
    }

    /// Pin both the description and its identity before releasing the
    /// table. Listing and cursor commit can then copy outside the lock.
    pub(crate) fn capture_directory(&self, fd: i32) -> Result<(u64, PublicDirectory), isize> {
        let entry = self.get(fd).ok_or(-abi::errno::EBADF)?;
        if entry.name_only() {
            return Err(-abi::errno::EBADF);
        }
        let directory = entry.directory().ok_or(-abi::errno::ENOTDIR)?;
        Ok((entry.resource_id, directory.clone()))
    }

    pub(crate) fn holds_path_root(&self, fd: i32) -> bool {
        self.get(fd)
            .filter(|entry| entry.flags & abi::boot_view::O_PATH != 0)
            .and_then(FdEntry::directory)
            .is_some_and(|directory| !directory.file.content && directory.file.path == "/")
    }

    pub(crate) fn pinned_description(&self, fd: i32) -> Result<&PublicFile, isize> {
        let entry = self.get(fd).ok_or(-abi::errno::EBADF)?;
        pinned_file(&entry.kind).ok_or(-abi::errno::EACCES)
    }

    /// Select a single description in the locked table. The position is
    /// shared even if another table now holds an alias of this entry.
    pub(crate) fn seek(
        &mut self,
        fd: i32,
        operation: abi::linux_descriptor::Seek,
    ) -> Result<isize, isize> {
        use abi::linux_descriptor::Seek;
        let entry = self.get_mut(fd).ok_or(-abi::errno::EBADF)?;
        if entry.name_only() {
            return Err(-abi::errno::EBADF);
        }
        let cursor = match pinned_file(&entry.kind) {
            Some(file) => Some(file.position.as_ref()),
            None if matches!(&entry.kind, FdKind::Shm { .. }) => Some(&entry.shared.position),
            None => None,
        };
        match (operation, cursor) {
            (Seek::Set(position), Some(cursor)) => Ok(cursor.seek(position) as isize),
            (Seek::Current(delta), Some(cursor)) => cursor.shift(delta),
            (Seek::Set(position), None) => {
                Ok(core::mem::replace(&mut entry.offset, position) as isize)
            }
            (Seek::Current(delta), None) => {
                crate::storage::read_cursor::shift_locked(&mut entry.offset, delta)
            }
        }
    }

    pub(crate) fn alloc(&mut self, entry: FdEntry) -> i32 {
        self.insert_next(entry)
            .map_or(-abi::errno::EMFILE as i32, |publication| publication.number)
    }

    pub(crate) fn held_process(&self, fd: i32) -> Result<u32, isize> {
        match &self.get(fd).ok_or(-abi::errno::EBADF)?.kind {
            FdKind::PidFd { target_pid } => Ok(*target_pid),
            _ => Err(-abi::errno::EBADF),
        }
    }

    /// Derive a fresh reading cursor, never a copy of the object's bytes
    /// or its writer's rights. The entry cannot be replaced between lookup
    /// and publication. A caller's refusal applies only to a held object.
    pub(crate) fn reopen_memory(
        &mut self,
        fd: i32,
        subject: Credentials,
        mark: Result<bool, isize>,
    ) -> Result<isize, isize> {
        let entry = self.get(fd).ok_or(-abi::errno::ENOENT)?;
        let FdKind::Shm { obj } = &entry.kind else {
            return Err(-abi::errno::ENOENT);
        };
        let mark = mark?;
        if !abi::linux_descriptor::readable(entry.flags) || !obj.lock().accessible_memfd(subject) {
            return Err(-abi::errno::EACCES);
        }
        let kind = FdKind::Shm { obj: obj.clone() };
        let flags = if mark { O_CLOEXEC } else { 0 };
        Ok(self.alloc(FdEntry::fresh(kind, flags)) as isize)
    }

    /// Retain only an endpoint of the held stream, for a caller in `domain`.
    /// The table pins the entry from lookup to insertion. The endpoint still
    /// enforces any later narrowing. A new entry acquires its hold only on
    /// successful publication.
    pub(crate) fn reopen_stream(
        &mut self,
        fd: i32,
        request: abi::proc_self::StreamV1,
        domain: u64,
    ) -> Result<isize, isize> {
        let refused = -abi::errno::EOPNOTSUPP;
        if self.is_companion(fd) {
            return Err(refused);
        }
        let entry = self.get(fd).ok_or(-abi::errno::ENOENT)?;
        let (channel, end) = channel_end(entry).ok_or(refused)?;
        channel.byte_stream(end).ok_or(refused)?;
        if channel.is_named(end) || channel.is_named(end.peer()) {
            return Err(refused);
        }
        let end = channel
            .reopened(end, domain, |receives, sends| {
                request.serves(entry.flags, receives, sends)
            })
            .ok_or(-abi::errno::EACCES)?;
        let kind = FdKind::Channel {
            channel: channel.clone(),
            end,
        };
        Ok(self.alloc(FdEntry::fresh(kind, request.word())) as isize)
    }

    /// The table pins this exact object and its access mode through the
    /// seal check and mutation. A query does not require write permission.
    pub(crate) fn memory_seals(
        &self,
        fd: i32,
        subject: Credentials,
        add: Option<u32>,
    ) -> Result<isize, isize> {
        let entry = self.get(fd).ok_or(-abi::errno::EBADF)?;
        if add.is_some() && !abi::linux_descriptor::writable(entry.flags) {
            return Err(-abi::errno::EBADF);
        }
        let FdKind::Shm { obj } = &entry.kind else {
            return Err(-abi::errno::EINVAL);
        };
        let mut object = obj.lock();
        if !object.accessible_memfd(subject) {
            return Err(-abi::errno::EINVAL);
        }
        match add {
            Some(seals) => object.add_seals(seals).map(|()| 0),
            None => Ok(object.seals() as isize),
        }
    }

    /// Advance the table revision only on a real change to this entry.
    pub(crate) fn edit_flags(
        &mut self,
        fd: i32,
        edit: impl FnOnce(&mut FdEntry) -> isize,
    ) -> Result<isize, isize> {
        let entry = self.get_mut(fd).ok_or(-abi::errno::EBADF)?;
        let before = entry.word();
        let result = edit(entry);
        if entry.word() != before {
            self.mark_changed();
        }
        Ok(result)
    }

    /// The copy forms (`abi::linux_descriptor`) of entry `fd`.
    pub(crate) fn copy_form(
        &mut self,
        fd: i32,
        floor: Option<i32>,
        mark: bool,
    ) -> Result<isize, isize> {
        self.get(fd).ok_or(-abi::errno::EBADF)?;
        if self.is_companion(fd) {
            return Err(-abi::errno::EBADF);
        }
        if floor.is_some_and(|n| !self.allows_number(n)) {
            return Err(-abi::errno::EINVAL);
        }
        let number = self
            .copy_lowest(fd, floor, mark)
            .ok_or(-abi::errno::EMFILE)?;
        Ok(number as isize)
    }
}

pub(crate) fn next_fd_resource_id() -> u64 {
    loop {
        let id = NEXT_FD_RESOURCE_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}
#[cfg(target_arch = "aarch64")]
pub(crate) fn image_replacement_finish_descriptor_closes(entries: Vec<FdEntry>) {
    // Consume entries in order. All selected canonical/mirror entries were
    // moved here without Arc clones.
    for entry in entries {
        match entry.kind {
            kind @ (FdKind::Bell { .. } | FdKind::Channel { .. }) => {
                pipe_signal_waiters(pipe_note_fd_table_remove(&kind));
            }
            // Other kinds release ownership in the FdTable::take contract.
            _ => {}
        }
    }
}

/// The immutable bytes of the public boot file `pid` holds open as `fd`, for
/// a MapFd span of its own image (DESIGN-EXEC-1210): a readable descriptor
/// of a boot-archive file that is not set-id and not bytes the caller's
/// libOS installed itself. The descriptor is the authority; no name is
/// resolved. EBADF: no such descriptor; EACCES: not such a file.
pub(crate) fn own_image_file_source(
    table: &SharedFdTable,
    fd: i32,
) -> Result<&'static [u8], isize> {
    let fds = table.lock();
    let entry = fds.get(fd).ok_or(-abi::errno::EBADF)?;
    let FdKind::PublicFile { file } = &entry.kind else {
        return Err(-abi::errno::EACCES);
    };
    if entry.name_only()
        || file.content
        || entry.flags & abi::linux_descriptor::ACCESS == 1
        || file.node.mode & 0o6000 != 0
    {
        return Err(-abi::errno::EACCES);
    }
    Ok(file.node.archive_file()?.bytes)
}

/// Install a path-only root after the caller has checked its grant.
/// It carries no listing and cannot be mistaken for a caller's own label.
pub(crate) fn install_path_root(
    install: impl FnOnce(FdEntry) -> i32,
    root: FsNode,
    flags: u32,
) -> Result<isize, isize> {
    if root.kind != FsNodeKind::Dir {
        return Err(-abi::errno::ENOTDIR);
    }
    if flags & abi::boot_view::O_PATH == 0 {
        return Err(-abi::errno::EINVAL);
    }
    install_description(
        install,
        String::from("/"),
        root,
        Some(Arc::default()),
        flags,
        false,
    )
}

/// A node of the boot filesystem opened by a process with unchanged
/// credentials (stage 5c): the same read-only handles, over every node of
/// the boot filesystem (an archive extent or a node the Kernel made, owned
/// by 0/0). The Kernel checks the opener's effective ids against the node's
/// owner; a directory lists the names present when it is opened.
pub(crate) fn install_node(
    mut install: impl FnMut(FdEntry) -> i32,
    path: String,
    node: FsNode,
    flags: u32,
    euid: u32,
    egid: u32,
) -> Result<isize, isize> {
    const O_PATH: u32 = 0x20_0000;
    let (owner, group) = match node.data {
        FsNodeData::InitramfsRange { uid, gid, .. } => (uid, gid),
        FsNodeData::Inline(_) | FsNodeData::Builtin(_) => (0, 0),
    };
    let directory = node.kind == FsNodeKind::Dir;
    if flags & O_PATH == 0 && !abi::boot_view::owner_allows(node.mode, owner, group, euid, egid, 4)
    {
        return Err(-abi::errno::EACCES);
    }
    let entries = directory.then(|| {
        if flags & O_PATH != 0 {
            return Arc::default();
        }
        PublicDirectory::snapshot(
            &crate::storage::boot_namespace::FS.lock().nodes,
            &path,
            |_| true,
        )
    });
    install_description(&mut install, path, node, entries, flags, false)
}

pub(crate) fn install_readonly(
    mut install: impl FnMut(FdEntry) -> i32,
    path: String,
    node: FsNode,
    flags: u32,
) -> Result<isize, isize> {
    let directory = match node.kind {
        FsNodeKind::File => None,
        FsNodeKind::Dir if node.mode & 5 == 5 => Some(directory_snapshot(&path, &node)?),
        FsNodeKind::Dir => return Err(-abi::errno::EACCES),
        _ => return Err(-abi::errno::EINVAL),
    };
    if node.mode & 4 == 0 {
        return Err(-abi::errno::EACCES);
    }
    install_description(&mut install, path, node, directory, flags, false)
}

/// A read-only descriptor over bytes the caller's libOS supplied (stage
/// 5d-1): a file of `node`'s bytes, or a directory listing `entries`. The
/// label and the bytes are the caller's own and stay uninterpreted.
pub(crate) fn install_content(
    mut install: impl FnMut(FdEntry) -> i32,
    label: String,
    node: FsNode,
    entries: Option<Vec<(String, FsNodeKind)>>,
    flags: u32,
) -> Result<isize, isize> {
    install_description(
        &mut install,
        label,
        node,
        entries.map(Arc::from),
        flags,
        true,
    )
}

fn directory_snapshot(path: &str, node: &FsNode) -> Result<Entries, isize> {
    PublicDirectory::archive_snapshot(&crate::storage::boot_namespace::FS.lock().nodes, path, node)
}

fn install_description(
    install: impl FnOnce(FdEntry) -> i32,
    path: String,
    node: FsNode,
    entries: Option<Entries>,
    flags: u32,
    content: bool,
) -> Result<isize, isize> {
    let file = PublicFile::new(path, node, content);
    let kind = match entries {
        Some(entries) => FdKind::PublicDirectory {
            directory: PublicDirectory::new(file, entries),
        },
        None => FdKind::PublicFile { file },
    };
    let fd = install(FdEntry::fresh(kind, flags)) as isize;
    if fd < 0 { Err(fd) } else { Ok(fd) }
}

pub(crate) fn pinned_file(kind: &FdKind) -> Option<&PublicFile> {
    match kind {
        FdKind::PublicFile { file } => Some(file),
        FdKind::PublicDirectory { directory } => Some(&directory.file),
        _ => None,
    }
}

/// Identity, base and access are resolved together from a retained
/// description. A byte stream has no cursor or file length: queued bytes
/// and capacity have no bearing on its range coordinates. The endpoint
/// rights, never the caller-supplied flags word, constrain new claims.
fn range_binding(entry: &FdEntry, selector: u8) -> Option<(File, u64, bool, bool)> {
    if entry.name_only() {
        return None;
    }
    match &entry.kind {
        #[cfg(target_arch = "aarch64")]
        FdKind::PublicFile { file } if !file.content => Some((
            File::Kernel(abi::boot_view::path_inode(file.path.as_bytes())),
            match selector {
                0 => 0,
                1 => file.position.get() as u64,
                _ => file.node.data.len() as u64,
            },
            abi::linux_descriptor::readable(entry.flags),
            abi::linux_descriptor::writable(entry.flags),
        )),
        FdKind::Channel { channel, end } => channel
            .byte_stream(*end)
            .map(|(id, read, write)| (File::Channel(id), 0, read, write)),
        // A workspace description's locks are its server's (stage 5c-4).
        _ => None,
    }
}

pub(crate) fn release_file_locks(owner: u32, entry: &FdEntry) {
    if let Some((key, ..)) = range_binding(entry, 0) {
        FILE_LOCKS.lock().close(key, owner);
    }
}

/// A close and replacement both detach under the table lock, release
/// the owner's file locks after it, and leave notifications to the caller.
fn retire_one(owner: u32, detached: DetachedFdEntryV1) -> DetachedFdEntryV1 {
    release_file_locks(owner, detached.entry());
    detached
}

pub(crate) fn close_if(
    table: &SharedFdTable,
    owner: u32,
    fd: i32,
    allowed: impl FnOnce(&FdKind) -> bool,
) -> Option<DetachedFdEntryV1> {
    let detached = table.lock().take_if(fd, |entry| allowed(&entry.kind))?;
    Some(retire_one(owner, detached))
}

pub(crate) fn replace_with_copy(
    table: &SharedFdTable,
    owner: u32,
    fd: i32,
    number: i32,
    mark: bool,
) -> Result<Option<DetachedFdEntryV1>, isize> {
    let replaced = table
        .lock()
        .copy_onto(fd, number, mark)
        .map_err(|()| -abi::errno::EBADF)?;
    Ok(replaced.map(|entry| retire_one(owner, DetachedFdEntryV1::new(entry))))
}

pub(crate) fn close_range(
    table: &SharedFdTable,
    owner: u32,
    first_fd: i32,
    last_fd: i32,
    mark: bool,
) -> Result<DetachedFdBatchV1, isize> {
    let mut entries = Vec::new();
    let mut fds = table.lock();
    if mark {
        let changed = fds.mark_range(first_fd, last_fd);
        return Ok(DetachedFdBatchV1 { changed, entries });
    }
    // Each removed owner remains in this batch until the caller drops the
    // registry lock and finishes the notifications.
    fds.remove_range(first_fd, last_fd, &mut entries, DetachedFdEntryV1::new)
        .map_err(|()| -abi::errno::ENOMEM)?;
    drop(fds);
    for detached in &entries {
        release_file_locks(owner, detached.entry());
    }
    Ok(DetachedFdBatchV1 {
        changed: entries.len(),
        entries,
    })
}

pub(crate) struct CloseMarked {
    selected: Vec<(i32, u64)>,
    revision_after: Option<u64>,
    detached: Vec<FdEntry>,
}

impl CloseMarked {
    pub(crate) fn prepare(fds: &SharedFdTable) -> Result<Self, isize> {
        let table = fds.lock();
        let marked = table.entries().filter(|(_, entry)| entry.marked()).count();
        let mut selected = Vec::new();
        selected
            .try_reserve_exact(marked)
            .map_err(|_| -abi::errno::ENOMEM)?;
        selected.extend(
            table
                .entries()
                .filter(|(_, entry)| entry.marked())
                .map(|(&fd, entry)| (fd, entry.resource_id)),
        );
        let revision_after = if selected.is_empty() {
            None
        } else if table.revision() == 0 {
            return Err(-abi::errno::EBUSY);
        } else {
            Some(
                table
                    .revision()
                    .checked_add(selected.len() as u64)
                    .ok_or(-abi::errno::EBUSY)?,
            )
        };
        drop(table);
        let mut detached = Vec::new();
        detached
            .try_reserve_exact(selected.len())
            .map_err(|_| -abi::errno::ENOMEM)?;
        Ok(Self {
            selected,
            revision_after,
            detached,
        })
    }

    pub(crate) fn commit(&mut self, fds: &SharedFdTable, owner: u32) -> Vec<FdEntry> {
        let mut table = fds.lock();
        if let Some(revision) = self.revision_after {
            table.detach_prepared(&self.selected, revision, &mut self.detached, |entry| {
                entry.resource_id
            });
        }
        // A new image chooses its own floor, even when no mark was set.
        table.restore_floor();
        drop(table);
        // The selector committed. Release only the entries actually
        // detached, before another operation can publish a new claim.
        for entry in &self.detached {
            release_file_locks(owner, entry);
        }
        core::mem::take(&mut self.detached)
    }
}

impl<R, G> super::task_resources::Task<R, G> {
    /// Only the retained description identifies the file, its current offset
    /// and the rights it was opened with. The calling group owns the lock.
    pub(crate) fn claim_range(
        &self,
        pid: u32,
        number: i32,
        raw: &mut [u8; abi::proc_self::RANGE_BYTES_V1],
    ) -> Result<bool, isize> {
        let fds = self.fds.lock();
        let entry = fds.get(number).ok_or(-abi::errno::EBADF)?;
        let (key, base, read, write) =
            range_binding(entry, raw[1]).ok_or(-abi::errno::EOPNOTSUPP)?;
        FILE_LOCKS
            .lock()
            .apply(key, self.leader(pid), base, read, write, raw)
    }
}
