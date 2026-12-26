//! Names of the files mount (stage 5c, `abi::compat_connection` kind Files)
//! as the libOS spells them: the lexical absolute form of a call's name, the
//! part of it below the mount's roots, and the interpreter line of a script.

/// A native ATTACH_SELF can change a process's mount after its loader
/// opened a shared files connection. The boot index can attest that there
/// is still no workspace. Otherwise ask the Kernel before classifying the
/// name. A probe carries no file operation and cannot repeat a mutation.
#[inline]
pub fn name_scope(
    cached: u64,
    no_workspace: impl FnOnce() -> bool,
    probe: impl FnOnce() -> i64,
    discard_shared: impl FnOnce(),
) -> i64 {
    use abi::compat_connection::{FILES_KIND_SHARED_V1, FILES_KIND_WORKSPACE_V1};

    if cached == FILES_KIND_WORKSPACE_V1 || cached == FILES_KIND_SHARED_V1 && no_workspace() {
        return cached as i64;
    }
    let current = probe();
    if cached == FILES_KIND_SHARED_V1 && current != cached as i64 {
        discard_shared();
    }
    current
}

/// The lexical absolute form of `name` (relative names start at `base`,
/// itself absolute): empty components and `.` vanish, `..` goes up (never
/// past `/`), a trailing `/` is dropped. Written to `out`; its length, or
/// `None` when it does not fit or `base` is not absolute.
pub fn normalize(base: &[u8], name: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut len = 0;
    if !name.starts_with(b"/") {
        if !base.starts_with(b"/") {
            return None;
        }
        len = push_components(base, out, 0)?;
    }
    len = push_components(name, out, len)?;
    if len == 0 {
        *out.first_mut()? = b'/';
        len = 1;
    }
    Some(len)
}

/// Whether a relative name goes up from where it starts.
pub fn climbs(name: &[u8]) -> bool {
    !name.starts_with(b"/") && name.split(|byte| *byte == b'/').any(|part| part == b"..")
}

fn push_components(name: &[u8], out: &mut [u8], mut len: usize) -> Option<usize> {
    for part in name.split(|byte| *byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                while len > 0 && out[len - 1] != b'/' {
                    len -= 1;
                }
                len = len.saturating_sub(1);
            }
            part => {
                let end = len.checked_add(1 + part.len())?;
                let dest = out.get_mut(len..end)?;
                dest[0] = b'/';
                dest[1..].copy_from_slice(part);
                len = end;
            }
        }
    }
    Some(len)
}

/// The name in the files mount of a lexical absolute name, when it is one
/// of the mount's roots or below one.
pub fn files_relative(path: &[u8]) -> Option<&[u8]> {
    abi::compat_connection::files_relative_v1(path)
}

/// A lexical absolute socket address that uses a node of the shared
/// mount, as its server takes it.
pub fn shared_socket_relative(path: &[u8]) -> Option<&[u8]> {
    // Runtime endpoints, including the terminal and the display server,
    // still live in the channel table even when /run exists in the image.
    if crate::run_names::below_run(path) {
        return None;
    }
    abi::compat_connection::overlay_relative_v1(path)
}

/// Whether a lookup of the lexical absolute `path` may involve the upper
/// layer of the files mount's overlay: the bit (`set`) of the root, of a
/// directory on the way or of the name itself is in the server's table of
/// changed directories (`abi::compat_connection::WORD_CHANGED_V1`).
pub fn any_changed(path: &[u8], set: impl Fn(usize) -> bool) -> bool {
    use abi::compat_connection::{changed_bit_v1, changed_extend_v1, changed_hash_v1};
    if set(changed_bit_v1(changed_hash_v1(b"/"))) {
        return true;
    }
    let mut hash = changed_hash_v1(b"");
    for part in path.split(|b| *b == b'/').filter(|part| !part.is_empty()) {
        hash = changed_extend_v1(changed_extend_v1(hash, b"/"), part);
        if set(changed_bit_v1(hash)) {
            return true;
        }
    }
    false
}

