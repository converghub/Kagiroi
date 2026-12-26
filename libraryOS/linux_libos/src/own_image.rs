//! An exec of `/proc/self/exe` (`image/own_image.rs`, stage B6-1): the
//! rules, tested on the host.
//!
//! Linux resolves `/proc/self/exe` to the running image's executable, so an
//! exec of that name runs the same image again (Chromium starts its child
//! processes this way). The image replacement resolves no `/proc` name; the
//! libOS instead names the running image's own path, which it keeps from the
//! image's `AT_EXECFN`. The image loader (IOOS) sets `AT_EXECFN` to the
//! resolved absolute path of the executable it loaded for an exec, and the
//! Kernel records the same absolute name as the image's executable path.
//!
//! Only the exact name `/proc/self/exe` is replaced. A relative name,
//! `/proc/thread-self/exe` and `/proc/<pid>/exe` go to the Kernel unchanged.
//! Each image keeps its own copy at its entry, so a later exec never names
//! the previous image; a forked child has its parent's copy (the same
//! image), and a vfork child, which runs its parent's image until it execs,
//! reads its parent's.

/// The `execve` number: the only exec whose path the libOS replaces
/// (`execveat` has no Kernel handler).
pub const NR_EXECVE: u64 = 221;
/// The name an exec uses for the running image.
pub const PROC_SELF_EXE: &[u8] = b"/proc/self/exe";
/// Bytes of a kept path, its NUL included (Linux's `PATH_MAX`).
pub const PATH_BYTES: usize = 4096;

/// Copies the NUL-terminated name whose `i`-th byte `byte(i)` reads into
/// `out`, NUL included, and returns its length without the NUL. `None`
/// (the image keeps no name) when the name is empty, is not absolute, or has
/// no NUL within `out.len()` bytes. Reads no byte past the NUL, a leading
/// byte other than `/`, or `out.len()`.
pub fn keep(byte: impl Fn(usize) -> u8, out: &mut [u8]) -> Option<usize> {
    for (i, slot) in out.iter_mut().enumerate() {
        let b = byte(i);
        if i == 0 && b != b'/' {
            return None;
        }
        *slot = b;
        if b == 0 {
            return Some(i);
        }
    }
    None
}

/// Whether the NUL-terminated name whose `i`-th byte `byte(i)` reads is
/// exactly `/proc/self/exe`. Reads no byte past the first mismatch.
pub fn names_own_image(byte: impl Fn(usize) -> u8) -> bool {
    PROC_SELF_EXE
        .iter()
        .enumerate()
        .all(|(i, &want)| byte(i) == want)
        && byte(PROC_SELF_EXE.len()) == 0
}

