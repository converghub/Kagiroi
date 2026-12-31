//! Names of the files mount (stage 5c, `abi::compat_connection` kind Files)
//! as the libOS spells them: the lexical absolute form of a call's name, the
//! part of it below the mount's roots, and the interpreter line of a script.

use abi::compat_connection::is_errno_v1;

/// A stale connection and a lost reply can have the same errno. Only a
/// refusal at submission proves the server never saw the request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameFailure {
    Rejected(i64),
    Unanswered(i64),
}

impl NameFailure {
    /// Never present a collection error as a retryable admission failure.
    pub fn errno(self) -> i64 {
        use abi::errno::{EIO, ETIMEDOUT};
        match self {
            Self::Rejected(rc) if is_errno_v1(rc) => rc,
            Self::Unanswered(rc) if rc == -(ETIMEDOUT as i64) => rc,
            _ => -(EIO as i64),
        }
    }
}

/// A busy slot may be retried only before admission. Once the request is
/// recorded, wait for just that reply, even if collection returns EAGAIN.
pub fn submit_name(
    mut submit: impl FnMut() -> i64,
    mut wait: impl FnMut() -> bool,
    collect: impl FnOnce() -> i64,
) -> Result<(), NameFailure> {
    use abi::errno::EAGAIN;
    loop {
        match submit() {
            0 => break,
            rc if rc == -(EAGAIN as i64) && wait() => continue,
            rc if is_errno_v1(rc) => return Err(NameFailure::Rejected(rc)),
            // No proof of refusal. Do not treat a server result word as
            // permission to continue through another route.
            rc => return Err(NameFailure::Unanswered(rc)),
        }
    }
    match collect() {
        0 => Ok(()),
        rc => Err(NameFailure::Unanswered(rc)),
    }
}

/// A vfork child cannot reopen or change its parent's connection. A stale
/// admission can mean a changed root or mount. Probe only that refusal,
/// never an admitted request. A ring's ENOENT concerns the connection,
/// unlike ENOENT in the server's answer (which never comes through here).
pub fn child_name_failure(
    inherited: u64,
    failure: NameFailure,
    probe: impl FnOnce() -> i64,
) -> Option<i64> {
    use abi::compat_connection::{FILES_KIND_SHARED_V1, FILES_KIND_WORKSPACE_V1};
    use abi::errno::{EACCES, EIO, ENOENT, EPERM, ESTALE};

    let NameFailure::Rejected(mut rc) = failure else {
        return Some(failure.errno());
    };
    if rc == -(ESTALE as i64) || rc == -(ENOENT as i64) {
        rc = probe();
        if matches!(rc as u64, FILES_KIND_SHARED_V1 | FILES_KIND_WORKSPACE_V1)
            && rc as u64 != inherited
        {
            return None;
        }
    }
    if rc == -(EPERM as i64) || rc == -(EACCES as i64) {
        None
    } else if !is_errno_v1(rc) || rc == -(ESTALE as i64) || rc == -(ENOENT as i64) {
        Some(-(EIO as i64))
    } else {
        Some(rc)
    }
}

/// One name operation may change connections only after refusal before
/// submission. Pass the exact issuing pair to the consumer of the reply.
/// In particular, a child must never replace the shared connection.
pub fn request_name(
    mut connect: impl FnMut() -> Option<(u64, u64)>,
    mut issue: impl FnMut(u64, u64, &mut dyn FnMut(i64, &[u8])) -> Result<(), NameFailure>,
    answer: &mut dyn FnMut(i64, &[u8], (u64, u64)),
    inherited: impl Fn() -> Option<u64>,
    probe: impl Fn() -> i64,
    discard: impl Fn(),
    give_up: impl Fn(),
) -> Option<Result<(), i64>> {
    use abi::errno::{EIO, ENOENT, EPERM, ESTALE};

    for attempt in 0..2 {
        let issuer = connect()?;
        let mut reply = |rc, window: &[u8]| answer(rc, window, issuer);
        let failure = match issue(issuer.0, issuer.1, &mut reply) {
            Ok(()) => return Some(Ok(())),
            Err(failure) => failure,
        };
        if let Some(kind) = inherited() {
            return child_name_failure(kind, failure, probe).map(Err);
        }
        match failure {
            NameFailure::Rejected(rc) if rc == -(ESTALE as i64) && attempt == 0 => discard(),
            NameFailure::Rejected(rc) if rc == -(EPERM as i64) => {
                give_up();
                return None;
            }
            // At admission ENOENT is a missing connection, not a missing name.
            NameFailure::Rejected(rc) if rc == -(ENOENT as i64) || rc == -(ESTALE as i64) => {
                return Some(Err(-(EIO as i64)));
            }
            failure => return Some(Err(failure.errno())),
        }
    }
    Some(Err(-(EIO as i64)))
}

