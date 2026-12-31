//! A workspace description's fd operations over the Kernel's compatibility
//! connection (stages 5a, 5b-1, 5b-2 and 5b-4, `abi::compat_connection`).
//!
//! The open stays the Kernel's: it checks the caller and the workspace and
//! projects the open to LinuxCompat, which may bind a file reference of the
//! description to this process's connection. A number this image opened with
//! a name that may be a file of the temporary mount, a number it inherited
//! (fork, exec) or received (SCM_RIGHTS) is a candidate; its first fd
//! operation asks the Kernel (QUERY) whether the description is bound on this
//! process's connection and, when it is not, adopts it (an adopting query,
//! which creates the connection when the process has none, and an adopting
//! ring). The Kernel admits an adoption only for a workspace description of
//! this process's own table, and the server binds a reference of its own
//! with the description's own access mode. A number that is no such
//! description (a pipe, a socket, a boot file) keeps the ordinary call.
//! Only low numbers cache this answer. The word is copied to a low
//! duplicate (dup, dup3, F_DUPFD) and dropped on close or replacement.
//! Higher numbers use a private word for one call and ask again next time.
//!
//! A call on a bound number (read, readv, pread64, write, writev, pwrite64,
//! lseek, fstat and newfstatat/statx of an empty name, getdents64,
//! ftruncate, fsync, fdatasync) takes a free slot of the connection, writes
//! the request into the slot's words and rings with the same descriptor and
//! the operation. The Kernel admits the ring only for that descriptor of the
//! caller on the caller's connection. A filtered execution can adopt and use
//! a descriptor when the Kernel proves unconditional permission for every
//! Linux alias of the operation (its own connection and window included). The operation's buffer must be ready (an output it may write;
//! a write's bytes it copied into the slot), and the server serves only the
//! reference and operation it admitted. The ring returns once the server
//! answered: the thread waits in the Kernel, which hands its core to the
//! server, and the answer resumes it.
//!
//! Stage 5b-4: a call on a bound workspace description never goes back to
//! the Kernel's projection, which (stage 5b-5) serves no fd operation of a
//! workspace description any more but pread64, fsync and the stat of an
//! empty name, for a filter the Kernel cannot prove. A busy
//! slot, a ring or a query the Kernel cannot admit now are waited out; a
//! buffer that faults is the call's EFAULT (after the projection's one-page
//! retry); a transfer longer than a slot takes several rings up to the
//! Kernel's window, which bounded the projection's call. Only a call the
//! caller's filter does not prove (or a stat of a name) is issued unchanged,
//! so the filter judges it. A missing or invalid response leaves the outcome
//! unknown: the call answers EIO and the slot stays claimed until the
//! server's late answer arrives.
//!
//! fork: the child's copy of the window is gone (the Kernel drops it), and
//! the child's numbers that were bound or candidates are its candidates
//! (`after_fork`): it adopts them on its own connection.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::compat_connection as ring;
use linux_libos::direct_read::{
    self as rules, Adoption, Cached, Call, Query, Response, Ring, Windows,
};
use linux_libos::files_name::{self, IssuedFile, NameFailure};

use super::eventfd::{self, MAX_NUMBER};
use super::refusal::{self, Site, peer};
use super::{arm, svc6};

const NR_SELF: u64 = abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1 as u64;
const NR_WAITSET_WAIT: u64 = abi::syscall::SYS_EXO_WAITSET_WAIT as u64;
const EAGAIN: i64 = 11;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EIO: i64 = 5;
const ETIMEDOUT: i64 = 110;
const F_DUPFD: u64 = 0;
const ALL_SLOTS: u32 = (1 << ring::RING_SLOTS_V1) - 1;
/// How long one call waits through refusals that end by themselves (every
/// slot busy, a ring or query the Kernel cannot admit now) before it
/// answers EIO. This does not limit collection of an admitted sync.
const PATIENCE_MS: u64 = ring::RING_DEADLINE_MS_V1 + 1000;
/// One pause between two tries.
const PAUSE_NS: u64 = 50_000;
/// Times one call adopts its number again after the Kernel or the server no
/// longer found its binding.
const REBINDS: u32 = 2;
/// Adopting rings of one adoption.
const ADOPTIONS: u32 = 4;

/// Per number: `Cached` (a candidate, not bound, or the bound reference).
static CACHE: [AtomicU32; MAX_NUMBER] = [const { AtomicU32::new(0) }; MAX_NUMBER];
static WINDOW: AtomicU64 = AtomicU64::new(0);
/// The Kernel's windows of the workspace (`QueryInfoV1`).
static READ_WINDOW: AtomicU64 = AtomicU64::new(0);
static WRITE_WINDOW: AtomicU64 = AtomicU64::new(0);
static LIST_WINDOW: AtomicU64 = AtomicU64::new(0);
static SEQ: [AtomicU64; ring::RING_SLOTS_V1] = [const { AtomicU64::new(0) }; ring::RING_SLOTS_V1];
/// One bit per slot in use by a thread (or a signal handler) of this process.
static SLOTS: AtomicU32 = AtomicU32::new(0);
/// A deferred slot stays busy until its own connection answers. Installing
/// an unrelated window, including the first fd binding after a child used
/// the names connection, must not discard this claim.
static DEFERRED: [AtomicU64; ring::RING_SLOTS_V1] =
    [const { AtomicU64::new(0) }; ring::RING_SLOTS_V1];
/// The Kernel refused this image an unfiltered connection (a filter it
/// inherited across exec, which this image did not install): from then on it
/// asks with the operation's proof, as a filtered image does (stage 5b-5).
static NO_CONNECTION: AtomicU32 = AtomicU32::new(0);

fn word(base: u64, index: usize) -> &'static AtomicU64 {
    // SAFETY: an aligned word of this process's mapped control page.
    unsafe { &*((base + index as u64 * 8) as *const AtomicU64) }
}

/// The number was closed or now names another description. (A vfork child's
/// numbers are its own, and this memory its parent's: what the child opens
/// where it closed one of its parent's leaves the parent's as it is.)
pub(super) fn forget(fd: u64) {
    if (fd as usize) < MAX_NUMBER && super::clone::child().is_none() {
        CACHE[fd as usize].store(Cached::NOT_BOUND, Ordering::Release);
    }
}

