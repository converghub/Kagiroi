//! Stages 5a, 5b-1, 5b-2, 5b-4 and 5b-5: a workspace description's fd
//! operations over the Kernel's compatibility connection
//! (`abi::compat_connection`).
//!
//! The first open goes the existing way: the Kernel checks the caller, its
//! workspace and namespace, and projects `Open` here. While answering it the
//! server announces a file reference for the description; the Kernel binds
//! it to the connection of that request's origin (creating the connection's
//! pages the first time) and the server registers the same reference on the
//! connection in its own table, with the rights of the open. A later
//! operation on that descriptor (read, pread64, write, pwrite64, lseek,
//! fstat, getdents64, ftruncate, fsync, fdatasync) is a request in one of the
//! connection's slots. The Kernel admits the ring only for the caller's own
//! descriptor bound on the caller's live connection and reports which
//! reference and operation it admitted; the server serves a request only
//! when the slot names that reference and that operation and its table has
//! the reference on that connection. A right the description lacks is the
//! operation's own errno, as the mount answers it (stage 5b-4: the client
//! does not go back to the Kernel's projection); anything else is refused
//! and the client adopts the description again. A served request runs the mount operation the Kernel's
//! projection of the same call runs (the same header), so data, results,
//! errors and the description's position agree on both paths. The owner of a
//! stat answer is the connection's stamped effective uid and gid, as the
//! Kernel's completion writes it. The ringing thread waits in the Kernel
//! until the server is done with the ring: every rung slot is answered
//! (`SERVICE_OP_WAKE_V1`) after its response words, even when nothing was
//! served, so no thread waits for the Kernel's deadline.
//!
//! Stage 5b-2: a description a process holds without having opened it (a
//! fork child's, an exec'd image's, one received with SCM_RIGHTS) is bound
//! by adoption. The Kernel admits an adopting ring only for a workspace
//! description of the caller's own table and names its token in the event;
//! the server answers with a reference of its own for exactly that token on
//! that connection (`SERVICE_OP_ADOPT_V1`), registered with the rights of
//! the description's own access mode, as an open of it would be. A token the
//! mount does not have, or one of another mount, is declined.
//!
//! Stage 5b-5: the persistent home's descriptions (mount 1) are bound, adopted
//! and served the same way as the temporary mount's; the home's mount answers
//! a request as it answers its projection (the same header, its own access
//! mode checks and its own sync to the page device). So are the read-only
//! FIDO view's (`/sys`, mount 2): its answers depend on the Kernel's FIDO
//! grant of the subject, which the view asks about the ring's waiting thread
//! (`SERVICE_OP_RING_FIDO_FACTS_V1`; the header's request id names the ring,
//! `ring_request_id`). It reports its files' own owner and answers every
//! refusal itself, as for its projection.
use super::custody::{Custody, Refusal, Rights};
use super::stat_owner::{self, WorkspaceOwner};
use abi::compat_connection as ring;
use abi::linux_workspace::{self as wire, WorkspaceOperation as Op, WorkspaceRequestHeader};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Events read from the Kernel per poll.
const EVENTS_PER_POLL: usize = 16;

pub(super) struct Window {
    connection: u64,
    base: usize,
    last_seq: [u64; ring::RING_SLOTS_V1],
    owner: WorkspaceOwner,
    /// The workspace the Kernel stamped the connection with.
    workspace: wire::WorkspaceIdentity,
    /// What its group may not do with names (`abi::withheld`).
    withheld: u32,
}

pub(super) struct Direct {
    custody: Custody,
    /// Stage 5c-4: the record locks of the workspace's files, held by the
    /// groups of the connections (their numbers).
    locks: super::record_locks::RecordLocks,
    windows: Vec<Window>,
    buffer: Vec<u8>,
    pub(super) counters: Counters,
    next_report: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counters {
    pub bound: u64,
    pub connect_failed: u64,
    pub served: u64,
    pub refused: u64,
    pub revoked: u64,
    /// Served requests per operation (`abi::compat_connection::OP_*`).
    pub served_ops: [u64; ring::OPS_V1],
    /// Adoptions answered with a reference, and declined ones.
    pub adopted: u64,
    pub adopt_declined: u64,
}

/// The request words of one slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Request {
    pub seq: u64,
    pub op: u64,
    pub reference: u64,
    pub offset: u64,
    pub length: u64,
    pub arg: u64,
}

/// A connection's pages as the server sees them. Every word may change
/// under the server: it is read once and checked before use.
pub(super) struct Pages {
    base: *mut u8,
}

impl Pages {
    /// # Safety
    /// `base` maps `ring::RING_BYTES_V1` writable bytes for the call's life.
    pub(super) unsafe fn at(base: usize) -> Self {
        Self {
            base: base as *mut u8,
        }
    }

    fn word(&self, index: usize) -> &AtomicU64 {
        assert!((index + 1) * 8 <= ring::RING_PAGE_BYTES_V1);
        // SAFETY: an aligned word of the control page (see `at`).
        unsafe { &*(self.base.add(index * 8) as *const AtomicU64) }
    }

