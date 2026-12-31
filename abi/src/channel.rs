//! Channels (stage U-0, `SYS_EXO_CHANNEL_V1`): two ends, and per direction a
//! bounded byte queue the Kernel holds and a bounded queue of records
//! (stage U-2). A record marks a run of the queued bytes with the Kernel
//! table objects sent with them (0 to `MAX_OBJECTS_V1`) and, if the sender
//! asked, the sender's stamp (its process, uid and gid, which the Kernel
//! takes itself). Each end has the rights `SEND` and `RECV` (a subset that
//! can only narrow), the count of holders (descriptor-table entries, and
//! records that carry it), the threads armed on it (`abi::poll_arm`) and
//! its creator's stamp. The Kernel never sleeps in an operation: what
//! cannot move now answers `WOULD_BLOCK_V1`. Bytes never sit in a page
//! another holder maps, so an end that may only send never reads what
//! other senders queued. A channel carries no Linux meaning: end of file,
//! EPIPE, SIGPIPE, O_NONBLOCK, the atomic size of a pipe write, iovec
//! splitting, MSG_* flags, the control message and credential formats,
//! socket options and the default capacities are the personality's.
//!
//! x0 = operation, x1.. as below. Every operation names an end of the
//! caller's own table (except `OP_CREATE_V1`).
//! - `OP_CREATE_V1`: x1 = capacity of the queue into end 0, x2 = capacity of
//!   the queue into end 1 (0: no bytes go that way), x3 = rights of end 0 |
//!   rights of end 1 << 2 | `CREATE_CLOEXEC_V1` | records << `RECORDS_SHIFT_V1`
//!   (the length of each direction's record queue, at most `MAX_RECORDS_V1`;
//!   0: nothing but plain bytes is sent), x4 = output of the two new numbers
//!   (two i32), x5 = the descriptor flags word of end 0 | that of end 1 << 32
//!   (`create_words_v1`). A capacity is at most `MAX_CAPACITY_V1`. The
//!   Kernel keeps each word in its table without reading it (the
//!   personality's access mode and O_NONBLOCK, which `OP_QUERY_V1` and
//!   fcntl report); only the table's close-on-exec bit (`TABLE_CLOEXEC_V1`)
//!   is the Kernel's, and it comes from `CREATE_CLOEXEC_V1` alone. The
//!   rights, never a word, decide which way an end moves bytes. The
//!   creating thread group is charged the channel and its capacities until
//!   the channel is gone (`GROUP_CHANNELS_V1`, `GROUP_BYTES_V1`: ENOBUFS).
//! - `OP_SEND_V1`: x1 = end, x2 = bytes, x3 = length, x4 = flags
//!   (`SEND_ALL_OR_NOTHING_V1`, `SEND_STAMP_V1`, `SEND_RECORD_V1`,
//!   `SEND_GROUPS_V1`) | the
//!   count of objects << `COUNT_SHIFT_V1`, x5 = the objects: that many i32
//!   numbers of the caller's own table (0 without objects). Returns the
//!   bytes queued for the peer (a prefix: `abi::fifo_bytes::write_prefix`);
//!   `-WOULD_BLOCK_V1` when none fit (or the record queue is full);
//!   `-EPIPE` when no holder keeps a peer that may receive. Objects, a
//!   stamp or `SEND_RECORD_V1` make the queued bytes one record (it may be
//!   empty). With `SEND_GROUPS_V1` a number tagged `OBJECT_TRIPLE_V1`
//!   starts three inseparable numbers. Both following numbers are
//!   untagged. All three count towards the object and room limits.
//! - `OP_RECV_V1`: x1 = end, x2 = buffer, x3 = length, x4 = flags
//!   (`RECV_PEEK_V1`, `RECV_TRUNCATE_V1`, `RECV_CLOEXEC_V1`,
//!   `RECV_GROUPS_V1`) | the room for
//!   objects << `COUNT_SHIFT_V1`, x5 = output `RecvInfoV1` followed by that
//!   many i32 numbers (0: no output, no room). Returns the bytes taken (0
//!   with no `RECV_RECORD_V1` in the output: the queue is empty and no
//!   holder keeps a peer that may send); `-WOULD_BLOCK_V1` when the queue
//!   is empty and such a peer is held. A receive never crosses the boundary
//!   of a record: it takes from one record, or from the plain bytes before
//!   the next one. The first receive of a record gets its objects (new
//!   numbers in the caller's table, as many as there is room for; the rest
//!   are released) and its stamp, as the caller's PID namespace sees it.
//!   A group is delivered only to a receiver using `RECV_GROUPS_V1`,
//!   tagged at its first number. A group that cannot be delivered stops
//!   publication there and sets `RECV_DROPPED_V1`. The receiver gets the
//!   complete prefix. A native pair of companions stays private in the
//!   receiver, subject to its own independent limit. No sender-supplied
//!   tag grants companion status.
//!   `RECV_TRUNCATE_V1` drops what is left of the record after the copy.
//! - `OP_QUERY_V1`: x1 = end, x2 = output `QueryV1`, x3 = `QUERY_BYTES_V1`.
//! - `OP_NARROW_V1`: x1 = end, x2 = the rights the end keeps (a subset).
//!
//! The table of names (stage U-3): an opaque key of at most `MAX_KEY_V1`
//! bytes names an end of a channel and the rights an opening gets. The
//! Kernel only compares keys; a caller with restricted credentials names
//! within its own workspace (the Kernel puts the workspace's identity before
//! its key) or, by `OP_OFFER_V1` alone, its nominated service. The creating
//! thread group is charged each entry and its key (`GROUP_NAMES_V1`,
//! `GROUP_NAME_BYTES_V1`: ENOBUFS).
//! - `OP_PUBLISH_V1`: x1 = end (the owner: the entry lives while a holder
//!   keeps it), x2 = the rights | `PUBLISH_PEER_V1` (the entry names the
//!   owner's peer, else the owner) | `PUBLISH_HOLD_V1` (with the peer: the
//!   entry holds it while it lives) | `PUBLISH_SCOPED_V1`, x3 = key, x4 =
//!   its length. The rights are those the named end has. `-EEXIST` while
//!   the key names an entry.
//! - `OP_OPEN_V1`: x1 = key, x2 = its length, x3 = `OPEN_CLOEXEC_V1` |
//!   `OPEN_PROBE_V1` (no number: only whether the key names an entry, or
//!   with `OPEN_PREFIX_V1` whether a key starts with these bytes, at least
//!   `MIN_PREFIX_V1` of them) |
//!   `OPEN_SCOPED_V1`, x4 =
//!   the descriptor flags word of the new number, x5 = the number it
//!   replaces + 1 (0: the lowest free one). Returns the number of a holder
//!   of the named end; `-ENOENT` for no entry; `-EACCES` when the end now
//!   has a right the entry does not give.
//! - `OP_OFFER_V1`: x1 = key, x2 = its length, x3 = `OfferV1`, x4 =
//!   `OFFER_BYTES_V1`. Makes a two-way channel (charged to the caller), puts
//!   its first end in the caller's table and queues its second end, with
//!   the request's bytes, as one record to the end the entry names, sent
//!   from the entry's end. The first end's creator is the caller; the
//!   second's is the entry's publisher. Returns the first end's number;
//!   `-ENOENT` for no entry; `-EPIPE` when the entry gives no `SEND` or its
//!   receiving end keeps no records; `-WOULD_BLOCK_V1` while its record
//!   queue is full (nothing is made).
//!
//! `PUBLISH_SCOPED_V1` and `OPEN_SCOPED_V1` (stage U-4): the key is in the
//! table of the caller's workspace whatever its credentials (the Kernel puts
//! the workspace's identity before it, as for a caller with restricted
//! credentials); `-EACCES` for a caller with no workspace. A FIFO of a
//! workspace is met this way: its node is the workspace's, and so is its
//! key.
//!
//! A filtered caller (a Linux syscall filter) is admitted only with the
//! chain's judgment of the Linux call the operation stands for (`judged_v1`;
//! with objects, `judged_objects_v1`).