/// Kind Files (stage 5c): number `fd` is the description `reference` of
/// the files connection whose pages start at `base`, bound right after its
/// open. Its transfers are bounded by a slot's window.
pub(super) fn bound(fd: i64, reference: u64, base: u64) {
    if fd < 0 || fd as usize >= MAX_NUMBER {
        return;
    }
    let _ = WINDOW.swap(base, Ordering::AcqRel);
    for limit in [&READ_WINDOW, &WRITE_WINDOW, &LIST_WINDOW] {
        limit.store(ring::SLOT_DATA_BYTES_V1 as u64, Ordering::Release);
    }
    CACHE[fd as usize].store(Cached::bound(reference), Ordering::Release);
}

/// Copy-up owns a short-lived descriptor. Its connection can differ from
/// one cached earlier and a vfork child's number may shadow its parent's.
pub(super) fn copy_up_write(file: IssuedFile, fd: u64, buf: u64, len: u64, offset: u64) -> i64 {
    let Some(call) = rules::call(rules::NR_PWRITE64, buf, len, offset, 0) else {
        return -EIO;
    };
    match span(fd, file.base, file.reference, call, buf, len) {
        Step::Value(value) => value,
        Step::Rebind | Step::Ordinary => -EIO,
    }
}

/// Whether number `fd` is bound or still a candidate (no call is made).
pub(super) fn maybe_bound(fd: u64) -> bool {
    CACHE
        .get(fd as usize)
        .map_or(fd <= i32::MAX as u64, |entry| {
            entry.load(Ordering::Acquire) != Cached::NOT_BOUND
        })
}

/// The reference number `fd` is bound to on this process's connection,
/// adopting a candidate first; `None` for a number that is none.
pub(super) fn reference(fd: u64) -> Option<u64> {
    let mut local = AtomicU32::new(Cached::CANDIDATE);
    let entry = Cached::entry(&CACHE, fd, &mut local)?;
    let mut word = entry.load(Ordering::Acquire);
    if word == Cached::CANDIDATE {
        word = match adopt(fd, word, 0, entry) {
            Adopted::Word(word) => word,
            _ => return None,
        };
    }
    Cached::reference(word)
}

/// Kind Files (stage 5c): one name request on the files connection
/// `connection` whose pages start at `base`. `fill` writes the request into
/// the slot's window and returns its length; `answer` reads the result and
/// the window while the slot is still this call's (both by reference: one
/// copy of this code serves every request). Keep a refusal before admission
/// distinct from a request the server may still answer.
pub(super) fn ring_name(
    connection: u64,
    base: u64,
    fill: &dyn Fn(&mut [u8]) -> usize,
    answer: &mut dyn FnMut(i64, &[u8]),
) -> Result<(), NameFailure> {
    let deadline = deadline();
    let refuse = |site, errno, peer| {
        refusal::note(site, ring::FILES_OP_NAME_V1, errno, peer);
        errno
    };
    let slot = acquire_wait(base, deadline)
        .ok_or_else(|| NameFailure::Rejected(refuse(Site::WorkspaceTimeout, -EIO, 0)))?;
    let slot_word = |w| word(base, ring::slot_word_v1(slot, w));
    let seq = SEQ[slot].load(Ordering::Relaxed).wrapping_add(1).max(1);
    SEQ[slot].store(seq, Ordering::Relaxed);
    let data = write_request(base, slot, seq, ring::FILES_OP_NAME_V1, fill);
    let submit = || {
        svc6(
            NR_SELF,
            ring::SELF_OP_RING_FILES_V1,
            connection,
            slot as u64,
            ring::FILES_OP_NAME_V1,
            0,
            0,
        )
    };
    let wait = || {
        if past(deadline) {
            return false;
        }
        pause();
        true
    };
    let collect = || collect_reply(ring::SELF_OP_RING_FILES_V1, 0);
    if let Err(failure) = files_name::submit_name(submit, wait, collect) {
        let (site, rc) = match failure {
            NameFailure::Rejected(rc) => {
                release(slot);
                (Site::WorkspaceAdmission, rc)
            }
            NameFailure::Unanswered(rc) => {
                defer(slot, base);
                let site = if rc == -ETIMEDOUT {
                    Site::WorkspaceTimeout
                } else {
                    Site::WorkspaceMismatch
                };
                (site, rc)
            }
        };
        refuse(site, rc, peer(slot, seq));
        return Err(failure);
    }
    if slot_word(ring::SLOT_RESPONSE_SEQ_V1).load(Ordering::Acquire) != seq {
        // A late wake for a previous sequence is not our answer.
        defer(slot, base);
        return Err(NameFailure::Unanswered(refuse(
            Site::WorkspaceMismatch,
            -EIO,
            peer(slot, seq),
        )));
    }
    let result = slot_word(ring::SLOT_RESPONSE_RESULT_V1).load(Ordering::Acquire) as i64;
    if (-4095..0).contains(&result) {
        refuse(Site::WorkspaceAnswer, result, peer(slot, seq));
    } else if result == ring::RESULT_REFUSED_V1 {
        // The caller answers EIO for it.
        refuse(Site::WorkspaceAnswer, -EIO, peer(slot, seq));
    }
    // SAFETY: the slot is still mapped exclusively for this caller.
    let window =
        unsafe { core::slice::from_raw_parts(data as *const u8, ring::SLOT_DATA_BYTES_V1) };
    answer(result, window);
    release(slot);
    Ok(())
}

/// A server-built exec owns slot zero of its separate connection.
pub(super) fn ring_image_build(ticket: u64, fill: impl FnOnce(&mut [u8]) -> usize) -> Option<i64> {
    let mut info = ring::FilesInfoV1::default();
    let opened = svc6(
        NR_SELF,
        ring::SELF_OP_OPEN_IMAGE_BUILD_V1,
        ticket,
        (&raw mut info) as u64,
        ring::FILES_INFO_BYTES_V1 as u64,
        0,
        0,
    );
    if opened != 0 || info.client_window == 0 || info.kind != ring::FILES_KIND_IMAGE_BUILD_V1 {
        return None;
    }
    write_request(
        info.client_window,
        0,
        ticket,
        ring::FILES_OP_IMAGE_BUILD_V1,
        fill,
    );
    let deadline = deadline();
    loop {
        let rc = connection_ring(
            ring::SELF_OP_RING_IMAGE_BUILD_V1,
            info.connection,
            ticket,
            0,
            0,
            0,
        );
        if rc == -EAGAIN && !past(deadline) {
            pause();
            continue;
        }
        if rc != 0 {
            return None;
        }
        break;
    }
    let response = |at| word(info.client_window, ring::slot_word_v1(0, at)).load(Ordering::Acquire);
    (response(ring::SLOT_RESPONSE_SEQ_V1) == ticket)
        .then(|| response(ring::SLOT_RESPONSE_RESULT_V1) as i64)
}

