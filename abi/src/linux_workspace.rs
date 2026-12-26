//! A pointer-free request body for the LinuxCompat private workspace channel.
//! Origin and sequence are supplied by the bound Kernel transport, not argv.
use crate::namespace::{NAMESPACE_ROOT, NAMESPACE_UNBOUND};
use crate::proc::is_dynamic_pid_v1;

pub const VERSION: u16 = 1;
pub const PATH_MAX: usize = 4096;
pub const IO_CHUNK: usize = 4096;
/// Maximum progress of one server-side copy; no file bytes ride in its frame.
pub const COPY_RANGE_MAX: usize = 4 * 1024 * 1024;
/// Largest ordinary write accepted by a disk workspace's enrolled receiver.
pub const FILE_WRITE_WINDOW: usize = 16 * IO_CHUNK;
/// Ordinary write accepted only after the receiver reserves this full frame.
pub const BULK_FILE_WRITE_WINDOW: usize = 256 * 1024;
/// Largest ordinary read accepted by a disk workspace's enrolled sender.
pub const FILE_READ_WINDOW: usize = 16 * IO_CHUNK;
/// Maximum directory payload in one negotiated disk-workspace reply.
pub const DIRECTORY_READ_WINDOW: usize = 8 * IO_CHUNK;
/// BYTE_LIMIT offer for both kinds of read. The low bit is a tag, not a byte count.
pub const FILE_AND_DIRECTORY_READ_OFFER: usize = FILE_READ_WINDOW | 1;
/// A large ordinary read still uses the device's own bounded transfer window.
pub const BULK_FILE_READ_WINDOW: usize = 256 * 1024;
pub const BULK_FILE_AND_DIRECTORY_READ_OFFER: usize = BULK_FILE_READ_WINDOW | 1;

/// A close-time sync of this open description. Explicit fsync/fdatasync uses zero.
pub const SYNC_ON_CLOSE: u32 = 1;
/// Maximum length of one immutable, read-only mapping projection.
pub const MAP_SNAPSHOT_MAX: usize = 24 * 1024 * 1024;
/// Calls whose name mutation can be handled over the workspace connection.
/// Outside its routes the client checks the lower filesystem's error first.
pub const fn name_mutation_v1(nr: u64) -> bool {
    matches!(nr, 33..=38 | 53 | 276)
}

/// An attached caller cannot mutate the lower filesystem via a raw call.
/// Only exit, exit_group and wait4 remain available after retirement.
pub const fn direct_refusal_v1(nr: u64, flags: u64, stale: bool) -> Option<isize> {
    if stale {
        return match nr {
            93 | 94 | 260 => None,
            _ => Some(-crate::errno::ESTALE),
        };
    }
    const OPEN_CHANGE: u64 = 3 | 0o100 | 0o1000 | 0o20000000;
    if name_mutation_v1(nr)
        || matches!(nr, 39..=42 | 45 | 47 | 54 | 55 | 88)
        || (nr == 56 && flags & OPEN_CHANGE != 0)
    {
        Some(-crate::errno::EROFS)
    } else {
        None
    }
}

pub const DEFAULT_TEMP_WORKSPACE_BYTES: usize = 8 * 1024 * 1024;
pub const BUILD_HELPER_WORKSPACE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TEMP_WORKSPACE_BYTES: usize = 96 * 1024 * 1024;

/// The larger grant requires a bound private volume in the service.
pub const DISK_WORKSPACE_BYTES: usize = 2 * 1024 * 1024 * 1024;
pub const fn admissible_byte_limit(bytes: usize) -> bool {
    (bytes >= IO_CHUNK && bytes <= MAX_TEMP_WORKSPACE_BYTES && bytes % IO_CHUNK == 0)
        || bytes == DISK_WORKSPACE_BYTES
}

pub const fn snapshot_limit(workspace_bytes: usize) -> usize {
    if workspace_bytes == MAX_TEMP_WORKSPACE_BYTES || workspace_bytes == DISK_WORKSPACE_BYTES {
        MAP_SNAPSHOT_MAX
    } else {
        DEFAULT_TEMP_WORKSPACE_BYTES
    }
}

#[path = "linux_workspace_boot.rs"]
mod boot_identity;
const _: () = assert!(
    boot_identity::CHANNEL_SYSCALL_NUMBER == crate::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1
);
pub use boot_identity::{OWN_GENERATION, VIEW_TAG};

pub fn generation_from_view(view: u64) -> Option<u64> {
    let generation = view & !VIEW_TAG;
    (view & VIEW_TAG != 0 && generation != 0).then_some(generation)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(C)]
pub struct WorkspaceIdentity {
    pub root_pid: u32,
    pub fs_namespace: u32,
    pub generation: u64,
}

