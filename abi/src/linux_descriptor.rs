//! The descriptor-table operations the Kernel keeps for the Linux
//! personality (stage FD). A descriptor number is the name of an object of
//! the Kernel's table: a Linux syscall filter's ticket (F1) binds a judgment
//! to the number, so the numbers stay there. The table takes these fixed
//! forms of the Linux calls dup (23), dup3 (24), fcntl (25), close (57) and
//! close_range (436), each the call it is, so a filter judges it as it would
//! judge the application's own:
//!
//! - copy to the lowest free number: dup (no mark; the table's own floor),
//!   fcntl `F_DUPFD` and `F_DUPFD_CLOEXEC` (x2 = the lowest number, from 0;
//!   the second sets the mark).
//! - copy onto a number: dup3, x1 = the number (not x0), x2 = 0 or `MARK`;
//!   what the number held is closed.
//! - close: close (x0), close_range (x0..=x1, x2 = 0).
//! - the exec mark (the entry leaves the table when its image is
//!   replaced): fcntl `F_GETFD` returns 1 or 0, `F_SETFD` sets it to bit 0 of
//!   x2; close_range with x2 = `RANGE_MARK` sets it over the range.
//! - the description's word: fcntl `F_GETFL` returns it; `F_SETFL` replaces
//!   its shared `WRITABLE` bits with x2's. The memory object can place
//!   a write at its locked end. No write changes access or the exec mark.
//! - the position: lseek (62) with whence `SEEK_SET` sets the description's
//!   position to x1 (at most `i64::MAX`) and returns the previous value.
//!   `SEEK_CUR` adds signed x1 to the locked position and returns the new
//!   value. A zero delta observes without writing. The libOS checks the
//!   class and resolves other origins from `abi::proc_self::FdRecordV1`.
//!
//! The libOS translates record locks into `proc_self::OP_FILE_RANGE_V1`.
//! A memfd's seals (`F_ADD_SEALS`, `F_GET_SEALS`) are the object's own. Every
//! other command, flag and Linux rule (dup2 onto the same number, the cmd
//! and flag errors, `FD_CLOEXEC`'s spelling, which status flags a program
//! may set, the standard streams) is the libOS's (`libraryOS/linux_libos`).

pub const NR_DUP: u32 = 23;
pub const NR_DUP3: u32 = 24;
pub const NR_FCNTL: u32 = 25;
pub const NR_CLOSE: u32 = 57;
pub const NR_GETDENTS64: u32 = 61;
pub const NR_LSEEK: u32 = 62;
pub const NR_CLOSE_RANGE: u32 = 436;

/// fcntl commands of the fixed forms.
pub const F_DUPFD: u32 = 0;
pub const F_GETFD: u32 = 1;
pub const F_SETFD: u32 = 2;
pub const F_GETFL: u32 = 3;
pub const F_SETFL: u32 = 4;
pub const F_GETLK: u32 = 5;
pub const F_SETLK: u32 = 6;
pub const F_DUPFD_CLOEXEC: u32 = 1030;
pub const F_ADD_SEALS: u32 = 1033;
pub const F_GET_SEALS: u32 = 1034;

/// The exec mark of dup3's x2 (Linux `O_CLOEXEC`).
pub const MARK: u32 = 0o2000000;
/// close_range's x2 that marks instead of closing (Linux
/// `CLOSE_RANGE_CLOEXEC`).
pub const RANGE_MARK: u64 = 4;
/// The word's bits the Kernel enforces: the access mode.
pub const ACCESS: u32 = 0o3;
/// The word's bits `F_SETFL` replaces (Linux `O_APPEND`, `O_NONBLOCK`).
pub const WRITABLE: u32 = APPEND | 0o4000;
/// Place the next memory-object write at the current end, under the object lock.
pub const APPEND: u32 = 0o2000;

