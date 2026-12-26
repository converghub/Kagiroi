use core::arch::asm;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

pub use crate::arch::core_geometry::MAX_CORE;
const INVALID_MPIDR: u64 = u64::MAX;

use super::el0_features::BootCpuFeature;
static EL0_FEATURES: [BootCpuFeature; abi::version::AARCH64_EL0_CPU_FEATURES.len()] =
    [const { BootCpuFeature::new() }; abi::version::AARCH64_EL0_CPU_FEATURES.len()];
fn cpu_guarantees() -> impl Iterator<Item = (u64, &'static BootCpuFeature)> {
    abi::version::AARCH64_EL0_CPU_FEATURES
        .iter()
        .map(|&(_, bit)| bit)
        .zip(EL0_FEATURES.iter())
}
static ONLINE_CPU_BITMAP: AtomicU64 = AtomicU64::new(1);
// Even values are stable snapshots; odd values serialize one topology writer.
// The externally visible generation is `sequence / 2`, starts at one, and is
// never reset by boot/recovery initialization.
static ONLINE_CPU_TOPOLOGY_SEQUENCE: AtomicU64 = AtomicU64::new(2);
const PRIMARY_BOOT_TOPOLOGY_PUBLISHED_SEQUENCE: u64 = 4;
static ONLINE_CPU_TOPOLOGY_READERS: AtomicUsize = AtomicUsize::new(0);
static DESIRED_CPU_COUNT: AtomicUsize = AtomicUsize::new(1);
static CORE_MPIDR: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(INVALID_MPIDR) }; MAX_CORE];
static REVERSIBLE_DAIF_ACTIVE: [AtomicBool; MAX_CORE] =
    [const { AtomicBool::new(false) }; MAX_CORE];
static REVERSIBLE_DAIF_FAILED: [AtomicBool; MAX_CORE] =
    [const { AtomicBool::new(false) }; MAX_CORE];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnlineTopologyUpdateErrorV1 {
    GenerationExhausted,
    ReadersActive,
    CpuFeatureMismatch,
}

/// Read-side exclusion for one coherent topology incarnation. Writers take
/// the sequence odd first and fail closed while any reader owns this token.
pub(crate) struct OnlineTopologyReadGuardV1 {
    bitmap: u64,
    generation: u64,
}

impl OnlineTopologyReadGuardV1 {
    pub(crate) const fn snapshot(&self) -> (u64, u64) {
        (self.bitmap, self.generation)
    }
}