impl WorkspaceIdentity {
    /// Require the full mount, the receiver's real namespace and the
    /// currently published generation. A copied label alone grants nothing.
    pub fn live_for(self, receiver: Option<Self>, namespace: u32, view: u64) -> bool {
        Some(self) == receiver
            && self.fs_namespace == namespace
            && generation_from_view(view) == Some(self.generation)
    }

    pub fn valid(self) -> bool {
        is_dynamic_pid_v1(self.root_pid)
            && self.fs_namespace != NAMESPACE_ROOT
            && self.fs_namespace != NAMESPACE_UNBOUND
            && self.generation != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum WorkspaceOperation {
    Mkdir = 1,
    Open = 2,
    Read = 3,
    Write = 4,
    Close = 5,
    Rename = 6,
    Unlink = 7,
    Seek = 8,
    Stat = 9,
    Snapshot = 10,
    Chdir = 11,
    Getcwd = 12,
    Sync = 13,
    StatAt = 14,
    Access = 15,
    Truncate = 16,
    Chmod = 17,
    ChmodAt = 18,
    List = 19,
    ReadlinkAt = 20,
    Statx = 21,
    StatxAt = 22,
    MapReadSnapshot = 23,
    Link = 24,
    CopyRange = 25,
    /// offset is the start, flags the nonzero byte length. File size is retained.
    PunchHole = 26,
    /// Input is the requested byte length (u64 LE), offset is the file offset, flags are PROT bits.
    MapShared = 27,
    /// Input is a packed list of open descriptions retained by mappings of the calling process.
    SyncMapped = 28,
    Mkfifo = 29,
    /// Create a pathname stream socket in the mount; return its stable inode.
    BindSocket = 30,
    /// Resolve and authorize the exact writable socket inode for connect.
    ConnectSocket = 31,
    /// The first name designates the link. The second name is its literal target.
    SymlinkAt = 32,
    /// The bound regular-file description supplies a POSIX lock's SEEK_* base.
    RecordLockOrigin = 33,
    /// The `statfs` reply (`STATFS_BYTES`) of the mount holding the bound
    /// description. Sent only for a read-only route.
    Statfs = 34,
    /// The target of the symbolic link the bound description holds
    /// (readlinkat of an empty name). Sent only for a read-only route.
    Readlink = 35,
    /// faccessat2 of an empty name on the bound description: flags are the
    /// access mode, offset the AT_* flags. Sent only for a read-only route.
    AccessDescription = 36,
    /// futimens: the second name is what becomes of the bound description's
    /// times (`times_encode`). Sent only on the rings of a files connection.
    SetTimes = 37,
    /// utimensat of a name: `SetTimes` with the name first; flags may hold
    /// AT_SYMLINK_NOFOLLOW.
    SetTimesAt = 38,
}

/// What becomes of one of a file's times.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeChange {
    Keep,
    Now,
    /// Nanoseconds since 1970-01-01T00:00:00Z.
    At(i64),
}

/// The access and the modification time of `SetTimes`, as a name carries
/// them: printable, for no name holds a NUL.
pub const TIMES_BYTES: usize = 2 * (1 + 16);

pub fn times_encode(times: [TimeChange; 2]) -> [u8; TIMES_BYTES] {
    let mut out = [b'0'; TIMES_BYTES];
    for (time, out) in times.into_iter().zip(out.chunks_exact_mut(1 + 16)) {
        let (kind, at) = match time {
            TimeChange::Keep => (b'k', 0),
            TimeChange::Now => (b'n', 0),
            TimeChange::At(at) => (b'=', at as u64),
        };
        out[0] = kind;
        for (i, digit) in out[1..].iter_mut().enumerate() {
            *digit = b"0123456789abcdef"[(at >> (60 - 4 * i)) as usize & 15];
        }
    }
    out
}

pub fn times_decode(bytes: &[u8]) -> Option<[TimeChange; 2]> {
    if bytes.len() != TIMES_BYTES {
        return None;
    }
    let mut times = [TimeChange::Keep; 2];
    for (time, bytes) in times.iter_mut().zip(bytes.chunks_exact(1 + 16)) {
        let mut at = 0u64;
        for digit in &bytes[1..] {
            let digit = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                _ => return None,
            };
            at = at << 4 | u64::from(digit);
        }
        *time = match (bytes[0], at) {
            (b'k', 0) => TimeChange::Keep,
            (b'n', 0) => TimeChange::Now,
            (b'=', _) => TimeChange::At(at as i64),
            _ => return None,
        };
    }
    Some(times)
}

