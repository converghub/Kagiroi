//! Compatibility connection V1 (experimental, FD-table migration stages 5a,
//! 5b-1, 5b-2, 5b-3 and 5b-4).
//!
//! A connection binds one Linux thread group to the bound LinuxCompat server
//! with pages the Kernel allocates and maps only into the server's window
//! and into the group's own address space. The Kernel decides who is at each
//! end and how long the connection lives; the meaning of the bytes, the file
//! references in them and every access decision belong to the server.
//!
//! The server creates a connection while it answers a Kernel-projected
//! `Open` of the current workspace: the peer is that request's origin, which
//! the server cannot name. A group that holds a workspace description in its
//! own descriptor table (inherited across fork or exec, received with
//! SCM_RIGHTS) gets one from its own adopting query (stage 5b-2). Either way
//! the identity is stamped with the group leader's full PID, the
//! address-space root, the workspace generation and the credentials, as the
//! Kernel sees them. An image replacement (exec), the exit of the leader, a
//! new workspace generation or a new server ends it; a fork child and an
//! exec'd image start without one. The client's mapping is not inherited by
//! fork. Neither end's mapping is a capability.
//!
//! A connection has `RING_SLOTS_V1` request slots, so several threads of the
//! group may each have one request outstanding. The client rings a slot with
//! the descriptor and the operation it asks for: the Kernel admits the ring
//! only for a descriptor of the caller's own table that the server bound on
//! the caller's live connection. An installed Linux syscall filter must
//! unconditionally permit every Linux alias. The Kernel records the binding's
//! reference and the operation for the server.
//! The server serves a request only when the reference and the operation in
//! the slot equal the recorded ones and the reference was issued on that
//! connection with the right the operation needs.
//!
//! Adoption (stage 5b-2): a ring of `OP_ADOPT_V1` is admitted for a
//! workspace description of the caller's own table that is not bound on the
//! caller's connection. The Kernel records the description's token for the
//! server, which may bind a reference of its own to it on that connection
//! (`SERVICE_OP_ADOPT_V1`) with the rights of the description's own access
//! mode. The Kernel binds only the token it recorded: the caller's possession
//! is the Kernel's fact, the rights are the server's.
//!
//! A ring is synchronous: the ringing thread waits in the Kernel until the
//! server answers that slot (`SERVICE_OP_WAKE_V1`), as a projected call
//! waits for its reply. The Kernel hands the caller's core to the server and
//! the server's answer ends the wait; the response words are final when the
//! ring returns zero.
//!
//! Kind Network (stage B4-1): the same pages, stamp, lifetime and synchronous
//! ring connect a Linux thread group to NetworkOS (`NETWORKOS_PID`). The group
//! opens its own (`SELF_OP_OPEN_NETWORK_V1`): the Kernel admits it only with
//! the authority its INET bridge checks for each call (the holder's NET slot
//! pages authenticated against NetworkOS's own, and for a credential-confined
//! group the browser's grant and its net namespace), checked once when the
//! connection is made. The stamp is the leader's full PID, address-space root,
//! exec epoch, credentials, grant holder and net namespace. The group rings a
//! slot of the connection itself (`SELF_OP_RING_NETWORK_V1`) after writing one
//! NetSock RPC into the slot's window; NetworkOS learns each admitted ring with
//! the stamp the Kernel took (`SERVICE_OP_POLL_NETWORK_V1`), never from the
//! pages, and answers it with `SERVICE_OP_WAKE_V1`.
//!
//! Sockets of a network connection (stage B4-2): NetworkOS tells the Kernel
//! each socket it made for the connection's group (`SERVICE_OP_ISSUE_SOCKET_V1`)
//! before its answer names it. The group may bind such a socket once to a
//! descriptor of its own table (`SELF_OP_BIND_SOCKET_V1`): the waiting end of
//! a bell pair (`crate::poll_arm`) whose other end the Kernel holds for
//! NetworkOS. NetworkOS rings it when the socket's state changes
//! (`SERVICE_OP_RING_SOCKET_V1`; a ring before the binding is kept for it)
//! and retires it when the socket ends (`SERVICE_OP_RETIRE_SOCKET_V1`: the
//! descriptor reports a hang-up). The Kernel finds the bell in its own table
//! by connection and socket; it never reads a key from the pages.
//!
//! Passed sockets (stage B4, adoption): a socket lives while a descriptor
//! table holds its bell, not while its issuing connection lives. A group
//! that holds a socket's bell it did not bind (a fork child, an image after
//! exec, a receiver of SCM_RIGHTS) adopts it on its own connection
//! (`SELF_OP_ADOPT_SOCKET_V1`): the Kernel admits the ring only for a
//! descriptor of the caller's table that holds the group's end of a bell a
//! network connection bound for a socket, found by the object itself, and
//! records that socket's issuing connection and id for NetworkOS
//! (`SERVICE_OP_ADOPTING_SOCKET_V1`). NetworkOS decides whether the group
//! may use it (its net namespace and the authority that admitted it) and
//! names it on the adopting connection (`SERVICE_OP_ADOPT_SOCKET_V1`), which
//! then shares the bell. When no table holds the bell any more, the Kernel
//! forgets the socket and tells NetworkOS once (`EVENT_SOCKET_RELEASED_V1`),
//! which closes it. A connection whose bound sockets a table still holds is
//! reported ended only after their release; its sockets stay NetworkOS's to
//! ring and to name meanwhile.

/// x0 of `SYS_EXO_COMPAT_CONNECTION_SERVICE_V1` (bound server only). 1 was
/// the binding of a projected `Open`'s reply (stages 5a to 5c), retired by
/// stage 5c-1: every group opens its own connection.
/// x1 = `EventV1` array output, x2 = capacity in entries. Returns the count.
/// Revoked connections are reported once; their server window is unmapped.
pub const SERVICE_OP_POLL_V1: u64 = 2;
/// x1 = connection, x2 = slot: the server answered the ring admitted last on
/// that slot (its response words are written): the ringing thread's wait
/// ends, once per ring. x3 is zero for ordinary rings and the BEGIN ticket
/// for an image build. Returns zero.
pub const SERVICE_OP_WAKE_V1: u64 = 3;
/// x1 = connection, x2 = slot, x3 = the server's file reference (zero: the
/// server declines), x4 = `ConnectInfoV1` output, x5 = its size. Answers the
/// adoption the Kernel admitted last on that slot, before its wake: binds the
/// reference to the description token of that ring's event. The info names
/// the connection (its window may be new to the server) whenever the
/// adoption is pending. Returns zero, or `EEXIST` (the description was bound
/// on the connection meanwhile; nothing bound) or `ENOSPC` with the info
/// written; `ENOENT` when no adoption is pending there, `ESTALE` for a
/// connection of an ended workspace generation, nothing written.
pub const SERVICE_OP_ADOPT_V1: u64 = 4;
/// NetworkOS only (kind Network, stage B4-1): x1 = `NetworkEventV1` array
/// output, x2 = capacity in entries. Returns the count. Each event carries
/// the connection's stamp; a revoked connection's window is unmapped from
/// NetworkOS and reported once. NetworkOS also answers with
/// `SERVICE_OP_WAKE_V1`, for network connections only; it may call no other
/// service operation.
pub const SERVICE_OP_POLL_NETWORK_V1: u64 = 5;
/// NetworkOS only (stage B4-2): x1 = connection, x2 = socket id (nonzero,
/// below 2^32), x3 to x5 zero. NetworkOS made the socket for the
/// connection's group: the group may bind it. Returns zero; `EEXIST` when it
/// is issued already, `ENOSPC` past `MAX_SOCKETS_V1`, `ENOENT` for no live
/// network connection of NetworkOS.
pub const SERVICE_OP_ISSUE_SOCKET_V1: u64 = 6;
/// NetworkOS only: x1 = connection, x2 = socket id, x3 = zero or
/// `SOCKET_LEVELS_V1` with the socket's readiness (`LEVEL_*_V1`): the
/// socket's state changed. One ring of its bell, or one kept for the binding
/// to come. With levels, the bound descriptor reports exactly those levels to
/// poll, epoll and select from then on (stage B4-2d), and each ring is a new
/// edge for an edge-triggered epoll; the Kernel stores the bits and reads no
/// socket state. Returns zero, `EINVAL` for an unknown level bit, or `ENOENT`
/// when the socket is not issued there.
pub const SERVICE_OP_RING_SOCKET_V1: u64 = 7;
/// x3 of a socket ring that carries the socket's readiness levels.
pub const SOCKET_LEVELS_V1: u64 = 1 << 32;
/// Readiness levels of a network socket, as Linux poll names them.
pub const LEVEL_IN_V1: u32 = 0x1;
pub const LEVEL_OUT_V1: u32 = 0x4;
pub const LEVEL_ERR_V1: u32 = 0x8;
pub const LEVEL_HUP_V1: u32 = 0x10;
pub const LEVEL_RDHUP_V1: u32 = 0x2000;
pub const LEVELS_V1: u32 =
    LEVEL_IN_V1 | LEVEL_OUT_V1 | LEVEL_ERR_V1 | LEVEL_HUP_V1 | LEVEL_RDHUP_V1;

/// The levels a socket ring's x3 carries: `Some(None)` for a plain ring,
/// `Some(Some(levels))` with levels, `None` for a malformed word.
pub const fn socket_levels_v1(word: u64) -> Option<Option<u32>> {
    if word == 0 {
        Some(None)
    } else if word & !(SOCKET_LEVELS_V1 | LEVELS_V1 as u64) != 0 || word & SOCKET_LEVELS_V1 == 0 {
        None
    } else {
        Some(Some(word as u32))
    }
}
/// NetworkOS only: x1 = connection, x2 = socket id: the socket ended. Its
/// descriptor, if bound, reports a hang-up; the id may be issued again.
/// Returns zero, or `ENOENT` when the socket is not issued there. Ring and
/// retire also name a connection that ended while a table holds one of its
/// bound sockets.
pub const SERVICE_OP_RETIRE_SOCKET_V1: u64 = 8;
/// NetworkOS only (stage B4, adoption): x1 = connection, x2 = slot, x3 =
/// `AdoptingSocketV1` output, x4 = its size, x5 zero. The adoption the
/// Kernel admitted on that slot and NetworkOS has not answered yet: the
/// adopted socket's issuing connection and id, and that connection's slot
/// kind and net namespace. Returns zero; `ENOENT` without such a ring,
/// `EPERM` for another server's connection, nothing written.
pub const SERVICE_OP_ADOPTING_SOCKET_V1: u64 = 14;
/// NetworkOS only: x1 = connection, x2 = slot, x3 = socket id (zero
/// declines), x4 and x5 zero. Answers the adoption pending on that slot,
/// before its wake: the connection names the adopted socket by that id from
/// then on and shares its bell (the caller's descriptor holds it already).
/// Returns zero (also for the id the connection names that socket by
/// already); `EEXIST` for an id it issued for another socket, `ENOSPC` past
/// `MAX_SOCKETS_V1`, `ENOENT` without a pending adoption, `ESTALE` for a
/// socket retired meanwhile.
pub const SERVICE_OP_ADOPT_SOCKET_V1: u64 = 15;
/// An event of `SERVICE_OP_POLL_NETWORK_V1`: no descriptor table holds a
/// bound socket's bell any more. `connection` issued it, `operation` is its
/// id; the Kernel forgot it, and NetworkOS closes it. Reported before the end
/// of its connection.
pub const EVENT_SOCKET_RELEASED_V1: u64 = 3;
/// Sockets one network connection may have issued at a time.
pub const MAX_SOCKETS_V1: usize = 64;
/// x1 = connection, x2 = slot, x3 = `crate::linux_fido_sysfs::SubjectFacts`
/// output, x4 = `crate::linux_fido_sysfs::SUBJECT_FACTS_BYTES`, x5 = 0
/// (stage 5b-5; 6 to 8 are stage B4-2's). While the bound server serves a
/// ring on `slot` of its own connection that it has not answered yet, it
/// asks what the ringing thread may see of FIDO: the Kernel's FIDO grant of
/// that thread (`EACCES` without the grant). Returns zero; `ENOENT` without such a ring
/// (another connection, an answered or withdrawn ring), `EPERM` for another
/// connection's server, `EINVAL` for a slot out of range, nothing written. A
/// server that cannot learn the facts answers as for a subject without the
/// grant.
pub const SERVICE_OP_RING_FIDO_FACTS_V1: u64 = 9;

