//! Native ownership of bells lent to one network service and its clients.
use super::bell;
use crate::proc::compat_connection::{Entry, Stamp, Table};
use crate::sync::Mutex;
use abi::compat_connection as wire;
use alloc::{sync::Arc, vec::Vec};

pub(crate) type SocketBell = Arc<Mutex<bell::Bell>>;
pub(crate) const NETWORK_POLL_BATCH: usize = 16;
pub(crate) const GROUP_END: bell::End = bell::End::First;
const KERNEL_END: bell::End = bell::End::Second;

/// Socket names and readiness of one authenticated connection.
pub(crate) struct Connection<P> {
    pub(crate) pages: P,
    pub(crate) slot: u32,
    pub(crate) namespace: u32,
    sockets: Vec<IssuedSocket>,
    adopting: [Option<Adopting>; wire::RING_SLOTS_V1],
    pub(crate) judged: [(u32, u32); wire::RING_SLOTS_V1],
}

impl<P> Connection<P> {
    pub(crate) fn new(pages: P, slot: u32, namespace: u32) -> Self {
        Self {
            pages,
            slot,
            namespace,
            sockets: Vec::new(),
            adopting: [const { None }; wire::RING_SLOTS_V1],
            judged: [(0, 0); wire::RING_SLOTS_V1],
        }
    }

    pub(crate) fn sockets_released(&self) -> bool {
        !self
            .sockets
            .iter()
            .any(|issued| issued.installed && !issued.adopted)
    }

    pub(crate) fn release(self, wake: impl Fn(Vec<u32>)) {
        release_bells(
            self.sockets
                .into_iter()
                .filter(|issued| !issued.adopted)
                .filter_map(|issued| issued.bell),
            wake,
        );
    }
}

/// A socket NetworkOS made for the connection's group, or one the group
/// adopted (`adopted`: it shares the bell of the issuing record). Once bound,
/// the Kernel holds the ringing end of its bell (once, for the issuing
/// record); a ring before the binding is kept.
struct IssuedSocket {
    id: u32,
    bell: Option<SocketBell>,
    rung: bool,
    /// The readiness levels NetworkOS set before the binding (stage B4-2d).
    levels: Option<u32>,
    adopted: bool,
    /// The bound descriptor is in its table: from then on the socket lives
    /// while a table holds its bell.
    installed: bool,
}

/// An adoption the Kernel admitted: the socket's issuing connection and id,
/// that connection's slot kind and net namespace, and the bell the
/// adopting caller's descriptor holds.
struct Adopting {
    from: u64,
    sock: u32,
    slot_kind: u32,
    namespace: u32,
    bell: SocketBell,
}

fn release_bells(bells: impl IntoIterator<Item = SocketBell>, wake: impl Fn(Vec<u32>)) {
    for bell in bells {
        let waiters = bell.lock().release(KERNEL_END);
        wake(waiters);
    }
}

/// Find the issuing connection by the exact bell object.
fn issuer_of<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    bell: &SocketBell,
) -> Option<Adopting> {
    table.entries_mut().find_map(|entry| {
        let issued = entry.pages.sockets.iter().find(|issued| {
            !issued.adopted && issued.bell.as_ref().is_some_and(|b| Arc::ptr_eq(b, bell))
        })?;
        Some(Adopting {
            from: entry.id,
            sock: issued.id,
            slot_kind: entry.pages.slot,
            namespace: entry.pages.namespace,
            bell: bell.clone(),
        })
    })
}

pub(crate) fn has_issuer<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    bell: &SocketBell,
) -> bool {
    issuer_of(table, bell).is_some()
}

