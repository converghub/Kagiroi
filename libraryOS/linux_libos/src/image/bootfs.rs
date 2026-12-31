//! Boot names answered from the Kernel's read-only boot index (stages 5c-2
//! and 5c-3, `abi::boot_view`).
//!
//! On its first name call the libOS asks the Kernel for the index
//! (`OP_MAP_V1`); a process the Kernel refuses (a filter, a changed root, a
//! stale workspace) keeps the ordinary calls. A process with restricted
//! credentials (the browser and what it forks or execs) sees the boot
//! filesystem as the Kernel's public root shows it to others. A process with
//! the initial credentials (`MAP_FLAG_INITIAL_CREDENTIALS_V1`: `run`, the
//! shells, codex, the probes) sees it as the initial root: every node,
//! including the ones the Kernel made, with the read-only filesystem's
//! errors (EROFS, EISDIR, EEXIST, ENXIO), ELOOP past eight links, its
//! relative names taken from the Kernel's current directory or the name the
//! Kernel recorded for a directory descriptor, and the boot loader's
//! `/lib`→`/usr/lib` and `/tls/` aliases of an open.
//!
//! With the index, newfstatat, statx, faccessat, faccessat2, readlinkat and
//! openat are answered here, and openat opens the entry it finds by index
//! (`OP_OPEN_NODE_V1`). An empty name with AT_EMPTY_PATH asks for the
//! attributes of the held boot descriptor. Other cases use the ordinary
//! call with its original arguments: an empty name without a boot
//! descriptor, a relative name with restricted credentials and a workspace
//! or a directory descriptor without archive custody, a name a mark sends back (another route
//! owns it, or the boot filesystem changed there, such as a bound socket or
//! a published private file), flags the index does not
//! answer, a permission denial preceded by a possible workspace lookup, more
//! than eight links of restricted credentials, a long or non-UTF-8 name, and
//! an entry the Kernel no longer has.
//!
//! A boot lookup prepares the output here and asks the Kernel to copy it
//! within the caller's address space. A bad destination returns EFAULT.
//! The caller supplies a readable name. An address in the first page is
//! deferred to the Kernel for EFAULT.
//!
//! Before a Linux syscall filter, a chroot, or a clone that may share the
//! filesystem context with another process, the index is given up for good
//! and the calls in flight drain (the Kernel then removes the window). After
//! a credential change the index is asked for again. A vfork child uses the
//! ordinary calls.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::boot_view::{self as index, AT_EMPTY_PATH, AT_SYMLINK_NOFOLLOW, Resolution, STAT_FLAGS};
pub(super) use abi::linux_entry::{NR_CHROOT, NR_READLINKAT};
use abi::linux_entry::{NR_GETCWD, NR_STATX};

use super::{eventfd, svc6};

const NR_SELF: u64 = abi::syscall::SYS_EXO_BOOT_VIEW_V1 as u64;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const EPERM: i64 = 1;
const EACCES: i64 = 13;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const ENOSYS: i64 = 38;
const ESTALE: i64 = 116;
const ENAMETOOLONG: u16 = 36;
const ENOENT: u16 = 2;
const AT_FDCWD: u64 = -100i64 as u64;
/// The open flags answered here: access mode, creation and truncation
/// (refused on the read-only filesystem) and what OPEN_NODE admits.
const OPEN_ANSWERED: u32 =
    3 | index::O_CREAT | index::O_EXCL | index::O_TRUNC | index::OPEN_FLAGS_INITIAL_V1;

const UNKNOWN: u64 = 0;
const NONE: u64 = 1;
/// UNKNOWN, NONE or the address of the mapped index.
static STATE: AtomicU64 = AtomicU64::new(UNKNOWN);
static LENGTH: AtomicU64 = AtomicU64::new(0);
/// MAP flags (high half) and the epoch they apply to kept in one atomic.
static ROUTE_STAMP: AtomicU64 = AtomicU64::new(0);
/// Set before a filter, a chroot or a shared filesystem context: never again.
static GONE: AtomicU32 = AtomicU32::new(0);
/// Lookups reading the index now.
static IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
/// Map attempts that failed for a moment, and how many are made.
static RETRIES: AtomicU32 = AtomicU32::new(0);
const MAX_RETRIES: u32 = 16;

