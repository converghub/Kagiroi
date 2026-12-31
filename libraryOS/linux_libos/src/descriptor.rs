//! fstat and lseek of a descriptor whose object the Kernel holds (stage FD).
//!
//! The Kernel reports each descriptor's facts in its record
//! (`abi::proc_self::FdRecordV1`: the class, the permission bits, owner,
//! inode and length its object holds, whether the object is gone, the
//! position). For an absolute move the Kernel returns the previous value.
//! For a relative move it adds the signed displacement to the live cursor
//! and returns the resulting position. This module resolves the other
//! whence values, the `struct stat` fields and ioctl's answer for an object
//! that takes no request.

use abi::channel::{WORD_STATE_MASK_V1, WORD_TYPE_MASK_V1};
use abi::proc_self::{self as wire, FdRecordV1};

pub use abi::linux_fido_sysfs::HidrawPath;

/// Linux discards all other open options for a path reference. Apply
/// this after judging the original registers, before choosing a mount.
pub const fn path_flags(flags: u32) -> u32 {
    use abi::boot_view::{O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_PATH};
    flags & (O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
}

/// The image copies through the terminating byte, which is excluded from
/// the kernel's owned path. Both use exactly the same call and mode rules.
pub fn hidraw_path(nr: u64, bytes: &[u8], argument: u64) -> Option<HidrawPath> {
    HidrawPath::for_node(nr, bytes.strip_suffix(&[0])?, argument)
}

pub const NR_IOCTL: u64 = 29;
pub const NR_LSEEK: u64 = 62;
pub const NR_NEWFSTATAT: u64 = 79;
pub const NR_FSTAT: u64 = 80;
pub const NR_STATX: u64 = 291;
pub const AT_FDCWD: i64 = -100;
pub const AT_EMPTY_PATH: u64 = 0x1000;
pub const SEEK_SET: u64 = 0;
pub const SEEK_CUR: u64 = 1;
pub const SEEK_END: u64 = 2;
pub const SEEK_DATA: u64 = 3;
pub const SEEK_HOLE: u64 = 4;
pub const EBADF: i64 = 9;
pub const ENXIO: i64 = 6;
pub const EINVAL: i64 = 22;
pub const ENOTTY: i64 = 25;
pub const ESPIPE: i64 = 29;
pub const ESTALE: i64 = 116;

const S_IFIFO: u32 = 0o010000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFSOCK: u32 = 0o140000;

/// The `struct stat` of a descriptor from its record, or the errno: a
/// directory is 0755 with two links, a file or memfd 0600, a FIFO 0666 and
/// any other object (a bell, a pidfd) a 0600 character
/// device, unless its object holds its own bits; inode 1 when it has none
/// (a channel has the Kernel's number of it).
/// A gone one-time private file is ESTALE, a workspace description whose
/// route ended ESTALE and a barrier EBADF.
pub fn stat(record: &FdRecordV1) -> Result<[u8; abi::linux_stat::BYTES], i64> {
    let stale = record.state & wire::FD_STATE_STALE_V1 != 0;
    let (kind, bits, links) = match record.class {
        wire::CLASS_DIR | wire::CLASS_CONTENT_DIR => (S_IFDIR, 0o755, 2),
        wire::CLASS_WORKSPACE | wire::CLASS_FILE | wire::CLASS_CONTENT_FILE if stale => {
            return Err(-ESTALE);
        }
        wire::CLASS_WORKSPACE => return Err(-EBADF),
        wire::CLASS_FILE | wire::CLASS_CONTENT_FILE | wire::CLASS_MEMFD => (S_IFREG, 0o600, 1),
        wire::CLASS_PIPE => (S_IFIFO, 0o666, 1),
        // The flags word of an AF_UNIX socket's end names its type or state.
        wire::CLASS_CHANNEL if crate::watch::slot_of(record.flags).is_some() => (S_IFCHR, 0o600, 1),
        wire::CLASS_CHANNEL => match record.flags & (WORD_TYPE_MASK_V1 | WORD_STATE_MASK_V1) {
            0 => (S_IFIFO, 0o600, 1),
            _ => (S_IFSOCK, 0o600, 1),
        },
        _ => (S_IFCHR, 0o600, 1),
    };
    let bits = if record.mode != 0 {
        record.mode & 0o7777
    } else {
        bits
    };
    let size = i64::try_from(record.size).unwrap_or(i64::MAX);
    let mut st = abi::linux_stat::Stat::new(kind | bits, links, size, record.inode.max(1));
    st.st_uid = record.uid;
    st.st_gid = record.gid;
    Ok(st.to_le_bytes())
}

/// Companion handles are native objects of this execution. They are
/// outside the Linux descriptor namespace even when the user guesses a
/// number instead of enumerating the public descriptors.
pub fn names_companion(nr: u64, [a, b, c, d, e]: [u64; 5]) -> bool {
    let reserved = |n| abi::poll_arm::companion_v1(n & u64::from(u32::MAX));
    match nr {
        // epoll_ctl, dup3, sendfile, tee, splice and copy_file_range.
        21 => reserved(a) || reserved(c),
        24 | 71 | 77 => reserved(a) || reserved(b),
        76 | 285 => reserved(a) || reserved(c),
        // mmap ignores the fd entirely for an anonymous mapping.
        222 => d & 0x20 == 0 && reserved(e),
        // AArch64 operations whose first argument names an open file.
        7
        | 10
        | 13
        | 16
        | 22
        | 23
        | 25
        | 27
        | 28
        | 29
        | 32
        | 44
        | 46
        | 47
        | 50
        | 52
        | 55
        | 57
        | 61..=70
        | 74
        | 75
        | 80
        | 82..=84
        | 86
        | 87
        | 200..=212
        | 223
        | 241
        | 242
        | 269
        | 286
        | 287
        | 441 => reserved(a),
        _ => false,
    }
}

/// Files backed by Linux anonymous inodes do not have a device type.
/// Only call this after checking the live bell is an event or poll set.
pub fn anonymous_stat() -> [u8; abi::linux_stat::BYTES] {
    abi::linux_stat::Stat::new(0o600, 1, 0, 1).to_le_bytes()
}

/// The stat of a terminal's end: a character device whatever object carries
/// its bytes (C libraries buffer by line only on one). A master is
/// `/dev/ptmx` (5:2), a slave `/dev/pts/<slot>` (136:slot). The inode and
/// the owner stay the carrying object's.
pub fn terminal_stat(
    record: &FdRecordV1,
    master: bool,
    slot: usize,
) -> [u8; abi::linux_stat::BYTES] {
    let (bits, rdev) = if master {
        (0o666, 5 << 8 | 2)
    } else {
        (0o620, 136 << 8 | (slot as u64 & 0xff))
    };
    let mut st = abi::linux_stat::Stat::new(S_IFCHR | bits, 1, 0, record.inode.max(1));
    st.st_uid = record.uid;
    st.st_gid = record.gid;
    st.st_rdev = rdev;
    st.to_le_bytes()
}

/// Whether a descriptor of `class` has no position (lseek is ESPIPE).
pub fn unseekable(class: u16) -> bool {
    matches!(
        class,
        wire::CLASS_PIPE
            | wire::CLASS_SOCKET
            | wire::CLASS_CHANNEL
            | wire::CLASS_BELL
            | wire::CLASS_EPOLL
            | wire::CLASS_INOTIFY
            | wire::CLASS_PIDFD
    )
}

/// Where lseek(`offset`, `whence`) moves a position `position` of an
/// object `size` bytes long, none of them in a hole; or the errno.
pub fn seek_target(whence: u64, offset: i64, position: u64, size: u64) -> Result<u64, i64> {
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => position,
        SEEK_END => size,
        SEEK_DATA | SEEK_HOLE => {
            return match u64::try_from(offset) {
                Ok(at) if at < size => Ok(if whence == SEEK_DATA { at } else { size }),
                _ => Err(-ENXIO),
            };
        }
        _ => return Err(-EINVAL),
    };
    i64::try_from(base)
        .ok()
        .and_then(|base| base.checked_add(offset))
        .and_then(|target| u64::try_from(target).ok())
        .ok_or(-EINVAL)
}