/// Record the socket identified by a caller's held bell on its own ring.
pub(crate) fn record_ring<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    caller: &Stamp<C>,
    subject: (u32, u64, usize),
    operation: u64,
    judged: Option<(u32, Option<&SocketBell>)>,
) -> Result<(), isize> {
    let (pid, id, slot) = subject;
    table.ring_connection(id, slot, operation, caller, pid)?;
    let entry = table.get_mut(id).ok_or(-abi::errno::ESTALE)?;
    let pages = &mut entry.pages;
    pages.adopting[slot] = None;
    pages.judged[slot] = judged.map_or((0, 0), |(nr, held)| {
        let socket = held.and_then(|bell| {
            pages.sockets.iter().find(|issued| {
                issued
                    .bell
                    .as_ref()
                    .is_some_and(|candidate| Arc::ptr_eq(candidate, bell))
            })
        });
        (nr, socket.map_or(0, |issued| issued.id))
    });
    Ok(())
}

pub(crate) fn record_adoption<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    caller: &Stamp<C>,
    origin: (u32, u64, usize),
    bell: &SocketBell,
    judged_nr: u32,
) -> Result<(), isize> {
    let (pid, id, slot) = origin;
    let adopting = issuer_of(table, bell).ok_or(-abi::errno::ENOTSOCK)?;
    table.ring_connection(id, slot, wire::NETWORK_OP_ADOPT_V1, caller, pid)?;
    let entry = table.get_mut(id).ok_or(-abi::errno::ESTALE)?;
    entry.pages.adopting[slot] = Some(adopting);
    entry.pages.judged[slot] = (judged_nr, 0);
    Ok(())
}

pub(crate) fn pending_adoption<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    server: u32,
    id: u64,
    slot: usize,
) -> Result<wire::AdoptingSocketV1, isize> {
    table.ringing(id, slot, server)?;
    let adopting = table
        .served_mut(id, server)?
        .pages
        .adopting
        .get(slot)
        .and_then(Option::as_ref)
        .ok_or(-abi::errno::ENOENT)?;
    Ok(wire::AdoptingSocketV1 {
        connection: adopting.from,
        socket: adopting.sock,
        slot_kind: adopting.slot_kind,
        net_namespace: adopting.namespace,
        reserved: 0,
    })
}

pub(crate) fn adopt_socket_answer<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    server: u32,
    id: u64,
    slot: u64,
    sock: u64,
) -> Result<isize, isize> {
    let slot = usize::try_from(slot).map_err(|_| -abi::errno::EINVAL)?;
    let mut table = table.lock();
    table.ringing(id, slot, server)?;
    let adopting = table
        .served_mut(id, server)?
        .pages
        .adopting
        .get_mut(slot)
        .and_then(Option::take)
        .ok_or(-abi::errno::ENOENT)?;
    if sock == 0 {
        return Ok(0);
    }
    let sock = wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?;
    // Retired or released meanwhile: nothing to name.
    if issuer_of(&mut table, &adopting.bell).is_none() {
        return Err(-abi::errno::ESTALE);
    }
    let sockets = &mut table.served_mut(id, server)?.pages.sockets;
    if let Some(named) = sockets.iter().find(|issued| issued.id == sock) {
        let same = named
            .bell
            .as_ref()
            .is_some_and(|bell| Arc::ptr_eq(bell, &adopting.bell));
        return if same {
            Ok(0)
        } else {
            Err(-abi::errno::EEXIST)
        };
    }
    if sockets.len() >= wire::MAX_SOCKETS_V1 {
        return Err(-abi::errno::ENOSPC);
    }
    sockets.try_reserve(1).map_err(|_| -abi::errno::ENOMEM)?;
    sockets.push(IssuedSocket {
        id: sock,
        bell: Some(adopting.bell),
        rung: false,
        levels: None,
        adopted: true,
        installed: true,
    });
    Ok(0)
}

