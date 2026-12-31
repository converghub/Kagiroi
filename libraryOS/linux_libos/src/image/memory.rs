//! The process's memory calls (stage B3): mmap, munmap, brk, mremap and
//! madvise, plus msync of shared workspace pages. The table of the address
//! space's ranges, every address, the
//! program break, the hints and the errno are here
//! (`linux_libos::vma`); the Kernel maps exactly the range it is given, in
//! the fixed form of `abi::linux_memory`. Protect the work areas under the
//! same lock as placement, including against mprotect.
//!
//! The table starts from the Kernel's list of the address space's regions
//! (`OP_REGIONS_V1`) when the image starts, and follows every mapping made
//! through this module. A range the Kernel placed itself (a window of a
//! native call) is found when the Kernel refuses a mapping over it (EEXIST),
//! and the list is read again. The Kernel lists no region of the private
//! band, where only this module maps: those ranges stay across a reading.
//!
//! A Linux syscall filter judges the application's call at the redirect;
//! the fixed-form calls issued for it are admitted on the Kernel's ticket of
//! that judgment (F1). A mapping of the libOS's own (`own_map`) has no such
//! ticket: in a process that may have a filter it is issued as `MAP_FIXED`,
//! the form filters admit, over a range the Kernel's list shows free.
//!
//! The table is the process's memory, shared by its threads and by a vfork
//! child (which shares the address space too), and copied by fork. A fork
//! taken while another thread held the table leaves the child's copy
//! unlocked and read again from the Kernel's list.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::linux_memory as wire;
use abi::proc_self as self_wire;
use linux_libos::file_sync::{self, Files};
use linux_libos::vma::{self, Advice, Band, Break, BreakStep, Space, Want};

use super::{Global, svc6};

pub(super) const NR_BRK: u64 = wire::NR_BRK as u64;
pub(super) const NR_MUNMAP: u64 = wire::NR_MUNMAP as u64;
pub(super) const NR_MREMAP: u64 = wire::NR_MREMAP as u64;
pub(super) const NR_MMAP: u64 = wire::NR_MMAP as u64;
pub(super) const NR_MADVISE: u64 = wire::NR_MADVISE as u64;
pub(super) const NR_MSYNC: u64 = file_sync::NR_MSYNC;
pub(super) const NR_MPROTECT: u64 = wire::NR_MPROTECT as u64;
const NR_PREAD64: u64 = wire::NR_PREAD64 as u64;
const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;

const EACCES: i64 = abi::errno::EACCES as i64;
const EBADF: i64 = abi::errno::EBADF as i64;
const EEXIST: i64 = abi::errno::EEXIST as i64;
const EINTR: i64 = abi::errno::EINTR as i64;
const ENODEV: i64 = abi::errno::ENODEV as i64;
const EFAULT: i64 = abi::errno::EFAULT as i64;
const EINVAL: i64 = abi::errno::EINVAL as i64;
const ENOMEM: i64 = abi::errno::ENOMEM as i64;

/// Taken ranges the table holds (16 bytes each).
const RUNS: usize = 8192;
/// Placements tried for one call before ENOMEM.
const ATTEMPTS: usize = 8;
/// Records read from the Kernel's list per call.
const BATCH: usize = 32;

// A private mapping is allocated only for processes that actually map
// workspace files. The fixed libOS image has very little unused space.
type MappedFiles = Files<1023>;
const BOOK_BYTES: u64 = (core::mem::size_of::<MappedFiles>() as u64).next_multiple_of(vma::PAGE);
const _: () = assert!(BOOK_BYTES == 8 * vma::PAGE);

/// All zero when the image starts (no initialized data to load).
struct State {
    space: Space<RUNS>,
    // Shared workspace descriptions only, not private maps or anonymous pages.
    files: Option<&'static mut MappedFiles>,
    /// Zeros: the new break (`Break::or_new`).
    brk: Break,
    /// The table follows the Kernel's list (else it is read again).
    fresh: bool,
}

static STATE: Global<State> = Global::new(State {
    space: Space::new(),
    files: None,
    brk: Break {
        current: 0,
        mapped_end: 0,
    },
    fresh: false,
});
static LOCK: AtomicU32 = AtomicU32::new(0);