fn write_request(
    base: u64,
    slot: usize,
    seq: u64,
    operation: u64,
    fill: impl FnOnce(&mut [u8]) -> usize,
) -> u64 {
    let data = base + ring::slot_data_offset_v1(slot) as u64;
    // SAFETY: the caller owns the slot of its own connection while it
    // writes the request, and while it reads the answer.
    let window =
        unsafe { core::slice::from_raw_parts_mut(data as *mut u8, ring::SLOT_DATA_BYTES_V1) };
    let length = fill(window).min(ring::SLOT_DATA_BYTES_V1);
    let slot_word = |w| word(base, ring::slot_word_v1(slot, w));
    slot_word(ring::SLOT_REQUEST_OP_V1).store(operation, Ordering::Relaxed);
    slot_word(ring::SLOT_REQUEST_LENGTH_V1).store(length as u64, Ordering::Relaxed);
    for w in [
        ring::SLOT_REQUEST_REFERENCE_V1,
        ring::SLOT_REQUEST_OFFSET_V1,
        ring::SLOT_REQUEST_ARG_V1,
    ] {
        slot_word(w).store(0, Ordering::Relaxed);
    }
    slot_word(ring::SLOT_REQUEST_SEQ_V1).store(seq, Ordering::Release);
    data
}

/// Copy `bytes` to the caller's `dst` through the Kernel: zero, or EFAULT
/// for a bad destination.
fn copy_out(dst: u64, bytes: &[u8]) -> i64 {
    let mut ret = -EAGAIN;
    for _ in 0..16 {
        ret = svc6(
            abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
            abi::proc_self::OP_COPY_V1,
            bytes.as_ptr() as u64,
            dst,
            bytes.len() as u64,
            0,
            0,
        );
        if ret != -EAGAIN {
            break;
        }
        super::yield_hint();
    }
    ret
}

/// close of number `fd` (stage 5c-4): a bound description's server is told
/// first (`OP_CLOSE_V1`), so that it syncs the file as for a close and drops
/// this process's record locks on it; the Kernel then closes the number. A
/// filtered caller rings with the ticket of its judged close. Nothing for a
/// number that is no bound description.
pub(super) fn closing(fd: u64) {
    let Some((base, reference)) = existing_binding(fd) else {
        return;
    };
    let _ = ring_once(
        fd,
        base,
        reference,
        Piece {
            op: ring::OP_CLOSE_V1,
            buffer: 0,
            length: 0,
            offset: 0,
            arg: 0,
            name: 0,
            statx: false,
        },
    );
}

/// Whether number `fd` is bound now (no adoption is tried).
pub(super) fn is_bound(fd: u64) -> bool {
    existing_binding(fd).is_some()
}

/// Never adopt on close or create a connection to perform a probe. A
/// duplicate of a high number has no cached reference even if it fits in
/// the table. For any candidate take both values from one mapped query.
fn existing_binding(fd: u64) -> Option<(u64, u64)> {
    let mut local = AtomicU32::new(Cached::CANDIDATE);
    let word = Cached::entry(&CACHE, fd, &mut local)?.load(Ordering::Acquire);
    if word == Cached::CANDIDATE {
        let info = query(fd, 0, ring::OP_CLOSE_V1).ok()?;
        return (info.reference != 0).then_some((info.client_window, info.reference));
    }
    let reference = Cached::reference(word)?;
    let base = WINDOW.load(Ordering::Acquire);
    (base != 0).then_some((base, reference))
}

/// Unknown low slots include holes. Visit only actual workspace numbers
/// instead of querying every hole. The soft limit can be below a live fd.
pub(super) fn closing_range(first: u64, last: u64) {
    if first == last {
        return closing(first);
    }
    if first > last || first > i32::MAX as u64 {
        return;
    }
    let mut next = first;
    let walked = super::procself::each_fd_from(first, |record| {
        let fd = record.number as u64;
        next = fd + 1;
        if fd > last {
            return None;
        }
        if record.class == abi::proc_self::CLASS_WORKSPACE {
            closing(fd);
        }
        Some(())
    });
    if walked.is_none() && next <= last {
        // A failed enumeration must not lose notifications previously
        // covered by the bounded table. Never scan to a sparse upper limit.
        for fd in next..=last.min(MAX_NUMBER as u64 - 1) {
            closing(fd);
        }
    }
}

/// Map the workspace's shared pages. A descriptor can be reused by the
/// time msync runs, so keep the exact binding on its original connection.
pub(super) fn map_shared(
    fd: u64,
    reference: u64,
    start: u64,
    len: u64,
    prot: u64,
    offset: u64,
) -> Result<(u64, linux_libos::file_sync::Binding), i64> {
    let info = query(fd, 0, 0)?;
    let base = info.client_window;
    if info.connection == 0 || info.reference != reference || base != WINDOW.load(Ordering::Acquire)
    {
        return Err(-(abi::errno::ESTALE as i64));
    }
    let length = len.to_le_bytes();
    let step = ring_once(
        fd,
        base,
        reference,
        Piece {
            op: ring::OP_MAP_SHARED_V1,
            buffer: length.as_ptr() as u64,
            length: length.len(),
            offset,
            arg: prot,
            name: 0,
            statx: false,
        },
    );
    let key = match step {
        Step::Value(key) if key > 0 => key as u64,
        Step::Value(errno) if errno < 0 => return Err(errno),
        _ => return Err(-abi::errno::ENODEV as i64),
    };
    let ret = svc6(
        NR_SELF,
        ring::SELF_OP_MAP_SHARED_V1,
        fd | prot << 32,
        start,
        len,
        offset,
        key,
    );
    if ret < 0 {
        refusal::note(Site::WorkspaceAdmission, ring::OP_MAP_SHARED_V1, ret, 0);
        return Err(ret);
    }
    Ok((
        ret as u64,
        linux_libos::file_sync::Binding {
            connection: info.connection,
            reference,
        },
    ))
}

/// The number arrived with SCM_RIGHTS: it may be a workspace description.
pub(super) fn received(fd: i32) {
    if fd >= 0 && (fd as usize) < MAX_NUMBER {
        CACHE[fd as usize].store(Cached::CANDIDATE, Ordering::Release);
    }
}

pub(super) fn forget_range(first: u64, last: u64) {
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        forget(n);
        n += 1;
    }
}

