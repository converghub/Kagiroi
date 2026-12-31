//! The caller's own process facts for its libOS's `/proc/self` (FD-table
//! migration stage 5d-1, `SYS_EXO_PROC_SELF_V1`).
//!
//! The libOS of a Linux process answers the names of its own process under
//! `/proc` (`/proc/self`, `/proc/thread-self`, `/proc/<own id>`): it reads
//! its argument, environment and auxiliary vectors from its own memory and
//! spells every file and link the Linux way. What only the Kernel knows is
//! asked here, for the calling process alone: the descriptor numbers of its
//! table with their kind, flags and position (`OP_FDS_V1`), the name the
//! Kernel recorded for one descriptor (`OP_FD_NAME_V1`), the regions of its
//! address space (`OP_REGIONS_V1`) and the ids of its threads as it sees
//! them (`OP_TASKS_V1`). The descriptor numbers stay in the Kernel's table
//! (stage 5d does not move them), so the libOS hands its answer to the
//! application as a read-only descriptor over bytes it supplies
//! (`OP_INSTALL_V1`): a file, or a directory whose entries it lists. Such a
//! descriptor holds only the caller's own bytes and grants nothing else.
//! `OP_COPY_V1` copies a prepared reply within the caller's address space so
//! that a bad destination fails with EFAULT, as the Linux call would.
//!
//! Another process (stage 5d-2): its libOS publishes one declaration for
//! others' views of it (`OP_PUBLISH_V1`; the layout is the libOS's,
//! `DeclarationV1`), and a caller asks what the Kernel holds of a process
//! it may see (`OP_PEER_V1`). The Kernel decides only whom the caller sees
//! (`peer_visible`); it reads no byte of a declaration.
//!
//! The Kernel interprets no name: a label given to `OP_INSTALL_V1` is stored
//! and reported back unchanged. Every record is fixed-size and
//! little-endian; a reader checks every length before using it.

/// x0: list the caller's descriptors from number x1 (ascending) into x2,
/// which has room for x3 bytes (whole `FD_RECORD_BYTES_V1` records).
/// Returns the number of records written; fewer than fit means the end.
pub const OP_FDS_V1: u64 = 1;
/// x0: the name the Kernel recorded for the caller's descriptor x1 into x2,
/// which has x3 bytes. Returns `class << FD_NAME_CLASS_SHIFT_V1 | length`;
/// the length is the whole name's (at most `MAX_NAME_BYTES_V1`), of which
/// `min(length, x3)` bytes were copied. A kind without a name has length 0.
/// EBADF: no such descriptor.
pub const OP_FD_NAME_V1: u64 = 2;
/// x0: list the regions of the caller's address space that end above x1
/// (ascending) into x2, which has room for x3 bytes (whole
/// `REGION_RECORD_BYTES_V1` records). Returns the number written.
pub const OP_REGIONS_V1: u64 = 3;
/// x0: the caller's thread group as it sees it (its PID namespace): x1
/// receives u32 words `[group id, calling thread id, thread ids...]` (the
/// thread ids ascending), x2 is the number of words it has room for.
/// Returns the number of thread ids; `min(2 + that, x2)` words were written.
pub const OP_TASKS_V1: u64 = 4;
/// x0: install a read-only descriptor in the caller's table over x2 bytes
/// at x1, labelled with the NUL-terminated absolute name at x3; x4 are the
/// open flags (`INSTALL_OPEN_FLAGS_V1` only, read-only access), x5 the mode
/// word (`INSTALL_MODE_*`). A directory's bytes are its entries
/// (`encode_entry`). Returns the descriptor. EAGAIN: the bytes could not be
/// read this moment (try again).
pub const OP_INSTALL_V1: u64 = 5;
/// x0: copy x3 bytes from x1 to x2, both in the caller's address space.
/// Returns 0, EFAULT for an unwritable destination, or EAGAIN when the
/// source cannot be read this moment.
pub const OP_COPY_V1: u64 = 6;
/// x0: a process the caller sees. x1 = its id as the caller names it (its
/// PID namespace; a thread id names its task), x2 = what (`PEER_*_V1`), x3
/// the output, x4 its size in bytes, x5 zero. `PEER_RECORD_V1` writes one
/// `PeerRecordV1` and returns its size. `PEER_DECLARATION_V1` copies at most
/// x4 bytes of the declaration its group published and returns its whole
/// length. `PEER_LIST_V1` writes the u32 ids of the thread groups the caller
/// sees, from x1 up, ascending, at most `MAX_RECORDS_V1`, and returns how
/// many. ENOENT: the caller does not see the process (a caller in a changed
/// root sees none, `OP_ROOT_V1`).
pub const OP_PEER_V1: u64 = 7;
/// x0: the caller's thread group's declaration for others' views of it,
/// replacing the one before: x2 bytes at x1, at most `MAX_DECLARATION_V1`
/// (E2BIG beyond). A fork child starts with its parent's; an image
/// replacement starts with none. Returns 0. EAGAIN: the bytes could not be
/// read this moment.
pub const OP_PUBLISH_V1: u64 = 8;
/// x0: the caller's own process group and session (stage B5-2r). The Kernel
/// keeps them as the targets of a group signal and a group wait; what the
/// Linux calls mean (setpgid, getpgid, getsid, setsid: their arguments, the
/// rules and the errors) is the libOS's. x1 = `GROUP_QUERY_V1` writes one
/// `GroupRecordV1` at x2 and returns its size; `GROUP_LEAD_V1` (x2 zero)
/// makes the caller lead a process group of its own id; `GROUP_SESSION_V1`
/// (x2 zero) makes it lead a new session and process group of its own id
/// and returns that id. No op names another process or another group: only
/// the caller's own ids change, and only to its own id.
pub const OP_GROUP_V1: u64 = 9;
/// x0 (x1..x5 zero): whether the caller's root was changed (stage 5c-2r):
/// 1 when it was, by the caller or by a process sharing its filesystem
/// context, else 0. The fact is the Kernel's: an admitted chroot sets it,
/// every fork child keeps it, nothing clears it, and no libOS changes it.
/// What the changed root holds (an empty directory) and what names mean
/// there are the libOS's; the Kernel resolves no name for such a caller and
/// gives it no boot index, no files or workspace connection and no peer.
pub const OP_ROOT_V1: u64 = 10;
pub const GROUP_QUERY_V1: u64 = 0;
pub const GROUP_LEAD_V1: u64 = 1;
pub const GROUP_SESSION_V1: u64 = 2;
pub const GROUP_RECORD_BYTES_V1: usize = 16;
/// x0: the calling thread's credentials as it sees them (its user
/// namespace): x1 receives one `CredentialsRecordV1`, x2 is its size
/// (`CREDENTIALS_RECORD_BYTES_V1`), x3..x5 zero. Returns the size. The record
/// also says whether the credentials were changed, which makes the Kernel's
/// permission table decide the caller's Linux calls. The Kernel keeps the
/// credentials and the rules that change them; the libOS answers the reads
/// (getuid, getresuid, ...) in their Linux layouts.
pub const OP_CREDENTIALS_V1: u64 = 11;
/// x0 (stage STD): bytes for the caller's own console. x1 = the bytes, x2 =
/// their count, x3 = where (`CONSOLE_ROUTE_V1`, `CONSOLE_DEVICE_V1`), x4 =
/// the descriptor of the Linux call they are written for, x5 zero. A caller
/// with a Linux syscall filter writes only for a write or writev the filter
/// admitted on that descriptor in this redirected call (F1).
/// `CONSOLE_ROUTE_V1` (at most `CONSOLE_ROUTE_MAX_V1` bytes): the output its
/// spawner bound to the caller takes them as one record, an explicit
/// binding at most one record's worth (`console_route_take_v1`). Returns the
/// count taken; EAGAIN: the explicit binding is full or gone; EACCES: a
/// caller with changed credentials has no explicit binding; ENXIO: nothing
/// took them, the console device is the caller's console.
/// `CONSOLE_DEVICE_V1` (at most `CONSOLE_DEVICE_MAX_V1` bytes): the console
/// device takes them unchanged (`console_device_admits_v1`, EACCES
/// otherwise). The Kernel reads no byte's meaning: which descriptor is the
/// console, the splitting, the line endings and every Linux error are the
/// libOS's.
pub const OP_CONSOLE_V1: u64 = 12;
/// x0 (stage M): the caller's thread group's data ceiling, which the Kernel
/// enforces on its private memory (Linux's `RLIMIT_DATA`). x1 = the soft
/// ceiling, x2 = the hard one (bytes; `self_resource_facts::
/// DATA_UNLIMITED_V1` for none), x3..x5 zero. Returns 0. EINVAL: the soft
/// ceiling is above the hard one. EPERM: the hard ceiling is above the
/// current one (only a lower hard ceiling may replace it). The current pair
/// is read in `SelfResourceFactsV1`; `struct rlimit`, the resource numbers,
/// getrlimit, setrlimit, prlimit64 and their other answers are the libOS's.
pub const OP_DATA_LIMIT_V1: u64 = 13;
/// Read or attenuate the calling thread's capabilities. x1 selects the
/// operation, x2-x3 are the original Linux header/data addresses when a
/// filter judged the request, x4 is the visible target (zero for self), and
/// x5 points to three little-endian u64 masks. CHECK is an authority check
/// before reading the caller's input, and takes a zero x5. ATTENUATE repeats
/// that check under the credential lock. None of these operations adds rights.
pub const OP_CAPABILITIES_V1: u64 = 14;

