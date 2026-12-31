//! Bounded records of the current native execution.
use super::pid_domain::Membership;
use super::pid_domain_active::committed;
use super::resident_descriptors::{FdEntry, FdKind, OpenState, ShmObject, pinned_file};
use super::resident_task::{TASKS, with_fds};
use super::{call_filter_active, call_judgment::Use, directory_context};
use crate::cap::credential_custody;
use crate::cap::credentials::Credentials;
use crate::log::console_input;
use crate::memory::bounded_user_text::read_user_cstr;
use crate::memory::io_copy;
use crate::storage::boot_files::{FsNode, FsNodeData, FsNodeKind};
use crate::storage::private_input::linux_compat_ephemeral_private_file_open_v1;
use crate::storage::read_cursor::ReadCursor;
use crate::storage::{boot_open, workspace_runtime};
use crate::sync::Mutex;
use abi::proc_self as wire;
use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};

const NR: usize = abi::syscall::SYS_EXO_PROC_SELF_V1;

/// Report a page of fixed-size records after taking all resource snapshots.
pub(crate) fn write_records<const SIZE: usize>(
    output: u64,
    room: usize,
    records: impl Iterator<Item = [u8; SIZE]>,
) -> Result<isize, isize> {
    let mut bytes = Vec::new();
    let capacity = room.checked_mul(SIZE).ok_or(-abi::errno::EINVAL)?;
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| -abi::errno::ENOMEM)?;
    for record in records.take(room) {
        bytes.extend_from_slice(&record);
    }
    io_copy::write_current(NR, output, &bytes)?;
    Ok((bytes.len() / SIZE) as isize)
}

pub(crate) fn regions(from: u64, output: u64, capacity: u64) -> Result<isize, isize> {
    let room = record_room(capacity, wire::REGION_RECORD_BYTES_V1);
    let regions = crate::memory::proc_mem::current_user_regions().map_err(|errno| -errno)?;
    write_records(
        output,
        room,
        regions
            .iter()
            .filter(|region| region.end > from)
            .map(|region| {
                wire::RegionRecordV1 {
                    start: region.start,
                    end: region.end,
                    prot: region.prot,
                    flags: region.flags,
                    offset: region.file_offset,
                }
                .to_bytes()
            }),
    )
}

#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub(crate) tgid: u32,
    pub(crate) ppid: u32,
    /// What the group's libOS declared for others' views of it (674
    /// `OP_PUBLISH_V1`), never read here.
    pub(crate) declaration: Option<Arc<Vec<u8>>>,
    /// These bytes have no handle semantics. Peers only see declaration.
    pub(crate) outgoing: Option<Arc<Vec<u8>>>,
    pub(crate) arrived: Option<Arc<Vec<u8>>>,
}

impl Image {
    pub(crate) fn new(pid: u32) -> Self {
        Self {
            tgid: pid,
            ppid: 1,
            declaration: None,
            outgoing: None,
            arrived: None,
        }
    }
}

/// Raw protected facts about a committed execution. Names and Linux
/// layouts are supplied by the libOS.
pub(crate) trait TaskView {
    fn view_image(&self) -> &Image;
    fn view_group(&self) -> u32;
    fn view_domain(&self) -> &Membership;
    fn view_credentials(&self) -> Credentials;
}

/// Whole records of `size` bytes that fit in `capacity` bytes, at most
/// `MAX_RECORDS_V1`.
pub(crate) fn record_room(capacity: u64, size: usize) -> usize {
    usize::try_from(capacity / size as u64)
        .unwrap_or(usize::MAX)
        .min(wire::MAX_RECORDS_V1)
}

fn class_of(kind: &FdKind) -> u16 {
    match kind {
        FdKind::PublicFile { file } if file.content => wire::CLASS_CONTENT_FILE,
        FdKind::PublicDirectory { directory } if directory.file.content => wire::CLASS_CONTENT_DIR,
        FdKind::PublicFile { .. } | FdKind::EphemeralPrivateFile { .. } => wire::CLASS_FILE,
        FdKind::PublicDirectory { .. } => wire::CLASS_DIR,
        FdKind::Shm { .. } => wire::CLASS_MEMFD,
        FdKind::FidoRaw { .. } => wire::CLASS_CHAR,
        FdKind::PidFd { .. } => wire::CLASS_PIDFD,
        FdKind::Bell { .. } => wire::CLASS_BELL,
        FdKind::Channel { .. } => wire::CLASS_CHANNEL,
        FdKind::Workspace { .. } | FdKind::WorkspaceSync { .. } => wire::CLASS_WORKSPACE,
        FdKind::UserMapping { .. } => wire::CLASS_OTHER,
    }
}

