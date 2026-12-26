//! Newer Kernel code over the same statics (`abi::kernel_code`).
//!
//! A slot is written once, checked, and then mapped for execution for good.
//! [`VECTORS`] names the vectors every core shall enter by; a core takes them
//! on its way out of an exception, where no Kernel frame of it is left that
//! the change could matter to. Nothing waits for another core: both codes use
//! the same data in the same form, which the host compares before it signs.
//!
//! Policy (whether, when, and going back) is DisplayOS'.

use super::live_code_core::{Custody, Refusal};
use abi::errno::{EBUSY, EFAULT, EINVAL, EIO, ENODEV, ENOENT, EPERM, ESTALE};
use abi::kernel_code as wire;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use sha2::{Digest as _, Sha256};

const CORES: usize = super::cpu::MAX_CORE;

/// 0 until the first change.
static VECTORS: AtomicU64 = AtomicU64::new(0);
/// What each core took last.
static TAKEN: [AtomicU64; CORES] = [const { AtomicU64::new(0) }; CORES];
static CUSTODY: spin::Mutex<Custody> = spin::Mutex::new(Custody::new());
/// The vectors the Kernel was started with; the first change notes them.
static STARTED: AtomicU64 = AtomicU64::new(0);

/// The machine starts again when the Kernel stops (`wire::RUN_RESTARTS`).
static RESTARTS: AtomicBool = AtomicBool::new(false);

/// A core that stopped for good, its record written, comes here before it
/// parks. It returns when the machine is to stay as it is.
pub(crate) fn stopped() {
    if RESTARTS.load(Ordering::Acquire) {
        super::machine_power::restart();
    }
}

/// The last Rust call before every return from an exception makes this.
#[inline(always)]
pub(super) fn take_vectors() {
    let wanted = VECTORS.load(Ordering::Acquire);
    if wanted == 0 {
        return;
    }
    let core = super::cpu::current_core_id();
    let Some(taken) = TAKEN.get(core) else {
        return;
    };
    if taken.load(Ordering::Relaxed) == wanted {
        return;
    }
    // SAFETY: `wanted` is the start of code that was mapped for execution
    // before it was published here; exceptions are masked up to the ERET.
    unsafe {
        asm!("msr vbar_el1, {}", "isb", in(reg) wanted, options(nostack, preserves_flags));
    }
    taken.store(wanted, Ordering::Release);
}

/// New code answers it before any core runs it for real: it executes here,
/// and it finds the statics where they are.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn kagiroi_live_probe_v1() -> u64 {
    &raw const CUSTODY as u64 ^ u64::from_le_bytes(wire::MAGIC)
}

/// Where the slots begin; 0 when this image has no room for them.
fn region() -> u64 {
    unsafe extern "C" {
        static __kagiroi_live_code: u8;
    }
    &raw const __kagiroi_live_code as u64
}

/// The key code must be signed with, from the values this start was given.
fn key() -> Option<[u8; 32]> {
    let mut text = [0; 64];
    let read = crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/live_key", &mut text);
    if read != Some(text.len()) {
        return None;
    }
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut key = [0; 32];
    for (byte, pair) in key.iter_mut().zip(text.chunks_exact(2)) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(key)
}

fn signed(page: &[u8; wire::PAGE]) -> Option<bool> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let key = VerifyingKey::from_bytes(&key()?).ok()?;
    let mut message = [0; wire::CONTEXT.len() + wire::SIGNED];
    message[..wire::CONTEXT.len()].copy_from_slice(wire::CONTEXT);
    message[wire::CONTEXT.len()..].copy_from_slice(&page[..wire::SIGNED]);
    let signature = Signature::from_slice(&page[wire::SIGNED..]).ok()?;
    Some(key.verify_strict(&message, &signature).is_ok())
}

/// The code this Kernel was started with is the one `head` goes on from.
fn from_this_start(head: &wire::Head) -> bool {
    unsafe extern "C" {
        static __kernel_exec_start: u8;
        static __kernel_exec_end: u8;
    }
    let first = &raw const __kernel_exec_start as u64;
    let last = &raw const __kernel_exec_end as u64;
    let mut hash = Sha256::new();
    for (start, length) in head.started {
        if start < first || length > last - first || start > last - length {
            return false;
        }
        // SAFETY: inside the started Kernel's own code, never written.
        hash.update(unsafe { core::slice::from_raw_parts(start as *const u8, length as usize) });
    }
    <[u8; 32]>::from(hash.finalize()) == head.started_digest
}

fn copy_in(from: u64, bytes: &mut [u8]) -> Result<(), isize> {
    super::syscall::copy_unlocked_from_user(from, bytes).map_err(|()| EFAULT)
}