/// Read the caller's namespace object identity. x1 = object kind, or zero
/// to inspect the descriptor x2. A kind looks up the caller's own current
/// object and requires zero x2. x3 receives NamespaceFactsV1, x4 and x5 are
/// reserved. Returns ENOENT where the view exposes no such object.
pub const OP_NAMESPACE_FACTS_V1: u64 = 15;

/// x1 = zero to get the filter and authority flags, one to prevent any
/// future authority gain of the calling task. x2..x5 zero. A filtered task
/// must have its own admitted control call for that irreversible change.
pub const OP_CALL_FILTER_STATE_V1: u64 = 16;
pub const FILTER_IN_FORCE_V1: u64 = 1;
pub const NO_NEW_AUTHORITY_V1: u64 = 2;

/// Install a normalized call predicate on this thread's own chain. x1
/// selects begin (x2=Linux origin, x3=original descriptor, x4=bytes,
/// x5=0), write (x2=token, x3=offset, x4=source, x5=bytes), or commit and
/// abort (x2=token, remaining words zero). Only commit can change the
/// filter and every existing restriction continues to apply.
pub const OP_CALL_FILTER_PROGRAM_V2: u64 = 17;
pub const FILTER_PROGRAM_BEGIN_V2: u64 = 0;
pub const FILTER_PROGRAM_WRITE_V2: u64 = 1;
pub const FILTER_PROGRAM_COMMIT_V2: u64 = 2;
pub const FILTER_PROGRAM_ABORT_V2: u64 = 3;
pub const FILTER_PROGRAM_CHUNK_V2: usize = 512;
/// Update this thread's own real, effective and saved identifiers.
/// x1 chooses UID (0) or GID (1). x2 selects the IDs to update in x3..x5.
/// Unselected slots must be zero. It grants no other thread or object a
/// different subject. An installed filter requires the original judgment.
pub const OP_UPDATE_IDS_V1: u64 = 18;

/// Open a descriptor for the caller's own namespace object (x1).
/// x2 holds the open flags. x3/x4 are the original dirfd and name address
/// for a filtered openat. x5 is zero. No peer namespace can be selected.
pub const OP_OPEN_NAMESPACE_V1: u64 = 19;
/// x1..x3 are the originating read or write descriptor, address and length.
/// x4 selects facts or commit. x5 is a pointer to `NamespaceMapRecordV1`.
/// A commit must still hold that description at the observed position.
pub const OP_NAMESPACE_MAP_V1: u64 = 20;
/// Create a constrained child user domain for the caller alone. The
/// operation takes no parameters. A filter must have admitted its unshare.
pub const OP_CREATE_USER_DOMAIN_V1: u64 = 21;
/// x1: held descriptor. x2,x3: original operation and user argument for
/// the filter judgment. x4: in/out range, x5: zero. A query returns 0 or
/// 1 for a conflict. Changes are nonblocking and transfer no descriptors.
pub const OP_FILE_RANGE_V1: u64 = 22;

/// Own-directory snapshot and cursor commit. x1..3 bind the application's
/// descriptor and buffer. x4 points at the libOS scratch page. x5 = 0 reads
/// [description, position] followed by (name length u16, kind u8, name).
/// To commit, replace only the body with the output and supply in x5 the
/// number of whole entries (upper 32 bits) and byte length (lower 32 bits).
pub const OP_DIRECTORY_V1: u64 = 23;
pub const DIRECTORY_HEADER_V1: usize = 16;
pub const DIRECTORY_BYTES_V1: usize = 4096 + 64;
pub const ENTRY_FILE_V1: u8 = 1;
pub const ENTRY_DIRECTORY_V1: u8 = 2;
pub const ENTRY_LINK_V1: u8 = 3;