/// Keep only the objects needed after unlocking. In particular, an
/// installed file may contain a megabyte of inline bytes and a directory
/// may have many entries. Neither payload is part of a descriptor record.
enum Deferred {
    None,
    Cursor(Arc<ReadCursor>),
    Memory(Arc<Mutex<ShmObject>>, Arc<OpenState>),
    Private(String, u64, u32, usize),
}

fn snapshot(number: i32, entry: &FdEntry) -> (wire::FdRecordV1, Deferred) {
    let mut record = wire::FdRecordV1 {
        number,
        class: class_of(&entry.kind),
        flags: entry.word(),
        position: entry.offset as u64,
        ..Default::default()
    };
    let deferred = if let Some(file) = pinned_file(&entry.kind) {
        let facts = crate::storage::boot_index_view::attributes(&file.node);
        record.mode = if facts.mode == 0 { 0o755 } else { facts.mode };
        record.uid = facts.uid;
        record.gid = facts.gid;
        record.inode = abi::boot_view::path_inode(file.path.as_bytes());
        if matches!(entry.kind, FdKind::PublicFile { .. }) {
            record.size = facts.size;
        }
        Deferred::Cursor(Arc::clone(&file.position))
    } else {
        match &entry.kind {
            FdKind::Shm { obj } => Deferred::Memory(Arc::clone(obj), Arc::clone(&entry.shared)),
            FdKind::EphemeralPrivateFile {
                path,
                generation,
                consumer_tgid,
                len,
            } => {
                record.mode = 0o600;
                record.size = *len as u64;
                Deferred::Private(path.clone(), *generation, *consumer_tgid, *len)
            }
            FdKind::Channel { channel, .. } => {
                record.inode = channel.number;
                Deferred::None
            }
            FdKind::Workspace { .. } => {
                record.state = wire::FD_STATE_STALE_V1;
                Deferred::None
            }
            _ => Deferred::None,
        }
    };
    (record, deferred)
}

fn fds(pid: u32, first: u64, out: u64, capacity: u64) -> Result<isize, isize> {
    let room = record_room(capacity, wire::FD_RECORD_BYTES_V1);
    let first = i32::try_from(first).map_err(|_| -abi::errno::EINVAL)?;
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(room)
        .map_err(|_| -abi::errno::ENOMEM)?;
    with_fds(pid, |table| {
        entries.extend(
            table
                .starting_at(first)
                .take(room)
                .map(|(&n, entry)| snapshot(n, entry)),
        );
    });
    // Cursor, object and private publication checks run outside the table
    // guard. No descriptor number is looked up again after a possible reuse.
    let records = entries.into_iter().map(|(mut record, deferred)| {
        match deferred {
            Deferred::Cursor(cursor) => record.position = cursor.get() as u64,
            Deferred::Memory(obj, state) => {
                record.position = state.position.get() as u64;
                record.size = obj.lock().len() as u64;
            }
            Deferred::Private(path, generation, owner, len) => {
                let current = linux_compat_ephemeral_private_file_open_v1(pid, &path);
                if !current.is_ok_and(|value| value == (generation, owner, len)) {
                    record.state = wire::FD_STATE_STALE_V1;
                }
            }
            Deferred::None => {}
        }
        record.to_bytes()
    });
    write_records(out, room, records)
}

/// Return the whole bounded length even for a class-only probe. Retain
/// only the requested prefix, or the memory object whose name we still
/// need to read after releasing the descriptor table.
fn fd_name(pid: u32, number: u64, out: u64, size: u64) -> Result<isize, isize> {
    let number = i32::try_from(number).map_err(|_| -abi::errno::EBADF)?;
    let mut bytes = Vec::new();
    let mut prefix = |name: &str| -> Result<usize, isize> {
        let length = name.len().min(wire::MAX_NAME_BYTES_V1);
        let copied = length.min(usize::try_from(size).unwrap_or(usize::MAX));
        bytes
            .try_reserve_exact(copied)
            .map_err(|_| -abi::errno::ENOMEM)?;
        bytes.extend_from_slice(&name.as_bytes()[..copied]);
        Ok(length)
    };
    let mut memory = None;
    let (class, mut length) = with_fds(pid, |table| {
        let entry = table.get(number).ok_or(-abi::errno::EBADF)?;
        let len = match &entry.kind {
            FdKind::EphemeralPrivateFile { path, .. } => prefix(path)?,
            FdKind::Shm { obj } => {
                memory = Some(Arc::clone(obj));
                0
            }
            kind => pinned_file(kind).map_or(Ok(0), |file| prefix(&file.path))?,
        };
        Ok::<_, isize>((class_of(&entry.kind), len))
    })?;
    if let Some(memory) = memory {
        length = prefix(memory.lock().name())?;
    }
    if !bytes.is_empty() {
        io_copy::write_current(NR, out, &bytes)?;
    }
    Ok(wire::join_fd_name(class, length))
}