impl Drop for OnlineTopologyReadGuardV1 {
    fn drop(&mut self) {
        ONLINE_CPU_TOPOLOGY_READERS.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) fn acquire_online_topology_read_guard() -> OnlineTopologyReadGuardV1 {
    ONLINE_CPU_TOPOLOGY_READERS.fetch_add(1, Ordering::AcqRel);
    let (bitmap, generation) = online_cpu_topology_snapshot();
    OnlineTopologyReadGuardV1 { bitmap, generation }
}

pub struct ArchImpl;

#[inline(always)]
pub fn current_mpidr() -> u64 {
    let mut mpidr: u64 = 0;
    unsafe {
        asm!(
            "mrs {val}, mpidr_el1",
            val = out(reg) mpidr,
            options(nostack, preserves_flags)
        );
    }
    mpidr & 0x00FF_FFFF
}

/// Publish the cold-boot BSP topology without an exclusive-access loop.
///
/// # Safety
///
/// Call exactly once from the BSP before enabling the stage-1 MMU, starting
/// secondary CPUs, or admitting any topology reader. Re-entry would roll the
/// topology generation back to the cold-boot incarnation.
pub(crate) unsafe fn init_primary_core_mapping_pre_mmu_once() {
    let mpidr = current_mpidr();

    // Arm treats data accesses as Device memory while SCTLR_EL1.M is clear, so
    // an LL/SC loop is not a valid forward-progress primitive under HVF. The
    // final sequence store publishes every preceding boot field at generation
    // two. Runtime topology writers keep using the CAS path after MMU enable.
    CORE_MPIDR[0].store(mpidr, Ordering::Release);
    DESIRED_CPU_COUNT.store(1, Ordering::Release);
    ONLINE_CPU_BITMAP.store(1, Ordering::Release);
    ONLINE_CPU_TOPOLOGY_SEQUENCE.store(PRIMARY_BOOT_TOPOLOGY_PUBLISHED_SEQUENCE, Ordering::Release);
}

pub fn set_desired_cpu_count(count: usize) {
    #[cfg(feature = "aarch64-live-entry-cycle")]
    assert_eq!(live_topology::SEALED_GENERATION.load(Ordering::Acquire), 0);
    let clamped = count.clamp(1, MAX_CORE);
    DESIRED_CPU_COUNT.store(clamped, Ordering::Release);
}

pub fn set_core_mpidr(core_id: usize, mpidr: u64) {
    #[cfg(feature = "aarch64-live-entry-cycle")]
    assert_eq!(live_topology::SEALED_GENERATION.load(Ordering::Acquire), 0);
    let idx = core_id.min(MAX_CORE - 1);
    CORE_MPIDR[idx].store(mpidr & 0x00FF_FFFF, Ordering::Release);
}

pub fn core_mpidr(core_id: usize) -> Option<u64> {
    let idx = core_id.min(MAX_CORE - 1);
    #[cfg(feature = "aarch64-live-entry-cycle")]
    let value = live_topology::read(2 + idx as u64);
    #[cfg(not(feature = "aarch64-live-entry-cycle"))]
    let value = CORE_MPIDR[idx].load(Ordering::Acquire);
    if value == INVALID_MPIDR {
        None
    } else {
        Some(value)
    }
}

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(super) fn live_topology_snapshot() -> [u64; 6] {
    core::array::from_fn(|field| live_topology::read(field as u64))
}

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(super) fn stage_live_topology(target: u64, layout: u64) -> Option<[u64; 6]> {
    live_topology::stage(target, layout)
}

#[cfg(feature = "aarch64-live-entry-cycle")]
mod live_topology {
    use super::{AtomicU64, CORE_MPIDR, DESIRED_CPU_COUNT, INVALID_MPIDR, MAX_CORE};
    use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

    const _: () = assert!(MAX_CORE == 4);
    const MASK: u64 = 0x00ff_ffff;
    const ONLINE: u64 = 0xf;
    pub(super) static SEALED_GENERATION: AtomicU64 = AtomicU64::new(0);

    // Each ELF supplies the byte offsets for four 24-bit MPIDRs, the
    // valid mask and the CPU count. Separate storage lets V2 -> V2 replace
    // the layout without ever editing a table used by running readers.
    type Table = [AtomicU64; 3];
    #[unsafe(no_mangle)]
    static KAGIROI_LIVE_TOPOLOGY_V2: [Table; 2] = [const { [const { AtomicU64::new(0) }; 3] }; 2];

    unsafe extern "C" {
        fn kagiroi_live_topology_reader(field: u64) -> u64;
        static kagiroi_topology_layout: u64;
    }

    fn active_layout() -> u64 {
        unsafe { core::ptr::addr_of!(kagiroi_topology_layout).read_volatile() }
    }

    fn table(layout: u64) -> Option<&'static Table> {
        KAGIROI_LIVE_TOPOLOGY_V2
            .iter()
            .find(|t| t[0].load(Acquire) == layout)
    }

    fn unpack(layout: u64, field: u64) -> u64 {
        let Some(t) = table(layout) else {
            return INVALID_MPIDR;
        };
        let byte = |i: u64| {
            let slot = (layout >> (i * 4)) & 15;
            (t[1 + (slot >> 3) as usize].load(Relaxed) >> ((slot & 7) * 8)) & 255
        };
        match field {
            0 => 2,
            1 => byte(13),
            2..=5 if byte(12) & (1 << (field - 2)) != 0 => {
                let n = (field - 2) * 3;
                byte(n) | byte(n + 1) << 8 | byte(n + 2) << 16
            }
            _ => INVALID_MPIDR,
        }
    }