/// Default ioctl response after the approved regular-file effects. A
/// descriptor of `class` (`None`: the number is not open), or
/// `None` for the libOS device adapter: a claimed device takes its own
/// requests. No other object of the Kernel's table takes one: a terminal is
/// the libOS's (stage STD), a channel's and a socket's queue too (stage U),
/// so the answer is ENOTTY, and EBADF for a number not open.
pub fn ioctl(class: Option<u16>) -> Option<i64> {
    match class {
        None => Some(-EBADF),
        Some(wire::CLASS_CHAR) => None,
        Some(_) => Some(-ENOTTY),
    }
}

/// Whether newfstatat(`dirfd`, name, out, `flags`) or statx(`dirfd`, name,
/// `flags`, ...) with an empty name is a descriptor's own stat (the name's
/// first byte, read by the caller). statx of the current directory is a
/// name.
pub fn empty_name_is_descriptor(nr: u64, dirfd: u64, flags: u64, empty: bool) -> bool {
    empty
        && flags & AT_EMPTY_PATH != 0
        && match nr {
            NR_NEWFSTATAT => true,
            NR_STATX => dirfd as i64 != AT_FDCWD,
            _ => false,
        }
}

/// No socket implementation claimed the call. Only the numeric table
/// lookup is delegated. Never dereference send or receive buffers here.
pub const fn socket_operation(nr: u64) -> bool {
    matches!(nr, 198..=212 | 242 | 269)
}