/// The interpreter of a script whose first bytes are `head` (`#!`, the
/// interpreter's name, and at most one argument up to the line's end), as
/// Linux reads it.
pub fn interpreter(head: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let line = head.strip_prefix(b"#!")?;
    let end = line.iter().position(|byte| *byte == b'\n')?;
    let line = &line[..end];
    let blank = |byte: &u8| *byte == b' ' || *byte == b'\t';
    let start = line.iter().position(|byte| !blank(byte))?;
    let line = &line[start..];
    let split = line.iter().position(blank).unwrap_or(line.len());
    let (name, rest) = line.split_at(split);
    let rest = match rest.iter().position(|byte| !blank(byte)) {
        Some(at) => {
            let arg = &rest[at..];
            let end = arg
                .iter()
                .rposition(|byte| !blank(byte))
                .map_or(0, |at| at + 1);
            Some(&arg[..end])
        }
        None => None,
    };
    Some((name, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relative_names_with_dots_climb() {
        for name in [&b".."[..], b"../..", b"a/../../b", b"./.."] {
            assert!(climbs(name));
        }
        for name in [&b"/a/../b"[..], b"a/b", b".", b"..a/b", b"a..", b""] {
            assert!(!climbs(name));
        }
    }

    #[test]
    fn first_name_after_attach_discards_the_loader_connection_before_lookup() {
        use abi::compat_connection::{
            FILES_KIND_SHARED_V1 as SHARED, FILES_KIND_WORKSPACE_V1 as PRIVATE,
        };
        use core::cell::Cell;

        // Opening the interpreter and its imports established the shared
        // connection. ATTACH_SELF then invalidated the mapped route stamp.
        let connected = Cell::new(true);
        let probes = Cell::new(0);
        let current = name_scope(
            SHARED,
            || false,
            || {
                probes.set(probes.get() + 1);
                PRIVATE as i64
            },
            || connected.set(false),
        );
        assert_eq!(current, PRIVATE as i64);
        assert!(!connected.get());
        assert_eq!(probes.get(), 1);
        // Both chdir("/tmp") and the following stat("/home") use the
        // workspace from the outset, even when the index is unavailable.
        for path in [b"/tmp".as_slice(), b"/home"] {
            assert!(files_relative(path).is_some());
            assert_eq!(
                name_scope(current as u64, || panic!(), || panic!(), || panic!()),
                PRIVATE as i64
            );
        }
    }

    #[test]
    fn stable_shared_names_need_no_probe_and_unrelated_changes_keep_the_connection() {
        use abi::compat_connection::FILES_KIND_SHARED_V1 as SHARED;

        assert_eq!(
            name_scope(SHARED, || true, || panic!(), || panic!()),
            SHARED as i64
        );
        // A different process changed the global epoch. Ours is still shared.
        assert_eq!(
            name_scope(SHARED, || false, || SHARED as i64, || panic!()),
            SHARED as i64
        );
        let mut discarded = false;
        let again = -(abi::errno::EAGAIN as i64);
        assert_eq!(
            name_scope(SHARED, || false, || again, || discarded = true),
            again
        );
        assert!(discarded);
        assert_eq!(
            name_scope(0, || panic!(), || SHARED as i64, || panic!()),
            SHARED as i64
        );
    }

    fn norm(base: &str, name: &str) -> Option<String> {
        let mut out = [0u8; 64];
        let len = normalize(base.as_bytes(), name.as_bytes(), &mut out)?;
        Some(String::from_utf8(out[..len].to_vec()).unwrap())
    }

    #[test]
    fn names_take_their_lexical_absolute_form() {
        assert_eq!(norm("/", "tmp/a").as_deref(), Some("/tmp/a"));
        assert_eq!(norm("/tmp/x", "../y/./z/").as_deref(), Some("/tmp/y/z"));
        assert_eq!(norm("/tmp", "/root//a").as_deref(), Some("/root/a"));
        assert_eq!(norm("/", "../../..").as_deref(), Some("/"));
        assert_eq!(norm("/a", "..").as_deref(), Some("/"));
        assert_eq!(norm("/", "/").as_deref(), Some("/"));
        assert_eq!(norm("relative", "x"), None);
        let long = "x".repeat(70);
        assert_eq!(norm("/", &long), None);
    }

    #[test]
    fn only_the_roots_and_their_names_are_the_mounts() {
        assert_eq!(files_relative(b"/tmp/a"), Some(&b"tmp/a"[..]));
        assert_eq!(files_relative(b"/root"), Some(&b"root"[..]));
        assert_eq!(files_relative(b"/home/u/x"), Some(&b"home/u/x"[..]));
        assert_eq!(files_relative(b"/usr/tmp"), None);
        assert_eq!(files_relative(b"/tmpfile"), None);
        assert_eq!(files_relative(b"/"), None);
    }

    #[test]
    fn sockets_on_the_overlay_keep_file_names_apart_from_runtime_channels() {
        for path in [
            &b"/usr/lib/service"[..],
            b"/tmp/s",
            b"/root/s",
            b"/home/u/s",
            b"/runtime/s",
            b"/var/runs/s",
        ] {
            assert_eq!(shared_socket_relative(path), Some(&path[1..]), "{path:?}");
        }
        for path in [
            &b"/run/user/0/kagi-run"[..],
            b"/run",
            b"/var/run/bus",
            b"/var/run",
            b"/dev/s",
            b"/proc/s",
            b"/sys/s",
            b"/",
            b"relative",
        ] {
            assert_eq!(shared_socket_relative(path), None, "{path:?}");
        }
    }

    #[test]
    fn a_name_involves_the_upper_layer_when_a_directory_on_its_way_changed() {
        use abi::compat_connection::{changed_bit_v1, changed_hash_v1};
        let etc = changed_bit_v1(changed_hash_v1(b"/etc"));
        let set = |bit: usize| bit == etc;
        assert!(any_changed(b"/etc", set));
        assert!(any_changed(b"/etc/passwd", set));
        assert!(any_changed(b"/etc/ssl/certs/x", set));
        assert!(!any_changed(b"/usr/lib/x", set));
        assert!(!any_changed(b"/etcx", set));
        let root = changed_bit_v1(changed_hash_v1(b"/"));
        assert!(any_changed(b"/anything", |bit| bit == root));
    }

    #[test]
    fn a_script_names_its_interpreter_and_one_argument() {
        assert_eq!(
            interpreter(b"#!/bin/sh\necho"),
            Some((&b"/bin/sh"[..], None))
        );
        assert_eq!(
            interpreter(b"#! /usr/bin/env  python3 -u \nx"),
            Some((&b"/usr/bin/env"[..], Some(&b"python3 -u"[..])))
        );
        assert_eq!(interpreter(b"#!/bin/sh"), None);
        assert_eq!(interpreter(b"\x7fELF"), None);
        assert_eq!(interpreter(b"#!   \n"), None);
    }
}