/// A positive Open answer is scoped to one mapped connection. Keep the
/// reference and that pair together even if another request reconnects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IssuedFile {
    connection: u64,
    pub base: u64,
    pub reference: u64,
}

impl IssuedFile {
    pub fn from_reply((connection, base): (u64, u64), result: i64) -> Result<Self, i64> {
        use abi::compat_connection::{RESULT_CHECKING_V1, RESULT_FIFO_V1, RESULT_LOWER_V1};
        match result {
            1.. => Ok(Self {
                connection,
                base,
                reference: result as u64,
            }),
            RESULT_CHECKING_V1 | RESULT_FIFO_V1 | RESULT_LOWER_V1 => Err(result),
            rc if is_errno_v1(rc) => Err(rc),
            _ => Err(-(abi::errno::EIO as i64)),
        }
    }

    /// Binding consumes the issue once. ENOENT here means an unissued or
    /// already bound reference. Only the server's name reply can mean a miss.
    pub fn bind(
        self,
        cache: bool,
        bind: impl FnOnce(u64, u64) -> i64,
        remember: impl FnOnce(i64, u64, u64),
    ) -> i64 {
        let fd = bind(self.connection, self.reference);
        if fd >= 0 {
            if cache {
                remember(fd, self.reference, self.base);
            }
            fd
        } else if fd == -(abi::errno::ENOENT as i64) || !is_errno_v1(fd) {
            -(abi::errno::EIO as i64)
        } else {
            fd
        }
    }
}

/// Claim a deferred slot before checking its sequence, while its busy bit
/// still prevents allocation. Two reclaimers must not release two different
/// occupants after observing the same late reply. A reply on another mapped
/// connection cannot settle this slot.
pub fn take_late_reply(
    window: &core::sync::atomic::AtomicU64,
    base: u64,
    arrived: impl FnOnce() -> bool,
) -> bool {
    use core::sync::atomic::Ordering;
    if base == 0
        || window
            .compare_exchange(base, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return false;
    }
    if arrived() {
        return true;
    }
    window.store(base, Ordering::Release);
    false
}

