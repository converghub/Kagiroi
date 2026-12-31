//! Which connection may use which open description of the workspace, and
//! with what rights. The server issues every file reference to exactly one
//! connection. A request is checked against the connection it arrived on, so
//! a reference issued on another connection, a reference of a closed
//! connection and a write through a read-only reference are refused here,
//! without relying on a Kernel descriptor table having checked the caller.
//!
//! A connection is a channel whose sender the server identifies by the
//! channel itself (stage 5a: one shared request ring per Linux process). A
//! file is registered on it when the existing openat path reaches this server.
//! A fork or SCM_RIGHTS transfer moves references to another connection with
//! a ticket: the issuing connection pins its descriptions, the receiving
//! connection redeems the ticket and gets new references of its own.
//!
//! Stage 5-0 changes no answer: the observing table follows the requests
//! the Kernel has already authorized, treating each Kernel-stamped subject
//! as one implicit connection, and reports the counts as a diagnostic.
//! Stages 5a and 5b-1 (`direct_read.rs`) use a second table with explicit
//! connections, one per Kernel compatibility connection, for the direct fd
//! operations: `register`, `resolve` (with the right of each operation,
//! `Rights::of_ring_operation`), `release` and `close_connection` answer it. Tickets are still
//! exercised by host tests only; the dead_code allowance stays for them.
#![cfg_attr(not(test), allow(dead_code))]

use super::token_map::{FlatMap, Full};
use abi::{
    errno::{EBADF, EBUSY, EINVAL, EMFILE, ENOSYS, EPERM},
    linux_workspace::{WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest},
    vfs_mount::mount_of_root_token,
};
use alloc::vec::Vec;

pub(crate) type ConnectionId = u64;
/// The Linux execution subject at the far end of a connection: the process
/// whose channel it is. The current Kernel path stamps the calling PID.
pub(crate) type Subject = u32;

const MAX_REFERENCES: usize = 1 << 16;
const MAX_CONNECTIONS: usize = 4096;
const MAX_TICKETS: usize = 1024;
/// The exec record carries at most 256 descriptors; a fork ticket matches it.
pub(crate) const MAX_TICKET_ITEMS: usize = 256;
const MAX_TICKETS_PER_ISSUER: usize = 64;
/// Unknown ticket numbers a connection may present before it is refused.
const MAX_FAILED_REDEMPTIONS: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rights(u8);