/// Create a channel.
pub const OP_CREATE_V1: u64 = 1;
/// Queue bytes for the peer.
pub const OP_SEND_V1: u64 = 2;
/// Take queued bytes.
pub const OP_RECV_V1: u64 = 3;
/// The end's facts.
pub const OP_QUERY_V1: u64 = 4;
/// Give up rights of the end.
pub const OP_NARROW_V1: u64 = 5;
/// Put an end's rights under a key (stage U-3).
pub const OP_PUBLISH_V1: u64 = 6;
/// A holder of the end a key names.
pub const OP_OPEN_V1: u64 = 7;
/// A two-way channel whose second end is queued to the end a key names.
pub const OP_OFFER_V1: u64 = 8;
/// Service receiver only. The address is reserved by the caller.
/// No rights, flags, offset, PID or address space may be supplied.
/// x1 = held memory number, x2 = base, x3 = byte length.
pub const OP_MAP_RECEIVED_V1: u64 = 9;
/// x1 = base, x2 = bytes, wholly covered by retained shared mappings.
pub const OP_UNMAP_RECEIVED_V1: u64 = 10;
/// x1 = held channel, memory or read-only export number.
pub const OP_RELEASE_RECEIVED_V1: u64 = 11;
pub const LAST_OP_V1: u64 = OP_RELEASE_RECEIVED_V1;

pub const fn service_operation_v1(op: u64) -> bool {
    matches!(
        op,
        OP_MAP_RECEIVED_V1 | OP_UNMAP_RECEIVED_V1 | OP_RELEASE_RECEIVED_V1
    )
}

const fn valid_window(base: u64, len: u64) -> bool {
    base != 0
        && base & (crate::linux_memory::PAGE_BYTES_V1 - 1) == 0
        && len > 0
        && base.checked_add(len).is_some()
}

/// The longest key.
pub const MAX_KEY_V1: usize = 128;
/// `OP_PUBLISH_V1`: the entry names the owner's peer.
pub const PUBLISH_PEER_V1: u64 = 1 << 2;
/// `OP_PUBLISH_V1`: the entry holds the peer it names while it lives.
pub const PUBLISH_HOLD_V1: u64 = 1 << 3;
/// `OP_OPEN_V1`: the new number is close-on-exec.
pub const OPEN_CLOEXEC_V1: u64 = 1;
/// `OP_OPEN_V1`: no number, only whether the key names an entry.
pub const OPEN_PROBE_V1: u64 = 2;
/// `OP_OPEN_V1` with `OPEN_PROBE_V1`: whether a key starts with the bytes.
pub const OPEN_PREFIX_V1: u64 = 4;
/// The fewest bytes `OPEN_PREFIX_V1` takes (EINVAL for fewer): a key's kind
/// and a secret of `KEY_SECRET_BYTES_V1` after it. Whoever asks for a prefix
/// has to know the whole secret already, so the table never helps to find
/// one a piece at a time. The Kernel looks at the length only.
pub const MIN_PREFIX_V1: usize = 1 + KEY_SECRET_BYTES_V1;
/// `OP_OPEN_V1`: the key is in the caller's workspace's table (stage U-4).
pub const OPEN_SCOPED_V1: u64 = 8;
/// `OP_PUBLISH_V1`: the key is in the caller's workspace's table (stage U-4).
pub const PUBLISH_SCOPED_V1: u64 = 1 << 4;
/// Entries one thread group may have published and not yet seen gone.
pub const GROUP_NAMES_V1: usize = 1024;
/// The lengths of their keys, together.
pub const GROUP_NAME_BYTES_V1: u64 = 64 * 1024;
/// The most bytes an offer queues with its end.
pub const MAX_OFFER_BYTES_V1: u64 = 256;