/// Who a mapping is for: the application's call (admitted by any filter at
/// the redirect, or made where no filter can be) or the libOS's own pages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Caller {
    Application,
    Own,
}

struct Held;

impl Held {
    fn state(&mut self) -> &mut State {
        // SAFETY: LOCK is held for this value's lifetime.
        unsafe { &mut *STATE.get() }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        LOCK.store(0, Ordering::Release);
    }
}

fn lock() -> Held {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
    let mut held = Held;
    if !held.state().fresh {
        refresh(held.state());
    }
    held
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

pub(super) fn owns(nr: u64) -> bool {
    use wire::MappingChangeV1::{Map, Protect, Remap, Unmap};
    matches!(nr, NR_BRK | NR_MADVISE | NR_MSYNC)
        || matches!(
            wire::mapping_change_v1(nr),
            Some(Map | Protect | Remap | Unmap)
        )
}

/// The image starts: read the address space the loader built.
pub(super) fn start() {
    drop(lock());
}

/// In a forked child: another thread of the parent may have held the
/// table while it was copied.
pub(super) fn after_fork() {
    UNMAP_LOCK.store(0, Ordering::Relaxed);
    // SAFETY: a private fork copy has no in-flight callers of its own.
    unsafe { (*UNMAP.get()).owners.fill((0, 0)) };
    if LOCK.swap(0, Ordering::AcqRel) != 0 {
        // SAFETY: the child's only thread, before any other runs.
        unsafe { (*STATE.get()).fresh = false };
    }
}

/// The application's call (after any filter judged it).
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let reservation = match super::recipe::range_guard(nr, a, b, c, d, e) {
        Ok(guard) => guard,
        Err(rc) => return rc,
    };
    match nr {
        NR_MMAP => mmap(a, b, c, d, e, f, Caller::Application),
        NR_MUNMAP => munmap(a, b),
        NR_MPROTECT => {
            let mut held = lock();
            if held.state().book_overlaps(a, a.saturating_add(b)) {
                return -abi::errno::EBUSY as i64;
            }
            // A filtered reissue can synchronously deliver a handler.
            // No placement lock may be held across that call. A process
            // that can have a filter stops provisioning new work areas.
            if super::arm::rejudges() || super::clone::child().is_some() {
                drop(held);
                drop(reservation);
            }
            svc6(nr, a, b, c, d, e, f)
        }
        NR_MSYNC => msync(a, b, c),
        NR_BRK => brk(a),
        NR_MREMAP => mremap(a, b, c, d, e),
        _ => match vma::advice(a, b, c) {
            Advice::Answer(ret) => ret,
            Advice::Discard => {
                let mut held = lock();
                if held.state().book_overlaps(a, a.saturating_add(b)) {
                    return -EINVAL;
                }
                svc6(NR_MADVISE, a, b, c, 0, 0, 0)
            }
        },
    }
}

/// A mapping of the libOS's own pages anywhere (`flags` without a fixed
/// bit), or the error.
pub(super) fn own_map(len: u64, prot: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    mmap(0, len, prot, flags, fd, offset, Caller::Own)
}

pub(super) fn own_unmap(address: u64, len: u64) -> i64 {
    munmap(address, len)
}

/// mmap with Linux's meaning (`a`..`f` as the call's registers).
pub(super) fn mmap(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, caller: Caller) -> i64 {
    let args = match vma::map_args(a, b, c, d, f) {
        Ok(args) => args,
        Err(errno) => return errno,
    };
    // A denied MAP_FIXED must not replace an existing page with a
    // temporary anonymous mapping for the private-copy fallback.
    if !args.anonymous
        && caller == Caller::Application
        && let Some(error) = super::descriptor::mapping_refusal(e)
    {
        return error;
    }
    if !args.anonymous
        && caller == Caller::Application
        && super::clone::child().is_none()
        && let Some(ret) = super::files::fd_call(NR_MMAP, a, b, c, d, e, f)
    {
        // A description of the files mount.
        return ret;
    }
    placed(args, a, e, f, caller)
}

/// mmap of a file's own pages, which its server lends.
pub(super) fn lent(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    match vma::map_args(a, b, c, d, f) {
        Ok(args) => placed(args, a, e, f, Caller::Application),
        Err(errno) => errno,
    }
}

