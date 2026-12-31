//! Install and retain native channel endpoints in the caller's descriptor table.
use super::{
    bell::End,
    channel::ReceiveRequest,
    channel_io::{self, refusal},
};
use crate::cap::credential_custody;
use crate::proc::descriptor_table::Transfer;
use crate::proc::resident_descriptors::{
    Channel, FdEntry, FdKind, NAMES, SharedFdTable, Stamp, channel_end, pipe_note_fd_table_insert,
    pipe_signal_waiters, release_file_locks,
};
use crate::proc::resident_task::{ResidentTask, TASKS, with_fds, with_state_mut};
use crate::proc::{call_filter_active, directory_context, thread_membership};
use crate::storage::boot_files::{FsNodeData, FsNodeKind};
use crate::storage::workspace_runtime;
use abi::channel as wire;
use abi::linux_workspace::WorkspaceIdentity;
use alloc::{sync::Arc, vec::Vec};

/// `pid` now: real ids for a record, effective ids for a creator.
fn stamp_of(pid: u32, effective: bool) -> Option<Stamp> {
    TASKS.channel_stamp(pid, |ids| {
        if effective {
            (ids.uid.effective, ids.gid.effective)
        } else {
            (ids.uid.real, ids.gid.real)
        }
    })
}

/// The domain of a maker whose user may open its pipe's other direction
/// again (`abi::proc_self::OP_REOPEN_STREAM_V1`): an unrestricted one.
fn maker_domain(pid: u32) -> Option<u64> {
    if credential_custody::changed(pid) {
        return None;
    }
    let states = TASKS.lock();
    let state = states.get(&pid)?;
    (!directory_context::confined(state)).then(|| state.pid_ns.domain_id())
}

/// A stamp as `reader` sees it: (pid, uid, gid).
fn seen_by(reader: u32, stamp: &Stamp) -> [u32; 3] {
    if crate::proc::is_reserved_pid(reader) {
        return [stamp.tgid, stamp.sender.uid, stamp.sender.gid];
    }
    TASKS.reader_ids(reader, &stamp.sender)
}

/// A live service grant must name the exact holder, including its
/// current credentials, root and user domain. Revalidate it on transfer.
fn service_of(state: &ResidentTask, leader: u32) -> Option<(u32, &str)> {
    let grant = state.grants.initial_unix_service.as_ref()?;
    state
        .authorized(leader, grant)
        .then_some((grant.resource.0, grant.resource.1.as_str()))
}

fn nominated(pid: u32, key: &[u8]) -> Option<u32> {
    let leader = thread_membership::leader(pid);
    let states = TASKS.lock();
    let (server, path) = service_of(states.get(&pid)?, leader)?;
    let mut own = [0u8; wire::MAX_KEY_V1];
    let length = wire::key_v1(wire::KEY_PATH_V1, path.as_bytes(), &mut own)?;
    (own[..length] == *key).then_some(server)
}

/// Whether `server` publishes `path` in the shared table now: the service a
/// creation nominates must be published by that server.
pub(crate) fn published_by(server: u32, path: &str) -> Result<(), isize> {
    let mut own = [0u8; wire::MAX_KEY_V1];
    let length =
        wire::key_v1(wire::KEY_PATH_V1, path.as_bytes(), &mut own).ok_or(-abi::errno::EINVAL)?;
    let key = channel_io::name_key(None, &own[..length])?;
    let found =
        channel_io::lookup_name(&NAMES, &key, false).map_err(|_| -abi::errno::ECONNREFUSED)?;
    let group = found.group;
    if group != thread_membership::leader_or_enroll(server) {
        return Err(-abi::errno::EACCES);
    }
    Ok(())
}

const O_CLOEXEC: u32 = abi::linux_descriptor::MARK;

/// Facts read together under the task registry lock. The caller neither
/// supplies its identity nor decides whether an object is transferable.
struct Attachments {
    owner: (u32, u32),
    workspace: Option<WorkspaceIdentity>,
    shared_files: bool,
    jailed: bool,
    nominated: bool,
}