pub(crate) fn issue_socket<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    server: u32,
    id: u64,
    sock: u64,
) -> Result<isize, isize> {
    let sock = wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?;
    let mut table = table.lock();
    let sockets = &mut table.served_mut(id, server)?.pages.sockets;
    if sockets.iter().any(|issued| issued.id == sock) {
        return Err(-abi::errno::EEXIST);
    }
    if sockets.len() >= wire::MAX_SOCKETS_V1 {
        return Err(-abi::errno::ENOSPC);
    }
    sockets.try_reserve(1).map_err(|_| -abi::errno::ENOMEM)?;
    sockets.push(IssuedSocket {
        id: sock,
        bell: None,
        rung: false,
        levels: None,
        adopted: false,
        installed: false,
    });
    Ok(0)
}

pub(crate) fn ring_socket<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    server: u32,
    id: u64,
    sock: u64,
    levels: Option<u32>,
    wake: impl Fn(Vec<u32>),
) -> Result<isize, isize> {
    let sock = wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?;
    let bell = {
        let mut table = table.lock();
        let issued = table
            .held_mut(id, server)?
            .pages
            .sockets
            .iter_mut()
            .find(|issued| issued.id == sock)
            .ok_or(-abi::errno::ENOENT)?;
        // Kept until the bound descriptor is in its table (or for a
        // binding to come); the binder takes it then.
        issued.rung = true;
        if levels.is_some() {
            issued.levels = levels;
        }
        issued.bell.clone()
    };
    if let Some(bell) = bell {
        let rung = bell.lock().ring_levels(KERNEL_END, levels);
        if let Ok(waiters) = rung {
            let mut table = table.lock();
            if let Ok(entry) = table.held_mut(id, server)
                && let Some(issued) = entry
                    .pages
                    .sockets
                    .iter_mut()
                    .find(|issued| issued.bell.as_ref().is_some_and(|b| Arc::ptr_eq(b, &bell)))
            {
                issued.rung = false;
            }
            drop(table);
            wake(waiters);
        }
    }
    Ok(0)
}

pub(crate) fn retire_socket<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    server: u32,
    id: u64,
    sock: u64,
    wake: impl Fn(Vec<u32>),
) -> Result<isize, isize> {
    let sock = wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?;
    let retired = {
        let mut table = table.lock();
        let sockets = &mut table.held_mut(id, server)?.pages.sockets;
        let index = sockets
            .iter()
            .position(|issued| issued.id == sock)
            .ok_or(-abi::errno::ENOENT)?;
        sockets.swap_remove(index)
    };
    if !retired.adopted {
        release_bells(retired.bell, wake);
    }
    Ok(0)
}

pub(crate) fn bind_socket<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    caller: &Stamp<C>,
    id: u64,
    sock: u32,
    publish: impl FnOnce(SocketBell, bell::End) -> i32,
    wake: impl Fn(Vec<u32>),
) -> Result<isize, isize> {
    let bell = Arc::try_new(Mutex::new(bell::Bell::new())).map_err(|_| -abi::errno::ENOMEM)?;
    {
        // NetworkOS is woken when the last table lets go of the group end.
        let mut socket = bell.lock();
        socket.retain(KERNEL_END);
        socket.watch(GROUP_END);
        socket.register(KERNEL_END, caller.server);
    }
    {
        let mut table = table.lock();
        let issued = table
            .admit(id, caller)?
            .pages
            .sockets
            .iter_mut()
            .find(|issued| issued.id == sock)
            .ok_or(-abi::errno::ENOENT)?;
        if issued.bell.is_some() {
            return Err(-abi::errno::EEXIST);
        }
        issued.bell = Some(bell.clone());
    }
    let fd = publish(bell.clone(), GROUP_END);
    let kept = {
        let mut table = table.lock();
        let issued = table.get_mut(id).and_then(|entry| {
            entry
                .pages
                .sockets
                .iter_mut()
                .find(|issued| issued.bell.as_ref().is_some_and(|b| Arc::ptr_eq(b, &bell)))
        });
        match issued {
            Some(issued) if fd < 0 => {
                issued.bell = None;
                (false, None)
            }
            Some(issued) => {
                issued.installed = true;
                (core::mem::take(&mut issued.rung), issued.levels)
            }
            None => (false, None),
        }
    };
    let (kept, levels) = kept;
    if fd < 0 {
        // Nothing was published: the Kernel's end goes with the bell.
        drop(bell.lock().release(KERNEL_END));
        return Err(fd as isize);
    }
    if kept {
        let rung = bell.lock().ring_levels(KERNEL_END, levels);
        if let Ok(waiters) = rung {
            wake(waiters);
        }
    }
    Ok(fd as isize)
}