/// x0 of `SYS_EXO_COMPAT_CONNECTION_SELF_V1` (the caller's own connection).
/// x1 = descriptor (a workspace description of the caller's own table),
/// x2 = `QueryInfoV1` output, x3 = its size, x4 = zero or `QUERY_ADOPT_V1`.
/// With x5 zero, an unfiltered caller can map the client window on first
/// use. With x5 a descriptor operation, a filtered caller needs proof of
/// unconditional permission for that operation (`EACCES` without it); its
/// query finds the description on its mapped window, and its adopting
/// query opens and maps its own connection when it has none (stage 5b-4).
/// Returns zero with the description's reference on the caller's live
/// connection; without one, `ENOENT`, unless x4 asks to adopt: the info
/// carries a zero reference.
pub const SELF_OP_QUERY_V1: u64 = 1;
/// x4 of a query: the caller will adopt the description if it is not bound.
pub const QUERY_ADOPT_V1: u64 = 1;
/// x1 = descriptor, x2 = the operation's buffer, x3 = its length (at most
/// `SLOT_DATA_BYTES_V1`, zero for an empty transfer), x4 = `ring_word_v1(operation, slot)`. For
/// `OP_STAT_V1`, x5 can be a pointer to an empty name. For `OP_ADOPT_V1`,
/// x5 can be a descriptor operation whose unconditional permission the
/// Kernel verifies for a filtered caller. For other operations x5 is zero.
/// The Kernel prepares the buffer for the operation's use (`buffer_use_v1`): an
/// output it can write, or an input it copies into the slot's data window
/// (none for an empty transfer). Zero means the ring was admitted. The
/// caller waits on its WaitSet and collects it with `SELF_OP_COLLECT_RING_V1`.
/// `EFAULT`: the
/// buffer or the name faults (the call's answer); `EAGAIN` (also a slot
/// whose earlier ring still waits): not now, ring again; `EACCES`: the
/// caller's Linux syscall filter does not prove the operation, so the
/// unchanged Linux call is the filter's to judge; `EINVAL` for `OP_STAT_V1`
/// with a name: the name is not empty; `EEXIST` (`OP_ADOPT_V1`): the
/// description is already bound on the connection.
pub const SELF_OP_RING_V1: u64 = 2;
/// Kind Network (stage B4-1). x1 = `NetworkInfoV1` output, x2 = its size,
/// x3 to x5 zero. The caller's group's connection to NetworkOS, created and
/// mapped in the caller on first use; a later open of the same stamp returns
/// it. Only an unfiltered caller with the INET authority (see above) is
/// admitted: `EPERM` for a filtered caller; the bridge's refusal otherwise
/// (`EACCES` without a grant, `ENOTCONN` without the holder's slot pages).
pub const SELF_OP_OPEN_NETWORK_V1: u64 = 3;
/// Kind Network. x1 = the connection, x2 = slot, x3 = `NETWORK_OP_RPC_V1`,
/// x4 and x5 zero. The caller has written the request words and the RPC in
/// the slot's window of its own mapping. Admitted only for the caller's own
/// live connection with an equal stamp (`EPERM` for another group's,
/// `ESTALE` for a changed identity) and a caller without a Linux syscall
/// filter. Then as `SELF_OP_RING_V1`: zero when the ring was admitted,
/// `EAGAIN` for a slot whose earlier ring still waits, or `ESTALE`.
pub const SELF_OP_RING_NETWORK_V1: u64 = 4;
/// Kind Network (stage B4-2). x1 = the connection, x2 = a socket id
/// NetworkOS issued on it, x3 = zero or `BIND_CLOEXEC_V1`, x4 and x5 zero.
/// The caller's own live connection with an equal stamp, for an unfiltered
/// caller: a new descriptor of the caller's table, the waiting end of the
/// socket's bell (readable while a ring is not acknowledged, hung up once
/// the socket is retired). A socket is bound once. Returns the descriptor;
/// `ENOENT` for a socket not issued there, `EEXIST` for one bound already,
/// `EPERM` for another group's connection, `ESTALE` for a changed identity.
pub const SELF_OP_BIND_SOCKET_V1: u64 = 5;
/// Linux `O_CLOEXEC`: the bound descriptor closes on exec.
pub const BIND_CLOEXEC_V1: u64 = 0o2_000_000;
/// Kind Network (stage B4, adoption). x1 = the caller's network connection,
/// x2 = slot, x3 = a descriptor of the caller's table, x4 and x5 zero. The
/// caller has written the request words (`NETWORK_OP_ADOPT_V1`) and one RPC
/// in the slot's window. Admitted for the caller's own live connection with
/// an equal stamp and an unfiltered caller (`EPERM`, `ESTALE` as a ring),
/// for a descriptor that holds the group's end of a bell a network
/// connection bound for a socket: `EBADF` for a number the caller does not
/// hold, `ENOTSOCK` for any other object. Then as `SELF_OP_RING_NETWORK_V1`:
/// zero when admitted. The socket's id on the caller's connection or
/// the refusal is in the answer collected by the caller.
pub const SELF_OP_ADOPT_SOCKET_V1: u64 = 9;
/// How long the libOS waits for a ring to be answered.
pub const RING_DEADLINE_MS_V1: u64 = 2000;

/// The one operation of a network ring: one NetSock RPC
/// (`crate::net::NetSockRpcEntry`, its `status` word unused) at the start
/// of the slot's data window, `SLOT_REQUEST_LENGTH_V1` = `NETWORK_RPC_BYTES_V1`.
/// NetworkOS writes the answer over it and the result `NETWORK_RPC_BYTES_V1`,
/// or `RESULT_REFUSED_V1` when it did not serve the request.
pub const NETWORK_OP_RPC_V1: u64 = 1;
/// The operation of an adopting ring (`SELF_OP_ADOPT_SOCKET_V1`): its RPC
/// (`crate::net::NET_SOCK_OPCODE_ADOPT_V1`) names nothing NetworkOS uses but
/// its request id; the adopted socket is the Kernel's record.
pub const NETWORK_OP_ADOPT_V1: u64 = 2;
pub const NETWORK_RPC_BYTES_V1: usize = core::mem::size_of::<crate::net::NetSockRpcEntry>();
/// Bulk bytes of a network RPC (stage B4-2c), NetworkOS's and the group's
/// only (the Kernel reads no word of them): a request whose length is
/// `NETWORK_BULK_OFFSET_V1 + n` carries `n` bytes at that offset of the
/// slot's window (a send's data; for a receive, the room it offers), and an
/// answer whose result is `NETWORK_BULK_OFFSET_V1 + m` carries `m` bytes
/// there (a receive's data). Both sides check the bounds; data larger than
/// the RPC's inline payload goes this way.
pub const NETWORK_BULK_OFFSET_V1: usize = 1024;
pub const NETWORK_BULK_BYTES_V1: usize = SLOT_DATA_BYTES_V1 - NETWORK_BULK_OFFSET_V1;

/// Operations a slot may ask for. Each is one Linux call on the descriptor.
pub const OP_READ_V1: u64 = 1;
pub const OP_PREAD_V1: u64 = 2;
/// The only Linux syscall represented by a positioned read in this ABI.
pub const AARCH64_PREAD64_NR_V1: u32 = 67;
pub const OP_WRITE_V1: u64 = 3;
pub const OP_PWRITE_V1: u64 = 4;
/// lseek: offset, `arg` = whence.
pub const OP_SEEK_V1: u64 = 5;
/// fstat, and newfstatat/statx of an empty name: `arg` = the stat flags.
/// The answer is the 128-byte `struct stat`.
pub const OP_STAT_V1: u64 = 6;
/// getdents64.
pub const OP_LIST_V1: u64 = 7;
/// ftruncate: offset = the length.
pub const OP_TRUNCATE_V1: u64 = 8;
pub const OP_SYNC_V1: u64 = 9;
pub const OP_DATASYNC_V1: u64 = 10;
/// Bind a description the caller holds but has no reference to on its
/// connection (stage 5b-2). No buffer; the request's reference word is zero.
/// The answer is zero once the server bound a reference (the caller queries
/// it), else the refusal.
pub const OP_ADOPT_V1: u64 = 11;
/// fcntl F_GETLK (5) or F_SETLK (6) (stage 5c-4): `arg` = the command, the
/// Linux AArch64 `struct flock` (`LOCK_BYTES_V1`) is the input. The record
/// locks are the server's, held by the ringing connection's group. F_SETLK
/// answers zero (`EAGAIN` for a conflict); F_GETLK answers `LOCK_BYTES_V1`
/// with the report at the start of the slot's window. The group's locks end
/// with its connection, and on a file with any close of it (`OP_CLOSE_V1`).
pub const OP_LOCK_V1: u64 = 12;
/// close (stage 5c-4): the descriptor is closing. The server syncs the
/// description as for a close and drops the group's record locks on its
/// file; the Kernel then closes the descriptor. No buffer.
pub const OP_CLOSE_V1: u64 = 13;
/// fstatfs (stage 5c-4): the answer is the AArch64 `struct statfs`
/// (`crate::linux_workspace::STATFS_BYTES`).
pub const OP_STATFS_V1: u64 = 14;
/// readlinkat of an empty name (stage 5c-4): the description's link target,
/// at most the buffer's length.
pub const OP_READLINK_V1: u64 = 15;
/// faccessat2 of an empty name with AT_EMPTY_PATH (stage 5c-4): `arg` = the
/// access mode, offset = the AT_* flags. No buffer.
pub const OP_ACCESS_V1: u64 = 16;
/// mmap MAP_SHARED (stage 5c-4): offset = the file offset, `arg` = the
/// protection, the input = the length (8 bytes, little-endian). The answer
/// is the key of the file's shared backing, whose pages the caller then has
/// the Kernel map (`SELF_OP_MAP_SHARED_V1`).
pub const OP_MAP_SHARED_V1: u64 = 17;
/// One past the largest operation.
pub const OPS_V1: usize = 18;
/// Bytes of a stat answer.
pub const STAT_BYTES_V1: usize = 128;
/// Bytes of a lock request and of its report.
pub const LOCK_BYTES_V1: usize = 32;
/// Bytes of a shared mapping's request (its length).
pub const MAP_SHARED_BYTES_V1: usize = 8;

/// `SYS_EXO_COMPAT_CONNECTION_SELF_V1` (stage 5c-4): map the pages of the
/// shared backing `key` the server answered an `OP_MAP_SHARED_V1` with.
/// x1 = the descriptor | the protection << 32, x2 = the address (the fixed
/// form's), x3 = the length, x4 = the file offset, x5 = the key. Admitted
/// only for a workspace description of the caller's own table in its live
/// workspace, a protection its access mode allows, and a backing the bound
/// server made for that description's file in that workspace whose pages
/// for the range it reserved. Returns the address; `EACCES` for a
/// protection the descriptor does not allow, `ESTALE` for any other
/// backing, `EBADF` for a number that is no workspace description.
pub const SELF_OP_MAP_SHARED_V1: u64 = 10;

