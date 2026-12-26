//! clock_gettime and clock_getres (stage M, clocks; rules in
//! `linux_libos::clock`), and the clock samples of the libOS's other
//! answers (gettimeofday, the sleeps, the futex deadlines, getrusage).
//!
//! The Kernel answers no clock call. It returns facts (675): the boot's
//! wall-clock base and which counter its monotonic clock reads, learned once
//! per image (a fork keeps them), and the CPU time charged to the calling
//! thread and its group, asked for each CPU-time sample. The counters are
//! read here (EL0 reads both). The facts call is an own-process native, so a
//! process with restricted credentials or a Linux syscall filter samples the
//! same way; neither number is in `fast_mask`, so a filter judges the
//! application's call first. The Kernel's generator checks an output first
//! (EFAULT for one the caller cannot write, `values::write_checked`).
use core::sync::atomic::{AtomicU64, Ordering};

use abi::self_resource_facts::{SELF_RESOURCE_FACTS_BYTES_V1, SelfResourceFactsV1};
use linux_libos::clock::{self as rules, Source};

use super::svc6;

pub(super) const NR_CLOCK_GETTIME: u64 = 113;
pub(super) const NR_CLOCK_GETRES: u64 = 114;
const NR_SELF_RESOURCE_FACTS: u64 = abi::syscall::SYS_EXO_SELF_RESOURCE_FACTS_V1 as u64;
const EINVAL: i64 = 22;

/// The boot's clock facts once known: `KNOWN`, `VIRTUAL` and the base in the
/// low bits.
static BOOT: AtomicU64 = AtomicU64::new(0);
const KNOWN: u64 = 1 << 63;
const VIRTUAL: u64 = 1 << 62;
const BASE: u64 = VIRTUAL - 1;

/// The Kernel's facts of the caller's own resources.
pub(super) fn own_resources() -> Result<SelfResourceFactsV1, i64> {
    let mut raw = [0u8; SELF_RESOURCE_FACTS_BYTES_V1];
    let ret = svc6(
        NR_SELF_RESOURCE_FACTS,
        (&raw mut raw) as u64,
        raw.len() as u64,
        0,
        0,
        0,
        0,
    );
    if ret < 0 {
        return Err(ret);
    }
    let facts = SelfResourceFactsV1::from_bytes(&raw);
    let virtual_bit = if facts.monotonic_virtual != 0 {
        VIRTUAL
    } else {
        0
    };
    BOOT.store(
        KNOWN | virtual_bit | (facts.boot_wallclock_seconds & BASE),
        Ordering::Relaxed,
    );
    Ok(facts)
}

/// The wall-clock base and whether the monotonic counter is the virtual one.
fn boot() -> (u64, bool) {
    let mut known = BOOT.load(Ordering::Relaxed);
    if known & KNOWN == 0 && own_resources().is_ok() {
        known = BOOT.load(Ordering::Relaxed);
    }
    (known & BASE, known & VIRTUAL != 0)
}

fn cntpct() -> u64 {
    let ticks: u64;
    // SAFETY: the Kernel lets EL0 read the physical counter (CNTKCTL_EL1.EL0PCTEN).
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntpct_el0", out(reg) ticks, options(nomem, nostack, preserves_flags));
    }
    ticks
}

/// The monotonic clock: the counter the Kernel's monotonic clock reads.
pub(super) fn monotonic() -> [i64; 2] {
    let ticks = if boot().1 {
        super::arm::cntvct()
    } else {
        cntpct()
    };
    rules::split_ticks(ticks, super::arm::cntfrq())
}

/// The wall clock: the boot's base plus the physical counter.
pub(super) fn wall() -> [i64; 2] {
    rules::wall(boot().0, cntpct(), super::arm::cntfrq())
}

/// The time of `clock` now (EINVAL for an unknown clock).
pub(super) fn now(clock: u64) -> Result<[i64; 2], i64> {
    match rules::source(clock) {
        Some(Source::Wall) => Ok(wall()),
        Some(Source::Monotonic) => Ok(monotonic()),
        Some(Source::GroupCpu) => own_resources().map(|f| rules::split_ns(f.group_cpu_ns)),
        Some(Source::ThreadCpu) => own_resources().map(|f| rules::split_ns(f.thread_cpu_ns)),
        None => Err(-EINVAL),
    }
}

fn timespec_bytes(ts: [i64; 2]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&ts[0].to_le_bytes());
    out[8..].copy_from_slice(&ts[1].to_le_bytes());
    out
}

/// clock_gettime(clock, tp).
pub(super) fn gettime(clock: u64, tp: u64) -> i64 {
    match now(clock) {
        Ok(ts) => super::values::write_checked(tp, &timespec_bytes(ts)),
        Err(errno) => errno,
    }
}

/// clock_getres(clock, res): 1 ns for every known clock; a null `res`
/// writes nothing.
pub(super) fn getres(clock: u64, res: u64) -> i64 {
    if rules::source(clock).is_none() {
        return -EINVAL;
    }
    if res == 0 {
        return 0;
    }
    super::values::write_checked(res, &timespec_bytes([0, rules::RESOLUTION_NS]))
}

/// Write the timespec `ts` to the caller's `dst` (checked first).
pub(super) fn write_timespec(dst: u64, ts: [i64; 2]) -> i64 {
    super::values::write_checked(dst, &timespec_bytes(ts))
}