/// `OP_OFFER_V1`'s request.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OfferV1 {
    /// Capacities of the queues into the first (the caller's) and the
    /// second end, each at most `MAX_CAPACITY_V1`.
    pub capacity: [u64; 2],
    /// Length of each direction's record queue, at most `MAX_RECORDS_V1`.
    pub records: u64,
    /// `CREATE_CLOEXEC_V1`: the caller's number is close-on-exec.
    pub flags: u64,
    /// The descriptor flags words of both ends (`create_words_v1`).
    pub words: u64,
    /// The number the first end replaces + 1 (0: the lowest free one).
    pub number: u64,
    /// The bytes queued with the second end, at most `MAX_OFFER_BYTES_V1`.
    pub bytes: u64,
    pub length: u64,
}

pub const OFFER_BYTES_V1: usize = core::mem::size_of::<OfferV1>();

impl OfferV1 {
    /// The shape of a request, before anything is made.
    pub const fn check(&self) -> bool {
        self.capacity[0] <= MAX_CAPACITY_V1
            && self.capacity[1] <= MAX_CAPACITY_V1
            && self.records != 0
            && self.records <= MAX_RECORDS_V1
            && self.flags & !CREATE_CLOEXEC_V1 == 0
            && self.number <= i32::MAX as u64 + 1
            && self.length <= MAX_OFFER_BYTES_V1
            && (self.length == 0 || self.bytes != 0)
    }
}

/// The personalities' convention for a key (the Kernel only compares
/// keys, stage U-3): the kind of name, then its bytes.
/// An AF_UNIX name outside any files mount: its absolute path, no secret,
/// after `KEY_SECRET_BYTES_V1` zeros (`key_v1` puts them there), so that the
/// names below a directory can be asked for by prefix.
pub const KEY_PATH_V1: u8 = 1;
/// An AF_UNIX abstract name: its bytes after the NUL.
pub const KEY_ABSTRACT_V1: u8 = 2;
/// A FIFO's reading and writing ends: the secret of its node, then the side
/// that keeps the entry.
pub const KEY_FIFO_READ_V1: u8 = 3;
pub const KEY_FIFO_WRITE_V1: u8 = 4;
/// An AF_UNIX name a files mount holds: the secret of the socket's node.
pub const KEY_NODE_V1: u8 = 5;
/// Bytes of the secret the server of the files gives a node others meet at.
/// The table asks nobody's leave, so the key itself has to be the leave: the
/// server tells the secret only to a program it lets open, bind or connect,
/// and a node's number, which anyone can see or guess, reaches nothing.
pub const KEY_SECRET_BYTES_V1: usize = 16;

/// The key of `kind` and `name` in `out`, and its length; `None` when it
/// does not fit.
pub fn key_v1(kind: u8, name: &[u8], out: &mut [u8; MAX_KEY_V1]) -> Option<usize> {
    let at = if kind == KEY_PATH_V1 {
        MIN_PREFIX_V1
    } else {
        1
    };
    let length = name.len().checked_add(at).filter(|n| *n <= MAX_KEY_V1)?;
    out[0] = kind;
    out[1..at].fill(0);
    out[at..length].copy_from_slice(name);
    Some(length)
}

/// The personalities' convention for the bytes an offer queues and a named
/// datagram's record starts with (stage U-3): the sender's bound name, a
/// length byte then the `sun_path` bytes (0: unnamed).
pub const MAX_NAME_V1: usize = 108;

/// `name` framed in `out`; the framed length.
pub fn name_frame_v1(name: &[u8], out: &mut [u8]) -> Option<usize> {
    let length = name.len().min(MAX_NAME_V1);
    let total = length + 1;
    let room = out.get_mut(..total)?;
    room[0] = length as u8;
    room[1..].copy_from_slice(&name[..length]);
    Some(total)
}

/// The name framed at the start of `bytes`, and the bytes after it.
pub fn name_unframe_v1(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&length, rest) = bytes.split_first()?;
    let length = usize::from(length);
    (length <= MAX_NAME_V1 && rest.len() >= length).then(|| rest.split_at(length))
}

/// The end may queue bytes for its peer.
pub const RIGHT_SEND_V1: u64 = 1;
/// The end may take the bytes queued for it.
pub const RIGHT_RECV_V1: u64 = 2;
pub const RIGHTS_V1: u64 = RIGHT_SEND_V1 | RIGHT_RECV_V1;
/// `OP_CREATE_V1`: both new numbers are close-on-exec.
pub const CREATE_CLOEXEC_V1: u64 = 1 << 4;
/// `OP_CREATE_V1`'s x3: where the length of the record queues starts.
pub const RECORDS_SHIFT_V1: u32 = 8;
/// The longest record queue of one direction.
pub const MAX_RECORDS_V1: u64 = 256;
/// Objects one record carries at most (Linux's `SCM_MAX_FD`).
pub const MAX_OBJECTS_V1: u64 = 253;
/// `OP_SEND_V1`'s and `OP_RECV_V1`'s x4: where the count of objects (the
/// room for them) starts.
pub const COUNT_SHIFT_V1: u32 = 16;
/// Channels one thread group may have created and not yet seen gone.
pub const GROUP_CHANNELS_V1: usize = 2048;
/// The capacities of those channels, together.
pub const GROUP_BYTES_V1: u64 = 1 << 30;
/// The bit of a descriptor flags word that is the table's close-on-exec
/// mark; `OP_CREATE_V1` clears it in the words it is given.
pub const TABLE_CLOEXEC_V1: u32 = 0x8_0000;

