//! inotify as a program's libOS (`image/inotify.rs`) and LinuxCompat
//! (`linux_compat/src/server/watch.rs`, which includes this file) agree on it.
//!
//! LinuxCompat runs every change of a file that programs share, so it is the
//! one that knows of each, whoever made it: it keeps the watches and sends
//! what happened. An inotify number is one end of a channel of the Kernel
//! whose other end LinuxCompat holds. Each record in it is one `struct
//! inotify_event`, so the Kernel's channel already is the queue, the waiting,
//! the poll and the sharing by dup, fork, exec and SCM_RIGHTS.
//!
//! The three calls are name requests (`abi::compat_connection`) that link to
//! the name [`NAME`], which no file can have: the names a libOS sends for
//! files do not start with `/`. `other_directory` is what is asked
//! ([`asked`]) and `mode` a random number:
//! - `INIT`: the first name is the key of a channel end of the program's that
//!   takes one record; LinuxCompat offers the inotify's end there with the
//!   number's bytes. `flags`: the end's `O_NONBLOCK`.
//! - `ADD`: `directory` is the open file to watch, or the first name its
//!   absolute name when only the boot archive has it. `flags`: the mask.
//! - `REMOVE`: `flags` is the watch.
//!
//! Whoever asks for the last two has sent the number through the inotify
//! before, which only a holder of it can do.
//!
//! What Linux does and this does not: the events of opening and reading (see
//! [`EVENTS`]), a watch on a link itself, a socket or a device, and what
//! appears in `/proc`, `/sys`, `/dev` and the read-only package store, whose
//! watches stay silent. `IN_CLOSE_WRITE` follows a close by some milliseconds:
//! LinuxCompat hears of it from the Kernel on its next round.
#![allow(dead_code)]

pub const NAME: &[u8] = b"/inotify";
pub const INIT: u64 = 1;
pub const ADD: u64 = 2;
pub const REMOVE: u64 = 3;

/// `what` of the inotify in `slot`.
pub const fn asked(what: u64, slot: usize) -> u64 {
    what | (slot as u64) << 8
}

/// What is asked, and of which slot.
pub const fn ask_of(word: u64) -> (u64, usize) {
    (word & 0xff, (word >> 8) as usize)
}

/// Inotifies at one time, as many as Linux lets one user have.
pub const SLOTS: usize = 128;
/// The mark of an inotify in its end's flags word, and its slot. The Kernel
/// keeps the word without reading it (`abi::channel::WORD_TYPE_SHIFT_V1`).
const WORD_WATCH: u32 = 1 << 27;
const SLOT_SHIFT: u32 = 20;
pub const WORD_MASK: u32 = WORD_WATCH | (SLOTS as u32 - 1) << SLOT_SHIFT;

pub const fn word(slot: usize) -> u32 {
    WORD_WATCH | (slot as u32) << SLOT_SHIFT & WORD_MASK
}

/// The slot of the inotify whose flags word this is.
pub const fn slot_of(word: u32) -> Option<usize> {
    if word & WORD_WATCH == 0 {
        return None;
    }
    Some(((word & WORD_MASK & !WORD_WATCH) >> SLOT_SHIFT) as usize)
}

/// The kind of the key of an end that waits for its inotify
/// (`abi::channel::key_v1`), and the length of the whole key: random bytes,
/// none of them zero.
pub const KEY: u8 = 6;
pub const KEY_BYTES: usize = 25;

pub const IN_MODIFY: u32 = 0x2;
pub const IN_ATTRIB: u32 = 0x4;
pub const IN_CLOSE_WRITE: u32 = 0x8;
pub const IN_MOVED_FROM: u32 = 0x40;
pub const IN_MOVED_TO: u32 = 0x80;
pub const IN_CREATE: u32 = 0x100;
pub const IN_DELETE: u32 = 0x200;
pub const IN_DELETE_SELF: u32 = 0x400;
pub const IN_MOVE_SELF: u32 = 0x800;
pub const IN_Q_OVERFLOW: u32 = 0x4000;
pub const IN_IGNORED: u32 = 0x8000;
pub const IN_ONLYDIR: u32 = 0x0100_0000;
pub const IN_DONT_FOLLOW: u32 = 0x0200_0000;
pub const IN_EXCL_UNLINK: u32 = 0x0400_0000;
pub const IN_MASK_CREATE: u32 = 0x1000_0000;
pub const IN_MASK_ADD: u32 = 0x2000_0000;
pub const IN_ISDIR: u32 = 0x4000_0000;
pub const IN_ONESHOT: u32 = 0x8000_0000;
/// The events that arrive. Opening, reading and closing what was only read
/// change nothing and are told to no one: `IN_ACCESS`, `IN_OPEN` and
/// `IN_CLOSE_NOWRITE` never come.
pub const EVENTS: u32 = IN_MODIFY
    | IN_ATTRIB
    | IN_CLOSE_WRITE
    | IN_MOVED_FROM
    | IN_MOVED_TO
    | IN_CREATE
    | IN_DELETE
    | IN_DELETE_SELF
    | IN_MOVE_SELF;

/// Whether a watch may have `mask`: a mask of nothing that could ever arrive
/// is refused rather than left waiting for ever.
pub const fn valid(mask: u32) -> bool {
    mask & EVENTS != 0 && mask & (IN_MASK_ADD | IN_MASK_CREATE) != IN_MASK_ADD | IN_MASK_CREATE
}

/// `struct inotify_event` without its name.
pub const HEAD: usize = 16;
/// An event with the longest name.
pub const EVENT_MAX: usize = HEAD + 256;

/// Writes an event to `out`; its length. The name ends in one to sixteen
/// NULs, up to a multiple of the head.
pub fn event(wd: i32, mask: u32, cookie: u32, name: &[u8], out: &mut [u8; EVENT_MAX]) -> usize {
    let name = &name[..name.len().min(EVENT_MAX - HEAD - 1)];
    let length = match name.len() {
        0 => 0,
        n => (n + 1).next_multiple_of(HEAD),
    };
    for (at, word) in [wd as u32, mask, cookie, length as u32].iter().enumerate() {
        out[4 * at..4 * at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let room = &mut out[HEAD..HEAD + length];
    room.fill(0);
    room[..name.len()].copy_from_slice(name);
    HEAD + length
}