/// Linux/AArch64 calls that share this operation's effect. A filtered ring
/// is eligible only if the execution allows every returned number for all
/// arguments and instruction pointers. An empty set grants no eligibility.
pub const fn filtered_linux_aliases_v1(op: u64) -> &'static [u32] {
    match op {
        OP_READ_V1 => &[63],
        OP_PREAD_V1 => &[AARCH64_PREAD64_NR_V1],
        OP_WRITE_V1 => &[64],
        OP_PWRITE_V1 => &[68],
        OP_SEEK_V1 => &[62],
        OP_STAT_V1 => &[79, 80, 291],
        OP_LIST_V1 => &[61],
        OP_TRUNCATE_V1 => &[46],
        // The server projects both wire operations to WorkspaceOperation::Sync.
        OP_SYNC_V1 | OP_DATASYNC_V1 => &[82, 83],
        OP_LOCK_V1 => &[25],
        OP_CLOSE_V1 => &[crate::linux_descriptor::NR_CLOSE],
        OP_STATFS_V1 => &[44],
        OP_READLINK_V1 => &[78],
        OP_ACCESS_V1 => &[48, 439],
        _ => &[],
    }
}

/// Linux/AArch64 calls for which a ring may use a judgment of the trapped
/// arguments. The descriptor and registers fully describe these effects.
pub const RING_TICKET_ALIASES_V1: [(u64, u32); 7] = [
    (OP_CLOSE_V1, crate::linux_descriptor::NR_CLOSE),
    (OP_LIST_V1, 61),
    (OP_READ_V1, 63),
    (OP_WRITE_V1, 64),
    (OP_STAT_V1, 80),
    (OP_SYNC_V1, 82),
    (OP_DATASYNC_V1, 83),
];

#[inline]
pub fn ticket_linux_call_v1(op: u64) -> Option<u32> {
    RING_TICKET_ALIASES_V1
        .iter()
        .find_map(|&(operation, nr)| (operation == op).then_some(nr))
}

/// The reverse lookup is shared by the libOS request and the trap's
/// decision to retain the registers. High bits cannot name another call.
#[inline]
pub fn ticket_operation_v1(nr: u64) -> Option<u64> {
    RING_TICKET_ALIASES_V1
        .iter()
        .find_map(|&(op, call)| (nr == u64::from(call)).then_some(op))
}

/// A ring's unconditional proof and the only ticket permitted in its place.
/// These are derived together from the operation, never supplied as a pair
/// by a client. Index zero is reserved for the image loader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingAdmissionV1 {
    proof: Option<core::num::NonZeroU64>,
    ticket: Option<crate::linux_seccomp::TicketUseV1>,
}

impl RingAdmissionV1 {
    pub const UNFILTERED: Self = Self {
        proof: None,
        ticket: None,
    };

    pub fn proof(self) -> Option<core::num::NonZeroU64> {
        self.proof
    }

    pub fn ticket(self) -> Option<crate::linux_seccomp::TicketUseV1> {
        self.ticket
    }

    /// QUERY and ADOPT prove the operation that will use this descriptor.
    /// Neither one transfers the application's buffer.
    #[inline]
    pub fn adoption(operation: u64, fd: u64) -> Option<Self> {
        use crate::linux_seccomp::TicketUseV1;
        if filtered_linux_aliases_v1(operation).is_empty() {
            return None;
        }
        Some(Self {
            proof: Some(core::num::NonZeroU64::new(operation)?),
            ticket: ticket_linux_call_v1(operation).map(|nr| TicketUseV1::Descriptor { nr, fd }),
        })
    }

    pub fn ring(op: u64, fd: u64, start: u64, len: u64, name: u64) -> Option<Self> {
        use crate::linux_seccomp::TicketUseV1 as Use;
        match (op, name) {
            (OP_ADOPT_V1 | OP_MAP_SHARED_V1, 0) => return Some(Self::UNFILTERED),
            (OP_ADOPT_V1, operation) => return Self::adoption(operation, fd),
            (OP_STAT_V1 | OP_READLINK_V1 | OP_ACCESS_V1, _) | (_, 0) => {}
            _ => return None,
        }
        let mut request = Self::adoption(op, fd)?;
        if let Some(Use::Descriptor { nr, .. }) = request.ticket {
            request.ticket = match op {
                OP_SYNC_V1 | OP_DATASYNC_V1 | OP_CLOSE_V1 => request.ticket,
                OP_STAT_V1 if name == 0 => Some(Use::Pair {
                    nr,
                    fd,
                    second: start,
                }),
                OP_READ_V1 | OP_WRITE_V1 | OP_LIST_V1 => Some(Use::Part { nr, fd, start, len }),
                _ => None,
            };
        }
        Some(request)
    }
}

/// What the Kernel prepares for a ring of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferUse {
    /// No buffer: the ring carries a zero address and length.
    None,
    /// The client writes the answer there: it must be writable.
    Output,
    /// The request's bytes: the Kernel copies them into the slot's window.
    Input,
}

pub const fn buffer_use_v1(op: u64) -> Option<BufferUse> {
    match op {
        OP_READ_V1 | OP_PREAD_V1 | OP_LIST_V1 | OP_STAT_V1 | OP_STATFS_V1 | OP_READLINK_V1 => {
            Some(BufferUse::Output)
        }
        OP_WRITE_V1 | OP_PWRITE_V1 | OP_LOCK_V1 | OP_MAP_SHARED_V1 => Some(BufferUse::Input),
        OP_SEEK_V1 | OP_TRUNCATE_V1 | OP_SYNC_V1 | OP_DATASYNC_V1 | OP_ADOPT_V1 | OP_CLOSE_V1
        | OP_ACCESS_V1 => Some(BufferUse::None),
        _ => None,
    }
}

/// x4 of a ring.
pub const fn ring_word_v1(op: u64, slot: usize) -> u64 {
    op | (slot as u64) << 32
}

/// The operation and the slot of a ring's x4.
pub const fn ring_parts_v1(word: u64) -> Option<(u64, usize)> {
    let op = word & 0xffff_ffff;
    let slot = (word >> 32) as usize;
    if buffer_use_v1(op).is_none() || slot >= RING_SLOTS_V1 {
        None
    } else {
        Some((op, slot))
    }
}

/// Live connections one server may hold. Beyond it opens use the Kernel path.
pub const MAX_CONNECTIONS_V1: usize = 64;
/// Request slots of one connection.
pub const RING_SLOTS_V1: usize = 4;
/// Pages of one slot's data window.
pub const SLOT_DATA_PAGES_V1: usize = 16;
pub const RING_PAGE_BYTES_V1: usize = 4096;
pub const SLOT_DATA_BYTES_V1: usize = SLOT_DATA_PAGES_V1 * RING_PAGE_BYTES_V1;
/// Pages of one connection: one control page and each slot's data window.
pub const RING_PAGES_V1: usize = 1 + RING_SLOTS_V1 * SLOT_DATA_PAGES_V1;
pub const RING_BYTES_V1: usize = RING_PAGES_V1 * RING_PAGE_BYTES_V1;

/// Byte offset of a slot's data window in the connection's pages.
pub const fn slot_data_offset_v1(slot: usize) -> usize {
    RING_PAGE_BYTES_V1 * (1 + slot * SLOT_DATA_PAGES_V1)
}

/// Control-page words (u64 index). The client writes a slot's request words
/// before its `REQUEST_SEQ`; the server writes the response words before its
/// `RESPONSE_SEQ`. Neither side trusts the other's words beyond bounds.
pub const WORD_MAGIC_V1: usize = 0;
/// First word of slot 0; each slot has `SLOT_WORDS_V1`.
pub const WORD_SLOTS_V1: usize = 8;
pub const SLOT_WORDS_V1: usize = 16;
/// Offsets inside a slot's words.
pub const SLOT_REQUEST_SEQ_V1: usize = 0;
pub const SLOT_REQUEST_OP_V1: usize = 1;
pub const SLOT_REQUEST_REFERENCE_V1: usize = 2;
pub const SLOT_REQUEST_OFFSET_V1: usize = 3;
pub const SLOT_REQUEST_LENGTH_V1: usize = 4;
pub const SLOT_REQUEST_ARG_V1: usize = 5;
pub const SLOT_RESPONSE_SEQ_V1: usize = 8;
pub const SLOT_RESPONSE_RESULT_V1: usize = 9;

pub const fn slot_word_v1(slot: usize, word: usize) -> usize {
    WORD_SLOTS_V1 + slot * SLOT_WORDS_V1 + word
}

/// Diagnostic counters in the client's own page. The server keeps served
/// and refused, and served per operation from `WORD_SERVED_OPS_V1`; the
/// client keeps rings it could not place (every slot in use) and requests
/// it stopped waiting for.
pub const WORD_SERVED_V1: usize = 128;
pub const WORD_REFUSED_V1: usize = 129;
pub const WORD_BUSY_V1: usize = 130;
pub const WORD_ABANDONED_V1: usize = 131;
pub const WORD_SERVED_OPS_V1: usize = 144;
/// Diagnostic counts a network connection's client keeps in its own page
/// (stage B4-2d, the libOS's INET calls). The server may print them and never
/// acts on them.
pub const WORD_CLIENT_COUNTS_V1: usize = 256;
pub const CLIENT_COUNTS_V1: usize = 32;
pub const RING_MAGIC_V1: u64 = 0x4b47_4343_5231_0002;

/// Response result: the server did not serve the request (unknown or foreign
/// reference, another operation, malformed request). The client adopts the
/// description again. A right the description lacks is the operation's own
/// errno, as the description answers it (stage 5b-4).
pub const RESULT_REFUSED_V1: i64 = -4096;

pub const EVENT_RUNG_V1: u64 = 1;
pub const EVENT_REVOKED_V1: u64 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectInfoV1 {
    pub connection: u64,
    /// Start of the connection's pages in the server.
    pub server_window: u64,
    pub pages: u64,
    /// One when this call created the connection.
    pub created: u64,
    /// The effective uid and gid the connection is stamped with: the owner of
    /// every file of the workspace as the group sees it (stat).
    pub owner_uid: u32,
    pub owner_gid: u32,
    /// The workspace generation the connection is stamped with.
    pub workspace: u64,
    /// The rest of that workspace's identity
    /// (`crate::linux_workspace::WorkspaceIdentity`): its root's full PID and
    /// its filesystem namespace. The files kind's are the bound server's PID
    /// and the root namespace.
    pub root_pid: u32,
    pub fs_namespace: u32,
    /// What the group may not do with names (`crate::withheld`,
    /// `crate::proc_self::OP_WITHHOLD_V1`), as the connection is stamped.
    pub withheld: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryInfoV1 {
    pub connection: u64,
    pub reference: u64,
    /// Start of the connection's pages in the caller.
    pub client_window: u64,
    pub pages: u64,
    /// Rings the Kernel admitted on this connection (diagnostic).
    pub rings: u64,
    /// The Kernel's own windows for this workspace: a read, a write or a
    /// listing larger than its window is short there.
    pub read_window: u64,
    pub write_window: u64,
    pub list_window: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventV1 {
    pub kind: u64,
    pub connection: u64,
    /// The reference, operation and slot of the admitted ring
    /// (`EVENT_RUNG_V1`), else zero. For `OP_ADOPT_V1` the reference word is
    /// the token of the description the caller held when it rang.
    pub reference: u64,
    pub operation: u64,
    pub slot: u64,
}

/// What `SELF_OP_OPEN_NETWORK_V1` returns.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkInfoV1 {
    pub connection: u64,
    /// Start of the connection's pages in the caller.
    pub client_window: u64,
    pub pages: u64,
    /// One when this call created the connection.
    pub created: u64,
    /// The NetworkOS slot (`crate::net::NET_XCHAN_V1_SLOT_*`) whose pages
    /// authenticated the holder, and that slot's net namespace.
    pub slot_kind: u32,
    pub net_namespace: u32,
}

/// One event of `SERVICE_OP_POLL_NETWORK_V1`: an admitted ring
/// (`EVENT_RUNG_V1`) or an ended connection (`EVENT_REVOKED_V1`, its window
/// already unmapped), with the stamp the Kernel took when the group opened
/// it. NetworkOS knows its peer from these words only.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkEventV1 {
    pub kind: u64,
    pub connection: u64,
    /// The operation and slot of the admitted ring, else zero.
    pub operation: u64,
    pub slot: u64,
    /// Start of the connection's pages in NetworkOS.
    pub server_window: u64,
    /// Full PID of the group's leader.
    pub leader: u32,
    pub slot_kind: u32,
    pub net_namespace: u32,
    /// The stamp's effective uid and gid.
    pub uid: u32,
    pub gid: u32,
    /// A filtered caller's ring (F1, stage B4-3): the Linux call its
    /// thread's ticket judged, and the socket id the connection names the
    /// ticket's descriptor by (zero: none, a socket to be made); both zero
    /// for an unfiltered caller. NetworkOS serves only an RPC that stands in
    /// for that call (`network_linux_calls_v1`) on that socket.
    pub judged_call: u32,
    pub judged_socket: u32,
    pub reserved: u32,
}