/// The mapping `args` asks for, at `a` or where there is room.
fn placed(args: vma::MapArgs, a: u64, e: u64, f: u64, caller: Caller) -> i64 {
    let fd = if args.anonymous { u64::MAX } else { e };
    let (prot, flags) = (u64::from(args.prot), args.flags);
    if let Some(no_replace) = args.fixed {
        let fixed = if no_replace {
            wire::MAP_FIXED_NOREPLACE
        } else {
            wire::MAP_FIXED
        };
        let mut held = lock();
        let state = held.state();
        let ret = state.map_at(a, args.len, prot, u64::from(flags | fixed), fd, f);
        if !is_error(ret) {
            state.space.occupy(ret as u64, ret as u64 + args.len);
        }
        return ret;
    }
    place_any(lock().state(), args, fd, f, caller)
}

/// Publish before releasing the placement lock. No MAP_FIXED, discard,
/// protection change, remap or unmap can take the pages in the gap.
pub(super) fn allocate_work(base: &AtomicU64) {
    use super::work::{BYTES, GUARD};
    let Ok(args) = vma::map_args(0, BYTES + GUARD, 3, 0x22, 0) else {
        return;
    };
    let mut held = lock();
    // A sibling may be parked for its own vfork. Only the child
    // itself is forbidden from acquiring a fresh work area.
    if super::arm::rejudges() || super::clone::child().is_some() {
        return;
    }
    let value = place_any(held.state(), args, u64::MAX, 0, Caller::Own);
    if value <= 0 {
        return;
    }
    let start = value as u64;
    if svc6(NR_MPROTECT, start, GUARD, 0, 0, 0, 0) != 0 {
        if svc6(NR_MUNMAP, start, BYTES + GUARD, 0, 0, 0, 0) == 0 {
            held.state().space.release(start, start + BYTES + GUARD);
        }
        return;
    }
    base.store(start + GUARD, Ordering::Release);
}

fn place_any(state: &mut State, args: vma::MapArgs, fd: u64, f: u64, caller: Caller) -> i64 {
    let (prot, flags) = (u64::from(args.prot), args.flags);
    let want = args.want();
    let mut read_again = true;
    for _ in 0..ATTEMPTS {
        let Some(spot) = state.space.place(want) else {
            return -ENOMEM;
        };
        let ret = state.issue(spot.start, args.len, prot, flags, fd, f, caller);
        if !is_error(ret) {
            state.space.commit(spot, ret as u64, args.len, want);
            return ret;
        }
        match ret {
            // Outside the Kernel's windows: it has the other layout.
            ret if ret == -EINVAL && args.anonymous && spot.guess.is_some() => {
                let other = if spot.guess == Some(Band::Wide) {
                    Band::Standard
                } else {
                    Band::Wide
                };
                state.space.set_band(other);
            }
            // Taken by a range the table did not know.
            ret if ret == -EEXIST && read_again => {
                read_again = false;
                refresh(state);
            }
            ret if ret == -EEXIST => state.space.occupy(spot.start, spot.start + args.len),
            ret => return ret,
        }
    }
    -ENOMEM
}

impl State {
    fn book_overlaps(&self, start: u64, end: u64) -> bool {
        super::work::overlaps(start, end)
            || self.files.as_deref().is_some_and(|table| {
                let at = core::ptr::from_ref(table) as u64;
                start < at + BOOK_BYTES && at < end
            })
    }

    fn room(&self, start: u64, end: u64, extra: usize) -> bool {
        !self.book_overlaps(start, end)
            && self
                .files
                .as_deref()
                .is_none_or(|table| table.room(start, end, extra))
    }

    fn replace(&mut self, start: u64, end: u64, file: Option<file_sync::Binding>) {
        if let Some(table) = self.files.as_deref_mut() {
            table.replace(start, end, file);
        }
    }

