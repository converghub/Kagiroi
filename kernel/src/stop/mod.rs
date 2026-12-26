//! The single Kernel stop primitive and its record `KAGIROI_STOP_V1`.
//!
//! Every terminal stop in the Kernel enters `kernel_stop_with`: it masks
//! interrupts, records only what the stopping core already holds (compiler
//! caller location, held inputs, counter, current PID, hardware context and
//! its own frame chain), publishes the record and parks. It is mechanism
//! only: no retry, fallback, resolution, timeout relaxation or policy. Records
//! are diagnostic and never acceptance or release evidence.
pub(crate) mod mirror;
pub(crate) mod reason;

#[allow(
    unused_imports,
    reason = "each architecture names only the reasons its own stops construct"
)]
pub(crate) use reason::{
    BootStopReason, CapStopReason, ContextStopReason, EventStopReason, ExceptionStopReason,
    ExecutionUserAccessStopReason, IommuStopReason, IrqStopReason, LockStopReason, LogStopReason,
    MappingLeaseStopReason, MemoryStopReason, NamespaceStopReason, PagingStopReason,
    PlatformStopReason, ProcStopReason, ProtectedEndpointStopReason, RuntimeStopReason,
    SchedStopReason, StopReasonV1, SyscallStopReason, WaitsetStopReason,
};

use abi::stop_record::{
    self as w, Arch, CounterKind, HeldV1, LockWaitV1, StopClass, StopDomain, StopRecordV1,
};

const BUILD_FLAGS: u64 = (if cfg!(kagiroi_kernel_frame_pointers) {
    w::build_flag::FRAME_POINTERS
} else {
    0
}) | (if arch::PROGRESS_SLOTS {
    w::build_flag::PROGRESS_SLOTS
} else {
    0
}) | w::build_flag::WITNESS_LOCKS
    | if cfg!(feature = "lock-wait-bound-diagnostic") {
        w::build_flag::DIAGNOSTIC_BUILD | w::build_flag::LOCK_WAIT_BOUND
    } else {
        0
    };

/// Diagnostic builds only: counter ticks a witness-lock wait may last before
/// it becomes a `LockWaitBound` stop. The value comes from the explicit
/// diagnostic build argv; a feature build without it does not compile.
#[cfg(feature = "lock-wait-bound-diagnostic")]
const LOCK_WAIT_BOUND_TICKS: u64 =
    match w::parse_lock_wait_bound_ticks(env!("KAGIROI_LOCK_WAIT_BOUND_TICKS")) {
        Some(ticks) => ticks,
        None => panic!("KAGIROI_LOCK_WAIT_BOUND_TICKS must be positive decimal counter ticks"),
    };

#[unsafe(no_mangle)]
pub(crate) static KAGIROI_STOP_V1: mirror::StopMirrorV1 = mirror::StopMirrorV1::new(BUILD_FLAGS);

/// Compiler-provided source location of the stop request. The path is kept
/// only as its file id; the Kernel stores no strings.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StopSiteV1 {
    file: u64,
    line: u32,
    column: u32,
}

impl StopSiteV1 {
    #[track_caller]
    #[inline(always)]
    pub(crate) fn caller() -> Self {
        Self::from_location(core::panic::Location::caller())
    }

    pub(crate) fn from_location(location: &core::panic::Location<'_>) -> Self {
        Self {
            file: w::file_id(location.file().as_bytes()),
            line: location.line(),
            column: location.column(),
        }
    }
}

/// One stop request. Only exception and lock-wait stops fill `hw`/`lock`.
pub(crate) struct StopRequestV1<'a> {
    pub(crate) site: StopSiteV1,
    pub(crate) class: StopClass,
    pub(crate) domain: StopDomain,
    pub(crate) reason: u32,
    pub(crate) held: &'a [HeldV1],
    pub(crate) hw: [Option<u64>; w::HW_WORDS],
    pub(crate) lock: Option<LockWaitV1>,
    pub(crate) cause_core: Option<u64>,
    /// Diagnostic fallback output (serial text) emitted once after the record
    /// is published and before parking, so a blocked writer cannot lose it.
    pub(crate) after_record: Option<&'a dyn Fn()>,
}

