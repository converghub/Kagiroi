use core::arch::asm;

// Timer/GIC 動作切替
// - USE_GICC_INTERFACE=false で GICv3 system register interface を使用（QEMU virt gic-version=3）
// - USE_VIRTUAL_TIMER=false で物理タイマ CNTP (PPI30) を使用
pub const USE_GICC_INTERFACE: bool = cfg!(feature = "aarch64-gicv2");
const USE_VIRTUAL_TIMER: bool = cfg!(feature = "aarch64-use-virtual-timer");
pub const ENABLE_GICR: bool = !cfg!(target_os = "macos");

// Timer source selector (forデバッグ切替)
// 0 = CNTV (PPI27), 1 = CNTP (PPI30), 2 = CNTPS (PPI29, secure phys)
const TIMER_SOURCE: u8 = if USE_VIRTUAL_TIMER { 0 } else { 1 };
pub const TIMER_PPI: u32 = match TIMER_SOURCE {
    0 => 27, // CNTV
    2 => 29, // CNTPS (secure phys)
    _ => 30, // CNTP
};

/// The one local SGI: a cross-core kick that only makes the target take an
/// interrupt (and thereby a retirement safe point) now. It carries no data.
pub const SGI_EXECUTION_KICK: u32 = 1;
pub const INIT_EL2_SETUP: bool = true;

#[inline(always)]
pub fn timer_is_virtual() -> bool {
    USE_VIRTUAL_TIMER
}

pub(crate) fn boot_wallclock_base_seconds() -> u64 {
    static BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);
    super::system_counter_core::boot_epoch_once(&BASE, || {
        let mut bytes = [0; 64];
        let len =
            crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/unix_epoch_seconds", &mut bytes)
                .or_else(|| {
                    crate::iommu::fw_cfg::read_fw_cfg_file("kagiroi/unix_epoch_seconds", &mut bytes)
                })?;
        super::system_counter_core::parse_boot_epoch(&bytes[..len.min(bytes.len())])
    })
}

static TICK_VIRTUAL_COUNTER: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static TICK_VIRTUAL_OFFSET: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Move the 1 kHz domain onto the virtual counter once every online CPU
/// guarantees it. Under a hypervisor each physical counter read leaves the
/// guest, while the virtual counter is read in place.
pub(super) fn seal_tick_counter_domain() {
    use core::sync::atomic::Ordering;
    if super::cpu::linux_virtual_clock_available() {
        // The virtual sample is taken first, so the offset rounds forward: no CPU
        // reads the new domain behind a physical sample taken before the switch.
        let virtual_now = read_cntvct();
        let physical_now = read_cntpct();
        TICK_VIRTUAL_OFFSET.store(physical_now.wrapping_sub(virtual_now), Ordering::Release);
        TICK_VIRTUAL_COUNTER.store(true, Ordering::Release);
    }
    #[cfg(all(
        feature = "aarch64-live-entry-trial",
        feature = "aarch64-run-orchestrator"
    ))]
    live_clock::SEALED.store(true, Ordering::Release);
}

#[cfg(not(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
)))]
#[inline]
fn tick_counter() -> u64 {
    use core::sync::atomic::Ordering;
    if TICK_VIRTUAL_COUNTER.load(Ordering::Acquire) {
        read_cntvct().wrapping_add(TICK_VIRTUAL_OFFSET.load(Ordering::Acquire))
    } else {
        read_cntpct()
    }
}

#[cfg(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
))]
fn tick_counter() -> u64 {
    if live_clock::read(live_clock::VIRTUAL) == 1 {
        read_cntvct().wrapping_add(live_clock::read(live_clock::OFFSET))
    } else {
        read_cntpct()
    }
}

pub fn tick_count() -> u64 {
    // One global 1 kHz time domain, including when timer delivery is disabled
    // or delayed. Summing per-CPU timer IRQs would accelerate every deadline.
    super::system_counter_core::counter_millis(tick_counter(), read_cntfrq())
        .expect("architected system counter must provide representable monotonic time")
}

// Set by the primary before any secondary or user process is started.
static BOOT_ORIGIN_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(super) fn record_boot_origin() {
    BOOT_ORIGIN_MS.store(tick_count(), core::sync::atomic::Ordering::Release);
}

#[cfg(not(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
)))]
pub(super) fn boot_origin_ms() -> u64 {
    BOOT_ORIGIN_MS.load(core::sync::atomic::Ordering::Acquire)
}