    /// Allocate the zero-filled book under the placement lock. Never replace
    /// a region, or take a page of the caller's pending mapping. An ordinary
    /// fork copies the book, but cannot present its parent's connection.
    fn ensure_book(&mut self, start: u64, end: u64) -> Result<(), i64> {
        if self.files.is_some() {
            return Ok(());
        }
        for _ in 0..ATTEMPTS {
            let Some(at) = file_sync::book_address(&self.space, start, end, BOOK_BYTES) else {
                return Err(-ENOMEM);
            };
            let flags = wire::MAP_PRIVATE | wire::MAP_ANONYMOUS | wire::MAP_FIXED_NOREPLACE;
            let ret = svc6(
                NR_MMAP,
                at,
                BOOK_BYTES,
                u64::from(wire::PROT_READ | wire::PROT_WRITE),
                u64::from(flags),
                u64::MAX,
                0,
            );
            if ret == -EEXIST {
                refresh(self);
                continue;
            }
            if is_error(ret) {
                return Err(ret);
            }
            self.space.occupy(at, at + BOOK_BYTES);
            // SAFETY: the fixed, page-aligned, private anonymous mapping
            // contains only zeros (an empty table). The state lock owns
            // this reference. All replacements and unmaps exclude the book.
            self.files = Some(unsafe { &mut *(at as *mut MappedFiles) });
            return Ok(());
        }
        Err(-ENOMEM)
    }

    /// Issue a mapping at `start`, replacing nothing.
    #[allow(clippy::too_many_arguments)]
    fn issue(
        &mut self,
        start: u64,
        len: u64,
        prot: u64,
        flags: u32,
        fd: u64,
        offset: u64,
        caller: Caller,
    ) -> i64 {
        if caller == Caller::Own && super::arm::rejudges() {
            if !kernel_free(start, start + len) {
                return -EEXIST;
            }
            let flags = u64::from(flags | wire::MAP_FIXED);
            return self.map_at(start, len, prot, flags, fd, offset);
        }
        let flags = u64::from(flags | wire::MAP_FIXED_NOREPLACE);
        self.map_at(start, len, prot, flags, fd, offset)
    }

    /// Map in the fixed form. An object whose bytes the Kernel does not lend
    /// (`ENODEV`: a memfd or an installed file under MAP_PRIVATE) becomes
    /// anonymous pages with its bytes read into them (stage B3 bundle 2), as a
    /// snapshot taken now; bytes past its end stay zero.
    fn map_at(&mut self, start: u64, len: u64, prot: u64, flags: u64, fd: u64, offset: u64) -> i64 {
        let shared = fd != u64::MAX && flags & u64::from(wire::MAP_SHARED) != 0;
        let replace = flags & u64::from(wire::MAP_FIXED) != 0;
        if (replace || shared) && !self.room(start, start + len, usize::from(shared)) {
            return -ENOMEM;
        }
        let ret = svc6(NR_MMAP, start, len, prot, flags, fd, offset);
        if ret != -ENODEV || fd == u64::MAX {
            if replace && !is_error(ret) {
                self.replace(start, start + len, None);
            }
            return ret;
        }
        // A workspace description's shared mapping: the pages its server lends
        // (stage 5c-4); its private copy is read through it below.
        if shared && let Some(reference) = super::direct::reference(fd) {
            if let Err(rc) = self.ensure_book(start, start + len) {
                return rc;
            }
            return match super::direct::map_shared(fd, reference, start, len, prot, offset) {
                Ok((at, file)) => {
                    self.replace(at, at + len, Some(file));
                    at as i64
                }
                Err(rc) => rc,
            };
        }
        let read = u64::from(wire::PROT_READ | wire::PROT_WRITE);
        let anonymous = (flags & !u64::from(wire::MAP_SHARED))
            | u64::from(wire::MAP_PRIVATE | wire::MAP_ANONYMOUS);
        let ret = svc6(NR_MMAP, start, len, prot | read, anonymous, u64::MAX, 0);
        if is_error(ret) {
            return ret;
        }
        if replace {
            self.replace(start, start + len, None);
        }
        let mut done = 0;
        while done < len {
            let (at, left, from) = (start + done, len - done, offset + done);
            let n = super::direct::call(NR_PREAD64, fd, at, left, from, 0, true)
                .unwrap_or_else(|| svc6(NR_PREAD64, fd, at, left, from, 0, 0));
            match n {
                0 => break,
                n if n == -EINTR => {}
                n if is_error(n) => {
                    svc6(NR_MUNMAP, start, len, 0, 0, 0, 0);
                    return if n == -EBADF { -EACCES } else { n };
                }
                n => done += n as u64,
            }
        }
        if prot & u64::from(wire::PROT_EXEC) != 0 {
            super::patch::sync_code(start, len);
        }
        if prot != prot | read {
            let ret = svc6(NR_MPROTECT, start, len, prot, 0, 0, 0);
            if is_error(ret) {
                svc6(NR_MUNMAP, start, len, 0, 0, 0, 0);
                return ret;
            }
        }
        start as i64
    }
}