impl Attachments {
    /// Capture authority and retain the associated table under one guard.
    fn with<R>(pid: u32, service: Option<u32>, apply: impl FnOnce(&SharedFdTable, Self) -> R) -> R {
        let service = service.map(|server| (server, thread_membership::leader(pid)));
        with_state_mut(pid, |task| {
            let nominated = service.is_some_and(|(server, leader)| {
                service_of(task, leader).is_some_and(|(issued, _)| issued == server)
            });
            let subject = Self {
                owner: (task.creds.uid.effective, task.creds.gid.effective),
                workspace: task.scope(),
                shared_files: task.creds == crate::cap::credentials::Credentials::default()
                    && task.workspace_scope.is_none(),
                jailed: directory_context::confined(task),
                nominated,
            };
            apply(&task.fds, subject)
        })
    }

    /// A sync barrier does not carry regular-file rights. Both it and a
    /// regular description must still belong to this exact live generation.
    fn private_pair_attachment(&self, entry: &FdEntry, namespace: u32) -> bool {
        let scope = self.workspace;
        match &entry.kind {
            FdKind::Channel { channel, .. } => channel.private == Some(self.owner),
            FdKind::Shm { obj } => obj.lock().owned_by(self.owner),
            FdKind::WorkspaceSync { file } => {
                file.scope
                    .live_for(scope, namespace, workspace_runtime::view(scope))
            }
            FdKind::Workspace { file } => {
                file.may_transfer(scope, namespace, workspace_runtime::view(scope))
            }
            _ => false,
        }
    }

    fn receivable(&self, carrier: &Channel, namespace: u32, entry: &FdEntry) -> bool {
        if !self.jailed
            && !matches!(
                entry.kind,
                FdKind::Workspace { .. } | FdKind::WorkspaceSync { .. }
            )
        {
            return true;
        }
        if let FdKind::Workspace { file } = &entry.kind
            && crate::proc::resident_connections::is_files_scope(file.scope)
        {
            return !self.jailed && self.shared_files;
        }
        carrier.private == Some(self.owner)
            && (self.private_pair_attachment(entry, namespace)
                || matches!(&entry.kind, FdKind::PublicFile { file }
                    if !abi::linux_descriptor::writable(entry.flags)
                        && file.node.kind == FsNodeKind::File && file.node.mode & 0o004 != 0
                        && matches!(file.node.data, FsNodeData::InitramfsRange { .. })))
    }

    fn can_send(&self, carrier: &Channel, namespace: u32, entry: &FdEntry) -> bool {
        if carrier.private == Some(self.owner) && self.private_pair_attachment(entry, namespace) {
            return true;
        }
        !self.jailed
            && match &entry.kind {
                FdKind::PublicFile { .. } | FdKind::UserMapping { .. } => true,
                FdKind::Shm { obj } if self.nominated => obj.lock().owned_by(self.owner),
                _ => false,
            }
    }
}