    fn pack(layout: u64, values: [u64; 6]) -> Option<[u64; 2]> {
        if layout >> 56 != 0 {
            return None;
        }
        let mut used = 0u16;
        let mut out = [0u64; 2];
        for i in 0..14 {
            let slot = (layout >> (4 * i)) & 15;
            if used & (1 << slot) != 0 {
                return None;
            }
            used |= 1 << slot;
            let byte = match i {
                12 => ONLINE,
                13 => values[1],
                _ => (values[2 + i / 3] >> ((i % 3) * 8)) & 255,
            };
            out[(slot >> 3) as usize] |= byte << ((slot & 7) * 8);
        }
        Some(out)
    }

    // Exactly one branch in the linked kernel selects the topology schema.
    // CPU identity is needed before secondary SIMD access is enabled.
    #[inline(never)]
    pub(super) fn read(field: u64) -> u64 {
        unsafe { kagiroi_live_topology_reader(field) }
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.clock.topology1")]
    extern "C" fn kagiroi_live_topology_v1(field: u64) -> u64 {
        match field {
            0 => 1,
            1 => DESIRED_CPU_COUNT.load(Acquire) as u64,
            2..=5 => CORE_MPIDR[field as usize - 2].load(Acquire),
            _ => INVALID_MPIDR,
        }
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.clock.topology2")]
    extern "C" fn kagiroi_live_topology_v2(field: u64) -> u64 {
        unpack(active_layout(), field)
    }

    // The BSP holds an OnlineTopologyReadGuardV1 across staging and the
    // exchange. The boot-only mapping writers have finished before sealing.
    pub(super) fn stage(target: u64, layout: u64) -> Option<[u64; 6]> {
        let generation = SEALED_GENERATION.load(Acquire);
        if generation == 0
            || super::online_cpu_topology_snapshot() != (ONLINE, generation)
            || super::current_core_id() != 0
            || !matches!(target, 1 | 2)
        {
            return None;
        }
        let before = super::live_topology_snapshot();
        let [version, count, a, b, c, d] = before;
        if !matches!(version, 1 | 2)
            || count != 4
            || (a | b | c | d) > MASK
            || a != super::current_mpidr()
        {
            return None;
        }
        for i in 2..6 {
            // A valid but permuted table must not replace the sealed mapping
            // during rollback. The inactive V1 image is still available.
            if before[2..i].contains(&before[i]) || kagiroi_live_topology_v1(i as u64) != before[i]
            {
                return None;
            }
        }
        if target == 2 {
            let words = pack(layout, before)?;
            if table(layout).is_none() {
                let live = active_layout();
                let t = KAGIROI_LIVE_TOPOLOGY_V2
                    .iter()
                    .find(|t| live == 0 || t[0].load(Acquire) != live)?;
                t[0].store(0, Release);
                t[1].store(words[0], Relaxed);
                t[2].store(words[1], Relaxed);
                t[0].store(layout, Release);
            }
        } else if layout != 0 {
            return None;
        } else if version != target {
            for (slot, value) in CORE_MPIDR.iter().zip(&before[2..]) {
                slot.store(*value, Release);
            }
            DESIRED_CPU_COUNT.store(count as usize, Release);
        }
        for field in 0..6 {
            let actual = if target == 1 {
                kagiroi_live_topology_v1(field)
            } else {
                unpack(layout, field)
            };
            let expected = if field == 0 {
                target
            } else {
                before[field as usize]
            };
            if actual != expected {
                return None;
            }
        }
        Some(before)
    }
}

fn local_el0_features() -> u64 {
    let (isar0, pfr0, cpacr): (u64, u64, u64);
    let (cntkctl, freq): (u64, u64);
    unsafe {
        asm!("mrs {}, ID_AA64ISAR0_EL1", out(reg) isar0, options(nomem, nostack, preserves_flags));
        asm!("mrs {}, ID_AA64PFR0_EL1", out(reg) pfr0, options(nomem, nostack, preserves_flags));
        asm!("mrs {}, CPACR_EL1", out(reg) cpacr, options(nomem, nostack, preserves_flags));
        asm!("mrs {}, CNTKCTL_EL1", out(reg) cntkctl, options(nomem, nostack, preserves_flags));
        asm!("mrs {}, CNTFRQ_EL0", out(reg) freq, options(nomem, nostack, preserves_flags));
    }
    super::el0_features::feature_word(isar0, pfr0, cpacr)
        | super::el0_features::clock_features(cntkctl, freq)
        | abi::version::EXO_ABI_FEATURE_AARCH64_EL0_TASK_IDENTITY
}

pub(super) fn sample_secondary_el0_features(core: usize) {
    let local = local_el0_features();
    for (bit, guarantee) in cpu_guarantees() {
        guarantee.sample(1u64 << core, local & bit != 0);
    }
}

pub(super) fn seal_boot_el0_features() {
    let topology = acquire_online_topology_read_guard();
    let online = topology.snapshot().0;
    let local = local_el0_features();
    for (bit, guarantee) in cpu_guarantees() {
        guarantee.seal(online, local & bit != 0);
    }
    #[cfg(feature = "aarch64-live-entry-cycle")]
    live_topology::SEALED_GENERATION.store(topology.snapshot().1, Ordering::Release);
}

pub(crate) fn boot_el0_feature_word() -> u64 {
    let sealed = cpu_guarantees()
        .filter(|(_, guarantee)| guarantee.available())
        .fold(0, |bits, (bit, _)| bits | bit);
    super::el0_features::published_clock_features(sealed)
}

pub(super) fn linux_virtual_clock_available() -> bool {
    cpu_guarantees().any(|(bit, sealed)| {
        bit == abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK && sealed.available()
    })
}

pub fn mark_core_online(core_id: usize) -> Result<(), OnlineTopologyUpdateErrorV1> {
    if core_id >= MAX_CORE {
        return Err(OnlineTopologyUpdateErrorV1::CpuFeatureMismatch);
    }
    let bit = 1u64 << core_id;
    update_online_cpu_bitmap(
        |online| {
            // Consume every observation even when an earlier feature refused this incarnation.
            let mut accepted = true;
            for (_, guarantee) in cpu_guarantees() {
                accepted &= guarantee.admit(bit);
            }
            accepted
                .then_some(online | bit)
                .ok_or(OnlineTopologyUpdateErrorV1::CpuFeatureMismatch)
        },
        true,
    )
}

pub fn clear_online_except_bsp() -> Result<(), OnlineTopologyUpdateErrorV1> {
    update_online_cpu_bitmap(|_| Ok(1), true)
}

pub fn online_cpu_bitmap() -> u64 {
    ONLINE_CPU_BITMAP.load(Ordering::Acquire)
}

/// Returns one coherent `(online bitmap, topology generation)` observation.
/// The generation advances exactly once for every actual bitmap change, so an
/// offline/online cycle cannot be mistaken for the original same-mask state.
pub fn online_cpu_topology_snapshot() -> (u64, u64) {
    loop {
        let before = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
        if before & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        let bitmap = ONLINE_CPU_BITMAP.load(Ordering::Acquire);
        let after = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
        if before == after {
            return (bitmap, after / 2);
        }
    }
}

fn update_online_cpu_bitmap(
    update: impl FnOnce(u64) -> Result<u64, OnlineTopologyUpdateErrorV1>,
    incarnation_event: bool,
) -> Result<(), OnlineTopologyUpdateErrorV1> {
    let mut update = Some(update);
    loop {
        let sequence = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
        if sequence & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        if ONLINE_CPU_TOPOLOGY_SEQUENCE
            .compare_exchange(sequence, sequence | 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            continue;
        }
        if ONLINE_CPU_TOPOLOGY_READERS.load(Ordering::Acquire) != 0 {
            ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence, Ordering::Release);
            return Err(OnlineTopologyUpdateErrorV1::ReadersActive);
        }
        let current = ONLINE_CPU_BITMAP.load(Ordering::Acquire);
        if sequence > u64::MAX - 2 {
            ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence, Ordering::Release);
            return Err(OnlineTopologyUpdateErrorV1::GenerationExhausted);
        }
        let next = match update.take().expect("topology update called once")(current) {
            Ok(bitmap) => bitmap,
            Err(error) => {
                ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence, Ordering::Release);
                return Err(error);
            }
        };
        if next != current {
            ONLINE_CPU_BITMAP.store(next, Ordering::Release);
        }
        if incarnation_event || next != current {
            ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence + 2, Ordering::Release);
        } else {
            ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence, Ordering::Release);
        }
        return Ok(());
    }
}