pub fn directory_progress_v1(value: u64, capacity: u64) -> Option<(usize, usize)> {
    let entries = (value >> 32) as usize;
    let bytes = value as u32 as usize;
    (entries > 0
        && entries <= bytes
        && bytes as u64 <= capacity
        && bytes <= DIRECTORY_BYTES_V1 - DIRECTORY_HEADER_V1)
        .then_some((entries, bytes))
}

/// Derive a read-only description of the caller's held memory object.
/// x1 is its nonnegative descriptor number, x2 the close-on-exec mark
/// (0 or 1). x3..5 are zero. The cursor starts at zero, the object and
/// seals remain shared. No name, access mode or other task can be selected.
/// EOPNOTSUPP means this context requires the ordinary call. No descriptor
/// has been installed in that case.
pub const OP_REOPEN_MEMORY_V1: u64 = 24;

/// Open the caller's anonymous one-way byte stream again with *independent*
/// status. x1 is its public descriptor, x2 the new word (access, optional
/// status, large-file bit and exec mark). x3..5 are zero. No peer selector
/// or object identifier. Access 0 and 2 install the receiving end, 1 the
/// sending end. The caller's own direction is always its to retain. The
/// other one needs the stream's maker: an unrestricted execution with the
/// caller's own user in the caller's own domain (EACCES otherwise). A type
/// or context mismatch returns EOPNOTSUPP before publication. The same live
/// endpoint, including any subsequent narrowing, backs both descriptions.
pub const OP_REOPEN_STREAM_V1: u64 = 29;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamV1(u32);

impl StreamV1 {
    const ACCESS: u32 = 3;
    const ALLOWED: u32 = Self::ACCESS | crate::linux_descriptor::WRITABLE | O_LARGEFILE | O_CLOEXEC;

    pub const fn word(self) -> u32 {
        self.0
    }

    /// Whether an endpoint with these rights now serves the new word. No
    /// type bit of the held word is lost, and a word cannot supply a right
    /// absent from the endpoint itself.
    pub const fn serves(self, held: u32, receives: bool, sends: bool) -> bool {
        held & !Self::ALLOWED == 0 && receives != sends && sends == (self.0 & 1 != 0)
    }
}

pub fn reopen_stream_v1(number: u64, word: u64) -> Option<(i32, StreamV1)> {
    if word & !u64::from(StreamV1::ALLOWED) != 0
        || word & u64::from(StreamV1::ACCESS) == u64::from(StreamV1::ACCESS)
    {
        return None;
    }
    Some((i32::try_from(number).ok()?, StreamV1(word as u32)))
}

/// Add the bits x1 (nonzero, 32 bits) to the calling task's withheld word
/// and return the word; x1 = 0 only returns it. x2..x5 are zero. No call
/// takes a bit away: a new task starts with its maker's word and an image
/// keeps its task's. The Kernel gives the bits no meaning (`crate::withheld`).
/// It stamps each connection of names with the word of the task that opened
/// it, so one opened before no longer answers the task. A filtered task gets
/// EPERM.
pub const OP_WITHHOLD_V1: u64 = 25;

/// Set the lower bound for subsequent implicit allocations in the caller's
/// own, unshared descriptor table. x1 is between zero and the original
/// reservation, x2..x5 are zero. No slot is published, moved or retired.
/// Copies inherit the bound. Image replacement restores the reservation.
/// A stale, confined, filtered or vfork caller cannot change the table.
pub const OP_DESCRIPTOR_FLOOR_V1: u64 = 26;

/// Exclusive upper allocation bounds of the caller's descriptor table.
/// x1 selects read (zero arguments), initialize once, or exchange (x2:
/// current, x3: maximum). x4 and x5 are zero. Values are nonnegative i32s.
/// Initialize returns the effective pair. Exchange returns the previous
/// pair and cannot increase the maximum. A read or exchange before first
/// initialization fails with ENOENT. No existing entry is closed or moved.
/// The result packs current into bits 0..31 and maximum into bits 32..62.
pub const OP_DESCRIPTOR_BOUNDS_V1: u64 = 27;
pub const BOUNDS_READ_V1: u64 = 0;
pub const BOUNDS_INIT_V1: u64 = 1;
pub const BOUNDS_EXCHANGE_V1: u64 = 2;

/// One bounded opaque record for the successor of the calling execution.
/// x1 selects stage, take or cancel. x2 and x3 give an input or output and
/// its byte length. x4 and x5 are zero. No other task or handle is selected.
/// Staging replaces the pending record, cancel removes it. Only a committed
/// image replacement exposes the staged bytes once, never a clone or peer.
/// Take returns zero for no record, otherwise the complete byte count.
pub const OP_IMAGE_RECORD_V1: u64 = 28;
pub const IMAGE_STAGE_V1: u64 = 1;
pub const IMAGE_TAKE_V1: u64 = 2;
pub const IMAGE_CANCEL_V1: u64 = 3;
pub const MAX_IMAGE_RECORD_V1: usize = 4096;

pub const fn image_record_args_v1(op: u64, address: u64, length: u64) -> bool {
    match op {
        IMAGE_STAGE_V1 | IMAGE_TAKE_V1 => {
            address != 0 && length > 0 && length <= MAX_IMAGE_RECORD_V1 as u64
        }
        IMAGE_CANCEL_V1 => address | length == 0,
        _ => false,
    }
}

/// Select the calling thread's runnable CPUs from its own allocation.
/// x1 is a bitmap, x2..x5 are zero. Only allocated online CPUs count.
/// An empty selection fails without changing the current selection.
/// There is no PID argument. A filtered caller needs its own judged call.
pub const OP_SELECT_CPUS_V1: u64 = 31;
pub const SELECT_CPUS_LINUX_CALLS_V1: [u32; 1] = [122];
/// The number of the CPU currently executing the caller. x1..x5 are zero.
pub const OP_RUNNING_CPU_V1: u64 = 32;
pub const RUNNING_CPU_LINUX_CALLS_V1: [u32; 1] = [168];

/// The effective choice must contain at least one permitted, online CPU.
pub const fn cpu_selection_v1(request: u64, allocation: u64, online: u64) -> Option<u64> {
    let chosen = request & allocation & online;
    if chosen == 0 { None } else { Some(chosen) }
}

/// Whether the caller's thread group takes in the orphans among its
/// descendants, in place of its domain's first process. x1 only reads,
/// clears or sets the mark, x2..x5 are zero. The result is the mark that
/// holds afterwards. An image replacement keeps it, a new group starts
/// without it, and the nearest marked ancestor of the same domain counts.
/// No other group can be named. A filtered caller needs a judged prctl.
pub const OP_ADOPTION_V1: u64 = 30;
pub const ADOPTION_READ_V1: u64 = 0;
pub const ADOPTION_CLEAR_V1: u64 = 1;
pub const ADOPTION_SET_V1: u64 = 2;
pub const ADOPTION_LINUX_CALLS_V1: [u32; 1] = [167];

