//! A changed root (stage 5c-2r): the names a jailed Linux process sees.
//!
//! Kagiroi admits one chroot, Chromium's: a helper sharing the filesystem
//! context changes the root to its own descriptor-information directory
//! (`/proc/self/fdinfo`) and exits, which leaves the root empty. The Kernel
//! keeps the fact (`abi::proc_self::OP_ROOT_V1`), the admission and what a
//! jail must not reach, and resolves no name for a jailed caller. Its libOS
//! answers every name here: the root itself is an empty directory (mode
//! 0500); a name below it in the form of a descriptor number is EACCES (what
//! the directory described was never the jail's to read, stage 5d-2); every
//! other name is ENOENT. `.` and `..` stay at the root. A relative name is
//! the root's once the current directory was changed to it, EACCES before
//! (that directory is outside the root); getcwd is then `/`, else ENOENT.
//! chroot itself names `/proc/self/fdinfo` (or `/proc/<own id>/fdinfo`) of
//! the caller; any other name is ENOENT, as the Kernel answered.

pub use abi::linux_entry::{
    NR_CHDIR, NR_CHROOT, NR_FACCESSAT, NR_FACCESSAT2, NR_GETCWD, NR_NEWFSTATAT, NR_OPENAT,
    NR_READLINKAT, NR_STATX,
};

const ENOENT: i64 = 2;
const EACCES: i64 = 13;
const EINVAL: i64 = 22;
const ERANGE: i64 = 34;
const ENOSYS: i64 = 38;

pub const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
const AT_EACCESS: u64 = 0x200;
const AT_NO_AUTOMOUNT: u64 = 0x800;
pub const AT_EMPTY_PATH: u64 = 0x1000;

/// Open flags the root's directory accepts (read-only access): the
/// installed descriptor's own.
const OPEN_FLAGS: u64 = abi::proc_self::INSTALL_OPEN_FLAGS_V1 as u64;
/// The root's permissions.
pub const ROOT_MODE: u32 = 0o500;
/// The label of the root's installed directory (`OP_INSTALL_V1`).
pub const ROOT_LABEL: &[u8] = b"/";

/// The name calls of a jailed caller answered here.
pub fn owns(nr: u64) -> bool {
    abi::linux_entry::name_form(nr).is_some()
}

/// What a name is below the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name {
    /// No byte at all.
    Empty,
    /// The root itself (`/`, `.`, `..`, `/./..`, ...).
    Root,
    /// A descriptor number's form: the first component a decimal number.
    Entry,
    /// Anything else.
    Missing,
}

/// A name read byte by byte (a NUL ends it, the caller stops there): only
/// its first component other than `.` and `..` matters.
#[derive(Clone, Copy, Debug)]
pub struct Walk {
    found: Option<Name>,
    bytes: usize,
    len: usize,
    digits: bool,
    lead_zero: bool,
    dots: bool,
}

impl Default for Walk {
    fn default() -> Self {
        Self::new()
    }
}

impl Walk {
    pub const fn new() -> Self {
        Self {
            found: None,
            bytes: 0,
            len: 0,
            digits: true,
            lead_zero: false,
            dots: true,
        }
    }

    /// Whether the name is decided already (later bytes change nothing).
    pub fn decided(&self) -> bool {
        self.found.is_some()
    }

    pub fn push(&mut self, byte: u8) {
        self.bytes += 1;
        if self.found.is_some() {
            return;
        }
        if byte == b'/' {
            self.component();
            return;
        }
        if self.len == 0 {
            self.lead_zero = byte == b'0';
        }
        self.len += 1;
        self.digits &= byte.is_ascii_digit();
        self.dots &= byte == b'.';
    }

    fn component(&mut self) {
        let len = core::mem::replace(&mut self.len, 0);
        let (digits, lead_zero, dots) = (self.digits, self.lead_zero, self.dots);
        (self.digits, self.lead_zero, self.dots) = (true, false, true);
        if len == 0 || (dots && len <= 2) {
            return;
        }
        let number = digits && (len == 1 || !lead_zero) && len <= 10;
        self.found = Some(if number { Name::Entry } else { Name::Missing });
    }

    pub fn finish(mut self) -> Name {
        if self.bytes == 0 {
            return Name::Empty;
        }
        self.component();
        self.found.unwrap_or(Name::Root)
    }
}

pub fn resolve(name: &[u8]) -> Name {
    let mut walk = Walk::new();
    for &b in name {
        walk.push(b);
    }
    walk.finish()
}

/// Where a name is looked up from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// An absolute name.
    Absolute,
    /// A relative name from the current directory (inside the root or not).
    Cwd { inside: bool },
    /// A relative name through a descriptor of the root's own directory.
    Root,
}