pub fn current_core_id() -> usize {
    let mpidr = current_mpidr();
    #[cfg(feature = "aarch64-live-entry-cycle")]
    for core in 0..MAX_CORE {
        if live_topology::read(2 + core as u64) == mpidr {
            return core;
        }
    }
    #[cfg(not(feature = "aarch64-live-entry-cycle"))]
    for (core, core_mpidr) in CORE_MPIDR.iter().enumerate().take(MAX_CORE) {
        if core_mpidr.load(Ordering::Acquire) == mpidr {
            return core;
        }
    }
    ((mpidr & 0xFF) as usize).min(MAX_CORE - 1)
}

#[inline(always)]
pub fn enable_interrupts() {
    unsafe { asm!("msr daifclr, #0b1111", options(nostack, preserves_flags)) }
}

/// Non-forgeable reversible owner of an exact prior DAIF value.
pub(crate) struct ReversibleDaifGuardV1 {
    core: usize,
    prior_daif: u64,
    masked_daif: u64,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReversibleDaifErrorV1 {
    InvalidCore,
    Busy,
    StickyFailure,
    MaskedStateMismatch { expected: u64, observed: u64 },
    RestoreMismatch { expected: u64, observed: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReversibleDaifRollbackV1 {
    restored_daif: u64,
}

#[allow(dead_code)]
impl ReversibleDaifGuardV1 {
    pub(crate) const fn masked_daif(&self) -> u64 {
        self.masked_daif
    }

    pub(crate) fn revalidate_masked(&self) -> Result<(), ReversibleDaifErrorV1> {
        let observed: u64;
        unsafe {
            asm!(
                "mrs {observed}, daif",
                observed = out(reg) observed,
                options(nostack, preserves_flags)
            );
        }
        if observed != self.masked_daif {
            return Err(ReversibleDaifErrorV1::MaskedStateMismatch {
                expected: self.masked_daif,
                observed,
            });
        }
        Ok(())
    }

    pub(crate) fn rollback(mut self) -> Result<ReversibleDaifRollbackV1, ReversibleDaifErrorV1> {
        self.rollback_inner()
    }

    fn rollback_inner(&mut self) -> Result<ReversibleDaifRollbackV1, ReversibleDaifErrorV1> {
        let observed: u64;
        unsafe {
            asm!(
                "msr daif, {prior}",
                "isb",
                "mrs {observed}, daif",
                prior = in(reg) self.prior_daif,
                observed = out(reg) observed,
                options(nostack, preserves_flags)
            );
        }
        self.terminal = true;
        if observed != self.prior_daif {
            REVERSIBLE_DAIF_FAILED[self.core].store(true, Ordering::Release);
            return Err(ReversibleDaifErrorV1::RestoreMismatch {
                expected: self.prior_daif,
                observed,
            });
        }
        REVERSIBLE_DAIF_ACTIVE[self.core].store(false, Ordering::Release);
        Ok(ReversibleDaifRollbackV1 {
            restored_daif: observed,
        })
    }
}

impl Drop for ReversibleDaifGuardV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        let _ = self.rollback_inner();
    }
}

/// Mask Debug, SError, IRQ and FIQ while retaining exact rollback authority.
#[inline(always)]
pub(crate) fn reversible_daif_mask() -> Result<ReversibleDaifGuardV1, ReversibleDaifErrorV1> {
    let core = current_core_id();
    if core >= MAX_CORE {
        return Err(ReversibleDaifErrorV1::InvalidCore);
    }
    if REVERSIBLE_DAIF_FAILED[core].load(Ordering::Acquire) {
        return Err(ReversibleDaifErrorV1::StickyFailure);
    }
    if REVERSIBLE_DAIF_ACTIVE[core]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ReversibleDaifErrorV1::Busy);
    }
    let prior_daif: u64;
    let masked_daif: u64;
    unsafe {
        asm!(
            "mrs {prior}, daif",
            "msr daifset, #0b1111",
            "isb",
            "mrs {masked}, daif",
            prior = out(reg) prior_daif,
            masked = out(reg) masked_daif,
            options(nostack, preserves_flags)
        );
    }
    Ok(ReversibleDaifGuardV1 {
        core,
        prior_daif,
        masked_daif,
        terminal: false,
        _not_send_sync: PhantomData,
    })
}