/// Read the numbers before taking any ownership lock. Preserve the first
/// descriptor error in wire order and drop the table guard before checking
/// the held object, since that can take a separate memory-object lock.
fn capture(
    pid: u32,
    carrier: &Channel,
    at: u64,
    count: usize,
    grouped: bool,
) -> Result<Vec<FdEntry>, isize> {
    use abi::boot_view::{O_LARGEFILE, O_NOFOLLOW};
    let mut raw = [0u8; 4 * wire::MAX_OBJECTS_V1 as usize];
    let raw = &mut raw[..4 * count];
    crate::memory::io_copy::read_current(abi::syscall::SYS_EXO_CHANNEL_V1, at, raw)?;
    let confined = crate::cap::credential_custody::changed(pid);
    let namespace = crate::storage::fs_namespace_for(pid).raw();
    let mut objects = Vec::new();
    objects
        .try_reserve_exact(count)
        .map_err(|_| -abi::errno::ENOMEM)?;
    Attachments::with(pid, carrier.service, |table, subject| {
        let mut input: &[u8] = raw;
        while !input.is_empty() {
            let (first, rest, transfer) =
                match wire::take_object_v1(&mut input, grouped).map_err(|errno| -errno)? {
                    wire::ObjectNumbersV1::Single(fd) => {
                        let entry = table.lock().get(fd).cloned().ok_or(-abi::errno::EBADF)?;
                        if entry.private_member() {
                            return Err(-abi::errno::EBADF);
                        }
                        (entry, None, Transfer::Single)
                    }
                    wire::ObjectNumbersV1::Triple(numbers) => {
                        let ([first, second, third], transfer) =
                            table.lock().capture_group(numbers, FdEntry::native_group)?;
                        if transfer == Transfer::Native && (confined || subject.jailed) {
                            return Err(-abi::errno::EPERM);
                        }
                        (first, Some([second, third]), transfer)
                    }
                };
            let start = objects.len();
            for mut entry in core::iter::once(first).chain(rest.into_iter().flatten()) {
                // A recipient may duplicate or close a barrier but cannot delegate it.
                if matches!(entry.kind, FdKind::WorkspaceSync { .. }) {
                    return Err(-abi::errno::EPERM);
                }
                if confined {
                    if let FdKind::Workspace { file } = &entry.kind
                        && file.regular_inode.is_none()
                        && entry.word() & !(O_CLOEXEC | O_LARGEFILE | O_NOFOLLOW) == 0
                    {
                        entry = FdEntry::fresh(
                            FdKind::WorkspaceSync { file: file.clone() },
                            entry.flags,
                        );
                    }
                    if !subject.can_send(carrier, namespace, &entry) {
                        return Err(-abi::errno::EPERM);
                    }
                }
                objects.push(entry);
            }
            objects[start].transfer = transfer;
        }
        Ok(objects)
    })
}

/// The key `length` bytes at `at` name, as the Kernel keeps it for `pid`,
/// and for an offer to the service `pid` was nominated, that server. A
/// caller with its initial credentials and no workspace names in the shared
/// table; one with a workspace or with restricted credentials names in its
/// workspace's (the Kernel puts its identity first), or, offering, its
/// nominated service's key in the shared table. Anything else is EACCES, as its bind and connect were. A
/// `scoped` key (stage U-4, a FIFO of the workspace) is in the workspace's
/// table for any caller; one with no workspace names none.
fn key_of(
    pid: u32,
    at: u64,
    length: u64,
    offer: bool,
    scoped: bool,
) -> Result<(Vec<u8>, Option<u32>), isize> {
    let mut raw = [0u8; wire::MAX_KEY_V1];
    let raw = &mut raw[..length as usize];
    crate::memory::io_copy::read_current(abi::syscall::SYS_EXO_CHANNEL_V1, at, raw)?;
    // A caller with a workspace names in its workspace's table whatever its
    // credentials (stage U-4, as the Kernel's sockets were scoped before
    // stage U): only a caller with neither a workspace nor restricted
    // credentials names in the shared table.
    let workspace = workspace_runtime::process_workspace_scope(pid);
    if !scoped && workspace.is_none() && !crate::cap::credential_custody::changed(pid) {
        return Ok((channel_io::name_key(None, raw)?, None));
    }
    if offer
        && !scoped
        && let Some(server) = nominated(pid, raw)
    {
        return Ok((channel_io::name_key(None, raw)?, Some(server)));
    }
    let scope = workspace.ok_or(-abi::errno::EACCES)?;
    if workspace_runtime::scope_is_stale(pid) {
        return Err(-abi::errno::ESTALE);
    }
    Ok((channel_io::name_key(Some(scope), raw)?, None))
}

/// The channel end `fd` of `pid`'s own table.
pub(crate) fn end_with_flags(pid: u32, fd: u64) -> Result<(Arc<Channel>, End, u32), isize> {
    let fd = i32::try_from(fd).map_err(|_| -abi::errno::EBADF)?;
    with_fds(pid, |table| match table.get(fd) {
        Some(
            entry @ FdEntry {
                kind: FdKind::Channel { channel, end },
                ..
            },
        ) => Ok((channel.clone(), *end, entry.word())),
        Some(_) => Err(-abi::errno::EINVAL),
        None => Err(-abi::errno::EBADF),
    })
}