/// The mark to store (`Some(None)`: only read it), or `None` for no request.
pub const fn adoption_v1(request: u64) -> Option<Option<bool>> {
    match request {
        ADOPTION_READ_V1 => Some(None),
        ADOPTION_CLEAR_V1 => Some(Some(false)),
        ADOPTION_SET_V1 => Some(Some(true)),
        _ => None,
    }
}

pub const fn descriptor_bounds_word_v1(current: u64, maximum: u64) -> Option<u64> {
    if current <= maximum && maximum <= i32::MAX as u64 {
        Some(current | maximum << 32)
    } else {
        None
    }
}

pub const fn descriptor_bounds_pair_v1(word: u64) -> Option<[u64; 2]> {
    let low = word & u32::MAX as u64;
    let high = word >> 32;
    match descriptor_bounds_word_v1(low, high) {
        Some(_) => Some([low, high]),
        None => None,
    }
}

pub fn reopen_memory_v1(number: u64, mark: u64) -> Option<(i32, bool)> {
    if mark > 1 {
        return None;
    }
    Some((i32::try_from(number).ok()?, mark != 0))
}

pub const RANGE_BYTES_V1: usize = 24;
pub const RANGE_QUERY_V1: u8 = 1;
pub const RANGE_RESERVE_V1: u8 = 2;
pub const RANGE_RELEASE_V1: u8 = 3;

/// Request bytes 0,1,2 are action, base selector and exclusive bit. The
/// two signed words are displacement and directed length (zero to end).
/// Reply bytes 0..4 are the owner, byte 4 the exclusive bit. The words
/// are the absolute start and positive length (zero to end).
pub fn range_form_v1(raw: &[u8; RANGE_BYTES_V1]) -> bool {
    matches!(raw[0], RANGE_QUERY_V1 | RANGE_RESERVE_V1 | RANGE_RELEASE_V1)
        && raw[1] <= 2
        && raw[2] <= 1
        && (raw[0] != RANGE_RELEASE_V1 || raw[2] == 0)
        && raw[3..8] == [0; 5]
}
pub const MAP_READ_FACTS_V1: u64 = 0;
pub const MAP_READ_COMMIT_V1: u64 = 1;
pub const MAP_WRITE_FACTS_V1: u64 = 2;
pub const MAP_WRITE_COMMIT_V1: u64 = 3;
pub const NAMESPACE_MAP_RECORD_BYTES_V1: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceMapRecordV1 {
    pub descriptor: u64,
    pub position: u64,
    /// Map state for a read or object kind for a write; byte length for a
    /// read commit or decoded update type for a write commit.
    pub form: u64,
    /// Optional map values in read facts, reply source in a read commit,
    /// zero in write facts, or decoded update value in a write commit.
    pub value: u64,
}