/// The personalities' convention for an end's flags word (the Kernel never
/// reads it, stage U-2): the AF_UNIX socket type of the end, or none for a
/// pipe's end. A personality that receives or inherits an end learns its
/// kind from the word `OP_QUERY_V1` returns.
pub const WORD_TYPE_SHIFT_V1: u32 = 28;
pub const WORD_TYPE_MASK_V1: u32 = 3 << WORD_TYPE_SHIFT_V1;
pub const WORD_STREAM_V1: u32 = 1 << WORD_TYPE_SHIFT_V1;
pub const WORD_SEQPACKET_V1: u32 = 2 << WORD_TYPE_SHIFT_V1;
pub const WORD_DGRAM_V1: u32 = 3 << WORD_TYPE_SHIFT_V1;
/// The same convention (stage U-3): an AF_UNIX socket not connected yet
/// (an end with no right), and a listener's receiving end.
pub const WORD_UNCONNECTED_V1: u32 = 1 << 30;
pub const WORD_LISTENING_V1: u32 = 1 << 31;
pub const WORD_STATE_MASK_V1: u32 = WORD_UNCONNECTED_V1 | WORD_LISTENING_V1;
/// The same convention (stage U-4): a datagram socket's bound receiving end
/// (both state bits). Its name's key names its peer, which only sends: a
/// sender opens it and queues one record, the sender's framed name
/// (`name_frame_v1`) and the message.
pub const WORD_BOUND_V1: u32 = WORD_STATE_MASK_V1;

/// `OP_CREATE_V1`'s x5: the flags words of both ends.
pub const fn create_words_v1(first: u32, second: u32) -> u64 {
    first as u64 | (second as u64) << 32
}

/// The flags word `OP_CREATE_V1` keeps for end `end` (0 or 1) of its x5,
/// without the close-on-exec bit.
pub const fn create_word_v1(x5: u64, end: usize) -> u32 {
    (x5 >> (32 * (end & 1))) as u32 & !TABLE_CLOEXEC_V1
}
/// `OP_SEND_V1`: queue all the bytes or none.
pub const SEND_ALL_OR_NOTHING_V1: u64 = 1;
/// `OP_SEND_V1`: the Kernel stamps the record with the sender.
pub const SEND_STAMP_V1: u64 = 2;
/// `OP_SEND_V1`: the bytes are one record even without objects or stamp.
pub const SEND_RECORD_V1: u64 = 4;
/// `OP_SEND_V1`: accept `OBJECT_TRIPLE_V1` tags in the object array.
pub const SEND_GROUPS_V1: u64 = 8;
const SEND_FLAGS_V1: u64 = SEND_ALL_OR_NOTHING_V1 | SEND_STAMP_V1 | SEND_RECORD_V1 | SEND_GROUPS_V1;
/// `OP_RECV_V1`: copy without taking (received objects are copies).
pub const RECV_PEEK_V1: u64 = 1;
/// `OP_RECV_V1`: drop the rest of the record after the copy.
pub const RECV_TRUNCATE_V1: u64 = 2;
/// `OP_RECV_V1`: the received numbers are close-on-exec.
pub const RECV_CLOEXEC_V1: u64 = 4;
/// `OP_RECV_V1`: accept and report complete groups, including their tags.
pub const RECV_GROUPS_V1: u64 = 8;
const RECV_FLAGS_V1: u64 = RECV_PEEK_V1 | RECV_TRUNCATE_V1 | RECV_CLOEXEC_V1 | RECV_GROUPS_V1;

/// Bit on the first number of a group. All numbers are nonnegative once
/// this bit is removed. The two following numbers have no tag.
pub const OBJECT_TRIPLE_V1: i32 = i32::MIN;

/// One element of an array of object numbers, after decoding its tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectNumbersV1 {
    Single(i32),
    Triple([i32; 3]),
}

/// Decode exactly one element before any number in it is looked up.
/// Leaves the input unchanged on failure. As for `check_v1`, errors
/// are positive errno values.
pub fn take_object_v1(input: &mut &[u8], grouped: bool) -> Result<ObjectNumbersV1, isize> {
    use crate::errno::{EBADF, EINVAL};

    let word = |bytes: &[u8]| i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let first = word(input.get(..4).ok_or(EINVAL)?);
    if first >= 0 {
        *input = &input[4..];
        return Ok(ObjectNumbersV1::Single(first));
    }
    if !grouped {
        return Err(EBADF);
    }
    let second = word(input.get(4..8).ok_or(EINVAL)?);
    let third = word(input.get(8..12).ok_or(EINVAL)?);
    if second < 0 || third < 0 {
        return Err(EBADF);
    }
    *input = &input[12..];
    Ok(ObjectNumbersV1::Triple([
        first & !OBJECT_TRIPLE_V1,
        second,
        third,
    ]))
}

/// `OP_RECV_V1`'s output, followed by `objects` i32 numbers.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecvInfoV1 {
    /// The whole length of the record the receive took from; 0 for plain
    /// bytes.
    pub record: u64,
    /// `RECV_RECORD_V1` | `RECV_STAMPED_V1` | `RECV_DROPPED_V1`.
    pub flags: u32,
    /// Numbers written after this header.
    pub objects: u32,
    /// The sender's stamp (with `RECV_STAMPED_V1`): its process as the
    /// receiver's PID namespace sees it (0: not visible), uid, gid.
    pub pid: u32,
    pub uid: u32,
    pub gid: u32,
    pub pad: u32,
}

pub const RECV_INFO_BYTES_V1: usize = core::mem::size_of::<RecvInfoV1>();
/// The receive took from a record (it may be empty).
pub const RECV_RECORD_V1: u32 = 1;
/// The record has a stamp.
pub const RECV_STAMPED_V1: u32 = 2;
/// Objects of the record were released for lack of room.
pub const RECV_DROPPED_V1: u32 = 4;

/// x4's flags and count of a send or receive.
pub const fn count_v1(x4: u64) -> u64 {
    x4 >> COUNT_SHIFT_V1
}
/// Largest queue a channel may have in one direction.
pub const MAX_CAPACITY_V1: u64 = 1 << 20;