/// What `SERVICE_OP_ADOPTING_SOCKET_V1` writes: the adopted socket as its
/// issuing connection names it, and the authority that connection was
/// admitted with (`NetworkEventV1`'s words of its stamp).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdoptingSocketV1 {
    pub connection: u64,
    pub socket: u32,
    pub slot_kind: u32,
    pub net_namespace: u32,
    pub reserved: u32,
}

pub const ADOPTING_SOCKET_BYTES_V1: usize = core::mem::size_of::<AdoptingSocketV1>();
pub const CONNECT_INFO_BYTES_V1: usize = core::mem::size_of::<ConnectInfoV1>();
pub const QUERY_INFO_BYTES_V1: usize = core::mem::size_of::<QueryInfoV1>();
pub const EVENT_BYTES_V1: usize = core::mem::size_of::<EventV1>();
pub const NETWORK_INFO_BYTES_V1: usize = core::mem::size_of::<NetworkInfoV1>();
pub const NETWORK_EVENT_BYTES_V1: usize = core::mem::size_of::<NetworkEventV1>();

/// Kind Files (stage 5c): the ordinary file names of a Linux group that has
/// no private workspace and unchanged credentials (`run`, codex, the shells
/// and builds of the terminal) under the roots `FILES_ROOTS_V1` are the
/// bound LinuxCompat server's, in one mount all such groups share. The group
/// opens its own connection (`SELF_OP_OPEN_FILES_V1`): the Kernel admits a
/// caller without a Linux syscall filter, a changed root, a workspace or
/// changed credentials, and stamps it as it stamps a workspace connection
/// (the scope word is the files generation of the bound server).
///
/// Stage 5c-1: a group that has a private workspace opens its workspace
/// connection the same way (`FILES_KIND_WORKSPACE_V1`), with its own
/// credentials and the live workspace generation in the stamp, and asks its
/// names there with the same requests: the names below the routes the server
/// answers (`NAME_ROUTES_V1`) are the workspace's, a name the server finds
/// below no route the subject may use is `RESULT_LOWER_V1`. Its issued
/// descriptions are workspace descriptions of its table, retired to the
/// server as every workspace description is. A
/// operation is one request (`FilesNameRequestV1` and its names) at the
/// start of a slot's window, rung for the connection itself
/// (`SELF_OP_RING_FILES_V1`, operation `FILES_OP_NAME_V1`); the server learns
/// the ring from `SERVICE_OP_POLL_FILES_V1` and the connection's window and
/// stamp from `SERVICE_OP_DESCRIBE_FILES_V1`, never from the pages. An open
/// the server answers is issued first (`SERVICE_OP_ISSUE_FILE_V1`: the
/// reference is bound to the description's token on that connection); the
/// group then binds it once to a new descriptor of its own table
/// (`SELF_OP_BIND_FILE_V1`). Its fd operations, adoptions after fork, exec
/// or SCM_RIGHTS and their filter proofs are those of a workspace
/// description (`SELF_OP_QUERY_V1`, `SELF_OP_RING_V1`), on the files
/// connection. When the last descriptor of a description is gone, or an
/// issued one was never bound before its connection ended, the server takes
/// its token back (`SERVICE_OP_TAKE_RETIRED_FILES_V1`).
///
/// x1 = `FilesInfoV1` output, x2 = its size, x3 to x5 zero. Returns zero.
/// `EPERM` for a caller the files kind does not admit. A caller with a
/// private workspace gets its workspace connection (stage 5c-1), only while
/// that workspace is the attached one (`ESTALE` otherwise). With x1 and x2
/// zero and x3 `FILES_PROBE_V1`, nothing is made: the result is the
/// `FILES_KIND_*` the caller would get, or the refusal.
pub const SELF_OP_OPEN_FILES_V1: u64 = 6;
/// x3 of `SELF_OP_OPEN_FILES_V1`: only ask which kind.
pub const FILES_PROBE_V1: u64 = 1;
/// x1 = the connection, x2 = slot, x3 = `FILES_OP_NAME_V1`, x4 and x5 zero.
/// The caller wrote the request in the slot's window of its own mapping and
/// the request words. As `SELF_OP_RING_NETWORK_V1`: zero on admission, `EAGAIN`, `ETIMEDOUT`, `ESTALE`, `EPERM` for another group's.
pub const SELF_OP_RING_FILES_V1: u64 = 7;
/// x1 = the connection, x2 = a reference the server issued on it, x3 = zero
/// or `BIND_CLOEXEC_V1`, x4 and x5 zero. A new descriptor of the caller's
/// table for the issued description, once. Returns the descriptor; `ENOENT`
/// for a reference not issued (or bound already), `EPERM` / `ESTALE` as a
/// ring.
pub const SELF_OP_BIND_FILE_V1: u64 = 8;
/// Open the exec-only window of the caller owning the server build ticket
/// (x1). x2 = `FilesInfoV1` output, x3 = its size, x4 and x5 zero.
pub const SELF_OP_OPEN_IMAGE_BUILD_V1: u64 = 11;
/// Ring slot zero of the exec-only connection x1 for the BEGIN ticket x2.
/// x3 to x5 are zero. The sequence of this request and response is the ticket.
pub const SELF_OP_RING_IMAGE_BUILD_V1: u64 = 12;

/// Collect the calling subject's admitted ring. x1 is zero or
/// `RING_WITHDRAW_V1`. x2 through x5 are zero. Zero reports an answer;
/// `RING_PENDING_V1` reports that the server has yet to answer. Withdrawal
/// of an unanswered ring returns ETIMEDOUT. On ETIMEDOUT or ESTALE, a
/// server may have begun the operation so replay is unsafe.
pub const SELF_OP_COLLECT_RING_V1: u64 = 13;
pub const RING_WITHDRAW_V1: u64 = 1;
pub const RING_PENDING_V1: isize = 1;
/// Bound server only: x1 = `EventV1` array output, x2 = capacity. The ended
/// files connections once, then each admitted ring: a name request
/// (reference zero, `FILES_OP_NAME_V1`), a descriptor operation or an
/// adoption as on a workspace connection. Returns the count.
pub const SERVICE_OP_POLL_FILES_V1: u64 = 10;
/// Bound server only: x1 = a live files connection, x2 = `ConnectInfoV1`
/// output, x3 = its size. Its window in the server, its stamp's effective
/// uid and gid and its files generation (`workspace`). Returns zero.
pub const SERVICE_OP_DESCRIBE_FILES_V1: u64 = 11;
/// Bound server only: x1 = connection, x2 = reference (nonzero), x3 = the
/// description token (nonzero), x4 = the regular file's inode or zero, x5 =
/// the open flags the descriptor carries. Binds the reference on the
/// connection and keeps it for the group's `SELF_OP_BIND_FILE_V1`. Returns
/// zero; `EEXIST` for a token or reference in use, `ENOSPC` past
/// `FILES_ISSUED_MAX_V1` unbound issues.
pub const SERVICE_OP_ISSUE_FILE_V1: u64 = 12;
/// Bound server only, no argument: one token no descriptor holds any more,
/// or zero. The Kernel forgets its bindings on every files connection.
pub const SERVICE_OP_TAKE_RETIRED_FILES_V1: u64 = 13;
/// The operation of a files name ring. Not a descriptor operation.
pub const FILES_OP_NAME_V1: u64 = 64;
/// A build ring in the Files poll. The event's reference is the BEGIN
/// ticket. The connection can only submit this operation.
pub const FILES_OP_IMAGE_BUILD_V1: u64 = 65;
/// Issued and not yet bound descriptions of one connection.
pub const FILES_ISSUED_MAX_V1: usize = 64;
/// The roots of the files mount, below `/`, each with its directory mode.
pub const FILES_ROOTS_V1: [(&[u8], u32); 3] =
    [(b"tmp", 0o1777), (b"root", 0o700), (b"home", 0o755)];

/// `FilesInfoV1::kind`: the files mount every group without a workspace
/// shares, or the caller's own private workspace (stage 5c-1).
pub const FILES_KIND_SHARED_V1: u64 = 1;
pub const FILES_KIND_WORKSPACE_V1: u64 = 2;
pub const FILES_KIND_IMAGE_BUILD_V1: u64 = 3;

/// The `operation` of a name request that asks for the server's routes of
/// the connection's workspace (stage 5c-1): no name, an output of at most
/// `ROUTES_BYTES_V1`. The answer is the table `routes_encode_v1` wrote. A
/// workspace's routes are the server's: the Kernel does not read them.
pub const NAME_ROUTES_V1: u32 = 0x1_0000;
/// The `operation` of a name request that asks the server to build the
/// caller's next image (exec, DESIGN-EXEC-1210 10 節): the caller began its
/// unpublished image for the server (`image_replacement` BEGIN with
/// `BEGIN_SERVER_BUILT_V1`), and the server builds it there, finishes it and
/// endorses it when the exec is the browser's network service. `mode` is the
/// BEGIN ticket and the first name is the executable's absolute path.
/// There is no second name or output. The body after the name is
/// [`ImageBuildRequestV1`]'s. Only the exec-only connection takes it. The answer
/// is zero (finished), `IMAGE_BUILD_ENDORSED_V1` (finished and endorsed) or
/// a negative errno: the server did not build it, and the caller discards
/// its image and builds one itself.
pub const NAME_IMAGE_BUILD_V1: u32 = 0x1_0001;
/// The answer of a build request whose image the server also endorsed.
pub const IMAGE_BUILD_ENDORSED_V1: i64 = 1;
/// The counts of the build request's argv and envp strings (little-endian u32).
const IMAGE_BUILD_HEAD_BYTES_V1: usize = 8;

/// The bytes of a build request whose path is `path_len` bytes and whose
/// strings are `strings` bytes, each string's NUL included.
pub const fn image_build_bytes_v1(path_len: usize, strings: usize) -> usize {
    FILES_NAME_HEADER_BYTES_V1 + path_len + IMAGE_BUILD_HEAD_BYTES_V1 + strings
}