#[cfg(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
))]
pub(super) fn boot_origin_ms() -> u64 {
    live_clock::read(live_clock::ORIGIN)
}

#[cfg(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
))]
pub(super) fn live_clock_snapshot() -> [u64; 4] {
    [
        live_clock::read(live_clock::VERSION),
        live_clock::read(live_clock::VIRTUAL),
        live_clock::read(live_clock::OFFSET),
        boot_origin_ms(),
    ]
}

#[cfg(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
))]
#[cfg(not(feature = "aarch64-live-entry-cycle"))]
pub(super) fn stage_live_clock() -> Option<[u64; 8]> {
    live_clock::stage()
}

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(super) fn live_clock_sealed() -> bool {
    live_clock::SEALED.load(core::sync::atomic::Ordering::Acquire)
}

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(super) fn prepare_clock(target: u64) -> Option<[u64; 4]> {
    live_clock::prepare(target)
}

#[cfg(all(
    feature = "aarch64-live-entry-trial",
    feature = "aarch64-run-orchestrator"
))]
mod live_clock {
    use super::super::system_counter_core::split_clock;
    use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    use core::sync::atomic::{AtomicBool, AtomicU64};

    pub(super) static SEALED: AtomicBool = AtomicBool::new(false);
    pub(super) const VERSION: u64 = 0;
    pub(super) const VIRTUAL: u64 = 1;
    pub(super) const OFFSET: u64 = 2;
    pub(super) const ORIGIN: u64 = 3;

    // Independent of the old globals. Source (1 physical, 2 virtual) publishes
    // the remaining fields: Hz, offset seconds/ticks and boot seconds/ns.
    #[unsafe(no_mangle)]
    static KAGIROI_LIVE_CLOCK_STATE_V2: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

    unsafe extern "C" {
        fn kagiroi_live_clock_reader(field: u64) -> u64;
    }