// A detached thread can release its own stack immediately before exit.
// Keep this path independent of mmap (including at the data limit). One
// stack suffices for the serialized handler, but not one return frame:
// after the last stack access the Kernel has yet to copy that frame.
const RETURNS: usize = 32;
const FRAMES: usize = RETURNS + super::clone::VFORKS;
const SIMD_BYTES: usize = 528;
use abi::svc_redirect::SvcRedirectFrameV1;

#[repr(C, align(16))]
struct UnmapWork {
    stack: [u8; vma::UNMAP_STACK_BYTES],
    simd: [u8; SIMD_BYTES],
    frames: [SvcRedirectFrameV1; FRAMES],
    owners: [(u32, u32); RETURNS],
}

const _: () = assert!(core::mem::size_of::<SvcRedirectFrameV1>().is_multiple_of(16));
static UNMAP: Global<UnmapWork> = Global::new(UnmapWork {
    stack: [0; vma::UNMAP_STACK_BYTES],
    simd: [0; SIMD_BYTES],
    frames: [SvcRedirectFrameV1 {
        x: [0; 31],
        sp: 0,
        pc: 0,
        pstate: 0,
        nr: 0,
        reserved: [0; 3],
    }; FRAMES],
    owners: [(0, 0); RETURNS],
});
#[unsafe(no_mangle)]
static UNMAP_LOCK: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct UnmapEntry {
    frame: u64,
    stack: u64,
}

/// Called before dispatch. A zero frame skips dispatch with an error on
/// the original stack. A zero stack leaves the normal entry unchanged.
#[unsafe(no_mangle)]
extern "C" fn libos_unmap_stack(frame: *mut SvcRedirectFrameV1, simd: *const u8) -> UnmapEntry {
    // SAFETY: the redirect entry passes its own complete frame and SIMD save.
    let original = unsafe { &mut *frame };
    if super::clone::overlaps_work(original.x[0], original.x[1]) {
        original.x[0] = (-abi::errno::EBUSY) as u64;
        return UnmapEntry { frame: 0, stack: 0 };
    }
    // On a registered work area neither the saved frame nor the handler
    // is on the application stack. Discarding it needs no shared scratch.
    if super::work::current() != 0 || !vma::unmaps_stack(original.x[0], original.x[1], original.sp)
    {
        return UnmapEntry {
            frame: frame as u64,
            stack: 0,
        };
    }
    while UNMAP_LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
    if let Some(i) = unmap_return_frame() {
        // SAFETY: only this thread uses the reserved frame. The SIMD
        // destination is disjoint from the application stack and aligned.
        unsafe {
            let saved = &raw mut (*UNMAP.get()).frames[i];
            let stack = (&raw mut (*UNMAP.get()).simd).cast::<u8>();
            saved.write(*original);
            core::ptr::copy_nonoverlapping(simd, stack, SIMD_BYTES);
            return UnmapEntry {
                frame: saved as u64,
                stack: stack as u64,
            };
        }
    }
    UNMAP_LOCK.store(0, Ordering::Release);
    original.x[0] = (-abi::errno::EAGAIN) as u64;
    UnmapEntry { frame: 0, stack: 0 }
}

