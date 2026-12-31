//! Compatibility connections (`abi::compat_connection`, FD-table migration
//! stages 5a, 5b-1 and 5b-2, and kind Network of stage B4-1): which thread
//! group a server is connected to, through which pages, which of its open
//! descriptions the server bound on it, which operation each request slot
//! was last admitted for (and, for an adoption, which description the caller
//! held), and which thread waits for the server's answer to it and whether
//! it came.
//!
//! The Kernel keeps only these facts. The stamp is taken from a request the
//! Kernel itself projected, or from the caller's own adopting query or open;
//! the server cannot name the peer. A caller is admitted only with an equal
//! stamp (same group leader, address-space root, exec epoch, scope word,
//! credentials and server), so a fork child, an exec'd image or a changed
//! identity has no connection of its own until it gets one. A description is
//! bound on the connection of the group whose open the server answered, or of
//! a group that rang to adopt it while holding it; a network connection binds
//! none and is rung for itself. Each kind keeps its own table, so a group may
//! hold one connection of each. This table maps no page itself: the caller
//! allocates, maps and unmaps.
use abi::compat_connection::{
    EVENT_REVOKED_V1, EVENT_RUNG_V1, EventV1, MAX_CONNECTIONS_V1, OP_ADOPT_V1, RING_SLOTS_V1,
};
use alloc::vec::Vec;

/// Descriptions one connection may have bound at a time.
pub const MAX_BINDINGS: usize = 4096;
/// Events one poll may report: every connection ended, or every slot rung.
pub const MAX_EVENTS: usize = MAX_CONNECTIONS_V1 * RING_SLOTS_V1;

const EAGAIN: isize = abi::errno::EAGAIN;
const EEXIST: isize = abi::errno::EEXIST;
const EINVAL: isize = abi::errno::EINVAL;
const ENOSPC: isize = abi::errno::ENOSPC;
const ENOENT: isize = abi::errno::ENOENT;
const EPERM: isize = abi::errno::EPERM;
const ESTALE: isize = abi::errno::ESTALE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp<C> {
    /// Full PID of the thread-group leader.
    pub leader: u32,
    /// Address-space root of the group.
    pub root: u64,
    /// Image replacements of the leader when the stamp was taken.
    pub epoch: u64,
    /// The kind's scope: the workspace generation the descriptions belong to,
    /// or the group's own net namespace (kind Network).
    pub scope: u64,
    pub creds: C,
    /// Full PID of the bound server.
    pub server: u32,
    /// Address revision, root generation, and server binding generation of
    /// an exec-only connection.
    pub image_build_origin: Option<(u64, u64, u64)>,
}

pub struct Entry<C, P> {
    pub id: u64,
    pub stamp: Stamp<C>,
    pub pages: P,
    pub server_window: u64,
    pub client_window: u64,
    /// A thread of the group is mapping the client window.
    pub mapping: bool,
    pub rings: u64,
    live: bool,
    slots: [Slot; RING_SLOTS_V1],
    /// (description token, server reference).
    bindings: Vec<(u64, u64)>,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    /// (reference, operation) of the ring admitted last, until reported. An
    /// adoption reports the token of the description the caller held.
    rung: Option<(u64, u64)>,
    /// The thread waiting for the answer to that ring, until its wait ends.
    waiter: u32,
    /// The server answered that ring.
    answered: bool,
    /// The token an adopting ring held, until the server binds or declines.
    adopting: u64,
    /// A BEGIN ticket, retained after poll takes the event.
    build_ticket: u64,
}

/// Where the wait for one ring stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// The server answered: the wait ends, and the slot takes a new ring.
    Answered,
    /// No answer yet.
    Waiting,
    /// The connection ended or the slot no longer names this waiter.
    Ended,
}

/// An answered adoption: the connection's stamp and server window, and
/// whether the reference was bound.
pub type Adopted<C> = (Stamp<C>, u64, Result<(), isize>);

/// Whether a vfork child asks as its parked parent's group (stage 5c-1):
/// facts (address-space root, workspace, credentials) equal to its
/// parent's, which has to be there. After its exec a child has no parked
/// parent and asks as itself.
pub fn vfork_child_asks_as_parent<S: PartialEq, K: PartialEq>(
    child: (u64, S, K),
    parent: Option<(u64, S, K)>,
) -> bool {
    child.0 != 0 && parent.is_some_and(|parent| parent == child)
}

pub struct Connected {
    pub id: u64,
    pub created: bool,
}