pub(crate) fn released_sockets<C: Copy + PartialEq, P>(
    table: &mut Table<C, Connection<P>>,
    out: &mut [wire::NetworkEventV1],
    project: impl Fn(&Entry<C, Connection<P>>) -> wire::NetworkEventV1,
) -> usize {
    type Key = *const Mutex<super::bell::Bell>;
    let mut gone: Vec<Key> = Vec::new();
    for entry in table.entries_mut() {
        for issued in entry.pages.sockets.iter().filter(|issued| issued.installed) {
            let Some(bell) = issued.bell.as_ref() else {
                continue;
            };
            let key = Arc::as_ptr(bell);
            if !gone.contains(&key)
                && bell.lock().readiness(KERNEL_END).hung_up
                && gone.try_reserve(1).is_ok()
            {
                gone.push(key);
            }
        }
    }
    gone.retain(|key| {
        let (mut records, mut strong) = (0, usize::MAX);
        for entry in table.entries_mut() {
            for bell in entry
                .pages
                .sockets
                .iter()
                .filter_map(|issued| issued.bell.as_ref())
            {
                if Arc::as_ptr(bell) == *key {
                    records += 1;
                    strong = Arc::strong_count(bell);
                }
            }
            records += entry
                .pages
                .adopting
                .iter()
                .flatten()
                .filter(|adopting| Arc::as_ptr(&adopting.bell) == *key)
                .count();
        }
        strong <= records
    });
    let mut count = 0;
    let mut more = false;
    for entry in table.entries_mut() {
        let stamp = project(entry);
        let sockets = &mut entry.pages.sockets;
        let mut index = 0;
        while index < sockets.len() {
            let issued = &sockets[index];
            if !issued
                .bell
                .as_ref()
                .is_some_and(|bell| gone.contains(&Arc::as_ptr(bell)))
            {
                index += 1;
                continue;
            }
            if !issued.adopted {
                if count == out.len() {
                    more = true;
                    index += 1;
                    continue;
                }
                out[count] = wire::NetworkEventV1 {
                    kind: wire::EVENT_SOCKET_RELEASED_V1,
                    operation: u64::from(issued.id),
                    ..stamp
                };
                count += 1;
            }
            sockets.swap_remove(index);
        }
        for pending in entry.pages.adopting.iter_mut() {
            if pending
                .as_ref()
                .is_some_and(|adopting| gone.contains(&Arc::as_ptr(&adopting.bell)))
            {
                *pending = None;
            }
        }
    }
    if more {
        bell::note_watched_release();
    }
    count
}