fn unmap_return_frame() -> Option<usize> {
    // A shared child has a different thread group and no entry in its
    // parent's census. Its clone slot lives until exec or exit.
    if let Some(view) = super::clone::child() {
        return (view.entry() as usize).checked_sub(1).map(|i| RETURNS + i);
    }
    // Take the census under the claim lock so no new owner can appear
    // between observing a thread's absence and reusing its frame.
    let mut ids = [0u32; 2 + self_wire::MAX_RECORDS_V1];
    let count = svc6(
        NR_SELF,
        self_wire::OP_TASKS_V1,
        ids.as_mut_ptr() as u64,
        ids.len() as u64,
        0,
        0,
        0,
    );
    // SAFETY: UNMAP_LOCK protects the owners and the scratch stack. No
    // reference to another thread's still pending return frame is taken.
    let owners = unsafe { &mut (*UNMAP.get()).owners };
    let (group, tid) = (ids[0], ids[1]);
    let live = &ids[2..2 + (count as usize).min(self_wire::MAX_RECORDS_V1)];
    if count > 0
        && group != 0
        && tid != 0
        && let Some(i) = owners
            .iter()
            .position(|&o| vma::unmap_frame_free(o, group, tid, live, count as usize))
    {
        owners[i] = (group, tid);
        return Some(i);
    }
    None
}

fn munmap(a: u64, b: u64) -> i64 {
    let mut held = lock();
    let state = held.state();
    let end = vma::align_up(b, vma::PAGE).and_then(|len| a.checked_add(len));
    if end.is_some_and(|end| !state.room(a, end, 0)) {
        return -ENOMEM;
    }
    let ret = svc6(NR_MUNMAP, a, b, 0, 0, 0, 0);
    if ret == 0
        && let Some(end) = end
    {
        state.space.release(a, end);
        state.replace(a, end, None);
    }
    ret
}

/// Use the actual mapped regions, not the placement table (which can
/// include holes). Writes are coherent through the shared backing.
/// MS_SYNC additionally waits for the workspace to flush the file.
fn msync(start: u64, len: u64, flags: u64) -> i64 {
    let (end, wait) = match file_sync::request(start, len, flags) {
        Ok(request) => request,
        Err(rc) => return rc,
    };
    let mut held = lock();
    let mut cursor = start;
    while cursor < end {
        let Some(region) = region_from(cursor).filter(|r| r.start <= cursor && cursor < r.end)
        else {
            return -ENOMEM;
        };
        cursor = region.end;
    }
    if wait && let Some(files) = held.state().files.as_deref() {
        for file in files.meeting(start, end) {
            let rc = super::files::sync_mapped(file);
            if rc != 0 {
                return rc;
            }
        }
    }
    0
}

fn brk(request: u64) -> i64 {
    let mut held = lock();
    let state = held.state();
    let at = state.brk.or_new();
    let rw = u64::from(wire::PROT_READ | wire::PROT_WRITE);
    let anonymous = wire::MAP_PRIVATE | wire::MAP_ANONYMOUS;
    match vma::break_step(at, request) {
        BreakStep::Stay => return at.current as i64,
        BreakStep::Move => {}
        BreakStep::Map { start, end } => {
            let ret = state.issue(
                start,
                end - start,
                rw,
                anonymous,
                u64::MAX,
                0,
                Caller::Application,
            );
            if is_error(ret) {
                return at.current as i64;
            }
            state.space.occupy(start, end);
            state.brk = Break {
                current: at.current,
                mapped_end: end,
            };
        }
        BreakStep::Unmap { start, end } => {
            if svc6(NR_MUNMAP, start, end - start, 0, 0, 0, 0) != 0 {
                return at.current as i64;
            }
            state.space.release(start, end);
            state.brk = Break {
                current: at.current,
                mapped_end: start,
            };
        }
    }
    state.brk = Break {
        current: request,
        mapped_end: state.brk.or_new().mapped_end,
    };
    request as i64
}

/// The Kernel's region at or after `address`.
fn region_from(address: u64) -> Option<self_wire::RegionRecordV1> {
    let mut raw = [0u8; self_wire::REGION_RECORD_BYTES_V1];
    let n = svc6(
        NR_SELF,
        self_wire::OP_REGIONS_V1,
        address,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
        0,
    );
    if n <= 0 {
        return None;
    }
    self_wire::RegionRecordV1::from_bytes(&raw)
}

/// Whether the Kernel's list has no region meeting `[start, end)`.
fn kernel_free(start: u64, end: u64) -> bool {
    region_from(start).is_none_or(|region| region.start >= end)
}