/// What a jailed caller's name call does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The call's value (0 or a negated errno).
    Answer(i64),
    /// Write `root_stat()` (newfstatat) or its statx form (statx).
    Stat,
    /// Install the root's empty listing with these open flags.
    Open(u64),
    /// chdir: the current directory is the root from now on.
    EnterRoot,
    /// chroot: the Kernel's admission (it never changes a changed root).
    Admit,
}

/// A name call `nr` of a jailed caller: `c` and `d` are its third and
/// fourth arguments. The arguments are checked first, as Linux does.
pub fn decide(nr: u64, base: Base, name: Name, c: u64, d: u64) -> Step {
    let invalid = match nr {
        NR_FACCESSAT => c & !7 != 0,
        NR_FACCESSAT2 => {
            c & !7 != 0 || d & !(AT_SYMLINK_NOFOLLOW | AT_EACCESS | AT_EMPTY_PATH) != 0
        }
        NR_NEWFSTATAT => d & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT) != 0,
        NR_STATX => !abi::linux_statx::valid_request(c as u32, d as u32),
        _ => false,
    };
    if invalid {
        return Step::Answer(-EINVAL);
    }
    if name == Name::Empty {
        return Step::Answer(-ENOENT);
    }
    if base == (Base::Cwd { inside: false }) {
        // The current directory is outside the root: nothing is reached
        // through it.
        return Step::Answer(if nr == NR_CHDIR { -ENOENT } else { -EACCES });
    }
    match name {
        Name::Empty | Name::Missing => Step::Answer(-ENOENT),
        Name::Entry => Step::Answer(-EACCES),
        Name::Root => match nr {
            NR_OPENAT if c & !OPEN_FLAGS != 0 => Step::Answer(-EACCES),
            NR_OPENAT => Step::Open(c),
            NR_FACCESSAT | NR_FACCESSAT2 if c & 2 != 0 => Step::Answer(-EACCES),
            NR_FACCESSAT | NR_FACCESSAT2 => Step::Answer(0),
            NR_NEWFSTATAT | NR_STATX => Step::Stat,
            NR_READLINKAT => Step::Answer(-EINVAL),
            NR_CHDIR => Step::EnterRoot,
            NR_CHROOT => Step::Admit,
            _ => Step::Answer(-ENOSYS),
        },
    }
}

/// getcwd of a jailed caller: the bytes to copy, or a negated errno.
pub fn getcwd(inside: bool, size: u64) -> Result<&'static [u8], i64> {
    if !inside {
        Err(-ENOENT)
    } else if size < 2 {
        Err(-ERANGE)
    } else {
        Ok(b"/\0")
    }
}

/// The root's `struct stat` (the same as the Kernel's for its installed
/// directory, `build_stat` of the label `/`).
pub fn root_stat() -> [u8; 128] {
    let mode = 0o040000 | ROOT_MODE;
    abi::linux_stat::Stat::new(mode, 2, 0, abi::boot_view::path_inode(ROOT_LABEL)).to_le_bytes()
}