/// A known bound can rule out a replacement, but the Kernel is the
/// authority for the actual call. No descriptor is allocated for a probe.
pub(super) fn outside_table(number: u64) -> bool {
    use abi::proc_self as wire;
    let result = svc6(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        wire::OP_DESCRIPTOR_BOUNDS_V1,
        wire::BOUNDS_READ_V1,
        0,
        0,
        0,
        0,
    );
    wire::descriptor_bounds_pair_v1(result as u64).is_some_and(|[limit, _]| number >= limit)
}

/// OP_CLOSE_V1 requires the old binding still to be held. Avoid notifying
/// the server for a rejected target or a missing source. The local cache is
/// changed only by a successful replacement, even on a later refusal.
pub(super) fn before_replacement(old: u64, new: u64) {
    if !outside_table(new) && svc6(eventfd::NR_FCNTL, old, eventfd::F_GETFD, 0, 0, 0, 0) >= 0 {
        closing(new);
    }
}

/// An explicit close, before the number can be reused.
pub(super) fn observe(nr: u64, a: u64, b: u64, c: u64) {
    match nr {
        eventfd::NR_CLOSE => forget(a),
        eventfd::NR_CLOSE_RANGE if c & eventfd::CLOSE_RANGE_CLOEXEC == 0 => forget_range(a, b),
        _ => {}
    }
}

/// After the Kernel answered `ret` to dup, dup3 or fcntl(F_DUPFD*) of `a`:
/// the new number names the same description, bound or not.
pub(super) fn duplicated(nr: u64, a: u64, b: u64, ret: i64) {
    let duplicate = match nr {
        eventfd::NR_DUP | eventfd::NR_DUP3 => true,
        eventfd::NR_FCNTL => b == F_DUPFD || b == eventfd::F_DUPFD_CLOEXEC,
        _ => false,
    };
    if !duplicate || ret < 0 || ret as usize >= MAX_NUMBER {
        return;
    }
    let cached = CACHE
        .get(a as usize)
        .map_or(Cached::CANDIDATE, |entry| entry.load(Ordering::Acquire));
    CACHE[ret as usize].store(Cached::duplicated(cached), Ordering::Release);
}

/// A forked child has no connection: what its parent had bound, or had not
/// asked about yet, it adopts on its own.
pub(super) fn after_fork() {
    for entry in &CACHE {
        let word = entry.load(Ordering::Relaxed);
        entry.store(Cached::inherited(word), Ordering::Relaxed);
    }
    WINDOW.store(0, Ordering::Relaxed);
    for limit in [&READ_WINDOW, &WRITE_WINDOW, &LIST_WINDOW] {
        limit.store(0, Ordering::Relaxed);
    }
    for seq in &SEQ {
        seq.store(0, Ordering::Relaxed);
    }
    NO_CONNECTION.store(0, Ordering::Relaxed);
    for slot in &DEFERRED {
        slot.store(0, Ordering::Relaxed);
    }
    SLOTS.store(0, Ordering::Release);
}

/// Right after an openat of `name` returned `fd`: a name that may be a file
/// of a mount whose descriptions the server binds (the temporary mount, the
/// persistent home, the FIDO `/sys` view) makes the number a candidate, which
/// its first fd
/// operation adopts (or finds bound already). Any other number this image
/// opened is not a workspace description the server binds.
pub(super) fn opened(fd: i64, name: u64) {
    if fd < 0 || fd as usize >= MAX_NUMBER {
        return;
    }
    let mut word = Cached::NOT_BOUND;
    if name >= 0x1000 {
        let mut first = [0u8; rules::NAME_PREFIX];
        let mut len = 0;
        while len < first.len() {
            // SAFETY: the name the Kernel read for this successful openat;
            // no byte past its NUL is read.
            let byte = unsafe { ((name + len as u64) as *const u8).read_volatile() };
            if byte == 0 {
                break;
            }
            first[len] = byte;
            len += 1;
        }
        if rules::may_be_bound(&first[..len]) {
            word = Cached::CANDIDATE;
        }
    }
    if super::clone::child().is_none() {
        CACHE[fd as usize].store(word, Ordering::Release);
    }
}

/// Query `fd` with the requested adoption flags. A nonzero operation
/// restricts the query to an existing mapped window and supplies the Linux
/// operation whose permission the Kernel checks.
fn query(fd: u64, flags: u64, operation: u64) -> Result<ring::QueryInfoV1, i64> {
    let mut info = ring::QueryInfoV1::default();
    let rc = svc6(
        NR_SELF,
        ring::SELF_OP_QUERY_V1,
        fd,
        (&raw mut info) as u64,
        ring::QUERY_INFO_BYTES_V1 as u64,
        flags,
        operation,
    );
    if rc != 0 {
        return Err(rc);
    }
    if info.client_window == 0 {
        return Err(-EAGAIN);
    }
    Ok(info)
}

/// Ask about the caller's own number on its already mapped group
/// connection. No adoption, creation, mapping or change to a parent's hint.
fn mapped_binding(fd: u64) -> Option<ring::QueryInfoV1> {
    let until = deadline();
    loop {
        match query(fd, 0, ring::OP_STAT_V1) {
            Ok(info) => return (info.reference != 0).then_some(info),
            Err(rc) if rules::query_refusal(rc) == Query::Again && !past(until) => pause(),
            Err(_) => return None,
        }
    }
}

/// A directory reference is meaningful only on the same Files connection.
pub(super) fn child_reference(fd: u64, files: (u64, u64)) -> Option<u64> {
    let info = mapped_binding(fd)?;
    ((info.connection, info.client_window) == files).then_some(info.reference)
}

/// The service owns the extent and shared cursor. The kernel and server
/// independently admit each ring on this descriptor and reference. A
/// refused, lost or replaced binding must never fall back to cached facts.
pub(super) fn file_effect(
    record: &abi::proc_self::FdRecordV1,
    request: u64,
) -> Option<linux_libos::projection::Effect> {
    let fd = u64::try_from(record.number).ok()?;
    linux_libos::projection::bound_file(
        record,
        request,
        || {
            // An inherited file may have no connection in this process yet.
            // Adopt it exactly as for fstat, then require the kernel to name
            // that same reference before obtaining either fact.
            let expected = reference(fd)?;
            let info = mapped_binding(fd)?;
            if info.reference != expected {
                return None;
            }
            let mut stat = [0u8; ring::STAT_BYTES_V1];
            let buf = stat.as_mut_ptr() as u64;
            let call = rules::call(rules::NR_FSTAT, buf, 0, 0, 0)?;
            match span(
                fd,
                info.client_window,
                info.reference,
                call,
                buf,
                call.length,
            ) {
                Step::Value(0) => Some((stat, info)),
                _ => None,
            }
        },
        |info| {
            let call = rules::call(rules::NR_LSEEK, 0, linux_libos::descriptor::SEEK_CUR, 0, 0)?;
            match span(fd, info.client_window, info.reference, call, 0, 0) {
                Step::Value(offset) => u64::try_from(offset).ok(),
                _ => None,
            }
        },
    )
}