#[inline(always)]
pub(crate) unsafe fn cache_clean_range(ptr: *const u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        const DCACHE_LINE: usize = 64;
        asm!("dsb ishst", options(nostack, preserves_flags));
        let mut addr = (ptr as usize) & !(DCACHE_LINE - 1);
        let end = (ptr as usize).saturating_add(len);
        while addr < end {
            asm!("dc cvac, {x}", x = in(reg) addr, options(nostack, preserves_flags));
            addr += DCACHE_LINE;
        }
        asm!("dsb ish", options(nostack, preserves_flags));
    }
}

#[inline(always)]
pub(crate) unsafe fn cache_invalidate_range(ptr: *const u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        const DCACHE_LINE: usize = 64;
        let mut addr = (ptr as usize) & !(DCACHE_LINE - 1);
        let end = (ptr as usize).saturating_add(len);
        while addr < end {
            asm!("dc ivac, {x}", x = in(reg) addr, options(nostack, preserves_flags));
            addr += DCACHE_LINE;
        }
        asm!("dsb ish", options(nostack, preserves_flags));
    }
}

#[inline(always)]
pub(crate) unsafe fn cache_clean_invalidate_range(ptr: *const u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        const DCACHE_LINE: usize = 64;
        asm!("dsb ishst", options(nostack, preserves_flags));
        let mut addr = (ptr as usize) & !(DCACHE_LINE - 1);
        let end = (ptr as usize).saturating_add(len);
        while addr < end {
            asm!("dc civac, {x}", x = in(reg) addr, options(nostack, preserves_flags));
            addr += DCACHE_LINE;
        }
        asm!("dsb ish", options(nostack, preserves_flags));
    }
}