/// One fixed form of fcntl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fcntl {
    /// Copy to the lowest free number at or above `floor`; `mark`: with the
    /// exec mark.
    Copy {
        floor: i32,
        mark: bool,
    },
    GetMark,
    SetMark(bool),
    GetWord,
    /// The new `WRITABLE` bits.
    SetWord(u32),
    /// A seal of the retained object.
    Object,
}

/// The form of fcntl(fd, `cmd`, `arg`); `None` for any other command or an
/// argument no form takes (EINVAL).
pub const fn fcntl(cmd: u32, arg: u64) -> Option<Fcntl> {
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC if arg <= i32::MAX as u64 => Some(Fcntl::Copy {
            floor: arg as i32,
            mark: cmd == F_DUPFD_CLOEXEC,
        }),
        F_GETFD => Some(Fcntl::GetMark),
        F_SETFD => Some(Fcntl::SetMark(arg & 1 != 0)),
        F_GETFL => Some(Fcntl::GetWord),
        F_SETFL => Some(Fcntl::SetWord(arg as u32 & WRITABLE)),
        F_ADD_SEALS | F_GET_SEALS => Some(Fcntl::Object),
        _ => None,
    }
}

/// dup3's form: the exec mark, or `None` for another flag (EINVAL). The
/// numbers must differ.
pub const fn dup3_mark(flags: u64) -> Option<bool> {
    match flags {
        0 => Some(false),
        f if f == MARK as u64 => Some(true),
        _ => None,
    }
}

/// close_range's form: `Some(true)` marks, `Some(false)` closes; `None` for
/// another flag (EINVAL).
pub const fn close_range_marks(flags: u64) -> Option<bool> {
    match flags {
        0 => Some(false),
        RANGE_MARK => Some(true),
        _ => None,
    }
}

/// The absolute form of lseek: the position, or `None` for another whence or a
/// position past `i64::MAX` (EINVAL).
pub const fn seek_position(offset: u64, whence: u64) -> Option<usize> {
    if whence == 0 && offset <= i64::MAX as u64 {
        Some(offset as usize)
    } else {
        None
    }
}

/// A single operation on the position held by an open description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    Set(usize),
    Current(i64),
}

impl Seek {
    pub fn decode(offset: u64, whence: u64) -> Option<Self> {
        match whence {
            1 => Some(Self::Current(offset as i64)),
            _ => seek_position(offset, whence).map(Self::Set),
        }
    }
}

/// Signed movement must stay in the nonnegative, signed return range.
pub fn relative_position(position: usize, delta: i64) -> Option<usize> {
    let base = isize::try_from(position).ok()?;
    let change = isize::try_from(delta).ok()?;
    usize::try_from(base.checked_add(change)?).ok()
}