/// A vfork child's descriptor can have the same number as a different
/// file of its parent. Keep the binding only for this exec's open file.
#[derive(Clone, Copy)]
pub(super) struct ExecRead {
    fd: u64,
    base: u64,
    reference: u64,
    read_window: u64,
}

impl ExecRead {
    pub(super) fn existing(fd: u64) -> Option<Self> {
        let info = mapped_binding(fd)?;
        (info.read_window != 0).then_some(Self {
            fd,
            base: info.client_window,
            reference: info.reference,
            read_window: info.read_window,
        })
    }

    pub(super) fn call(self, nr: u64, buf: u64, len: u64, offset: u64) -> Option<i64> {
        let call = rules::exec_read(nr, buf, len, offset, self.read_window)?;
        match span(self.fd, self.base, self.reference, call, buf, call.length) {
            Step::Value(value) => Some(value),
            Step::Rebind => Some(-(abi::errno::ESTALE as i64)),
            Step::Ordinary => None,
        }
    }
}

fn ask(fd: u64, flags: u64, operation: u64) -> Result<ring::QueryInfoV1, i64> {
    let info = query(fd, flags, operation)?;
    READ_WINDOW.store(info.read_window, Ordering::Release);
    WRITE_WINDOW.store(info.write_window, Ordering::Release);
    LIST_WINDOW.store(info.list_window, Ordering::Release);
    let _ = WINDOW.swap(info.client_window, Ordering::AcqRel);
    Ok(info)
}

/// The end of an adoption.
enum Adopted {
    /// The number's word now.
    Word(u32),
    /// The unchanged Linux call (the filter does not prove the operation,
    /// or this image has no connection of its own).
    Ordinary,
    /// The call's answer.
    Answer(i64),
}

/// The first fd operation on a candidate `fd` (word `seen`): find its
/// binding on this process's connection or adopt it there.
fn adopt(fd: u64, seen: u32, operation: u64, entry: &AtomicU32) -> Adopted {
    let settle = |word: u32| {
        // A number closed or replaced meanwhile keeps its new word.
        Adopted::Word(
            match entry.compare_exchange(seen, word, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => word,
                Err(now) => now,
            },
        )
    };
    let unbound = |peer| {
        refusal::note(Site::WorkspaceBinding, ring::OP_ADOPT_V1, -EIO, peer);
        Adopted::Answer(-EIO)
    };
    let deadline = deadline();
    let mut rings = 0;
    loop {
        let info = match ask(fd, ring::QUERY_ADOPT_V1, operation) {
            Ok(info) => info,
            Err(rc) => match rules::query_refusal(rc) {
                Query::Again if !past(deadline) => {
                    pause();
                    continue;
                }
                Query::Again => return unbound(0),
                Query::Unavailable => {
                    if operation == 0 {
                        NO_CONNECTION.store(1, Ordering::Release);
                    }
                    return Adopted::Ordinary;
                }
                Query::NotBound => return settle(Cached::NOT_BOUND),
            },
        };
        if info.reference != 0 {
            return settle(Cached::bound(info.reference));
        }
        rings += 1;
        if rings > ADOPTIONS {
            return unbound(0);
        }
        let base = info.client_window;
        let Some(slot) = acquire_wait(base, deadline) else {
            return unbound(0);
        };
        let slot_word = |w| word(base, ring::slot_word_v1(slot, w));
        let seq = SEQ[slot].load(Ordering::Relaxed).wrapping_add(1).max(1);
        SEQ[slot].store(seq, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_OP_V1).store(ring::OP_ADOPT_V1, Ordering::Relaxed);
        for w in [
            ring::SLOT_REQUEST_REFERENCE_V1,
            ring::SLOT_REQUEST_OFFSET_V1,
            ring::SLOT_REQUEST_LENGTH_V1,
            ring::SLOT_REQUEST_ARG_V1,
        ] {
            slot_word(w).store(0, Ordering::Relaxed);
        }
        slot_word(ring::SLOT_REQUEST_SEQ_V1).store(seq, Ordering::Release);
        let rc = connection_ring(
            ring::SELF_OP_RING_V1,
            fd,
            0,
            0,
            ring::ring_word_v1(ring::OP_ADOPT_V1, slot),
            operation,
        );
        let answer = (rc == 0
            && slot_word(ring::SLOT_RESPONSE_SEQ_V1).load(Ordering::Acquire) == seq)
            .then(|| {
                let result =
                    slot_word(ring::SLOT_RESPONSE_RESULT_V1).load(Ordering::Acquire) as i64;
                rules::response(ring::OP_ADOPT_V1, result, 0)
            });
        let outcome = rules::adoption(rc, answer);
        if outcome == Adoption::Lost && rc != 0 {
            defer(slot, base);
        } else {
            // Answered (even without a usable answer): the server is done.
            release(slot);
        }
        match outcome {
            // The next query finds the reference.
            Adoption::Query => {}
            Adoption::NotBound => return settle(Cached::NOT_BOUND),
            Adoption::Later if !past(deadline) => pause(),
            Adoption::Later | Adoption::Lost => return unbound(peer(slot, seq)),
            Adoption::Unprovable => return Adopted::Ordinary,
        }
    }
}

fn windows() -> Windows {
    Windows {
        read: READ_WINDOW.load(Ordering::Acquire),
        write: WRITE_WINDOW.load(Ordering::Acquire),
        list: LIST_WINDOW.load(Ordering::Acquire),
    }
}

fn acquire() -> Option<usize> {
    let mut used = SLOTS.load(Ordering::Relaxed);
    loop {
        let free = !used & ALL_SLOTS;
        if free == 0 {
            return None;
        }
        let slot = free.trailing_zeros();
        match SLOTS.compare_exchange_weak(
            used,
            used | 1 << slot,
            Ordering::Acquire,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Some(slot as usize),
            Err(now) => used = now,
        }
    }
}