/// Resume only a server's explicit *pre-open* progress. An outstanding
/// request may still complete after a timeout, and must never be repeated.
/// Disappearing mid-check must not fall back to a different name service.
pub fn checked_open(read_only: bool, mut ask: impl FnMut(u32) -> Option<i64>) -> Option<i64> {
    use abi::compat_connection::{OPEN_PROGRESS_BYTES_V1, RESULT_CHECKING_V1};
    use abi::errno::{EAGAIN, EIO};

    let limit = if read_only { OPEN_PROGRESS_BYTES_V1 } else { 0 };
    for step in 0..1024 {
        match ask(limit) {
            Some(RESULT_CHECKING_V1) if read_only => continue,
            Some(RESULT_CHECKING_V1) => return Some(-(EIO as i64)),
            None if step != 0 => return Some(-(EIO as i64)),
            final_answer => return final_answer,
        }
    }
    // Repeated changes of the backing image cannot starve the caller.
    Some(-(EAGAIN as i64))
}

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
    fn open_binds_only_the_connection_which_returned_the_reference() {
        use NameFailure::Rejected;
        use abi::compat_connection::RESULT_CHECKING_V1;
        use abi::errno::ESTALE;
        use core::cell::Cell;

        let first = (3, 0x1000);
        let second = (9, 0x4000);
        // A read may receive progress on the old connection. Copy-up and
        // other mutations may continue only after a pre-admission refusal.
        for read_only in [false, true] {
            let current = Cell::new(first);
            let mut progress = read_only;
            let mut requests = Vec::new();
            let mut binds = Vec::new();
            let mut cached = Vec::new();
            let result = checked_open(read_only, |_| {
                let mut issued = None;
                request_name(
                    || Some(current.get()),
                    |id, base, reply| {
                        requests.push((id, base));
                        if progress {
                            progress = false;
                            reply(RESULT_CHECKING_V1, &[]);
                        } else if id == first.0 {
                            return Err(Rejected(-(ESTALE as i64)));
                        } else {
                            reply(27, &[]);
                        }
                        Ok(())
                    },
                    &mut |rc, _, issuer| issued = Some(IssuedFile::from_reply(issuer, rc)),
                    || None,
                    || panic!(),
                    || {
                        assert_eq!(current.replace(second), first);
                    },
                    || panic!(),
                )?
                .unwrap();
                // No re-query of the current connection may supply the pair.
                current.set((18, 0x9000));
                let rc = match issued.unwrap() {
                    Ok(file) => file.bind(
                        true,
                        |id, reference| {
                            binds.push((id, reference));
                            0
                        },
                        |fd, reference, base| cached.push((fd, reference, base)),
                    ),
                    Err(rc) => {
                        current.set(first);
                        rc
                    }
                };
                Some(rc)
            });
            assert_eq!(result, Some(0));
            let mut expected = vec![first, second];
            if read_only {
                expected.insert(0, first);
            }
            assert_eq!(requests, expected);
            assert_eq!(binds, [(second.0, 27)]);
            assert_eq!(cached, [(0, 27, second.1)]);
        }
    }

    #[test]
    fn a_parent_reopens_only_a_stale_rejection_never_a_lost_answer() {
        use NameFailure::{Rejected, Unanswered};
        use abi::errno::{EAGAIN, EIO, ENOENT, EPERM, ESTALE, ETIMEDOUT};
        use core::cell::Cell;

        let io = -(EIO as i64);
        let stale = -(ESTALE as i64);
        let timed_out = -(ETIMEDOUT as i64);
        for (failure, expected, count) in [
            (Rejected(stale), io, 2),
            (Rejected(-(ENOENT as i64)), io, 1),
            (Unanswered(stale), io, 1),
            (Unanswered(-(ENOENT as i64)), io, 1),
            (Unanswered(-(EAGAIN as i64)), io, 1),
            (Unanswered(-(EPERM as i64)), io, 1),
            (Unanswered(timed_out), timed_out, 1),
        ] {
            let discarded = Cell::new(0);
            let mut attempts = 0;
            let result = request_name(
                || Some((1, 0x1000)),
                |_, _, _| {
                    attempts += 1;
                    Err(failure)
                },
                &mut |_, _, _| panic!(),
                || None,
                || panic!(),
                || discarded.set(discarded.get() + 1),
                || panic!(),
            );
            assert_eq!(result, Some(Err(expected)));
            assert_eq!((attempts, discarded.get()), (count, count - 1));
        }
    }

    #[test]
    fn a_temporary_or_child_binding_does_not_replace_a_parent_entry() {
        use abi::compat_connection::{FILES_KIND_SHARED_V1, RESULT_FIFO_V1, RESULT_LOWER_V1};
        use abi::errno::{EIO, ENOENT, ESTALE};
        let pair = (12, 0x3000);
        let file = IssuedFile::from_reply(pair, 42).unwrap();
        let missing = -(ENOENT as i64);
        let io = -(EIO as i64);
        for response in [missing, RESULT_FIFO_V1, RESULT_LOWER_V1] {
            assert_eq!(IssuedFile::from_reply(pair, response), Err(response));
        }
        assert_eq!(IssuedFile::from_reply(pair, 0), Err(io));
        assert_eq!(file.bind(false, |_, _| 17, |_, _, _| panic!()), 17);
        for value in [missing, RESULT_LOWER_V1] {
            assert_eq!(file.bind(true, |_, _| value, |_, _, _| panic!()), io);
        }
        let result = request_name(
            || Some(pair),
            |_, _, _| Err(NameFailure::Rejected(-(ESTALE as i64))),
            &mut |_, _, _| panic!(),
            || Some(FILES_KIND_SHARED_V1),
            || FILES_KIND_SHARED_V1 as i64,
            || panic!(),
            || panic!(),
        );
        assert_eq!(result, Some(Err(io)));
    }

    #[test]
    fn a_child_keeps_unanswered_name_errors_even_on_the_first_open_request() {
        use abi::compat_connection::{FILES_KIND_SHARED_V1 as SHARED, RESULT_CHECKING_V1};
        use abi::errno::{EAGAIN, EBUSY, EIO, ENOENT, ENOSPC, ESTALE, ETIMEDOUT};

        for (failure, expected, probes) in [
            (ETIMEDOUT, ETIMEDOUT, 0),
            (EBUSY, EBUSY, 0),
            (EAGAIN, EAGAIN, 0),
            (ENOSPC, ENOSPC, 0),
            (EIO, EIO, 0),
            (ENOENT, EIO, 1),
            (ESTALE, EIO, 1),
        ] {
            for progress in [0, 1] {
                let (mut calls, mut measured) = (0, 0);
                let result = checked_open(true, |_| {
                    calls += 1;
                    if calls <= progress {
                        return Some(RESULT_CHECKING_V1);
                    }
                    let failed = submit_name(|| -(failure as i64), || false, || panic!());
                    child_name_failure(SHARED, failed.unwrap_err(), || {
                        measured += 1;
                        SHARED as i64
                    })
                });
                assert_eq!(result, Some(-(expected as i64)));
                assert_eq!((calls, measured), (progress + 1, probes));
            }
        }
    }

    #[test]
    fn a_child_probes_only_an_ambiguous_admission_refusal() {
        use NameFailure::Rejected;
        use abi::compat_connection::{
            FILES_KIND_SHARED_V1 as SHARED, FILES_KIND_WORKSPACE_V1 as PRIVATE,
        };
        use abi::errno::{EACCES, EBUSY, ENOENT, EPERM, ESTALE};

        for rc in [-(ESTALE as i64), -(ENOENT as i64)] {
            let stale = Rejected(rc);
            assert_eq!(child_name_failure(SHARED, stale, || PRIVATE as i64), None);
            let busy = -(EBUSY as i64);
            assert_eq!(child_name_failure(SHARED, stale, || busy), Some(busy));
            for refusal in [-(EPERM as i64), -(EACCES as i64)] {
                assert_eq!(child_name_failure(SHARED, stale, || refusal), None);
                assert_eq!(
                    child_name_failure(SHARED, Rejected(refusal), || panic!()),
                    None
                );
            }
        }
    }

    #[test]
    fn a_lost_reply_cannot_be_probed_issued_twice_or_fall_back() {
        use abi::compat_connection::FILES_KIND_SHARED_V1;
        use abi::errno::{EACCES, EAGAIN, EIO, ENOENT, EPERM, ESTALE, ETIMEDOUT};

        for code in [ESTALE, EPERM, EACCES, ENOENT, EAGAIN, ETIMEDOUT] {
            let mut submissions = [-(EAGAIN as i64), 0].into_iter();
            let (mut waits, mut collections) = (0, 0);
            let rc = -(code as i64);
            let failure = submit_name(
                || submissions.next().unwrap(),
                || {
                    waits += 1;
                    true
                },
                || {
                    collections += 1;
                    rc
                },
            )
            .unwrap_err();
            assert_eq!((waits, collections), (1, 1));
            assert_eq!(failure, NameFailure::Unanswered(rc));
            let expected = if code == ETIMEDOUT { rc } else { -(EIO as i64) };
            assert_eq!(failure.errno(), expected);
            assert_eq!(
                child_name_failure(FILES_KIND_SHARED_V1, failure, || panic!()),
                Some(expected)
            );
        }
    }

    #[test]
    fn a_server_answer_is_never_classified_as_a_ring_refusal() {
        use abi::compat_connection::RESULT_LOWER_V1;
        use abi::errno::{ENOENT, EPERM, ESTALE};
        for reply in [
            -(ENOENT as i64),
            -(EPERM as i64),
            -(ESTALE as i64),
            RESULT_LOWER_V1,
            73,
        ] {
            let result = checked_open(true, |_| {
                submit_name(|| 0, || panic!(), || 0).unwrap();
                Some(reply)
            });
            assert_eq!(result, Some(reply));
        }
    }

    #[test]
    fn malformed_transport_words_cannot_request_a_lower_lookup_or_progress() {
        use abi::compat_connection::{FILES_KIND_SHARED_V1, RESULT_CHECKING_V1, RESULT_LOWER_V1};
        use abi::errno::{EIO, ESTALE};
        let io = Some(-(EIO as i64));
        for word in [RESULT_LOWER_V1, RESULT_CHECKING_V1, 42] {
            let bad = submit_name(|| word, || panic!(), || panic!()).unwrap_err();
            assert_eq!(bad, NameFailure::Unanswered(word));
            assert_eq!(
                child_name_failure(FILES_KIND_SHARED_V1, bad, || panic!()),
                io
            );
            let stale = NameFailure::Rejected(-(ESTALE as i64));
            assert_eq!(child_name_failure(FILES_KIND_SHARED_V1, stale, || word), io);
        }
    }

    #[test]
    fn a_late_reply_reclaims_only_its_own_window_and_only_once() {
        use core::sync::atomic::{AtomicU64, Ordering};
        let held = AtomicU64::new(0x1000);
        let claim = |ready| take_late_reply(&held, 0x1000, || ready);
        assert!(!take_late_reply(&held, 0x2000, || panic!()));
        assert!(!claim(false));
        assert_eq!(held.load(Ordering::Acquire), 0x1000);
        assert!(take_late_reply(&held, 0x1000, || {
            assert!(!claim(true));
            true
        }));
        assert_eq!(held.load(Ordering::Acquire), 0);
        assert!(!claim(true));
    }

    #[test]
    fn only_a_progress_reply_before_issue_can_continue_a_read_open() {
        use abi::compat_connection::{OPEN_PROGRESS_BYTES_V1, RESULT_CHECKING_V1};
        use abi::errno::{EAGAIN, EIO, ETIMEDOUT};
        for final_value in [
            None,
            Some(101),
            Some(-(ETIMEDOUT as i64)),
            Some(-(EAGAIN as i64)),
        ] {
            for read in [true, false] {
                let mut attempts = 0;
                let result = checked_open(read, |asked| {
                    attempts += 1;
                    assert_eq!(asked == OPEN_PROGRESS_BYTES_V1, read);
                    final_value
                });
                assert_eq!((result, attempts), (final_value, 1));
            }
        }
        let mut replies = [Some(RESULT_CHECKING_V1), Some(44)].into_iter();
        assert_eq!(checked_open(true, |_| replies.next().unwrap()), Some(44));
        let mut replies = [Some(RESULT_CHECKING_V1), None].into_iter();
        assert_eq!(
            checked_open(true, |_| replies.next().unwrap()),
            Some(-(EIO as i64))
        );
        let mut calls = 0;
        let mut progress = |_| {
            calls += 1;
            Some(RESULT_CHECKING_V1)
        };
        assert_eq!(checked_open(false, &mut progress), Some(-(EIO as i64)));
        assert_eq!(checked_open(true, &mut progress), Some(-(EAGAIN as i64)));
        assert_eq!(calls, 1025);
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
