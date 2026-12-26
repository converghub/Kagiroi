//! Call-site rewriting: a redirected `svc #0` in libc's text becomes a branch
//! to a per-site trampoline, so later calls from that site skip the Kernel's
//! redirect.
//!
//! Preparation runs once in the pre-main hook (one thread): libc's text is
//! made writable in place (private pages, so a forked child never shares a
//! rewrite). A site is rewritten only after its trampoline is complete and
//! synchronized, with one aligned 32-bit store, so other threads executing
//! the site see either the `svc` or the branch. Only sites of the numbers in
//! `fast_mask` are rewritten; their calls stay judged by a Linux syscall
//! filter because the libOS re-issues any call it does not own unchanged.
use core::sync::atomic::{AtomicU32, Ordering};

use linux_libos::{SVC0, encode_branch};

use super::{Global, svc6};

const NR_MPROTECT: u64 = 226;
const PROT_RW: u64 = 3;
const PROT_RWX: u64 = 7;
const MAP_PRIVATE_ANON: u64 = 0x22;
const MAP_FIXED: u64 = 0x10;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_PHDR: u32 = 6;
const PF_X: u32 = 1;
const DT_DEBUG: u64 = 21;
// Reserve two pages of the debug image for the cooperative scheduler.
// Slots are a cache; a miss takes the original redirect path.
// The linker checks the template and the overall image independently.
const SLOT_BYTES: u64 = 240;
const SLOTS: usize = if cfg!(recovery_diagnostic) { 221 } else { 256 };
const TRAMP_BYTES: usize = SLOTS * SLOT_BYTES as usize;
/// A little under the 128 MiB reach of `b`.
const REACH: u64 = 0x7f0_0000;
/// libc's text is a few MiB; anything larger is not what we looked for.
const TEXT_LIMIT: u64 = 8 << 20;

unsafe extern "C" {
    static libos_tramp_template: u32;
    static libos_tramp_back1: u32;
    static libos_tramp_back2: u32;
    static libos_tramp_mask: u32;
    static libos_tramp_fast: u32;
    static libos_tramp_end: u32;
    fn libos_fast_entry();
}

#[unsafe(link_section = ".libos_tramp")]
static TRAMP: Global<[u8; TRAMP_BYTES]> = Global::new([0; TRAMP_BYTES]);

struct Patch {
    text_lo: u64,
    text_hi: u64,
    slots_used: usize,
}

static PATCH: Global<Patch> = Global::new(Patch {
    text_lo: 0,
    text_hi: 0,
    slots_used: 0,
});
/// 1 while sites may be rewritten.
static ENABLED: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

fn read<T: Copy>(address: u64) -> T {
    // SAFETY: callers pass addresses inside mapped ELF images (checked headers).
    unsafe { (address as *const T).read_unaligned() }
}

pub(super) fn sync_code(address: u64, len: u64) {
    let mut a = address & !63;
    while a < address + len {
        // SAFETY: cache maintenance by VA on mapped code.
        unsafe { core::arch::asm!("dc cvau, {}", in(reg) a, options(nostack)) };
        a += 64;
    }
    // SAFETY: barriers.
    unsafe { core::arch::asm!("dsb ish", options(nostack)) };
    let mut a = address & !63;
    while a < address + len {
        // SAFETY: as above.
        unsafe { core::arch::asm!("ic ivau, {}", in(reg) a, options(nostack)) };
        a += 64;
    }
    // SAFETY: barriers.
    unsafe { core::arch::asm!("dsb ish", "isb", options(nostack)) };
}

/// The main program's `r_debug` (its DT_DEBUG entry, set by the dynamic linker).
fn r_debug(phdr: u64, phnum: u64) -> Option<u64> {
    let mut bias = None;
    let mut dynamic = None;
    for i in 0..phnum.min(64) {
        let ph = phdr + i * 56;
        match read::<u32>(ph) {
            PT_PHDR => bias = Some(phdr.wrapping_sub(read::<u64>(ph + 16))),
            PT_DYNAMIC => dynamic = Some(read::<u64>(ph + 16)),
            _ => {}
        }
    }
    let mut entry = bias?.wrapping_add(dynamic?);
    for _ in 0..512 {
        let (tag, value) = (read::<u64>(entry), read::<u64>(entry + 8));
        if tag == 0 {
            return None;
        }
        if tag == DT_DEBUG {
            return (value != 0).then_some(value);
        }
        entry += 16;
    }
    None
}