impl NamespaceMapRecordV1 {
    pub fn to_bytes(self) -> [u8; NAMESPACE_MAP_RECORD_BYTES_V1] {
        let mut bytes = [0; NAMESPACE_MAP_RECORD_BYTES_V1];
        for (word, out) in [self.descriptor, self.position, self.form, self.value]
            .into_iter()
            .zip(bytes.chunks_exact_mut(8))
        {
            out.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    pub fn from_bytes(bytes: &[u8; NAMESPACE_MAP_RECORD_BYTES_V1]) -> Self {
        let word = |index: usize| u64::from_le_bytes(bytes[index * 8..][..8].try_into().unwrap());
        Self {
            descriptor: word(0),
            position: word(1),
            form: word(2),
            value: word(3),
        }
    }
}

pub const NAMESPACE_FACTS_BYTES_V1: usize = 16;

#[repr(u64)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamespaceObjectV1 {
    User = 1,
    Pid = 2,
    UidMap = 3,
    GidMap = 4,
    Setgroups = 5,
}

impl NamespaceObjectV1 {
    pub fn from_word(word: u64) -> Option<Self> {
        match word {
            1 => Some(Self::User),
            2 => Some(Self::Pid),
            3 => Some(Self::UidMap),
            4 => Some(Self::GidMap),
            5 => Some(Self::Setgroups),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NamespaceFactsV1 {
    pub object: NamespaceObjectV1,
    pub identity: u64,
}

impl NamespaceFactsV1 {
    pub fn to_bytes(self) -> [u8; NAMESPACE_FACTS_BYTES_V1] {
        let mut bytes = [0; NAMESPACE_FACTS_BYTES_V1];
        bytes[..8].copy_from_slice(&(self.object as u64).to_le_bytes());
        bytes[8..].copy_from_slice(&self.identity.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; NAMESPACE_FACTS_BYTES_V1]) -> Option<Self> {
        Some(Self {
            object: NamespaceObjectV1::from_word(u64::from_le_bytes(bytes[..8].try_into().ok()?))?,
            identity: u64::from_le_bytes(bytes[8..].try_into().ok()?),
        })
    }
}

pub const CAPABILITIES_READ_V1: u64 = 0;
pub const CAPABILITIES_CHECK_V1: u64 = 1;
pub const CAPABILITIES_ATTENUATE_V1: u64 = 2;
pub const CAPABILITIES_RECORD_BYTES_V1: usize = 24;

pub fn capability_masks_to_v1(words: [u64; 3]) -> [u8; CAPABILITIES_RECORD_BYTES_V1] {
    let mut bytes = [0; CAPABILITIES_RECORD_BYTES_V1];
    for (chunk, word) in bytes.chunks_exact_mut(8).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub fn capability_masks_from_v1(bytes: &[u8; CAPABILITIES_RECORD_BYTES_V1]) -> [u64; 3] {
    core::array::from_fn(|i| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap()))
}

pub const CONSOLE_ROUTE_V1: u64 = 0;
pub const CONSOLE_DEVICE_V1: u64 = 1;
pub const CONSOLE_ROUTE_MAX_V1: usize = 4096;
/// Twice a route attempt: a libOS that ends every line with CR LF.
pub const CONSOLE_DEVICE_MAX_V1: usize = 2 * CONSOLE_ROUTE_MAX_V1;
/// The Linux calls a console write stands for under a filter: write, writev.
pub const CONSOLE_LINUX_CALLS_V1: [u32; 2] = [64, 66];

pub const PEER_RECORD_V1: u64 = 0;
pub const PEER_DECLARATION_V1: u64 = 1;
pub const PEER_LIST_V1: u64 = 2;
pub const PEER_RECORD_BYTES_V1: usize = 32;
pub const CREDENTIALS_RECORD_BYTES_V1: usize = 32;
/// `CredentialsRecordV1::flags`: the credentials were changed.
pub const CREDENTIALS_RESTRICTED_V1: u32 = 1;
pub const MAX_DECLARATION_V1: usize = 4096;
/// `PeerRecordV1::state`: the task waits (Linux `S`); otherwise it runs.
pub const PEER_STATE_WAITING_V1: u32 = 1;

pub const FD_RECORD_BYTES_V1: usize = 48;
pub const REGION_RECORD_BYTES_V1: usize = 32;
/// The most records one listing call writes.
pub const MAX_RECORDS_V1: usize = 256;
pub const MAX_NAME_BYTES_V1: usize = 4096;
pub const FD_NAME_CLASS_SHIFT_V1: u32 = 16;
/// Bytes of one installed descriptor at most.
pub const MAX_INSTALL_BYTES_V1: usize = 1 << 20;
pub const MAX_LABEL_BYTES_V1: usize = 255;
pub const MAX_COPY_BYTES_V1: usize = 4096;

pub const O_NONBLOCK: u32 = 0o4000;
pub const O_DIRECTORY: u32 = 0o40000;
pub const O_NOFOLLOW: u32 = 0o100000;
pub const O_LARGEFILE: u32 = 0o400000;
pub const O_CLOEXEC: u32 = 0o2000000;
/// Open flags an installed descriptor may carry (access is read-only).
pub const INSTALL_OPEN_FLAGS_V1: u32 =
    O_NONBLOCK | O_DIRECTORY | O_NOFOLLOW | O_LARGEFILE | O_CLOEXEC;
/// Mode word: permission bits (at most 0o777) ...
pub const INSTALL_MODE_PERMISSIONS_V1: u64 = 0o777;
/// ... and this bit for a directory.
pub const INSTALL_MODE_DIRECTORY_V1: u64 = 1 << 16;

/// Descriptor classes (`FdRecordV1::class`, `OP_FD_NAME_V1`).
pub const CLASS_OTHER: u16 = 0;
/// A regular file of the Kernel's filesystems (named).
pub const CLASS_FILE: u16 = 1;
/// A directory of the Kernel's filesystems (named).
pub const CLASS_DIR: u16 = 2;
pub const CLASS_PIPE: u16 = 3;
pub const CLASS_SOCKET: u16 = 4;
/// A memfd (its name, without any prefix).
pub const CLASS_MEMFD: u16 = 5;
/// A character device (standard streams, device nodes).
pub const CLASS_CHAR: u16 = 6;
pub const CLASS_EPOLL: u16 = 7;
pub const CLASS_PIDFD: u16 = 8;
pub const CLASS_INOTIFY: u16 = 9;
/// An end of a bell pair (the libOS's eventfds and placeholders).
pub const CLASS_BELL: u16 = 10;
/// A file of the workspace service (its name is the service's).
pub const CLASS_WORKSPACE: u16 = 11;
/// A descriptor `OP_INSTALL_V1` made: a file, and a directory (its label).
pub const CLASS_CONTENT_FILE: u16 = 12;
pub const CLASS_CONTENT_DIR: u16 = 13;
/// An end of a channel (`abi::channel`: the libOS's pipes and AF_UNIX
/// sockets, stage U-2).
pub const CLASS_CHANNEL: u16 = 14;

/// Linux directory entry types `encode_entry` takes.
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;
pub const DT_LNK: u8 = 10;

/// `FdRecordV1::state`: the object is gone for this descriptor (a one-time
/// private file replaced or withdrawn, a workspace description whose
/// route ended).
pub const FD_STATE_STALE_V1: u16 = 1;

/// One descriptor of `OP_FDS_V1`. What its object holds is reported as the
/// Kernel keeps it (stage FD); the libOS lays out `struct stat` and decides
/// what an object without a fact reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FdRecordV1 {
    pub number: i32,
    pub class: u16,
    /// `FD_STATE_*_V1`.
    pub state: u16,
    /// Linux open flags, O_CLOEXEC included when set.
    pub flags: u32,
    /// The object's permission bits when it has them (a boot or installed
    /// node, a one-time private file); 0 otherwise.
    pub mode: u32,
    /// The open description's position (a directory's: its entry index).
    pub position: u64,
    /// The object's length when the Kernel holds its bytes (a memfd, a
    /// public, installed or one-time private file); 0 otherwise.
    pub size: u64,
    /// The owner of a boot node from the archive; 0 otherwise.
    pub uid: u32,
    pub gid: u32,
    /// A boot or installed node's inode (`boot_view::path_inode`), or a
    /// channel's own number, the same at both ends; 0 otherwise.
    pub inode: u64,
}

impl FdRecordV1 {
    pub fn to_bytes(self) -> [u8; FD_RECORD_BYTES_V1] {
        let mut out = [0u8; FD_RECORD_BYTES_V1];
        out[0..4].copy_from_slice(&self.number.to_le_bytes());
        out[4..6].copy_from_slice(&self.class.to_le_bytes());
        out[6..8].copy_from_slice(&self.state.to_le_bytes());
        out[8..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.mode.to_le_bytes());
        out[16..24].copy_from_slice(&self.position.to_le_bytes());
        out[24..32].copy_from_slice(&self.size.to_le_bytes());
        out[32..36].copy_from_slice(&self.uid.to_le_bytes());
        out[36..40].copy_from_slice(&self.gid.to_le_bytes());
        out[40..48].copy_from_slice(&self.inode.to_le_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw: &[u8; FD_RECORD_BYTES_V1] = raw.get(..FD_RECORD_BYTES_V1)?.try_into().ok()?;
        let u16_at = |at: usize| u16::from_le_bytes([raw[at], raw[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
        Some(Self {
            number: u32_at(0) as i32,
            class: u16_at(4),
            state: u16_at(6),
            flags: u32_at(8),
            mode: u32_at(12),
            position: u64_at(16),
            size: u64_at(24),
            uid: u32_at(32),
            gid: u32_at(36),
            inode: u64_at(40),
        })
    }
}

/// One region of `OP_REGIONS_V1`: `[start, end)`, Linux PROT_* bits, bit 0
/// of `flags` set for a shared mapping, and the file offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegionRecordV1 {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub flags: u32,
    pub offset: u64,
}

impl RegionRecordV1 {
    pub fn to_bytes(self) -> [u8; REGION_RECORD_BYTES_V1] {
        let mut out = [0u8; REGION_RECORD_BYTES_V1];
        out[0..8].copy_from_slice(&self.start.to_le_bytes());
        out[8..16].copy_from_slice(&self.end.to_le_bytes());
        out[16..20].copy_from_slice(&self.prot.to_le_bytes());
        out[20..24].copy_from_slice(&self.flags.to_le_bytes());
        out[24..32].copy_from_slice(&self.offset.to_le_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw: &[u8; REGION_RECORD_BYTES_V1] =
            raw.get(..REGION_RECORD_BYTES_V1)?.try_into().ok()?;
        Some(Self {
            start: u64::from_le_bytes(raw[0..8].try_into().ok()?),
            end: u64::from_le_bytes(raw[8..16].try_into().ok()?),
            prot: u32::from_le_bytes(raw[16..20].try_into().ok()?),
            flags: u32::from_le_bytes(raw[20..24].try_into().ok()?),
            offset: u64::from_le_bytes(raw[24..32].try_into().ok()?),
        })
    }
}

/// A process of `OP_PEER_V1`, every id as the caller sees it: the id it
/// named, its thread group, the group's parent (0 outside the caller's PID
/// namespace), thread count and state, the real user and group ids, and the
/// length of its group's declaration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerRecordV1 {
    pub number: u32,
    pub group: u32,
    pub parent: u32,
    pub threads: u32,
    pub state: u32,
    pub uid: u32,
    pub gid: u32,
    pub declaration_len: u32,
}

impl PeerRecordV1 {
    fn words(self) -> [u32; 8] {
        [
            self.number,
            self.group,
            self.parent,
            self.threads,
            self.state,
            self.uid,
            self.gid,
            self.declaration_len,
        ]
    }

    pub fn to_bytes(self) -> [u8; PEER_RECORD_BYTES_V1] {
        let mut out = [0u8; PEER_RECORD_BYTES_V1];
        for (i, word) in self.words().into_iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw = raw.get(..PEER_RECORD_BYTES_V1)?;
        let w = |i: usize| {
            u32::from_le_bytes([raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]])
        };
        Some(Self {
            number: w(0),
            group: w(1),
            parent: w(2),
            threads: w(3),
            state: w(4),
            uid: w(5),
            gid: w(6),
            declaration_len: w(7),
        })
    }
}

/// The caller's credentials of `OP_CREDENTIALS_V1`: the real, effective and
/// saved user ids, the same group ids, and `CREDENTIALS_RESTRICTED_V1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CredentialsRecordV1 {
    pub uid: [u32; 3],
    pub gid: [u32; 3],
    pub flags: u32,
}

impl CredentialsRecordV1 {
    pub fn to_bytes(self) -> [u8; CREDENTIALS_RECORD_BYTES_V1] {
        let words = [
            self.uid[0],
            self.uid[1],
            self.uid[2],
            self.gid[0],
            self.gid[1],
            self.gid[2],
            self.flags,
            0,
        ];
        let mut out = [0u8; CREDENTIALS_RECORD_BYTES_V1];
        for (i, word) in words.into_iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn from_bytes(raw: &[u8; CREDENTIALS_RECORD_BYTES_V1]) -> Self {
        let w = |i: usize| {
            u32::from_le_bytes([raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]])
        };
        Self {
            uid: [w(0), w(1), w(2)],
            gid: [w(3), w(4), w(5)],
            flags: w(6),
        }
    }

    /// Whether the Kernel's permission table decides the caller's calls.
    pub const fn restricted(self) -> bool {
        self.flags & CREDENTIALS_RESTRICTED_V1 != 0
    }
}

/// The bytes of a console route attempt of `len` the output takes: all of
/// them as one record, or one record's worth for an explicit binding (the
/// only output of a caller with changed credentials).
pub const fn console_route_take_v1(len: usize, explicit: bool) -> usize {
    if explicit && len > crate::log::STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2 {
        crate::log::STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2
    } else {
        len
    }
}

/// Whether the console device takes a caller's bytes: never those of a
/// caller with changed credentials or bound to an explicit output.
pub const fn console_device_admits_v1(changed_credentials: bool, explicit: bool) -> bool {
    !changed_credentials && !explicit
}

/// Whether a caller sees a task whose id in the caller's PID namespace is
/// `number` (0: the task has none there) and whose thread group is `group`.
/// A caller with restricted credentials (`restricted`) sees only its own
/// group `own`; a caller in a changed root is refused before this rule.
pub const fn peer_visible(restricted: bool, own: u32, group: u32, number: u32) -> bool {
    number != 0 && (!restricted || group == own)
}

/// The libOS's layout of a declaration: four little-endian u16 lengths
/// (command name, executable name, argument strings, environment strings),
/// then those bytes in that order; the strings each end with a NUL. What
/// does not fit `MAX_DECLARATION_V1` is left out by the declaring libOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeclarationV1<'a> {
    pub comm: &'a [u8],
    pub exe: &'a [u8],
    pub cmdline: &'a [u8],
    pub environ: &'a [u8],
}

pub const DECLARATION_HEADER_V1: usize = 8;

impl<'a> DeclarationV1<'a> {
    /// The parts of `bytes`, or `None` when a length overruns them.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let len = |i: usize| {
            Some(usize::from(u16::from_le_bytes([
                *bytes.get(i)?,
                *bytes.get(i + 1)?,
            ])))
        };
        let (c, e, a, v) = (len(0)?, len(2)?, len(4)?, len(6)?);
        let mut rest = bytes.get(DECLARATION_HEADER_V1..)?;
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at_checked(n)?;
            rest = tail;
            Some(head)
        };
        Some(Self {
            comm: take(c)?,
            exe: take(e)?,
            cmdline: take(a)?,
            environ: take(v)?,
        })
    }