/// One `struct timespec` of utimensat. `None`: EINVAL. A time past what a
/// file can hold becomes the last it can.
pub fn time_change(seconds: i64, nanoseconds: i64) -> Option<TimeChange> {
    const UTIME_NOW: i64 = 0x3fff_ffff;
    const UTIME_OMIT: i64 = 0x3fff_fffe;
    match nanoseconds {
        UTIME_NOW => Some(TimeChange::Now),
        UTIME_OMIT => Some(TimeChange::Keep),
        0..=999_999_999 => Some(TimeChange::At(
            seconds
                .saturating_mul(1_000_000_000)
                .saturating_add(nanoseconds),
        )),
        _ => None,
    }
}

/// The AArch64 Linux `struct statfs` returned by `Statfs`.
pub const STATFS_BYTES: usize = 120;

/// An open caller may ask for the stable regular inode number. Zero denotes
/// another file type. Older callers request no reply bytes and retain the
/// original open-description contract.
pub const INODE_BYTES: usize = core::mem::size_of::<u64>();
pub const FLOCK_BYTES: usize = 32;

/// BindSocket.offset is the final permission mode selected by the caller's filesystem umask.
pub const SOCKET_CREATION_MODE: u32 = 1;
/// FIFO descriptions carry the mount-owned inode and an independently unique
/// open token. The transport still binds the full value to this workspace.
pub const FIFO_DESCRIPTION: u64 = 1 << 62;
const FIFO_FIELD: u64 = (1 << 31) - 1;
pub fn fifo_description(inode: u64, open: u64) -> Option<u64> {
    (inode != 0 && inode <= FIFO_FIELD && open != 0 && open <= FIFO_FIELD)
        .then_some(FIFO_DESCRIPTION | (inode << 31) | open)
}
pub fn fifo_inode(description: u64) -> Option<u64> {
    let inode = (description >> 31) & FIFO_FIELD;
    (fifo_description(inode, description & FIFO_FIELD) == Some(description)).then_some(inode)
}

impl WorkspaceOperation {
    /// The sole mount owner may offer a completed reply until the next
    /// operation on the mount. Repeating a fixed-position seek leaves the
    /// shared open description at precisely the position already installed.
    pub fn permits_exact_repeat(self, flags: u32, offset: u64, output_limit: u32) -> bool {
        match self {
            Self::Stat | Self::StatAt | Self::Access => true,
            Self::Read => flags == 1 && (1..=IO_CHUNK as u32).contains(&output_limit),
            // Reuse frozen bytes only. Each invocation creates its own mapping.
            Self::MapReadSnapshot => {
                flags == 0 && (1..=MAP_SNAPSHOT_MAX as u32).contains(&output_limit)
            }
            Self::Seek => matches!(flags, 0 | 2 | 3 | 4) || (flags == 1 && offset == 0),
            // Only a reply for which the service performed no synchronization
            // or publication can certify a repeated close of this description.
            Self::Sync => flags == SYNC_ON_CLOSE,
            _ => false,
        }
    }

    pub fn inline_output_limit(self) -> usize {
        match self {
            Self::Read => BULK_FILE_READ_WINDOW,
            Self::List => DIRECTORY_READ_WINDOW,
            _ => IO_CHUNK,
        }
    }

    pub fn returns_bytes(self) -> bool {
        matches!(
            self,
            Self::Read
                | Self::Open
                | Self::RecordLockOrigin
                | Self::ReadlinkAt
                | Self::Chdir
                | Self::Getcwd
                | Self::Stat
                | Self::StatAt
                | Self::Statx
                | Self::StatxAt
                | Self::List
                | Self::MapReadSnapshot
                | Self::Statfs
                | Self::Readlink
        )
    }
}
/// A successful directory change returns the retained token and its current
/// canonical path from one mount lookup. No lower filesystem resolves the name.
pub fn chdir_path(token: i64, output: &[u8]) -> Option<&str> {
    chdir_path_in(
        token,
        output,
        &crate::vfs_mount::MountRoutes::temporary_only(),
    )
}

/// Validate the transport shape before the caller applies its current mount table.
pub fn canonical_chdir_path(token: i64, output: &[u8]) -> Option<&str> {
    let path = core::str::from_utf8(output.strip_suffix(&[0])?).ok()?;
    let components = path.strip_prefix('/')?;
    if token <= 0
        || output.len() > PATH_MAX
        || path.as_bytes().contains(&0)
        || !components.split('/').all(|p| !matches!(p, "" | "." | ".."))
    {
        return None;
    }
    Some(path)
}

pub fn chdir_path_in<'a>(
    token: i64,
    output: &'a [u8],
    routes: &crate::vfs_mount::MountRoutes,
) -> Option<&'a str> {
    let path = canonical_chdir_path(token, output)?;
    (routes.select(path)?.route.mount() == crate::vfs_mount::mount_of_token(token as u64))
        .then_some(path)
}