/// The path an exec call `nr` of `path` is issued with: `kept` (a kept name
/// with its NUL) when the call is `execve` and `path` names the running
/// image exactly, otherwise `path` itself. `named` tells whether the
/// caller's path is exactly `/proc/self/exe` (see [`names_own_image`]); it is
/// asked only for an `execve` while a name is kept.
pub fn exec_path(nr: u64, path: u64, kept: Option<u64>, named: impl FnOnce() -> bool) -> u64 {
    match kept {
        Some(own) if nr == NR_EXECVE && named() => own,
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    /// Bytes read like memory: a read past the end is a fault, and the
    /// furthest byte read is counted.
    struct Memory<'a> {
        bytes: &'a [u8],
        furthest: Cell<usize>,
    }

    impl<'a> Memory<'a> {
        fn new(bytes: &'a [u8]) -> Self {
            Self {
                bytes,
                furthest: Cell::new(0),
            }
        }

        fn byte(&self, i: usize) -> u8 {
            assert!(i < self.bytes.len(), "read past the mapped bytes at {i}");
            self.furthest.set(self.furthest.get().max(i + 1));
            self.bytes[i]
        }
    }

    fn keep_from(bytes: &[u8], out: &mut [u8]) -> (Option<usize>, usize) {
        let memory = Memory::new(bytes);
        (keep(|i| memory.byte(i), out), memory.furthest.get())
    }

    fn named(bytes: &[u8]) -> (bool, usize) {
        let memory = Memory::new(bytes);
        (names_own_image(|i| memory.byte(i)), memory.furthest.get())
    }

    #[test]
    fn an_absolute_name_is_kept_with_its_nul() {
        let mut out = [0xffu8; PATH_BYTES];
        let (kept, read) = keep_from(b"/opt/chromium/chrome\0trailing", &mut out);
        assert_eq!(kept, Some(20));
        assert_eq!(read, 21, "no byte past the NUL");
        assert_eq!(&out[..21], b"/opt/chromium/chrome\0");
    }

    #[test]
    fn a_name_that_does_not_fit_with_its_nul_is_not_kept() {
        let mut out = [0u8; PATH_BYTES];
        let mut long = vec![b'a'; PATH_BYTES + 8];
        long[0] = b'/';
        assert_eq!(keep_from(&long, &mut out), (None, PATH_BYTES));

        // The longest name that fits: PATH_BYTES - 1 bytes and the NUL.
        let mut fits = vec![b'b'; PATH_BYTES];
        fits[0] = b'/';
        fits[PATH_BYTES - 1] = 0;
        assert_eq!(
            keep_from(&fits, &mut out),
            (Some(PATH_BYTES - 1), PATH_BYTES)
        );
        assert_eq!(out[PATH_BYTES - 1], 0);
    }

    #[test]
    fn an_empty_or_relative_name_is_not_kept() {
        let mut out = [0u8; PATH_BYTES];
        assert_eq!(keep_from(b"\0", &mut out), (None, 1));
        assert_eq!(
            keep_from(b"chrome\0", &mut out),
            (None, 1),
            "only the leading byte is read"
        );
        assert_eq!(keep_from(b"./chrome\0", &mut out), (None, 1));
        assert_eq!(keep(|_| unreachable!(), &mut []), None);
    }

    #[test]
    fn only_the_exact_name_names_the_running_image() {
        assert_eq!(named(b"/proc/self/exe\0"), (true, 15));
        for other in [
            &b"/proc/self/exe/\0"[..],
            b"/proc/self/exe2\0",
            b"/proc/self/ex\0",
            b"proc/self/exe\0",
            b"./proc/self/exe\0",
            b"//proc/self/exe\0",
            b"/proc//self/exe\0",
            b"/proc/thread-self/exe\0",
            b"/proc/1/exe\0",
            b"/proc/self/cwd\0",
            b"\0",
        ] {
            assert!(!named(other).0, "{other:?}");
        }
    }

    #[test]
    fn a_mismatch_stops_the_read() {
        assert_eq!(
            named(b"/usr/bin/python3\0"),
            (false, 2),
            "stops at the first differing byte"
        );
        // A shorter name is read up to its NUL only.
        assert_eq!(named(b"/proc/self/e\0"), (false, 13));
    }

    #[test]
    fn execve_of_the_exact_name_is_issued_with_the_kept_name() {
        let kept = 0x3_31f2_0000u64;
        let path = 0x7fff_0000u64;
        assert_eq!(exec_path(NR_EXECVE, path, Some(kept), || true), kept);
        assert_eq!(exec_path(NR_EXECVE, path, Some(kept), || false), path);
    }

    #[test]
    fn without_a_kept_name_or_for_another_call_the_path_is_unchanged() {
        let path = 0x7fff_0000u64;
        assert_eq!(
            exec_path(NR_EXECVE, path, None, || panic!("not read")),
            path
        );
        // execveat (281) and every other number: the caller's own path.
        for nr in [281u64, 56, 79, 0] {
            assert_eq!(
                exec_path(nr, path, Some(1), || panic!("not read")),
                path,
                "nr {nr}"
            );
        }
    }
}