/// Read the Kernel's list again: every range below the private band.
fn refresh(state: &mut State) {
    state.space.clear_below(vma::STANDARD_BAND.0);
    let mut raw = [0u8; BATCH * self_wire::REGION_RECORD_BYTES_V1];
    let mut from = 0u64;
    'list: loop {
        let n = svc6(
            NR_SELF,
            self_wire::OP_REGIONS_V1,
            from,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if n <= 0 {
            break;
        }
        for chunk in raw
            .chunks_exact(self_wire::REGION_RECORD_BYTES_V1)
            .take(n as usize)
        {
            let Some(region) = self_wire::RegionRecordV1::from_bytes(chunk) else {
                break 'list;
            };
            if region.end <= from {
                break 'list;
            }
            state.space.occupy(region.start, region.end);
            from = region.end;
        }
        if (n as usize) < BATCH {
            break;
        }
    }
    // The break's pages are the libOS's; keep them taken.
    state
        .space
        .occupy(vma::BREAK_BASE, state.brk.or_new().mapped_end);
    state.fresh = true;
}

fn mremap(a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let r = match vma::remap_args(a, b, c, d, e) {
        Ok(r) => r,
        Err(errno) => return errno,
    };
    let mut held = lock();
    // The old range lies in one region of the Kernel's.
    let Some(region) =
        region_from(r.old).filter(|region| region.start <= r.old && r.old_end() <= region.end)
    else {
        return -EFAULT;
    };
    let state = held.state();
    if state.book_overlaps(r.old, r.old_end())
        || r.to
            .is_some_and(|to| state.book_overlaps(to, to + r.new_len))
    {
        return -EINVAL;
    }
    if region.flags & 1 != 0 {
        return remap_shared(state, r);
    }
    remap_private(state, r, region.prot)
}

/// Add a mapping of an anonymous shared object owned by this libOS.
/// The region list may describe the underlying private *reservation*.
/// The caller retained the type at creation; require a real shared owner
/// (verified by the Kernel) instead of falling back to a private copy.
pub(super) fn own_alias(base: u64, bytes: u64) -> i64 {
    let flags = wire::MREMAP_MAYMOVE | wire::MREMAP_DONTUNMAP;
    match vma::remap_args(base, bytes, bytes, flags, 0) {
        Ok(r) => remap_shared(lock().state(), r),
        Err(rc) => rc,
    }
}

/// A shared object's range: the Kernel moves its pages (fixed form).
fn remap_shared(state: &mut State, r: vma::RemapArgs) -> i64 {
    let file = match state
        .files
        .as_deref()
        .map_or(Ok(None), |table| table.source(r.old, r.old_end()))
    {
        Ok(file) => file,
        Err(rc) => return rc,
    };
    if r.to.is_none() && !r.keep_old {
        if r.new_len <= r.old_len {
            if r.new_len < r.old_len && !state.room(r.old + r.new_len, r.old_end(), 0) {
                return -ENOMEM;
            }
            let ret = svc6(NR_MREMAP, r.old, r.old_len, r.new_len, 0, 0, 0);
            if !is_error(ret) {
                state.space.release(r.old + r.new_len, r.old_end());
                state.replace(r.old + r.new_len, r.old_end(), None);
            }
            return ret;
        }
        let Some(end) = r.old.checked_add(r.new_len) else {
            return -ENOMEM;
        };
        if !state.room(r.old, end, usize::from(file.is_some())) {
            return -ENOMEM;
        }
        let ret = svc6(NR_MREMAP, r.old, r.old_len, r.new_len, 0, 0, 0);
        if !is_error(ret) {
            state.space.occupy(r.old_end(), end);
            state.replace(r.old, end, file);
            return ret;
        }
        if !r.may_move {
            return ret;
        }
    }
    let to = match r.to {
        Some(to) => to,
        None => {
            let want = Want {
                hint: 0,
                len: r.new_len,
                private: false,
                reservation: false,
            };
            let Some(spot) = state
                .space
                .place(want)
                .filter(|spot| kernel_free(spot.start, spot.start + r.new_len))
            else {
                return -ENOMEM;
            };
            spot.start
        }
    };
    if state.files.as_deref().is_some_and(|table| {
        !table.room_to_move(r.old, r.old_end(), to, to + r.new_len, r.keep_old, file)
    }) {
        return -ENOMEM;
    }
    let flags = wire::fixed_move_flags_v1(r.keep_old);
    let ret = svc6(NR_MREMAP, r.old, r.old_len, r.new_len, flags, to, 0);
    if !is_error(ret) {
        state.space.occupy(to, to + r.new_len);
        state.replace(to, to + r.new_len, None);
        if !r.keep_old {
            state.space.release(r.old, r.old_end());
            state.replace(r.old, r.old_end(), None);
        }
        state.replace(to, to + r.new_len, file);
    }
    ret
}