impl<'a> StopRequestV1<'a> {
    pub(crate) fn new<R: StopReasonV1>(
        site: StopSiteV1,
        class: StopClass,
        reason: R,
        held: &'a [HeldV1],
    ) -> Self {
        Self {
            site,
            class,
            domain: R::DOMAIN,
            reason: reason.code(),
            held,
            hw: [None; w::HW_WORDS],
            lock: None,
            cause_core: None,
            after_record: None,
        }
    }
}

/// Typed entry: the caller's source location identifies the failure branch.
/// At most `HELD_CAPACITY` held inputs, checked at compile time.
#[track_caller]
#[inline(always)]
pub(crate) fn kernel_stop<R: StopReasonV1, const N: usize>(
    class: StopClass,
    reason: R,
    held: &[HeldV1; N],
) -> ! {
    const { assert!(N <= w::HELD_CAPACITY) };
    kernel_stop_with(&StopRequestV1::new(
        StopSiteV1::caller(),
        class,
        reason,
        held,
    ))
}

/// Builds a held input. Values are already in the caller's hands; this never
/// looks anything up.
pub(crate) const fn held(key: u16, value: u64) -> HeldV1 {
    HeldV1::new(key, value)
}

/// A terminal refusal carried from the branch that decided it to the place
/// that stops: its reason, the branch's own location and the inputs it held.
/// It grants nothing; its only use is `stop`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StopEvidenceV1 {
    site: StopSiteV1,
    domain: StopDomain,
    reason: u32,
    held: [HeldV1; w::HELD_CAPACITY],
}

impl StopEvidenceV1 {
    #[track_caller]
    pub(crate) fn new<R: StopReasonV1>(reason: R) -> Self {
        Self {
            site: StopSiteV1::caller(),
            domain: R::DOMAIN,
            reason: reason.code(),
            held: [HeldV1::new(0, 0); w::HELD_CAPACITY],
        }
    }

    /// Appends one held input; inputs beyond capacity are not recorded.
    pub(crate) fn with(mut self, key: u16, value: u64) -> Self {
        if let Some(slot) = self.held.iter_mut().find(|held| held.key == 0) {
            *slot = HeldV1::new(key, value);
        }
        self
    }

    pub(crate) fn stop(&self, class: StopClass) -> ! {
        kernel_stop_with(&StopRequestV1 {
            site: self.site,
            class,
            domain: self.domain,
            reason: self.reason,
            held: &self.held,
            hw: [None; w::HW_WORDS],
            lock: None,
            cause_core: None,
            after_record: None,
        })
    }
}

pub(crate) use abi::stop_record::held_key;

/// Stamps this core's progress slot. Only the stopping or waiting core
/// writes its own slot; the host reads stamps to tell a progressing core from
/// a silent one. Architectures without a cheap core identity stamp nothing.
#[cfg(target_arch = "aarch64")]
#[inline]
pub(crate) fn stamp_progress(phase: w::ProgressPhase, syscall: Option<u64>) {
    if !arch::PROGRESS_SLOTS || !arch::normal_memory_ready() {
        return;
    }
    // The host's progress deadline is counter seconds: record the frequency
    // at boot, not only when a core stops.
    if phase == w::ProgressPhase::Boot {
        KAGIROI_STOP_V1.set_counter_frequency(arch::counter_frequency());
    }
    let core = arch::core_index();
    KAGIROI_STOP_V1.stamp_progress(
        core,
        phase,
        crate::proc::current_pid_for_core(core),
        syscall,
        arch::counter().0,
    );
}