/// Write the start of a build request into `out`: the name request, the path
/// and the body's counts. The `argc + envc` strings follow at the
/// returned offset, argv first, each with its NUL. `None` when `out` is too
/// small or the path is not one name.
pub fn image_build_head_v1(
    out: &mut [u8],
    ticket: u64,
    path: &[u8],
    argc: u32,
    envc: u32,
) -> Option<usize> {
    if ticket == 0
        || ticket > i64::MAX as u64
        || path.is_empty()
        || path.len() > crate::linux_workspace::PATH_MAX
        || path.contains(&0)
    {
        return None;
    }
    let request = FilesNameRequestV1 {
        operation: NAME_IMAGE_BUILD_V1,
        mode: ticket,
        first_len: path.len() as u32,
        ..FilesNameRequestV1::default()
    };
    let end = image_build_bytes_v1(path.len(), 0);
    let out = out.get_mut(..end)?;
    out[..FILES_NAME_HEADER_BYTES_V1].copy_from_slice(&request.to_bytes());
    let mut at = FILES_NAME_HEADER_BYTES_V1;
    out[at..at + path.len()].copy_from_slice(path);
    at += path.len();
    for word in [argc, envc] {
        out[at..at + 4].copy_from_slice(&word.to_le_bytes());
        at += 4;
    }
    Some(end)
}

/// A build request as the server reads it from its copy of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageBuildRequestV1<'a> {
    /// The BEGIN ticket. The Kernel checks it against the live ring's owner.
    pub ticket: u64,
    pub path: &'a [u8],
    argc: usize,
    envc: usize,
    /// The strings, each with its NUL; exactly `argc + envc` of them.
    strings: &'a [u8],
}

impl<'a> ImageBuildRequestV1<'a> {
    /// The request of `frame`, or `None` when it is not a well-formed build
    /// request: another operation, a nonzero word it does not use, no path,
    /// or strings that are not exactly the counted ones.
    pub fn parse(frame: &'a [u8]) -> Option<Self> {
        let (request, path, second) = FilesNameRequestV1::parse(frame)?;
        if request.operation != NAME_IMAGE_BUILD_V1
            || request.flags != 0
            || request.directory != 0
            || request.other_directory != 0
            || request.output_limit != 0
            || !second.is_empty()
            || path.is_empty()
            || request.mode == 0
            || request.mode > i64::MAX as u64
        {
            return None;
        }
        let body = frame.get(FILES_NAME_HEADER_BYTES_V1 + path.len()..)?;
        let head = body.get(..IMAGE_BUILD_HEAD_BYTES_V1)?;
        let word = |i: usize| u32::from_le_bytes(head[4 * i..4 * i + 4].try_into().unwrap());
        let (argc, envc) = (word(0) as usize, word(1) as usize);
        let strings = &body[IMAGE_BUILD_HEAD_BYTES_V1..];
        let count = argc.checked_add(envc)?;
        if strings.iter().filter(|b| **b == 0).count() != count
            || strings.last().is_some_and(|b| *b != 0)
        {
            return None;
        }
        Some(Self {
            ticket: request.mode,
            path,
            argc,
            envc,
            strings,
        })
    }

    pub fn argc(&self) -> usize {
        self.argc
    }

    pub fn envc(&self) -> usize {
        self.envc
    }

    /// The strings without their NULs: argv's, then envp's.
    pub fn strings(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let all = self.strings;
        let mut at = 0;
        core::iter::from_fn(move || {
            let rest = all.get(at..).filter(|rest| !rest.is_empty())?;
            let len = rest.iter().position(|b| *b == 0)?;
            at += len + 1;
            Some(&rest[..len])
        })
    }
}
/// The result of a name request whose name lies below no route the subject
/// may use (a route for FIDO subjects without the grant, or none at all):
/// the name is not the connection's, and the ordinary call answers it.
pub const RESULT_LOWER_V1: i64 = -4097;
/// The control-page word where the server keeps the generation of its route
/// table; a client whose copy is older asks for the routes again.
pub const WORD_ROUTES_V1: usize = 320;
/// Bytes of one route in the table: its flags, its prefix's length and the
/// prefix (`crate::vfs_mount::MAX_PREFIX`).
pub const ROUTE_ENTRY_BYTES_V1: usize = 4 + crate::vfs_mount::MAX_PREFIX;
/// Bytes of a route table: the generation, the count and the routes.
pub const ROUTES_BYTES_V1: usize = 16 + crate::vfs_mount::MAX_ROUTES * ROUTE_ENTRY_BYTES_V1;
/// The result of an `Open` of a FIFO node (stage U-4): nothing is issued;
/// the answer's bytes are the node's secret
/// (`abi::channel::KEY_SECRET_BYTES_V1`), under which the opener meets the
/// other side in the Kernel's table of names (`KEY_FIFO_*`, scoped to the
/// caller's workspace). Neither an errno nor the refusal.
pub const RESULT_FIFO_V1: i64 = -4098;

/// A read-only Open asking for the inode explicitly accepts a progress
/// reply. Legacy Open (output_limit zero) always waits for a final result.
pub const OPEN_PROGRESS_BYTES_V1: u32 = crate::linux_workspace::INODE_BYTES as u32;
/// A checked read-only open has made progress on immutable content and
/// issued nothing. Only this response allows another name request; errors
/// (including timeout) are final. The next request checks authority anew.
pub const RESULT_CHECKING_V1: i64 = -4099;

/// Kind Files, the overlay: the description is a directory of the upper
/// layer that merges with the lower one of the same name (a listing adds
/// the lower names the upper has not).
pub const OPEN_MERGED_V1: u64 = 2;

/// Kind Files, the overlay over the boot filesystem (stage 5c): the mount's
/// root is `/`, an upper layer over the read-only boot archive (the lower
/// layer, the Kernel's boot index). A name the upper layer lacks in a
/// directory that merges with the lower one is `RESULT_LOWER_V1`; after a
/// link of the upper layer, the answer's bytes are the absolute name to look
/// up below instead. A removed lower name is a whiteout of the upper layer,
/// hidden from merged listings along with the lower name it covers. A new
/// directory in the upper layer hides the lower one.
///
/// The high half of a name request's `mode` carries the libOS's facts about
/// the lower layer (the server keeps no copy of it): `FILES_MODE_NEW_V1`
/// the lower layer has no node at the name (a creation goes ahead),
/// `FILES_MODE_COPY_UP_V1` a Mkdir makes the directory the lower layer has
/// (merging with it, its parent unchanged), `FILES_MODE_WHITEOUT_V1` an
/// Unlink or a Rename leaves a whiteout at the (old) name.
pub const FILES_MODE_NEW_V1: u64 = 1 << 32;
pub const FILES_MODE_COPY_UP_V1: u64 = 1 << 33;
pub const FILES_MODE_WHITEOUT_V1: u64 = 1 << 34;
pub const FILES_MODES_V1: u64 = FILES_MODE_NEW_V1 | FILES_MODE_COPY_UP_V1 | FILES_MODE_WHITEOUT_V1;
/// The control-page words of the overlay's changed directories: a
/// generation (zero until the server first wrote the table to this
/// connection), then a bit table. A directory of the lower tree whose
/// entries the upper layer changed (made, removed, replaced) sets the bit of
/// its canonical absolute name (`changed_bit_v1`); bits are never cleared. A
/// name none of whose directories has its bit set is the lower layer's alone.
pub const WORD_CHANGED_V1: usize = 384;
pub const CHANGED_WORDS_V1: usize = 64;
pub const CHANGED_BITS_V1: usize = CHANGED_WORDS_V1 * 64;

/// FNV-1a over a canonical absolute directory name: the hash a changed
/// directory's bit comes from. `changed_hash_v1(b"")` starts a name and
/// `changed_extend_v1` adds `/` and a component, so `/a/b` is reached
/// component by component; the root is `changed_hash_v1(b"/")`.
pub const fn changed_hash_v1(bytes: &[u8]) -> u64 {
    changed_extend_v1(0xcbf2_9ce4_8422_2325, bytes)
}

pub const fn changed_extend_v1(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
}

/// The bit of a hash in the table.
pub const fn changed_bit_v1(hash: u64) -> usize {
    (hash ^ (hash >> 32)) as usize % CHANGED_BITS_V1
}

/// One route of a table: its absolute prefix and `crate::vfs_mount::ROUTE_*`
/// flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteV1 {
    pub flags: u16,
    pub len: u16,
    pub prefix: [u8; crate::vfs_mount::MAX_PREFIX],
}

impl RouteV1 {
    pub fn prefix(&self) -> &[u8] {
        &self.prefix[..usize::from(self.len).min(crate::vfs_mount::MAX_PREFIX)]
    }

    /// The name below this route of normalized absolute `path` (`.` for the
    /// route's root), as `crate::vfs_mount::MountRoute` selects it.
    pub fn rest<'a>(&self, path: &'a [u8]) -> Option<&'a [u8]> {
        let rest = path.strip_prefix(self.prefix())?;
        if rest.is_empty() {
            return Some(b".");
        }
        let rest = rest.strip_prefix(b"/")?;
        Some(if rest.is_empty() { b"." } else { rest })
    }
}

/// Write the table of `routes` (generation `generation`) to `out`; its
/// length, or `None` when it does not fit.
pub fn routes_encode_v1<'a>(
    generation: u64,
    routes: impl Iterator<Item = (&'a [u8], u16)>,
    out: &mut [u8],
) -> Option<usize> {
    let head = out.get_mut(..16)?;
    head[..8].copy_from_slice(&generation.to_le_bytes());
    let mut count = 0usize;
    let mut at = 16;
    for (prefix, flags) in routes {
        if prefix.len() > crate::vfs_mount::MAX_PREFIX || count == crate::vfs_mount::MAX_ROUTES {
            return None;
        }
        let entry = out.get_mut(at..at + ROUTE_ENTRY_BYTES_V1)?;
        entry.fill(0);
        entry[..2].copy_from_slice(&flags.to_le_bytes());
        entry[2..4].copy_from_slice(&(prefix.len() as u16).to_le_bytes());
        entry[4..4 + prefix.len()].copy_from_slice(prefix);
        at += ROUTE_ENTRY_BYTES_V1;
        count += 1;
    }
    out[8..16].copy_from_slice(&(count as u64).to_le_bytes());
    Some(at)
}

/// The generation and the routes of a table the server wrote, or `None`
/// when it is malformed (a client keeps no route then).
pub fn routes_decode_v1(
    bytes: &[u8],
) -> Option<(u64, [Option<RouteV1>; crate::vfs_mount::MAX_ROUTES])> {
    let word = |at: usize| -> Option<u64> {
        Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    };
    let generation = word(0)?;
    let count = usize::try_from(word(8)?).ok()?;
    if count > crate::vfs_mount::MAX_ROUTES {
        return None;
    }
    let mut routes = [None; crate::vfs_mount::MAX_ROUTES];
    for (index, route) in routes.iter_mut().take(count).enumerate() {
        let at = 16 + index * ROUTE_ENTRY_BYTES_V1;
        let entry = bytes.get(at..at + ROUTE_ENTRY_BYTES_V1)?;
        let len = u16::from_le_bytes([entry[2], entry[3]]);
        if len == 0 || usize::from(len) > crate::vfs_mount::MAX_PREFIX || entry[4] != b'/' {
            return None;
        }
        let mut prefix = [0; crate::vfs_mount::MAX_PREFIX];
        prefix.copy_from_slice(&entry[4..]);
        *route = Some(RouteV1 {
            flags: u16::from_le_bytes([entry[0], entry[1]]),
            len,
            prefix,
        });
    }
    Some((generation, routes))
}

/// The route of `routes` that owns normalized absolute `path` (the longest
/// prefix), with the name below it.
pub fn route_of_v1<'a, 'r>(
    routes: &'r [Option<RouteV1>],
    path: &'a [u8],
) -> Option<(&'r RouteV1, &'a [u8])> {
    let mut best: Option<(&RouteV1, &[u8])> = None;
    for route in routes.iter().flatten() {
        if let Some(rest) = route.rest(path)
            && best.is_none_or(|(prior, _)| prior.len < route.len)
        {
            best = Some((route, rest));
        }
    }
    best
}