/// Whether chroot's `name` is the caller's own descriptor-information
/// directory (`leader`: its thread group's id as it sees it).
pub fn chroot_target(name: &[u8], leader: u32) -> bool {
    let mut parts = name.split(|&b| b == b'/').filter(|p| !p.is_empty());
    parts.next() == Some(b"proc")
        && parts.next().is_some_and(|p| {
            p == b"self"
                || core::str::from_utf8(p)
                    .ok()
                    .and_then(|s| s.parse::<u32>().ok())
                    == Some(leader)
        })
        && parts.next() == Some(b"fdinfo")
        && parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_component_past_dots_decides_a_name() {
        for root in [&b"/"[..], b".", b"..", b"/./..//", b"/../../.", b"./"] {
            assert_eq!(resolve(root), Name::Root, "{root:?}");
        }
        for entry in [
            &b"/3"[..],
            b"/0",
            b"3",
            b"/../12/x",
            b"/7/",
            b"./1234567890",
        ] {
            assert_eq!(resolve(entry), Name::Entry, "{entry:?}");
        }
        for missing in [
            &b"/proc"[..],
            b"/proc/self/fdinfo",
            b"/dev/urandom",
            b"/01",
            b"/12345678901",
            b"/...",
            b"/3a",
            b"etc/passwd",
            b"/../etc",
        ] {
            assert_eq!(resolve(missing), Name::Missing, "{missing:?}");
        }
        assert_eq!(resolve(b""), Name::Empty);
    }

    #[test]
    fn nothing_outside_the_root_is_reached_by_dots_or_any_name() {
        // `..` stays at the root; a link has nowhere to point: no name
        // resolves to anything but the root, an entry or nothing.
        for name in [&b"/../.."[..], b"../../../etc/passwd", b"/proc/1/root"] {
            let step = decide(NR_OPENAT, Base::Absolute, resolve(name), 0, 0);
            assert!(matches!(step, Step::Open(_) | Step::Answer(_)), "{name:?}");
            if resolve(name) != Name::Root {
                assert_eq!(step, Step::Answer(-ENOENT), "{name:?}");
            }
        }
    }

    #[test]
    fn the_root_is_an_empty_read_only_directory() {
        let root = |nr, c, d| decide(nr, Base::Absolute, Name::Root, c, d);
        assert_eq!(root(NR_OPENAT, 0o2040000, 0), Step::Open(0o2040000));
        // O_DIRECT is no flag of the root's directory.
        assert_eq!(root(NR_OPENAT, 0o200000, 0), Step::Answer(-EACCES));
        // Write access, creation, O_PATH: EACCES, as the Kernel answered.
        for flags in [1, 2, 0o100, 0o10000000] {
            assert_eq!(
                root(NR_OPENAT, flags, 0),
                Step::Answer(-EACCES),
                "{flags:o}"
            );
        }
        assert_eq!(root(NR_FACCESSAT, 5, 0), Step::Answer(0));
        assert_eq!(root(NR_FACCESSAT, 2, 0), Step::Answer(-EACCES));
        assert_eq!(root(NR_FACCESSAT, 8, 0), Step::Answer(-EINVAL));
        assert_eq!(root(NR_FACCESSAT2, 4, 0x4000), Step::Answer(-EINVAL));
        assert_eq!(root(NR_NEWFSTATAT, 0, AT_SYMLINK_NOFOLLOW), Step::Stat);
        assert_eq!(root(NR_NEWFSTATAT, 0, 0x4000), Step::Answer(-EINVAL));
        assert_eq!(root(NR_STATX, 0, 0x7ff), Step::Stat);
        assert_eq!(root(NR_READLINKAT, 0, 64), Step::Answer(-EINVAL));
        assert_eq!(root(NR_CHDIR, 0, 0), Step::EnterRoot);
        assert_eq!(root(NR_CHROOT, 0, 0), Step::Admit);
        let st = abi::linux_stat::Stat::new(0o040500, 2, 0, abi::boot_view::path_inode(b"/"));
        assert_eq!(root_stat(), st.to_le_bytes());
    }

    #[test]
    fn a_descriptor_entry_is_refused_and_other_names_are_missing() {
        for nr in [
            NR_OPENAT,
            NR_FACCESSAT,
            NR_NEWFSTATAT,
            NR_READLINKAT,
            NR_CHDIR,
            NR_CHROOT,
        ] {
            assert_eq!(
                decide(nr, Base::Absolute, Name::Entry, 0, 0),
                Step::Answer(-EACCES)
            );
            assert_eq!(
                decide(nr, Base::Root, Name::Missing, 0, 0),
                Step::Answer(-ENOENT)
            );
            assert_eq!(
                decide(nr, Base::Absolute, Name::Empty, 0, 0),
                Step::Answer(-ENOENT)
            );
        }
    }

    #[test]
    fn a_relative_name_is_the_roots_only_once_the_current_directory_is() {
        let outside = Base::Cwd { inside: false };
        let inside = Base::Cwd { inside: true };
        assert_eq!(
            decide(NR_NEWFSTATAT, outside, Name::Root, 0, 0),
            Step::Answer(-EACCES)
        );
        assert_eq!(
            decide(NR_CHDIR, outside, Name::Root, 0, 0),
            Step::Answer(-ENOENT)
        );
        assert_eq!(decide(NR_NEWFSTATAT, inside, Name::Root, 0, 0), Step::Stat);
        assert_eq!(
            decide(NR_CHDIR, Base::Absolute, Name::Root, 0, 0),
            Step::EnterRoot
        );
        assert_eq!(getcwd(false, 64), Err(-ENOENT));
        assert_eq!(getcwd(true, 1), Err(-ERANGE));
        assert_eq!(getcwd(true, 2), Ok(&b"/\0"[..]));
    }

    #[test]
    fn chroot_names_only_the_callers_own_descriptor_information_directory() {
        for own in [
            &b"/proc/self/fdinfo"[..],
            b"/proc/self/fdinfo/",
            b"//proc//7//fdinfo",
            b"proc/self/fdinfo",
        ] {
            assert!(chroot_target(own, 7), "{own:?}");
        }
        for other in [
            &b"/proc/8/fdinfo"[..],
            b"/proc/self/fd",
            b"/proc/self/fdinfo/3",
            b"/",
            b"/tmp",
            b"/proc/thread-self/fdinfo",
        ] {
            assert!(!chroot_target(other, 7), "{other:?}");
        }
    }

    #[test]
    fn the_calls_answered_are_the_name_calls() {
        for nr in [17, 48, 49, 51, 56, 78, 79, 291, 439] {
            assert!(owns(nr), "{nr}");
        }
        for nr in [43, 50, 61, 80, 221] {
            assert!(!owns(nr), "{nr}");
        }
    }
}