/// The client removes irrelevant open flags before name resolution. Check
/// that contract here too, before a mount can create or truncate anything.
pub(super) fn path_open(flags: u32) -> Result<bool, isize> {
    use abi::boot_view::{O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_PATH};
    if flags & O_PATH == 0 {
        return Ok(false);
    }
    if flags & !(O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    Ok(true)
}

/// A name-only reference has no data, cursor, mapping or mutation rights.
/// Closing one does not flush a file opened by another description.
pub(super) fn path_operation(request: &WorkspaceRequest<'_>) -> Option<Result<i64, isize>> {
    match request.operation {
        Op::Stat
        | Op::Statx
        | Op::Statfs
        | Op::Getcwd
        | Op::Readlink
        | Op::AccessDescription
        | Op::Close => None,
        Op::Sync if request.header.flags == abi::linux_workspace::SYNC_ON_CLOSE => Some(Ok(0)),
        _ => Some(Err(-EBADF)),
    }
}

impl Rights {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const READ: Self = Self(1);
    pub(crate) const WRITE: Self = Self(2);
    pub(crate) const READ_WRITE: Self = Self(3);

    /// The access mode of an open description. Mode 3 never reaches a mount.
    pub(crate) fn of_open_flags(flags: u32) -> Self {
        if flags & abi::boot_view::O_PATH != 0 {
            return Self::NONE;
        }
        match flags & 3 {
            0 => Self::READ,
            1 => Self::WRITE,
            _ => Self::READ_WRITE,
        }
    }

    /// The right an operation of a compatibility connection needs (stage
    /// 5b-1): reading the file, writing it, or none beyond holding the
    /// reference (its position, metadata and sync, as with the descriptor).
    pub(crate) fn of_ring_operation(op: u64) -> Option<Self> {
        use abi::compat_connection as ring;
        match op {
            ring::OP_READ_V1 | ring::OP_PREAD_V1 | ring::OP_LIST_V1 => Some(Self::READ),
            ring::OP_WRITE_V1 | ring::OP_PWRITE_V1 | ring::OP_TRUNCATE_V1 => Some(Self::WRITE),
            ring::OP_SEEK_V1
            | ring::OP_STAT_V1
            | ring::OP_SYNC_V1
            | ring::OP_DATASYNC_V1
            | ring::OP_LOCK_V1
            | ring::OP_CLOSE_V1
            | ring::OP_STATFS_V1
            | ring::OP_READLINK_V1
            | ring::OP_ACCESS_V1 => Some(Self::NONE),
            ring::OP_MAP_SHARED_V1 => Some(Self::READ),
            _ => None,
        }
    }

    pub(crate) fn contains(self, need: Self) -> bool {
        self.0 & need.0 == need.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The request did not arrive on an open connection.
    UnknownConnection,
    /// Never issued, or already released, retired or dropped with its connection.
    UnknownReference,
    /// Issued to a different connection.
    ForeignReference,
    /// The reference's rights do not include the operation's.
    Access,
    Full,
    /// A peer already has a live connection.
    Busy,
    UnknownTicket,
    /// The ticket names another receiver.
    NotRedeemer,
    /// Too many unknown ticket numbers were presented on this connection.
    Locked,
    /// Bearer tickets need an unguessable key, which this table was not given.
    NoKey,
    InvalidTicket,
    /// The operation's fields cannot be translated by this table.
    Unsupported,
}

impl Refusal {
    pub(crate) fn errno(self) -> isize {
        -match self {
            Self::UnknownConnection
            | Self::UnknownReference
            | Self::ForeignReference
            | Self::Access => EBADF,
            Self::Full => EMFILE,
            Self::Busy => EBUSY,
            Self::UnknownTicket | Self::InvalidTicket | Self::Unsupported => EINVAL,
            Self::NotRedeemer | Self::Locked => EPERM,
            Self::NoKey => ENOSYS,
        }
    }
}

impl From<Full> for Refusal {
    fn from(_: Full) -> Self {
        Self::Full
    }
}

/// Who may redeem a ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Redeemer {
    /// The connection of exactly this subject.
    Peer(Subject),
    /// A connection whose subject was created by this subject (fork, vfork).
    ChildOf(Subject),
    /// Whoever presents the number (SCM_RIGHTS: it travels in the message).
    Bearer,
}

/// Facts about process creation that the lifecycle path owns.
pub(crate) trait Kinship {
    /// The subject that created `subject`, unchanged by later reparenting.
    fn creator_of(&self, subject: Subject) -> Option<Subject>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Released {
    /// Other references or tickets still use the description.
    Shared,
    /// The last use ended; the caller closes this description in the mount.
    Last(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reference {
    connection: ConnectionId,
    token: u64,
    rights: Rights,
}

struct Connection {
    peer: Subject,
    references: u32,
    failed_redemptions: u8,
}

struct Description {
    /// The access mode the description was opened with.
    rights: Rights,
    references: Vec<u64>,
    pins: u32,
}

struct Ticket {
    issuer: Subject,
    redeemer: Redeemer,
    items: Vec<(u64, Rights)>,
    orphaned_at: Option<u64>,
}

/// Counts of the observation of the current Kernel path; diagnostic only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    /// Open, Chdir and Snapshot replies registered on the requester's connection.
    pub registered: u64,
    /// Kernel retirements of a registered description.
    pub retired: u64,
    /// Kernel retirements of a description this table never registered.
    pub retired_unknown: u64,
    /// A use by a subject that had no reference to an existing description
    /// (fork, thread, SCM_RIGHTS or exec inheritance in the Kernel table).
    pub inherited: u64,
    /// A use of a description this table never registered.
    pub unknown_use: u64,
    /// A use the description's own access mode does not allow.
    pub access_disagree: u64,
    pub exited: u64,
    pub sweeps: u64,
    /// Exit observations that answered "still running".
    pub exit_pending: u64,
    /// Exit observations that gave no answer (refused or unavailable).
    pub exit_unknown: u64,
    /// Observation stopped because a table was full or the heap refused.
    pub overflow: u64,
}

pub(crate) struct Custody {
    workspace: Option<WorkspaceIdentity>,
    references: FlatMap<u64, Reference>,
    connections: FlatMap<ConnectionId, Connection>,
    peers: FlatMap<u32, ConnectionId>,
    descriptions: FlatMap<u64, Description>,
    /// Kernel path only: the reference standing for (connection, token).
    observed: FlatMap<(u64, u64), u64>,
    tickets: FlatMap<u64, Ticket>,
    next_reference: u64,
    next_connection: u64,
    ticket_key: Option<[u8; 32]>,
    ticket_counter: u64,
    epoch: u64,
    sweep_cursor: usize,
    /// While observing, descriptions stay until the Kernel retires them.
    observing: bool,
    disabled: bool,
    pub(crate) counters: Counters,
}

/// Append without the infallible allocation that would stop the service.
fn append(into: &mut Vec<u64>, more: Vec<u64>) {
    if into.try_reserve(more.len()).is_ok() {
        into.extend(more);
    }
}

fn is_description(token: u64) -> bool {
    mount_of_root_token(token).is_none()
}

/// Every description a request names, with the rights its operation needs.
/// Directory arguments and lookups need no access right, as with openat.
pub(crate) fn uses(request: &WorkspaceRequest<'_>, mut each: impl FnMut(u64, Rights)) {
    let h = request.header;
    for directory in [h.directory, h.other_directory] {
        if is_description(directory) {
            each(directory, Rights::NONE);
        }
    }
    let handle = match request.operation {
        Op::Read | Op::MapReadSnapshot => Rights::READ,
        Op::Write | Op::Truncate | Op::PunchHole => Rights::WRITE,
        Op::MapShared if h.flags & 2 != 0 => Rights::READ_WRITE,
        Op::MapShared | Op::CopyRange => Rights::READ,
        Op::SyncMapped => {
            for chunk in request.input.chunks_exact(8) {
                let mut word = [0; 8];
                word.copy_from_slice(chunk);
                each(u64::from_le_bytes(word), Rights::NONE);
            }
            Rights::NONE
        }
        _ => Rights::NONE,
    };
    if h.handle != 0 {
        each(h.handle, handle);
    }
    if request.operation == Op::CopyRange {
        each(h.offset, Rights::WRITE);
    }
}

impl Custody {
    pub(crate) const fn new() -> Self {
        Self {
            workspace: None,
            references: FlatMap::new(MAX_REFERENCES),
            connections: FlatMap::new(MAX_CONNECTIONS),
            peers: FlatMap::new(MAX_CONNECTIONS),
            descriptions: FlatMap::new(MAX_REFERENCES),
            observed: FlatMap::new(MAX_REFERENCES),
            tickets: FlatMap::new(MAX_TICKETS),
            next_reference: 1,
            next_connection: 1,
            ticket_key: None,
            ticket_counter: 0,
            epoch: 0,
            sweep_cursor: 0,
            observing: false,
            disabled: false,
            counters: Counters {
                registered: 0,
                retired: 0,
                retired_unknown: 0,
                inherited: 0,
                unknown_use: 0,
                access_disagree: 0,
                exited: 0,
                sweeps: 0,
                exit_pending: 0,
                exit_unknown: 0,
                overflow: 0,
            },
        }
    }

    /// The table for the current Kernel path: it never closes a description.
    pub(crate) const fn observing() -> Self {
        let mut custody = Self::new();
        custody.observing = true;
        custody
    }

    /// Enable bearer tickets. The key must be unknown to every Linux subject.
    pub(crate) fn set_ticket_key(&mut self, key: [u8; 32]) {
        self.ticket_key = (key != [0; 32]).then_some(key);
    }

    pub(crate) fn workspace(&self) -> Option<WorkspaceIdentity> {
        self.workspace
    }

    /// A new workspace generation starts empty; nothing carries over.
    pub(crate) fn bind(&mut self, workspace: Option<WorkspaceIdentity>) {
        if self.workspace != workspace {
            self.references.clear();
            self.connections.clear();
            self.peers.clear();
            self.descriptions.clear();
            self.observed.clear();
            self.tickets.clear();
            self.workspace = workspace;
            self.disabled = false;
        }
    }

    /// The value the next `register` gives. Stage 5a: the server announces
    /// it to the Kernel with the open it answers, then registers it.
    pub(crate) fn next_reference(&self) -> u64 {
        self.next_reference
    }

    pub(crate) fn reference_count(&self) -> usize {
        self.references.len()
    }

    pub(crate) fn connection_count(&self) -> usize {
        self.connections.len()
    }

    /// Descriptions of `mount` this table knows, registered or pinned.
    pub(crate) fn description_count(&self, mount: u16) -> usize {
        self.descriptions
            .iter()
            .filter(|(token, _)| abi::vfs_mount::mount_of_token(*token) == mount)
            .count()
    }

    pub(crate) fn disabled(&self) -> bool {
        self.disabled
    }

    // ---- connections -------------------------------------------------

    pub(crate) fn open_connection(&mut self, peer: Subject) -> Result<ConnectionId, Refusal> {
        if self.peers.contains(peer) {
            return Err(Refusal::Busy);
        }
        self.connections.reserve(1)?;
        self.peers.reserve(1)?;
        let id = self.next_connection;
        self.next_connection += 1;
        self.connections.insert(
            id,
            Connection {
                peer,
                references: 0,
                failed_redemptions: 0,
            },
        )?;
        self.peers.insert(peer, id)?;
        Ok(id)
    }

    pub(crate) fn connection_of(&self, peer: Subject) -> Option<ConnectionId> {
        self.peers.get(peer).copied()
    }

    /// Every reference of the connection ends; tokens whose last use ended
    /// are returned for the caller to close.
    pub(crate) fn close_connection(&mut self, connection: ConnectionId) -> Vec<u64> {
        let Some(entry) = self.connections.remove(connection) else {
            return Vec::new();
        };
        if self.peers.get(entry.peer) == Some(&connection) {
            self.peers.remove(entry.peer);
        }
        let mut dropped = Vec::new();
        let _ = dropped.try_reserve(entry.references as usize);
        let mut ended = Vec::new();
        self.references.drain_where(
            |_, reference| reference.connection != connection,
            |value, reference| {
                if dropped.try_reserve(1).is_ok() {
                    dropped.push((value, reference));
                }
            },
        );
        for (value, reference) in dropped {
            self.observed.remove((connection, reference.token));
            if let Some(Released::Last(token)) = self.unlink(value, reference.token)
                && ended.try_reserve(1).is_ok()
            {
                ended.push(token);
            }
        }
        ended
    }

    // ---- references --------------------------------------------------

    /// Register an opened description for one connection. The rights are the
    /// server's decision (normally the description's own access mode).
    pub(crate) fn register(
        &mut self,
        connection: ConnectionId,
        token: u64,
        rights: Rights,
    ) -> Result<u64, Refusal> {
        if !self.connections.contains(connection) {
            return Err(Refusal::UnknownConnection);
        }
        if !is_description(token) {
            return Err(Refusal::UnknownReference);
        }
        if self
            .descriptions
            .get(token)
            .is_some_and(|description| !description.rights.contains(rights))
        {
            return Err(Refusal::Access);
        }
        self.references.reserve(1)?;
        self.descriptions.reserve(1)?;
        let value = self.next_reference;
        match self.descriptions.get_mut(token) {
            Some(description) => {
                description
                    .references
                    .try_reserve(1)
                    .map_err(|_| Refusal::Full)?;
                description.references.push(value);
            }
            None => {
                let mut references = Vec::new();
                references.try_reserve(1).map_err(|_| Refusal::Full)?;
                references.push(value);
                self.descriptions.insert(
                    token,
                    Description {
                        rights,
                        references,
                        pins: 0,
                    },
                )?;
            }
        }
        self.next_reference += 1;
        self.references.insert(
            value,
            Reference {
                connection,
                token,
                rights,
            },
        )?;
        if let Some(entry) = self.connections.get_mut(connection) {
            entry.references += 1;
        }
        Ok(value)
    }

    /// The description a request on `connection` may use through `reference`.
    pub(crate) fn resolve(
        &self,
        connection: ConnectionId,
        reference: u64,
        need: Rights,
    ) -> Result<u64, Refusal> {
        if !self.connections.contains(connection) {
            return Err(Refusal::UnknownConnection);
        }
        let entry = self
            .references
            .get(reference)
            .ok_or(Refusal::UnknownReference)?;
        if entry.connection != connection {
            return Err(Refusal::ForeignReference);
        }
        if !entry.rights.contains(need) {
            return Err(Refusal::Access);
        }
        Ok(entry.token)
    }

    pub(crate) fn release(
        &mut self,
        connection: ConnectionId,
        reference: u64,
    ) -> Result<Released, Refusal> {
        let token = self.resolve(connection, reference, Rights::NONE)?;
        self.references.remove(reference);
        self.observed.remove((connection, token));
        if let Some(entry) = self.connections.get_mut(connection) {
            entry.references = entry.references.saturating_sub(1);
        }
        Ok(self.unlink(reference, token).unwrap_or(Released::Shared))
    }

    fn unlink(&mut self, reference: u64, token: u64) -> Option<Released> {
        let description = self.descriptions.get_mut(token)?;
        description.references.retain(|value| *value != reference);
        if description.references.is_empty() && description.pins == 0 && !self.observing {
            self.descriptions.remove(token);
            return Some(Released::Last(token));
        }
        Some(Released::Shared)
    }

    /// Translate a request whose description fields carry references issued
    /// on `connection` into the mount's tokens, checking each one's rights.
    pub(crate) fn translate(
        &self,
        connection: ConnectionId,
        request: &WorkspaceRequest<'_>,
    ) -> Result<abi::linux_workspace::WorkspaceRequestHeader, Refusal> {
        if !self.connections.contains(connection) {
            return Err(Refusal::UnknownConnection);
        }
        if request.operation == Op::SyncMapped {
            return Err(Refusal::Unsupported);
        }
        let mut header = request.header;
        let mut failure = None;
        let mut resolved = [(0u64, 0u64); 4];
        let mut count = 0;
        uses(request, |reference, need| {
            if failure.is_some() {
                return;
            }
            match self.resolve(connection, reference, need) {
                Ok(token) => {
                    if let Some(slot) = resolved.get_mut(count) {
                        *slot = (reference, token);
                        count += 1;
                    }
                }
                Err(refusal) => failure = Some(refusal),
            }
        });
        if let Some(refusal) = failure {
            return Err(refusal);
        }
        let lookup = |field: u64| {
            resolved[..count]
                .iter()
                .find(|(reference, _)| *reference == field)
                .map_or(field, |(_, token)| *token)
        };
        header.handle = lookup(header.handle);
        header.directory = lookup(header.directory);
        header.other_directory = lookup(header.other_directory);
        if request.operation == Op::CopyRange {
            header.offset = lookup(header.offset);
        }
        Ok(header)
    }

    // ---- tickets -----------------------------------------------------

    fn ticket_number(&mut self, issuer: Subject) -> Result<u64, Refusal> {
        for _ in 0..4 {
            self.ticket_counter += 1;
            let number = match self.ticket_key {
                None => self.ticket_counter,
                Some(key) => {
                    use sha2::Digest;
                    let mut hash = sha2::Sha256::new();
                    hash.update(key);
                    hash.update(self.ticket_counter.to_le_bytes());
                    hash.update(issuer.to_le_bytes());
                    let digest = hash.finalize();
                    let mut word = [0; 8];
                    word.copy_from_slice(&digest[..8]);
                    u64::from_le_bytes(word)
                }
            };
            if number != 0 && !self.tickets.contains(number) {
                return Ok(number);
            }
        }
        Err(Refusal::Full)
    }

    /// Pin the descriptions behind `references` of `connection` for one
    /// receiver. The issuing connection keeps its own references.
    pub(crate) fn issue(
        &mut self,
        connection: ConnectionId,
        references: &[u64],
        redeemer: Redeemer,
    ) -> Result<u64, Refusal> {
        let issuer = self
            .connections
            .get(connection)
            .ok_or(Refusal::UnknownConnection)?
            .peer;
        if references.is_empty() || references.len() > MAX_TICKET_ITEMS {
            return Err(Refusal::InvalidTicket);
        }
        if redeemer == Redeemer::Bearer && self.ticket_key.is_none() {
            return Err(Refusal::NoKey);
        }
        if self
            .tickets
            .iter()
            .filter(|(_, ticket)| ticket.issuer == issuer && ticket.orphaned_at.is_none())
            .count()
            >= MAX_TICKETS_PER_ISSUER
        {
            return Err(Refusal::Full);
        }
        let mut items = Vec::new();
        items
            .try_reserve_exact(references.len())
            .map_err(|_| Refusal::Full)?;
        for &reference in references {
            let token = self.resolve(connection, reference, Rights::NONE)?;
            let rights = self
                .references
                .get(reference)
                .map_or(Rights::NONE, |entry| entry.rights);
            items.push((token, rights));
        }
        self.tickets.reserve(1)?;
        let number = self.ticket_number(issuer)?;
        for (token, _) in &items {
            if let Some(description) = self.descriptions.get_mut(*token) {
                description.pins += 1;
            }
        }
        self.tickets.insert(
            number,
            Ticket {
                issuer,
                redeemer,
                items,
                orphaned_at: None,
            },
        )?;
        Ok(number)
    }

    fn may_redeem(&self, ticket: &Ticket, peer: Subject, kin: &dyn Kinship) -> bool {
        match ticket.redeemer {
            Redeemer::Peer(subject) => subject == peer,
            Redeemer::ChildOf(parent) => parent != peer && kin.creator_of(peer) == Some(parent),
            Redeemer::Bearer => true,
        }
    }

    fn ticket_for(
        &mut self,
        connection: ConnectionId,
        number: u64,
        kin: &dyn Kinship,
        issuer_may_act: bool,
    ) -> Result<(), Refusal> {
        let entry = self
            .connections
            .get(connection)
            .ok_or(Refusal::UnknownConnection)?;
        if entry.failed_redemptions >= MAX_FAILED_REDEMPTIONS {
            return Err(Refusal::Locked);
        }
        let peer = entry.peer;
        let Some(ticket) = self.tickets.get(number) else {
            if let Some(entry) = self.connections.get_mut(connection) {
                entry.failed_redemptions += 1;
            }
            return Err(Refusal::UnknownTicket);
        };
        if (issuer_may_act && ticket.issuer == peer) || self.may_redeem(ticket, peer, kin) {
            Ok(())
        } else {
            Err(Refusal::NotRedeemer)
        }
    }

    /// Give the receiving connection its own references, in ticket order.
    pub(crate) fn redeem(
        &mut self,
        connection: ConnectionId,
        number: u64,
        kin: &dyn Kinship,
    ) -> Result<Vec<u64>, Refusal> {
        self.ticket_for(connection, number, kin, false)?;
        let ticket = self.tickets.get(number).ok_or(Refusal::UnknownTicket)?;
        let count = ticket.items.len();
        // Reserve every allocation first, so redemption is all or nothing.
        let mut demand: Vec<(u64, usize)> = Vec::new();
        demand.try_reserve_exact(count).map_err(|_| Refusal::Full)?;
        for (token, _) in &ticket.items {
            match demand.iter_mut().find(|(seen, _)| seen == token) {
                Some((_, n)) => *n += 1,
                None => demand.push((*token, 1)),
            }
        }
        let mut issued = Vec::new();
        issued.try_reserve_exact(count).map_err(|_| Refusal::Full)?;
        self.references.reserve(count)?;
        for (token, n) in demand {
            self.descriptions
                .get_mut(token)
                .ok_or(Refusal::UnknownReference)?
                .references
                .try_reserve(n)
                .map_err(|_| Refusal::Full)?;
        }
        let ticket = self.tickets.remove(number).ok_or(Refusal::UnknownTicket)?;
        for (token, rights) in ticket.items {
            if let Some(description) = self.descriptions.get_mut(token) {
                description.pins = description.pins.saturating_sub(1);
            }
            issued.push(self.register(connection, token, rights)?);
        }
        Ok(issued)
    }

    /// Drop an unredeemed ticket (a failed fork, a discarded message).
    pub(crate) fn discard(
        &mut self,
        connection: ConnectionId,
        number: u64,
        kin: &dyn Kinship,
    ) -> Result<Vec<u64>, Refusal> {
        self.ticket_for(connection, number, kin, true)?;
        let ticket = self.tickets.remove(number).ok_or(Refusal::UnknownTicket)?;
        Ok(self.unpin(ticket))
    }

    fn unpin(&mut self, ticket: Ticket) -> Vec<u64> {
        let mut ended = Vec::new();
        for (token, _) in ticket.items {
            let last = self.descriptions.get_mut(token).is_some_and(|description| {
                description.pins = description.pins.saturating_sub(1);
                description.pins == 0 && description.references.is_empty()
            });
            if last && !self.observing {
                self.descriptions.remove(token);
                if ended.try_reserve(1).is_ok() {
                    ended.push(token);
                }
            }
        }
        ended
    }

    // ---- exits -------------------------------------------------------

    /// The subject has exited: its connection closes, tickets addressed to it
    /// can never be redeemed, and tickets it issued stay redeemable for one
    /// more sweep (a child may still be starting).
    pub(crate) fn forget(&mut self, peer: Subject) -> Vec<u64> {
        let mut ended = match self.connection_of(peer) {
            Some(connection) => self.close_connection(connection),
            None => Vec::new(),
        };
        let epoch = self.epoch;
        let mut dead = Vec::new();
        for (number, ticket) in self.tickets.iter() {
            if ticket.redeemer == Redeemer::Peer(peer) && dead.try_reserve(1).is_ok() {
                dead.push(number);
            }
        }
        for number in dead {
            if let Some(ticket) = self.tickets.remove(number) {
                append(&mut ended, self.unpin(ticket));
            }
        }
        let mut orphaned = Vec::new();
        for (number, ticket) in self.tickets.iter() {
            if ticket.issuer == peer
                && ticket.orphaned_at.is_none()
                && orphaned.try_reserve(1).is_ok()
            {
                orphaned.push(number);
            }
        }
        for number in orphaned {
            if let Some(ticket) = self.tickets.get_mut(number) {
                ticket.orphaned_at = Some(epoch);
            }
        }
        self.counters.exited += 1;
        ended
    }

    /// Visit at most `budget` connected subjects. `observe` answers like
    /// `crate::syscall::observe_exit_status`: an exit status or NotFound
    /// means exited; a live or unknown answer keeps the subject.
    pub(crate) fn sweep(
        &mut self,
        budget: usize,
        mut observe: impl FnMut(Subject) -> crate::Result<Option<i32>>,
    ) -> Vec<u64> {
        let mut ended = Vec::new();
        let epoch = self.epoch;
        let mut stale = Vec::new();
        for (number, ticket) in self.tickets.iter() {
            if ticket.orphaned_at.is_some_and(|at| at < epoch) && stale.try_reserve(1).is_ok() {
                stale.push(number);
            }
        }
        for number in stale {
            if let Some(ticket) = self.tickets.remove(number) {
                append(&mut ended, self.unpin(ticket));
            }
        }
        self.epoch += 1;
        let mut batch = [0u32; 16];
        let take = budget.min(batch.len());
        let (count, cursor) = self.peers.keys_from(self.sweep_cursor, &mut batch[..take]);
        self.sweep_cursor = cursor;
        self.counters.sweeps += 1;
        for &peer in &batch[..count] {
            match observe(peer) {
                Ok(Some(_)) | Err(crate::Error::NotFound) => {
                    append(&mut ended, self.forget(peer));
                }
                Ok(None) => self.counters.exit_pending += 1,
                Err(_) => self.counters.exit_unknown += 1,
            }
        }
        ended
    }

    // ---- observation of the current Kernel path ----------------------

    fn implicit_connection(&mut self, subject: Subject) -> Option<ConnectionId> {
        if let Some(connection) = self.connection_of(subject) {
            return Some(connection);
        }
        match self.open_connection(subject) {
            Ok(connection) => Some(connection),
            Err(_) => {
                self.overflow();
                None
            }
        }
    }

    fn overflow(&mut self) {
        self.counters.overflow += 1;
        self.disabled = true;
    }

    /// Check every description a Kernel-authorized request names against the
    /// subject's implicit connection. A missing reference to a registered
    /// description is inheritance the Kernel resolved; it is adopted, so the
    /// next use is checked like any other. Nothing is refused.
    pub(crate) fn observe_request(&mut self, subject: Subject, request: &WorkspaceRequest<'_>) {
        if self.disabled || Some(request.header.workspace) != self.workspace {
            return;
        }
        // A longer SyncMapped list names only descriptions already mapped;
        // its first entries stand for it.
        let mut named = [(0u64, Rights::NONE); 4];
        let mut count = 0;
        uses(request, |token, need| {
            if let Some(slot) = named.get_mut(count) {
                *slot = (token, need);
                count += 1;
            }
        });
        let Some(connection) = self.implicit_connection(subject) else {
            return;
        };
        for &(token, need) in &named[..count] {
            if let Some(&reference) = self.observed.get((connection, token)) {
                if self.resolve(connection, reference, need).is_err() {
                    self.counters.access_disagree += 1;
                }
                continue;
            }
            let Some(rights) = self.descriptions.get(token).map(|d| d.rights) else {
                self.counters.unknown_use += 1;
                continue;
            };
            if !rights.contains(need) {
                self.counters.access_disagree += 1;
            }
            self.counters.inherited += 1;
            self.adopt(connection, token, rights);
        }
    }

    fn adopt(&mut self, connection: ConnectionId, token: u64, rights: Rights) {
        if self.observed.reserve(1).is_err() {
            return self.overflow();
        }
        match self.register(connection, token, rights) {
            Ok(reference) => {
                let _ = self.observed.insert((connection, token), reference);
            }
            Err(_) => self.overflow(),
        }
    }

    /// Register what a successful reply gave the subject.
    pub(crate) fn observe_reply(
        &mut self,
        subject: Subject,
        request: &WorkspaceRequest<'_>,
        value: i64,
    ) {
        if self.disabled || Some(request.header.workspace) != self.workspace || value <= 0 {
            return;
        }
        let rights = match request.operation {
            Op::Open => Rights::of_open_flags(request.header.flags),
            Op::Chdir | Op::Snapshot => Rights::READ,
            _ => return,
        };
        let token = value as u64;
        let Some(connection) = self.implicit_connection(subject) else {
            return;
        };
        if self.descriptions.contains(token) {
            // A description opened twice under one token cannot happen.
            self.counters.access_disagree += 1;
            return;
        }
        self.counters.registered += 1;
        self.adopt(connection, token, rights);
    }

    /// The Kernel dropped the last descriptor of `token` anywhere.
    pub(crate) fn observe_retired(&mut self, token: u64) {
        let Some(description) = self.descriptions.remove(token) else {
            self.counters.retired_unknown += 1;
            return;
        };
        self.counters.retired += 1;
        for reference in description.references {
            if let Some(entry) = self.references.remove(reference) {
                self.observed.remove((entry.connection, token));
                if let Some(connection) = self.connections.get_mut(entry.connection) {
                    connection.references = connection.references.saturating_sub(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