#[path = "cache_range.rs"]
mod cache_range;

/// Publish instruction bytes written through a Kernel alias to the PoU.
///
/// The caller owns a valid Normal-memory range in the Inner Shareable domain
/// and excludes its execution throughout the write and this operation. Every
/// executing PE must subsequently cross a context synchronization event. This
/// helper does not provide that exclusion, an IPI rendezvous or atomic patching.
/// Initial-image callers retain their MappingLease/execution writer; EL0 entry
/// and return perform the architecture synchronization after that writer drops.
#[inline(always)]
pub(crate) unsafe fn cache_clean_invalidate_icache_range(ptr: *const u8, len: usize) {
    unsafe { cache_clean_invalidate_icache_ranges(core::iter::once((ptr as usize, len))) }
}

/// Publish a set of written Kernel aliases under the same execution exclusion
/// as the single-range operation. No executable descriptor may become visible
/// between the data cleans and the final broadcast.
#[inline]
pub(crate) unsafe fn cache_clean_invalidate_icache_ranges(
    ranges: impl IntoIterator<Item = (usize, usize)>,
) {
    unsafe {
        let ctr_el0: u64;
        asm!("mrs {ctr}, ctr_el0", ctr = out(reg) ctr_el0, options(nostack, preserves_flags));
        let nonempty = cache_range::clean_code_ranges(ranges, ctr_el0, |addr| {
            asm!("dc cvau, {x}", x = in(reg) addr, options(nostack, preserves_flags));
        })
        .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        if !nonempty {
            return;
        }
        asm!("dsb ish", options(nostack, preserves_flags));
        // The caller supplies the written Kernel alias, not the target's EL0
        // virtual address. Invalidate all instruction aliases in this domain;
        // a VA-scoped invalidation of the Kernel alias is insufficient.
        if cache_range::instruction_aliases_need_invalidation(ctr_el0) {
            asm!("ic ialluis", options(nostack, preserves_flags));
            asm!("dsb ish", options(nostack, preserves_flags));
        }
        asm!("isb", options(nostack, preserves_flags));
    }
}