/// A private range: the libOS shrinks it, grows it in place, or maps the
/// new range, copies the bytes and releases the old one.
fn remap_private(state: &mut State, r: vma::RemapArgs, prot: u32) -> i64 {
    let anonymous = wire::MAP_PRIVATE | wire::MAP_ANONYMOUS;
    if r.to.is_none() && !r.keep_old {
        if r.new_len == r.old_len {
            return r.old as i64;
        }
        if r.new_len < r.old_len {
            let ret = svc6(
                NR_MUNMAP,
                r.old + r.new_len,
                r.old_len - r.new_len,
                0,
                0,
                0,
                0,
            );
            if ret != 0 {
                return ret;
            }
            state.space.release(r.old + r.new_len, r.old_end());
            return r.old as i64;
        }
        let tail = r.old_end();
        let grow = r.new_len - r.old_len;
        if state.space.free(tail, tail + grow) {
            let ret = state.issue(
                tail,
                grow,
                u64::from(prot),
                anonymous,
                u64::MAX,
                0,
                Caller::Application,
            );
            if !is_error(ret) {
                state.space.occupy(tail, tail + grow);
                return r.old as i64;
            }
        }
        if !r.may_move {
            return -ENOMEM;
        }
    }
    // Map the new range writable for the copy, then give it its protection.
    let copy_prot = prot | wire::PROT_READ | wire::PROT_WRITE;
    let to = match r.to {
        Some(to) => {
            let flags = u64::from(anonymous | wire::MAP_FIXED);
            let ret = state.map_at(to, r.new_len, u64::from(copy_prot), flags, u64::MAX, 0);
            if is_error(ret) {
                return ret;
            }
            state.space.occupy(to, to + r.new_len);
            to
        }
        None => {
            let want = Want {
                hint: 0,
                len: r.new_len,
                private: true,
                reservation: false,
            };
            let mut placed = None;
            for _ in 0..ATTEMPTS {
                let Some(spot) = state.space.place(want) else {
                    break;
                };
                let ret = state.issue(
                    spot.start,
                    r.new_len,
                    u64::from(copy_prot),
                    anonymous,
                    u64::MAX,
                    0,
                    Caller::Application,
                );
                if !is_error(ret) {
                    state.space.commit(spot, ret as u64, r.new_len, want);
                    placed = Some(ret as u64);
                    break;
                }
                match ret {
                    ret if ret == -EINVAL && spot.guess.is_some() => {
                        state.space.set_band(if spot.guess == Some(Band::Wide) {
                            Band::Standard
                        } else {
                            Band::Wide
                        });
                    }
                    ret if ret == -EEXIST => state.space.occupy(spot.start, spot.start + r.new_len),
                    ret => return ret,
                }
            }
            let Some(to) = placed else {
                return -ENOMEM;
            };
            to
        }
    };
    if prot & wire::PROT_READ != 0 {
        let bytes = r.old_len.min(r.new_len) as usize;
        // SAFETY: the old range is a readable mapping of the caller's, the
        // new one a fresh writable mapping that does not overlap it.
        unsafe { core::ptr::copy_nonoverlapping(r.old as *const u8, to as *mut u8, bytes) };
    }
    if copy_prot != prot {
        svc6(NR_MPROTECT, to, r.new_len, u64::from(prot), 0, 0, 0);
    }
    if r.keep_old {
        // The old range stays mapped, its pages fresh.
        let flags = u64::from(anonymous | wire::MAP_FIXED);
        svc6(
            NR_MMAP,
            r.old,
            r.old_len,
            u64::from(prot),
            flags,
            u64::MAX,
            0,
        );
    } else if svc6(NR_MUNMAP, r.old, r.old_len, 0, 0, 0, 0) == 0 {
        state.space.release(r.old, r.old_end());
    }
    to as i64
}