pub(crate) struct Peer {
    task: u32,
    record: wire::PeerRecordV1,
    declaration: Option<Arc<Vec<u8>>>,
}

pub(crate) fn capture_peer<T: TaskView>(
    states: &BTreeMap<u32, T>,
    view: (u64, u32, bool),
    number: u32,
) -> Result<Peer, isize> {
    let (scope, own, restricted) = view;
    let (&task, target) = states
        .iter()
        .find(|(tid, s)| {
            number != 0 && s.view_domain().task_numbers(**tid).visible(scope) == number
        })
        .ok_or(-abi::errno::ENOENT)?;
    let group = if target.view_image().tgid == 0 {
        task
    } else {
        target.view_image().tgid
    };
    if !wire::peer_visible(restricted, own, group, number) {
        return Err(-abi::errno::ENOENT);
    }
    let leader = states.get(&group).unwrap_or(target);
    let parent = leader.view_image().ppid;
    let declaration = leader.view_image().declaration.clone();
    let record = wire::PeerRecordV1 {
        number,
        group: leader.view_domain().group_numbers(group).visible(scope),
        parent: states
            .get(&parent)
            .map_or(if scope == 0 { parent } else { 0 }, |p| {
                p.view_domain().group_numbers(parent).visible(scope)
            }),
        threads: states
            .values()
            .filter(|s| s.view_image().tgid == group)
            .count() as u32,
        state: 0,
        uid: leader.view_credentials().uid.real,
        gid: leader.view_credentials().gid.real,
        declaration_len: declaration.as_ref().map_or(0, |d| d.len() as u32),
    };
    Ok(Peer {
        task,
        record,
        declaration,
    })
}

pub(crate) fn write_peer(peer: Peer, what: u64, out: u64, size: u64) -> Result<isize, isize> {
    let Peer {
        task,
        mut record,
        declaration,
    } = peer;
    if !committed(task) {
        return Err(-abi::errno::ENOENT);
    }
    if crate::sched::waitset::is_blocked(task) {
        record.state = wire::PEER_STATE_WAITING_V1;
    }
    let record = record.to_bytes();
    let bytes: &[u8] = match what {
        wire::PEER_RECORD_V1 => &record,
        wire::PEER_DECLARATION_V1 => declaration.as_deref().map_or(&[], |d| d),
        _ => return Err(-abi::errno::EINVAL),
    };
    let copied = bytes.len().min(usize::try_from(size).unwrap_or(usize::MAX));
    if what == wire::PEER_RECORD_V1 && copied < bytes.len() {
        return Err(-abi::errno::EINVAL);
    }
    if copied != 0 {
        io_copy::write_current(NR, out, &bytes[..copied])?;
    }
    Ok(bytes.len() as isize)
}

pub(crate) fn capture_peers<T: TaskView>(
    states: &BTreeMap<u32, T>,
    view: (u64, u32, bool),
    first: u64,
) -> Result<Vec<(u32, u32)>, isize> {
    let (scope, own, restricted) = view;
    let first = u32::try_from(first).unwrap_or(u32::MAX);
    let mut groups = Vec::new();
    groups
        .try_reserve(states.len())
        .map_err(|_| -abi::errno::ENOMEM)?;
    for (&tid, state) in states.iter() {
        let number = state.view_domain().group_numbers(tid).visible(scope);
        if state.view_image().tgid == tid
            && number >= first
            && wire::peer_visible(restricted, own, tid, number)
        {
            groups.push((number, tid));
        }
    }
    Ok(groups)
}

pub(crate) fn write_peers(
    mut groups: Vec<(u32, u32)>,
    out: u64,
    size: u64,
) -> Result<isize, isize> {
    let room = record_room(size, 4);
    groups.retain(|&(_, tid)| committed(tid));
    groups.sort_unstable();
    let bytes: Vec<u8> = groups
        .iter()
        .take(room)
        .flat_map(|(number, _)| number.to_le_bytes())
        .collect();
    io_copy::write_current(NR, out, &bytes)?;
    Ok((bytes.len() / 4) as isize)
}