fn begin(page: u64, bytes: u64) -> Result<isize, isize> {
    if bytes != wire::PAGE as u64 {
        return Err(EINVAL);
    }
    if region() == 0 {
        return Err(ENODEV);
    }
    let mut head = [0; wire::PAGE];
    copy_in(page, &mut head)?;
    // Nothing of the page counts before its signature does.
    if signed(&head) != Some(true) {
        return Err(EPERM);
    }
    let head = wire::Head::decode(&head).ok_or(EINVAL)?;
    if !from_this_start(&head) {
        return Err(ESTALE);
    }
    let mut custody = CUSTODY.lock();
    custody.begin(head, region()).map_err(refused)?;
    for segment in head.segments {
        // SAFETY: a slot without code is memory nobody but this file uses.
        unsafe {
            core::ptr::write_bytes(
                (segment.address + segment.file) as *mut u8,
                0,
                (segment.size - segment.file) as usize,
            );
        }
    }
    Ok(0)
}

fn part(from: u64, bytes: u64) -> Result<isize, isize> {
    let count = usize::try_from(bytes)
        .ok()
        .filter(|&count| count != 0 && count <= wire::PART_MAX)
        .ok_or(EINVAL)?;
    let mut custody = CUSTODY.lock();
    let mut done = 0;
    while done < count {
        let (place, room) = custody.place().map_err(refused)?;
        let now = room.min((count - done) as u64) as usize;
        let mut filling = [0; wire::PAGE];
        let bytes = match place {
            // SAFETY: inside the slot begun, which no code uses yet.
            Some(place) => unsafe { core::slice::from_raw_parts_mut(place as *mut u8, now) },
            None => &mut filling[..now],
        };
        copy_in(from + done as u64, bytes)?;
        // Read back from the Kernel's memory: the caller cannot change it.
        custody.took(bytes);
        done += now;
    }
    Ok(0)
}

fn run(vectors: u64, how: u64) -> Result<isize, isize> {
    if how & !wire::RUN_RESTARTS != 0 {
        return Err(EINVAL);
    }
    let mut custody = CUSTODY.lock();
    if STARTED.load(Ordering::Relaxed) == 0 {
        let vectors: u64;
        // SAFETY: a read; nothing changed the vectors of this start so far.
        unsafe {
            asm!("mrs {}, vbar_el1", out(reg) vectors, options(nomem, nostack, preserves_flags))
        };
        STARTED.store(vectors, Ordering::Relaxed);
    }
    if vectors != 0 && !custody.holds(vectors) {
        let head = custody.finish(vectors).map_err(refused)?;
        let [code, constants, _] = head.segments;
        // SAFETY: the whole slot is written and checked; nothing writes to
        // these blocks again.
        unsafe {
            super::cpu::cache_clean_invalidate_icache_range(
                code.address as *const u8,
                code.file as usize,
            );
            super::paging::settle_live_code(
                code.address..code.blocks_end(),
                constants.address..constants.blocks_end(),
            );
            let probe: extern "C" fn() -> u64 = core::mem::transmute(head.probe as *const ());
            if probe() != kagiroi_live_probe_v1() {
                return Err(EIO);
            }
        }
        custody.keep(vectors);
    }
    let wanted = if vectors == 0 {
        STARTED.load(Ordering::Relaxed)
    } else {
        vectors
    };
    // Before any core can enter it.
    RESTARTS.store(how & wire::RUN_RESTARTS != 0, Ordering::Release);
    VECTORS.store(wanted, Ordering::Release);
    Ok(0)
}

fn status(out: u64, bytes: u64) -> Result<isize, isize> {
    if bytes != wire::STATUS_BYTES as u64 {
        return Err(EINVAL);
    }
    let wanted = VECTORS.load(Ordering::Acquire);
    let (online, _) = super::cpu::online_cpu_topology_snapshot();
    let changed = TAKEN
        .iter()
        .enumerate()
        .filter(|(core, taken)| {
            u64::from(online) >> core & 1 != 0 && taken.load(Ordering::Acquire) == wanted
        })
        .count();
    let status = wire::Status {
        region: region(),
        used: CUSTODY.lock().used(),
        runs: if wanted == STARTED.load(Ordering::Relaxed) {
            0
        } else {
            wanted
        },
        cores: online.count_ones(),
        changed: changed as u32,
    };
    super::syscall::copy_unlocked_to_user(out, &status.bytes()).map_err(|()| EFAULT)?;
    Ok(0)
}

fn refused(why: Refusal) -> isize {
    match why {
        Refusal::Shape => EINVAL,
        Refusal::Taken => EBUSY,
        Refusal::Nothing => ENOENT,
        Refusal::Contents => EIO,
    }
}

/// `SYS_EXO_KERNEL_CODE_V1`, for the process that shows the desktop only.
pub(super) fn syscall(caller: Option<u32>, args: [u64; 6]) -> isize {
    if caller != Some(crate::storage::DISPLAYOS_PID) {
        return -EPERM;
    }
    let done = match args {
        [wire::OP_STATUS, out, bytes, 0, 0, 0] => status(out, bytes),
        [wire::OP_BEGIN, page, bytes, 0, 0, 0] => begin(page, bytes),
        [wire::OP_PART, from, bytes, 0, 0, 0] => part(from, bytes),
        [wire::OP_RUN, vectors, how, 0, 0, 0] => run(vectors, how),
        _ => Err(EINVAL),
    };
    done.unwrap_or_else(|errno| -errno)
}