/// Owner word a witness lock stores on acquire (`w::lock_owner`).
#[inline(always)]
pub(crate) fn lock_owner_word(location: &core::panic::Location<'_>) -> u64 {
    w::lock_owner::encode(
        arch::witness_core(),
        w::file_id(location.file().as_bytes()),
        location.line(),
    )
}

/// A contended witness-lock wait published in this core's progress slot.
/// Dropping it restores the wait it replaced (an interrupt handler may wait
/// while the interrupted code was waiting too).
pub(crate) struct LockWaitWitnessV1 {
    core: usize,
    saved: mirror::SavedProgressV1,
    #[cfg(feature = "lock-wait-bound-diagnostic")]
    bound: LockWaitBoundV1,
}

#[cfg(feature = "lock-wait-bound-diagnostic")]
struct LockWaitBoundV1 {
    lock: u64,
    start: u64,
    site: StopSiteV1,
}

impl LockWaitWitnessV1 {
    #[cold]
    pub(crate) fn begin(lock: u64, location: &core::panic::Location<'_>) -> Self {
        // An out-of-range core makes both mirror updates no-ops.
        let core = if arch::normal_memory_ready() {
            arch::core_index()
        } else {
            usize::MAX
        };
        let site = StopSiteV1::from_location(location);
        let start = arch::counter().0;
        let saved = KAGIROI_STOP_V1.begin_lock_wait(core, lock, start, site.file, site.line);
        Self {
            core,
            saved,
            #[cfg(feature = "lock-wait-bound-diagnostic")]
            bound: LockWaitBoundV1 { lock, start, site },
        }
    }

    /// Diagnostic builds convert a wait past the bound into a stop; every
    /// other build only publishes the wait. Never a retry or a timeout.
    #[inline(always)]
    pub(crate) fn check_bound(&self) {
        #[cfg(feature = "lock-wait-bound-diagnostic")]
        if arch::counter().0.wrapping_sub(self.bound.start) > LOCK_WAIT_BOUND_TICKS {
            self.bound.stop()
        }
    }
}

#[cfg(feature = "lock-wait-bound-diagnostic")]
impl LockWaitBoundV1 {
    /// The waiter's own lock call site is the stop site; the owner comes
    /// from the lock's owner word, read once, as data.
    #[cold]
    #[inline(never)]
    fn stop(&self) -> ! {
        let owner = w::lock_owner::decode(unsafe {
            (*(self.lock as *const core::sync::atomic::AtomicU64))
                .load(core::sync::atomic::Ordering::Relaxed)
        });
        kernel_stop_with(&StopRequestV1 {
            site: self.site,
            class: StopClass::LockWaitBound,
            domain: LockStopReason::DOMAIN,
            reason: LockStopReason::WaitBound.code(),
            held: &[held(held_key::DETAIL, LOCK_WAIT_BOUND_TICKS)],
            hw: [None; w::HW_WORDS],
            lock: Some(LockWaitV1 {
                lock: self.lock,
                owner_core: owner.and_then(|owner| owner.core),
                owner_file: owner.map(|owner| owner.file_low32),
                owner_line: owner.map(|owner| owner.line),
                wait_start: self.start,
            }),
            cause_core: None,
            after_record: None,
        })
    }
}

impl Drop for LockWaitWitnessV1 {
    fn drop(&mut self) {
        KAGIROI_STOP_V1.end_lock_wait(self.core, self.saved, arch::counter().0);
    }
}

#[cold]
#[inline(never)]
pub(crate) fn kernel_stop_with(request: &StopRequestV1<'_>) -> ! {
    arch::mask_interrupts();
    let core = arch::core_index();
    // Exclusive atomics fault before the MMU maps Normal memory: such an
    // early stop parks unrecorded and the verdict reports its PC instead.
    let recordable = arch::normal_memory_ready();
    if recordable {
        if let Ok(claim) = KAGIROI_STOP_V1.claim(core) {
            publish(claim, request, arch::frames(core));
        }
        arch::after_publish();
    }
    if let Some(after_record) = request.after_record {
        after_record();
    }
    arch::park()
}