pub(crate) fn capture_declaration(src: u64, len: u64) -> Result<Arc<Vec<u8>>, isize> {
    let len = usize::try_from(len)
        .ok()
        .filter(|len| *len <= wire::MAX_DECLARATION_V1)
        .ok_or(-abi::errno::E2BIG)?;
    Arc::try_new(io_copy::capture_input(NR, src, len)?).map_err(|_| -abi::errno::ENOMEM)
}

/// Capture and validate every byte before publishing a read-only descriptor.
fn install(
    pid: u32,
    src: u64,
    len: u64,
    label: u64,
    flags: u64,
    mode: u64,
) -> Result<isize, isize> {
    if !wire::install_flags_ok(flags) || !wire::install_mode_ok(mode) {
        return Err(-abi::errno::EINVAL);
    }
    let len = usize::try_from(len)
        .ok()
        .filter(|len| *len <= wire::MAX_INSTALL_BYTES_V1)
        .ok_or(-abi::errno::E2BIG)?;
    let label = read_user_cstr(label, wire::MAX_LABEL_BYTES_V1 + 1)?;
    if !wire::label_ok(label.as_bytes()) {
        return Err(-abi::errno::EINVAL);
    }
    let bytes = io_copy::capture_input(NR, src, len)?;
    let directory = mode & wire::INSTALL_MODE_DIRECTORY_V1 != 0;
    let entries = if directory {
        let entries = wire::decode_entries(&bytes).ok_or(-abi::errno::EINVAL)?;
        let mut list = Vec::new();
        for (kind, name) in entries {
            let name = core::str::from_utf8(name).map_err(|_| -abi::errno::EINVAL)?;
            let kind = match kind {
                wire::DT_DIR => FsNodeKind::Dir,
                wire::DT_LNK => FsNodeKind::Symlink,
                _ => FsNodeKind::File,
            };
            list.try_reserve(1).map_err(|_| -abi::errno::ENOMEM)?;
            list.push((String::from(name), kind));
        }
        Some(list)
    } else if flags & u64::from(wire::O_DIRECTORY) != 0 {
        return Err(-abi::errno::ENOTDIR);
    } else {
        None
    };
    let node = FsNode {
        kind: if directory {
            FsNodeKind::Dir
        } else {
            FsNodeKind::File
        },
        data: FsNodeData::Inline(if directory { Vec::new() } else { bytes }),
        mode: (mode & wire::INSTALL_MODE_PERMISSIONS_V1) as u32,
    };

    boot_open::install_content(pid, label, node, entries, flags as u32)
}

use super::task_resources::{Registry, Task};

impl<R, G> Registry<R, G> {
    /// Only the enrolled caller can become the leader of its own group or session.
    /// Snapshot before writing a reply. A fault can never hold the registry.
    pub(crate) fn group(&self, pid: u32, which: u64, out: u64) -> Result<isize, isize> {
        let record = {
            let mut rows = self.lock();
            let st = rows.get_mut(&pid).ok_or(-abi::errno::ESRCH)?;
            match which {
                wire::GROUP_QUERY_V1 => wire::GroupRecordV1 {
                    id: pid,
                    pgrp: st.pgrp,
                    sid: st.sid,
                },
                wire::GROUP_LEAD_V1 if out == 0 => {
                    st.pgrp = pid;
                    return Ok(0);
                }
                wire::GROUP_SESSION_V1 if out == 0 => {
                    st.sid = pid;
                    st.pgrp = pid;
                    return Ok(pid as isize);
                }
                _ => return Err(-abi::errno::EINVAL),
            }
        };
        io_copy::write_current(NR, out, &record.to_bytes())?;
        Ok(wire::GROUP_RECORD_BYTES_V1 as isize)
    }

    /// The caller's thread group as it sees it: (group id, its own id, the
    /// ids of the group's threads, ascending). In a PID namespace of its own
    /// the ids are the namespace's.
    fn visible_tasks(&self, caller: u32) -> Option<(u32, u32, Vec<u32>)> {
        if self.private(caller) {
            let (leader, mut tids) = self.own_tasks(caller)?;
            let own = self.member(caller)?.local_tid(caller);
            tids.sort_unstable();
            return Some((leader, own, tids));
        }
        let (leader, tids) = super::thread_membership::enrolled_group(caller)?;
        if crate::proc::is_reserved_pid(leader) {
            return None;
        }
        Some((leader, caller, tids))
    }

    pub(crate) fn tasks_into(&self, pid: u32, out: u64, words: u64) -> Result<isize, isize> {
        let (leader, own, tids) = self.visible_tasks(pid).ok_or(-abi::errno::ESRCH)?;
        let room = usize::try_from(words)
            .unwrap_or(usize::MAX)
            .min(2 + wire::MAX_RECORDS_V1);
        write_records(
            out,
            room,
            [leader, own]
                .into_iter()
                .chain(tids.iter().copied())
                .map(u32::to_le_bytes),
        )?;
        Ok(tids.len() as isize)
    }

