//! Native lifetime and retirement of an admitted connection.
use super::compat_connection::{Entry, Stamp, Table};
use super::execution_address_identity::{
    ProcExecutionAddressIdentityV1, proc_execution_address_identity_for_pid,
};
use crate::memory::io_copy::{self, IoCopyError};
use crate::memory::{
    shared_mapping_install, shared_mapping_owner::SharedMappingOwnerV1, shared_object::SharedObject,
};
use crate::storage::file_offers::{FileOffer, FileOffers, OfferDomain};
use crate::sync::Mutex;
use abi::compat_connection as wire;
use abi::compat_connection::MAX_CONNECTIONS_V1;
use abi::linux_workspace::WorkspaceIdentity;
use alloc::{string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

static EXEC_EPOCH: [AtomicU64; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU64::new(0) }; abi::proc::PID_SLOT_COUNT_V1];

pub(crate) fn epoch(leader: u32) -> u64 {
    EXEC_EPOCH[abi::proc::pid_slot_v1(leader)].load(Ordering::Acquire)
}

pub(crate) fn advance_epoch(leader: u32) {
    EXEC_EPOCH[abi::proc::pid_slot_v1(leader)].fetch_add(1, Ordering::AcqRel);
}

#[derive(Clone, Copy)]
pub(crate) struct Lifetime {
    pub(crate) leader: u32,
    pub(crate) epoch: u64,
    pub(crate) scope: u64,
    pub(crate) server: u32,
    pub(crate) exact_binding: Option<u64>,
}

/// Capture ids before consulting liveness or bindings. No caller policy,
/// process table or transport is consulted with the connection lock held.
pub(crate) fn sweep<C: Copy + Eq, P, Check>(
    table: &Mutex<Table<C, P>>,
    current: impl FnOnce() -> Check,
) where
    Check: FnMut(Lifetime) -> bool,
{
    let mut rows = [None; MAX_CONNECTIONS_V1];
    let mut cursor = rows.iter_mut();
    table.lock().revoke_peek(|id, stamp| {
        if let Some(row) = cursor.next() {
            *row = Some((
                id,
                Lifetime {
                    leader: stamp.leader,
                    epoch: stamp.epoch,
                    scope: stamp.scope,
                    server: stamp.server,
                    exact_binding: stamp
                        .image_build_origin
                        .map(|(_, _, generation)| generation),
                },
            ));
        }
    });
    let mut expired = current();
    let mut ended = [0u64; MAX_CONNECTIONS_V1];
    let mut count = 0;
    for (id, stamp) in rows.into_iter().flatten() {
        if expired(stamp) {
            ended[count] = id;
            count += 1;
        }
    }
    if count != 0 {
        table.lock().revoke_ids(&ended[..count]);
    }
}

pub(crate) type WindowPages<F> = Arc<Mutex<SharedObject<F>>>;
pub(crate) type WindowMap<F> = Arc<Mutex<Vec<SharedMappingOwnerV1<SharedObject<F>>>>>;

/// Provision a connection's pages and lend them to the server.
pub(crate) fn allocate_window<F: Clone + Send + 'static>(
    origin: ProcExecutionAddressIdentityV1,
    maps: &WindowMap<F>,
    scoped: Option<(WorkspaceIdentity, usize)>,
) -> Result<(WindowPages<F>, u64), isize> {
    let object = match scoped {
        Some((scope, page_limit)) => {
            let mut object = SharedObject::new_scoped(scope, 0);
            object.reserve_extent(0, wire::RING_BYTES_V1, page_limit)?;
            object
        }
        None => {
            let mut object = SharedObject::new(String::new(), false);
            object.ensure_len(wire::RING_BYTES_V1)?;
            object
        }
    };
    let pages = Arc::try_new(Mutex::new(object)).map_err(|_| -abi::errno::ENOMEM)?;
    let window = map_window(origin, pages.clone(), false, maps)?;
    Ok((pages, window))
}