pub(crate) fn end_of(pid: u32, fd: u64) -> Result<(Arc<Channel>, End), isize> {
    end_with_flags(pid, fd).map(|(channel, end, _)| (channel, end))
}

/// A new channel in the caller's own table: its numbers are written to
/// `out` before either is published (as pipe2's). Each entry keeps the flags
/// word it was given, unread, and the table's own close-on-exec mark. The
/// creating group is charged the channel and its capacities.
pub(crate) fn create(
    pid: u32,
    into: [u64; 2],
    word: u64,
    out: u64,
    words: u64,
) -> Result<(), isize> {
    let output = channel_io::prepare_pair_output(out)?;
    let rights = [
        (word & wire::RIGHTS_V1) as u8,
        (word >> 2 & wire::RIGHTS_V1) as u8,
    ];
    let records = (word >> wire::RECORDS_SHIFT_V1) as usize;
    let channel = channel_io::make_channel(
        thread_membership::leader_or_enroll(pid),
        into,
        rights,
        records,
        || {
            if records == 0 {
                ([None, None], None)
            } else {
                let ids = credential_custody::ids(pid);
                let creator = stamp_of(pid, true);
                let private = credential_custody::changed(pid)
                    .then_some((ids.uid.effective, ids.gid.effective));
                ([creator.clone(), creator], private)
            }
        },
        None,
        if records == 0 {
            maker_domain(pid)
        } else {
            None
        },
    )?;
    let cloexec = if word & wire::CREATE_CLOEXEC_V1 != 0 {
        O_CLOEXEC
    } else {
        0
    };
    let entry = |end, at| {
        FdEntry::fresh(
            FdKind::Channel {
                channel: channel.clone(),
                end,
            },
            wire::create_word_v1(words, at) | cloexec,
        )
    };
    let pair = [entry(End::First, 0), entry(End::Second, 1)];
    with_fds(pid, |table| {
        table
            .install_pair(pair, |bytes| output.copy_exact_bounded(bytes))
            .map(|_| ())
    })
}

pub(crate) fn send(
    pid: u32,
    fd: u64,
    buffer: u64,
    length: u64,
    x4: u64,
    at: u64,
) -> Result<isize, isize> {
    let (channel, end) = end_of(pid, fd)?;
    let count = wire::count_v1(x4) as usize;
    let stamped = x4 & wire::SEND_STAMP_V1 != 0;
    let request = channel_io::Send {
        address: buffer,
        length,
        all: x4 & wire::SEND_ALL_OR_NOTHING_V1 != 0,
        record: count != 0 || stamped || x4 & wire::SEND_RECORD_V1 != 0,
    };
    channel_io::send(
        &channel,
        end,
        request,
        || {
            let objects = if count == 0 {
                Vec::new()
            } else {
                capture(pid, &channel, at, count, x4 & wire::SEND_GROUPS_V1 != 0)?
            };
            Ok((objects, stamped.then(|| stamp_of(pid, false)).flatten()))
        },
        |entry| pipe_note_fd_table_insert(&entry.kind),
        |entry| channel_end(entry).map(|(channel, _)| channel),
        refusal,
    )
}