    /// Whom `caller` sees: its PID namespace, its own thread group and whether
    /// that group is all it sees (restricted credentials). A caller in a
    /// changed root sees no process (stage 5c-2r).
    fn viewer(caller: u32, states: &BTreeMap<u32, Task<R, G>>) -> Result<(u64, u32, bool), isize> {
        let state = states.get(&caller).ok_or(-abi::errno::ESRCH)?;
        if state.fs.lock().rooted {
            return Err(-abi::errno::ENOENT);
        }
        let own = state.leader(caller);
        let restricted = crate::cap::credential_custody::changed(caller);
        Ok((state.pid_ns.domain_id(), own, restricted))
    }

    /// The process `number` names for `caller`, when the caller sees it.
    pub(crate) fn peer(
        &self,
        pid: u32,
        number: u64,
        what: u64,
        out: u64,
        size: u64,
    ) -> Result<isize, isize> {
        if what == wire::PEER_LIST_V1 {
            return self.peer_list(pid, number, out, size);
        }
        let number = u32::try_from(number).map_err(|_| -abi::errno::ENOENT)?;
        let snapshot = {
            let states = self.lock();
            capture_peer(&states, Self::viewer(pid, &states)?, number)?
        };
        write_peer(snapshot, what, out, size)
    }

    /// The ids of the thread groups `caller` sees, from `first` up (none from a
    /// changed root).
    fn peer_list(&self, pid: u32, first: u64, out: u64, size: u64) -> Result<isize, isize> {
        let matching = {
            let states = self.lock();
            let view = match Self::viewer(pid, &states) {
                Err(errno) if errno == -abi::errno::ENOENT => return Ok(0),
                seen => seen?,
            };
            capture_peers(&states, view, first)?
        };
        write_peers(matching, out, size)
    }

    /// The caller's group's declaration, replacing the one before on every
    /// task of the group (a fork child copies it, an image replacement drops
    /// it). Bounded by `MAX_DECLARATION_V1`; never read here.
    pub(crate) fn publish(&self, pid: u32, src: u64, len: u64) -> Result<isize, isize> {
        let declaration = capture_declaration(src, len)?;
        let group = super::thread_membership::leader_or_enroll(pid);
        let mut states = self.lock();
        for (&tid, state) in states.iter_mut() {
            if tid == pid || state.proc_image.tgid == group {
                state.proc_image.declaration = Some(declaration.clone());
            }
        }
        Ok(0)
    }
}

/// No user address is touched under a task guard. Arrival is pinned
/// until a successful full copy. A superseded arrival is never consumed.
fn image_record(pid: u32, op: u64, address: u64, length: u64) -> Result<isize, isize> {
    use abi::errno::{E2BIG, EINVAL, ENOMEM, ESRCH, ESTALE};
    if !wire::image_record_args_v1(op, address, length) {
        return Err(-EINVAL);
    }
    match op {
        wire::IMAGE_STAGE_V1 | wire::IMAGE_CANCEL_V1 => {
            let next = if op == wire::IMAGE_CANCEL_V1 {
                None
            } else {
                let bytes = io_copy::capture_input(NR, address, length as usize)?;
                Some(Arc::try_new(bytes).map_err(|_| -ENOMEM)?)
            };
            let previous = {
                let mut states = TASKS.lock();
                let state = states.get_mut(&pid).ok_or(-ESRCH)?;
                core::mem::replace(&mut state.proc_image.outgoing, next)
            };
            drop(previous);
            Ok(0)
        }
        wire::IMAGE_TAKE_V1 => {
            let arrived = {
                let states = TASKS.lock();
                states.get(&pid).ok_or(-ESRCH)?.proc_image.arrived.clone()
            };
            let Some(bytes) = arrived else { return Ok(0) };
            if bytes.len() > length as usize {
                return Err(-E2BIG);
            }
            io_copy::write_current(NR, address, &bytes)?;
            let mut states = TASKS.lock();
            let record = &mut states.get_mut(&pid).ok_or(-ESRCH)?.proc_image.arrived;
            if !record.as_ref().is_some_and(|r| Arc::ptr_eq(r, &bytes)) {
                return Err(-ESTALE);
            }
            *record = None;
            Ok(bytes.len() as isize)
        }
        _ => Err(-EINVAL),
    }
}