/// What `SELF_OP_OPEN_FILES_V1` returns.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FilesInfoV1 {
    pub connection: u64,
    /// Start of the connection's pages in the caller.
    pub client_window: u64,
    pub pages: u64,
    /// One when this call created the connection.
    pub created: u64,
    /// `FILES_KIND_SHARED_V1` or `FILES_KIND_WORKSPACE_V1`.
    pub kind: u64,
}

/// A files name request at the start of the slot's window, followed by the
/// first name and the second name (no NULs). Names are relative to
/// `directory` / `other_directory`: a reference of a directory description
/// bound on the connection, or zero for the mount's root (`/`, holding the
/// roots). `operation` is a `crate::linux_workspace::WorkspaceOperation`;
/// `flags`, `mode` and `output_limit` are its header's flags, offset and
/// output limit. The answer is the result word and, for an output, its bytes
/// at the start of the window: an `Open` answers the reference of the issued
/// description and its 8-byte inode (zero: not a regular file), or for a
/// FIFO node `RESULT_FIFO_V1` and the node's secret. With the explicit
/// `OPEN_PROGRESS_BYTES_V1` limit an open may also answer
/// `RESULT_CHECKING_V1` without data. A `BindSocket` or a
/// `ConnectSocket` that is let through answers 0 and the socket's secret.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FilesNameRequestV1 {
    pub operation: u32,
    pub flags: u32,
    pub mode: u64,
    pub directory: u64,
    pub other_directory: u64,
    pub first_len: u32,
    pub second_len: u32,
    pub output_limit: u32,
    pub reserved: u32,
}

pub const FILES_INFO_BYTES_V1: usize = core::mem::size_of::<FilesInfoV1>();
pub const FILES_NAME_HEADER_BYTES_V1: usize = core::mem::size_of::<FilesNameRequestV1>();

impl FilesNameRequestV1 {
    /// O_ACCMODE, O_CREAT and O_TRUNC must all be clear. In particular
    /// an unsuccessful mutating syscall can never ask to be replayed.
    pub fn can_resume_open(&self) -> bool {
        self.operation == crate::linux_workspace::WorkspaceOperation::Open as u32
            && self.output_limit == OPEN_PROGRESS_BYTES_V1
            && self.flags & 0o1103 == 0
            && self.mode == 0
            && self.second_len == 0
    }

    pub fn to_bytes(&self) -> [u8; FILES_NAME_HEADER_BYTES_V1] {
        let mut out = [0u8; FILES_NAME_HEADER_BYTES_V1];
        out[0..4].copy_from_slice(&self.operation.to_le_bytes());
        out[4..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.mode.to_le_bytes());
        out[16..24].copy_from_slice(&self.directory.to_le_bytes());
        out[24..32].copy_from_slice(&self.other_directory.to_le_bytes());
        out[32..36].copy_from_slice(&self.first_len.to_le_bytes());
        out[36..40].copy_from_slice(&self.second_len.to_le_bytes());
        out[40..44].copy_from_slice(&self.output_limit.to_le_bytes());
        out[44..48].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    /// The request and its two names, or `None` when the lengths do not fit
    /// `bytes` (the copy the server took of the window) or a field is not
    /// zero where it must be.
    pub fn parse(bytes: &[u8]) -> Option<(Self, &[u8], &[u8])> {
        let head = bytes.get(..FILES_NAME_HEADER_BYTES_V1)?;
        let u32_at =
            |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let u64_at = |at: usize| (u64::from(u32_at(at + 4)) << 32) | u64::from(u32_at(at));
        let request = Self {
            operation: u32_at(0),
            flags: u32_at(4),
            mode: u64_at(8),
            directory: u64_at(16),
            other_directory: u64_at(24),
            first_len: u32_at(32),
            second_len: u32_at(36),
            output_limit: u32_at(40),
            reserved: u32_at(44),
        };
        let first_len = request.first_len as usize;
        let second_len = request.second_len as usize;
        if request.reserved != 0
            || first_len > crate::linux_workspace::PATH_MAX
            || second_len > crate::linux_workspace::PATH_MAX
            || request.output_limit as usize > SLOT_DATA_BYTES_V1
        {
            return None;
        }
        let names = bytes.get(FILES_NAME_HEADER_BYTES_V1..)?;
        let first = names.get(..first_len)?;
        let second = names.get(first_len..first_len.checked_add(second_len)?)?;
        if first.contains(&0) || second.contains(&0) {
            return None;
        }
        Some((request, first, second))
    }
}

/// The name of normalized absolute `path` in the files mount (without its
/// leading `/`), when it is a root of `FILES_ROOTS_V1` or below one.
pub fn files_relative_v1(path: &[u8]) -> Option<&[u8]> {
    let rest = path.strip_prefix(b"/")?;
    FILES_ROOTS_V1.iter().find_map(|(root, _)| {
        let tail = rest.strip_prefix(*root)?;
        (tail.is_empty() || tail.starts_with(b"/")).then_some(rest)
    })
}

/// The overlay's trees the Kernel and the libOS keep apart: `/proc`, `/sys`
/// and `/dev` are no names of the upper layer.
pub const OVERLAY_APART_V1: [&[u8]; 3] = [b"proc", b"sys", b"dev"];

/// The name of normalized absolute `path` in the overlay (without its
/// leading `/`): any name but the root's own and those below
/// `OVERLAY_APART_V1`.
pub fn overlay_relative_v1(path: &[u8]) -> Option<&[u8]> {
    let rest = path.strip_prefix(b"/")?;
    let first = rest.split(|b| *b == b'/').next()?;
    (!first.is_empty() && !OVERLAY_APART_V1.contains(&first)).then_some(rest)
}

/// A socket id of a socket operation: nonzero and below 2^32.
pub const fn socket_id_v1(word: u64) -> Option<u32> {
    if word == 0 || word > u32::MAX as u64 {
        None
    } else {
        Some(word as u32)
    }
}

/// Stage B4-3: the Linux/AArch64 calls whose effect one network RPC of the
/// libOS performs, by its opcode (`crate::net::NetSockOpcode`, or the adopting
/// RPC `crate::net::NET_SOCK_OPCODE_ADOPT_V1`). A filtered caller's network
/// ring stands in for a Linux call only on the Kernel's judgment of one of
/// these numbers (F1, the number and its x0 descriptor, until the redirected
/// call returns): the Kernel admits it on such a ticket and names the call
/// and the socket of its descriptor to NetworkOS (`NetworkEventV1`), which
/// serves only an RPC whose opcode stands in for that call on that socket.
/// An RPC without numbers (the connection's control requests) stands in for
/// none.
pub const fn network_linux_calls_v1(opcode: u32) -> &'static [u32] {
    use crate::net::NetSockOpcode as Op;
    const BIND: u32 = 200;
    const LISTEN: u32 = 201;
    const ACCEPT: u32 = 202;
    const CONNECT: u32 = 203;
    const SENDTO: u32 = 206;
    const RECVFROM: u32 = 207;
    const SHUTDOWN: u32 = 210;
    const SENDMSG: u32 = 211;
    const RECVMSG: u32 = 212;
    const ACCEPT4: u32 = 242;
    const RECVMMSG: u32 = 243;
    const SENDMMSG: u32 = 269;
    const READ: u32 = 63;
    const WRITE: u32 = 64;
    const READV: u32 = 65;
    const WRITEV: u32 = 66;
    const IOCTL: u32 = 29;
    const CLOSE: u32 = 57;
    // A send of a socket not bound yet binds it first.
    const SENDS: &[u32] = &[WRITE, WRITEV, SENDTO, SENDMSG, SENDMMSG];
    const RECEIVES: &[u32] = &[READ, READV, RECVFROM, RECVMSG, RECVMMSG, IOCTL];
    if opcode == crate::net::NET_SOCK_OPCODE_ADOPT_V1 {
        // The first call on a socket another group made.
        return &[
            BIND, LISTEN, ACCEPT, CONNECT, SENDTO, RECVFROM, SHUTDOWN, SENDMSG, RECVMSG, ACCEPT4,
            RECVMMSG, SENDMMSG, READ, WRITE, READV, WRITEV, IOCTL,
        ];
    }
    match opcode {
        x if x == Op::Bind as u32 || x == Op::Bind6 as u32 || x == Op::TcpLocalBind as u32 => {
            &[BIND, CONNECT, SENDTO, SENDMSG, SENDMMSG]
        }
        x if x == Op::Send as u32 || x == Op::Send6 as u32 || x == Op::TcpSend as u32 => SENDS,
        x if x == Op::Recv as u32
            || x == Op::Recv6 as u32
            || x == Op::RecvAvailable as u32
            || x == Op::TcpRecv as u32
            || x == Op::TcpRecvWait as u32
            || x == Op::TcpPeek as u32
            || x == Op::TcpPeekWait as u32 =>
        {
            RECEIVES
        }
        x if x == Op::TcpOpen as u32 || x == Op::TcpOpen6 as u32 => &[CONNECT],
        x if x == Op::TcpLocalListen as u32 => &[LISTEN],
        x if x == Op::TcpLocalAccept as u32 => &[ACCEPT, ACCEPT4],
        x if x == Op::TcpShutdown as u32 => &[SHUTDOWN],
        x if x == Op::Close as u32 || x == Op::TcpClose as u32 => &[CLOSE],
        // The addresses of the caller's own network (SIOCGIFCONF).
        x if x == Op::NetCfgGetV2 as u32 => &[IOCTL],
        _ => &[],
    }
}

/// Every number of `network_linux_calls_v1`: a ticket of one of them admits a
/// filtered caller's network operations (F1).
pub const NETWORK_LINUX_CALLS_V1: [u32; 18] = [
    29, 57, 63, 64, 65, 66, 200, 201, 202, 203, 206, 207, 210, 211, 212, 242, 243, 269,
];

/// A network ring's x2 (slot) and x3 (operation), when both are known.
pub const fn network_ring_v1(slot: u64, operation: u64) -> Option<usize> {
    if operation == NETWORK_OP_RPC_V1 && slot < RING_SLOTS_V1 as u64 {
        Some(slot as usize)
    } else {
        None
    }
}

/// The bulk bytes of a network request or answer of `length` bytes: zero for
/// a plain RPC, `None` for a length that is neither.
pub const fn network_bulk_v1(length: u64) -> Option<usize> {
    if length == NETWORK_RPC_BYTES_V1 as u64 {
        Some(0)
    } else if length >= NETWORK_BULK_OFFSET_V1 as u64 && length <= SLOT_DATA_BYTES_V1 as u64 {
        Some(length as usize - NETWORK_BULK_OFFSET_V1)
    } else {
        None
    }
}

/// A network ring's response the client accepts: the RPC's answer in the
/// slot's window (with its bulk bytes, if any), the refusal, or nothing it
/// can use.
pub const fn network_response_v1(result: i64) -> Response {
    if result == RESULT_REFUSED_V1 {
        Response::Refused
    } else if result >= 0 && network_bulk_v1(result as u64).is_some() {
        Response::Bytes(result as usize)
    } else if is_errno_v1(result) {
        Response::Errno(result)
    } else {
        Response::Malformed
    }
}

/// The length a client may ring for: never larger than a slot's window.
pub const fn ring_length_v1(length: u64) -> Option<usize> {
    if length as usize > SLOT_DATA_BYTES_V1 || length > SLOT_DATA_BYTES_V1 as u64 {
        None
    } else {
        Some(length as usize)
    }
}

