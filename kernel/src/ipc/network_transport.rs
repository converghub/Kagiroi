//! Native transport of authenticated network rings and socket notifications.
use super::socket_lending::{self, NETWORK_POLL_BATCH};
use crate::memory::io_copy;
use crate::proc::compat_connection::{Stamp, Table};
use crate::proc::compat_connection_active::{
    self as connection_runtime, WindowMap, WindowPages, epoch, prepare_service_output,
};
use crate::proc::execution_address_identity::{
    ProcExecutionAddressIdentityV1, proc_execution_address_identity_for_pid,
};
use crate::sync::Mutex;
use abi::compat_connection as wire;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) type NetworkTable<C, F> = Mutex<Table<C, socket_lending::Connection<WindowPages<F>>>>;
const SWEEP_POLLS: u64 = 64;
const SERVICE_NR: usize = abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1;

/// A network connection's pages, mapped into NetworkOS at an address the
/// Kernel chooses.
fn allocate_network<F: Clone + Send + 'static>(
    slot: u32,
    namespace: u32,
    maps_for: impl FnOnce(u32) -> WindowMap<F>,
) -> Result<(socket_lending::Connection<WindowPages<F>>, u64), isize> {
    let server = crate::storage::NETWORKOS_PID;
    let origin = proc_execution_address_identity_for_pid(server).ok_or(-abi::errno::ESTALE)?;
    let (pages, window) = connection_runtime::allocate_window(origin, &maps_for(server), None)?;
    Ok((
        socket_lending::Connection::new(pages, slot, namespace),
        window,
    ))
}

/// Mark network connections that can no longer be admitted: an exited
/// leader or an image replacement.
fn sweep_network<C: Copy + Eq, P>(table: &Mutex<Table<C, P>>) {
    connection_runtime::sweep(table, || {
        |stamp: connection_runtime::Lifetime| {
            epoch(stamp.leader) != stamp.epoch
                || crate::proc::PROC_TABLE
                    .lock()
                    .get_opt(stamp.leader)
                    .is_none()
        }
    });
}

/// Reuse or provision the authenticated network connection. Its slot and
/// namespace must match, and the client view is tied to the exact address.
pub(crate) fn open_client<C: Copy + Eq, F: Clone + Send + 'static>(
    table: &NetworkTable<C, F>,
    caller: Stamp<C>,
    origin: ProcExecutionAddressIdentityV1,
    (slot, namespace): (u32, u32),
    maps_for: impl Fn(u32) -> WindowMap<F>,
    unmap: impl Fn(u32, u64),
) -> Result<wire::NetworkInfoV1, isize> {
    {
        // The group's connection made with another slot is not this one.
        let mut records = table.lock();
        if let Ok(Some(id)) = records.own(&caller)
            && records
                .get(id)
                .is_some_and(|entry| (entry.pages.slot, entry.pages.namespace) != (slot, namespace))
        {
            records.revoke_ids(&[id]);
        }
    }
    let prepared = if table.lock().has_live(&caller) {
        None
    } else {
        sweep_network(table);
        Some(allocate_network(slot, namespace, &maps_for)?)
    };
    let (opened, spare) = {
        let mut records = table.lock();
        let mut prepared = prepared;
        let opened = records.open(caller, || prepared.take().ok_or(-abi::errno::EAGAIN));
        (opened, prepared)
    };
    if let Some((_, window)) = spare {
        unmap(caller.server, window);
    }
    let opened = opened?;
    connection_runtime::map_client(
        table,
        opened.id,
        &caller,
        origin,
        |pages| pages.pages.clone(),
        || maps_for(origin.pid),
    )?;
    {
        let mut records = table.lock();
        let entry = records.admit(opened.id, &caller)?;
        Ok(wire::NetworkInfoV1 {
            connection: entry.id,
            client_window: entry.client_window,
            pages: wire::RING_PAGES_V1 as u64,
            created: u64::from(opened.created),
            slot_kind: entry.pages.slot,
            net_namespace: entry.pages.namespace,
        })
    }
}

/// `SERVICE_OP_ADOPTING_SOCKET_V1`: the adoption admitted on `slot` of
/// NetworkOS's connection `id` that it has not answered yet.
fn adopting_socket<C: Copy + Eq, P>(
    table: &Mutex<Table<C, socket_lending::Connection<P>>>,
    server: u32,
    id: u64,
    slot: u64,
    out: u64,
    size: u64,
) -> Result<isize, isize> {
    if size != wire::ADOPTING_SOCKET_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    let slot = usize::try_from(slot).map_err(|_| -abi::errno::EINVAL)?;
    let info = socket_lending::pending_adoption(&mut table.lock(), server, id, slot)?;
    // SAFETY: plain repr(C) integers.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&raw const info).cast::<u8>(),
            wire::ADOPTING_SOCKET_BYTES_V1,
        )
    };
    // A lookup only, with no guard held: wait for a writer (12-10).
    io_copy::write_current(SERVICE_NR, out, bytes)?;
    Ok(0)
}