fn is_libc(name: u64) -> bool {
    if name == 0 {
        return false;
    }
    let mut len = 0u64;
    while len < 4096 && read::<u8>(name + len) != 0 {
        len += 1;
    }
    let want = b"/libc.so.6";
    len >= want.len() as u64
        && (0..want.len()).all(|i| read::<u8>(name + len - want.len() as u64 + i as u64) == want[i])
}

/// libc's executable segment, page aligned.
fn libc_text(r_debug: u64) -> Option<(u64, u64)> {
    let mut map = read::<u64>(r_debug + 8);
    for _ in 0..4096 {
        if map == 0 {
            return None;
        }
        let (base, name, next) = (
            read::<u64>(map),
            read::<u64>(map + 8),
            read::<u64>(map + 24),
        );
        if is_libc(name) {
            if read::<u32>(base) != u32::from_le_bytes(*b"\x7fELF") {
                return None;
            }
            let (phoff, phnum) = (read::<u64>(base + 0x20), read::<u16>(base + 0x38) as u64);
            for i in 0..phnum.min(64) {
                let ph = base + phoff + i * 56;
                if read::<u32>(ph) == PT_LOAD && read::<u32>(ph + 4) & PF_X != 0 {
                    let start = base + read::<u64>(ph + 16);
                    let lo = start & !4095;
                    let hi = (start + read::<u64>(ph + 40) + 4095) & !4095;
                    return (hi > lo && hi - lo <= TEXT_LIMIT).then_some((lo, hi));
                }
            }
            return None;
        }
        map = next;
    }
    None
}

/// Make libc's text writable in place; when the Kernel refuses that for a
/// file mapping, move it onto private anonymous pages with the same bytes.
fn make_writable(lo: u64, len: u64) -> bool {
    if svc6(NR_MPROTECT, lo, len, PROT_RWX, 0, 0, 0) == 0 {
        return true;
    }
    let tmp = super::memory::own_map(len, PROT_RW, MAP_PRIVATE_ANON, u64::MAX, 0);
    if (-4095..0).contains(&tmp) {
        return false;
    }
    let tmp = tmp as u64;
    // SAFETY: both ranges are mapped and `len` bytes long; one thread runs.
    unsafe { core::ptr::copy_nonoverlapping(lo as *const u8, tmp as *mut u8, len as usize) };
    let moved = super::memory::mmap(
        lo,
        len,
        PROT_RWX,
        MAP_PRIVATE_ANON | MAP_FIXED,
        u64::MAX,
        0,
        super::memory::Caller::Own,
    );
    if (-4095..0).contains(&moved) {
        // Refused before any change (an argument or permission check):
        // libc keeps its text and no site is rewritten.
        super::memory::own_unmap(tmp, len);
        return false;
    }
    if moved != lo as i64 {
        // libc's text is gone; nothing can continue.
        super::exit_group(127);
    }
    // SAFETY: as above.
    unsafe { core::ptr::copy_nonoverlapping(tmp as *const u8, lo as *mut u8, len as usize) };
    super::memory::own_unmap(tmp, len);
    sync_code(lo, len);
    true
}

/// Pre-main: find libc's text and allow rewriting when the trampoline area
/// reaches all of it.
pub(super) fn prepare(phdr: u64, phnum: u64) {
    let Some((lo, hi)) = r_debug(phdr, phnum).and_then(libc_text) else {
        return;
    };
    let tramp_lo = TRAMP.get() as u64;
    let tramp_hi = tramp_lo + TRAMP_BYTES as u64;
    let far = if tramp_lo >= hi {
        tramp_hi - lo
    } else {
        hi - tramp_lo
    };
    if far >= REACH || !make_writable(lo, hi - lo) {
        return;
    }
    // SAFETY: one thread before the program starts.
    unsafe {
        let patch = PATCH.get();
        (*patch).text_lo = lo;
        (*patch).text_hi = hi;
    }
    // The last slot holds the judged-call stub (see `judged_call`).
    let stub = TRAMP.get() as u64 + (SLOTS as u64 - 1) * SLOT_BYTES;
    // SAFETY: the last trampoline slot, never given to a call site.
    unsafe {
        let words = stub as *mut u32;
        words.write(0xaa06_03e8); // mov x8, x6
        words.add(1).write(0xd400_0001); // svc #0
        words.add(2).write(0xd65f_03c0); // ret
    }
    sync_code(stub, 12);
    ENABLED.store(1, Ordering::Release);
}