/// A response the client accepts for an operation that asked for `asked`
/// bytes: an errno, the refusal, or a result the operation can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Errno(i64),
    /// Bytes in the slot's window (read, pread, list, stat) or bytes taken
    /// (write, pwrite); at most what was asked.
    Bytes(usize),
    /// The resulting offset (seek) or zero (truncate, sync).
    Value(i64),
    /// The server did not serve it: the ordinary call answers.
    Refused,
    /// A result the request cannot have.
    Malformed,
}

pub const fn response_v1(op: u64, result: i64, asked: usize) -> Response {
    if result == RESULT_REFUSED_V1 {
        return Response::Refused;
    }
    if is_errno_v1(result) {
        return Response::Errno(result);
    }
    match op {
        OP_READ_V1 | OP_PREAD_V1 | OP_LIST_V1 | OP_WRITE_V1 | OP_PWRITE_V1
            if result >= 0 && result as u64 <= asked as u64 && asked <= SLOT_DATA_BYTES_V1 =>
        {
            Response::Bytes(result as usize)
        }
        OP_STAT_V1 if result == STAT_BYTES_V1 as i64 => Response::Bytes(STAT_BYTES_V1),
        OP_STATFS_V1 if result == crate::linux_workspace::STATFS_BYTES as i64 => {
            Response::Bytes(crate::linux_workspace::STATFS_BYTES)
        }
        OP_LOCK_V1 if result == LOCK_BYTES_V1 as i64 => Response::Bytes(LOCK_BYTES_V1),
        OP_READLINK_V1 if result >= 0 && result as u64 <= asked as u64 => {
            Response::Bytes(result as usize)
        }
        OP_SEEK_V1 | OP_MAP_SHARED_V1 if result >= 0 => Response::Value(result),
        OP_TRUNCATE_V1 | OP_SYNC_V1 | OP_DATASYNC_V1 | OP_ADOPT_V1 | OP_LOCK_V1 | OP_CLOSE_V1
        | OP_ACCESS_V1
            if result == 0 =>
        {
            Response::Value(0)
        }
        _ => Response::Malformed,
    }
}