/// `OP_QUERY_V1`'s answer for one end.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryV1 {
    /// Bytes queued for this end.
    pub queued: u64,
    /// Room in the queue into the peer.
    pub room: u64,
    /// This end's rights.
    pub rights: u64,
    /// `PEER_SENDS_V1` | `PEER_RECEIVES_V1`: a table holds the peer and it
    /// keeps that right.
    pub peer: u64,
    /// The descriptor's flags word, which the Kernel keeps without reading
    /// it (the personality's O_NONBLOCK and the like).
    pub flags: u64,
    /// The most bytes the next receive takes: up to the next record
    /// boundary (stage U-2).
    pub next: u64,
    /// The peer end's creator, as the caller's PID namespace sees it (0:
    /// not visible), its effective uid and gid at the creation.
    pub peer_pid: u32,
    pub peer_uid: u32,
    pub peer_gid: u32,
    /// `RECV_RECORD_V1` when the next receive takes from a record.
    pub next_flags: u32,
}

pub const QUERY_BYTES_V1: usize = core::mem::size_of::<QueryV1>();
pub const PEER_SENDS_V1: u64 = 1;
pub const PEER_RECEIVES_V1: u64 = 2;
/// A holder keeps the peer end (whatever its rights).
pub const PEER_HELD_V1: u64 = 4;

/// The shape of a request, before any descriptor is looked up.
pub const fn check_v1(x: &[u64; 6]) -> Result<(), isize> {
    let ok = match x[0] {
        OP_CREATE_V1 => {
            x[1] <= MAX_CAPACITY_V1
                && x[2] <= MAX_CAPACITY_V1
                && x[3] >> RECORDS_SHIFT_V1 <= MAX_RECORDS_V1
                && x[3]
                    & ((1 << RECORDS_SHIFT_V1) - 1)
                    & !(RIGHTS_V1 | RIGHTS_V1 << 2 | CREATE_CLOEXEC_V1)
                    == 0
        }
        OP_SEND_V1 => {
            x[4] & ((1 << COUNT_SHIFT_V1) - 1) & !SEND_FLAGS_V1 == 0
                && (x[4] & SEND_GROUPS_V1 == 0 || count_v1(x[4]) >= 3)
                && count_v1(x[4]) <= MAX_OBJECTS_V1
                && (count_v1(x[4]) == 0) == (x[5] == 0)
        }
        OP_RECV_V1 => {
            x[4] & ((1 << COUNT_SHIFT_V1) - 1) & !RECV_FLAGS_V1 == 0
                && (x[4] & RECV_GROUPS_V1 == 0 || count_v1(x[4]) != 0)
                && count_v1(x[4]) <= MAX_OBJECTS_V1
                && (x[5] != 0 || count_v1(x[4]) == 0)
        }
        OP_QUERY_V1 => x[3] == QUERY_BYTES_V1 as u64 && x[4] == 0 && x[5] == 0,
        OP_NARROW_V1 => x[2] & !RIGHTS_V1 == 0 && x[3] == 0 && x[4] == 0 && x[5] == 0,
        OP_PUBLISH_V1 => {
            x[2] & !(RIGHTS_V1 | PUBLISH_PEER_V1 | PUBLISH_HOLD_V1 | PUBLISH_SCOPED_V1) == 0
                // Only a peer is held: an owner never keeps itself.
                && (x[2] & PUBLISH_HOLD_V1 == 0 || x[2] & PUBLISH_PEER_V1 != 0)
                && key_length_v1(x[4])
                && x[5] == 0
        }
        OP_OPEN_V1 => {
            key_length_v1(x[2])
                && x[3] & !(OPEN_CLOEXEC_V1 | OPEN_PROBE_V1 | OPEN_PREFIX_V1 | OPEN_SCOPED_V1) == 0
                && (x[3] & OPEN_PREFIX_V1 == 0
                    || x[3] & OPEN_PROBE_V1 != 0 && x[2] >= MIN_PREFIX_V1 as u64)
                && x[4] >> 32 == 0
                && x[5] <= i32::MAX as u64 + 1
        }
        OP_MAP_RECEIVED_V1 => {
            x[1] <= i32::MAX as u64 && valid_window(x[2], x[3]) && x[4] | x[5] == 0
        }
        OP_UNMAP_RECEIVED_V1 => valid_window(x[1], x[2]) && x[3] | x[4] | x[5] == 0,
        OP_RELEASE_RECEIVED_V1 => x[1] <= i32::MAX as u64 && x[2] | x[3] | x[4] | x[5] == 0,
        OP_OFFER_V1 => key_length_v1(x[2]) && x[4] == OFFER_BYTES_V1 as u64 && x[5] == 0,
        _ => false,
    };
    if ok { Ok(()) } else { Err(22) }
}

const fn key_length_v1(length: u64) -> bool {
    length != 0 && length <= MAX_KEY_V1 as u64
}

/// The Linux calls (AArch64 numbers) a filtered caller's operation may
/// stand for: the Kernel admits the operation on its judgment of one of
/// them for the same descriptor (`x0`), within the same redirected call.
/// Creation stands for pipe2, socketpair, socket, listen (the listener,
/// stage U-3), openat (a FIFO's first opener, stage U-4) and bind (a
/// datagram socket's receiving channel, stage U-4); a send for
/// write, writev, sendto, sendmsg and sendmmsg; a receive for read, readv,
/// recvfrom and recvmsg, and accept and accept4 (stage U-3); a query and a
/// narrowing for the calls that ask or shut an end (fstat, ioctl, fcntl,
/// getsockopt, setsockopt, getsockname, getpeername, shutdown, poll and the
/// transfers, and bind, listen, connect, accept and accept4, which ask their
/// socket's word, and openat, which asks a FIFO's other side). A
/// publication stands for bind, listen and openat (a FIFO's ends); an
/// opening and an offer for connect, openat (a FIFO), sendto and sendmsg (a
/// named datagram). openat's x0 names a directory, never the end: its
/// query and publication are admitted only on a ticket for the same end.
pub const fn judged_v1(op: u64) -> &'static [u32] {
    match op {
        OP_CREATE_V1 => &[59, 199, 198, 201, 56, 200],
        OP_SEND_V1 => &[64, 66, 206, 211, 269],
        OP_RECV_V1 => &[63, 65, 207, 212, 202, 242],
        OP_QUERY_V1 => &[
            80, 29, 25, 209, 208, 204, 205, 210, 63, 64, 65, 66, 206, 207, 211, 212, 269, 200, 201,
            202, 203, 242, 56,
        ],
        OP_NARROW_V1 => &[210],
        OP_PUBLISH_V1 => &[200, 201, 56],
        OP_OPEN_V1 | OP_OFFER_V1 => &[203, 56, 206, 211],
        _ => &[],
    }
}

