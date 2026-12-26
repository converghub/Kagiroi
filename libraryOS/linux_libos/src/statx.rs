//! statx is the libOS's (stage M): the Kernel takes no statx. The call is
//! answered as newfstatat of the same name through the libOS's own
//! dispatch (so the libOS's names, the files mount and the Kernel's boot
//! names are found as for newfstatat), and the `struct stat` is laid out as
//! `struct statx` (`abi::linux_statx::from_stat`, the basic statistics,
//! whatever the mask asks). The Kernel's permission table treats the two
//! numbers alike, and a filter judged the application's statx before the
//! redirect: the newfstatat issued for it is judged too, never instead.

pub const NR_NEWFSTATAT: u64 = 79;
pub const NR_STATX: u64 = 291;
pub const AT_FDCWD: u64 = -100i64 as u64;
pub const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
pub const AT_EMPTY_PATH: u64 = 0x1000;
const ENOENT: i64 = 2;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
/// The lowest address a name may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;

/// The name newfstatat is asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name {
    /// The caller's own name.
    Caller(u64),
    /// No name (statx's null name with `AT_EMPTY_PATH`): the descriptor.
    Empty,
    /// The current directory (an empty name of `AT_FDCWD`).
    Dot,
}

/// What a statx call becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The call's answer, without a stat.
    Answer(i64),
    /// newfstatat(`dirfd`, `name`, buffer, `flags`).
    Stat { dirfd: u64, name: Name, flags: u64 },
}

/// statx(`dirfd`, `path`, `flags`, `mask`, buffer): `first` reads the
/// name's first byte (only for a name at or above the first page).
pub fn plan(dirfd: u64, path: u64, flags: u64, mask: u64, first: impl FnOnce() -> u8) -> Plan {
    if !abi::linux_statx::valid_request(flags as u32, mask as u32) {
        return Plan::Answer(-EINVAL);
    }
    let empty_allowed = flags & AT_EMPTY_PATH != 0;
    // The synchronization type and AT_NO_AUTOMOUNT change nothing here.
    let stat_flags = flags & (AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH);
    if path == 0 {
        return if empty_allowed {
            Plan::Stat {
                dirfd,
                name: Name::Empty,
                flags: stat_flags,
            }
        } else {
            Plan::Answer(-EFAULT)
        };
    }
    if path < FIRST_PAGE {
        return Plan::Answer(-EFAULT);
    }
    if first() != 0 {
        return Plan::Stat {
            dirfd,
            name: Name::Caller(path),
            flags: stat_flags,
        };
    }
    match (empty_allowed, dirfd == AT_FDCWD) {
        (false, _) => Plan::Answer(-ENOENT),
        (true, true) => Plan::Stat {
            dirfd,
            name: Name::Dot,
            flags: stat_flags & !AT_EMPTY_PATH,
        },
        (true, false) => Plan::Stat {
            dirfd,
            name: Name::Caller(path),
            flags: stat_flags,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: u64 = 0x4000;

    #[test]
    fn statx_is_newfstatat_of_the_same_name_in_the_statx_layout() {
        let named = |flags| plan(5, NAME, flags, 0x7ff, || b'a');
        assert_eq!(
            named(0),
            Plan::Stat {
                dirfd: 5,
                name: Name::Caller(NAME),
                flags: 0
            }
        );
        // The synchronization type and AT_NO_AUTOMOUNT are dropped.
        assert_eq!(
            named(AT_SYMLINK_NOFOLLOW | 0x800 | 0x2000),
            Plan::Stat {
                dirfd: 5,
                name: Name::Caller(NAME),
                flags: AT_SYMLINK_NOFOLLOW
            }
        );
        // statx's own checks come first: both sync types, an unknown flag,
        // the reserved mask bit.
        assert_eq!(named(0x6000), Plan::Answer(-EINVAL));
        assert_eq!(named(1), Plan::Answer(-EINVAL));
        assert_eq!(
            plan(5, NAME, 0, 0x8000_0000, || b'a'),
            Plan::Answer(-EINVAL)
        );
    }

    #[test]
    fn statx_empty_and_null_names_keep_statx_s_answers() {
        // An empty name without AT_EMPTY_PATH is ENOENT (newfstatat's EINVAL
        // in the Kernel is not statx's answer).
        assert_eq!(plan(5, NAME, 0, 0, || 0), Plan::Answer(-ENOENT));
        // The descriptor's own statistics.
        assert_eq!(
            plan(5, NAME, AT_EMPTY_PATH, 0, || 0),
            Plan::Stat {
                dirfd: 5,
                name: Name::Caller(NAME),
                flags: AT_EMPTY_PATH
            }
        );
        // AT_FDCWD with an empty name: the current directory.
        assert_eq!(
            plan(AT_FDCWD, NAME, AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW, 0, || 0),
            Plan::Stat {
                dirfd: AT_FDCWD,
                name: Name::Dot,
                flags: AT_SYMLINK_NOFOLLOW
            }
        );
        // A null name: the descriptor with AT_EMPTY_PATH, else EFAULT; a name
        // below the first page is EFAULT and is not read.
        assert_eq!(
            plan(5, 0, AT_EMPTY_PATH, 0, || unreachable!()),
            Plan::Stat {
                dirfd: 5,
                name: Name::Empty,
                flags: AT_EMPTY_PATH
            }
        );
        assert_eq!(plan(5, 0, 0, 0, || unreachable!()), Plan::Answer(-EFAULT));
        assert_eq!(
            plan(5, 0x10, AT_EMPTY_PATH, 0, || unreachable!()),
            Plan::Answer(-EFAULT)
        );
    }
}