fn release(slot: usize) {
    SLOTS.fetch_and(!(1 << slot), Ordering::Release);
}

/// The server may still use this slot. Publish the window only while
/// holding the slot's SLOTS bit, after setting its request sequence.
fn defer(slot: usize, base: u64) {
    DEFERRED[slot].store(base, Ordering::Release);
}

/// Only the exclusive reclaimer checks the sequence and gives back the
/// slot. It never reads through a saved address from another connection.
fn reclaim(base: u64) {
    for (slot, window) in DEFERRED.iter().enumerate() {
        if files_name::take_late_reply(window, base, || {
            let answered = word(base, ring::slot_word_v1(slot, ring::SLOT_RESPONSE_SEQ_V1));
            answered.load(Ordering::Acquire) == SEQ[slot].load(Ordering::Relaxed)
        }) {
            release(slot);
        }
    }
}

/// A free slot of the connection at `base`, waiting while every slot is in
/// use; `None` past `deadline` or when no slot can come back.
fn acquire_wait(base: u64, deadline: u64) -> Option<usize> {
    let mut counted = false;
    loop {
        if let Some(slot) = acquire() {
            return Some(slot);
        }
        reclaim(base);
        if let Some(slot) = acquire() {
            return Some(slot);
        }
        if DEFERRED
            .iter()
            .all(|slot| slot.load(Ordering::Acquire) != 0)
            || past(deadline)
        {
            return None;
        }
        if !counted {
            word(base, ring::WORD_BUSY_V1).fetch_add(1, Ordering::Relaxed);
            counted = true;
        }
        pause();
    }
}

/// Submit once, then collect the protected reply. A wake is only the hint
/// to check again. The server may answer before the first wait.
pub(super) fn connection_ring(operation: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let rc = svc6(NR_SELF, operation, a, b, c, d, e);
    if rc != 0 {
        return rc;
    }
    collect_reply(operation, d)
}

/// Called exactly once after a successful submission. Only wait and
/// collect here, including when the caller withdraws at its deadline.
fn collect_reply(operation: u64, word: u64) -> i64 {
    let until = arm::deadline_after(rules::ring_reply_ms(operation, word) * 1_000_000);
    loop {
        let expired = past(until);
        let result = svc6(
            NR_SELF,
            ring::SELF_OP_COLLECT_RING_V1,
            if expired { ring::RING_WITHDRAW_V1 } else { 0 },
            0,
            0,
            0,
            0,
        );
        match result {
            0 => return 0,
            code if code == -(abi::errno::ETIMEDOUT as i64) => return code,
            code if code == -(abi::errno::EBUSY as i64) && !expired => pause(),
            code if code == ring::RING_PENDING_V1 as i64 && !expired => {
                arm::wait(Some(until));
            }
            // Once admitted, an uncollectable reply cannot be retried as
            // though the server had never seen the operation.
            _ => return -(abi::errno::ESTALE as i64),
        }
    }
}

fn deadline() -> u64 {
    arm::cntvct().saturating_add(PATIENCE_MS.saturating_mul(arm::cntfrq()) / 1000)
}

fn past(deadline: u64) -> bool {
    arm::cntvct() >= deadline
}

/// Give the core away for a moment (the own WaitSet's timer, a SELF call
/// any filter leaves alone).
pub(super) fn pause() {
    let rc = svc6(
        NR_WAITSET_WAIT,
        abi::waitset::WAITSET_TIMER0,
        PAUSE_NS,
        0,
        0,
        0,
        0,
    );
    if rc < 0 {
        for _ in 0..1024 {
            core::hint::spin_loop();
        }
    }
}