pub struct Table<C, P> {
    entries: Vec<Entry<C, P>>,
    next_id: u64,
    /// The first number this table never gives.
    end_id: u64,
}

impl<C: Copy + PartialEq, P> Default for Table<C, P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Copy + PartialEq, P> Table<C, P> {
    pub const fn new() -> Self {
        Self::starting_at(1)
    }

    /// A table whose connection numbers start at `first` (nonzero), so two
    /// kinds' numbers never meet.
    pub const fn starting_at(first: u64) -> Self {
        Self::within(first, i64::MAX as u64)
    }

    /// A table whose connection numbers are in `first..end`.
    pub const fn within(first: u64, end: u64) -> Self {
        Self {
            entries: Vec::new(),
            next_id: if first == 0 { 1 } else { first },
            end_id: end,
        }
    }

    /// Bind the description `token` to `reference` on the stamp's group's
    /// live connection, creating it with `alloc` (pages, server window) when
    /// there is none. The Kernel binds no description this way since stage
    /// 5c-1 (a group opens its own connection); the table's tests set up
    /// connections with it.
    #[cfg(test)]
    pub fn connect(
        &mut self,
        stamp: Stamp<C>,
        token: u64,
        reference: u64,
        alloc: impl FnOnce() -> Result<(P, u64), isize>,
    ) -> Result<Connected, isize> {
        if token == 0 || reference == 0 {
            return Err(-EINVAL);
        }
        let connected = self.open(stamp, alloc)?;
        let entry = self.get_mut(connected.id).ok_or(-ESTALE)?;
        Self::bind(entry, token, reference)?;
        Ok(connected)
    }