    // Only this call's binding changes with the executable bank. Use scalars
    // because the primary samples the origin before FP/SIMD is enabled.
    #[inline(never)]
    pub(super) fn read(field: u64) -> u64 {
        unsafe { kagiroi_live_clock_reader(field) }
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.clock.v1")]
    extern "C" fn kagiroi_live_clock_v1(field: u64) -> u64 {
        match field {
            VERSION => 1,
            VIRTUAL => u64::from(super::TICK_VIRTUAL_COUNTER.load(Acquire)),
            OFFSET => super::TICK_VIRTUAL_OFFSET.load(Acquire),
            ORIGIN => super::BOOT_ORIGIN_MS.load(Acquire),
            _ => unreachable!(),
        }
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.clock.v2")]
    extern "C" fn kagiroi_live_clock_v2(field: u64) -> u64 {
        let state = &KAGIROI_LIVE_CLOCK_STATE_V2;
        let source = state[0].load(Acquire);
        assert!(matches!(source, 1 | 2));
        match field {
            VERSION => 2,
            VIRTUAL => source - 1,
            OFFSET => split_clock::offset(
                state[1].load(Relaxed),
                state[2].load(Relaxed),
                state[3].load(Relaxed),
            )
            .expect("invalid migrated counter displacement"),
            ORIGIN => split_clock::origin_ms(state[4].load(Relaxed), state[5].load(Relaxed))
                .expect("invalid migrated boot time"),
            _ => unreachable!(),
        }
    }

    #[cfg(feature = "aarch64-live-entry-cycle")]
    pub(super) fn prepare(target: u64) -> Option<[u64; 4]> {
        if !SEALED.load(Acquire) {
            return None;
        }
        let before = super::live_clock_snapshot();
        let [old, source, offset, origin] = before;
        if old == target {
            return Some(before);
        }
        match (old, target) {
            (1, 2) => {
                if KAGIROI_LIVE_CLOCK_STATE_V2[0].load(Acquire) == 0 {
                    stage()?;
                }
                // An earlier visit may have left the sealed V2 values in place.
                if [VERSION, VIRTUAL, OFFSET, ORIGIN].map(|k| kagiroi_live_clock_v2(k))
                    != [2, source, offset, origin]
                {
                    return None;
                }
            }
            (2, 1) => {
                super::TICK_VIRTUAL_OFFSET.store(offset, Relaxed);
                super::BOOT_ORIGIN_MS.store(origin, Relaxed);
                super::TICK_VIRTUAL_COUNTER.store(source != 0, Release);
                if [VERSION, VIRTUAL, OFFSET, ORIGIN].map(|k| kagiroi_live_clock_v1(k))
                    != [1, source, offset, origin]
                {
                    return None;
                }
            }
            _ => return None,
        }
        Some(before)
    }

    pub(super) fn stage() -> Option<[u64; 8]> {
        // Boot samples the origin first and seals the counter after secondary
        // startup. Neither V1 field can change after this acquire.
        if !SEALED.load(Acquire) || super::super::cpu::current_core_id() != 0 {
            return None;
        }
        let before = super::live_clock_snapshot();
        let words = split_clock::migrate(before, super::read_cntfrq())?;
        let state = &KAGIROI_LIVE_CLOCK_STATE_V2;
        state[0]
            .compare_exchange(0, u64::MAX, Relaxed, Relaxed)
            .ok()?;
        for (slot, word) in state[1..].iter().zip(&words[1..]) {
            slot.store(*word, Relaxed);
        }
        state[0].store(words[0], Release);
        // Check the actual new reader while A still owns all live callers.
        // The old state stays intact even when cutover is refused or reversed.
        let [version, source, offset, origin] =
            [VERSION, VIRTUAL, OFFSET, ORIGIN].map(|field| kagiroi_live_clock_v2(field));
        if [version, source, offset, origin] != [2, before[1], before[2], before[3]] {
            return None;
        }
        Some([
            before[0], version, source, words[1], words[2], words[3], words[4], words[5],
        ])
    }
}

/// A span of counter units in the 1 kHz domain of `tick_count`.
pub(crate) fn counter_units_to_millis(units: u64) -> Option<u64> {
    super::system_counter_core::counter_millis(units, read_cntfrq()).ok()
}

#[inline(always)]
pub(crate) fn read_cntfrq() -> u64 {
    let freq: u64;
    unsafe {
        asm!("mrs {val}, cntfrq_el0", val = out(reg) freq, options(nostack, preserves_flags));
    }
    freq
}

#[inline(always)]
pub(crate) fn read_cntvct() -> u64 {
    let cnt: u64;
    unsafe {
        asm!("isb; mrs {val}, cntvct_el0", val = out(reg) cnt, options(nostack, preserves_flags));
    }
    cnt
}

#[inline(always)]
pub(crate) fn read_cntpct() -> u64 {
    let cnt: u64;
    unsafe {
        asm!("isb; mrs {val}, cntpct_el0", val = out(reg) cnt, options(nostack, preserves_flags));
    }
    cnt
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn linux_monotonic_counter() -> u64 {
    if super::cpu::linux_virtual_clock_available() {
        read_cntvct()
    } else {
        read_cntpct()
    }
}

pub fn enable_timer(interval_div: u64) {
    if cfg!(feature = "aarch64-skip-timer") {
        return;
    }
    // interval_div: 分周値（freq / interval_div サイクルで割り込み）
    unsafe {
        let freq = read_cntfrq();
        let div = if interval_div == 0 {
            1000
        } else {
            interval_div
        };
        let ticks = core::cmp::max(1, freq / div);
        match TIMER_SOURCE {
            0 => {
                asm!(
                    "msr cntv_tval_el0, {iv}",
                    iv = in(reg) ticks,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntv_ctl_el0, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
            2 => {
                asm!(
                    "msr cntps_tval_el1, {iv}",
                    iv = in(reg) ticks,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntps_ctl_el1, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
            _ => {
                asm!(
                    "msr cntp_tval_el0, {iv}",
                    iv = in(reg) ticks,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntp_ctl_el0, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
        }
    }
}

pub(crate) fn timer_source() -> u8 {
    TIMER_SOURCE
}

use super::handoff_timer_entry_core::{HandoffTimerEntryIdentityV1, HandoffTimerEntryV1};

static HANDOFF_TIMER_ENTRIES: [HandoffTimerEntryV1; super::cpu::MAX_CORE] =
    [const { HandoffTimerEntryV1::new() }; super::cpu::MAX_CORE];

/// Only the actual selected-dispatch owner calls this after current
/// publication. Diagnostic attachment failure neither creates nor cancels it.
pub(crate) fn publish_handoff_timer_entry(
    core: usize,
    source_pid: u32,
    target_pid: u32,
    generation: u32,
    dispatch_word: u64,
) -> Result<(), ()> {
    if super::cpu::current_core_id() != core
        || crate::proc::current_pid_for_core(core) != Some(target_pid)
    {
        return Err(());
    }
    HANDOFF_TIMER_ENTRIES
        .get(core)
        .ok_or(())?
        .publish(HandoffTimerEntryIdentityV1 {
            dispatch_word,
            source_pid,
            target_pid,
            generation,
        })
}

pub(crate) fn cancel_handoff_timer_entry(core: usize) {
    if let Some(entry) = HANDOFF_TIMER_ENTRIES.get(core) {
        entry.cancel();
    }
}

/// Lock-free final suffix, after the exact return claim and terminal cleanup.
/// This samples the timer's counter bank only for a newly published target;
/// it never rearms or extends the existing periodic timer.
#[unsafe(no_mangle)]
pub extern "C" fn handoff_timer_service_start_at_return_frontier_v1() {
    start_handoff_timer_service_at_return_frontier();
}

#[inline(always)]
pub(crate) fn start_handoff_timer_service_at_return_frontier() {
    let spsr: u64;
    unsafe {
        asm!("mrs {value}, spsr_el1", value=out(reg)spsr, options(nostack,preserves_flags));
    }
    if spsr & 0xf != 0 {
        return;
    }
    let core = super::cpu::current_core_id();
    let Some(entry) = HANDOFF_TIMER_ENTRIES.get(core) else {
        return;
    };
    let pid = crate::proc::current_pid_for_core(core).unwrap_or(0);
    entry.start_at_return(pid, || {
        let counter: u64;
        unsafe {
            if TIMER_SOURCE == 0 {
                asm!("isb; mrs {value}, cntvct_el0",value=out(reg)counter,options(nostack,preserves_flags));
            } else {
                asm!("isb; mrs {value}, cntpct_el0",value=out(reg)counter,options(nostack,preserves_flags));
            }
        }
        counter
    });
}

pub(crate) struct TimerExpiryRegistersV1 {
    control: u64,
    deadline: u64,
    counter: u64,
}

/// Read before the TIMER_PPI handler disables/rearms its actual timer.
pub(crate) fn read_timer_expiry_registers() -> TimerExpiryRegistersV1 {
    let (control, deadline, counter): (u64, u64, u64);
    unsafe {
        match TIMER_SOURCE {
            0 => {
                asm!("isb; mrs {counter}, cntvct_el0; mrs {deadline}, cntv_cval_el0; mrs {control}, cntv_ctl_el0",
                counter=out(reg)counter,deadline=out(reg)deadline,control=out(reg)control,options(nostack,preserves_flags))
            }
            2 => {
                asm!("isb; mrs {counter}, cntpct_el0; mrs {deadline}, cntps_cval_el1; mrs {control}, cntps_ctl_el1",
                counter=out(reg)counter,deadline=out(reg)deadline,control=out(reg)control,options(nostack,preserves_flags))
            }
            _ => {
                asm!("isb; mrs {counter}, cntpct_el0; mrs {deadline}, cntp_cval_el0; mrs {control}, cntp_ctl_el0",
                counter=out(reg)counter,deadline=out(reg)deadline,control=out(reg)control,options(nostack,preserves_flags))
            }
        }
    }
    TimerExpiryRegistersV1 {
        control,
        deadline,
        counter,
    }
}

pub(crate) fn take_expiry_before_handoff_service(
    core: usize,
    actual_pid: u32,
    from_el0: bool,
    registers: TimerExpiryRegistersV1,
) -> bool {
    if !from_el0 {
        return false;
    }
    let Some(entry) = HANDOFF_TIMER_ENTRIES.get(core) else {
        return false;
    };
    let Some(lease) = crate::sched::handoff::lease_snapshot(core) else {
        entry.cancel();
        return false;
    };
    let resume = crate::sched::handoff::resume_token_snapshot(core);
    let has_budget = lease.target_pid == actual_pid
        && crate::proc::current_pid_for_core(core) == Some(actual_pid)
        && matches!(
            lease.state,
            crate::sched::handoff::HandoffState::Armed
                | crate::sched::handoff::HandoffState::Running
        )
        && matches!(
            lease.budget,
            crate::sched::handoff::HandoffBudget::Syscalls(1..=u8::MAX)
        )
        && lease.return_policy == crate::sched::handoff::HandoffReturnPolicy::ReturnToSource
        && resume.is_some_and(|r| r.pid == lease.source_pid && r.generation == lease.generation)
        && crate::sched::reservation::can_run(actual_pid, core);
    entry.consume_timer(
        lease.source_pid,
        actual_pid,
        lease.generation,
        has_budget,
        registers.control,
        registers.deadline,
        registers.counter,
    )
}