fn adoption(pid: u32, request: u64) -> Result<isize, isize> {
    let request = wire::adoption_v1(request).ok_or(-abi::errno::EINVAL)?;
    call_filter_active::admit_call(pid, &wire::ADOPTION_LINUX_CALLS_V1, None)?;
    TASKS.adoption(pid, request).map(isize::from)
}

fn select_cpus(pid: u32, requested: u64) -> Result<isize, isize> {
    call_filter_active::admit_call(pid, &wire::SELECT_CPUS_LINUX_CALLS_V1, None)?;
    crate::sched::config::select_cpus(pid, requested)
        .map(|()| 0)
        .map_err(|err| match err {
            crate::sched::config::Error::InvalidPid => -abi::errno::ESRCH,
            _ => -abi::errno::EINVAL,
        })
}

fn running_cpu(pid: u32) -> Result<isize, isize> {
    call_filter_active::admit_call(pid, &wire::RUNNING_CPU_LINUX_CALLS_V1, None)?;
    Ok(crate::sched::arch::current_core_id() as isize)
}

/// `SYS_EXO_PROC_SELF_V1` of the calling thread `pid`.
pub(crate) fn syscall(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0 && !crate::proc::is_reserved_pid(*pid)) else {
        return -abi::errno::EPERM;
    };
    let result = match a[0] {
        wire::OP_FDS_V1 if a[4] | a[5] == 0 => fds(pid, a[1], a[2], a[3]),
        wire::OP_FD_NAME_V1 if a[4] | a[5] == 0 => fd_name(pid, a[1], a[2], a[3]),
        wire::OP_REGIONS_V1 if a[4] | a[5] == 0 => regions(a[1], a[2], a[3]),
        wire::OP_TASKS_V1 if a[3] | a[4] | a[5] == 0 => TASKS.tasks_into(pid, a[1], a[2]),
        wire::OP_INSTALL_V1 => install(pid, a[1], a[2], a[3], a[4], a[5]),
        wire::OP_COPY_V1 if a[4] | a[5] == 0 => {
            io_copy::copy_local::<{ wire::MAX_COPY_BYTES_V1 }>(NR, a[1], a[2], a[3]).map(|()| 0)
        }
        wire::OP_PEER_V1 if a[5] == 0 => TASKS.peer(pid, a[1], a[2], a[3], a[4]),
        wire::OP_PUBLISH_V1 if a[3] | a[4] | a[5] == 0 => TASKS.publish(pid, a[1], a[2]),
        wire::OP_GROUP_V1 if a[3] | a[4] | a[5] == 0 => TASKS.group(pid, a[1], a[2]),
        wire::OP_CREDENTIALS_V1 if a[3] | a[4] | a[5] == 0 => credentials(pid, a[1], a[2]),
        wire::OP_CAPABILITIES_V1 => TASKS.domain_authority(pid, a),
        wire::OP_UPDATE_IDS_V1 => credential_custody::change(pid, a[1], a[2], [a[3], a[4], a[5]]),
        wire::OP_CALL_FILTER_STATE_V1 if a[2] | a[3] | a[4] | a[5] == 0 => {
            TASKS.filter_state(pid, a[1])
        }
        wire::OP_WITHHOLD_V1 if a[2] | a[3] | a[4] | a[5] == 0 => TASKS.withhold(pid, a[1]),
        wire::OP_CALL_FILTER_PROGRAM_V2 => TASKS.filter_program(pid, a),
        wire::OP_OPEN_NAMESPACE_V1 if a[5] == 0 => namespace_object(pid, a),
        wire::OP_DIRECTORY_V1 => directory(pid, a),
        wire::OP_REOPEN_MEMORY_V1 if a[3] | a[4] | a[5] == 0 => reopen_memory(pid, a[1], a[2]),
        wire::OP_REOPEN_STREAM_V1 if a[3] | a[4] | a[5] == 0 => reopen_stream(pid, a[1], a[2]),
        wire::OP_ADOPTION_V1 if a[2] | a[3] | a[4] | a[5] == 0 => adoption(pid, a[1]),
        wire::OP_IMAGE_RECORD_V1 if a[4] | a[5] == 0 => image_record(pid, a[1], a[2], a[3]),
        wire::OP_DESCRIPTOR_BOUNDS_V1 if a[4] | a[5] == 0 => {
            descriptor_bounds(pid, a[1], a[2], a[3])
        }
        wire::OP_DESCRIPTOR_FLOOR_V1 if a[2] | a[3] | a[4] | a[5] == 0 => {
            descriptor_floor(pid, a[1])
        }
        wire::OP_FILE_RANGE_V1 if a[5] == 0 => file_range(pid, a),
        wire::OP_NAMESPACE_MAP_V1 => TASKS.domain_map(pid, a),
        wire::OP_CREATE_USER_DOMAIN_V1 if a[1] | a[2] | a[3] | a[4] | a[5] == 0 => {
            TASKS.create_user_domain(pid)
        }
        wire::OP_NAMESPACE_FACTS_V1 if a[4] | a[5] == 0 => namespace_object(pid, a),
        wire::OP_SELECT_CPUS_V1 if a[2] | a[3] | a[4] | a[5] == 0 => select_cpus(pid, a[1]),
        wire::OP_RUNNING_CPU_V1 if a[1] | a[2] | a[3] | a[4] | a[5] == 0 => running_cpu(pid),
        wire::OP_DATA_LIMIT_V1 if a[3] | a[4] | a[5] == 0 => {
            crate::memory::data_ceiling::set_data_limit(pid, a[1], a[2])
        }
        // Stage STD: the caller's own console output.
        wire::OP_CONSOLE_V1 if a[5] == 0 => console(pid, a[1], a[2], a[3], a[4]),
        // Stage 5c-2r: the changed root is the Kernel's fact, its names the
        // libOS's.
        wire::OP_ROOT_V1 if a[1] | a[2] | a[3] | a[4] | a[5] == 0 => {
            Ok(isize::from(TASKS.rooted_directory(pid)))
        }
        _ => Err(-abi::errno::EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// Only confined callers with a current workspace may inspect or open
/// their namespace objects. Release the row before the output copy.
fn namespace_object(pid: u32, a: [u64; 6]) -> Result<isize, isize> {
    if !credential_custody::changed(pid) {
        return Err(-abi::errno::ENOENT);
    }
    if workspace_runtime::scope_is_stale(pid) {
        return Err(-abi::errno::ESTALE);
    }
    if a[0] == wire::OP_OPEN_NAMESPACE_V1 {
        return TASKS.open_domain_object(pid, a[1], a[2], a[3], a[4]);
    }
    let facts = {
        let states = TASKS.lock();
        let state = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
        state.domain_facts(a[1], a[2])?
    };
    io_copy::write_current(NR, a[3], &facts.to_bytes())?;
    Ok(0)
}

/// Number allocation and its bound change under one table lock. A copy
/// inherits both bounds. An exchange cannot raise the maximum.
fn descriptor_bounds(pid: u32, op: u64, current: u64, maximum: u64) -> Result<isize, isize> {
    let result = |[low, high]: [i32; 2]| {
        wire::descriptor_bounds_word_v1(low as u64, high as u64)
            .map(|word| word as isize)
            .ok_or(-abi::errno::EINVAL)
    };
    if op == wire::BOUNDS_READ_V1 && current | maximum == 0 {
        return with_fds(pid, |table| {
            result(table.bounds().ok_or(-abi::errno::ENOENT)?)
        });
    }
    if !matches!(op, wire::BOUNDS_INIT_V1 | wire::BOUNDS_EXCHANGE_V1)
        || wire::descriptor_bounds_word_v1(current, maximum).is_none()
    {
        return Err(-abi::errno::EINVAL);
    }
    if crate::sched::execution_clone_origin::vfork_parent_of_v1(pid).is_some()
        || workspace_runtime::scope_is_stale(pid)
    {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    let requested = [current as i32, maximum as i32];
    TASKS.with_self_effect(pid, None, |state| {
        if directory_context::confined(state) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let mut table = state.fds.lock();
        let previous = match (table.bounds(), op) {
            (Some(old), wire::BOUNDS_INIT_V1) => return result(old),
            (None, wire::BOUNDS_INIT_V1) => requested,
            (Some(old), _) => old,
            (None, _) => return Err(-abi::errno::ENOENT),
        };
        table.set_bounds(requested)?;
        result(previous)
    })
}

/// The table owns both the free-number cursor and the publication lock.
/// Never replace an existing entry or change another holder's cursor.
fn descriptor_floor(pid: u32, bound: u64) -> Result<isize, isize> {
    if crate::sched::execution_clone_origin::vfork_parent_of_v1(pid).is_some()
        || workspace_runtime::scope_is_stale(pid)
    {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    TASKS.with_self_effect(pid, None, |state| {
        if directory_context::confined(state) || Arc::strong_count(&state.fds) != 1 {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        state.fds.lock().set_floor(bound)
    })
}

/// A number alone cannot stand in for a filtered path call. Refuse
/// before publishing anything if the ordinary route must decide.
fn reopen_memory(pid: u32, number: u64, mark: u64) -> Result<isize, isize> {
    let (fd, mark) = wire::reopen_memory_v1(number, mark).ok_or(-abi::errno::EINVAL)?;
    if crate::sched::execution_clone_origin::vfork_parent_of_v1(pid).is_some()
        || workspace_runtime::scope_is_stale(pid)
    {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    TASKS.with_self_effect(pid, None, |state| {
        if directory_context::confined(state) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        state.fds.lock().reopen_memory(fd, state.creds, Ok(mark))
    })
}

/// Only a live unrestricted owner opens its stream again. No subject, path
/// or other stream is selectable.
fn reopen_stream(pid: u32, number: u64, word: u64) -> Result<isize, isize> {
    let (fd, request) = wire::reopen_stream_v1(number, word).ok_or(-abi::errno::EINVAL)?;
    if crate::sched::execution_clone_origin::vfork_parent_of_v1(pid).is_some()
        || workspace_runtime::scope_is_stale(pid)
    {
        return Err(-abi::errno::EOPNOTSUPP);
    }
    TASKS.with_self_effect(pid, None, |state| {
        if directory_context::confined(state) || credential_custody::changed(pid) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let domain = state.pid_ns.domain_id();
        state.fds.lock().reopen_stream(fd, request, domain)
    })
}

/// `OP_CONSOLE_V1` (stage STD): bytes for the caller's own console. Which
/// output its spawner bound to it (an explicit sink, the default route) and
/// whom the console device admits are the Kernel's facts; which descriptor
/// is the console, the splitting, the line endings and the Linux errors are
/// the libOS's. A filtered caller writes only for a write or writev its
/// filter admitted on descriptor `fd` (F1).
fn console(pid: u32, src: u64, len: u64, target: u64, fd: u64) -> Result<isize, isize> {
    call_filter_active::admit_call(pid, &wire::CONSOLE_LINUX_CALLS_V1, Some(fd))?;
    console_input::write(pid, src, len, target, credential_custody::changed(pid))
}

/// The caller's credentials as it sees them and whether they were changed
/// (the permission table then decides its calls). No Linux layout.
fn credentials(pid: u32, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::CREDENTIALS_RECORD_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    let ids = credential_custody::visible_ids(pid);
    let record = wire::CredentialsRecordV1 {
        uid: ids.uid.values(),
        gid: ids.gid.values(),
        flags: if credential_custody::changed(pid) {
            wire::CREDENTIALS_RESTRICTED_V1
        } else {
            0
        },
    };
    io_copy::write_current(NR, out, &record.to_bytes())?;
    Ok(size as isize)
}

/// The caller supplies no file identity, lock owner, size or cursor.
fn file_range(pid: u32, a: [u64; 6]) -> Result<isize, isize> {
    if credential_custody::changed(pid) || directory_context::jailed(pid) {
        return Err(-abi::errno::EPERM);
    }
    if workspace_runtime::scope_is_stale(pid) {
        return Err(-abi::errno::ESTALE);
    }
    let mut raw = [0u8; wire::RANGE_BYTES_V1];
    io_copy::read_current(NR, a[4], &mut raw)?;
    if !abi::linux_descriptor::range_command_v1(a[2], &raw) {
        return Err(-abi::errno::EINVAL);
    }
    let effect = Use::FileRange {
        fd: a[1],
        command: a[2],
        address: a[3],
    };
    let (conflict, domain) = TASKS.with_self_effect(pid, Some(effect), |state| {
        let conflict = state.claim_range(pid, a[1] as i32, &mut raw)?;
        Ok((conflict, state.pid_ns.domain_id()))
    })?;
    if conflict {
        // Ownership is global, the returned number is local. A process
        // outside this domain (or already retired) has no visible number.
        if domain != 0 {
            let owner = u32::from_le_bytes(raw[..4].try_into().unwrap());
            let visible = TASKS
                .member(owner)
                .map_or(0, |member| member.group_numbers(owner).visible(domain));
            raw[..4].copy_from_slice(&visible.to_le_bytes());
        }
        io_copy::write_current(NR, a[4], &raw)?;
    }
    Ok(isize::from(conflict))
}

fn directory(pid: u32, a: [u64; 6]) -> Result<isize, isize> {
    if workspace_runtime::scope_is_stale(pid) {
        return Err(-abi::errno::ESTALE);
    }
    let effect = Use::ExactTransfer {
        nr: abi::linux_descriptor::NR_GETDENTS64,
        range: [a[1], a[2], a[3]],
    };
    let (identity, directory) = TASKS.with_self_effect(pid, Some(effect), |state| {
        state.fds.lock().capture_directory(a[1] as i32)
    })?;
    directory.list(identity, a[2], a[3], a[4], a[5])
}