/// The judged-call stub (outside the libOS text) while rewriting is on: a
/// signal upcall never interrupts a libOS call there.
pub(super) fn judged_stub() -> Option<(u64, u64)> {
    if ENABLED.load(Ordering::Acquire) == 0 {
        return None;
    }
    let stub = TRAMP.get() as u64 + (SLOTS as u64 - 1) * SLOT_BYTES;
    Some((stub, stub + 12))
}

/// Issue a call from the trampoline area, outside the redirect passthrough
/// range: a Linux syscall filter judges it as the application's call and the
/// redirect delivers it to the libOS. Used for a call that arrived on a
/// rewritten site (no filter saw it) before the libOS serves it. Without
/// rewriting there are no such calls; the call is then issued directly.
pub(super) fn judged_call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    if ENABLED.load(Ordering::Acquire) == 0 {
        return super::svc6(nr, a, b, c, d, e, f);
    }
    let stub = TRAMP.get() as u64 + (SLOTS as u64 - 1) * SLOT_BYTES;
    // SAFETY: the stub written by `prepare` (x0-x5 arguments, x6 number).
    let call: extern "C" fn(u64, u64, u64, u64, u64, u64, u64) -> i64 =
        unsafe { core::mem::transmute(stub as usize) };
    call(a, b, c, d, e, f, nr)
}

fn offset(label: &u32) -> usize {
    (label as *const u32 as usize) - (&raw const libos_tramp_template as usize)
}

/// Rewrite the `svc #0` at `site` (an address in libc's text that was just
/// redirected) into a branch to a new trampoline slot.
pub(super) fn maybe_patch(site: u64) {
    if ENABLED.load(Ordering::Acquire) == 0 {
        return;
    }
    // SAFETY: text_lo/hi are written before ENABLED and never change.
    let (lo, hi) = unsafe { ((*PATCH.get()).text_lo, (*PATCH.get()).text_hi) };
    if site < lo || site + 4 > hi || site % 4 != 0 {
        return;
    }
    if LOCK.swap(1, Ordering::Acquire) != 0 {
        return; // another thread is rewriting; this site is tried again next call
    }
    rewrite(site);
    LOCK.store(0, Ordering::Release);
}

fn rewrite(site: u64) {
    // SAFETY: under LOCK.
    let patch = unsafe { &mut *PATCH.get() };
    let site_word = site as *mut u32;
    // SAFETY: inside libc's writable text.
    if unsafe { core::ptr::read_volatile(site_word) } != SVC0 || patch.slots_used >= SLOTS - 1 {
        return;
    }
    let slot = TRAMP.get() as u64 + patch.slots_used as u64 * SLOT_BYTES;
    // SAFETY: the template labels are in this image's text.
    let (back1, back2, mask_at, fast_at, end) = unsafe {
        (
            offset(&libos_tramp_back1),
            offset(&libos_tramp_back2),
            offset(&libos_tramp_mask),
            offset(&libos_tramp_fast),
            offset(&libos_tramp_end),
        )
    };
    if end > SLOT_BYTES as usize {
        return;
    }
    let (Some(b1), Some(b2), Some(to_slot)) = (
        encode_branch(slot + back1 as u64, site + 4),
        encode_branch(slot + back2 as u64, site + 4),
        encode_branch(site, slot),
    ) else {
        return;
    };
    let template = &raw const libos_tramp_template as *const u8;
    let mask = super::fast_mask();
    // SAFETY: the slot is unused trampoline memory (R+W+X) of SLOT_BYTES >= end.
    unsafe {
        core::ptr::copy_nonoverlapping(template, slot as *mut u8, end);
        ((slot + back1 as u64) as *mut u32).write(b1);
        ((slot + back2 as u64) as *mut u32).write(b2);
        ((slot + mask_at as u64) as *mut [u64; 4]).write_unaligned(mask);
        ((slot + fast_at as u64) as *mut u64)
            .write_unaligned(libos_fast_entry as *const () as usize as u64);
    }
    sync_code(slot, SLOT_BYTES);
    // SAFETY: one aligned word; readers see the svc or the branch.
    unsafe { (*(site_word as *const AtomicU32)).store(to_slot, Ordering::Release) };
    sync_code(site, 4);
    patch.slots_used += 1;
}