    /// The header of parts of these lengths into `out[..8]`.
    pub fn header(lens: [usize; 4], out: &mut [u8]) -> Option<()> {
        for (i, len) in lens.into_iter().enumerate() {
            let len = u16::try_from(len).ok()?;
            out.get_mut(i * 2..i * 2 + 2)?
                .copy_from_slice(&len.to_le_bytes());
        }
        Some(())
    }
}

/// Whether `flags` may open an installed descriptor (read-only access).
pub const fn install_flags_ok(flags: u64) -> bool {
    flags & !(INSTALL_OPEN_FLAGS_V1 as u64) == 0
}

/// Whether a mode word is valid: permissions and the directory bit only.
pub const fn install_mode_ok(mode: u64) -> bool {
    mode & !(INSTALL_MODE_PERMISSIONS_V1 | INSTALL_MODE_DIRECTORY_V1) == 0
}

/// Whether `label` (without its NUL) may name an installed descriptor: an
/// absolute name of printable bytes, at most `MAX_LABEL_BYTES_V1`.
pub fn label_ok(label: &[u8]) -> bool {
    label.len() <= MAX_LABEL_BYTES_V1
        && label.first() == Some(&b'/')
        && label.iter().all(|&b| (0x21..0x7f).contains(&b))
}

/// Append one directory entry (`[type, length, name...]`) to `out` at `at`;
/// the new end, or `None` when it does not fit or the name is not valid.
pub fn encode_entry(out: &mut [u8], at: usize, kind: u8, name: &[u8]) -> Option<usize> {
    if name.is_empty() || name.len() > 255 || name.contains(&0) || name.contains(&b'/') {
        return None;
    }
    let end = at.checked_add(2 + name.len())?;
    let slot = out.get_mut(at..end)?;
    slot[0] = kind;
    slot[1] = name.len() as u8;
    slot[2..].copy_from_slice(name);
    Some(end)
}