fn map() {
    let mut info = [0u8; index::MAP_INFO_BYTES_V1];
    let ret = svc6(
        NR_SELF,
        index::OP_MAP_V1,
        (&raw mut info) as u64,
        info.len() as u64,
        0,
        0,
        0,
    );
    let granted = (ret == 0)
        .then(|| index::MapInfoV1::from_bytes(&info))
        .filter(|i| {
            i.address > NONE
                && (index::HEADER_BYTES..=index::MAX_VIEW_BYTES).contains(&(i.length as usize))
        });
    match granted {
        Some(i) if GONE.load(Ordering::Acquire) == 0 => {
            LENGTH.store(i.length, Ordering::Release);
            ROUTE_STAMP.store(
                u64::from(i.flags) << 32 | u64::from(i.epoch),
                Ordering::Release,
            );
            let _ = STATE.compare_exchange(UNKNOWN, i.address, Ordering::AcqRel, Ordering::Acquire);
        }
        // A refusal stays until the credentials change; a moment's failure
        // (the address space busy, memory short) is retried a few times.
        _ if ret != 0
            && !matches!(-ret, EPERM | ENOSYS | ESTALE | EINVAL | EFAULT)
            && RETRIES.fetch_add(1, Ordering::AcqRel) < MAX_RETRIES => {}
        _ => {
            let _ = STATE.compare_exchange(UNKNOWN, NONE, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

/// The index, held against a drop until `release`.
fn acquire() -> Option<(index::View, u64)> {
    if GONE.load(Ordering::Acquire) != 0 || eventfd::filtered() {
        return None;
    }
    let mut state = STATE.load(Ordering::Acquire);
    if state == UNKNOWN {
        map();
        state = STATE.load(Ordering::Acquire);
    }
    if state == NONE || state == UNKNOWN {
        return None;
    }
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    if STATE.load(Ordering::SeqCst) != state || GONE.load(Ordering::SeqCst) != 0 {
        release();
        return None;
    }
    // SAFETY: mapped by the Kernel; a drop waits for this lookup.
    let Some(view) =
        (unsafe { index::View::new(state as *const u8, LENGTH.load(Ordering::Acquire) as usize) })
    else {
        release();
        let _ = STATE.compare_exchange(state, NONE, Ordering::AcqRel, Ordering::Acquire);
        return None;
    };
    let stamp = ROUTE_STAMP.load(Ordering::Acquire);
    if view.epoch() != stamp as u32 {
        // The workspace attachment changed: ask again, answer this call the
        // ordinary way.
        release();
        let _ = STATE.compare_exchange(state, UNKNOWN, Ordering::AcqRel, Ordering::Acquire);
        return None;
    }
    Some((view, stamp))
}

fn release() {
    IN_FLIGHT.fetch_sub(1, Ordering::Release);
}

/// Only a live MAP reply at the current epoch excludes a late workspace
/// attachment. A stale or unavailable index is not evidence either way.
pub(super) fn no_workspace_scope() -> bool {
    let Some((_, stamp)) = acquire() else {
        return false;
    };
    release();
    (stamp >> 32) as u32 & index::MAP_FLAG_NO_WORKSPACE_SCOPE_V1 != 0
}

/// Before a filter, a chroot or a clone that may share the filesystem
/// context: stop using the index and let the lookups in flight finish.
pub(super) fn give_up() {
    GONE.store(1, Ordering::SeqCst);
    STATE.store(NONE, Ordering::SeqCst);
    for spin in 0..(1u32 << 20) {
        if IN_FLIGHT.load(Ordering::SeqCst) == 0 {
            return;
        }
        if spin % 64 == 63 {
            super::yield_hint();
        }
    }
}

/// After a successful setresuid or setresgid: ask for the index again.
pub(super) fn after_credentials() {
    if GONE.load(Ordering::Acquire) == 0 {
        STATE.store(UNKNOWN, Ordering::Release);
    }
}

/// A forked child has only the calling thread.
pub(super) fn after_fork() {
    IN_FLIGHT.store(0, Ordering::Release);
}

/// Names this long or longer are the Kernel's: the buffer stays small on
/// the caller's stack (a thread or signal stack may be small).
const NAME_BUFFER: usize = 1024;
/// A longer name is read in a frame of its own, up to PATH_MAX.
const PATH_MAX: usize = index::PATH_MAX_V1;

/// The caller's name as read here.
enum Name {
    /// Its length (nonempty, NUL excluded).
    Read(usize),
    /// No NUL within the buffer.
    Long,
    /// An address in the first page or an empty name: the Kernel's.
    Kernel,
}

/// The NUL-terminated name at `at` into `out`.
fn read_name<const N: usize>(at: u64, out: &mut [u8; N]) -> Name {
    if at < 0x1000 {
        return Name::Kernel;
    }
    for i in 0..N {
        // SAFETY: the caller's name, up to its NUL (a fault is the caller's).
        let byte = unsafe { ((at + i as u64) as *const u8).read_volatile() };
        if byte == 0 {
            return if i == 0 { Name::Kernel } else { Name::Read(i) };
        }
        out[i] = byte;
    }
    Name::Long
}

/// A bounded recheck after the path dispatcher has examined the first
/// byte. Never probe the next user page here. A name across that boundary
/// stays on the kernel's original guarded path. The buffer includes NUL.
pub(super) fn short_name<const N: usize>(at: u64) -> Option<[u8; N]> {
    const PAGE: usize = 4096;
    if N > PAGE - (at as usize & (PAGE - 1)) {
        return None;
    }
    let mut bytes = [0u8; N];
    match read_name(at, &mut bytes) {
        Name::Read(length) if length + 1 == N => Some(bytes),
        _ => None,
    }
}

/// What a lookup found, with the index held (`release`).
struct Found {
    view: index::View,
    found: Resolution,
    /// The caller has the initial credentials (the MAP reply's flag).
    initial: bool,
}

/// Resolve the caller's name in the index, which stays held (`release`).
/// `create`: an open with O_CREAT (a missing last name is EROFS).
fn lookup(dirfd: u64, name: u64, follow_final: bool, create: bool) -> Option<Found> {
    let mut raw = [0u8; NAME_BUFFER];
    match read_name(name, &mut raw) {
        Name::Read(len) => lookup_name(dirfd, Some(&raw[..len]), follow_final, create),
        Name::Long => long_lookup(dirfd, name, follow_final, create),
        Name::Kernel => None,
    }
}

/// A name longer than `NAME_BUFFER`: the initial credentials' up to
/// PATH_MAX (ENAMETOOLONG past it), restricted credentials' the Kernel's.
#[inline(never)]
fn long_lookup(dirfd: u64, name: u64, follow_final: bool, create: bool) -> Option<Found> {
    let mut raw = [0u8; PATH_MAX];
    match read_name(name, &mut raw) {
        Name::Read(len) => lookup_name(dirfd, Some(&raw[..len]), follow_final, create),
        Name::Long => lookup_name(dirfd, None, follow_final, create),
        Name::Kernel => None,
    }
}

/// `raw`: the name (`None`: longer than PATH_MAX).
fn lookup_name(dirfd: u64, raw: Option<&[u8]>, follow_final: bool, create: bool) -> Option<Found> {
    // Restricted credentials with a workspace: an absolute name below none
    // of its routes (the libOS knows them, stage 5c-1) is no workspace's, so
    // a directory others may not search on its way is the public root's
    // EACCES here, as the Kernel would answer it (stage 5c).
    let outside = raw.is_some_and(|raw| raw[0] == b'/' && super::files::outside_routes(raw));
    let (view, stamp) = acquire()?;
    let flags = match (stamp >> 32) as u32 {
        0 if outside => index::MAP_FLAG_NO_WORKSPACE_SCOPE_V1,
        flags => flags,
    };
    let initial = flags & index::MAP_FLAG_INITIAL_CREDENTIALS_V1 != 0;
    let found = match raw {
        _ if !initial && raw.is_none_or(|raw| raw.len() >= NAME_BUFFER) => Resolution::Defer,
        None => Resolution::Errno(ENAMETOOLONG),
        Some(raw) if raw[0] == b'/' => resolve(&view, None, raw, follow_final, flags, create),
        Some(raw) if initial || flags == index::MAP_FLAG_NO_WORKSPACE_SCOPE_V1 => {
            relative(&view, dirfd, raw, follow_final, flags, stamp as u32, create)
        }
        Some(_) => Resolution::Defer,
    };
    let scoped_relative = !initial && raw.is_some_and(|name| name[0] != b'/');
    if found == Resolution::Defer
        || (scoped_relative || found == Resolution::Errno(EACCES as u16))
            && view.epoch() != stamp as u32
    {
        release();
        return None;
    }
    Some(Found {
        view,
        found,
        initial,
    })
}

/// `raw` from the root, or from directory entry `dir` when relative.
fn resolve(
    view: &index::View,
    dir: Option<u32>,
    raw: &[u8],
    follow: bool,
    flags: u32,
    create: bool,
) -> Resolution {
    match dir {
        Some(dir) => index::resolve_at(view, dir, raw, follow, flags, create),
        None if create => index::resolve_create(view, raw, follow, flags),
        None => index::resolve_mapped(view, raw, follow, flags),
    }
}

/// Resolve below the recorded current directory or an admitted held
/// archive directory. A public lookup uses the combined absolute
/// path so that search permissions are checked along the whole walk.
#[inline(never)]
fn relative(
    view: &index::View,
    dirfd: u64,
    raw: &[u8],
    follow: bool,
    flags: u32,
    epoch: u32,
    create: bool,
) -> Resolution {
    let mut full = [0u8; PATH_MAX];
    let base = if dirfd == AT_FDCWD {
        let got = super::svc6(
            NR_GETCWD,
            full.as_mut_ptr() as u64,
            PATH_MAX as u64,
            0,
            0,
            0,
            0,
        );
        // The length with its NUL.
        if !(2..=PATH_MAX as i64).contains(&got) {
            return Resolution::Defer;
        }
        got as usize - 1
    } else if flags & index::MAP_FLAG_INITIAL_CREDENTIALS_V1 == 0 {
        let got = svc6(
            NR_SELF,
            index::OP_DIRECTORY_BASE_V1,
            // Linux dirfd is a signed int; only a real nonnegative
            // descriptor represents an explicit public directory.
            u64::from(dirfd as u32),
            full.as_mut_ptr() as u64,
            PATH_MAX as u64,
            u64::from(epoch),
            0,
        );
        if !(1..PATH_MAX as i64).contains(&got) {
            return Resolution::Defer;
        }
        got as usize
    } else {
        let got = super::svc6(
            NR_PROC_SELF,
            abi::proc_self::OP_FD_NAME_V1,
            dirfd,
            full.as_mut_ptr() as u64,
            PATH_MAX as u64,
            0,
            0,
        );
        match abi::proc_self::split_fd_name(got) {
            Some((abi::proc_self::CLASS_DIR, n)) if n < PATH_MAX => n,
            _ => return Resolution::Defer,
        }
    };
    if full[0] != b'/' {
        return Resolution::Defer;
    }
    if flags & index::MAP_FLAG_INITIAL_CREDENTIALS_V1 == 0 {
        let start = base + 1;
        let end = start + raw.len();
        if end > full.len() {
            return Resolution::Defer;
        }
        full[base] = b'/';
        full[start..end].copy_from_slice(raw);
        return resolve(view, None, &full[..end], follow, flags, create);
    }
    match index::resolve_mapped(view, &full[..base], true, flags) {
        Resolution::Found(dir) => resolve(view, Some(dir), raw, follow, flags, create),
        other => other,
    }
}

/// Use the guarded copy to report EFAULT for an unwritable destination.
fn write_output(at: u64, bytes: &[u8]) -> Option<i64> {
    let ret = svc6(
        NR_SELF,
        index::OP_COPY_REPLY_V1,
        bytes.as_ptr() as u64,
        at,
        bytes.len() as u64,
        0,
        0,
    );
    (ret == 0 || ret == -EFAULT).then_some(ret)
}

/// Attribute query for a descriptor named by AT_EMPTY_PATH. The Kernel
/// guards the first byte of the name and validates the descriptor type.
fn stat_descriptor(fd: u64, name: u64, buf: u64, statx: bool) -> Option<i64> {
    if (fd as i32) < 0 {
        return None;
    }
    acquire()?;
    let mut raw = [0u8; index::HELD_NODE_BYTES_V1];
    let ret = svc6(
        NR_SELF,
        index::OP_HELD_NODE_V1,
        fd,
        name,
        raw.as_mut_ptr() as u64,
        0,
        0,
    );
    let answer = match ret {
        0 => index::HeldNodeV1::from_bytes(&raw)
            .and_then(|held| write_stat(buf, statx, held.attributes.stat_bytes(held.inode))),
        ret if ret == -EFAULT => Some(ret),
        _ => None,
    };
    release();
    answer
}

fn write_stat(buf: u64, statx: bool, st: [u8; abi::linux_stat::BYTES]) -> Option<i64> {
    if statx {
        write_output(buf, &abi::linux_statx::from_stat(&st))
    } else {
        write_output(buf, &st)
    }
}

fn stat(fd: u64, name: u64, buf: u64, flags: u64, statx: bool) -> Option<i64> {
    if flags & AT_EMPTY_PATH != 0
        && let Some(answer) = stat_descriptor(fd, name, buf, statx)
    {
        return Some(answer);
    }
    let Found { view, found, .. } = lookup(fd, name, flags & AT_SYMLINK_NOFOLLOW == 0, false)?;
    let st = match found {
        Resolution::Found(i) => view.entry(i).map(|e| index::stat_bytes(&e)),
        _ => None,
    };
    release();
    let st = match (found, st) {
        (Resolution::Errno(errno), _) => return Some(-i64::from(errno)),
        (Resolution::Found(_), Some(st)) => st,
        _ => return None,
    };
    write_stat(buf, statx, st)
}

fn access(dirfd: u64, name: u64, mode: u64, flags: u64) -> Option<i64> {
    let Found {
        view,
        found,
        initial,
    } = lookup(dirfd, name, flags & AT_SYMLINK_NOFOLLOW == 0, false)?;
    let answer = match found {
        // The initial root: the name exists (as the Kernel answered it).
        Resolution::Found(_) if initial => Some(0),
        Resolution::Found(i) => view.entry(i).map(|e| {
            if index::access_allows(&e, mode) {
                0
            } else {
                -EACCES
            }
        }),
        Resolution::Errno(errno) => Some(-i64::from(errno)),
        Resolution::Defer => None,
    };
    release();
    answer
}

fn readlink(dirfd: u64, name: u64, buf: u64, size: u64) -> Option<i64> {
    let Found { view, found, .. } = lookup(dirfd, name, false, false)?;
    let answer = readlink_held(&view, found, buf, size);
    release();
    answer
}

/// readlinkat with the index held: the target is copied from it.
fn readlink_held(view: &index::View, found: Resolution, buf: u64, size: u64) -> Option<i64> {
    let i = match found {
        Resolution::Found(i) => i,
        Resolution::Errno(errno) => return Some(-i64::from(errno)),
        Resolution::Defer => return None,
    };
    if view.entry(i)?.kind != index::KIND_SYMLINK {
        return Some(-EINVAL);
    }
    let link = view.link(i)?;
    if size as i32 <= 0 {
        return Some(-EINVAL);
    }
    let n = link.len().min(size as i32 as usize);
    if n == 0 {
        return Some(0);
    }
    write_output(buf, &link[..n]).map(|ret| if ret == 0 { n as i64 } else { ret })
}

fn open(dirfd: u64, name: u64, flags: u64) -> Option<i64> {
    let flags = u32::try_from(flags).ok()?;
    if flags & !OPEN_ANSWERED != 0 {
        return None;
    }
    let follow = flags & index::O_NOFOLLOW == 0;
    let create = flags & index::O_CREAT != 0;
    let Found {
        view,
        found,
        initial,
    } = lookup(dirfd, name, follow, create)?;
    if !initial && flags & !index::OPEN_FLAGS_V1 != 0 {
        release();
        return None;
    }
    let found = match found {
        Resolution::Found(i) if initial && !create => alias(&view, i, follow),
        Resolution::Errno(ENOENT) if initial && !create => {
            alias_missing(&view, name, follow).unwrap_or(found)
        }
        found => found,
    };
    let entry = match found {
        Resolution::Found(i) => view.entry(i).map(|e| (i, e)),
        _ => None,
    };
    release();
    let (i, e) = match (found, entry) {
        (Resolution::Errno(errno), _) => return Some(-i64::from(errno)),
        (Resolution::Found(_), Some(found)) => found,
        _ => return None,
    };
    open_entry(i, e, initial, flags)
}

/// Use the held boot member's canonical name only inside the immutable
/// index. Never route the name to an overlay, a loader alias or a new link.
#[inline(never)]
pub(super) fn reopen_file(held: &abi::proc_self::FdRecordV1, flags: u32) -> Option<i64> {
    use abi::proc_self as wire;
    if held.inode == 0 || flags & !(wire::O_CLOEXEC | wire::O_LARGEFILE) != 0 {
        return None;
    }
    let mut raw = [0u8; wire::MAX_NAME_BYTES_V1];
    let got = svc6(
        NR_PROC_SELF,
        wire::OP_FD_NAME_V1,
        held.number as u64,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
        0,
    );
    let (class, len) = wire::split_fd_name(got)?;
    if class != wire::CLASS_FILE || len >= wire::MAX_NAME_BYTES_V1 || raw[0] != b'/' {
        return None;
    }
    let path = raw.get(..len)?;
    let (view, stamp) = acquire()?;
    let route = (stamp >> 32) as u32;
    let entry = if route & index::MAP_FLAG_NO_WORKSPACE_SCOPE_V1 != 0
        && let Resolution::Found(i) = index::resolve_mapped(&view, path, false, route)
        && view.locate(path).0 == Some(i)
    {
        view.entry(i).map(|e| (i, e))
    } else {
        None
    };
    release();
    let (i, e) = entry?;
    if !linux_libos::proc_self::same_boot_file(held, path, &e) {
        return None;
    }
    let initial = route & index::MAP_FLAG_INITIAL_CREDENTIALS_V1 != 0;
    open_entry(i, e, initial, flags)
}

fn open_entry(i: u32, e: index::Entry, initial: bool, flags: u32) -> Option<i64> {
    let refusal = if initial {
        index::open_refusal_initial(&e, flags)
    } else {
        index::open_refusal(&e, flags)
    };
    if let Some(errno) = refusal {
        return Some(-i64::from(errno));
    }
    let ret = svc6(
        NR_SELF,
        index::OP_OPEN_NODE_V1,
        u64::from(i),
        u64::from(flags & index::OPEN_FLAGS_INITIAL_V1),
        0,
        0,
        0,
    );
    match ret {
        r if r == -ESTALE => None,
        r if r == -EPERM || r == -ENOSYS => {
            // The Kernel no longer admits this process: ordinary calls.
            STATE.store(NONE, Ordering::Release);
            None
        }
        r => Some(r),
    }
}

/// The boot loader's aliases of an open by the initial credentials, in the
/// Kernel's former order: a name below `/lib/` opens `/usr/lib/`'s when that
/// exists, one with a `/tls/` component the name without it (then below
/// `/usr/lib/`), whether or not the name itself exists.
fn alias_of(view: &index::View, name: &[u8], follow: bool) -> Option<Resolution> {
    let flags = index::MAP_FLAG_INITIAL_CREDENTIALS_V1;
    let len = name.len();
    let open = |candidate: &[u8]| {
        (view.locate(candidate).0.is_some())
            .then(|| index::resolve_mapped(view, candidate, follow, flags))
    };
    let mut out = [0u8; NAME_BUFFER + 4];
    if len > NAME_BUFFER {
        return None;
    }
    if name.starts_with(b"/lib/") {
        out[..4].copy_from_slice(b"/usr");
        out[4..4 + len].copy_from_slice(name);
        if let Some(found) = open(&out[..4 + len]) {
            return Some(found);
        }
    }
    let at = name.windows(5).position(|w| w == b"/tls/")?;
    // The name without its first `/tls`, and that below `/usr`.
    let n = len - 4;
    out[4..4 + at].copy_from_slice(&name[..at]);
    out[4 + at..4 + n].copy_from_slice(&name[at + 4..]);
    if let Some(found) = open(&out[4..4 + n]) {
        return Some(found);
    }
    if !out[4..4 + n].starts_with(b"/lib/") {
        return None;
    }
    out[..4].copy_from_slice(b"/usr");
    open(&out[..4 + n])
}

/// The alias of entry `i` the name found.
#[inline(never)]
fn alias(view: &index::View, i: u32, follow: bool) -> Resolution {
    let mut name = [0u8; NAME_BUFFER];
    match view.path_into(i, &mut name) {
        Some(len) => alias_of(view, &name[..len], follow).unwrap_or(Resolution::Found(i)),
        None => Resolution::Found(i),
    }
}

/// The alias of an absolute name the boot filesystem lacks.
#[inline(never)]
fn alias_missing(view: &index::View, at: u64, follow: bool) -> Option<Resolution> {
    let mut raw = [0u8; NAME_BUFFER];
    match read_name(at, &mut raw) {
        Name::Read(len) if raw[0] == b'/' => alias_of(view, &raw[..len], follow),
        _ => None,
    }
}

/// A name call (`is_name_call`) answered from the index, or `None` for the
/// ordinary call.
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Option<i64> {
    use abi::linux_operation::Name;
    if nr == NR_STATX {
        return if c & !STAT_FLAGS == 0 && abi::linux_statx::valid_request(c as u32, d as u32) {
            stat(a, b, e, c, true)
        } else {
            None
        };
    }
    let request = Name::decode(nr, c, d)?;
    if !request.valid_public() {
        return None;
    }
    match request {
        Name::Open { flags } => open(a, b, flags),
        Name::Access { mode, flags } => access(a, b, mode, flags),
        Name::Stat { out, flags } => stat(a, b, out, flags, false),
        Name::Link { out, size } => readlink(a, b, out, size),
    }
}

/// A node of the lower layer, as the overlay of the files mount sees it
/// (`files.rs`, stage 5c): the boot index's entry, read while held.
#[derive(Clone, Copy)]
pub(super) struct Node {
    pub(super) index: u32,
    pub(super) kind: u8,
    pub(super) mode: u32,
    /// A directory's names.
    pub(super) children: u32,
}

/// What the lower layer has at an absolute name.
pub(super) enum Below {
    Node(Node),
    /// No node at the name; its directory is this one.
    Missing(Node),
    /// The lookup's errno (negative): a directory on the way is missing,
    /// or no directory.
    Errno(i64),
    /// The index cannot tell (no index, a mark): the Kernel's.
    Unknown,
}

fn node(view: &index::View, i: u32) -> Option<Node> {
    let e = view.entry(i)?;
    Some(Node {
        index: i,
        kind: e.kind,
        mode: e.mode,
        children: if e.kind == index::KIND_DIR { e.b } else { 0 },
    })
}

/// The lower layer's node at the lexical absolute `path` (its last link
/// followed when `follow`).
pub(super) fn below(path: &[u8], follow: bool) -> Below {
    let Some((view, stamp)) = acquire() else {
        return Below::Unknown;
    };
    let flags = (stamp >> 32) as u32;
    let found = |raw: &[u8], follow| match index::resolve_mapped(&view, raw, follow, flags) {
        Resolution::Found(i) => node(&view, i).map_or(Below::Unknown, Below::Node),
        Resolution::Errno(errno) => Below::Errno(-i64::from(errno)),
        Resolution::Defer => Below::Unknown,
    };
    let answer = match found(path, follow) {
        Below::Errno(errno) if errno == -i64::from(ENOENT) => {
            let cut = path.iter().rposition(|b| *b == b'/').unwrap_or(0);
            let (dir, leaf) = (
                if cut == 0 { &b"/"[..] } else { &path[..cut] },
                &path[cut + 1..],
            );
            match found(dir, true) {
                Below::Node(dir) if dir.kind == index::KIND_DIR => {
                    match view.child(dir.index, leaf) {
                        // A link on the way: the Kernel's other walk.
                        Some(_) => Below::Unknown,
                        None => Below::Missing(dir),
                    }
                }
                Below::Node(_) => Below::Errno(-20),
                other => other,
            }
        }
        other => other,
    };
    release();
    answer
}

/// The canonical absolute name of the lower node `index` into `out`.
pub(super) fn path_of(index: u32, out: &mut [u8]) -> Option<usize> {
    let (view, _) = acquire()?;
    let len = view.path_into(index, out);
    release();
    len
}

/// The target of the lower link `index` into `out`.
pub(super) fn link_of(index: u32, out: &mut [u8]) -> Option<usize> {
    let (view, _) = acquire()?;
    let len = view
        .link(index)
        .filter(|link| link.len() <= out.len())
        .map(|link| {
            out[..link.len()].copy_from_slice(link);
            link.len()
        });
    release();
    len
}

/// A read-only descriptor of the lower node `index` (the Kernel checks the
/// caller and that the node is still the indexed one).
pub(super) fn open_index(index: u32) -> i64 {
    svc6(
        NR_SELF,
        index::OP_OPEN_NODE_V1,
        u64::from(index),
        u64::from(index::O_CLOEXEC),
        0,
        0,
        0,
    )
}