/// Completes a slot the stackless EL1 fatal vector claimed before switching
/// to the emergency stack. A nested stop finds the slot already sequenced
/// and parks without writing.
#[cfg(target_arch = "aarch64")]
pub(crate) fn stop_claimed_by_entry(
    core: usize,
    request: &StopRequestV1<'_>,
    frames: [Option<u64>; w::FRAME_CAPACITY],
) -> ! {
    if let Some(claim) = KAGIROI_STOP_V1.claimed_by_entry(core) {
        publish(claim, request, frames);
    }
    arch::after_publish();
    arch::park()
}

/// The EL1 fatal vector claimed this core's slot, but its emergency context
/// could not be verified. No field is trusted: the slot stays `Writing`
/// (partial) and the core parks through the primitive's own park.
#[cfg(target_arch = "aarch64")]
pub(crate) fn park_unverified_entry_claim() -> ! {
    arch::after_publish();
    arch::park()
}

fn publish(
    claim: mirror::StopClaimV1<'_>,
    request: &StopRequestV1<'_>,
    frames: [Option<u64>; w::FRAME_CAPACITY],
) {
    let core = claim.core();
    let mut record = StopRecordV1::new(
        claim.seq(),
        request.class,
        core as u64,
        request.site.file,
        request.site.line.max(1),
        request.site.column.max(1),
        request.domain,
        request.reason,
        arch::ARCH,
    );
    let (counter, kind) = arch::counter();
    record.counter = Some(counter);
    record.counter_kind = Some(kind);
    record.pid = crate::proc::current_pid_for_core(core).map(u64::from);
    for (slot, held) in record
        .held
        .iter_mut()
        .zip(request.held.iter().filter(|held| held.key != 0))
    {
        *slot = Some(*held);
    }
    record.frames = frames;
    record.hw = request.hw;
    record.lock = request.lock;
    record.cause_core = request.cause_core;
    KAGIROI_STOP_V1.set_counter_frequency(arch::counter_frequency());
    claim.publish(&record);
    KAGIROI_STOP_V1.stamp_progress(
        core,
        w::ProgressPhase::Stopped,
        record.pid.map(|pid| pid as u32),
        None,
        counter,
    );
}

#[cfg(target_arch = "aarch64")]
pub(crate) use arch::normal_memory_ready;

#[cfg(target_arch = "aarch64")]
mod arch {
    use super::{CounterKind, w};
    use core::arch::asm;

    pub(super) const ARCH: super::Arch = super::Arch::Aarch64;
    pub(super) const PROGRESS_SLOTS: bool = true;
    const SCTLR_M: u64 = 1 << 0;
    const SCTLR_C: u64 = 1 << 2;

    /// The MMU and data cache are on, so the mirror is Normal memory and its
    /// exclusive atomics are defined. Before that every access is Device.
    #[inline(always)]
    pub(crate) fn normal_memory_ready() -> bool {
        let sctlr: u64;
        unsafe {
            asm!("mrs {sctlr}, sctlr_el1", sctlr = out(reg) sctlr,
                 options(nomem, nostack, preserves_flags));
        }
        sctlr & (SCTLR_M | SCTLR_C) == SCTLR_M | SCTLR_C
    }

    pub(super) fn mask_interrupts() {
        unsafe {
            asm!(
                "msr daifset, #0b1111",
                "isb",
                options(nostack, preserves_flags)
            )
        };
    }

    pub(super) fn core_index() -> usize {
        crate::arch::aarch64::cpu::current_core_id()
    }

    /// The virtual count: readable at EL1 without a hypervisor trap, so the
    /// same counter serves progress stamps and stop records.
    pub(super) fn counter() -> (u64, CounterKind) {
        (
            crate::arch::aarch64::timer::read_cntvct(),
            CounterKind::VirtualCount,
        )
    }