pub fn unclaimed_socket(
    nr: u64,
    destination: u64,
    jailed: bool,
    restricted: bool,
    open: impl FnOnce() -> bool,
) -> i64 {
    use abi::errno;
    let error = match nr {
        198 => errno::EAFNOSUPPORT,
        199 => errno::EOPNOTSUPP,
        200 | 201 | 203 | 269 if jailed => errno::EACCES,
        206 if jailed && destination != 0 => errno::EACCES,
        269 if restricted => errno::EPERM,
        200..=212 | 242 | 269 => {
            if open() {
                errno::ENOTSOCK
            } else {
                errno::EBADF
            }
        }
        _ => errno::ENOSYS,
    };
    -(error as i64)
}

/// Render the kernel's bounded device facts in the Linux hidraw layout.
pub fn hidraw_reply(request: u64, value: u32, output: &mut [u8; 32]) -> Option<(usize, i64)> {
    use abi::fido_device as device;
    let bytes = match abi::linux_fido_sysfs::handle_field(request)? {
        device::FIELD_DESCRIPTOR_LENGTH => {
            output[..4].copy_from_slice(&value.to_le_bytes());
            return Some((4, 0));
        }
        device::FIELD_PRODUCT => {
            output[..4].copy_from_slice(&3u32.to_le_bytes());
            output[4..8].copy_from_slice(&value.to_le_bytes());
            return Some((8, 0));
        }
        device::FIELD_PRESENT => {
            let name = b"FIDO HID authenticator\0";
            output[..name.len()].copy_from_slice(name);
            name.len()
        }
        device::FIELD_PORT => {
            let mut at = 0;
            for (prefix, number) in [
                (b"usb-fido-".as_slice(), value as u8),
                (b"/input".as_slice(), (value >> 8) as u8),
            ] {
                output[at..at + prefix.len()].copy_from_slice(prefix);
                at += prefix.len();
                for divisor in [100, 10, 1] {
                    if divisor == 1 || number >= divisor {
                        output[at] = b'0' + (number / divisor) % 10;
                        at += 1;
                    }
                }
            }
            output[at] = 0;
            at + 1
        }
        _ => return None,
    };
    let count = bytes.min(((request >> 16) & 0x3fff) as usize);
    Some((count, count as i64))
}