/// Copy (and unless peek take) the bytes queued for the caller's end; on a
/// record's first receive, install its objects (as many as there is room
/// for) and report its stamp.
pub(crate) fn recv(
    pid: u32,
    fd: u64,
    buffer: u64,
    length: u64,
    x4: u64,
    info: u64,
) -> Result<isize, isize> {
    let (channel, end) = end_of(pid, fd)?;
    let peek = x4 & wire::RECV_PEEK_V1 != 0;
    let truncate = x4 & wire::RECV_TRUNCATE_V1 != 0;
    let room = wire::count_v1(x4) as usize;
    let length = usize::try_from(length.min(wire::MAX_CAPACITY_V1)).unwrap_or(0);
    let namespace = crate::storage::fs_namespace_for(pid).raw();
    let mut publications = channel_io::ReceivePublications::new();
    let request = ReceiveRequest {
        len: length,
        peek,
        truncate,
        installs_objects: room != 0,
    };
    let taken = channel_io::receive(
        &channel,
        end,
        request,
        buffer,
        |objects| {
            if !Attachments::with(pid, None, |_, subject| {
                objects.iter().all(|entry| {
                    (entry.transfer != Transfer::Native
                        || (!subject.jailed && !credential_custody::changed(pid)))
                        && subject.receivable(&channel, namespace, entry)
                })
            }) {
                return Err(-abi::errno::EPERM);
            }
            publications.reserve(room.min(objects.len()), peek)
        },
        refusal,
    )?;
    publications.deliver(
        taken,
        room,
        peek,
        info,
        |stamp| seen_by(pid, stamp),
        |publications, objects| {
            with_state_mut(pid, |state| {
                let table = &state.fds;
                publications.install(
                    &mut table.lock(),
                    objects,
                    peek,
                    x4 & wire::RECV_CLOEXEC_V1 != 0,
                    x4 & wire::RECV_GROUPS_V1 != 0,
                    !directory_context::confined(state) && !credential_custody::changed(pid),
                    |entry| {
                        entry.resource_id = 0;
                        core::mem::replace(&mut entry.transfer, Transfer::Single)
                    },
                );
                table.clone()
            })
        },
    )
}

pub(crate) fn query(pid: u32, fd: u64, out: u64) -> Result<(), isize> {
    let (channel, end, flags) = end_with_flags(pid, fd)?;
    channel_io::query(&channel, end, flags, out, |stamp| seen_by(pid, stamp))
}