    fn slot_word(&self, slot: usize, word: usize) -> &AtomicU64 {
        self.word(ring::slot_word_v1(slot, word))
    }

    pub(super) fn request(&self, slot: usize) -> Request {
        let seq = self
            .slot_word(slot, ring::SLOT_REQUEST_SEQ_V1)
            .load(Ordering::Acquire);
        let field = |word| self.slot_word(slot, word).load(Ordering::Relaxed);
        Request {
            seq,
            op: field(ring::SLOT_REQUEST_OP_V1),
            reference: field(ring::SLOT_REQUEST_REFERENCE_V1),
            offset: field(ring::SLOT_REQUEST_OFFSET_V1),
            length: field(ring::SLOT_REQUEST_LENGTH_V1),
            arg: field(ring::SLOT_REQUEST_ARG_V1),
        }
    }

    /// The request bytes the Kernel copied into the slot's window, copied
    /// once more into the server's own memory before any use.
    pub(super) fn input(&self, slot: usize, into: &mut [u8]) {
        let len = into.len().min(ring::SLOT_DATA_BYTES_V1);
        // SAFETY: the slot's data window lies inside the pages (see `at`).
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.base.add(ring::slot_data_offset_v1(slot)),
                into.as_mut_ptr(),
                len,
            );
        }
    }

    /// Publish a result: the data first, then the result, then the sequence.
    pub(super) fn respond(&self, slot: usize, op: u64, seq: u64, result: i64, data: &[u8]) {
        let data = &data[..data.len().min(ring::SLOT_DATA_BYTES_V1)];
        // SAFETY: the slot's data window lies inside the pages (see `at`).
        unsafe {
            core::ptr::copy_nonoverlapping(
                data.as_ptr(),
                self.base.add(ring::slot_data_offset_v1(slot)),
                data.len(),
            );
        }
        if result == ring::RESULT_REFUSED_V1 {
            self.word(ring::WORD_REFUSED_V1)
                .fetch_add(1, Ordering::Relaxed);
        } else {
            self.word(ring::WORD_SERVED_V1)
                .fetch_add(1, Ordering::Relaxed);
            if (op as usize) < ring::OPS_V1 {
                self.word(ring::WORD_SERVED_OPS_V1 + op as usize)
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        self.slot_word(slot, ring::SLOT_RESPONSE_RESULT_V1)
            .store(result as u64, Ordering::Relaxed);
        self.slot_word(slot, ring::SLOT_RESPONSE_SEQ_V1)
            .store(seq, Ordering::Release);
    }

    /// The client's own diagnostic counters (busy, abandoned).
    fn client_counters(&self) -> (u64, u64) {
        (
            self.word(ring::WORD_BUSY_V1).load(Ordering::Relaxed),
            self.word(ring::WORD_ABANDONED_V1).load(Ordering::Relaxed),
        )
    }

    fn mark(&self) {
        self.word(ring::WORD_MAGIC_V1)
            .store(ring::RING_MAGIC_V1, Ordering::Release);
    }
}

/// What one admitted ring asks for, after every check that does not touch
/// the file: the description token and the length of the operation's
/// buffer, or the refusal.
pub(super) fn admit(
    custody: &Custody,
    connection: u64,
    admitted: (u64, u64),
    request: &Request,
) -> Result<(u64, usize), i64> {
    let refused = Err(ring::RESULT_REFUSED_V1);
    if (request.reference, request.op) != admitted {
        return refused;
    }
    let (Some(need), Some(usage)) = (
        Rights::of_ring_operation(request.op),
        ring::buffer_use_v1(request.op),
    ) else {
        return refused;
    };
    let Some(peer) = custody_peer(connection) else {
        return refused;
    };
    let Some(local) = custody.connection_of(peer) else {
        return refused;
    };
    let token = match custody.resolve(local, request.reference, need) {
        Ok(token) => token,
        // Only a write-only file answers ENOTDIR. A path handle cannot
        // list even when its object really is a directory.
        Err(Refusal::Access)
            if request.op == ring::OP_LIST_V1
                && custody
                    .resolve(local, request.reference, Rights::WRITE)
                    .is_err() =>
        {
            return Err(-(abi::errno::EBADF as i64));
        }
        // The description lacks the right: its own answer (stage 5b-4).
        Err(Refusal::Access) => return Err(missing_right(request.op)),
        Err(_) => return refused,
    };
    // An empty transfer is asked too: the description answers it.
    let length = match usage {
        ring::BufferUse::None => 0,
        ring::BufferUse::Output | ring::BufferUse::Input => {
            match ring::ring_length_v1(request.length) {
                Some(length) => length,
                None => return refused,
            }
        }
    };
    Ok((token, length))
}

/// The mount's answer to an operation its description's access mode does
/// not allow, as the Kernel's projection of the same call got it: a read of
/// a write-only description, a write or a truncation of a read-only one is
/// `EBADF`; a listing of a write-only one (never a directory) `ENOTDIR`.
/// The reference's rights are the description's access mode.
pub(super) const fn missing_right(op: u64) -> i64 {
    if op == ring::OP_LIST_V1 {
        -(abi::errno::ENOTDIR as i64)
    } else {
        -(abi::errno::EBADF as i64)
    }
}

/// A ring's request id in a direct request's header (stage 5b-5): the
/// connection and the slot of the ring it answers, tagged so that it is never
/// a projected request's id. Only the FIDO view reads it, to ask the Kernel
/// about the ring's waiting thread.
pub(super) const fn ring_request_id(connection: u64, slot: usize) -> u64 {
    RING_REQUEST | (connection << 8) | (slot as u64 & 0xff)
}

/// The ring (connection, slot) a direct request answers, or `None` for a
/// projected request's id.
pub(super) const fn ring_of_request(id: u64) -> Option<(u64, u64)> {
    if id & RING_REQUEST == 0 {
        None
    } else {
        Some(((id & !RING_REQUEST) >> 8, id & 0xff))
    }
}

const RING_REQUEST: u64 = 1 << 63;

/// The rights a reference of `token` gets: the description's access mode, as
/// an open of it registers. The read-only FIDO view answers every operation
/// its descriptions refuse itself (a write `EBADF`, a truncation or fsync
/// `EACCES`) as for its projection, and mutates nothing: its references get
/// both rights so that its own answer is the one the caller sees.
fn rights_of(token: u64, flags: u32) -> Rights {
    if abi::vfs_mount::mount_of_token(token) == super::fido_sysfs::MOUNT {
        Rights::READ_WRITE
    } else {
        Rights::of_open_flags(flags)
    }
}

/// Whether the stat of `token` carries the connection's stamped owner: a
/// writable mount's files belong to the workspace's owner; the read-only
/// FIDO view reports its own (the Kernel's completion of its projection
/// does not rewrite it).
fn stamps_owner(token: u64) -> bool {
    abi::vfs_mount::mount_of_token(token) != super::fido_sysfs::MOUNT
}

/// The header of the Kernel's projection of the same call on the same
/// description (`kernel/src/compat/linux/workspace_io.rs`, the fd I/O and
/// the empty-name stat arms): the same operation, offset and flags, for the
/// ring on `slot` of `connection`.
pub(super) fn header(
    workspace: wire::WorkspaceIdentity,
    token: u64,
    request: &Request,
    length: usize,
    (connection, slot): (u64, usize),
) -> Option<WorkspaceRequestHeader> {
    let mut header = WorkspaceRequestHeader {
        version: wire::VERSION,
        operation: 0,
        subject_pid: workspace.root_pid,
        workspace,
        // The ring it answers (nonzero, as a frame needs).
        request_id: ring_request_id(connection, slot),
        handle: token,
        offset: 0,
        flags: 0,
        first_len: 0,
        second_len: 0,
        input_len: 0,
        output_limit: 0,
        directory: 0,
        other_directory: 0,
    };
    let (op, positioned) = match request.op {
        ring::OP_READ_V1 => (Op::Read, false),
        ring::OP_PREAD_V1 => (Op::Read, true),
        ring::OP_WRITE_V1 => (Op::Write, false),
        ring::OP_PWRITE_V1 => (Op::Write, true),
        ring::OP_SEEK_V1 => {
            header.offset = request.offset;
            header.flags = request.arg as u32;
            (Op::Seek, false)
        }
        ring::OP_STAT_V1 => {
            header.flags = request.arg as u32;
            header.output_limit = ring::STAT_BYTES_V1 as u32;
            (Op::Stat, false)
        }
        ring::OP_LIST_V1 => {
            header.output_limit = length as u32;
            (Op::List, false)
        }
        ring::OP_TRUNCATE_V1 => {
            header.offset = request.offset;
            header.flags = request.offset as u32;
            (Op::Truncate, false)
        }
        ring::OP_SYNC_V1 | ring::OP_DATASYNC_V1 => (Op::Sync, false),
        // A closing descriptor's sync is a close's (stage 5c-4).
        ring::OP_CLOSE_V1 => {
            header.flags = wire::SYNC_ON_CLOSE;
            (Op::Sync, false)
        }
        ring::OP_STATFS_V1 => {
            header.output_limit = wire::STATFS_BYTES as u32;
            (Op::Statfs, false)
        }
        ring::OP_READLINK_V1 => {
            header.output_limit = length.min(wire::PATH_MAX) as u32;
            (Op::Readlink, false)
        }
        ring::OP_ACCESS_V1 => {
            header.flags = request.arg as u32;
            header.offset = request.offset;
            (Op::AccessDescription, false)
        }
        ring::OP_MAP_SHARED_V1 => {
            header.flags = request.arg as u32;
            header.offset = request.offset;
            header.input_len = length as u32;
            (Op::MapShared, false)
        }
        _ => return None,
    };
    if matches!(op, Op::Read | Op::Write) {
        if positioned {
            header.flags = 1;
            header.offset = request.offset;
        }
        if op == Op::Read {
            header.output_limit = length as u32;
        } else {
            header.input_len = length as u32;
        }
    }
    header.operation = op as u16;
    Some(header)
}

/// Custody subjects are the Kernel's connection numbers.
fn custody_peer(connection: u64) -> Option<u32> {
    u32::try_from(connection).ok().filter(|peer| *peer != 0)
}

impl Direct {
    pub(super) const fn new() -> Self {
        Self {
            custody: Custody::observing(),
            locks: super::record_locks::RecordLocks::new(),
            windows: Vec::new(),
            buffer: Vec::new(),
            counters: Counters {
                bound: 0,
                connect_failed: 0,
                served: 0,
                refused: 0,
                revoked: 0,
                served_ops: [0; ring::OPS_V1],
                adopted: 0,
                adopt_declined: 0,
            },
            next_report: 1,
        }
    }

    /// Kind Files (stage 5c): a server of the files mount, whose custody
    /// belongs to `files` for good.
    pub(super) fn for_files(files: wire::WorkspaceIdentity) -> Self {
        let mut direct = Self::new();
        direct.custody.bind(Some(files));
        direct
    }

    /// Whether the window of `connection` is known.
    pub(super) fn knows(&self, connection: u64) -> bool {
        self.windows.iter().any(|w| w.connection == connection)
    }

    /// Keep the window of the connection the Kernel described.
    pub(super) fn learn_connection(&mut self, info: &ring::ConnectInfoV1) -> bool {
        self.learn(info).is_some()
    }

    /// The request of a name ring on `slot` of `connection` with the bytes
    /// the client wrote (`into`, at most its length), once per sequence.
    pub(super) fn take_name_request(
        &mut self,
        connection: u64,
        slot: usize,
        into: &mut Vec<u8>,
    ) -> Option<Request> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.connection == connection && slot < ring::RING_SLOTS_V1)?;
        // SAFETY: see `learn`.
        let pages = unsafe { Pages::at(window.base) };
        let request = pages.request(slot);
        if request.seq == 0 || request.seq == window.last_seq[slot] {
            return None;
        }
        window.last_seq[slot] = request.seq;
        let length = ring::ring_length_v1(request.length)?;
        into.clear();
        into.try_reserve(length).ok()?;
        into.resize(length, 0);
        pages.input(slot, into);
        Some(request)
    }

    /// Answer a name ring taken with `take_name_request`.
    pub(super) fn answer_name(
        &self,
        connection: u64,
        slot: usize,
        request: &Request,
        result: i64,
        data: &[u8],
    ) {
        if let Some(window) = self.windows.iter().find(|w| w.connection == connection) {
            // SAFETY: see `learn`.
            unsafe { Pages::at(window.base) }.respond(slot, request.op, request.seq, result, data);
        }
    }

    /// The description token of a directory `reference` the server issued
    /// on `connection` (zero: the mount's root).
    pub(super) fn directory_token(&self, connection: u64, reference: u64) -> Option<u64> {
        if reference == 0 {
            return Some(0);
        }
        let local = self.custody.connection_of(custody_peer(connection)?)?;
        self.custody.resolve(local, reference, Rights::NONE).ok()
    }

    /// An open file on this connection, with the right to read it.
    pub(super) fn readable_token(&self, connection: u64, reference: u64) -> Option<u64> {
        let local = self.custody.connection_of(custody_peer(connection)?)?;
        self.custody.resolve(local, reference, Rights::READ).ok()
    }

    /// Register a reference for the description `token` opened with `flags`
    /// on `connection`; `None` when the table cannot give one.
    pub(super) fn register_open(&mut self, connection: u64, token: u64, flags: u32) -> Option<u64> {
        let local = self.custody.connection_of(custody_peer(connection)?)?;
        self.custody
            .register(local, token, rights_of(token, flags))
            .ok()
    }

    /// Stage 5c-1: the workspace whose names a workspace connection asks
    /// for. A new generation starts the custody anew (`Custody::bind`).
    pub(super) fn bind_workspace(&mut self, workspace: wire::WorkspaceIdentity) {
        self.custody.bind(Some(workspace));
    }

    /// The workspace the custody belongs to.
    pub(super) fn workspace(&self) -> Option<wire::WorkspaceIdentity> {
        self.custody.workspace()
    }

    /// The workspace and the stamped owner of the known `connection`.
    pub(super) fn stamp_of(
        &self,
        connection: u64,
    ) -> Option<(wire::WorkspaceIdentity, WorkspaceOwner)> {
        self.windows
            .iter()
            .find(|w| w.connection == connection)
            .map(|w| (w.workspace, w.owner))
    }

    /// What the group of `connection` may not do with names, as the Kernel
    /// stamped it; everything for a connection never described.
    pub(super) fn withheld(&self, connection: u64) -> u32 {
        self.windows
            .iter()
            .find(|w| w.connection == connection)
            .map_or(abi::withheld::ALL, |w| w.withheld)
    }

    /// Tell every known connection the generation of the route table.
    pub(super) fn publish_routes(&self, generation: u64) {
        for window in &self.windows {
            // SAFETY: see `learn`.
            unsafe { Pages::at(window.base) }
                .word(ring::WORD_ROUTES_V1)
                .store(generation, Ordering::Release);
        }
    }

    /// Kind Files, the overlay: the changed directories' table and its
    /// generation in every known connection's control page (the bits
    /// first; a client reads the generation after them).
    pub(super) fn publish_changed(&self, generation: u64, bits: &[u64; ring::CHANGED_WORDS_V1]) {
        for window in &self.windows {
            // SAFETY: see `learn`.
            let pages = unsafe { Pages::at(window.base) };
            for (index, word) in bits.iter().enumerate() {
                pages
                    .word(ring::WORD_CHANGED_V1 + 1 + index)
                    .store(*word, Ordering::Relaxed);
            }
            pages
                .word(ring::WORD_CHANGED_V1)
                .store(generation, Ordering::Release);
        }
    }

    /// A reference whose description never reached the client.
    pub(super) fn release_reference(&mut self, connection: u64, reference: u64) {
        if let Some(local) = custody_peer(connection).and_then(|p| self.custody.connection_of(p)) {
            let _ = self.custody.release(local, reference);
        }
    }

    /// Announce a reference for `token` opened with `flags`, let `connect`
    /// bind it to a connection, then register it: the projected open of
    /// stages 5a to 5c, which the tests still use to set up a binding.
    #[cfg(test)]
    pub(super) fn bind(
        &mut self,
        workspace: wire::WorkspaceIdentity,
        token: u64,
        flags: u32,
        connect: impl FnOnce(u64) -> Result<ring::ConnectInfoV1, isize>,
    ) -> Option<(u64, u64)> {
        self.custody.bind(Some(workspace));
        let reference = self.custody.next_reference();
        let info = match connect(reference) {
            Ok(info) => info,
            Err(_) => {
                self.counters.connect_failed += 1;
                return None;
            }
        };
        let local = self.learn(&info)?;
        // A reference the table cannot give is never served: the client is
        // refused and uses the ordinary call.
        let registered = self
            .custody
            .register(local, token, rights_of(token, flags))
            .ok()?;
        if registered != reference {
            let _ = self.custody.release(local, registered);
            return None;
        }
        self.counters.bound += 1;
        Some((local, reference))
    }

    /// The connection the Kernel described (`info`): its window, kept from
    /// its first description until its revocation, and its custody
    /// connection. `None` when either cannot be kept.
    fn learn(&mut self, info: &ring::ConnectInfoV1) -> Option<u64> {
        let peer = custody_peer(info.connection)?;
        let local = match self.custody.connection_of(peer) {
            Some(local) => local,
            None => self.custody.open_connection(peer).ok()?,
        };
        if !self.windows.iter().any(|w| w.connection == info.connection) {
            if self.windows.try_reserve(1).is_err() {
                return None;
            }
            // SAFETY: the Kernel mapped the connection's pages at this
            // address of this server for as long as it reports no revocation.
            unsafe { Pages::at(info.server_window as usize) }.mark();
            self.windows.push(Window {
                connection: info.connection,
                base: info.server_window as usize,
                last_seq: [0; ring::RING_SLOTS_V1],
                owner: WorkspaceOwner {
                    uid: info.owner_uid,
                    gid: info.owner_gid,
                },
                workspace: wire::WorkspaceIdentity {
                    root_pid: info.root_pid,
                    fs_namespace: info.fs_namespace,
                    generation: info.workspace,
                },
                withheld: info.withheld,
            });
        }
        Some(local)
    }

    /// Answer the adoption the Kernel admitted on `slot` of `connection` for
    /// the description `token` the caller holds. `held` is the description
    /// as this server's mount knows it (its workspace and access mode), or
    /// `None` when the server does not bind it. `kernel` binds a reference
    /// (zero declines) and describes the connection: `SERVICE_OP_ADOPT_V1`.
    /// Returns whether the slot was answered; the caller then wakes it.
    pub(super) fn adopt(
        &mut self,
        connection: u64,
        slot: usize,
        token: u64,
        held: Option<(wire::WorkspaceIdentity, u32)>,
        kernel: impl FnOnce(u64) -> (isize, ring::ConnectInfoV1),
    ) -> bool {
        if slot >= ring::RING_SLOTS_V1 {
            return false;
        }
        // The rights of the description's own access mode, as an open of
        // it registers; never more than the description was opened with.
        let offer = held.map(|(workspace, flags)| {
            self.custody.bind(Some(workspace));
            (workspace, rights_of(token, flags))
        });
        let reference = if offer.is_some() {
            self.custody.next_reference()
        } else {
            0
        };
        let (rc, info) = kernel(reference);
        // No adoption pending there (withdrawn, ended): nothing to answer.
        if info.connection != connection {
            return false;
        }
        let Some(local) = self.learn(&info) else {
            return false;
        };
        let mut result = ring::RESULT_REFUSED_V1;
        match offer {
            Some((workspace, rights)) if rc == 0 && info.workspace == workspace.generation => {
                match self.custody.register(local, token, rights) {
                    Ok(registered) if registered == reference => result = 0,
                    Ok(registered) => {
                        let _ = self.custody.release(local, registered);
                    }
                    Err(_) => {}
                }
            }
            // Bound meanwhile by another adoption of the same description:
            // the caller's query finds that reference.
            Some(_) if rc == -(abi::errno::EEXIST as isize) => result = 0,
            _ => {}
        }
        if result == 0 {
            self.counters.adopted += 1;
        } else {
            self.counters.adopt_declined += 1;
        }
        let Some(window) = self.windows.iter_mut().find(|w| w.connection == connection) else {
            return false;
        };
        // SAFETY: see `learn`.
        let pages = unsafe { Pages::at(window.base) };
        let request = pages.request(slot);
        window.last_seq[slot] = request.seq;
        pages.respond(slot, ring::OP_ADOPT_V1, request.seq, result, &[]);
        true
    }

    /// The reply carrying the open failed: the description never reached
    /// the caller.
    #[cfg(test)]
    pub(super) fn unbind(&mut self, local: u64, reference: u64) {
        let _ = self.custody.release(local, reference);
    }

    pub(super) fn retired(&mut self, token: u64) {
        self.custody.observe_retired(token);
    }

    /// The revocations among `events`, before any other event of them is
    /// served (stage 5c-1: a name ring writes the route generation to every
    /// known window, and an ended one is no longer mapped here).
    pub(super) fn forget_revoked(&mut self, events: &[ring::EventV1]) {
        for event in events {
            if event.kind == ring::EVENT_REVOKED_V1 && self.knows(event.connection) {
                self.revoked(event.connection);
            }
        }
    }

    fn revoked(&mut self, connection: u64) {
        self.windows.retain(|w| w.connection != connection);
        // The group's record locks end with its connection (stage 5c-4).
        if let Some(owner) = custody_peer(connection) {
            self.locks.exit(owner);
        }
        if let Some(local) = custody_peer(connection).and_then(|p| self.custody.connection_of(p)) {
            let _ = self.custody.close_connection(local);
        }
        self.counters.revoked += 1;
    }

    /// Serve one admitted ring of `(reference, operation)` on `slot`.
    /// `dispatch` runs the mount operation of a header with its input and
    /// output; `None` when no mount of that workspace is there.
    pub(super) fn serve(
        &mut self,
        connection: u64,
        slot: usize,
        admitted: (u64, u64),
        mut dispatch: impl FnMut(WorkspaceRequestHeader, &[u8], &mut [u8]) -> Option<Result<i64, isize>>,
    ) -> bool {
        if slot >= ring::RING_SLOTS_V1 {
            return false;
        }
        let Some(window) = self.windows.iter_mut().find(|w| w.connection == connection) else {
            return false;
        };
        // SAFETY: see `bind`.
        let pages = unsafe { Pages::at(window.base) };
        let request = pages.request(slot);
        if request.seq == 0 || request.seq == window.last_seq[slot] {
            return false;
        }
        window.last_seq[slot] = request.seq;
        let owner = window.owner;
        let (result, answered) = match admit(&self.custody, connection, admitted, &request) {
            Err(refused) => (refused, 0),
            Ok((token, _)) if request.op == ring::OP_LOCK_V1 => {
                self.lock(&pages, slot, connection, token, &request, &mut dispatch)
            }
            Ok((token, length)) => {
                let workspace = self.custody.workspace();
                let answering = (connection, slot);
                let owner = stamps_owner(token).then_some(owner);
                let answered = match workspace
                    .and_then(|ws| header(ws, token, &request, length, answering))
                {
                    None => (ring::RESULT_REFUSED_V1, 0),
                    Some(header) => self.run(&pages, slot, header, length, owner, &mut dispatch),
                };
                if request.op == ring::OP_CLOSE_V1 && answered.0 != ring::RESULT_REFUSED_V1 {
                    self.closing(connection, slot, token, &mut dispatch);
                }
                answered
            }
        };
        if result == ring::RESULT_REFUSED_V1 {
            self.counters.refused += 1;
        } else {
            self.counters.served += 1;
            if let Some(count) = self.counters.served_ops.get_mut(request.op as usize) {
                *count += 1;
            }
        }
        pages.respond(
            slot,
            request.op,
            request.seq,
            result,
            &self.buffer[..answered],
        );
        true
    }

    /// The file of description `token` and its SEEK_* origin `whence` for a
    /// record lock: the stat's inode and the mount's origin.
    fn lock_file(
        &self,
        token: u64,
        whence: u32,
        ring: (u64, usize),
        dispatch: &mut impl FnMut(
            WorkspaceRequestHeader,
            &[u8],
            &mut [u8],
        ) -> Option<Result<i64, isize>>,
    ) -> Result<(super::record_locks::FileKey, u64), i64> {
        let workspace = self
            .custody
            .workspace()
            .ok_or(-(abi::errno::ESTALE as i64))?;
        let mut header = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: Op::Stat as u16,
            subject_pid: workspace.root_pid,
            workspace,
            request_id: ring_request_id(ring.0, ring.1),
            handle: token,
            offset: 0,
            flags: 0,
            first_len: 0,
            second_len: 0,
            input_len: 0,
            output_limit: ring::STAT_BYTES_V1 as u32,
            directory: 0,
            other_directory: 0,
        };
        let failed = |answer: Option<Result<i64, isize>>| match answer {
            None => -(abi::errno::ESTALE as i64),
            Some(Err(errno)) => errno as i64,
            Some(Ok(_)) => -(abi::errno::EIO as i64),
        };
        let mut stat = [0u8; ring::STAT_BYTES_V1];
        match dispatch(header, &[], &mut stat) {
            Some(Ok(n)) if n == ring::STAT_BYTES_V1 as i64 => {}
            other => return Err(failed(other)),
        }
        // A record lock is a regular file's.
        let mode = u32::from_le_bytes(stat[16..20].try_into().unwrap());
        if mode & 0o170000 != 0o100000 {
            return Err(-(abi::errno::EOPNOTSUPP as i64));
        }
        let inode = u64::from_le_bytes(stat[8..16].try_into().unwrap());
        header.operation = Op::RecordLockOrigin as u16;
        header.flags = whence;
        header.output_limit = wire::INODE_BYTES as u32;
        let mut origin = [0u8; wire::INODE_BYTES];
        match dispatch(header, &[], &mut origin) {
            Some(Ok(n)) if n == wire::INODE_BYTES as i64 => {}
            other => return Err(failed(other)),
        }
        Ok((
            super::record_locks::FileKey { workspace, inode },
            u64::from_le_bytes(origin),
        ))
    }

    /// F_GETLK or F_SETLK of the reference the request names (stage 5c-4):
    /// the group's locks in the server's table. The result and its bytes.
    fn lock(
        &mut self,
        pages: &Pages,
        slot: usize,
        connection: u64,
        token: u64,
        request: &Request,
        dispatch: &mut impl FnMut(
            WorkspaceRequestHeader,
            &[u8],
            &mut [u8],
        ) -> Option<Result<i64, isize>>,
    ) -> (i64, usize) {
        if request.length != ring::LOCK_BYTES_V1 as u64 {
            return (ring::RESULT_REFUSED_V1, 0);
        }
        let mut wire = [0u8; ring::LOCK_BYTES_V1];
        pages.input(slot, &mut wire);
        let command = u32::try_from(request.arg).unwrap_or(0);
        let parsed = match super::record_locks::Request::parse(command, wire) {
            Ok(parsed) => parsed,
            Err(errno) => return (errno as i64, 0),
        };
        let (file, base) = match self.lock_file(token, parsed.whence, (connection, slot), dispatch)
        {
            Ok(found) => found,
            Err(errno) => return (errno, 0),
        };
        let Some((owner, local)) = custody_peer(connection)
            .and_then(|peer| Some((peer, self.custody.connection_of(peer)?)))
        else {
            return (ring::RESULT_REFUSED_V1, 0);
        };
        let right = |need| self.custody.resolve(local, request.reference, need).is_ok();
        let (readable, writable) = (right(Rights::READ), right(Rights::WRITE));
        match parsed.apply(&mut self.locks, file, owner, base, readable, writable) {
            Ok(None) => (0, 0),
            Ok(Some(mut report)) => {
                // Another group's lock: no PID of this server's numbering.
                report[24..28].fill(0);
                if self.buffer.len() < report.len() {
                    if self.buffer.try_reserve(report.len()).is_err() {
                        return (-(abi::errno::ENOMEM as i64), 0);
                    }
                    self.buffer.resize(report.len(), 0);
                }
                self.buffer[..report.len()].copy_from_slice(&report);
                (report.len() as i64, report.len())
            }
            Err(errno) => (errno as i64, 0),
        }
    }

    /// A descriptor of description `token` was closed: the group's record
    /// locks on its file end (POSIX: any close of the file).
    fn closing(
        &mut self,
        connection: u64,
        slot: usize,
        token: u64,
        dispatch: &mut impl FnMut(
            WorkspaceRequestHeader,
            &[u8],
            &mut [u8],
        ) -> Option<Result<i64, isize>>,
    ) {
        let Some(owner) = custody_peer(connection) else {
            return;
        };
        if !self.locks.holds(owner) {
            return;
        }
        if let Ok((file, _)) = self.lock_file(token, 0, (connection, slot), dispatch) {
            self.locks.close(file, owner);
        }
    }

    /// Run one admitted request: the result and the bytes of the answer.
    fn run(
        &mut self,
        pages: &Pages,
        slot: usize,
        header: WorkspaceRequestHeader,
        length: usize,
        owner: Option<WorkspaceOwner>,
        dispatch: &mut impl FnMut(
            WorkspaceRequestHeader,
            &[u8],
            &mut [u8],
        ) -> Option<Result<i64, isize>>,
    ) -> (i64, usize) {
        let op = Op::try_from(header.operation).ok();
        let output = header.output_limit as usize;
        let need = length.max(output);
        if self.buffer.len() < need {
            if self.buffer.try_reserve(need - self.buffer.len()).is_err() {
                return (-(abi::errno::ENOMEM as i64), 0);
            }
            self.buffer.resize(need, 0);
        }
        let answer = if matches!(op, Some(Op::Write | Op::MapShared)) {
            pages.input(slot, &mut self.buffer[..length]);
            dispatch(header, &self.buffer[..length], &mut [])
        } else {
            dispatch(header, &[], &mut self.buffer[..output])
        };
        let value = match answer {
            // No mount of the request's workspace: the description is stale.
            None => return (-(abi::errno::ESTALE as i64), 0),
            Some(Err(errno)) => return (errno as i64, 0),
            Some(Ok(value)) => value,
        };
        // The Kernel's completion takes exactly a stat's bytes and at most
        // the output it asked for; anything else is its EIO.
        let eio = (-(abi::errno::EIO as i64), 0);
        match op {
            Some(Op::Stat) if value == ring::STAT_BYTES_V1 as i64 => {
                if let Some(owner) = owner {
                    stat_owner::stamp(Op::Stat, value, &mut self.buffer[..output], owner);
                }
                (value, output)
            }
            Some(Op::Stat) => eio,
            Some(Op::Statfs) if value == wire::STATFS_BYTES as i64 => (value, output),
            Some(Op::Statfs) => eio,
            Some(Op::Read | Op::List | Op::Readlink) => match usize::try_from(value) {
                Ok(n) if n <= output => (value, n),
                _ => eio,
            },
            _ => (value, 0),
        }
    }

    /// Handle the Kernel's events. `wake` gets each rung (connection, slot)
    /// once the server is done with it: its thread waits until then. An
    /// adoption asks `held` about the token and `adopt` (connection, slot,
    /// reference) is `SERVICE_OP_ADOPT_V1`.
    pub(super) fn events(
        &mut self,
        events: &[ring::EventV1],
        mut dispatch: impl FnMut(WorkspaceRequestHeader, &[u8], &mut [u8]) -> Option<Result<i64, isize>>,
        mut held: impl FnMut(u64) -> Option<(wire::WorkspaceIdentity, u32)>,
        mut adopt: impl FnMut(u64, u64, u64) -> (isize, ring::ConnectInfoV1),
        mut wake: impl FnMut(u64, u64),
    ) {
        for event in events {
            match event.kind {
                ring::EVENT_REVOKED_V1 => {
                    if self.knows(event.connection) {
                        self.revoked(event.connection);
                    }
                }
                ring::EVENT_RUNG_V1 if event.operation == ring::OP_ADOPT_V1 => {
                    let slot = usize::try_from(event.slot).unwrap_or(usize::MAX);
                    let token = event.reference;
                    self.adopt(event.connection, slot, token, held(token), |reference| {
                        adopt(event.connection, event.slot, reference)
                    });
                    wake(event.connection, event.slot);
                }
                ring::EVENT_RUNG_V1 => {
                    let slot = usize::try_from(event.slot).unwrap_or(usize::MAX);
                    let admitted = (event.reference, event.operation);
                    // Not served (no window, a replayed sequence): the slot
                    // keeps its old response, which its thread refuses.
                    self.serve(event.connection, slot, admitted, &mut dispatch);
                    wake(event.connection, event.slot);
                }
                _ => {}
            }
        }
    }

    /// A report is due at 1, 2, 4, ... served, refused or adopting
    /// requests, and at every revocation of a connection.
    pub(super) fn report_due(&mut self, revocation: bool) -> bool {
        let c = &self.counters;
        let events = c.served + c.refused + c.adopted + c.adopt_declined;
        if events >= self.next_report {
            self.next_report = self.next_report.saturating_mul(2);
            return true;
        }
        revocation
    }

    pub(super) fn connections(&self) -> usize {
        self.windows.len()
    }

    /// The clients' own counters over the live connections: rings no slot
    /// was free for, and requests the client stopped waiting for. Diagnostic
    /// only; a client may write anything there.
    pub(super) fn client_counters(&self) -> (u64, u64) {
        self.windows.iter().fold((0, 0), |(busy, abandoned), w| {
            // SAFETY: see `bind`.
            let (b, a) = unsafe { Pages::at(w.base) }.client_counters();
            (busy.saturating_add(b), abandoned.saturating_add(a))
        })
    }
}

pub(super) const EVENTS: usize = EVENTS_PER_POLL;

#[cfg(test)]
mod tests;