/// The Linux calls a filtered caller's send with objects, or receive with
/// room for them, may stand for (stage U-2): only sendmsg and sendmmsg
/// carry descriptors, only recvmsg, accept and accept4 take them.
pub const fn judged_objects_v1(op: u64) -> &'static [u32] {
    match op {
        OP_SEND_V1 => &[211, 269],
        OP_RECV_V1 => &[212, 202, 242],
        _ => &[],
    }
}

/// Required ticket and descriptor for a shape-checked request. Only
/// sendmsg/sendmmsg and recvmsg/accept/accept4 may transfer objects.
/// A service operation has no Linux ticket, including release.
pub const fn judgment_v1(a: &[u64; 6]) -> (&'static [u32], Option<u64>) {
    let fd = match a[0] {
        OP_CREATE_V1 | OP_OPEN_V1 | OP_OFFER_V1 => None,
        _ => Some(a[1]),
    };
    let calls = if matches!(a[0], OP_SEND_V1 | OP_RECV_V1) && count_v1(a[4]) != 0 {
        judged_objects_v1(a[0])
    } else {
        judged_v1(a[0])
    };
    (calls, fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_custody_selects_the_narrow_ticket() {
        for op in OP_CREATE_V1..=LAST_OP_V1 {
            let mut args = [op, 9, 0, 0, 0, 0];
            let fd = (!matches!(op, OP_CREATE_V1 | OP_OPEN_V1 | OP_OFFER_V1)).then_some(9);
            assert_eq!(judgment_v1(&args), (judged_v1(op), fd));
            args[4] = u64::MAX;
            let calls = if matches!(op, OP_SEND_V1 | OP_RECV_V1) {
                judged_objects_v1(op)
            } else {
                judged_v1(op)
            };
            assert_eq!(judgment_v1(&args), (calls, fd));
        }
        assert!(
            judgment_v1(&[OP_RELEASE_RECEIVED_V1, 9, 0, 0, 0, 0])
                .0
                .is_empty()
        );
    }

    #[test]
    fn requests_are_shaped_before_any_lookup() {
        assert_eq!(
            check_v1(&[OP_CREATE_V1, 65536, 0, 2 | 1 << 2, 0x1000, 0]),
            Ok(())
        );
        assert_eq!(
            check_v1(&[OP_CREATE_V1, MAX_CAPACITY_V1 + 1, 0, 0, 0, 0]),
            Err(22)
        );
        assert_eq!(check_v1(&[OP_CREATE_V1, 1, 1, 1 << 6, 0, 0]), Err(22));
        // Any flags words: the Kernel keeps them unread, less its own bit.
        let words = create_words_v1(0x800, 0x801 | TABLE_CLOEXEC_V1);
        assert_eq!(check_v1(&[OP_CREATE_V1, 1, 0, 2, 0, words]), Ok(()));
        assert_eq!(create_word_v1(words, 0), 0x800);
        assert_eq!(create_word_v1(words, 1), 0x801);
        assert_eq!(check_v1(&[OP_SEND_V1, 3, 0, 0, 8, 0]), Err(22));
        assert_eq!(check_v1(&[OP_RECV_V1, 3, 0, 0, RECV_PEEK_V1, 0]), Ok(()));
        assert_eq!(check_v1(&[OP_QUERY_V1, 3, 0, 8, 0, 0]), Err(22));
        assert_eq!(check_v1(&[OP_NARROW_V1, 3, 4, 0, 0, 0]), Err(22));
        assert_eq!(check_v1(&[9, 0, 0, 0, 0, 0]), Err(22));
        assert_eq!(QUERY_BYTES_V1, 64);
        assert_eq!(RECV_INFO_BYTES_V1, 32);
    }

    #[test]
    fn group_tags_are_opt_in_and_never_cover_partial_or_nested_groups() {
        let frame = |op: u64, count: u64| [op, 3, 0, 0, 8 | count << COUNT_SHIFT_V1, 0x1000];
        for n in 0..=2 {
            assert_eq!(check_v1(&frame(OP_SEND_V1, n)), Err(22));
        }
        assert_eq!(check_v1(&frame(OP_RECV_V1, 0)), Err(22));
        for (op, count) in [(OP_SEND_V1, 3), (OP_RECV_V1, 1), (OP_RECV_V1, 3)] {
            let args = frame(op, count);
            assert_eq!(check_v1(&args), Ok(()));
            assert_eq!(judgment_v1(&args), (judged_objects_v1(op), Some(3)));
        }
        let mut raw = [0u8; 20];
        for (chunk, word) in raw.chunks_exact_mut(4).zip([4, OBJECT_TRIPLE_V1, 7, 9, 5]) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        let mut data = raw.as_slice();
        assert_eq!(
            take_object_v1(&mut data, true),
            Ok(ObjectNumbersV1::Single(4))
        );
        let start = data;
        assert_eq!(take_object_v1(&mut data, false), Err(crate::errno::EBADF));
        assert_eq!(data, start);
        for len in 0..12 {
            let mut short = &start[..len];
            assert_eq!(take_object_v1(&mut short, true), Err(crate::errno::EINVAL));
            assert_eq!(short, &start[..len]);
        }
        assert_eq!(
            take_object_v1(&mut data, true),
            Ok(ObjectNumbersV1::Triple([0, 7, 9]))
        );
        assert_eq!(
            take_object_v1(&mut data, true),
            Ok(ObjectNumbersV1::Single(5))
        );
        assert!(data.is_empty());
        for i in [11, 15] {
            let mut invalid = raw;
            invalid[i] |= 0x80;
            let mut data = &invalid[4..];
            assert_eq!(take_object_v1(&mut data, true), Err(crate::errno::EBADF));
            assert_eq!(data, &invalid[4..]);
        }
    }

    #[test]
    fn records_and_objects_are_bounded_before_any_lookup() {
        // A record queue of at most 256 per direction.
        let records = |n: u64| n << RECORDS_SHIFT_V1 | 3 | 3 << 2;
        assert_eq!(check_v1(&[OP_CREATE_V1, 1, 1, records(256), 0, 0]), Ok(()));
        assert_eq!(check_v1(&[OP_CREATE_V1, 1, 1, records(257), 0, 0]), Err(22));
        // At most 253 objects, named by an address exactly when there are any.
        let send = |flags: u64, count: u64, at: u64| {
            [OP_SEND_V1, 3, 0, 0, flags | count << COUNT_SHIFT_V1, at]
        };
        assert_eq!(
            check_v1(&send(SEND_STAMP_V1 | SEND_RECORD_V1, 253, 0x1000)),
            Ok(())
        );
        assert_eq!(check_v1(&send(0, 254, 0x1000)), Err(22));
        assert_eq!(check_v1(&send(0, 1, 0)), Err(22));
        assert_eq!(check_v1(&send(0, 0, 0x1000)), Err(22));
        // Room for objects needs the output.
        let recv = |count: u64, at: u64| {
            [
                OP_RECV_V1,
                3,
                0,
                0,
                RECV_TRUNCATE_V1 | count << COUNT_SHIFT_V1,
                at,
            ]
        };
        assert_eq!(check_v1(&recv(253, 0x1000)), Ok(()));
        assert_eq!(check_v1(&recv(0, 0x1000)), Ok(()));
        assert_eq!(check_v1(&recv(1, 0)), Err(22));
        assert_eq!(check_v1(&recv(254, 0x1000)), Err(22));
    }

    #[test]
    fn a_filtered_operation_stands_only_for_its_own_linux_calls() {
        assert_eq!(judged_v1(OP_SEND_V1), &[64, 66, 206, 211, 269]);
        assert_eq!(judged_v1(OP_RECV_V1), &[63, 65, 207, 212, 202, 242]);
        assert!(!judged_v1(OP_SEND_V1).contains(&63));
        assert!(!judged_v1(OP_RECV_V1).contains(&64));
        assert!(judged_v1(0).is_empty());
        // Descriptors move only with sendmsg and sendmmsg, and are taken
        // only by recvmsg, accept and accept4.
        assert_eq!(judged_objects_v1(OP_SEND_V1), &[211, 269]);
        assert_eq!(judged_objects_v1(OP_RECV_V1), &[212, 202, 242]);
        assert!(judged_objects_v1(OP_CREATE_V1).is_empty());
        // A name is published by bind and listen only; an end is reached by
        // name by connect, a FIFO's openat and a named datagram's send.
        assert_eq!(judged_v1(OP_PUBLISH_V1), &[200, 201, 56]);
        // A filtered caller's bind, listen, connect and accept ask their
        // socket's word, and listen makes its listener (stage U-3).
        for call in [200, 201, 202, 203, 242] {
            assert!(judged_v1(OP_QUERY_V1).contains(&call), "{call}");
        }
        assert!(judged_v1(OP_CREATE_V1).contains(&201));
        // A FIFO's openat makes, asks, publishes and opens its ends (U-4).
        for op in [OP_CREATE_V1, OP_QUERY_V1, OP_PUBLISH_V1, OP_OPEN_V1] {
            assert!(judged_v1(op).contains(&56), "{op}");
        }
        assert!(!judged_v1(OP_SEND_V1).contains(&56));
        assert!(!judged_v1(OP_RECV_V1).contains(&56));
        assert_eq!(judged_v1(OP_OPEN_V1), &[203, 56, 206, 211]);
        assert_eq!(judged_v1(OP_OFFER_V1), judged_v1(OP_OPEN_V1));
        assert!(!judged_v1(OP_PUBLISH_V1).contains(&203));
        assert!(!judged_v1(OP_OFFER_V1).contains(&200));
        assert!(judged_objects_v1(OP_OFFER_V1).is_empty());
        assert_eq!(LAST_OP_V1, OP_RELEASE_RECEIVED_V1);
    }

    #[test]
    fn received_windows_cannot_select_an_owner_or_more_rights() {
        for (words, used) in [
            ([OP_MAP_RECEIVED_V1, 8, 4096, 19, 0, 0], 4),
            ([OP_UNMAP_RECEIVED_V1, 4096, 19, 0, 0, 0], 3),
            ([OP_RELEASE_RECEIVED_V1, 8, 0, 0, 0, 0], 2),
        ] {
            assert_eq!(check_v1(&words), Ok(()));
            assert!(service_operation_v1(words[0]));
            assert!(judged_v1(words[0]).is_empty());
            assert!(!crate::native_scope::native_scope_admits_confined_call_v1(
                crate::native_scope::NATIVE_CLASS_ALL_V1,
                crate::syscall::SYS_EXO_CHANNEL_V1,
                &words
            ));
            for i in used..6 {
                let mut bad = words;
                bad[i] = 1;
                assert_eq!(check_v1(&bad), Err(22));
            }
        }
        for (start, len) in [(0, 1), (1, 1), (4096, 0), (4096, u64::MAX)] {
            assert_eq!(
                check_v1(&[OP_MAP_RECEIVED_V1, 8, start, len, 0, 0]),
                Err(22)
            );
            assert_eq!(
                check_v1(&[OP_UNMAP_RECEIVED_V1, start, len, 0, 0, 0]),
                Err(22)
            );
        }
        for fd in [1 << 31, 1 << 32, u64::MAX] {
            assert_eq!(check_v1(&[OP_RELEASE_RECEIVED_V1, fd, 0, 0, 0, 0]), Err(22));
            assert_eq!(check_v1(&[OP_MAP_RECEIVED_V1, fd, 4096, 1, 0, 0]), Err(22));
        }
    }

    #[test]
    fn names_are_shaped_before_any_lookup() {
        let key = |length: u64| [OP_OPEN_V1, 0x1000, length, 0, 0, 0];
        assert_eq!(check_v1(&key(1)), Ok(()));
        assert_eq!(check_v1(&key(MAX_KEY_V1 as u64)), Ok(()));
        assert_eq!(check_v1(&key(0)), Err(22));
        assert_eq!(check_v1(&key(MAX_KEY_V1 as u64 + 1)), Err(22));
        assert_eq!(check_v1(&[OP_OPEN_V1, 1, 1, 32, 0, 0]), Err(22));
        // A prefix is only probed, and only with a whole secret in it.
        let prefix = |length: usize, x3| [OP_OPEN_V1, 1, length as u64, x3, 0, 0];
        let asked = OPEN_PREFIX_V1 | OPEN_PROBE_V1;
        assert_eq!(check_v1(&prefix(MIN_PREFIX_V1, OPEN_PREFIX_V1)), Err(22));
        assert_eq!(check_v1(&prefix(MIN_PREFIX_V1, asked)), Ok(()));
        for scoped in [0, OPEN_SCOPED_V1] {
            assert_eq!(
                check_v1(&prefix(MIN_PREFIX_V1 - 1, asked | scoped)),
                Err(22)
            );
        }
        assert_eq!(check_v1(&prefix(1, OPEN_PROBE_V1)), Ok(()));
        // The socket's state bits lie outside the type and the table's bit.
        assert_eq!(
            WORD_STATE_MASK_V1 & (WORD_TYPE_MASK_V1 | TABLE_CLOEXEC_V1),
            0
        );
        assert_eq!(check_v1(&[OP_OPEN_V1, 1, 1, 0, 1 << 32, 0]), Err(22));
        // A publication: the rights, the peer and its hold only.
        let publish = |x2: u64| [OP_PUBLISH_V1, 3, x2, 0x1000, 8, 0];
        assert_eq!(
            check_v1(&publish(RIGHT_SEND_V1 | PUBLISH_PEER_V1 | PUBLISH_HOLD_V1)),
            Ok(())
        );
        assert_eq!(check_v1(&publish(0)), Ok(()));
        assert_eq!(check_v1(&publish(RIGHT_RECV_V1 | PUBLISH_HOLD_V1)), Err(22));
        assert_eq!(check_v1(&publish(1 << 5)), Err(22));
        // The workspace's own table, for a publication and an opening.
        assert_eq!(
            check_v1(&publish(
                RIGHT_SEND_V1 | PUBLISH_PEER_V1 | PUBLISH_SCOPED_V1
            )),
            Ok(())
        );
        assert_eq!(check_v1(&[OP_OPEN_V1, 1, 1, OPEN_SCOPED_V1, 0, 0]), Ok(()));
        assert_eq!(check_v1(&[OP_OPEN_V1, 1, 1, 16, 0, 0]), Err(22));
        assert_eq!(check_v1(&[OP_OFFER_V1, 0x1000, 8, 0x2000, 8, 0]), Err(22));
        assert_eq!(
            check_v1(&[OP_OFFER_V1, 0x1000, 8, 0x2000, OFFER_BYTES_V1 as u64, 0]),
            Ok(())
        );
        let mut offer = OfferV1 {
            capacity: [1 << 18, 1 << 18],
            records: 64,
            ..OfferV1::default()
        };
        assert!(offer.check());
        offer.records = 0;
        assert!(!offer.check());
        offer.records = 64;
        offer.length = MAX_OFFER_BYTES_V1 + 1;
        assert!(!offer.check());
        offer.length = 4;
        assert!(!offer.check(), "bytes need an address");
        offer.bytes = 0x1000;
        assert!(offer.check());
        offer.capacity[1] = MAX_CAPACITY_V1 + 1;
        assert!(!offer.check());
        assert_eq!(OFFER_BYTES_V1, 64);
    }

    #[test]
    fn keys_and_names_are_the_personalities_bytes() {
        let mut out = [0u8; MAX_KEY_V1];
        // The shortest directory can be asked for by prefix.
        assert_eq!(key_v1(KEY_PATH_V1, b"/", &mut out), Some(MIN_PREFIX_V1 + 1));
        assert_eq!(key_v1(KEY_PATH_V1, b"/run/user/0/bus", &mut out), Some(32));
        assert_eq!(
            &out[..32],
            b"\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0/run/user/0/bus"
        );
        assert_eq!(key_v1(KEY_ABSTRACT_V1, &[0; 127], &mut out), Some(128));
        assert_eq!(key_v1(KEY_ABSTRACT_V1, &[0; 128], &mut out), None);
        let mut frame = [0u8; 1 + MAX_NAME_V1 + 4];
        let n = name_frame_v1(b"/tmp/s", &mut frame).unwrap();
        frame[n..n + 4].copy_from_slice(b"data");
        assert_eq!(
            name_unframe_v1(&frame[..n + 4]),
            Some((&b"/tmp/s"[..], &b"data"[..]))
        );
        assert_eq!(name_unframe_v1(&[0]), Some((&b""[..], &b""[..])));
        assert_eq!(name_unframe_v1(&[3, b'a']), None);
        assert_eq!(name_unframe_v1(&[]), None);
    }
}