    /// The stamp's live connection, created with `alloc` (pages, server
    /// window) when there is none. Exec-only and file connections of the
    /// same leader are independent.
    pub fn open(
        &mut self,
        stamp: Stamp<C>,
        alloc: impl FnOnce() -> Result<(P, u64), isize>,
    ) -> Result<Connected, isize> {
        if stamp.leader == 0 || stamp.root == 0 {
            return Err(-EINVAL);
        }
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.live
                && entry.stamp.leader == stamp.leader
                && entry.stamp.image_build_origin.is_some() == stamp.image_build_origin.is_some()
        }) {
            if self.entries[index].stamp == stamp {
                let entry = &self.entries[index];
                return Ok(Connected {
                    id: entry.id,
                    created: false,
                });
            }
            self.entries[index].live = false;
        }
        if self.entries.len() >= MAX_CONNECTIONS_V1 || self.next_id >= self.end_id {
            return Err(-ENOSPC);
        }
        self.entries
            .try_reserve(1)
            .map_err(|_| -abi::errno::ENOMEM)?;
        let mut bindings = Vec::new();
        bindings.try_reserve(16).map_err(|_| -abi::errno::ENOMEM)?;
        let (pages, server_window) = alloc()?;
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(Entry {
            id,
            stamp,
            pages,
            server_window,
            client_window: 0,
            mapping: false,
            rings: 0,
            live: true,
            slots: [Slot::default(); RING_SLOTS_V1],
            bindings,
        });
        Ok(Connected { id, created: true })
    }

    fn bind(entry: &mut Entry<C, P>, token: u64, reference: u64) -> Result<(), isize> {
        if entry.bindings.iter().any(|(bound, _)| *bound == token) {
            return Err(-EINVAL);
        }
        if entry.bindings.len() >= MAX_BINDINGS {
            return Err(-ENOSPC);
        }
        entry
            .bindings
            .try_reserve(1)
            .map_err(|_| -abi::errno::ENOMEM)?;
        entry.bindings.push((token, reference));
        Ok(())
    }

    /// The caller's own live connection: the one of its group leader, which
    /// must carry the caller's stamp (`ESTALE` otherwise). `None` when the
    /// group has none.
    pub fn own(&self, caller: &Stamp<C>) -> Result<Option<u64>, isize> {
        match self.entries.iter().find(|entry| {
            entry.live
                && entry.stamp.leader == caller.leader
                && entry.stamp.image_build_origin.is_some() == caller.image_build_origin.is_some()
        }) {
            None => Ok(None),
            Some(entry) if entry.stamp == *caller => Ok(Some(entry.id)),
            Some(_) => Err(-ESTALE),
        }
    }

    /// As `own`, for a caller that opens a connection when its group has none.
    /// One that differs from the caller in nothing but what the group gave up
    /// since (`narrowed`: then, now) is `None` too, and `open` ends it.
    pub fn own_since(
        &self,
        caller: &Stamp<C>,
        narrowed: impl Fn(&C, &C) -> bool,
    ) -> Result<Option<u64>, isize> {
        let gave_up = self.entries.iter().any(|entry| {
            let now = Stamp {
                creds: caller.creds,
                ..entry.stamp
            };
            entry.live
                && now == *caller
                && entry.stamp != *caller
                && narrowed(&entry.stamp.creds, &caller.creds)
        });
        if gave_up { Ok(None) } else { self.own(caller) }
    }

    pub fn image_build_window(&self, leader: u32) -> Option<&Entry<C, P>> {
        self.entries.iter().find(|entry| {
            entry.live && entry.stamp.leader == leader && entry.stamp.image_build_origin.is_some()
        })
    }

    /// The reference `token` is bound to on connection `id`, if any.
    pub fn bound(&self, id: u64, token: u64) -> Option<u64> {
        self.entries
            .iter()
            .find(|entry| entry.id == id && entry.live)?
            .bindings
            .iter()
            .find(|(bound, _)| *bound == token)
            .map(|(_, reference)| *reference)
    }

    /// The caller's own live connection and the reference the description
    /// `token` is bound to on it. Another group's binding of the same
    /// description is never the caller's (`ENOENT`).
    pub fn binding(&self, caller: &Stamp<C>, token: u64) -> Result<(u64, u64), isize> {
        let id = self.own(caller)?.ok_or(-ENOENT)?;
        let reference = self.bound(id, token).ok_or(-ENOENT)?;
        Ok((id, reference))
    }

    /// The caller's live connection `id`, admitted only with an equal stamp.
    pub fn admit(&mut self, id: u64, caller: &Stamp<C>) -> Result<&mut Entry<C, P>, isize> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.live)
            .ok_or(-ENOENT)?;
        if entry.stamp.leader != caller.leader {
            return Err(-EPERM);
        }
        if entry.stamp != *caller {
            return Err(-ESTALE);
        }
        Ok(entry)
    }

    /// The caller's live connection `id`, mapped in the caller and with
    /// `reference` bound on it: a ring may name it.
    pub fn ringable(
        &mut self,
        id: u64,
        reference: u64,
        caller: &Stamp<C>,
    ) -> Result<&mut Entry<C, P>, isize> {
        let entry = self.admit(id, caller)?;
        if entry.client_window == 0 || !entry.bindings.iter().any(|(_, r)| *r == reference) {
            return Err(-ENOENT);
        }
        Ok(entry)
    }

    /// Record an admitted ring of `reference` for `operation` on `slot` by
    /// thread `waiter` for the server. A slot whose earlier ring still has a
    /// waiter takes none (`EAGAIN`). Returns the server to wake.
    pub fn ring(
        &mut self,
        id: u64,
        slot: usize,
        reference: u64,
        operation: u64,
        caller: &Stamp<C>,
        waiter: u32,
    ) -> Result<u32, isize> {
        if slot >= RING_SLOTS_V1 {
            return Err(-EINVAL);
        }
        let entry = self.ringable(id, reference, caller)?;
        if entry.slots[slot].waiter != 0 {
            return Err(-EAGAIN);
        }
        entry.slots[slot] = Slot {
            rung: Some((reference, operation)),
            waiter,
            answered: false,
            adopting: 0,
            build_ticket: 0,
        };
        entry.rings = entry.rings.saturating_add(1);
        Ok(entry.stamp.server)
    }

    /// Record an admitted adoption of the description `token` the caller
    /// holds, on `slot` of its connection `id` by thread `waiter`: the
    /// connection is mapped in the caller and does not bind `token` yet
    /// (`EEXIST`). The event names the token. Returns the server to wake.
    pub fn ring_adopt(
        &mut self,
        id: u64,
        slot: usize,
        token: u64,
        caller: &Stamp<C>,
        waiter: u32,
    ) -> Result<u32, isize> {
        if slot >= RING_SLOTS_V1 || token == 0 {
            return Err(-EINVAL);
        }
        if caller.image_build_origin.is_some() {
            return Err(-EPERM);
        }
        let entry = self.admit(id, caller)?;
        if entry.client_window == 0 {
            return Err(-ENOENT);
        }
        if entry.bindings.iter().any(|(bound, _)| *bound == token) {
            return Err(-EEXIST);
        }
        if entry.slots[slot].waiter != 0 {
            return Err(-EAGAIN);
        }
        entry.slots[slot] = Slot {
            rung: Some((token, OP_ADOPT_V1)),
            waiter,
            answered: false,
            adopting: token,
            build_ticket: 0,
        };
        entry.rings = entry.rings.saturating_add(1);
        Ok(entry.stamp.server)
    }

    /// Record an admitted ring of the connection itself (kind Network: no
    /// description is bound) for `operation` on `slot` by thread `waiter`:
    /// the caller's live connection `id`, mapped in the caller. A slot whose
    /// earlier ring still has a waiter takes none (`EAGAIN`). The event's
    /// reference word is zero. Returns the server to wake.
    pub fn ring_connection(
        &mut self,
        id: u64,
        slot: usize,
        operation: u64,
        caller: &Stamp<C>,
        waiter: u32,
    ) -> Result<u32, isize> {
        if caller.image_build_origin.is_some()
            || operation == abi::compat_connection::FILES_OP_IMAGE_BUILD_V1
        {
            return Err(-EPERM);
        }
        self.record_connection_ring(id, slot, (0, operation), caller, waiter)
    }

    pub fn ring_image_build(
        &mut self,
        id: u64,
        ticket: u64,
        caller: &Stamp<C>,
    ) -> Result<u32, isize> {
        if ticket == 0 || caller.image_build_origin.is_none() {
            return Err(-EPERM);
        }
        self.record_connection_ring(
            id,
            0,
            (ticket, abi::compat_connection::FILES_OP_IMAGE_BUILD_V1),
            caller,
            caller.leader,
        )
    }

    fn record_connection_ring(
        &mut self,
        id: u64,
        slot: usize,
        (ticket, operation): (u64, u64),
        caller: &Stamp<C>,
        waiter: u32,
    ) -> Result<u32, isize> {
        if slot >= RING_SLOTS_V1 || operation == 0 || waiter == 0 {
            return Err(-EINVAL);
        }
        let entry = self.admit(id, caller)?;
        if entry.client_window == 0 {
            return Err(-ENOENT);
        }
        if entry.slots[slot].waiter != 0 {
            return Err(-EAGAIN);
        }
        entry.slots[slot] = Slot {
            rung: Some((ticket, operation)),
            waiter,
            answered: false,
            adopting: 0,
            build_ticket: ticket,
        };
        entry.rings = entry.rings.saturating_add(1);
        Ok(entry.stamp.server)
    }

    /// The server answers the adoption pending on `slot` of `id`: bind
    /// `reference` (zero declines) to the token the caller held when it
    /// rang, once per ring. Only the connection's own server answers, and
    /// only for a connection of workspace generation `live`. Returns the
    /// connection's stamp and server window, and the binding's outcome.
    pub fn adopt(
        &mut self,
        id: u64,
        slot: usize,
        reference: u64,
        server: u32,
        live: u64,
    ) -> Result<Adopted<C>, isize> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.live)
            .ok_or(-ENOENT)?;
        if entry.stamp.server != server {
            return Err(-EPERM);
        }
        if entry.stamp.scope != live {
            return Err(-ESTALE);
        }
        let state = entry.slots.get_mut(slot).ok_or(-EINVAL)?;
        if state.waiter == 0 || state.answered || state.adopting == 0 {
            return Err(-ENOENT);
        }
        let token = core::mem::take(&mut state.adopting);
        let bound = if reference == 0 {
            Ok(())
        } else if entry.bindings.iter().any(|(held, _)| *held == token) {
            Err(-EEXIST)
        } else {
            Self::bind(entry, token, reference)
        };
        Ok((entry.stamp, entry.server_window, bound))
    }

    /// The server issued `reference` for the description `token` to the
    /// group of its live connection `id` (kind Files): bind it there.
    pub fn issue(&mut self, id: u64, server: u32, token: u64, reference: u64) -> Result<(), isize> {
        if token == 0 || reference == 0 {
            return Err(-EINVAL);
        }
        let entry = self.served_mut(id, server)?;
        if entry.stamp.image_build_origin.is_some() {
            return Err(-EPERM);
        }
        if entry
            .bindings
            .iter()
            .any(|(bound, r)| *bound == token || *r == reference)
        {
            return Err(-EEXIST);
        }
        Self::bind(entry, token, reference)
    }

    /// Connection `id`, live or ended and not yet collected, for its own
    /// server only (kind Network: the sockets of a connection that ended
    /// while a table still holds them stay its server's to ring and retire).
    pub fn held_mut(&mut self, id: u64, server: u32) -> Result<&mut Entry<C, P>, isize> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or(-ENOENT)?;
        if entry.stamp.server != server {
            return Err(-EPERM);
        }
        Ok(entry)
    }

    /// Every connection, live or ended and not yet collected.
    pub fn entries_mut(&mut self) -> core::slice::IterMut<'_, Entry<C, P>> {
        self.entries.iter_mut()
    }

    /// Reserve the client window once for this exact connection. The caller
    /// maps the pages outside the connection guard.
    pub fn begin_client_mapping<Q>(
        &mut self,
        id: u64,
        caller: &Stamp<C>,
        backing: impl FnOnce(&P) -> Q,
    ) -> Result<Option<Q>, isize> {
        let entry = self.admit(id, caller)?;
        if entry.client_window != 0 {
            return Ok(None);
        }
        if entry.mapping {
            return Err(-EAGAIN);
        }
        entry.mapping = true;
        Ok(Some(backing(&entry.pages)))
    }

    pub fn finish_client_mapping(
        &mut self,
        id: u64,
        mapped: Result<u64, isize>,
    ) -> Result<(), isize> {
        let entry = self.get_mut(id).ok_or(-ESTALE)?;
        if !entry.mapping {
            return Err(-ESTALE);
        }
        entry.mapping = false;
        entry.client_window = mapped?;
        Ok(())
    }

    /// The live connection `id`, for its own server only: what the server
    /// may change of it (kind Network: its issued sockets).
    pub fn served_mut(&mut self, id: u64, server: u32) -> Result<&mut Entry<C, P>, isize> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.live)
            .ok_or(-ENOENT)?;
        if entry.stamp.server != server {
            return Err(-EPERM);
        }
        Ok(entry)
    }

    /// The server answered the ring on `slot` of `id`: the thread whose wait
    /// that ends, once per admitted ring (zero when none waits). Only that
    /// connection's own server may answer.
    pub fn wake(&mut self, id: u64, slot: usize, server: u32) -> Result<u32, isize> {
        self.wake_ring(id, slot, server, 0)
    }

    pub fn wake_image_build(
        &mut self,
        id: u64,
        server: u32,
        generation: u64,
        ticket: u64,
    ) -> Result<u32, isize> {
        if ticket == 0 {
            return Err(-EINVAL);
        }
        let entry = self.get(id).ok_or(-ENOENT)?;
        if entry
            .stamp
            .image_build_origin
            .is_none_or(|(_, _, bound)| bound != generation)
        {
            return Err(-ESTALE);
        }
        self.wake_ring(id, 0, server, ticket)
    }

    fn wake_ring(&mut self, id: u64, slot: usize, server: u32, ticket: u64) -> Result<u32, isize> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.live)
            .ok_or(-ENOENT)?;
        if entry.stamp.server != server {
            return Err(-EPERM);
        }
        let slot = entry.slots.get_mut(slot).ok_or(-EINVAL)?;
        if slot.build_ticket != ticket {
            return Err(-ENOENT);
        }
        if slot.waiter == 0 || slot.answered {
            return Ok(0);
        }
        slot.answered = true;
        Ok(slot.waiter)
    }

    /// The thread whose ring on `slot` of `id` waits for its server's answer
    /// (stage 5b-5): only that connection's own server asks, and only before
    /// it answers. A withdrawn or answered ring names no thread (`ENOENT`).
    pub fn ringing(&self, id: u64, slot: usize, server: u32) -> Result<u32, isize> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.live)
            .ok_or(-ENOENT)?;
        if entry.stamp.server != server {
            return Err(-EPERM);
        }
        let slot = entry.slots.get(slot).ok_or(-EINVAL)?;
        if slot.waiter == 0 || slot.answered {
            return Err(-ENOENT);
        }
        Ok(slot.waiter)
    }

    /// The live exec-only waiter whose request carries exactly this ticket.
    pub fn image_build_waiter(&self, id: u64, server: u32, ticket: u64) -> Result<Stamp<C>, isize> {
        let waiter = self.ringing(id, 0, server)?;
        let entry = self.get(id).ok_or(-ENOENT)?;
        if ticket == 0
            || entry.stamp.image_build_origin.is_none()
            || entry.slots[0].build_ticket != ticket
            || waiter != entry.stamp.leader
        {
            return Err(-ENOENT);
        }
        Ok(entry.stamp)
    }

    /// The wait of `waiter` for its ring on `slot` of `id`: an answer ends
    /// it and frees the slot.
    pub fn settle(&mut self, id: u64, slot: usize, waiter: u32) -> Settled {
        let Some(state) = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.live)
            .and_then(|entry| entry.slots.get_mut(slot))
            .filter(|state| waiter != 0 && state.waiter == waiter)
        else {
            return Settled::Ended;
        };
        if !state.answered {
            return Settled::Waiting;
        }
        *state = Slot::default();
        Settled::Answered
    }

    /// `waiter` stopped waiting for its ring on `slot` of `id` (its deadline,
    /// its exit): the slot is freed and a ring the server has not taken yet
    /// is withdrawn, so it is never served.
    pub fn withdraw(&mut self, id: u64, slot: usize, waiter: u32) {
        if let Some(state) = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.slots.get_mut(slot))
            .filter(|state| waiter != 0 && state.waiter == waiter)
        {
            *state = Slot::default();
        }
    }

    /// A live connection with exactly this stamp exists.
    pub fn has_live(&self, stamp: &Stamp<C>) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.live && entry.stamp == *stamp)
    }

    /// Visit each live connection's id and stamp.
    pub fn revoke_peek(&self, mut visit: impl FnMut(u64, &Stamp<C>)) {
        for entry in self.entries.iter().filter(|entry| entry.live) {
            visit(entry.id, &entry.stamp);
        }
    }

    /// End the live connections named in `ids`.
    pub fn revoke_ids(&mut self, ids: &[u64]) -> usize {
        self.revoke_where(|entry| ids.contains(&entry.id))
    }

    /// End every live connection of the group led by `leader` (its exit or
    /// an image replacement).
    pub fn revoke_leader(&mut self, leader: u32) -> usize {
        self.revoke_where(|entry| entry.stamp.leader == leader)
    }

    fn revoke_where(&mut self, mut ends: impl FnMut(&Entry<C, P>) -> bool) -> usize {
        let mut count = 0;
        for entry in self.entries.iter_mut().filter(|entry| entry.live) {
            if ends(entry) {
                entry.live = false;
                count += 1;
            }
        }
        count
    }

    /// A retired description of workspace generation `workspace` is no
    /// longer bound anywhere.
    pub fn forget_token(&mut self, workspace: u64, token: u64) {
        for entry in self
            .entries
            .iter_mut()
            .filter(|entry| entry.stamp.scope == workspace)
        {
            entry.bindings.retain(|(bound, _)| *bound != token);
        }
    }

    /// Fill `events` with each ended connection once, then each admitted
    /// ring of `server` once. Return removed entries for the caller to unmap.
    pub fn poll(&mut self, server: u32, events: &mut [EventV1]) -> (usize, Vec<Entry<C, P>>) {
        self.poll_where(server, events, |_| true)
    }

    /// As `poll`, reporting an ended connection only once `collectable`
    /// admits it (kind Network: once no table holds its bound sockets); until
    /// then it stays, ended, for its server to name.
    pub fn poll_where(
        &mut self,
        server: u32,
        events: &mut [EventV1],
        mut collectable: impl FnMut(&Entry<C, P>) -> bool,
    ) -> (usize, Vec<Entry<C, P>>) {
        let mut count = 0;
        let mut ended = Vec::new();
        let mut index = 0;
        while index < self.entries.len() && count < events.len() {
            let entry = &self.entries[index];
            if entry.live || entry.mapping || !collectable(entry) {
                index += 1;
                continue;
            }
            // Preserve the revocation and its entry for a later poll if its
            // cleanup owner cannot be collected this time.
            if ended.try_reserve(1).is_err() {
                return (count, ended);
            }
            let entry = self.entries.swap_remove(index);
            events[count] = EventV1 {
                kind: EVENT_REVOKED_V1,
                connection: entry.id,
                ..EventV1::default()
            };
            count += 1;
            ended.push(entry);
        }
        for entry in self
            .entries
            .iter_mut()
            .filter(|entry| entry.live && entry.stamp.server == server)
        {
            for (slot, state) in entry.slots.iter_mut().enumerate() {
                let Some(event) = events.get_mut(count) else {
                    return (count, ended);
                };
                if let Some((reference, operation)) = state.rung.take() {
                    *event = EventV1 {
                        kind: EVENT_RUNG_V1,
                        connection: entry.id,
                        reference,
                        operation,
                        slot: slot as u64,
                    };
                    count += 1;
                }
            }
        }
        (count, ended)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Entry<C, P>> {
        self.entries.iter_mut().find(|entry| entry.id == id)
    }

    /// Connection `id`, live or ended and not yet collected.
    pub fn get(&self, id: u64) -> Option<&Entry<C, P>> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}