/// The word after `F_SETFL`: the `WRITABLE` bits of `bits` replace the
/// word's own; every other bit, the access mode included, stays.
pub const fn set_word(word: u32, bits: u32) -> u32 {
    (word & !WRITABLE) | (bits & WRITABLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_fixed_forms_are_taken() {
        assert_eq!(
            fcntl(F_DUPFD, 7),
            Some(Fcntl::Copy {
                floor: 7,
                mark: false
            })
        );
        assert_eq!(
            fcntl(F_DUPFD_CLOEXEC, 0),
            Some(Fcntl::Copy {
                floor: 0,
                mark: true
            })
        );
        assert_eq!(fcntl(F_DUPFD, 1 << 31), None);
        assert_eq!(fcntl(F_SETFD, 3), Some(Fcntl::SetMark(true)));
        assert_eq!(fcntl(F_SETFD, 2), Some(Fcntl::SetMark(false)));
        assert_eq!(
            fcntl(F_SETFL, 0o4000 | 0o100000),
            Some(Fcntl::SetWord(0o4000))
        );
        assert_eq!(fcntl(F_GETLK, 0), None);
        assert_eq!(fcntl(F_SETLK, 0), None);
        for cmd in [F_ADD_SEALS, F_GET_SEALS] {
            assert_eq!(fcntl(cmd, 0), Some(Fcntl::Object));
        }
        // F_SETLKW (the libOS waits), F_GETOWN, F_SETPIPE_SZ, F_GETPIPE_SZ,
        // F_NOTIFY and the lease commands are the libOS's.
        for cmd in [7, 8, 9, 1024, 1025, 1026, 1031, 1032] {
            assert_eq!(fcntl(cmd, 0), None, "{cmd}");
        }
        assert_eq!(dup3_mark(0), Some(false));
        assert_eq!(dup3_mark(MARK as u64), Some(true));
        assert_eq!(dup3_mark(MARK as u64 | 1), None);
        assert_eq!(close_range_marks(0), Some(false));
        assert_eq!(close_range_marks(RANGE_MARK), Some(true));
        assert_eq!(close_range_marks(2), None);
        assert_eq!(seek_position(9, 0), Some(9));
        assert_eq!(seek_position(9, 1), None);
        assert_eq!(seek_position(u64::MAX, 0), None);
    }

    #[test]
    fn relative_motion_decodes_signed_values_without_extending_the_absolute_form() {
        assert_eq!(Seek::decode(9, 0), Some(Seek::Set(9)));
        assert_eq!(Seek::decode(u64::MAX, 0), None);
        assert_eq!(Seek::decode(u64::MAX, 1), Some(Seek::Current(-1)));
        assert_eq!(Seek::decode(0, 1), Some(Seek::Current(0)));
        assert_eq!(
            Seek::decode(i64::MIN as u64, 1),
            Some(Seek::Current(i64::MIN))
        );
        for whence in [2, 3, 4, 5, u64::MAX] {
            assert_eq!(Seek::decode(0, whence), None);
        }
        let max = isize::MAX as usize;
        assert_eq!(relative_position(0, 0), Some(0));
        assert_eq!(relative_position(0, -1), None);
        assert_eq!(relative_position(1, -1), Some(0));
        assert_eq!(relative_position(max, 0), Some(max));
        assert_eq!(relative_position(max, 1), None);
        assert_eq!(relative_position(max, i64::MIN), None);
        assert_eq!(relative_position(max + 1, -1), None);
    }

    #[test]
    fn a_word_write_keeps_the_access_and_the_other_bits() {
        let opened = 0o2 | 0o100000 | 0o40000;
        assert_eq!(set_word(opened, 0o4000 | 0o1), opened | 0o4000);
        assert_eq!(set_word(opened | 0o2000, 0), opened);
        assert_eq!(set_word(opened, u32::MAX) & ACCESS, 0o2);
    }
}

/// A valid record must express precisely the operation the original
/// fcntl command requested. Padding and unused words remain checked.
pub fn range_command_v1(cmd: u64, raw: &[u8; crate::proc_self::RANGE_BYTES_V1]) -> bool {
    let expected = if raw[0] == crate::proc_self::RANGE_QUERY_V1 {
        F_GETLK
    } else {
        F_SETLK
    };
    cmd == u64::from(expected) && crate::proc_self::range_form_v1(raw)
}

/// Translate AArch64 struct flock. The range owner resolves the base
/// atomically with the descriptor lookup. Application padding stays local.
pub fn range_request(cmd: u64, flock: &[u8; 32]) -> Option<[u8; crate::proc_self::RANGE_BYTES_V1]> {
    let kind = u16::from_le_bytes(flock[..2].try_into().ok()?);
    let base = u16::from_le_bytes(flock[2..4].try_into().ok()?);
    let mut raw = [0; crate::proc_self::RANGE_BYTES_V1];
    raw[0] = match kind {
        0 | 1 if cmd == u64::from(F_GETLK) => crate::proc_self::RANGE_QUERY_V1,
        0 | 1 => crate::proc_self::RANGE_RESERVE_V1,
        2 => crate::proc_self::RANGE_RELEASE_V1,
        _ => return None,
    };
    raw[1] = u8::try_from(base).ok()?;
    raw[2] = u8::from(kind == 1);
    raw[8..24].copy_from_slice(&flock[8..24]);
    range_command_v1(cmd, &raw).then_some(raw)
}

pub fn range_reply(
    flock: &mut [u8; 32],
    conflict: Option<&[u8; crate::proc_self::RANGE_BYTES_V1]>,
) {
    if let Some(held) = conflict {
        flock[..2].copy_from_slice(&u16::from(held[4]).to_le_bytes());
        flock[2..4].fill(0);
        flock[8..24].copy_from_slice(&held[8..24]);
        flock[24..28].copy_from_slice(&held[..4]);
    } else {
        flock[..2].copy_from_slice(&2u16.to_le_bytes());
    }
}

/// Read and write rights encoded by an open description's low mode bits.
pub const fn readable(flags: u32) -> bool {
    flags & ACCESS != 1
}

pub const fn writable(flags: u32) -> bool {
    flags & ACCESS != 0
}

pub mod fd_read_policy {
    //! Linux read dispatch for a captured descriptor.

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ReadFdKind {
        File,
        EphemeralPrivateFile,
        Workspace,
        Dir,
        Shm,
        Bell,
        PidFd,
        /// A channel end (stage U-1): its bytes are the libOS's.
        Channel,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ReadFdRoute {
        Resource,
        Error(isize),
    }

    /// Select the ordinary read path. Access rejection comes first; standard
    /// input is no number of its own (its console is the libOS's, stage STD).
    pub fn read_fd_route(kind: Option<ReadFdKind>, readable: bool) -> ReadFdRoute {
        use ReadFdKind as K;
        use ReadFdRoute as R;
        if kind.is_some() && !readable {
            return R::Error(-crate::errno::EBADF);
        }
        match kind {
            Some(K::File | K::EphemeralPrivateFile | K::Shm) => R::Resource,
            Some(K::Workspace) => R::Error(-crate::errno::ESTALE),
            // On any number: the EINVAL tells the libOS the number is a channel end.
            Some(K::Channel) => R::Error(-crate::errno::EINVAL),
            Some(K::Dir) => R::Error(-crate::errno::EISDIR),
            Some(K::Bell | K::PidFd) => R::Error(-crate::errno::EINVAL),
            None => R::Error(-crate::errno::EBADF),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{ReadFdKind, ReadFdRoute, read_fd_route};

        #[test]
        fn captured_read_route_preserves_kind_errors_and_has_no_standard_input() {
            use ReadFdKind as K;
            use ReadFdRoute as R;
            let cases = [
                (Some(K::File), R::Resource),
                (Some(K::EphemeralPrivateFile), R::Resource),
                (Some(K::Shm), R::Resource),
                (Some(K::Dir), R::Error(-crate::errno::EISDIR)),
                (Some(K::Bell), R::Error(-crate::errno::EINVAL)),
                (Some(K::PidFd), R::Error(-crate::errno::EINVAL)),
                (Some(K::Channel), R::Error(-crate::errno::EINVAL)),
                // A number without an entry, standard input's included, reads
                // nothing of the Kernel's: no terminal, no UART.
                (None, R::Error(-crate::errno::EBADF)),
            ];
            for (kind, expected) in cases {
                assert_eq!(read_fd_route(kind, true), expected);
                if kind.is_some() {
                    assert_eq!(read_fd_route(kind, false), R::Error(-crate::errno::EBADF));
                }
            }
        }

        #[test]
        fn private_description_never_uses_ambient_stdin_or_a_boot_file() {
            assert_eq!(
                read_fd_route(Some(ReadFdKind::Workspace), true),
                ReadFdRoute::Error(-crate::errno::ESTALE)
            );
        }
    }
}