pub const fn is_errno_v1(result: i64) -> bool {
    result < 0 && result > RESULT_REFUSED_V1
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    #[test]
    fn ring_admission_binds_the_checked_operation_before_each_transfer() {
        use crate::linux_seccomp::TicketUseV1 as Use;
        for op in 0..=OPS_V1 as u64 {
            let aliases = filtered_linux_aliases_v1(op);
            let query = RingAdmissionV1::adoption(op, 7);
            assert_eq!(query.is_some(), !aliases.is_empty(), "{op}");
            if let Some(query) = query {
                assert_eq!(query.proof().unwrap().get(), op);
                assert_eq!(RingAdmissionV1::ring(OP_ADOPT_V1, 7, 0, 0, op), Some(query));
                let descriptor = ticket_linux_call_v1(op).map(|nr| {
                    assert!(aliases.contains(&nr));
                    assert_eq!(ticket_operation_v1(u64::from(nr)), Some(op));
                    assert_eq!(ticket_operation_v1((1 << 32) | u64::from(nr)), None);
                    Use::Descriptor { nr, fd: 7 }
                });
                assert_eq!(query.ticket(), descriptor);
            } else if op != 0 {
                assert_eq!(RingAdmissionV1::ring(OP_ADOPT_V1, 7, 0, 0, op), None);
            }
        }
        let unfiltered = RingAdmissionV1::UNFILTERED;
        assert!(unfiltered.proof().is_none() && unfiltered.ticket().is_none());
        assert_eq!(
            RingAdmissionV1::ring(OP_ADOPT_V1, 7, 0, 0, 0),
            Some(unfiltered)
        );
        assert_eq!(
            RingAdmissionV1::ring(OP_MAP_SHARED_V1, 7, 8, 8, 0),
            Some(unfiltered)
        );
        for unknown in [0, OPS_V1 as u64, u64::MAX, OP_READ_V1 | (1 << 32)] {
            assert!(RingAdmissionV1::ring(unknown, 7, 0, 0, 0).is_none());
        }
        assert!(RingAdmissionV1::ring(OP_ADOPT_V1, 7, 0, 0, u64::MAX).is_none());
        assert!(RingAdmissionV1::ring(OP_READ_V1, 7, 0, 0, OP_WRITE_V1).is_none());
    }

    #[test]
    fn descriptor_adoption_never_substitutes_for_a_transfer_or_named_stat() {
        let args = [7, 0x1000, 12, 0, 0, 0];
        let request = |op, addr, len, name| RingAdmissionV1::ring(op, 7, addr, len, name).unwrap();
        for (op, nr) in [(OP_READ_V1, 63), (OP_WRITE_V1, 64), (OP_LIST_V1, 61)] {
            let part = request(op, 0x1004, 8, 0).ticket().unwrap();
            assert!(part.matches(nr, &args));
            assert!(!part.matches(nr + 1, &args));
            assert!(!part.matches(nr, &[6, 0x1000, 12, 0, 0, 0]));
            assert!(
                !request(op, 0x1004, 9, 0)
                    .ticket()
                    .unwrap()
                    .matches(nr, &args)
            );
            assert!(
                !request(op, u64::MAX, 2, 0)
                    .ticket()
                    .unwrap()
                    .matches(nr, &args)
            );
        }
        let stat = request(OP_STAT_V1, 0x1000, 128, 0).ticket().unwrap();
        assert!(stat.matches(80, &args));
        assert!(!stat.matches(80, &[7, 0x1001, 12, 0, 0, 0]));
        assert!(request(OP_STAT_V1, 0x1000, 128, 1).ticket().is_none());
        for op in [OP_PREAD_V1, OP_PWRITE_V1, OP_SEEK_V1, OP_LOCK_V1] {
            let checked = request(op, 0, 0, 0);
            assert!(checked.proof().is_some() && checked.ticket().is_none());
        }
        for (op, nr) in [(OP_CLOSE_V1, 57), (OP_SYNC_V1, 82), (OP_DATASYNC_V1, 83)] {
            let ticket = request(op, 0, 0, 0).ticket().unwrap();
            assert!(ticket.matches(nr, &args));
            assert!(!ticket.matches(nr + 1, &args));
        }
    }

    /// A build request with `strings` (argv then envp), as a client writes it.
    fn build_frame(path: &[u8], argv: &[&[u8]], env: &[&[u8]]) -> std::vec::Vec<u8> {
        let strings: usize = argv.iter().chain(env).map(|s| s.len() + 1).sum();
        let mut out = std::vec![0u8; image_build_bytes_v1(path.len(), strings)];
        let mut at =
            image_build_head_v1(&mut out, 4114, path, argv.len() as u32, env.len() as u32).unwrap();
        for s in argv.iter().chain(env) {
            out[at..at + s.len()].copy_from_slice(s);
            at += s.len() + 1;
        }
        assert_eq!(at, out.len());
        out
    }

    #[test]
    fn a_build_request_reads_back_its_ticket_path_and_strings() {
        let path = b"/usr/lib/chromium/chromium";
        let argv: [&[u8]; 3] = [b"chromium", b"", b"--type=utility"];
        let env: [&[u8]; 1] = [b"HOME=/tmp/dawn"];
        let frame = build_frame(path, &argv, &env);
        let request = ImageBuildRequestV1::parse(&frame).unwrap();
        assert_eq!((request.ticket, request.path), (4114, &path[..]));
        assert_eq!((request.argc(), request.envc()), (3, 1));
        let all: std::vec::Vec<&[u8]> = request.strings().collect();
        assert_eq!(all, [&argv[..], &env[..]].concat());
        // No strings at all.
        let empty = build_frame(path, &[], &[]);
        assert_eq!(
            ImageBuildRequestV1::parse(&empty)
                .unwrap()
                .strings()
                .count(),
            0
        );
        // A string past the counted ones, one missing, an unterminated one.
        let mut extra = frame.clone();
        extra.extend_from_slice(b"x\0");
        assert!(ImageBuildRequestV1::parse(&extra).is_none());
        assert!(ImageBuildRequestV1::parse(&frame[..frame.len() - 1]).is_none());
        let mut short = frame.clone();
        let envc = FILES_NAME_HEADER_BYTES_V1 + path.len() + 4;
        short[envc..envc + 4].copy_from_slice(&2u32.to_le_bytes());
        assert!(ImageBuildRequestV1::parse(&short).is_none());
        // Another operation, an unused word, or a missing ticket.
        for (at, value) in [(0usize, NAME_ROUTES_V1 as u64), (4, 1), (16, 7), (40, 8)] {
            let mut other = frame.clone();
            other[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
            assert!(ImageBuildRequestV1::parse(&other).is_none(), "word {at}");
        }
        let mut no_ticket = frame.clone();
        no_ticket[8..16].fill(0);
        assert!(ImageBuildRequestV1::parse(&no_ticket).is_none());
        // The head refuses what no request can carry.
        let mut out = [0u8; 256];
        assert!(image_build_head_v1(&mut out, 0, b"/a", 0, 0).is_none());
        assert!(image_build_head_v1(&mut out, 1, b"", 0, 0).is_none());
        assert!(image_build_head_v1(&mut out, 1, b"/a\0b", 0, 0).is_none());
        assert!(image_build_head_v1(&mut out[..80], 1, &[b'a'; 40], 0, 0).is_none());
    }

    /// Stage B4-3: each RPC stands in only for the Linux calls whose effect
    /// it performs; an unknown opcode and a control request for none, but the
    /// question of the network's addresses, which an ioctl asks.
    #[test]
    fn a_network_rpc_names_the_linux_calls_it_performs() {
        use crate::net::NetSockOpcode as Op;
        let calls = |op: Op| network_linux_calls_v1(op as u32);
        assert_eq!(calls(Op::TcpOpen), &[203]);
        assert_eq!(calls(Op::TcpOpen6), &[203]);
        assert_eq!(calls(Op::TcpLocalListen), &[201]);
        assert_eq!(calls(Op::TcpLocalAccept), &[202, 242]);
        assert_eq!(calls(Op::TcpShutdown), &[210]);
        for op in [Op::Send, Op::Send6, Op::TcpSend] {
            assert_eq!(calls(op), &[64, 66, 206, 211, 269]);
        }
        for op in [Op::Recv, Op::TcpRecv, Op::TcpPeek, Op::RecvAvailable] {
            assert!(calls(op).contains(&63) && calls(op).contains(&212));
            assert!(!calls(op).contains(&64), "a receive is never a write");
        }
        // A send of a socket not bound yet binds it: bind's numbers include
        // every send's that may do it, never a receive's.
        for op in [Op::Bind, Op::Bind6, Op::TcpLocalBind] {
            assert!(calls(op).contains(&200) && !calls(op).contains(&63));
        }
        assert_eq!(calls(Op::NetCfgGetV2), &[29]);
        for op in [Op::NetCfgGet, Op::DiagQueueHealth, Op::DnsResolve] {
            assert!(calls(op).is_empty(), "{op:?}");
        }
        assert!(network_linux_calls_v1(0).is_empty());
        assert!(network_linux_calls_v1(crate::net::NET_SOCK_OPCODE_INET_OBSERVATION_V1).is_empty());
        let adopt = network_linux_calls_v1(crate::net::NET_SOCK_OPCODE_ADOPT_V1);
        assert!(!adopt.contains(&57) && adopt.contains(&202) && adopt.contains(&63));
        // The union holds every number of the table, and nothing else.
        let mut seen = std::vec::Vec::new();
        for raw in 0..256u32 {
            for nr in network_linux_calls_v1(raw) {
                assert!(NETWORK_LINUX_CALLS_V1.contains(nr), "{nr}");
                seen.push(*nr);
            }
        }
        for nr in NETWORK_LINUX_CALLS_V1 {
            assert!(seen.contains(&nr), "{nr}");
        }
    }

    #[test]
    fn only_explicit_read_only_opens_accept_content_progress() {
        use crate::linux_workspace::WorkspaceOperation as Op;
        assert!(!is_errno_v1(RESULT_CHECKING_V1));
        assert!(
            ![RESULT_REFUSED_V1, RESULT_LOWER_V1, RESULT_FIFO_V1].contains(&RESULT_CHECKING_V1)
        );
        let open = FilesNameRequestV1 {
            operation: Op::Open as u32,
            output_limit: OPEN_PROGRESS_BYTES_V1,
            flags: 0o2000000, // O_CLOEXEC
            ..Default::default()
        };
        assert!(open.can_resume_open());
        for flags in [1, 2, 3, 0o100, 0o1000, 0o1102] {
            assert!(!FilesNameRequestV1 { flags, ..open }.can_resume_open());
        }
        for other in [
            FilesNameRequestV1 {
                output_limit: 0,
                ..open
            },
            FilesNameRequestV1 {
                second_len: 1,
                ..open
            },
            FilesNameRequestV1 { mode: 1, ..open },
            FilesNameRequestV1 {
                operation: Op::Read as u32,
                ..open
            },
        ] {
            assert!(!other.can_resume_open());
        }
    }

    #[test]
    fn a_files_name_request_round_trips_and_names_only_the_roots() {
        assert_eq!(
            (
                SELF_OP_OPEN_FILES_V1,
                SELF_OP_RING_FILES_V1,
                SELF_OP_BIND_FILE_V1
            ),
            (6, 7, 8)
        );
        assert_eq!(
            (
                SERVICE_OP_POLL_FILES_V1,
                SERVICE_OP_DESCRIBE_FILES_V1,
                SERVICE_OP_ISSUE_FILE_V1,
                SERVICE_OP_TAKE_RETIRED_FILES_V1,
                SERVICE_OP_RING_FIDO_FACTS_V1
            ),
            (10, 11, 12, 13, 9)
        );
        // A name ring is never a descriptor operation.
        assert!(buffer_use_v1(FILES_OP_NAME_V1).is_none());
        assert_eq!(FILES_INFO_BYTES_V1, 40);
        assert_ne!(FILES_KIND_SHARED_V1, FILES_KIND_WORKSPACE_V1);
        // The routes request is no workspace operation, and "lower" is
        // neither an errno nor the refusal.
        assert!(NAME_ROUTES_V1 > u32::from(u16::MAX));
        assert!(!is_errno_v1(RESULT_LOWER_V1));
        assert_ne!(RESULT_LOWER_V1, RESULT_REFUSED_V1);
        // A FIFO's open is none of them either (stage U-4).
        assert!(!is_errno_v1(RESULT_FIFO_V1));
        assert!(![RESULT_LOWER_V1, RESULT_REFUSED_V1].contains(&RESULT_FIFO_V1));
        assert!(ROUTES_BYTES_V1 <= SLOT_DATA_BYTES_V1);
        assert_eq!(FILES_NAME_HEADER_BYTES_V1, 48);
        let request = FilesNameRequestV1 {
            operation: 6,
            flags: 1,
            mode: 0o644 | 1 << 40,
            directory: 7,
            other_directory: 9,
            first_len: 5,
            second_len: 3,
            output_limit: 0,
            reserved: 0,
        };
        let mut frame = request.to_bytes().to_vec();
        frame.extend_from_slice(b"tmp/atmp");
        frame.extend_from_slice(b"trailing window bytes");
        let (parsed, first, second) = FilesNameRequestV1::parse(&frame).unwrap();
        assert_eq!(
            (parsed, first, second),
            (request, &b"tmp/a"[..], &b"tmp"[..])
        );
        let mut short = request.to_bytes().to_vec();
        short.extend_from_slice(b"tmp/");
        assert!(FilesNameRequestV1::parse(&short).is_none());
        let mut nul = request.to_bytes().to_vec();
        nul.extend_from_slice(b"tm\0/atmp");
        assert!(FilesNameRequestV1::parse(&nul).is_none());
        let reserved = FilesNameRequestV1 {
            reserved: 1,
            ..request
        };
        let mut frame = reserved.to_bytes().to_vec();
        frame.extend_from_slice(b"tmp/atmp");
        assert!(FilesNameRequestV1::parse(&frame).is_none());
        assert_eq!(files_relative_v1(b"/tmp"), Some(&b"tmp"[..]));
        assert_eq!(files_relative_v1(b"/tmp/x/y"), Some(&b"tmp/x/y"[..]));
        assert_eq!(
            files_relative_v1(b"/root/.codex"),
            Some(&b"root/.codex"[..])
        );
        assert_eq!(files_relative_v1(b"/home/a"), Some(&b"home/a"[..]));
        for outside in [
            &b"/"[..],
            b"/tmpx",
            b"/usr/tmp",
            b"tmp/x",
            b"/rootfs",
            b"/proc/self",
        ] {
            assert_eq!(files_relative_v1(outside), None);
        }
        assert_eq!(overlay_relative_v1(b"/etc/x"), Some(&b"etc/x"[..]));
        assert_eq!(overlay_relative_v1(b"/tmp"), Some(&b"tmp"[..]));
        assert_eq!(overlay_relative_v1(b"/devices"), Some(&b"devices"[..]));
        for apart in [
            &b"/"[..],
            b"/dev",
            b"/dev/null",
            b"/proc/self",
            b"/sys/x",
            b"etc",
        ] {
            assert_eq!(overlay_relative_v1(apart), None);
        }
    }

    #[test]
    fn a_changed_directory_hashes_component_by_component() {
        let whole = changed_hash_v1(b"/usr/lib");
        let parts = changed_extend_v1(changed_extend_v1(changed_hash_v1(b""), b"/usr"), b"/lib");
        assert_eq!(whole, parts);
        assert_ne!(changed_hash_v1(b"/"), changed_hash_v1(b""));
        assert!(changed_bit_v1(whole) < CHANGED_BITS_V1);
        assert!(WORD_CHANGED_V1 > WORD_ROUTES_V1);
        assert!(WORD_CHANGED_V1 + 1 + CHANGED_WORDS_V1 <= RING_PAGE_BYTES_V1 / 8);
        assert_eq!(FILES_MODES_V1 & 0xffff_ffff, 0);
    }

    #[test]
    fn a_route_table_round_trips_and_the_longest_prefix_owns_a_name() {
        let mut out = [0u8; ROUTES_BYTES_V1];
        let routes: [(&[u8], u16); 3] = [
            (b"/tmp", 0),
            (b"/sys", crate::vfs_mount::ROUTE_FIDO_SUBJECT),
            (b"/tmp/deep", crate::vfs_mount::ROUTE_READ_ONLY),
        ];
        let len = routes_encode_v1(7, routes.iter().copied(), &mut out).unwrap();
        assert_eq!(len, 16 + 3 * ROUTE_ENTRY_BYTES_V1);
        let (generation, table) = routes_decode_v1(&out[..len]).unwrap();
        assert_eq!(generation, 7);
        assert_eq!(table.iter().flatten().count(), 3);
        let (route, rest) = route_of_v1(&table, b"/tmp/a/b").unwrap();
        assert_eq!((route.prefix(), rest), (&b"/tmp"[..], &b"a/b"[..]));
        let (route, rest) = route_of_v1(&table, b"/tmp/deep/x").unwrap();
        assert_eq!(route.flags, crate::vfs_mount::ROUTE_READ_ONLY);
        assert_eq!(rest, b"x");
        assert_eq!(route_of_v1(&table, b"/tmp").unwrap().1, b".");
        for outside in [&b"/tmpx"[..], b"/", b"/usr/tmp", b"/system"] {
            assert!(route_of_v1(&table, outside).is_none());
        }
        // A table that does not fit, a malformed one and a relative prefix
        // are refused.
        assert!(routes_encode_v1(1, routes.iter().copied(), &mut out[..20]).is_none());
        let mut bad = out;
        bad[8] = (crate::vfs_mount::MAX_ROUTES + 1) as u8;
        assert!(routes_decode_v1(&bad).is_none());
        let mut relative = out;
        relative[16 + 4] = b't';
        assert!(routes_decode_v1(&relative).is_none());
        assert!(routes_decode_v1(&out[..10]).is_none());
        let none = routes_encode_v1(0, core::iter::empty(), &mut out).unwrap();
        let (_, empty) = routes_decode_v1(&out[..none]).unwrap();
        assert!(route_of_v1(&empty, b"/tmp/a").is_none());
    }

    #[test]
    fn a_peer_s_ring_words_lengths_and_results_are_bounded() {
        for op in 1..OPS_V1 as u64 {
            for slot in 0..RING_SLOTS_V1 {
                assert_eq!(ring_parts_v1(ring_word_v1(op, slot)), Some((op, slot)));
            }
        }
        for word in [
            0,
            OPS_V1 as u64,
            ring_word_v1(OP_READ_V1, RING_SLOTS_V1),
            u64::MAX,
        ] {
            assert_eq!(ring_parts_v1(word), None, "{word:#x}");
        }
        let full = SLOT_DATA_BYTES_V1 as u64;
        assert_eq!(ring_length_v1(full), Some(SLOT_DATA_BYTES_V1));
        assert_eq!(ring_length_v1(full + 1), None);
        assert_eq!(buffer_use_v1(OP_WRITE_V1), Some(BufferUse::Input));
        assert_eq!(buffer_use_v1(OP_STAT_V1), Some(BufferUse::Output));

        assert_eq!(network_ring_v1(0, NETWORK_OP_RPC_V1), Some(0));
        for (slot, op) in [
            (RING_SLOTS_V1 as u64, NETWORK_OP_RPC_V1),
            (u64::MAX, NETWORK_OP_RPC_V1),
            (0, NETWORK_OP_ADOPT_V1),
        ] {
            assert_eq!(network_ring_v1(slot, op), None);
        }
        assert_eq!(socket_id_v1(u32::MAX as u64), Some(u32::MAX));
        assert_eq!(socket_id_v1(0), None);
        assert_eq!(socket_id_v1(u32::MAX as u64 + 1), None);
        assert_eq!(network_bulk_v1(full), Some(NETWORK_BULK_BYTES_V1));
        for length in [0, NETWORK_RPC_BYTES_V1 as u64 + 1, full + 1, u64::MAX] {
            assert_eq!(network_bulk_v1(length), None, "{length}");
        }

        for (result, response) in [
            (full as i64, Response::Bytes(SLOT_DATA_BYTES_V1)),
            (full as i64 + 1, Response::Malformed),
            (0, Response::Malformed),
            (-13, Response::Errno(-13)),
            (RESULT_REFUSED_V1, Response::Refused),
            (i64::MIN, Response::Malformed),
        ] {
            assert_eq!(network_response_v1(result), response, "{result}");
        }
        for (op, result, asked, response) in [
            (OP_READ_V1, 10, 10, Response::Bytes(10)),
            (OP_READ_V1, 11, 10, Response::Malformed),
            (OP_WRITE_V1, 1, SLOT_DATA_BYTES_V1 + 1, Response::Malformed),
            (OP_READ_V1, RESULT_REFUSED_V1, 8, Response::Refused),
            (OP_STAT_V1, 128, 256, Response::Bytes(128)),
            (OP_STAT_V1, 0, 128, Response::Malformed),
            (OP_SEEK_V1, 1 << 40, 0, Response::Value(1 << 40)),
            (OP_SEEK_V1, -9, 0, Response::Errno(-9)),
            (OP_SYNC_V1, 1, 0, Response::Malformed),
            (OP_ADOPT_V1, 7, 0, Response::Malformed),
            (0, 0, 0, Response::Malformed),
        ] {
            assert_eq!(response_v1(op, result, asked), response, "{op} {result}");
        }
    }
}