/// Export only the facts captured in the protected connection and bell
/// tables. An ended connection follows the last released socket it owns.
pub(crate) fn poll_events<C: Copy + PartialEq, P>(
    table: &Mutex<Table<C, Connection<P>>>,
    server: u32,
    look_for_releases: bool,
    events: &mut [wire::NetworkEventV1],
    ids: impl Fn(&C) -> (u32, u32),
) -> (usize, Vec<Entry<C, Connection<P>>>) {
    let capacity = events.len().min(NETWORK_POLL_BATCH);
    let mut raw = [wire::EventV1::default(); NETWORK_POLL_BATCH];
    let mut table = table.lock();
    let stamp = |event: &mut wire::NetworkEventV1, entry: &Entry<C, Connection<P>>| {
        event.server_window = entry.server_window;
        event.leader = entry.stamp.leader;
        event.slot_kind = entry.pages.slot;
        event.net_namespace = entry.pages.namespace;
        (event.uid, event.gid) = ids(&entry.stamp.creds);
    };
    let releases = if look_for_releases {
        released_sockets(&mut table, &mut events[..capacity], |entry| {
            let mut event = wire::NetworkEventV1 {
                connection: entry.id,
                ..wire::NetworkEventV1::default()
            };
            stamp(&mut event, entry);
            event
        })
    } else {
        0
    };
    let (polled, ended) = table.poll_where(server, &mut raw[..capacity - releases], |entry| {
        entry.pages.sockets_released()
    });
    let mut revoked = ended.iter();
    for (event, stamped) in raw[..polled].iter().zip(events[releases..].iter_mut()) {
        let entry = if event.kind == wire::EVENT_REVOKED_V1 {
            revoked.next()
        } else {
            table.get(event.connection)
        };
        *stamped = wire::NetworkEventV1 {
            kind: event.kind,
            connection: event.connection,
            operation: event.operation,
            slot: event.slot,
            ..wire::NetworkEventV1::default()
        };
        if let Some(entry) = entry {
            stamp(stamped, entry);
            if event.kind == wire::EVENT_RUNG_V1 {
                let slot = usize::try_from(event.slot).unwrap_or(usize::MAX);
                let judged = entry.pages.judged.get(slot).copied().unwrap_or_default();
                (stamped.judged_call, stamped.judged_socket) = judged;
            }
        }
    }
    (releases + polled, ended)
}

/// Authenticate a slot against both owners' actual SharedData capabilities.
/// Selection may try a second location when only the slot geometry differs.
pub(crate) fn authorize_slot(
    holder: u32,
    server: u32,
    first: usize,
    fallback: Option<usize>,
) -> Result<(u32, abi::namespace::NamespaceId), isize> {
    const NET_SLOT_PAGES: usize = abi::net::NET_XCHAN_V1_PAGES_PER_SLOT;
    let (snapshots, count) = crate::cap::table::snapshot_owned_v1(
        holder,
        crate::cap::table::MAX_RESIDENT_CAPS_PER_PROC_V1,
    )
    .map_err(|_| -abi::errno::ENOMEM)?;
    let (peer, peer_count) = crate::cap::table::snapshot_owned_v1(
        server,
        crate::cap::table::MAX_RESIDENT_CAPS_PER_PROC_V1,
    )
    .map_err(|_| -abi::errno::ENOMEM)?;
    if snapshots.len() != count || peer.len() != peer_count {
        return Err(-abi::errno::ERANGE);
    }
    let identify = |slot: usize| {
        let shape = crate::cap::shared_page_identity::Shape {
            domain: abi::capability::CapabilityDomain::NET,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            pages: NET_SLOT_PAGES,
            peer_pages: abi::net::NET_XCHAN_V1_SLOT_COUNT * NET_SLOT_PAGES,
            peer_offset: slot * NET_SLOT_PAGES,
        };
        crate::cap::shared_page_identity::exact_subset(&snapshots, &peer, shape, crate::cap::verify)
            .map(|(_, namespace)| (slot, namespace))
    };
    // Geometry selects a candidate; both owner tables and every real
    // capability must still authenticate for that exact slot.
    let binding = match (identify(first), fallback) {
        (Err(crate::cap::shared_page_identity::Rejection::Geometry), Some(slot)) => identify(slot),
        (result, _) => result,
    };
    let (slot, namespace) = binding.map_err(|reason| {
        use crate::cap::shared_page_identity::Rejection;
        -match reason {
            Rejection::Geometry => abi::errno::EINVAL,
            Rejection::Missing => abi::errno::ENOTCONN,
            Rejection::Ownership => abi::errno::EPERM,
            Rejection::Authentication => abi::errno::EACCES,
        }
    })?;
    Ok((slot as u32, namespace))
}