/// A client window is fork-private. The child keeps no alias of its
/// parent's ring pages.
fn map_window<F: Clone + Send + 'static>(
    origin: ProcExecutionAddressIdentityV1,
    pages: WindowPages<F>,
    client: bool,
    maps: &WindowMap<F>,
) -> Result<u64, isize> {
    const RW: u32 = abi::linux_memory::PROT_READ | abi::linux_memory::PROT_WRITE;
    let mut owner = SharedMappingOwnerV1::try_new_alias(0, wire::RING_BYTES_V1, RW, pages, 0)
        .map_err(shared_mapping_install::owner_errno)?;
    owner.max_prot = RW;
    owner.fault_on_touch = client;
    owner.fork_private = client;
    shared_mapping_install::map_backing_alias(origin, 0, owner, maps)
}

/// Publish a client mapping once. State and address-space locks are taken
/// only between the table's preparation and completion turns.
pub(crate) fn map_client<C: Copy + Eq, P, F: Clone + Send + 'static>(
    table: &Mutex<Table<C, P>>,
    id: u64,
    caller: &Stamp<C>,
    origin: ProcExecutionAddressIdentityV1,
    pages: impl FnOnce(&P) -> WindowPages<F>,
    maps: impl FnOnce() -> WindowMap<F>,
) -> Result<(), isize> {
    let pending = table.lock().begin_client_mapping(id, caller, pages)?;
    if let Some(pages) = pending {
        let mapped = map_window(origin, pages, true, &maps());
        table.lock().finish_client_mapping(id, mapped)?;
    }
    Ok(())
}

/// Publish the prepared window, or reuse the connection a concurrent
/// member opened. Release storage for the surplus window after the lock.
/// The connection of a group that gave up rights since (`narrowed`) ends.
pub(crate) fn open_prepared<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    caller: &Stamp<C>,
    narrowed: impl Fn(&C, &C) -> bool,
    prepared: (P, u64),
    unmap: impl FnOnce(u32, u64),
) -> Result<u64, isize> {
    let mut prepared = Some(prepared);
    let opened = {
        let mut table = table.lock();
        match table.own_since(caller, narrowed) {
            Ok(None) => table
                .open(*caller, || prepared.take().ok_or(-abi::errno::EAGAIN))
                .map(|opened| opened.id),
            other => other.and_then(|id| id.ok_or(-abi::errno::ESTALE)),
        }
    };
    if let Some((_, window)) = prepared {
        unmap(caller.server, window);
    }
    opened
}

/// Keep a parked parent's window intact while the child borrows it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_files_window<C: Copy + Eq, F: Clone + Send + 'static>(
    table: &Mutex<Table<C, WindowPages<F>>>,
    caller: &Stamp<C>,
    origin: ProcExecutionAddressIdentityV1,
    borrows_parent: impl FnOnce() -> bool,
    open: impl FnOnce() -> Result<u64, isize>,
    maps: impl FnOnce() -> WindowMap<F>,
    kind: u64,
    out: u64,
) -> Result<isize, isize> {
    if caller.server == 0 {
        return Err(-abi::errno::EPERM);
    }
    let own = table.lock().own(caller);
    let child = borrows_parent();
    let (id, created) = match own {
        Ok(Some(id)) => (id, false),
        _ if child => return Err(-abi::errno::EPERM),
        _ => (open()?, true),
    };
    if !child {
        map_client(table, id, caller, origin, Arc::clone, maps)?;
    }
    let client_window = table.lock().admit(id, caller)?.client_window;
    if client_window == 0 {
        return Err(-abi::errno::EPERM);
    }
    let info = wire::FilesInfoV1 {
        connection: id,
        client_window,
        pages: wire::RING_PAGES_V1 as u64,
        created: u64::from(created),
        kind,
    };
    // SAFETY: the record contains initialized repr(C) integers only.
    let bytes = unsafe {
        core::slice::from_raw_parts((&raw const info).cast::<u8>(), wire::FILES_INFO_BYTES_V1)
    };
    io_copy::write_current(abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1, out, bytes)?;
    Ok(0)
}