/// The entries of an installed directory's bytes, in order. Every entry is
/// checked; one malformed entry makes the whole list invalid.
pub fn decode_entries(bytes: &[u8]) -> Option<DecodedEntries<'_>> {
    let mut at = 0;
    while at < bytes.len() {
        let kind = *bytes.get(at)?;
        let len = usize::from(*bytes.get(at + 1)?);
        let name = bytes.get(at + 2..at + 2 + len)?;
        if !matches!(kind, DT_DIR | DT_REG | DT_LNK)
            || name.is_empty()
            || name.contains(&0)
            || name.contains(&b'/')
        {
            return None;
        }
        at += 2 + len;
    }
    Some(DecodedEntries { bytes, at: 0 })
}

/// Iterator over checked entries (`decode_entries`): `(type, name)`.
pub struct DecodedEntries<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Iterator for DecodedEntries<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let kind = *self.bytes.get(self.at)?;
        let len = usize::from(*self.bytes.get(self.at + 1)?);
        let name = self.bytes.get(self.at + 2..self.at + 2 + len)?;
        self.at += 2 + len;
        Some((kind, name))
    }
}

/// `OP_FD_NAME_V1`'s result: (class, whole name length).
pub const fn split_fd_name(ret: i64) -> Option<(u16, usize)> {
    if ret < 0 {
        return None;
    }
    let class = (ret >> FD_NAME_CLASS_SHIFT_V1) as u64;
    if class > u16::MAX as u64 {
        return None;
    }
    Some((
        class as u16,
        (ret & ((1 << FD_NAME_CLASS_SHIFT_V1) - 1)) as usize,
    ))
}

/// `OP_GROUP_V1`'s query: the caller's id (the Kernel's, as a group signal
/// names it), its process group and its session. Bytes 12..16 are zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupRecordV1 {
    pub id: u32,
    pub pgrp: u32,
    pub sid: u32,
}