/// NetworkOS's side of its connections: their events and its answers only.
pub(crate) fn service<C: Copy + Eq, P>(
    table: &Mutex<Table<C, socket_lending::Connection<P>>>,
    server: u32,
    a: [u64; 6],
    owner_ids: impl Fn(&C) -> (u32, u32),
    unmap: impl Fn(u32, u64),
    wake: impl Fn(Vec<u32>),
) -> Result<isize, isize> {
    match a[0] {
        wire::SERVICE_OP_POLL_NETWORK_V1 if a[3] | a[4] | a[5] == 0 => {
            poll_network(table, server, a[1], a[2], owner_ids, unmap, wake)
        }
        wire::SERVICE_OP_WAKE_V1 if a[3] | a[4] | a[5] == 0 => {
            let slot = usize::try_from(a[2]).unwrap_or(usize::MAX);
            let waiter = table.lock().wake(a[1], slot, server)?;
            // The answer is in the slot before the waiter can run.
            if waiter != 0 {
                crate::sched::waitset::signal_and_publish(waiter);
            }
            Ok(0)
        }
        wire::SERVICE_OP_ISSUE_SOCKET_V1 if a[3] | a[4] | a[5] == 0 => {
            socket_lending::issue_socket(table, server, a[1], a[2])
        }
        wire::SERVICE_OP_RING_SOCKET_V1 if a[4] | a[5] == 0 => {
            let levels = wire::socket_levels_v1(a[3]).ok_or(-abi::errno::EINVAL)?;
            socket_lending::ring_socket(table, server, a[1], a[2], levels, wake)
        }
        wire::SERVICE_OP_RETIRE_SOCKET_V1 if a[3] | a[4] | a[5] == 0 => {
            socket_lending::retire_socket(table, server, a[1], a[2], wake)
        }
        wire::SERVICE_OP_ADOPTING_SOCKET_V1 if a[5] == 0 => {
            adopting_socket(table, server, a[1], a[2], a[3], a[4])
        }
        wire::SERVICE_OP_ADOPT_SOCKET_V1 if a[4] | a[5] == 0 => {
            socket_lending::adopt_socket_answer(table, server, a[1], a[2], a[3])
        }
        wire::SERVICE_OP_POLL_V1 | wire::SERVICE_OP_ADOPT_V1 => Err(-abi::errno::EPERM),
        _ => Err(-abi::errno::EINVAL),
    }
}

/// Each released socket once, each ended network connection once, then each
/// admitted ring once, with the stamp of its connection; ended windows are
/// unmapped before NetworkOS reads of them.
fn poll_network<C: Copy + Eq, P>(
    table: &Mutex<Table<C, socket_lending::Connection<P>>>,
    server: u32,
    out: u64,
    capacity: u64,
    owner_ids: impl Fn(&C) -> (u32, u32),
    unmap: impl Fn(u32, u64),
    wake: impl Fn(Vec<u32>),
) -> Result<isize, isize> {
    static POLLS: AtomicU64 = AtomicU64::new(0);
    let capacity = usize::try_from(capacity)
        .ok()
        .filter(|n| (1..=crate::proc::compat_connection::MAX_EVENTS).contains(n))
        .ok_or(-abi::errno::EINVAL)?
        .min(NETWORK_POLL_BATCH);
    // A watched release, and now and then without one (a socket a message
    // or a wait still held when its last table let go).
    let look = POLLS.fetch_add(1, Ordering::Relaxed) % SWEEP_POLLS == 0;
    if look {
        sweep_network(table);
    }
    // Before any release, ending or ring is taken (`prepare_service_output`).
    let output = prepare_service_output(out, capacity * wire::NETWORK_EVENT_BYTES_V1)?;
    let look = crate::ipc::bell::take_watched_release() || look;
    let mut events = [wire::NetworkEventV1::default(); NETWORK_POLL_BATCH];
    let (count, ended) =
        socket_lending::poll_events(table, server, look, &mut events[..capacity], owner_ids);
    // The events go out, and the prepared output is released, before this
    // thread unmaps an ended window of its own address space; NetworkOS reads
    // them only after the return.
    let copied = if count == 0 {
        drop(output);
        Ok(())
    } else {
        // SAFETY: the first count entries are initialized repr(C) integers.
        output.copy_prefix(unsafe {
            core::slice::from_raw_parts(
                events.as_ptr().cast::<u8>(),
                count * wire::NETWORK_EVENT_BYTES_V1,
            )
        })
    };
    for entry in ended {
        if entry.stamp.server == server {
            unmap(server, entry.server_window);
        }
        // The connection's sockets end with it (no table holds a bound one).
        entry.pages.release(&wake);
    }
    copied.map_err(|()| -abi::errno::EFAULT)?;
    Ok(count as isize)
}