/// Withdraw only the exact image builder’s own, unshared window.
pub(crate) fn abort_image_build<C: Copy + Eq, F: Clone + Send + 'static>(
    table: &Mutex<Table<C, WindowPages<F>>>,
    pid: u32,
    maps_for: impl FnOnce() -> WindowMap<F>,
) {
    let window = table.lock().image_build_window(pid).map(|entry| {
        (
            entry.id,
            entry.stamp,
            entry.client_window,
            entry.pages.clone(),
        )
    });
    let Some((id, stamp, address, pages)) = window else {
        return;
    };
    let same_image = proc_execution_address_identity_for_pid(pid).is_some_and(|identity| {
        stamp.root == identity.root
            && stamp
                .image_build_origin
                .is_some_and(|(revision, _, _)| revision == identity.address_revision)
    });
    if address != 0 && same_image {
        if crate::memory::mapping_lease::root_shared_with_another_member(pid, stamp.root)
            != Some(false)
        {
            return;
        }
        let maps = maps_for();
        let held = maps.lock();
        let mut aliases = held
            .iter()
            .filter(|mapping| Arc::ptr_eq(&mapping.obj, &pages));
        if let Some(mapping) = aliases.next() {
            if mapping.start != address
                || mapping.len != wire::RING_BYTES_V1
                || aliases.next().is_some()
            {
                return;
            }
            drop(held);
            if shared_mapping_install::withdraw(pid, address, wire::RING_BYTES_V1, &maps).is_err() {
                return;
            }
        }
    }
    if table.lock().revoke_ids(&[id]) != 0 {
        crate::sched::waitset::signal(stamp.server, abi::waitset::WAITSET_IPC_STOR);
    }
}

/// The server's output of `len` bytes, prepared before an event or a binding
/// is taken for it, with no guard held. Other cores map and unmap connection
/// windows in the server's address space; the preparation waits for such a
/// writer instead of being refused for a moment, which came back EFAULT after
/// the events were taken (12-10: a ring the server never learned timed out
/// in its caller, EIO or ETIMEDOUT). A range that faults is EFAULT, and then
/// nothing was taken. Release it before this thread unmaps a window.
pub(crate) fn prepare_service_output(
    out: u64,
    len: usize,
) -> Result<crate::arch::aarch64::usermode::copy::PreparedUserWriteV1, isize> {
    crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(out, len).map_err(|failure| {
        failure.record_external_efault_for_syscall(
            abi::execution_rejection::Site::UnlockedSyscallCopyOut,
            abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
        );
        -abi::errno::EFAULT
    })
}

/// Prepare the server's output, collect exact events and release the
/// output guard before retiring any mappings in the server's address space.
fn connect_info_bytes(info: &wire::ConnectInfoV1) -> &[u8] {
    // SAFETY: the record contains initialized repr(C) integers only.
    unsafe {
        core::slice::from_raw_parts((&raw const *info).cast::<u8>(), wire::CONNECT_INFO_BYTES_V1)
    }
}

fn connect_info<C>(
    id: u64,
    window: u64,
    stamp: &Stamp<C>,
    ids: impl FnOnce(C) -> (u32, u32, u32),
) -> wire::ConnectInfoV1
where
    C: Copy,
{
    let (owner_uid, owner_gid, withheld) = ids(stamp.creds);
    wire::ConnectInfoV1 {
        connection: id,
        server_window: window,
        pages: wire::RING_PAGES_V1 as u64,
        created: 0,
        owner_uid,
        owner_gid,
        workspace: stamp.scope,
        root_pid: 0,
        fs_namespace: 0,
        withheld,
        reserved: 0,
    }
}

/// Let the authenticated server bind only the caller's recorded offer.
/// Reserve the reply before changing the binding.
pub(crate) fn adopt<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    (id, slot, reference): (u64, usize, u64),
    server: u32,
    live: u64,
    out: u64,
    scope: Result<(u32, u32), isize>,
    ids: impl FnOnce(C) -> (u32, u32, u32),
) -> Result<isize, isize> {
    let output = prepare_service_output(out, wire::CONNECT_INFO_BYTES_V1)?;
    let (stamp, window, bound) = table.lock().adopt(id, slot, reference, server, live)?;
    let mut info = connect_info(id, window, &stamp, ids);
    (info.root_pid, info.fs_namespace) = scope?;
    output
        .copy_exact(connect_info_bytes(&info))
        .map_err(|()| -abi::errno::EFAULT)?;
    bound.map(|()| 0)
}