    pub(super) fn witness_core() -> Option<usize> {
        Some(core_index())
    }

    pub(super) fn counter_frequency() -> u64 {
        crate::arch::aarch64::timer::read_cntfrq() & 0xffff_ffff
    }

    /// Frame chain of this core, bounded by whichever linked EL1 stack (normal
    /// or emergency) holds the current SP. Outside both, nothing is walked.
    #[inline(never)]
    pub(super) fn frames(core: usize) -> [Option<u64>; w::FRAME_CAPACITY] {
        let (fp, sp): (u64, u64);
        unsafe {
            asm!("mov {fp}, x29", "mov {sp}, sp", fp = out(reg) fp, sp = out(reg) sp,
                 options(nomem, nostack, preserves_flags));
        }
        let Some(layout) = crate::arch::aarch64::entry::checked_el1_stack_layout() else {
            return [None; w::FRAME_CAPACITY];
        };
        let Some((low, high)) = [layout.normal_bounds(core), layout.emergency_bounds(core)]
            .into_iter()
            .flatten()
            .find(|(low, high)| (*low..*high).contains(&sp))
        else {
            return [None; w::FRAME_CAPACITY];
        };
        super::mirror::walk_frames(fp, sp.max(low), high, 1, |address| unsafe {
            core::ptr::read_volatile(address as *const u64)
        })
    }

    pub(super) fn after_publish() {
        crate::arch::aarch64::uart::uart_enter_synchronous();
    }

    pub(super) fn park() -> ! {
        #[cfg(feature = "aarch64-live-kernel")]
        crate::arch::aarch64::live_code::stopped();
        loop {
            unsafe { asm!("wfi", options(nomem, nostack, preserves_flags)) };
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use super::{CounterKind, w};
    use core::arch::asm;

    pub(super) const ARCH: super::Arch = super::Arch::X86_64;
    /// The x86_64 core identity is an APIC read with VM exits; progress
    /// stamps and lock owners do not pay it on every entry or acquire.
    pub(super) const PROGRESS_SLOTS: bool = false;

    /// Long mode always runs with paging.
    #[inline(always)]
    pub(super) fn normal_memory_ready() -> bool {
        true
    }
    /// No linked per-core stack table exists on x86_64; bound the walk to a
    /// window above the current stack pointer.
    const FRAME_WINDOW: u64 = 64 * 1024;

    pub(super) fn mask_interrupts() {
        unsafe { asm!("cli", options(nomem, nostack)) };
    }

    pub(super) fn core_index() -> usize {
        crate::arch::x86_64::cpu::current_topology_slot_for_stop_v1().unwrap_or(usize::MAX)
    }

    pub(super) fn counter() -> (u64, CounterKind) {
        let (low, high): (u32, u32);
        unsafe { asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack)) };
        (
            u64::from(high) << 32 | u64::from(low),
            CounterKind::TimeStampCounter,
        )
    }

    pub(super) fn counter_frequency() -> u64 {
        0
    }

    pub(super) fn witness_core() -> Option<usize> {
        None
    }

    #[inline(never)]
    pub(super) fn frames(_core: usize) -> [Option<u64>; w::FRAME_CAPACITY] {
        let (fp, sp): (u64, u64);
        unsafe {
            asm!("mov {fp}, rbp", "mov {sp}, rsp", fp = out(reg) fp, sp = out(reg) sp,
                 options(nomem, nostack, preserves_flags));
        }
        super::mirror::walk_frames(
            fp,
            sp,
            sp.saturating_add(FRAME_WINDOW),
            1,
            |address| unsafe { core::ptr::read_volatile(address as *const u64) },
        )
    }

    pub(super) fn after_publish() {}

    pub(super) fn park() -> ! {
        loop {
            unsafe { asm!("hlt", options(nomem, nostack)) };
        }
    }
}