pub use abi::linux_descriptor::{range_reply, range_request};

/// Build complete Linux records from one immutable name batch. Input
/// comes through caller memory, so reject a torn or malformed record.
pub fn directory_records(snapshot: &[u8], output: &mut [u8]) -> Option<u64> {
    let mut cursor = usize::try_from(u64::from_le_bytes(
        snapshot
            .get(8..wire::DIRECTORY_HEADER_V1)?
            .try_into()
            .ok()?,
    ))
    .ok()?;
    let mut names = &snapshot[wire::DIRECTORY_HEADER_V1..];
    let mut used = 0;
    let mut count = 0u64;
    while !names.is_empty() {
        let length = usize::from(u16::from_le_bytes(names.get(..2)?.try_into().ok()?));
        let kind = match *names.get(2)? {
            wire::ENTRY_FILE_V1 => 8,
            wire::ENTRY_DIRECTORY_V1 => 4,
            wire::ENTRY_LINK_V1 => 10,
            _ => return None,
        };
        let name = names.get(3..3 + length)?;
        cursor = cursor.checked_add(1)?;
        let Some(bytes) =
            abi::linux_dirent::write_record(&mut output[used..], name, 1, kind, cursor)
        else {
            break;
        };
        used += bytes;
        count += 1;
        names = &names[3 + length..];
    }
    (count > 0).then_some(count << 32 | used as u64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_path_reference_retains_only_lookup_constraints_and_the_exec_mark() {
        use abi::boot_view::{O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_PATH};
        for directory in [0, O_DIRECTORY] {
            for follow in [0, O_NOFOLLOW] {
                for mark in [0, O_CLOEXEC] {
                    let kept = O_PATH | directory | follow | mark;
                    let dropped = !(O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
                    assert_eq!(super::path_flags(kept | dropped), kept);
                }
            }
        }
    }

    use super::*;
    use abi::channel::{WORD_LISTENING_V1, WORD_STREAM_V1};

    #[test]
    fn device_operations_follow_the_callers_filter_and_the_held_claim() {
        let libos = include_str!("image/descriptor.rs");
        let mut path = libos.split_once("pub(super) fn hidraw_path(").unwrap().1;
        for check in [
            "!judged && super::arm::rejudges()",
            "super::eventfd::filtered()",
            "super::clone::vfork_active()",
            "super::bootfs::short_name::<N>(name)?",
            "rules::hidraw_path(",
            "match request.claim()",
            "device::OP_ENDPOINT_V1",
            "if ret < 0",
            "Metadata => hidraw_stat(argument)",
            "Reply(answer) => Some(answer)",
        ] {
            path = path
                .split_once(check)
                .unwrap_or_else(|| panic!("{check}"))
                .1;
        }
        let held = libos.split_once("fn held_hidraw_stat(").unwrap().1;
        assert!(
            held.find("device::FIELD_PRESENT").unwrap() < held.find("hidraw_stat(out)").unwrap()
        );
    }

    #[test]
    fn hidraw_requires_the_exact_terminated_path_and_the_original_mode() {
        use HidrawPath::*;
        use abi::boot_view::{O_CLOEXEC, O_LARGEFILE, O_NOFOLLOW, O_NONBLOCK};
        let name = b"/dev/hidraw0\0";
        for other in [
            &b"/dev/hidraw1\0"[..],
            b"/dev/hidraw0",
            b"/dev/hidraw0/\0",
            b"/dev//hidraw0\0",
            b"hidraw0\0",
            b"/dev/hidraw0\0x",
        ] {
            assert_eq!(hidraw_path(56, other, 0), None);
        }
        assert_eq!(hidraw_path(79, name, 7), Some(Metadata));
        assert_eq!(hidraw_path(80, name, 0), None);
        for mode in 0..=2u32 {
            let flags = O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC | O_LARGEFILE | mode;
            assert_eq!(hidraw_path(56, name, u64::from(flags)), Some(Claim(flags)));
            assert_eq!(
                hidraw_path(56, name, 1 << 32 | u64::from(mode)),
                Some(Claim(mode))
            );
        }
        for flags in [3, 0o100, 0o1000, 0o40000, 1 << 31] {
            assert_eq!(hidraw_path(56, name, flags), Some(Reply(-EINVAL)));
        }
        for nr in [48, 439] {
            for mode in 0..=8u64 {
                let expected = match mode {
                    8 => -EINVAL,
                    _ if mode & 1 != 0 => -(abi::errno::EACCES as i64),
                    _ => 0,
                };
                assert_eq!(hidraw_path(nr, name, mode), Some(Reply(expected)));
            }
            assert_eq!(hidraw_path(nr, name, 1 << 32), Some(Reply(-EINVAL)));
        }
    }

    #[test]
    fn hidraw_stat_reports_the_visible_holder_and_the_hid_device() {
        let mut expected = abi::linux_stat::Stat::new(0o020600, 1, 0, 0xf1d0);
        expected.st_uid = 1012;
        expected.st_gid = 4014;
        expected.st_dev = 0x64;
        expected.st_rdev = 240 << 8;
        assert_eq!(
            abi::linux_fido_sysfs::hidraw_stat(1012, 4014),
            expected.to_le_bytes()
        );
    }

    #[test]
    fn unclaimed_socket_calls_never_move_objects_or_probe_creators() {
        use abi::errno;
        let refuse = |nr, dest, jail, limited| {
            unclaimed_socket(nr, dest, jail, limited, || panic!("unexpected lookup"))
        };
        assert_eq!(refuse(198, 0, false, false), -(errno::EAFNOSUPPORT as i64));
        assert_eq!(refuse(199, 0, false, false), -(errno::EOPNOTSUPP as i64));
        assert_eq!(refuse(206, 1, true, true), -(errno::EACCES as i64));
        assert_eq!(refuse(269, 0, false, true), -(errno::EPERM as i64));
        assert_eq!(refuse(269, 0, true, true), -(errno::EACCES as i64));
        for nr in 0..512 {
            assert_eq!(
                socket_operation(nr),
                (198..=212).contains(&nr) || nr == 242 || nr == 269
            );
            if socket_operation(nr) && nr >= 200 {
                assert_eq!(
                    unclaimed_socket(nr, 0, false, false, || true),
                    -(errno::ENOTSOCK as i64)
                );
                assert_eq!(unclaimed_socket(nr, 0, false, false, || false), -EBADF);
            }
        }
    }

    #[test]
    fn held_hid_fields_keep_exact_sizes_and_truncated_names() {
        let mut bytes = [0xff; 32];
        assert_eq!(
            hidraw_reply(0x80084803, 0x98761234, &mut bytes),
            Some((8, 0))
        );
        assert_eq!(&bytes[..8], &[3, 0, 0, 0, 0x34, 0x12, 0x76, 0x98]);
        assert_eq!(hidraw_reply(0x80044801, 512, &mut bytes), Some((4, 0)));
        assert_eq!(&bytes[..4], &[0, 2, 0, 0]);
        for (value, name) in [
            (0, "usb-fido-0/input0\0"),
            (0x09ff, "usb-fido-255/input9\0"),
        ] {
            assert_eq!(
                hidraw_reply(0x80404805, value, &mut bytes),
                Some((name.len(), name.len() as i64))
            );
            assert_eq!(&bytes[..name.len()], name.as_bytes());
        }
        assert_eq!(hidraw_reply(0x80034804, 0, &mut bytes), Some((3, 3)));
        assert_eq!(&bytes[..3], b"FID");
        assert_eq!(hidraw_reply(0x90044802, 0, &mut bytes), None);
        assert_eq!(hidraw_reply(0, 0, &mut bytes), None);
    }

    #[test]
    fn record_locks_translate_only_defined_fields() {
        let mut lock = [0xa5; 32];
        lock[..4].copy_from_slice(&[1, 0, 1, 0]);
        let mut request = range_request(5, &lock).unwrap();
        assert_eq!(&request[..8], &[wire::RANGE_QUERY_V1, 1, 1, 0, 0, 0, 0, 0]);
        request[..4].copy_from_slice(&41u32.to_le_bytes());
        request[4] = 1;
        request[8..16].copy_from_slice(&8u64.to_le_bytes());
        range_reply(&mut lock, Some(&request));
        assert_eq!(&lock[..8], &[1, 0, 0, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
        assert_eq!(&lock[8..16], &8u64.to_le_bytes());
        assert_eq!(&lock[24..28], &41u32.to_le_bytes());
        assert_eq!(&lock[28..], &[0xa5; 4]);
        range_reply(&mut lock, None);
        assert!(range_request(5, &lock).is_none());
        assert_eq!(range_request(6, &lock).unwrap()[0], wire::RANGE_RELEASE_V1);
        lock[3] = 1;
        assert!(range_request(6, &lock).is_none());
    }

    #[test]
    fn directory_records_are_whole_and_bound_to_the_starting_position() {
        let mut batch = [0u8; 24];
        batch[8] = 8;
        batch[16..].copy_from_slice(&[
            1,
            0,
            wire::ENTRY_DIRECTORY_V1,
            b'.',
            1,
            0,
            wire::ENTRY_FILE_V1,
            b'x',
        ]);
        let mut out = [0xcc; 48];
        assert_eq!(directory_records(&batch, &mut out[..23]), None);
        assert_eq!(out, [0xcc; 48]);
        assert_eq!(
            directory_records(&batch, &mut out[..47]),
            Some(1 << 32 | 24)
        );
        assert_eq!(&out[8..16], &9u64.to_le_bytes());
        assert_eq!(&out[18..21], &[4, b'.', 0]);
        assert_eq!(&out[24..], &[0xcc; 24]);
        let progress = directory_records(&batch, &mut out).unwrap();
        assert_eq!(wire::directory_progress_v1(progress, 48), Some((2, 48)));
        assert_eq!(wire::directory_progress_v1(progress, 47), None);
        assert_eq!(&out[42..45], &[8, b'x', 0]);
        for bad in [0, 1, 2, 4, 17, 18, 19, 23] {
            assert_eq!(directory_records(&batch[..bad], &mut out), None);
        }
        batch[18] = 0xff;
        assert_eq!(directory_records(&batch, &mut out), None);
    }

    fn record(class: u16) -> FdRecordV1 {
        FdRecordV1 {
            number: 5,
            class,
            ..FdRecordV1::default()
        }
    }

    fn mode_of(st: &[u8; 128]) -> u32 {
        u32::from_le_bytes(st[16..20].try_into().unwrap())
    }

    #[test]
    fn auxiliary_handles_are_not_linux_numbers_or_mmap_offsets() {
        let n = abi::poll_arm::COMPANION_FIRST_V1 as u64;
        for nr in [23, 25, 46, 57, 62, 63, 64, 80] {
            assert!(names_companion(nr, [n, 0, 0, 0, 0]));
            assert!(!names_companion(nr, [3, n, n, n, n]));
        }
        assert!(names_companion(24, [3, n, 0, 0, 0]));
        assert!(names_companion(222, [0, 0, 0, 1, n]));
        assert!(!names_companion(222, [0, 0, 0, 0x22, n]));
        assert!(!names_companion(436, [n, n, 0, 0, 0]));
        assert!(!names_companion(19, [n, 0, 0, 0, 0]));
    }

    #[test]
    fn anonymous_inodes_do_not_relabel_other_bells() {
        assert_eq!(mode_of(&anonymous_stat()), 0o600);
        assert_eq!(
            mode_of(&stat(&record(wire::CLASS_BELL)).unwrap()),
            S_IFCHR | 0o600
        );
    }

    #[test]
    fn a_terminals_end_is_a_character_device_over_its_socket() {
        let end = FdRecordV1 {
            flags: WORD_STREAM_V1 | 2,
            inode: 77,
            uid: 1000,
            gid: 5,
            ..record(wire::CLASS_CHANNEL)
        };
        assert_eq!(mode_of(&stat(&end).unwrap()), S_IFSOCK | 0o600);
        for (master, bits, rdev) in [(true, 0o666, 0x502), (false, 0o620, 0x8803)] {
            let st = terminal_stat(&end, master, 3);
            assert_eq!(mode_of(&st), S_IFCHR | bits);
            assert_eq!(st[8..16], 77u64.to_le_bytes());
            assert_eq!(st[20..32], [1, 0, 0, 0, 0xe8, 3, 0, 0, 5, 0, 0, 0]);
            assert_eq!(st[32..40], u64::to_le_bytes(rdev));
            assert_eq!(st[48..56], [0; 8]);
        }
    }

    #[test]
    fn a_stat_takes_the_objects_facts_and_the_classes_defaults() {
        // The defaults the Kernel's own fstat answered before (stage FD).
        for (class, mode) in [
            (wire::CLASS_MEMFD, S_IFREG | 0o600),
            (wire::CLASS_PIPE, S_IFIFO | 0o666),
            (wire::CLASS_BELL, S_IFCHR | 0o600),
            (wire::CLASS_CHANNEL, S_IFIFO | 0o600),
            (wire::CLASS_PIDFD, S_IFCHR | 0o600),
            (wire::CLASS_DIR, S_IFDIR | 0o755),
        ] {
            let st = stat(&record(class)).unwrap();
            assert_eq!(mode_of(&st), mode, "{class}");
            assert_eq!(u64::from_le_bytes(st[8..16].try_into().unwrap()), 1);
        }
        // A channel's end is a pipe's or, by its flags word, a socket's; the
        // Kernel's number of it tells one pipe from another.
        for (flags, kind) in [
            (1, S_IFIFO),
            (WORD_STREAM_V1 | 2, S_IFSOCK),
            (WORD_LISTENING_V1, S_IFSOCK),
        ] {
            let end = FdRecordV1 {
                flags,
                inode: 77,
                ..record(wire::CLASS_CHANNEL)
            };
            let st = stat(&end).unwrap();
            assert_eq!(mode_of(&st), kind | 0o600);
            assert_eq!(u64::from_le_bytes(st[8..16].try_into().unwrap()), 77);
        }
        // A boot node: its bits, owner, inode and length.
        let node = FdRecordV1 {
            mode: 0o644,
            uid: 1000,
            gid: 1001,
            inode: 0xfeed,
            size: 4097,
            ..record(wire::CLASS_FILE)
        };
        let st = stat(&node).unwrap();
        assert_eq!(mode_of(&st), S_IFREG | 0o644);
        assert_eq!(st[24..32], [0xe8, 3, 0, 0, 0xe9, 3, 0, 0]);
        assert_eq!(u64::from_le_bytes(st[8..16].try_into().unwrap()), 0xfeed);
        assert_eq!(i64::from_le_bytes(st[48..56].try_into().unwrap()), 4097);
        assert_eq!(i64::from_le_bytes(st[64..72].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(st[20..24].try_into().unwrap()), 1);
        // A gone private file, a workspace route and its barrier.
        let gone = FdRecordV1 {
            state: wire::FD_STATE_STALE_V1,
            ..record(wire::CLASS_FILE)
        };
        assert_eq!(stat(&gone), Err(-ESTALE));
        let route = FdRecordV1 {
            state: wire::FD_STATE_STALE_V1,
            ..record(wire::CLASS_WORKSPACE)
        };
        assert_eq!(stat(&route), Err(-ESTALE));
        assert_eq!(stat(&record(wire::CLASS_WORKSPACE)), Err(-EBADF));
    }

    #[test]
    fn locked_relative_movement_matches_the_signed_position_model() {
        let max = i64::MAX as u64;
        for position in [0, 1, 7, max - 1, max] {
            for delta in [i64::MIN, -7, -1, 0, 1, 7, i64::MAX] {
                let actual = abi::linux_descriptor::relative_position(position as usize, delta)
                    .map(|position| position as u64)
                    .ok_or(-EINVAL);
                assert_eq!(actual, seek_target(SEEK_CUR, delta, position, 0));
            }
        }
    }

    #[test]
    fn whence_is_decoded_here_against_the_records_position_and_length() {
        assert_eq!(seek_target(SEEK_SET, 7, 3, 10), Ok(7));
        assert_eq!(seek_target(SEEK_CUR, -2, 3, 10), Ok(1));
        assert_eq!(seek_target(SEEK_END, 5, 3, 10), Ok(15));
        assert_eq!(seek_target(SEEK_CUR, -4, 3, 10), Err(-EINVAL));
        assert_eq!(seek_target(SEEK_END, i64::MAX, 0, 10), Err(-EINVAL));
        assert_eq!(seek_target(SEEK_DATA, 4, 0, 10), Ok(4));
        assert_eq!(seek_target(SEEK_HOLE, 4, 0, 10), Ok(10));
        assert_eq!(seek_target(SEEK_DATA, 10, 0, 10), Err(-ENXIO));
        assert_eq!(seek_target(SEEK_HOLE, -1, 0, 10), Err(-ENXIO));
        assert_eq!(seek_target(5, 0, 0, 10), Err(-EINVAL));
        assert!(unseekable(wire::CLASS_PIPE) && unseekable(wire::CLASS_BELL));
        assert!(!unseekable(wire::CLASS_MEMFD) && !unseekable(wire::CLASS_FILE));
    }

    #[test]
    fn an_ioctl_is_the_kernels_only_for_a_claimed_device() {
        // The answers the Kernel's own ioctl gave before (stage DISPATCH).
        assert_eq!(ioctl(None), Some(-EBADF));
        assert_eq!(ioctl(Some(wire::CLASS_CHAR)), None);
        for class in [
            wire::CLASS_OTHER,
            wire::CLASS_FILE,
            wire::CLASS_DIR,
            wire::CLASS_MEMFD,
            wire::CLASS_PIDFD,
            wire::CLASS_BELL,
            wire::CLASS_WORKSPACE,
            wire::CLASS_CONTENT_FILE,
            wire::CLASS_CONTENT_DIR,
            wire::CLASS_CHANNEL,
        ] {
            assert_eq!(ioctl(Some(class)), Some(-ENOTTY), "{class}");
        }
    }

    #[test]
    fn only_an_empty_name_with_at_empty_path_is_the_descriptors_stat() {
        assert!(empty_name_is_descriptor(
            NR_NEWFSTATAT,
            3,
            AT_EMPTY_PATH,
            true
        ));
        assert!(!empty_name_is_descriptor(
            NR_NEWFSTATAT,
            3,
            AT_EMPTY_PATH,
            false
        ));
        assert!(!empty_name_is_descriptor(NR_NEWFSTATAT, 3, 0, true));
        assert!(empty_name_is_descriptor(NR_STATX, 3, AT_EMPTY_PATH, true));
        assert!(!empty_name_is_descriptor(
            NR_STATX,
            AT_FDCWD as u64,
            AT_EMPTY_PATH,
            true
        ));
        assert!(!empty_name_is_descriptor(NR_FSTAT, 3, AT_EMPTY_PATH, true));
    }
}
