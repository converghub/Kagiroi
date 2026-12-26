//! The extended-attribute reads (getxattr, lgetxattr, fgetxattr, listxattr,
//! llistxattr, flistxattr; rules in `linux_libos::linux_values`): the file is
//! looked up the way a stat looks it up, through this dispatch (so the
//! libOS's own names and a vfork child are served as a stat is), then no
//! attribute is there. The Kernel has no handler for these.
use linux_libos::linux_values::{self as rules, XattrLookup};

use super::random::{NR_FSTAT, NR_NEWFSTATAT};

const AT_FDCWD: u64 = -100i64 as u64;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;

pub(super) fn owns(nr: u64) -> bool {
    rules::xattr_lookup(nr).is_some()
}

/// `a` is the path or the descriptor; the name, buffer and size are not
/// read (no attribute is ever there).
pub(super) fn call(nr: u64, a: u64, judged: bool) -> i64 {
    // `struct stat` is 128 bytes on aarch64.
    let mut stat = [0u64; 16];
    let out = (&raw mut stat) as u64;
    let found = match rules::xattr_lookup(nr) {
        Some(XattrLookup::Fd) => super::dispatch(NR_FSTAT, a, out, 0, 0, 0, 0, judged),
        Some(XattrLookup::Link) => super::dispatch(
            NR_NEWFSTATAT,
            AT_FDCWD,
            a,
            out,
            AT_SYMLINK_NOFOLLOW,
            0,
            0,
            judged,
        ),
        Some(XattrLookup::Path) => {
            super::dispatch(NR_NEWFSTATAT, AT_FDCWD, a, out, 0, 0, 0, judged)
        }
        None => return -38,
    };
    rules::xattr_answer(nr, found.min(0))
}