pub(crate) fn describe<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    id: u64,
    server: u32,
    out: u64,
    scope: impl FnOnce(u64) -> Result<(u32, u32), isize>,
    ids: impl FnOnce(C) -> (u32, u32, u32),
) -> Result<isize, isize> {
    let mut info = {
        let mut table = table.lock();
        let entry = table.served_mut(id, server)?;
        connect_info(id, entry.server_window, &entry.stamp, ids)
    };
    (info.root_pid, info.fs_namespace) = scope(info.workspace)?;
    io_copy::write_current(
        abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
        out,
        connect_info_bytes(&info),
    )?;
    Ok(0)
}

pub(crate) fn issue_file<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    offers: &mut FileOffers,
    server: u32,
    offer: FileOffer,
    domain: OfferDomain,
    generation: u64,
    held: bool,
) -> Result<isize, isize> {
    if held {
        return Err(-abi::errno::EEXIST);
    }
    offers.issue(offer, domain, generation, || {
        let mut table = table.lock();
        if table.served_mut(offer.connection, server)?.stamp.scope != generation {
            return Err(-abi::errno::ESTALE);
        }
        table.issue(offer.connection, server, offer.token, offer.reference)
    })?;
    Ok(0)
}

/// Bound the event buffer before visiting connection state. The service
/// polls every round; sample liveness once per 64 polls.
pub(crate) fn poll_periodically<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    server: u32,
    out: u64,
    capacity: u64,
    rounds: &AtomicU64,
    sweep: impl FnOnce(),
    finish: impl FnMut(Entry<C, P>),
) -> Result<isize, isize> {
    let capacity = usize::try_from(capacity)
        .ok()
        .filter(|n| (1..=super::compat_connection::MAX_EVENTS).contains(n))
        .ok_or(-abi::errno::EINVAL)?;
    if rounds.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
        sweep();
    }
    poll(table, server, out, capacity, finish)
}

fn poll<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    server: u32,
    out: u64,
    capacity: usize,
    mut finish: impl FnMut(Entry<C, P>),
) -> Result<isize, isize> {
    // Before any ring or ended connection is taken (`prepare_service_output`).
    let output = prepare_service_output(out, capacity * wire::EVENT_BYTES_V1)?;
    // LinuxCompat polls sixteen at a time. Keep that batch on the stack;
    // larger valid requests retain their original capacity.
    let mut inline = [wire::EventV1::default(); 16];
    let mut overflow = Vec::new();
    let events = if capacity <= inline.len() {
        &mut inline[..capacity]
    } else {
        if overflow.try_reserve_exact(capacity).is_err() {
            return Ok(0);
        }
        overflow.resize(capacity, wire::EventV1::default());
        &mut overflow[..]
    };
    let (count, ended) = table.lock().poll(server, events);
    // The events go out, and the prepared output is released, before this
    // thread unmaps an ended window of its own address space.
    let copied = if count == 0 {
        drop(output);
        Ok(())
    } else {
        // SAFETY: the first count entries are initialized repr(C) integers.
        output.copy_prefix(unsafe {
            core::slice::from_raw_parts(events.as_ptr().cast::<u8>(), count * wire::EVENT_BYTES_V1)
        })
    };
    for entry in ended {
        finish(entry);
    }
    copied.map_err(|()| -abi::errno::EFAULT)?;
    Ok(count as isize)
}

pub(crate) struct Transfer {
    pub(crate) address: u64,
    pub(crate) len: usize,
    pub(crate) empty_name: u64,
    pub(crate) direction: wire::BufferUse,
}