impl TryFrom<u16> for WorkspaceOperation {
    type Error = ();
    fn try_from(value: u16) -> Result<Self, ()> {
        Ok(match value {
            1 => Self::Mkdir,
            2 => Self::Open,
            3 => Self::Read,
            4 => Self::Write,
            5 => Self::Close,
            6 => Self::Rename,
            7 => Self::Unlink,
            8 => Self::Seek,
            9 => Self::Stat,
            10 => Self::Snapshot,
            11 => Self::Chdir,
            12 => Self::Getcwd,
            13 => Self::Sync,
            14 => Self::StatAt,
            15 => Self::Access,
            16 => Self::Truncate,
            17 => Self::Chmod,
            18 => Self::ChmodAt,
            19 => Self::List,
            20 => Self::ReadlinkAt,
            21 => Self::Statx,
            22 => Self::StatxAt,
            23 => Self::MapReadSnapshot,
            24 => Self::Link,
            25 => Self::CopyRange,
            26 => Self::PunchHole,
            27 => Self::MapShared,
            28 => Self::SyncMapped,
            29 => Self::Mkfifo,
            30 => Self::BindSocket,
            31 => Self::ConnectSocket,
            32 => Self::SymlinkAt,
            33 => Self::RecordLockOrigin,
            34 => Self::Statfs,
            35 => Self::Readlink,
            36 => Self::AccessDescription,
            37 => Self::SetTimes,
            38 => Self::SetTimesAt,
            _ => return Err(()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct WorkspaceRequestHeader {
    pub version: u16,
    pub operation: u16,
    pub subject_pid: u32,
    pub workspace: WorkspaceIdentity,
    pub request_id: u64,
    pub handle: u64,
    pub offset: u64,
    pub flags: u32,
    pub first_len: u16,
    pub second_len: u16,
    pub input_len: u32,
    pub output_limit: u32,
    pub directory: u64,
    pub other_directory: u64,
}

pub struct WorkspaceRequest<'a> {
    pub header: WorkspaceRequestHeader,
    pub operation: WorkspaceOperation,
    pub first: &'a [u8],
    pub second: &'a [u8],
    pub input: &'a [u8],
}

impl WorkspaceRequestHeader {
    pub fn parse(self, payload: &[u8]) -> Option<WorkspaceRequest<'_>> {
        let op = WorkspaceOperation::try_from(self.operation).ok()?;
        if self.version != VERSION
            || !self.workspace.valid()
            || !is_dynamic_pid_v1(self.subject_pid)
            || self.request_id == 0
            || self.first_len as usize > PATH_MAX
            || self.second_len as usize > PATH_MAX
            || self.input_len as usize > BULK_FILE_WRITE_WINDOW
            || if op == WorkspaceOperation::MapReadSnapshot {
                !(1..=MAP_SNAPSHOT_MAX).contains(&(self.output_limit as usize))
                    || self.offset % IO_CHUNK as u64 != 0
                    || self.flags != 0
            } else {
                self.output_limit as usize > op.inline_output_limit()
            }
        {
            return None;
        }
        let (first, remaining) = payload.split_at_checked(self.first_len as usize)?;
        let (second, input) = remaining.split_at_checked(self.second_len as usize)?;
        if input.len() != self.input_len as usize || first.contains(&0) || second.contains(&0) {
            return None;
        }
        let names = match op {
            WorkspaceOperation::Rename
            | WorkspaceOperation::Link
            | WorkspaceOperation::SetTimesAt
            | WorkspaceOperation::SymlinkAt => 2,
            WorkspaceOperation::Mkdir
            | WorkspaceOperation::Mkfifo
            | WorkspaceOperation::BindSocket
            | WorkspaceOperation::ConnectSocket
            | WorkspaceOperation::Open
            | WorkspaceOperation::Unlink
            | WorkspaceOperation::Snapshot
            | WorkspaceOperation::StatAt
            | WorkspaceOperation::StatxAt
            | WorkspaceOperation::ReadlinkAt
            | WorkspaceOperation::Access
            | WorkspaceOperation::ChmodAt
            | WorkspaceOperation::Chdir => 1,
            _ => 0,
        };
        let two = names == 2 || op == WorkspaceOperation::SetTimes;
        if (names > 0) == first.is_empty() || two == second.is_empty() {
            return None;
        }
        let needs_handle = matches!(
            op,
            WorkspaceOperation::Read
                | WorkspaceOperation::Write
                | WorkspaceOperation::Close
                | WorkspaceOperation::Seek
                | WorkspaceOperation::Stat
                | WorkspaceOperation::Statx
                | WorkspaceOperation::Getcwd
                | WorkspaceOperation::Sync
                | WorkspaceOperation::List
                | WorkspaceOperation::Chmod
                | WorkspaceOperation::SetTimes
                | WorkspaceOperation::Truncate
                | WorkspaceOperation::MapReadSnapshot
                | WorkspaceOperation::MapShared
                | WorkspaceOperation::CopyRange
                | WorkspaceOperation::PunchHole
                | WorkspaceOperation::RecordLockOrigin
                | WorkspaceOperation::Statfs
                | WorkspaceOperation::Readlink
                | WorkspaceOperation::AccessDescription
        );
        if op == WorkspaceOperation::Open && !matches!(self.output_limit, 0 | 8) {
            return None;
        }
        if op == WorkspaceOperation::RecordLockOrigin
            && (self.flags > 2 || self.offset != 0 || self.output_limit != INODE_BYTES as u32)
        {
            return None;
        }
        if (op == WorkspaceOperation::Statfs
            && (self.flags != 0 || self.offset != 0 || self.output_limit != STATFS_BYTES as u32))
            || (op == WorkspaceOperation::Readlink
                && (self.flags != 0 || self.offset != 0 || self.output_limit == 0))
        {
            return None;
        }
        if matches!(
            op,
            WorkspaceOperation::BindSocket | WorkspaceOperation::ConnectSocket
        ) {
            let mode_valid = op == WorkspaceOperation::BindSocket
                && self.flags == SOCKET_CREATION_MODE
                && self.offset <= 0o777;
            if !mode_valid && (self.flags != 0 || self.offset != 0)
                || self.output_limit != 0
                || !input.is_empty()
                || self.second_len != 0
            {
                return None;
            }
        }
        if needs_handle != (self.handle != 0)
            || (op == WorkspaceOperation::CopyRange
                && (self.offset == 0 || self.flags as usize > COPY_RANGE_MAX))
            || (op == WorkspaceOperation::PunchHole
                && (self.flags == 0
                    || self.flags as usize > DISK_WORKSPACE_BYTES
                    || self
                        .offset
                        .checked_add(u64::from(self.flags))
                        .is_none_or(|end| end > i64::MAX as u64)))
            || (op == WorkspaceOperation::Sync && self.flags > SYNC_ON_CLOSE)
            || (op == WorkspaceOperation::MapShared
                && (self.flags & !3 != 0 || shared_map_range(self.offset, input).is_none()))
            || (op == WorkspaceOperation::SyncMapped
                && (self.flags != 0
                    || self.offset != 0
                    || input.is_empty()
                    || input.len() % 8 != 0
                    || input.chunks_exact(8).any(|chunk| chunk == [0; 8])))
            || (!matches!(
                op,
                WorkspaceOperation::Write
                    | WorkspaceOperation::MapShared
                    | WorkspaceOperation::SyncMapped
            ) && !input.is_empty())
            || (op == WorkspaceOperation::Mkfifo && (self.flags != 0 || self.offset & !0o777 != 0))
            || (!op.returns_bytes() && self.output_limit != 0)
        {
            return None;
        }
        if (names == 0 && self.directory != 0)
            || (!matches!(op, WorkspaceOperation::Rename | WorkspaceOperation::Link)
                && self.other_directory != 0)
            || (matches!(
                op,
                WorkspaceOperation::Link
                    | WorkspaceOperation::SymlinkAt
                    | WorkspaceOperation::ReadlinkAt
            ) && (self.flags != 0 || self.offset != 0))
        {
            return None;
        }
        Some(WorkspaceRequest {
            header: self,
            operation: op,
            first,
            second,
            input,
        })
    }
}

// A write has no path fields. A rename carries at most two paths and no bytes.
pub const MAX_BODY: usize = BULK_FILE_WRITE_WINDOW;
const _: () = assert!(MAX_BODY >= 2 * PATH_MAX);
pub const HEADER_SIZE: usize = 80;

impl WorkspaceRequestHeader {
    pub fn encode(self) -> [u8; HEADER_SIZE] {
        let mut frame = [0u8; HEADER_SIZE];
        frame[0..2].copy_from_slice(&self.version.to_le_bytes());
        frame[2..4].copy_from_slice(&self.operation.to_le_bytes());
        frame[4..8].copy_from_slice(&self.subject_pid.to_le_bytes());
        frame[8..12].copy_from_slice(&self.workspace.root_pid.to_le_bytes());
        frame[12..16].copy_from_slice(&self.workspace.fs_namespace.to_le_bytes());
        frame[16..24].copy_from_slice(&self.workspace.generation.to_le_bytes());
        frame[24..32].copy_from_slice(&self.request_id.to_le_bytes());
        frame[32..40].copy_from_slice(&self.handle.to_le_bytes());
        frame[40..48].copy_from_slice(&self.offset.to_le_bytes());
        frame[48..52].copy_from_slice(&self.flags.to_le_bytes());
        frame[52..54].copy_from_slice(&self.first_len.to_le_bytes());
        frame[54..56].copy_from_slice(&self.second_len.to_le_bytes());
        frame[56..60].copy_from_slice(&self.input_len.to_le_bytes());
        frame[60..64].copy_from_slice(&self.output_limit.to_le_bytes());
        frame[64..72].copy_from_slice(&self.directory.to_le_bytes());
        frame[72..80].copy_from_slice(&self.other_directory.to_le_bytes());
        frame
    }
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let head = frame.get(..HEADER_SIZE)?;
        let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
        let long = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().unwrap());
        let short = |i: usize| u16::from_le_bytes(head[i..i + 2].try_into().unwrap());
        Some(Self {
            version: short(0),
            operation: short(2),
            subject_pid: word(4),
            workspace: WorkspaceIdentity {
                root_pid: word(8),
                fs_namespace: word(12),
                generation: long(16),
            },
            request_id: long(24),
            handle: long(32),
            offset: long(40),
            flags: word(48),
            first_len: short(52),
            second_len: short(54),
            input_len: word(56),
            output_limit: word(60),
            directory: long(64),
            other_directory: long(72),
        })
    }
}

pub const ATTACH_SELF: u64 = 1;

/// Reserved launcher designates its child, byte limit, and optional lifetime
/// in guest ticks (a, b, c). Zero keeps the per-request diagnostic deadline.
/// A nonzero lifetime is fixed at first grant, never extended by a reattach.
pub const MAX_LIFETIME_TICKS: u64 = 3_600_000;
/// Only the explicitly disk-backed build grant spans the full image graph.
pub const fn max_lifetime_ticks(byte_limit: usize) -> u64 {
    if byte_limit == DISK_WORKSPACE_BYTES {
        7_200_000
    } else {
        MAX_LIFETIME_TICKS
    }
}
/// One extended duration for an already isolated full-size disk workspace.
pub const EXTENDED_DISK_LIFETIME_TICKS: u64 = 10_620_000;

pub const fn admissible_grant(byte_limit: usize, lifetime: u64) -> bool {
    admissible_byte_limit(byte_limit)
        && (lifetime <= max_lifetime_ticks(byte_limit)
            || (byte_limit == DISK_WORKSPACE_BYTES && lifetime == EXTENDED_DISK_LIFETIME_TICKS))
}

pub const AUTHORIZE_CHILD: u64 = 7;

/// Exact LinuxCompat endpoint only. Returns a retired token, zero or -ESTALE.
pub const TAKE_RETIRED: u64 = 8;

/// The attached root observes the number of retained Linux execution subjects
/// in its own generation, including itself. This carries no PID authority.
pub const COUNT_SUBJECTS: u64 = 9;

/// The bound service reads the byte limit for an exact root and generation.
/// Its third and fourth arguments can independently advertise FILE_WRITE_WINDOW
/// and the largest compatible read offer. A legacy peer may accept only the
/// plain file window or zero in the fourth argument.
pub const BYTE_LIMIT: u64 = 10;
/// A one-time opaque service locator from the bound workspace server to its registrar.
pub const OFFER_REGION: u64 = 11;
pub const READ_REGION_OFFER: u64 = 12;
/// Private mount-server operations. A backing is named by an exact resource identity;
/// it can be returned only for a delivered request belonging to the same mount.
/// Its generation word names the private workspace of that generation or,
/// with this bit, the files of the programs that have none.
pub const SHARED_BACKING_FILES: u64 = 1 << 63;
pub const CREATE_SHARED_BACKING: u64 = 20;
pub const MAP_SHARED_BACKING: u64 = 21;
pub const UNMAP_SHARED_BACKING: u64 = 22;
pub const DROP_SHARED_BACKING: u64 = 23;
/// Close admission only if no pending or mapped client holds the backing.
pub const QUIESCE_SHARED_BACKING: u64 = 24;
/// Roll back quiescence after a failed writeback.
pub const RESUME_SHARED_BACKING: u64 = 25;

pub fn shared_map_range(offset: u64, length: &[u8]) -> Option<core::ops::Range<usize>> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(u64::from_le_bytes(length.try_into().ok()?)).ok()?;
    let end = start.checked_add(len)?;
    (len != 0 && start % IO_CHUNK == 0 && end <= DISK_WORKSPACE_BYTES).then_some(start..end)
}