impl GroupRecordV1 {
    pub fn to_bytes(self) -> [u8; GROUP_RECORD_BYTES_V1] {
        let mut out = [0u8; GROUP_RECORD_BYTES_V1];
        out[0..4].copy_from_slice(&self.id.to_le_bytes());
        out[4..8].copy_from_slice(&self.pgrp.to_le_bytes());
        out[8..12].copy_from_slice(&self.sid.to_le_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw = raw.get(..GROUP_RECORD_BYTES_V1)?;
        let word = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        (word(12) == 0).then(|| Self {
            id: word(0),
            pgrp: word(4),
            sid: word(8),
        })
    }
}

/// `OP_FD_NAME_V1`'s result from a class and a name length.
pub const fn join_fd_name(class: u16, len: usize) -> isize {
    ((class as isize) << FD_NAME_CLASS_SHIFT_V1) | (len as isize & 0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successor_records_are_bounded_and_have_no_peer_selector() {
        assert_eq!(OP_IMAGE_RECORD_V1, 28);
        for op in [IMAGE_STAGE_V1, IMAGE_TAKE_V1] {
            assert!(image_record_args_v1(op, 0x1000, 4096));
            for (address, len) in [(0, 1), (1, 0), (1, 4097), (1, u64::MAX)] {
                assert!(!image_record_args_v1(op, address, len));
            }
        }
        assert!(image_record_args_v1(IMAGE_CANCEL_V1, 0, 0));
        assert!(!image_record_args_v1(IMAGE_CANCEL_V1, 0, 1));
        assert!(!image_record_args_v1(IMAGE_CANCEL_V1, 1, 0));
        assert!(!image_record_args_v1(4, 1, 1));
    }

    #[test]
    fn descriptor_bounds_return_whole_nonnegative_words_only() {
        let max = i32::MAX as u64;
        for pair in [[0, 0], [0, max], [1, 1], [700, 900], [max, max]] {
            let word = descriptor_bounds_word_v1(pair[0], pair[1]).unwrap();
            assert_eq!(descriptor_bounds_pair_v1(word), Some(pair));
            assert_eq!(word >> 63, 0);
        }
        for (lo, hi) in [
            (1, 0),
            (0, max + 1),
            (max + 1, max + 1),
            (u64::MAX, u64::MAX),
        ] {
            assert_eq!(descriptor_bounds_word_v1(lo, hi), None);
            assert_eq!(descriptor_bounds_pair_v1(lo | hi << 32), None);
        }
        assert_eq!(OP_DESCRIPTOR_BOUNDS_V1, 27);
    }

    #[test]
    fn selecting_cpus_and_sampling_the_running_cpu_have_distinct_judgments() {
        use crate::linux_seccomp::{TicketUseV1, ticketed_linux_call_v1};
        for (op, expected, calls, nr) in [
            (OP_SELECT_CPUS_V1, 31, &SELECT_CPUS_LINUX_CALLS_V1, 122),
            (OP_RUNNING_CPU_V1, 32, &RUNNING_CPU_LINUX_CALLS_V1, 168),
        ] {
            assert_eq!(op, expected);
            assert_eq!(calls, &[nr]);
            assert!(ticketed_linux_call_v1(nr as usize));
            let use_of_call = TicketUseV1::Call { calls, fd: None };
            for candidate in [122, 123, 168] {
                assert_eq!(use_of_call.matches(candidate, &[0; 6]), candidate == nr);
            }
        }
    }

    #[test]
    fn an_adoption_request_reads_or_stores_one_mark() {
        assert_eq!((OP_ADOPTION_V1, ADOPTION_LINUX_CALLS_V1), (30, [167]));
        assert_eq!(
            [0, 1, 2].map(adoption_v1),
            [Some(None), Some(Some(false)), Some(Some(true))]
        );
        assert_eq!([3, u64::MAX].map(adoption_v1), [None, None]);
    }

    #[test]
    fn reopening_a_held_object_accepts_only_a_number_and_a_mark() {
        assert_eq!(OP_REOPEN_MEMORY_V1, 24);
        assert_eq!(OP_DESCRIPTOR_FLOOR_V1, 26);
        assert_eq!(reopen_memory_v1(0, 0), Some((0, false)));
        let last = i32::MAX;
        assert_eq!(reopen_memory_v1(last as u64, 1), Some((last, true)));
        assert_eq!(reopen_memory_v1(last as u64 + 1, 0), None);
        assert_eq!(reopen_memory_v1(u64::MAX, 1), None);
        assert_eq!(reopen_memory_v1(3, 2), None);
        assert_eq!(reopen_memory_v1(3, u64::from(O_CLOEXEC)), None);
    }

    #[test]
    fn new_stream_status_cannot_supply_a_right_the_endpoint_lacks() {
        assert_eq!(OP_REOPEN_STREAM_V1, 29);
        let options = [
            O_CLOEXEC,
            O_NONBLOCK,
            O_LARGEFILE,
            crate::linux_descriptor::APPEND,
        ];
        for access in 0..=2u32 {
            for number in [0, 9, i32::MAX] {
                for subset in 0..16 {
                    let mut word = access;
                    for (i, flag) in options.iter().enumerate() {
                        if subset & (1 << i) != 0 {
                            word |= flag;
                        }
                    }
                    let (fd, request) = reopen_stream_v1(number as u64, word.into()).unwrap();
                    assert_eq!((fd, request.word()), (number, word));
                    for held in [0, 1, 2, 3, O_CLOEXEC | 1, O_NONBLOCK, 0x10000001, 1 << 31] {
                        for read in [false, true] {
                            for write in [false, true] {
                                // The endpoint decides, not the word it is
                                // held by: only foreign type bits refuse.
                                let expected = held != 0x10000001
                                    && held != 1 << 31
                                    && read != write
                                    && write == (access == 1);
                                assert_eq!(request.serves(held, read, write), expected);
                            }
                        }
                    }
                }
            }
        }
        for n in [i32::MAX as u64 + 1, 1 << 32, u64::MAX] {
            assert_eq!(reopen_stream_v1(n, 0), None);
        }
        for word in [3, 7, 0o100, 0o1000, 1 << 31, 1 << 32, u64::MAX] {
            assert_eq!(reopen_stream_v1(0, word), None);
        }
    }

    #[test]
    fn a_console_write_reaches_the_device_only_without_a_binding_or_changed_credentials() {
        assert_eq!(OP_CONSOLE_V1, 12);
        assert!(console_device_admits_v1(false, false));
        assert!(!console_device_admits_v1(true, false));
        assert!(!console_device_admits_v1(false, true));
        assert!(!console_device_admits_v1(true, true));
        let record = crate::log::STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2;
        assert_eq!(console_route_take_v1(CONSOLE_ROUTE_MAX_V1, true), record);
        assert_eq!(console_route_take_v1(record + 1, true), record);
        assert_eq!(console_route_take_v1(7, true), 7);
        assert_eq!(
            console_route_take_v1(CONSOLE_ROUTE_MAX_V1, false),
            CONSOLE_ROUTE_MAX_V1
        );
        assert_eq!(CONSOLE_DEVICE_MAX_V1, 2 * CONSOLE_ROUTE_MAX_V1);
        assert_eq!(CONSOLE_LINUX_CALLS_V1, [64, 66]);
    }
    use std::vec::Vec;

    #[test]
    fn a_peer_is_seen_only_in_the_callers_namespace_and_restricted_callers_see_their_own() {
        let peer = PeerRecordV1 {
            number: 4120,
            group: 4115,
            parent: 1,
            threads: 3,
            state: PEER_STATE_WAITING_V1,
            uid: 1000,
            gid: 1001,
            declaration_len: 900,
        };
        assert_eq!(PeerRecordV1::from_bytes(&peer.to_bytes()), Some(peer));
        assert_eq!(PeerRecordV1::from_bytes(&peer.to_bytes()[..31]), None);
        // Another PID namespace: no number there, never seen.
        assert!(!peer_visible(false, 10, 20, 0));
        assert!(!peer_visible(true, 20, 20, 0));
        assert!(peer_visible(false, 10, 20, 20));
        // Restricted credentials or a changed root: the own group only.
        assert!(!peer_visible(true, 10, 20, 20));
        assert!(peer_visible(true, 20, 20, 3));
    }

    #[test]
    fn a_declaration_parses_only_within_its_bytes() {
        let mut out = [0u8; 64];
        DeclarationV1::header([2, 3, 4, 2], &mut out).unwrap();
        out[8..19].copy_from_slice(b"sh/bisha\0bk");
        let parsed = DeclarationV1::parse(&out[..19]).unwrap();
        assert_eq!(parsed.comm, b"sh");
        assert_eq!(parsed.exe, b"/bi");
        assert_eq!(parsed.cmdline, b"sha\0");
        assert_eq!(parsed.environ, b"bk");
        assert_eq!(DeclarationV1::parse(&out[..18]), None);
        assert_eq!(DeclarationV1::parse(&out[..7]), None);
        assert_eq!(DeclarationV1::header([70_000, 0, 0, 0], &mut out), None);
        assert_eq!(MAX_DECLARATION_V1, 4096);
    }

    #[test]
    fn install_arguments_admit_only_read_only_flags_and_modes() {
        assert!(install_flags_ok(u64::from(O_CLOEXEC | O_DIRECTORY)));
        for refused in [1, 2, 0o100, 0o1000, 0o10000000] {
            assert!(!install_flags_ok(refused), "{refused:o}");
        }
        assert!(install_mode_ok(0o444));
        assert!(install_mode_ok(0o555 | INSTALL_MODE_DIRECTORY_V1));
        assert!(!install_mode_ok(0o4555));
        assert!(!install_mode_ok(1 << 17));
        assert!(label_ok(b"/proc/12/cmdline"));
        assert!(!label_ok(b"proc/12"));
        assert!(!label_ok(b"/proc/a b"));
        assert!(!label_ok(&[b'/'; MAX_LABEL_BYTES_V1 + 1]));
    }

    #[test]
    fn entries_encode_and_decode_and_refuse_malformed_lists() {
        let mut out = [0u8; 32];
        let at = encode_entry(&mut out, 0, DT_DIR, b".").unwrap();
        let at = encode_entry(&mut out, at, DT_LNK, b"12").unwrap();
        assert_eq!(encode_entry(&mut out, at, DT_REG, b"a/b"), None);
        assert_eq!(encode_entry(&mut out, at, DT_REG, &[b'x'; 40]), None);
        let entries: Vec<_> = decode_entries(&out[..at]).unwrap().collect();
        assert_eq!(entries, [(DT_DIR, &b"."[..]), (DT_LNK, &b"12"[..])]);
        assert!(decode_entries(&out[..at - 1]).is_none());
        assert!(decode_entries(&[DT_REG, 0]).is_none());
        assert!(decode_entries(&[3, 1, b'a']).is_none());
        assert!(decode_entries(&[]).is_some_and(|mut e| e.next().is_none()));
    }
}