pub(crate) fn syscall(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return -abi::errno::EPERM;
    };
    if let Err(errno) = wire::check_v1(&a) {
        return -errno;
    }
    let (calls, fd) = wire::judgment_v1(&a);
    if let Err(errno) = call_filter_active::admit_call(pid, calls, fd) {
        return errno;
    }
    let result = match a[0] {
        wire::OP_CREATE_V1 => create(pid, [a[1], a[2]], a[3], a[4], a[5]).map(|()| 0),
        wire::OP_SEND_V1 => send(pid, a[1], a[2], a[3], a[4], a[5]),
        wire::OP_RECV_V1 => recv(pid, a[1], a[2], a[3], a[4], a[5]),
        wire::OP_QUERY_V1 => query(pid, a[1], a[2]).map(|()| 0),
        wire::OP_NARROW_V1 => end_of(pid, a[1]).map(|(channel, end)| {
            pipe_signal_waiters(channel.narrow(end, a[2] as u8));
            0
        }),
        wire::OP_PUBLISH_V1 => publish(pid, a[1], a[2], a[3], a[4]).map(|()| 0),
        wire::OP_OPEN_V1 => open(pid, [a[1], a[2]], a[3], a[4] as u32, a[5]),
        wire::OP_OFFER_V1 => offer(pid, [a[1], a[2]], a[3]),
        op if wire::service_operation_v1(op) => TASKS.received(pid, a),
        _ => Err(-abi::errno::EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// Put an end of the caller's table under a key: the owner end, or with
/// `PUBLISH_PEER_V1` its peer, with the rights that end has. The entry
/// lives while a holder keeps the owner end; with `PUBLISH_HOLD_V1` it holds
/// the peer meanwhile. The publishing group is charged the entry.
fn publish(pid: u32, fd: u64, x2: u64, at: u64, length: u64) -> Result<(), isize> {
    let (channel, owner) = end_of(pid, fd)?;
    channel_io::publish_name(
        &NAMES,
        channel,
        owner,
        x2,
        || key_of(pid, at, length, false, x2 & wire::PUBLISH_SCOPED_V1 != 0).map(|(key, _)| key),
        || {
            (
                stamp_of(pid, true),
                thread_membership::leader_or_enroll(pid),
            )
        },
    )
}

fn replace_channel(entry: &FdEntry) -> bool {
    matches!(entry.kind, FdKind::Channel { .. })
}

fn install(pid: u32, entry: FdEntry, number: u64) -> Result<isize, isize> {
    let replace = number.checked_sub(1).map(|fd| fd as i32);
    let (published, replaced) = with_state_mut(pid, |state| {
        let placed = state.fds.lock().place(entry, replace, replace_channel)?;
        if let Some(old) = &placed.1 {
            release_file_locks(state.leader(pid), old.entry());
        }
        Ok::<_, isize>(placed)
    })?;
    if let Some(old) = replaced {
        old.finish();
    }
    Ok(published.number as isize)
}

/// A holder of the end `key` names, in the caller's table (with
/// `OPEN_PROBE_V1`, only whether there is one).
fn open(pid: u32, key: [u64; 2], flags: u64, word: u32, number: u64) -> Result<isize, isize> {
    let (key, _) = key_of(
        pid,
        key[0],
        key[1],
        false,
        flags & wire::OPEN_SCOPED_V1 != 0,
    )?;
    if flags & wire::OPEN_PREFIX_V1 != 0 {
        return if NAMES.lock().has_prefix(&key) {
            Ok(0)
        } else {
            Err(-abi::errno::ENOENT)
        };
    }
    if flags & wire::OPEN_PROBE_V1 != 0 {
        return channel_io::lookup_name(&NAMES, &key, false).map(|_| 0);
    }
    // Rights only narrow: an end that kept a right its entry does not give
    // is not opened.
    let named = channel_io::lookup_name(&NAMES, &key, true)?;
    let cloexec = if flags & wire::OPEN_CLOEXEC_V1 != 0 {
        O_CLOEXEC
    } else {
        0
    };
    let entry = FdEntry::fresh(
        FdKind::Channel {
            channel: named.channel,
            end: named.end,
        },
        word & !wire::TABLE_CLOEXEC_V1 | cloexec,
    );
    install(pid, entry, number)
}

/// A new two-way channel: its first end in the caller's table, its second
/// queued, with the request's bytes, as one record from the end `key`
/// names. The second end's creator is the entry's publisher, as the Kernel
/// kept it; the first's is the caller. Nothing is made while the record
/// queue is full.
fn offer(pid: u32, key: [u64; 2], at: u64) -> Result<isize, isize> {
    let request = channel_io::copy_offer(at)?;
    let (key, service) = key_of(pid, key[0], key[1], true, false)?;
    let channel_io::NamedEnd {
        channel: target,
        end,
        rights,
        publisher,
        group,
    } = channel_io::lookup_name(&NAMES, &key, false)?;
    // A nominated service is reached only while its server publishes it.
    if service.is_some_and(|server| thread_membership::leader_or_enroll(server) != group) {
        return Err(-abi::errno::ESTALE);
    }
    let mut bytes = [0u8; wire::MAX_OFFER_BYTES_V1 as usize];
    let bytes = channel_io::copy_offer_payload(&request, &target, end, rights, &mut bytes)?;
    let channel = channel_io::make_channel(
        thread_membership::leader_or_enroll(pid),
        request.capacity,
        [wire::RIGHTS_V1 as u8; 2],
        request.records as usize,
        || ([stamp_of(pid, true), publisher], None),
        service,
        None,
    )?;
    let cloexec = if request.flags & wire::CREATE_CLOEXEC_V1 != 0 {
        O_CLOEXEC
    } else {
        0
    };
    let entry = |end, at| {
        FdEntry::fresh(
            FdKind::Channel {
                channel: channel.clone(),
                end,
            },
            wire::create_word_v1(request.words, at),
        )
    };
    let mut ours = entry(End::First, 0);
    ours.flags |= cloexec;
    let theirs = entry(End::Second, 1);
    let replace = request.number.checked_sub(1).map(|fd| fd as i32);
    let (owner, table, (published, replaced)) = with_state_mut(pid, |state| {
        let table = &state.fds;
        let placed = table.lock().place(ours, replace, replace_channel)?;
        Ok::<_, isize>((state.leader(pid), table.clone(), placed))
    })?;
    channel_io::publish_offer(
        &target,
        end,
        bytes,
        &table,
        published,
        replaced,
        |old| release_file_locks(owner, old),
        theirs,
        |entry| pipe_note_fd_table_insert(&entry.kind),
        |entry| channel_end(entry).map(|(channel, _)| channel),
    )
}
