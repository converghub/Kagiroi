//! An exec of `/proc/self/exe` names the running image (stage B6-1; the
//! rules and their limits are in `linux_libos::own_image`).
//!
//! The image keeps its own `AT_EXECFN` at its entry. The application's
//! `execve` reaches the libOS through the redirect, after any Linux syscall
//! filter judged it; the libOS issues the call of the same number with the
//! kept name, which the filter judges again.
use linux_libos::own_image::{self as rules, PATH_BYTES};

use super::Global;

struct Kept {
    /// The name with its NUL; meaningful only when `len` is not 0.
    path: [u8; PATH_BYTES],
    len: usize,
}

/// Written once at the entry (one thread, before the dynamic linker), then
/// only read: by every thread and by a vfork child, which runs this image.
static KEPT: Global<Kept> = Global::new(Kept {
    path: [0; PATH_BYTES],
    len: 0,
});

/// At the image's entry: keep the name at `AT_EXECFN` (`None` when the
/// auxiliary vector has none).
pub(super) fn keep(at_execfn: Option<u64>) {
    let Some(name) = at_execfn.filter(|&name| name >= 0x1000) else {
        return;
    };
    let kept = KEPT.get();
    // SAFETY: one thread before the dynamic linker; the name is on the
    // initial stack the loader built, and no byte past its NUL (or
    // PATH_BYTES) is read.
    unsafe {
        (*kept).len = rules::keep(
            |i| ((name + i as u64) as *const u8).read_volatile(),
            &mut (*kept).path,
        )
        .unwrap_or(0);
    }
}

/// The kept name (its address, NUL-terminated, and length), when there is
/// one: `/proc/self/exe` reads as it (stage 5d-1, `procself.rs`).
pub(super) fn kept() -> Option<(u64, usize)> {
    let kept = KEPT.get();
    // SAFETY: written only at the entry, before any application code.
    unsafe { ((*kept).len != 0).then(|| ((&raw const (*kept).path) as u64, (*kept).len)) }
}

/// The path argument of the exec call `nr` the libOS issues for the
/// application's `path`.
pub(super) fn exec_path(nr: u64, path: u64) -> u64 {
    let kept = KEPT.get();
    // SAFETY: written only at the entry, before any application code.
    let own = unsafe { ((*kept).len != 0).then(|| (&raw const (*kept).path) as u64) };
    rules::exec_path(nr, path, own, || {
        // SAFETY: the caller's path; no byte past a mismatch or the NUL is
        // read (a fault is the caller's, as for the other calls the libOS
        // serves).
        path >= 0x1000
            && rules::names_own_image(|i| unsafe {
                ((path + i as u64) as *const u8).read_volatile()
            })
    })
}