/// Prepare the request while no connection lock is held during a user
/// copy. Only a still-bound reference supplies the slot's backing pages.
pub(crate) fn prepare_transfer<C: Copy + Eq, F>(
    table: &Mutex<Table<C, WindowPages<F>>>,
    caller: &Stamp<C>,
    pid: u32,
    (id, slot, reference): (u64, usize, u64),
    transfer: Transfer,
) -> Result<(), isize> {
    use wire::BufferUse;
    let Transfer {
        address,
        len,
        empty_name,
        direction,
    } = transfer;
    let unprepared = |error| match error {
        IoCopyError::Errno(errno) => errno,
        _ => -abi::errno::EAGAIN,
    };
    if empty_name != 0 {
        let mut first = [0xff];
        io_copy::retry_for_current(|| io_copy::from_user_for_pid(pid, empty_name, &mut first))
            .map_err(unprepared)?;
        if first[0] != 0 {
            return Err(-abi::errno::EINVAL);
        }
    }
    if len == 0 {
        return Ok(());
    }
    match direction {
        BufferUse::Output => {
            io_copy::retry_for_current(|| {
                io_copy::prepare_write_for_pid(pid, address, len).map(drop)
            })
            .map_err(unprepared)?;
        }
        BufferUse::Input => {
            let (pages, window) = {
                let mut table = table.lock();
                let entry = table.ringable(id, reference, caller)?;
                (entry.pages.clone(), entry.client_window)
            };
            copy_input(pid, &pages, window, slot, address, len).map_err(unprepared)?;
        }
        BufferUse::None => {}
    }
    Ok(())
}

/// Retrieve the caller's exact bound descriptor, or the already mapped
/// window allowed to adopt it, under the connection guard.
pub(crate) fn query_mapped<C: Copy + Eq, P>(
    table: &Mutex<Table<C, P>>,
    caller: &Stamp<C>,
    token: u64,
    adopt: bool,
) -> Result<(u64, u64, u64, u64), isize> {
    let mut table = table.lock();
    let (id, reference) = match table.binding(caller, token) {
        Err(errno) if adopt && errno == -abi::errno::ENOENT => {
            (table.own(caller)?.ok_or(-abi::errno::ENOENT)?, 0)
        }
        other => other?,
    };
    let entry = table.admit(id, caller)?;
    if entry.client_window == 0 {
        return Err(-abi::errno::ENOENT);
    }
    Ok((id, reference, entry.client_window, entry.rings))
}

/// Copy the caller's request bytes into its own slot's data window.
fn copy_input<F>(
    pid: u32,
    pages: &WindowPages<F>,
    window: u64,
    slot: usize,
    buffer: u64,
    length: usize,
) -> Result<(), IoCopyError> {
    let end = buffer
        .checked_add(length as u64)
        .ok_or(IoCopyError::Errno(-abi::errno::EINVAL))?;
    let window_end = window
        .checked_add(wire::RING_BYTES_V1 as u64)
        .ok_or(IoCopyError::Errno(-abi::errno::EINVAL))?;
    if slot >= wire::RING_SLOTS_V1
        || length > wire::SLOT_DATA_BYTES_V1
        || (buffer < window_end && window < end)
    {
        return Err(IoCopyError::Errno(-abi::errno::EINVAL));
    }
    let first = wire::slot_data_offset_v1(slot) / wire::RING_PAGE_BYTES_V1;
    let mut frames = [0u64; wire::SLOT_DATA_PAGES_V1];
    {
        let object = pages.lock();
        for (index, frame) in frames.iter_mut().enumerate() {
            *frame = object
                .page_phys(first + index)
                .ok_or(IoCopyError::Errno(-abi::errno::ESTALE))?;
        }
    }
    let mut done = 0;
    for frame in frames {
        if done >= length {
            break;
        }
        let chunk = (length - done).min(wire::RING_PAGE_BYTES_V1);
        // SAFETY: a page of the connection's object, which `pages` keeps
        // alive; only the slot window of the caller's own connection.
        let window = unsafe {
            core::slice::from_raw_parts_mut(
                crate::arch::aarch64::paging::phys_to_virt(frame),
                chunk,
            )
        };
        let source = buffer + done as u64;
        io_copy::retry_for_current(|| io_copy::from_user_for_pid(pid, source, &mut *window))?;
        done += chunk;
    }
    Ok(())
}