pub const REGION_PAYLOAD_BYTES: usize = 32;
pub const REGION_OFFER_BYTES: usize = 20 + REGION_PAYLOAD_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionOffer {
    pub workspace: WorkspaceIdentity,
    pub server: u32,
    pub payload: [u8; REGION_PAYLOAD_BYTES],
}

impl RegionOffer {
    pub fn encode(self) -> [u8; REGION_OFFER_BYTES] {
        let mut out = [0; REGION_OFFER_BYTES];
        out[..4].copy_from_slice(&self.workspace.root_pid.to_le_bytes());
        out[4..8].copy_from_slice(&self.workspace.fs_namespace.to_le_bytes());
        out[8..16].copy_from_slice(&self.workspace.generation.to_le_bytes());
        out[16..20].copy_from_slice(&self.server.to_le_bytes());
        out[20..].copy_from_slice(&self.payload);
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; REGION_OFFER_BYTES] = bytes.try_into().ok()?;
        let w = Self {
            workspace: WorkspaceIdentity {
                root_pid: u32::from_le_bytes(bytes[..4].try_into().ok()?),
                fs_namespace: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
                generation: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            },
            server: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            payload: bytes[20..].try_into().ok()?,
        };
        (w.workspace.valid() && w.server != 0 && w.payload != [0; REGION_PAYLOAD_BYTES])
            .then_some(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_needs_an_offered_size_and_only_the_disk_size_may_take_the_longer_time() {
        for bytes in [
            0,
            IO_CHUNK - 1,
            IO_CHUNK + 1,
            MAX_TEMP_WORKSPACE_BYTES + IO_CHUNK,
        ] {
            assert!(!admissible_grant(bytes, 1), "{bytes}");
        }
        for bytes in [IO_CHUNK, MAX_TEMP_WORKSPACE_BYTES, DISK_WORKSPACE_BYTES] {
            assert!(admissible_grant(bytes, max_lifetime_ticks(bytes)));
            assert!(!admissible_grant(bytes, max_lifetime_ticks(bytes) + 1));
            assert_eq!(
                admissible_grant(bytes, EXTENDED_DISK_LIFETIME_TICKS),
                bytes == DISK_WORKSPACE_BYTES
            );
        }
        assert!(!admissible_grant(
            DISK_WORKSPACE_BYTES,
            EXTENDED_DISK_LIFETIME_TICKS + 1
        ));
    }

    #[test]
    fn socket_mode_frames_require_a_known_layout_and_cannot_set_file_type_bits() {
        let base = WorkspaceRequestHeader {
            version: VERSION,
            operation: WorkspaceOperation::BindSocket as u16,
            subject_pid: 4103,
            workspace: WorkspaceIdentity {
                root_pid: 4103,
                fs_namespace: 17,
                generation: 31,
            },
            request_id: 1,
            handle: 0,
            offset: 0,
            flags: 0,
            first_len: 1,
            second_len: 0,
            input_len: 0,
            output_limit: 0,
            directory: 0,
            other_directory: 0,
        };
        let valid = |flags, offset| {
            WorkspaceRequestHeader {
                flags,
                offset,
                ..base
            }
            .parse(b"s")
            .is_some()
        };
        assert!(valid(0, 0));
        assert!(valid(SOCKET_CREATION_MODE, 0));
        assert!(valid(SOCKET_CREATION_MODE, 0o700));
        assert!(!valid(0, 0o700));
        assert!(!valid(SOCKET_CREATION_MODE, 0o170777));
        assert!(!valid(2, 0));
        assert!(
            WorkspaceRequestHeader {
                operation: WorkspaceOperation::ConnectSocket as u16,
                flags: SOCKET_CREATION_MODE,
                ..base
            }
            .parse(b"s")
            .is_none()
        );
    }

    #[test]
    fn description_queries_refuse_a_missing_handle_and_stray_fields() {
        type Header = WorkspaceRequestHeader;
        let statfs = Header {
            version: VERSION,
            operation: WorkspaceOperation::Statfs as u16,
            subject_pid: 4103,
            workspace: WorkspaceIdentity {
                root_pid: 4103,
                fs_namespace: 17,
                generation: 31,
            },
            request_id: 1,
            handle: 9,
            offset: 0,
            flags: 0,
            first_len: 0,
            second_len: 0,
            input_len: 0,
            output_limit: STATFS_BYTES as u32,
            directory: 0,
            other_directory: 0,
        };
        let readlink = Header {
            operation: WorkspaceOperation::Readlink as u16,
            output_limit: PATH_MAX as u32,
            ..statfs
        };
        let access = Header {
            operation: WorkspaceOperation::AccessDescription as u16,
            output_limit: 0,
            flags: 4,
            offset: 0x1100,
            ..statfs
        };
        for valid in [statfs, readlink, access] {
            assert!(valid.parse(b"").is_some());
        }
        let cases: [(Header, fn(&mut Header)); 9] = [
            (statfs, |h| h.handle = 0),
            (statfs, |h| h.output_limit = 128),
            (statfs, |h| h.flags = 1),
            (statfs, |h| h.offset = 1),
            (statfs, |h| h.directory = 9),
            (readlink, |h| h.output_limit = 0),
            (readlink, |h| h.flags = 1),
            (access, |h| h.output_limit = 8),
            (access, |h| h.handle = 0),
        ];
        for (mut header, mutate) in cases {
            mutate(&mut header);
            assert!(header.parse(b"").is_none(), "{header:?}");
        }
        assert!(!WorkspaceOperation::Statfs.permits_exact_repeat(0, 0, STATFS_BYTES as u32));
    }

    #[test]
    fn shared_ranges_validate_offsets_sizes_and_payload_width() {
        let page = IO_CHUNK as u64;
        assert_eq!(
            shared_map_range(page, &1u64.to_le_bytes()),
            Some(IO_CHUNK..IO_CHUNK + 1)
        );
        assert!(shared_map_range(1, &page.to_le_bytes()).is_none());
        assert!(shared_map_range(0, &0u64.to_le_bytes()).is_none());
        assert!(shared_map_range(0, &[0; 7]).is_none());
        assert!(shared_map_range(DISK_WORKSPACE_BYTES as u64, &page.to_le_bytes()).is_none());
        assert!(shared_map_range(u64::MAX - page + 1, &page.to_le_bytes()).is_none());
    }

    #[test]
    fn the_times_of_utimensat_travel_as_a_name() {
        use TimeChange::{At, Keep, Now};
        for times in [
            [Keep, Now],
            [At(0), At(-1)],
            [At(i64::MIN), At(1_798_058_877_123_456_789)],
        ] {
            let name = times_encode(times);
            assert!(name.is_ascii() && !name.contains(&0));
            assert_eq!(times_decode(&name), Some(times));
            assert_eq!(times_decode(&name[1..]), None);
        }
        let mut odd = times_encode([Now, Now]);
        odd[16] = b'1';
        assert_eq!(times_decode(&odd), None);

        assert_eq!(time_change(7, 5), Some(At(7_000_000_005)));
        assert_eq!(time_change(-1, 999_999_999), Some(At(-1)));
        assert_eq!(time_change(i64::MAX, 0), Some(At(i64::MAX)));
        // The seconds beside the two marks say nothing.
        assert_eq!(time_change(i64::MIN, 0x3fff_ffff), Some(Now));
        assert_eq!(time_change(-9, 0x3fff_fffe), Some(Keep));
        for wrong in [-1, 1_000_000_000, i64::MAX] {
            assert_eq!(time_change(0, wrong), None);
        }
    }

    #[test]
    fn chdir_reply_requires_a_token_and_one_canonical_mount_path() {
        assert_eq!(chdir_path(7, b"/tmp/src\0"), Some("/tmp/src"));
        assert_eq!(chdir_path(0, b"/tmp\0"), None);
        for path in [
            b"/tmpfile\0".as_slice(),
            b"/tmp/../etc\0",
            b"/tmp//x\0",
            b"/tmp/x\0x\0",
            b"/tmp/x",
            b"/tmp/\xff\0",
        ] {
            assert_eq!(chdir_path(7, path), None);
        }
    }

    #[test]
    fn chdir_reply_must_name_the_mount_its_token_belongs_to() {
        use crate::vfs_mount::{
            DESCRIPTION_MOUNT_SHIFT, MountRoute, MountRoutes, mount_of_token, mount_root_token,
        };
        let mut routes = MountRoutes::temporary_only();
        routes
            .push(MountRoute::new("/home", 1, 0).unwrap())
            .unwrap();
        let home = (1i64 << DESCRIPTION_MOUNT_SHIFT) | 5;
        assert_eq!(mount_of_token(home as u64), 1);
        assert_eq!(mount_of_token(7), 0);
        assert_eq!(mount_of_token(mount_root_token(1)), 1);
        assert_eq!(mount_of_token(FIFO_DESCRIPTION | home as u64), 0);
        assert_eq!(chdir_path_in(home, b"/home/a\0", &routes), Some("/home/a"));
        assert_eq!(chdir_path_in(7, b"/tmp/a\0", &routes), Some("/tmp/a"));
        // A reply cannot move a directory of one mount under another prefix.
        assert_eq!(chdir_path_in(home, b"/tmp/a\0", &routes), None);
        assert_eq!(chdir_path_in(7, b"/home/a\0", &routes), None);
        assert_eq!(chdir_path_in(home, b"/etc\0", &routes), None);
        // Without the registered route the home path is not a workspace path.
        assert_eq!(
            chdir_path_in(home, b"/home/a\0", &MountRoutes::temporary_only()),
            None
        );
        assert_eq!(canonical_chdir_path(home, b"/home/../a\0"), None);
    }
}