/// Linux call `nr` on number `a` (arguments `b..=e`); `None` is the
/// ordinary call. `judged`: the call came through the redirect, after any
/// Linux syscall filter admitted it.
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, judged: bool) -> Option<i64> {
    let call = rules::call(nr, b, c, d, e)?;
    let filtered = eventfd::filtered() || NO_CONNECTION.load(Ordering::Acquire) != 0;
    let mut local = AtomicU32::new(Cached::CANDIDATE);
    let entry = Cached::entry(&CACHE, a, &mut local)?;
    if call.vector && filtered && !judged && entry.load(Ordering::Acquire) != Cached::NOT_BOUND {
        // readv and writev ring as read and write, whose proof is not
        // theirs: from a rewritten site the filter judges them first.
        return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
    }
    let unbound = || {
        refusal::note(Site::WorkspaceBinding, call.op, -EIO, 0);
        -EIO
    };
    let mut rebinds = 0;
    loop {
        let mut cached = entry.load(Ordering::Acquire);
        if cached == Cached::CANDIDATE {
            // A filtered caller adopts with the Kernel's proof for this
            // operation (its own connection and window included).
            let operation = if filtered || NO_CONNECTION.load(Ordering::Acquire) != 0 {
                if ring::RingAdmissionV1::adoption(call.op, a).is_none() {
                    return None;
                }
                call.op
            } else {
                0
            };
            cached = match adopt(a, cached, operation, entry) {
                Adopted::Word(Cached::CANDIDATE) => {
                    // Made a candidate again meanwhile (received, opened).
                    rebinds += 1;
                    if rebinds > REBINDS {
                        return Some(unbound());
                    }
                    continue;
                }
                Adopted::Word(word) => word,
                Adopted::Ordinary
                    if operation == 0 && NO_CONNECTION.load(Ordering::Acquire) != 0 =>
                {
                    // Refused an unfiltered connection: ask again with the
                    // operation's proof; a vector from a rewritten site is
                    // judged by the filter first.
                    if call.vector && !judged {
                        return Some(super::patch::judged_call(nr, a, b, c, d, e, 0));
                    }
                    continue;
                }
                Adopted::Ordinary => return None,
                Adopted::Answer(errno) => return Some(errno),
            };
        }
        let reference = Cached::reference(cached)?;
        match transfer(a, reference, call) {
            Step::Value(ret) => return Some(ret),
            Step::Ordinary => return None,
            Step::Rebind => {
                // The binding is gone: adopt the number again (it may also
                // name another kind of description now).
                let _ = entry.compare_exchange(
                    cached,
                    Cached::CANDIDATE,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
                rebinds += 1;
                if rebinds > REBINDS {
                    return Some(unbound());
                }
            }
        }
    }
}

/// The ordinary call on number `a` answered ESTALE (stage 5b-5): the Kernel
/// projects no fd operation of a workspace description, so a number this
/// image did not take for one (a name the rule of `opened` did not
/// recognise, the package store's) is adopted once and the call asked again.
/// Anything else keeps the Kernel's answer (`None`).
pub(super) fn stale(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, judged: bool) -> Option<i64> {
    if a as usize >= MAX_NUMBER {
        return None;
    }
    rules::call(nr, b, c, d, e)?;
    CACHE[a as usize]
        .compare_exchange(
            Cached::NOT_BOUND,
            Cached::CANDIDATE,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .ok()?;
    call(nr, a, b, c, d, e, judged)
}

/// How one ring, a transfer or a call ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The answer: a count, a value or an errno.
    Value(i64),
    /// The unchanged Linux call.
    Ordinary,
    /// The binding is gone.
    Rebind,
}

/// One bound call: a vector, or one transfer of the bytes the projection of
/// the same call carried.
fn transfer(fd: u64, reference: u64, call: Call) -> Step {
    let base = WINDOW.load(Ordering::Acquire);
    if base == 0 {
        return Step::Rebind;
    }
    if call.vector {
        return vector(fd, base, reference, call);
    }
    let total = match call.op {
        // A write of a regular file is whole (Linux): `span` carries it slot
        // by slot past the Kernel's window, which bounds a read.
        ring::OP_WRITE_V1 | ring::OP_PWRITE_V1 => call.length,
        ring::OP_READ_V1 | ring::OP_PREAD_V1 | ring::OP_LIST_V1 => {
            rules::carried(call.op, call.length, windows())
        }
        _ => call.length,
    };
    span(fd, base, reference, call, call.buffer, total)
}

/// The iovec `index` of the vector at `iov`.
fn iovec(iov: u64, index: u64) -> (u64, u64) {
    // SAFETY: the caller's iovec array, as the Kernel would read it (a
    // fault there is the caller's).
    unsafe {
        let at = (iov + index * 16) as *const u64;
        (at.read_unaligned(), at.add(1).read_unaligned())
    }
}

/// readv: the first run of adjacent buffers, as the projection read into
/// one range. writev: the buffers in order, each as one write carries it,
/// up to the window, until one is short.
fn vector(fd: u64, base: u64, reference: u64, call: Call) -> Step {
    if call.length > rules::IOV_MAX {
        return Step::Value(-EINVAL);
    }
    let window = rules::carried(call.op, u64::MAX, windows());
    let one = |buffer, length| Call {
        buffer,
        length,
        vector: false,
        ..call
    };
    if call.op == ring::OP_READ_V1 {
        let (mut start, mut total) = (0u64, 0u64);
        for index in 0..call.length {
            let (address, length) = iovec(call.buffer, index);
            if length == 0 {
                continue;
            }
            if total != 0 && start.checked_add(total) != Some(address) {
                break;
            }
            if total == 0 {
                start = address;
            }
            total += length.min(window - total);
            if total == window {
                break;
            }
        }
        return span(fd, base, reference, one(start, total), start, total);
    }
    let mut done = 0;
    for index in 0..call.length {
        let (address, length) = iovec(call.buffer, index);
        if length == 0 {
            continue;
        }
        let asked = length.min(window - done);
        match span(fd, base, reference, one(address, asked), address, asked) {
            Step::Value(n) if n >= 0 => {
                done += n as u64;
                if (n as u64) < asked || done == window {
                    break;
                }
            }
            Step::Value(errno) => return Step::Value(rules::transferred(done, errno)),
            other if done == 0 => return other,
            _ => break,
        }
    }
    if done == 0 {
        // No byte to write: the description's own answer to an empty write.
        return span(fd, base, reference, one(0, 0), 0, 0);
    }
    Step::Value(done as i64)
}

/// `total` bytes of `call` at `buffer`: one ring per slot's window for a
/// transfer, one ring for anything else.
fn span(fd: u64, base: u64, reference: u64, call: Call, buffer: u64, total: u64) -> Step {
    let end = buffer.saturating_add(total);
    if total != 0 && buffer < base + ring::RING_BYTES_V1 as u64 && base < end {
        // The connection's own pages are no buffer of the application.
        return refused(Site::WorkspaceBuffer, call.op, -EFAULT, 0);
    }
    let (transfer, positioned) = match call.op {
        ring::OP_READ_V1 | ring::OP_WRITE_V1 => (true, false),
        ring::OP_PREAD_V1 | ring::OP_PWRITE_V1 => (true, true),
        _ => (false, false),
    };
    let writes = matches!(call.op, ring::OP_WRITE_V1 | ring::OP_PWRITE_V1);
    let mut done = 0;
    loop {
        let length = if transfer {
            let chunk = rules::chunk(total, done);
            // Each piece of a whole write within the Kernel's window.
            match rules::carried(call.op, chunk as u64, windows()) {
                0 => chunk,
                carried if writes => carried as usize,
                _ => chunk,
            }
        } else {
            total as usize
        };
        let offset = if positioned {
            call.offset.wrapping_add(done)
        } else {
            call.offset
        };
        let piece = |length| Piece {
            op: call.op,
            buffer: buffer + done,
            length,
            offset,
            arg: call.arg,
            name: call.name,
            statx: call.statx,
        };
        let mut step = ring_once(fd, base, reference, piece(length));
        if step == Step::Value(-EFAULT)
            && done == 0
            && length > rules::FAULT_PREFIX
            && buffer_operation(call.op)
        {
            // The projection carried the first page of a buffer it could not
            // take whole.
            step = ring_once(fd, base, reference, piece(rules::FAULT_PREFIX));
        }
        match step {
            Step::Value(n) if transfer && n >= 0 => {
                done += n as u64;
                // A write of a regular file is whole, as Linux's: a part the
                // server took short (its window, a large allocation it
                // refused) is followed by the rest. Python's bytecode cache
                // writes once and keeps what that write returned.
                let whole = n > 0 && writes;
                if ((n as usize) < length && !whole) || done >= total {
                    return Step::Value(done as i64);
                }
            }
            Step::Value(value) if transfer => {
                return Step::Value(rules::transferred(done, value));
            }
            _ if transfer && done != 0 => return Step::Value(done as i64),
            other => return other,
        }
    }
}

const fn buffer_operation(op: u64) -> bool {
    matches!(
        op,
        ring::OP_READ_V1
            | ring::OP_PREAD_V1
            | ring::OP_WRITE_V1
            | ring::OP_PWRITE_V1
            | ring::OP_LIST_V1
    )
}

/// One request: what a slot's words and the ring carry.
#[derive(Clone, Copy)]
struct Piece {
    op: u64,
    buffer: u64,
    length: usize,
    offset: u64,
    arg: u64,
    name: u64,
    statx: bool,
}

/// The answer `errno` of a request on operation `op`, stated for the record.
fn refused(site: Site, op: u64, errno: i64, peer: u64) -> Step {
    refusal::note(site, op, errno, peer);
    Step::Value(errno)
}

/// Ring once for `piece`, waiting out a busy slot and the Kernel's
/// refusals that end by themselves.
fn ring_once(fd: u64, base: u64, reference: u64, piece: Piece) -> Step {
    let deadline = deadline();
    loop {
        let Some(slot) = acquire_wait(base, deadline) else {
            return refused(Site::WorkspaceTimeout, piece.op, -EIO, 0);
        };
        let slot_word = |w| word(base, ring::slot_word_v1(slot, w));
        let seq = SEQ[slot].load(Ordering::Relaxed).wrapping_add(1).max(1);
        SEQ[slot].store(seq, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_OP_V1).store(piece.op, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_REFERENCE_V1).store(reference, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_OFFSET_V1).store(piece.offset, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_LENGTH_V1).store(piece.length as u64, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_ARG_V1).store(piece.arg, Ordering::Relaxed);
        slot_word(ring::SLOT_REQUEST_SEQ_V1).store(seq, Ordering::Release);
        // Returns once the server answered, or with the Kernel's refusal.
        let rc = connection_ring(
            ring::SELF_OP_RING_V1,
            fd,
            piece.buffer,
            piece.length as u64,
            ring::ring_word_v1(piece.op, slot),
            piece.name,
        );
        let step = match rules::ring_outcome(rc, piece.op, piece.name != 0) {
            Ring::Answered => return answer(base, slot, seq, piece),
            Ring::Lost => {
                if rc == -ETIMEDOUT {
                    word(base, ring::WORD_ABANDONED_V1).fetch_add(1, Ordering::Relaxed);
                }
                // The server may still use the slot.
                defer(slot, base);
                return refused(Site::WorkspaceTimeout, piece.op, -EIO, peer(slot, seq));
            }
            Ring::Again => None,
            Ring::Unprovable | Ring::Refused | Ring::Named => Some(Step::Ordinary),
            Ring::Rebind => Some(Step::Rebind),
            Ring::Errno(errno) => Some(refused(
                Site::WorkspaceAdmission,
                piece.op,
                errno,
                peer(slot, seq),
            )),
        };
        // Refused before it was recorded: the slot was never the server's.
        release(slot);
        match step {
            Some(step) => return step,
            None if past(deadline) => {
                return refused(Site::WorkspaceAdmission, piece.op, -EIO, peer(slot, seq));
            }
            None => pause(),
        }
    }
}

/// The server's answer on `slot` to request `seq`.
fn answer(base: u64, slot: usize, seq: u64, piece: Piece) -> Step {
    let slot_word = |w| word(base, ring::slot_word_v1(slot, w));
    let refused = |site, errno| refused(site, piece.op, errno, peer(slot, seq));
    // The server is done with the slot once its thread is woken.
    let step = if slot_word(ring::SLOT_RESPONSE_SEQ_V1).load(Ordering::Acquire) != seq {
        // Woken without this request's response: not served.
        refused(Site::WorkspaceMismatch, -EIO)
    } else {
        let result = slot_word(ring::SLOT_RESPONSE_RESULT_V1).load(Ordering::Acquire) as i64;
        let data = base + ring::slot_data_offset_v1(slot) as u64;
        match rules::response(piece.op, result, piece.length) {
            Response::Errno(errno) => refused(Site::WorkspaceAnswer, errno),
            Response::Value(value) => Step::Value(value),
            Response::Bytes(n) if piece.op == ring::OP_STAT_V1 => {
                let mut stat = [0u8; ring::STAT_BYTES_V1];
                // SAFETY: the stat answer is in this slot's window, and the
                // Kernel prepared `piece.length` writable bytes at
                // `piece.buffer` for this ring (128 for a stat, 256 for a
                // statx).
                unsafe {
                    core::ptr::copy_nonoverlapping(data as *const u8, stat.as_mut_ptr(), n);
                    if piece.statx {
                        let statx = abi::linux_statx::from_stat(&stat);
                        core::ptr::copy_nonoverlapping(
                            statx.as_ptr(),
                            piece.buffer as *mut u8,
                            statx.len(),
                        );
                    } else {
                        core::ptr::copy_nonoverlapping(stat.as_ptr(), piece.buffer as *mut u8, n);
                    }
                }
                Step::Value(0)
            }
            // F_GETLK's report over the caller's flock, written as the Kernel
            // would write it (a bad destination is EFAULT).
            Response::Bytes(n) if piece.op == ring::OP_LOCK_V1 => {
                let mut report = [0u8; ring::LOCK_BYTES_V1];
                // SAFETY: the report is in this slot's window.
                unsafe {
                    core::ptr::copy_nonoverlapping(data as *const u8, report.as_mut_ptr(), n);
                }
                match copy_out(piece.buffer, &report[..n]) {
                    errno if errno < 0 => refused(Site::WorkspaceBuffer, errno),
                    copied => Step::Value(copied),
                }
            }
            Response::Bytes(n) if piece.op == ring::OP_STATFS_V1 => {
                // SAFETY: the Kernel prepared `piece.length` writable bytes
                // at `piece.buffer` for this ring; `n` of them answer.
                unsafe {
                    core::ptr::copy_nonoverlapping(data as *const u8, piece.buffer as *mut u8, n);
                }
                Step::Value(0)
            }
            Response::Bytes(n) => {
                if matches!(
                    piece.op,
                    ring::OP_READ_V1 | ring::OP_PREAD_V1 | ring::OP_LIST_V1 | ring::OP_READLINK_V1
                ) && n != 0
                {
                    // SAFETY: the Kernel prepared `piece.length` writable
                    // bytes at `piece.buffer` for this ring; `n <=
                    // piece.length` bytes of this slot's window follow.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            data as *const u8,
                            piece.buffer as *mut u8,
                            n,
                        );
                    }
                }
                Step::Value(n as i64)
            }
            // The server does not hold the reference any more.
            Response::Refused => Step::Rebind,
            Response::Malformed => refused(Site::WorkspaceMismatch, -EIO),
        }
    };
    release(slot);
    step
}
