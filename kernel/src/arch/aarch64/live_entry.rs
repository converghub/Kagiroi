//! Four-PE diagnostic. Each PE joins from EL0 entry or its exact idle loop.
//! Only the VM owner can stage a successor. No EL0 update syscall.
use core::sync::atomic::{AtomicU64, Ordering};

const READY: u64 = 0;
const SECOND: u64 = 1;
const RESTORED: u64 = 2;
const COMPLETE: u64 = 3;
const REFUSED: u64 = 4;
const RECOVERED: u64 = 5;
const REJECTED: u64 = 6;
const CUTOVER: u64 = 64;
const RETURN: u64 = 128;
const FINISH: u64 = 130;

// A cold boot resets the mapping epoch and starts with the V1 data
// layout. Its code may have already survived several live replacements.
#[cfg(any(test, feature = "aarch64-live-entry-cycle"))]
pub(super) fn cold_version(observed: [u64; 4]) -> Option<u64> {
    let version = observed[0];
    ((1..=65535).contains(&version) && observed == [version; 4]).then_some(version)
}

// The release of state 5 follows all four PE departures from the failed
// bank. Do not expose a partial return, a VM restart or a later transition.
// Only report the counter sample after the restored bank passes its own
// health check. The epoch bounds both reads of the delivery state.
#[cfg(any(test, feature = "aarch64-live-entry-cycle"))]
pub(super) fn rollback_sample(
    state: impl Fn() -> u64,
    field: impl Fn(usize) -> u64,
) -> Option<[u64; 4]> {
    if state() != 5 {
        return None;
    }
    let epoch = field(0);
    let restored = field(1);
    let committed = field(5);
    let healthy = field(6);
    let failed = field(8);
    let expected = field(12);
    let observed = field(13);
    if epoch < 2
        || restored == 0
        || restored >= failed
        || failed > u16::MAX as u64
        || committed == 0
        || healthy < committed
        || field(7) == 0
        || field(9) == 0
        || field(30) != failed
        || expected == observed
        || state() != 5
        || epoch != field(0)
    {
        return None;
    }
    Some([restored, failed, expected, observed])
}

// A transfer instruction can only change the grouping of a *complete*
// private copy. Zero retains the original copy then portable SHA-256.
#[cfg(any(test, feature = "aarch64-live-entry-cycle"))]
pub(super) fn copy_granule(recipe: u64, backup: bool) -> Option<usize> {
    if recipe > 0xffff || recipe & 255 > 17 || recipe >> 8 > 17 {
        return None;
    }
    let exponent = (recipe >> (8 * u32::from(backup))) & 255;
    Some(if exponent == 0 { 0 } else { 32 << exponent })
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Table {
    Original,
    Alternate,
    Retire,
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub(super) owner: [u64; 5], // MPIDR, PID, root, incarnation, revision
    pub(super) marker: u64,
    pub(super) installed: u64,
    pub(super) tick: u64,
    pub(super) pc: u64,
    pub(super) svc: bool,
}

#[repr(C)]
pub(super) struct Slot([AtomicU64; 32]);

impl Slot {
    pub(super) const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; 32])
    }

    pub(super) fn get(&self, i: usize) -> u64 {
        self.0[i].load(Ordering::Relaxed)
    }

    fn set(&self, i: usize, value: u64) {
        self.0[i].store(value, Ordering::Relaxed);
    }

    fn publish(&self, phase: u64) {
        self.0[0].store(phase, Ordering::Release);
    }

    // Wire layout: phase, completed, in-flight, owner[5], three entry
    // markers, ticks, two VBAR readbacks, PCs, dispatch returns and counts.
    // Word 25 is the last entry tick, 26 and 27 are failure and restore,
    // 28 and 29 retain a failed dispatch's status and return site.
    fn refuse(&self, reason: u64, select: impl FnOnce(Table) -> u64) {
        if self.get(0) == SECOND {
            self.set(27, select(Table::Original));
        }
        self.set(26, reason);
        self.publish(REFUSED);
    }

    pub(super) fn timeout(&self, now: u64, frequency: u64, select: impl FnOnce(Table) -> u64) {
        if self.get(0) == SECOND && (frequency == 0 || now.wrapping_sub(self.get(11)) >= frequency)
        {
            self.refuse(1, select);
        }
    }

    pub(super) fn returned(
        &self,
        pc: u64,
        pid: u64,
        status: u64,
        tables: [u64; 2],
        retire: bool,
        mut select: impl FnMut(Table) -> u64,
    ) {
        let phase = self.get(0);
        if phase >= COMPLETE {
            return;
        }
        let i = phase as usize;
        if self.get(2) != phase + 1
            || pid != self.get(4)
            || pc == 0
            || (self.get(19 + i) != 0 && self.get(19 + i) != pc)
        {
            return self.refuse(2, select);
        }
        if status != 0 {
            if phase != SECOND || self.get(19 + i) != pc {
                return self.refuse(2, select);
            }
            // Keep the error visible to EL0. Never replay the failed call.
            // Observe two subsequent successful calls after the fallback.
            self.set(26, 9);
            self.set(28, status);
            self.set(29, pc);
            self.set(2, 0);
            let a = select(Table::Original);
            self.set(15, a);
            if a != tables[0] {
                return self.refuse(4, select);
            }
            self.publish(RESTORED);
            return;
        }
        self.set(19 + i, pc);
        self.set(22 + i, self.get(22 + i) + 1);
        let done = self.get(1) + 1;
        self.set(1, done);
        self.set(2, 0);
        // Publish only after a real syscall completed. Returning to A
        // never undoes a syscall or repeats a user request.
        match (phase, done) {
            (READY, CUTOVER) => {
                // Time the trial from the final A request, not the first
                // warm-up call, which may have run much earlier.
                self.set(11, self.get(25));
                let b = select(Table::Alternate);
                self.set(14, b);
                if self.get(31) != 0 && b == tables[0] {
                    // A rejected packet leaves the original mappings intact.
                    self.set(15, b);
                    self.publish(RESTORED);
                } else if b != tables[1] {
                    self.set(27, select(Table::Original));
                    self.refuse(3, select);
                } else {
                    self.publish(SECOND);
                }
            }
            (SECOND, RETURN) if retire => {
                // No rollback once the old slot has been released.
                if select(Table::Retire) != tables[1] {
                    self.set(26, 10);
                    self.publish(REFUSED);
                    return;
                }
                self.set(15, tables[1]);
                self.set(30, 1);
                self.publish(RESTORED);
            }
            (SECOND, RETURN) => {
                let a = select(Table::Original);
                self.set(15, a);
                if a != tables[0] {
                    self.refuse(4, select);
                } else {
                    self.publish(RESTORED);
                }
            }
            (RESTORED, _) if self.get(26) == 9 && self.get(24) == 2 => self.publish(RECOVERED),
            (RESTORED, FINISH) if self.get(26) == 0 => self.publish(if self.get(31) == 0 {
                COMPLETE
            } else {
                REJECTED
            }),
            _ => {}
        }
    }

    pub(super) fn observe(
        &self,
        sample: Sample,
        [a, b]: [u64; 2],
        select: impl FnOnce(Table) -> u64,
    ) {
        let phase = self.get(0);
        if phase >= COMPLETE || (phase == READY && !sample.svc && self.get(1) == 0) {
            return;
        }
        let expected = if phase == SECOND || self.get(30) == 1 {
            b
        } else {
            a
        };
        if a == 0
            || b == 0
            || a == b
            || (a | b) & 2047 != 0
            || sample.marker != expected
            || sample.installed != expected
        {
            return self.refuse(5, select);
        }
        if self.get(2) != 0
            || !sample.svc
            || sample.owner[1] == 0
            || sample.owner[2] == 0
            || sample.tick <= self.get(25)
            || sample.pc == 0
        {
            return self.refuse(6, select);
        }
        if self.get(1) == 0 {
            for (i, value) in sample.owner.into_iter().enumerate() {
                self.set(3 + i, value);
            }
        } else if !sample
            .owner
            .into_iter()
            .enumerate()
            .all(|(i, v)| v == self.get(3 + i))
        {
            return self.refuse(7, select);
        }
        let i = phase as usize;
        if self.get(22 + i) == 0 {
            self.set(8 + i, sample.marker);
            self.set(11 + i, sample.tick);
            self.set(16 + i, sample.pc);
        } else if self.get(16 + i) != sample.pc {
            return self.refuse(8, select);
        }
        self.set(25, sample.tick);
        self.set(2, phase + 1);
    }
}

// Normal WB, Inner Shareable, AF, EL1-only block. Inactive slot is PXN.
pub(super) fn descriptor(second: bool, index: usize) -> u64 {
    let slot = if second { index ^ 2 } else { index };
    (0x4020_0000 + (slot as u64) * 0x20_0000)
        | 0x701
        | (1 << 54)
        | if index >= 2 { 1 << 53 } else { 0 }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) mod machine {
    use super::{COMPLETE, Sample, Slot, Table};
    use crate::arch::aarch64::cpu;
    use core::arch::asm;

    #[repr(C, align(4096))]
    struct Page {
        header: [u64; 8],
        rows: [Slot; 4],
        control: [super::AtomicU64; 16],
        probes: [[[super::AtomicU64; 8]; 3]; 4],
        // B adds accounting for measured completions. The first following
        // EL0 request proves the caller consumed the last copyout.
        outcomes: [super::AtomicU64; 4],
        delivery: [super::AtomicU64; 8],
        reserved: [super::AtomicU64; 252],
    }
    const _: () = assert!(size_of::<Page>() == 4096 && size_of::<Slot>() == 256);

    #[used]
    #[unsafe(no_mangle)]
    static KAGIROI_EL1_HANDOFF_V1: Page = Page {
        header: [
            if cfg!(feature = "aarch64-live-entry-cycle") {
                u64::from_le_bytes(*b"KEL1CY09")
            } else if cfg!(feature = "aarch64-run-orchestrator") {
                u64::from_le_bytes(*b"KEL1DC06")
            } else {
                u64::from_le_bytes(*b"KEL1AB05")
            },
            if cfg!(feature = "aarch64-live-entry-cycle") {
                9
            } else if cfg!(feature = "aarch64-run-orchestrator") {
                6
            } else {
                5
            },
            4096,
            4,
            32,
            64,
            128,
            130,
        ],
        rows: [const { Slot::new() }; 4],
        control: [const { super::AtomicU64::new(0) }; 16],
        probes: [const { [const { [const { super::AtomicU64::new(0) }; 8] }; 3] }; 4],
        outcomes: [const { super::AtomicU64::new(0) }; 4],
        delivery: [const { super::AtomicU64::new(0) }; 8],
        reserved: [const { super::AtomicU64::new(0) }; 252],
    };

    unsafe extern "C" {
        static __kagiroi_original_entry: u8;
        static __kagiroi_alternate_entry: u8;
    }

    fn tables() -> [u64; 2] {
        [
            core::ptr::addr_of!(__kagiroi_original_entry) as u64,
            core::ptr::addr_of!(__kagiroi_alternate_entry) as u64,
        ]
    }

    use KAGIROI_EL1_HANDOFF_V1 as PAGE;
    use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

    // Control words: requested round, released round, arrivals[4],
    // observed round + 1 [4], failure, retired length, final L2[4].
    // Only this immutable page executes across the break-before-make gap.
    // x0 control, x1 CPU, x2 first descriptor, x3 vector, x4 round, x5 deadline.
    // No stack, translation of either bank or call during the gap. All CPUs
    // have DAIF masked. Neither the boot prefix nor stacks/data change PA.
    core::arch::global_asm!(
        r#"
        .pushsection .kagiroi_handoff,"ax"
        b _start
        .global kagiroi_switch_blocks
        kagiroi_switch_blocks:
        // Optional BSP-owned descriptor plan in the still mapped stack.
        mov x13, x6
        add x6, x0, #16
        add x6, x6, x1, lsl #3
        stlr x4, [x6]
        add x6, x0, #8
        cbnz x1, 4f
    1:
        mrs x7, cntvct_el0
        cmp x7, x5
        b.hs 9f
        add x7, x0, #24
        ldar x8, [x7]
        cmp x8, x4
        b.ne 1b
        add x7, x0, #32
        ldar x8, [x7]
        cmp x8, x4
        b.ne 1b
        add x7, x0, #40
        ldar x8, [x7]
        cmp x8, x4
        b.ne 1b

        cbz x13, 2f
        ldp x11, x12, [x13]
        ldp x9, x10, [x13, #16]
        b 3f
    2:
        ldp x9, x10, [x2]
        ldp x11, x12, [x2, #16]
        eor x9, x9, #0x20000000000000
        eor x10, x10, #0x20000000000000
        eor x11, x11, #0x20000000000000
        eor x12, x12, #0x20000000000000
    3:
        stp xzr, xzr, [x2]
        stp xzr, xzr, [x2, #16]
        dsb ishst
        tlbi vmalle1is
        dsb ish
        isb
        // Both representations retain privileged execution only on
        // the active bank. The other two descriptors are always PXN.
        stp x11, x12, [x2]
        stp x9, x10, [x2, #16]
        dsb ishst
        ic ialluis
        dsb ish
        isb
        stlr x4, [x6]
    4:
        ldar x7, [x6]
        tbnz x7, #63, 8f
        cmp x7, x4
        b.ne 4b
        isb
        msr vbar_el1, x3
        isb
        mrs x0, vbar_el1
        // The new bank may have no code at the suspended link register.
        // Only the plan checked before the rendezvous supplies the new LR.
        cbz x13, 7f
        str x30, [x13, #32]
        ldr x30, [x13, #40]
    7:
        ret
    9:
        mov x7, #0x8000000000000000
        stlr x7, [x6]
    8:
        mov x0, #0
        ret
        .popsection

        .pushsection .text.kagiroi_body,"ax"
        .global kagiroi_body_version
        kagiroi_body_version:
        movz x0, #:abs_g0_nc:__kagiroi_body_version
        ret
        .popsection
    "#
    );

    unsafe extern "C" {
        #[cfg_attr(
            feature = "aarch64-live-entry-cycle",
            link_name = "kagiroi_resume_call"
        )]
        fn kagiroi_switch_blocks(
            control: *const super::AtomicU64,
            core: usize,
            first: *mut u64,
            vector: u64,
            round: u64,
            deadline: u64,
            plan: *mut u64,
        ) -> u64;
        static mut __kagiroi_live_inbox: Inbox;
        fn kagiroi_summary(prev: u64, pid: u64, n: u64, status: u64) -> u64;
        fn kagiroi_body_version() -> u64;
        static __kagiroi_secondary_idle_loop_begin: u8;
        static __kagiroi_secondary_idle_loop_end: u8;
    }

    fn tick() -> u64 {
        let now: u64;
        unsafe { asm!("mrs {}, cntvct_el0",out(reg)now,options(nostack,preserves_flags)) }
        now
    }

    fn physical(va: u64) -> u64 {
        let result: u64;
        unsafe {
            asm!("at s1e1r, {va}", "isb", "mrs {result}, par_el1",
                va=in(reg)va,result=out(reg)result,options(nostack,preserves_flags));
        }
        assert_eq!(result & 1, 0);
        (result & 0x0000_ffff_ffff_f000) | (va & 4095)
    }

    #[unsafe(no_mangle)]
    #[inline(never)]
    extern "C" fn kagiroi_bank_probe(core: usize, stage: usize, origin: u64) {
        let pc: u64;
        let vector: u64;
        let version = unsafe { kagiroi_body_version() };
        unsafe {
            asm!("adr {pc}, .", "mrs {v}, vbar_el1",pc=out(reg)pc,v=out(reg)vector,
            options(nostack,preserves_flags));
        }
        let mpidr = cpu::current_mpidr();
        let alternate = stage == 1 || (stage == 2 && PAGE.control[11].load(Acquire) != 0);
        let offset = if alternate { 0x400000 } else { 0 };
        let values = [
            mpidr,
            tick(),
            pc,
            physical(pc),
            vector,
            physical(vector),
            version,
            origin,
        ];
        assert_eq!(cpu::core_mpidr(core), Some(mpidr));
        assert_eq!(mpidr, core as u64);
        assert_eq!(vector, tables()[alternate as usize]);
        assert_eq!(version, 1 + alternate as u64);
        assert_eq!(values[3], pc + offset);
        assert_eq!(values[5], vector + offset);
        for (word, value) in PAGE.probes[core][stage].iter().zip(values) {
            word.store(value, Relaxed);
        }
        PAGE.control[6 + core].store(stage as u64 + 1, Release);
    }

    fn enter(core: usize, round: u64) -> u64 {
        let deadline = tick() + crate::arch::aarch64::timer::read_cntfrq();
        let vector = tables()[(round & 1) as usize];
        #[cfg(feature = "aarch64-live-entry-cycle")]
        let mut plan = [0u64; 7];
        #[cfg(feature = "aarch64-live-entry-cycle")]
        for (i, slot) in plan[..4].iter_mut().enumerate() {
            *slot = cycle::mapping(round & 1 != 0, i, PAGE.reserved[10].load(Acquire));
        }
        #[cfg(feature = "aarch64-live-entry-cycle")]
        {
            plan[5] = PAGE.reserved[209].load(Acquire);
        }
        #[cfg(feature = "aarch64-live-entry-cycle")]
        let descriptors = plan.as_mut_ptr();
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        let descriptors = core::ptr::null_mut();
        let readback = unsafe {
            kagiroi_switch_blocks(
                PAGE.control.as_ptr(),
                core,
                crate::arch::aarch64::paging::handoff_blocks(),
                vector,
                round,
                deadline,
                descriptors,
            )
        };
        if readback == 0
            && cfg!(feature = "aarch64-run-orchestrator")
            && PAGE.control[1].load(Acquire) == 1 << 63
        {
            // Only the explicit pre-BBM abort permits clearing the inactive slot.
            return 0;
        }
        if readback != vector {
            PAGE.control[10].store(1, Release);
            panic!("EL1 exchange rendezvous failed");
        }
        #[cfg(feature = "aarch64-live-entry-cycle")]
        {
            assert_eq!(plan[4], PAGE.reserved[208].load(Acquire));
            assert_eq!(plan[6], plan[5]);
            let pa = physical(plan[6]);
            assert_eq!(pa, plan[6] + (round & 1) * SIZE as u64);
            for (i, value) in [plan[4], plan[6], pa].into_iter().enumerate() {
                PAGE.reserved[196 + core * 3 + i].store(value, Relaxed);
            }
        }
        readback
    }

    pub(in crate::arch::aarch64::exception) fn idle_irq() {
        let core = cpu::current_core_id();
        if !(1..4).contains(&core) {
            return;
        }
        let origin: u64;
        unsafe {
            asm!("mrs {}, elr_el1",out(reg)origin,options(nostack,preserves_flags));
        }
        if origin < core::ptr::addr_of!(__kagiroi_secondary_idle_loop_begin) as u64
            || origin >= core::ptr::addr_of!(__kagiroi_secondary_idle_loop_end) as u64
        {
            return;
        }
        let c = &PAGE.control;
        #[cfg(feature = "aarch64-run-orchestrator")]
        if cfg!(feature = "aarch64-run-orchestrator") {
            return desktop::point(core, origin);
        }
        let seen = c[6 + core].load(Acquire);
        let stage = c[1].load(Acquire);
        if stage <= 2 && seen == stage {
            kagiroi_bank_probe(core, stage as usize, origin);
        }
        let request = c[0].load(Acquire);
        if stage < 2 && request == stage + 1 {
            enter(core, request);
        }
    }

    fn wait_for_probes(stage: usize) {
        kagiroi_bank_probe(0, stage, 0);
        let deadline = tick() + crate::arch::aarch64::timer::read_cntfrq();
        while !PAGE.control[6..10]
            .iter()
            .all(|v| v.load(Acquire) == stage as u64 + 1)
        {
            if tick() >= deadline {
                PAGE.control[10].store(2, Release);
                panic!("EL1 observation timed out");
            }
            core::hint::spin_loop();
        }
    }

    fn check_blocks(second: bool) {
        let first = unsafe { crate::arch::aarch64::paging::handoff_blocks() };
        for i in 0..4 {
            #[cfg(not(feature = "aarch64-live-entry-cycle"))]
            let expected = super::descriptor(second, i);
            #[cfg(feature = "aarch64-live-entry-cycle")]
            let expected = cycle::mapping(second, i, PAGE.reserved[185].load(Acquire));
            let actual = unsafe { first.add(i).read_volatile() };
            assert_eq!(actual, expected);
            PAGE.control[12 + i].store(actual, Relaxed);
        }
    }

    const SIZE: usize = 0x400000;

    #[repr(C, align(4096))]
    struct Inbox {
        doorbell: super::AtomicU64,
        header: [u64; 7],
        padding: [u8; 4096 - 64],
        bank: [u8; SIZE],
    }
    const _: () =
        assert!(size_of::<Inbox>() == 4096 + SIZE && core::mem::offset_of!(Inbox, bank) == 4096);

    // CPU 0 is the only consumer. This mailbox belongs to the trusted local
    // VM owner. The digest detects delivery errors, it does not authenticate
    // a publisher. Hash the private NX snapshot, never execute from the inbox.
    fn receive() -> Result<(), u64> {
        use sha2::{Digest, Sha256};
        let inbox = core::ptr::addr_of!(__kagiroi_live_inbox);
        let dst = 0x4060_0000 as *mut u8;
        let info = &PAGE.delivery;
        let start = if cfg!(feature = "aarch64-run-orchestrator") {
            info[0].load(Acquire)
        } else {
            tick()
        };
        let limit = 30 * crate::arch::aarch64::timer::read_cntfrq();
        info[0].store(start, Release);
        let word = loop {
            let word = unsafe { (*inbox).doorbell.load(Acquire) };
            if word != 0 {
                break word;
            }
            if tick().wrapping_sub(start) >= limit {
                info[1].store(tick(), Relaxed);
                return Err(1);
            }
            core::hint::spin_loop();
        };
        info[1].store(tick(), Relaxed);
        let header = unsafe { core::ptr::addr_of!((*inbox).header).read_volatile() };
        let magic = if cfg!(feature = "aarch64-live-entry-cycle") {
            *b"KEL1CY09"
        } else if cfg!(feature = "aarch64-run-orchestrator") {
            *b"KEL1TM12"
        } else {
            *b"KEL1PK01"
        };
        if word != u64::from_le_bytes(magic) || header[..2] != [start, SIZE as u64] {
            return Err(2);
        }
        if cfg!(feature = "aarch64-live-entry-cycle") {
            PAGE.reserved[10].store(header[2] & 255, Relaxed);
            PAGE.reserved[11].store((header[2] >> 8) & 65535, Relaxed);
            PAGE.reserved[184].store(header[2] >> 24, Relaxed);
        } else if header[2] != tables()[1] {
            return Err(2);
        }
        let source = unsafe { core::ptr::addr_of!((*inbox).bank).cast::<u8>() };
        #[cfg(feature = "aarch64-live-entry-cycle")]
        let actual = unsafe { cycle::copy_bank(source, dst, false) };
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        let actual: [u8; 32] = unsafe {
            core::ptr::copy_nonoverlapping(source, dst, SIZE);
            Sha256::digest(core::slice::from_raw_parts(dst, SIZE)).into()
        };
        let expected: [u8; 32] = if cfg!(feature = "aarch64-live-entry-cycle") {
            let mut hash = Sha256::new();
            for word in &header[..3] {
                hash.update(word.to_le_bytes());
            }
            hash.update(actual);
            hash.finalize().into()
        } else {
            actual
        };
        let mut matched = true;
        for (i, bytes) in actual.chunks_exact(8).enumerate() {
            let part = u64::from_le_bytes(bytes.try_into().unwrap());
            info[3 + i].store(part, Relaxed);
            matched &=
                u64::from_le_bytes(expected[8 * i..8 * i + 8].try_into().unwrap()) == header[3 + i];
        }
        if !matched {
            unsafe { core::ptr::write_bytes(dst, 0, SIZE) };
            return Err(3);
        }
        sync_code(dst);
        info[2].store(tick(), Release);
        Ok(())
    }

    fn sync_code(dst: *mut u8) {
        // Publish instruction bytes to the point of unification before
        // the switch island invalidates the instruction caches on every PE.
        let ctr: u64;
        unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr, options(nostack, preserves_flags)) };
        let stride = 4usize << ((ctr >> 16) & 15);
        for offset in (0..SIZE).step_by(stride) {
            unsafe {
                asm!("dc cvau, {}", in(reg) dst.add(offset), options(nostack, preserves_flags))
            };
        }
        unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
    }

    // Only one implementation is retained by the linker. This is an
    // example of a change to a kernel function with an unchanged call ABI.
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.original")]
    extern "C" fn kagiroi_summary_initial(prev: u64, _: u64, _: u64, _: u64) -> u64 {
        prev
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.rolling")]
    extern "C" fn kagiroi_summary_rolling(prev: u64, pid: u64, n: u64, status: u64) -> u64 {
        prev.rotate_left(7)
            .wrapping_add(pid ^ n)
            .wrapping_add(status)
    }

    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".kagiroi_live_body.mixed")]
    extern "C" fn kagiroi_summary_mixed(prev: u64, pid: u64, n: u64, status: u64) -> u64 {
        (prev ^ pid.rotate_left(17) ^ status)
            .wrapping_mul(0x100000001b3)
            .wrapping_add(n)
    }

    #[cfg(feature = "aarch64-live-entry-cycle")]
    pub(in crate::arch::aarch64::exception) fn rollback_observation() -> Option<[u64; 4]> {
        super::rollback_sample(|| PAGE.delivery[7].load(Acquire), cycle::get)
    }

    // The physical bank is chosen by the transition sequence, never by
    // the release or its state schema. Only the BSP consumes the mailbox.
    #[cfg(feature = "aarch64-live-entry-cycle")]
    mod cycle {
        use super::*;
        use crate::arch::aarch64::timer;
        use sha2::{Digest, Sha256};

        // Epoch is also the release barrier for the four PE-local conversions.
        const EPOCH: usize = 0;
        const VERSION: usize = 1;
        const FORMAT: usize = 2;
        const PREVIOUS: usize = 3;
        const PREVIOUS_FORMAT: usize = 4;
        const COMMITTED: usize = 5;
        const HEALTHY: usize = 6;
        const FAULT_TICK: usize = 7;
        const QUARANTINE: usize = 8;
        const ROLLBACKS: usize = 9;
        const TARGET: usize = 10;
        const TARGET_VERSION: usize = 11;
        const LAST_CHECK: usize = 14;
        const HIGH_WATER: usize = 30;
        const BACKUP_DIGEST: usize = 32;
        const ACTIVE_DIGEST: usize = 36;
        const STAGING: *mut u8 = 0x4060_0000 as *mut u8;
        const ACTIVE: *const u8 = 0x4020_0000 as *const u8;

        // One immutable pair of 4 KiB leaf tables per physical bank.
        // The same EL1 identity mapping is shared by all user roots.
        #[repr(C, align(4096))]
        struct Leaves([u64; 2048]);

        #[unsafe(no_mangle)]
        static KAGIROI_LIVE_LEAVES: Leaves = {
            let mut pages = [0; 2048];
            let mut n = 0;
            while n < 2048 {
                pages[n] = (0x4020_0000 + (n as u64) * 4096) | 0x703 | (1 << 54);
                n += 1;
            }
            Leaves(pages)
        };

        pub(super) fn mapping(second: bool, index: usize, format: u64) -> u64 {
            if format == 2 && index < 2 {
                let page = index + 2 * usize::from(second);
                let table = core::ptr::addr_of!(KAGIROI_LIVE_LEAVES) as u64 + page as u64 * 4096;
                assert!(table >= 0x40a0_0000 && table < 0x8000_0000 && table & 4095 == 0);
                table | 3
            } else {
                super::super::descriptor(second, index)
            }
        }

        // A diagnostic release may fail *after* it has run. The external
        // monitor must recover without any help from the failing kernel.
        fn park_fault(core: usize, kind: u64) -> ! {
            set(188 + core, tick());
            if kind == 1 && core == 0 {
                panic!("post-commit diagnostic panic");
            }
            // Simulate a rendezvous whose publisher has stopped. Even if
            // the VM monitor disappears, terminate through the ordinary
            // stop primitive after the independent watchdog deadline.
            let start = tick();
            let limit = timer::read_cntfrq() * 15;
            while tick().wrapping_sub(start) < limit && get(187) == kind {
                core::hint::spin_loop();
            }
            panic!("unrecovered live update stall");
        }

        unsafe extern "C" {
            static mut __kagiroi_live_backup: u8;
            static kagiroi_topology_layout: u64;
            static kagiroi_resume_contract: u64;
            static __kagiroi_resume_base: u8;
            static kagiroi_switch_blocks: u8;
            fn kagiroi_count_read(base: u64, delta: u64) -> u64;
            fn kagiroi_transfer_plan() -> u64;
        }
        // Independently linked negative-test implementation. The comparison
        // below uses canonical arithmetic, not this candidate's return value.
        core::arch::global_asm!(
            r#"
            .pushsection .text.kagiroi_count,"ax"
            .balign 8
            .global kagiroi_topology_layout
            kagiroi_topology_layout:
            .quad KAGIROI_EL1_LAYOUT
            .global kagiroi_count_read
            kagiroi_count_read:
            movz x2, #:abs_g0_nc:__kagiroi_counter_bias
            add x0,x0,x1
            add x0,x0,x2
            ret
            .global kagiroi_resume_contract
            kagiroi_resume_contract:
            .ascii "KRESUME1"
            .quad KAGIROI_EL1_ACCOUNTING
            .quad kagiroi_resume_pc
            .global kagiroi_transfer_plan
            kagiroi_transfer_plan:
            movz x0, #0
            ret
            .popsection

            // AAPCS64 tail adapter. Keep the caller's return in x15 across
            // the leaf island. The BL here has a different LR on each link.
            .pushsection .kagiroi_resume,"ax"
            .balign 4
            .global kagiroi_resume_call
            kagiroi_resume_call:
            mov x15,x30
            bl kagiroi_switch_blocks
            .global kagiroi_resume_pc
            kagiroi_resume_pc:
            adr x1, .
            str x1,[x13,#48]
            ret x15
            .popsection
        "#
        );

        // Decode the same immutable descriptor for an incoming or restored
        // bank. Permit only the complete, known continuation ABI. An ELF
        // cannot nominate an arbitrary return gadget or alias a field.
        fn contract(bank: *const u8) -> Option<(u64, u64)> {
            let offset = core::ptr::addr_of!(kagiroi_resume_contract) as usize - ACTIVE as usize;
            assert!(offset <= SIZE - 24 && offset % 8 == 0);
            let [magic, layout, pc] =
                unsafe { bank.add(offset).cast::<[u64; 3]>().read_volatile() };
            let first = core::ptr::addr_of!(__kagiroi_resume_base) as u64;
            if magic != u64::from_le_bytes(*b"KRESUME1")
                || !crate::sched::live_accounting_layout_valid(layout)
                || pc & 3 != 0
                || pc < first + 8
                || pc > first + 4100
                || pc + 12 > tables()[0]
                || first < ACTIVE as u64
            {
                return None;
            }
            let island = core::ptr::addr_of!(kagiroi_switch_blocks) as u64;
            let bl = 0x9400_0000 | ((island.wrapping_sub(pc - 4) >> 2) as u32 & 0x03ff_ffff);
            let code = unsafe {
                bank.add((pc - 8 - ACTIVE as u64) as usize)
                    .cast::<[u32; 5]>()
                    .read_volatile()
            };
            (code == [0xaa1e03ef, bl, 0x10000001, 0xf90019a1, 0xd65f01e0]).then_some((layout, pc))
        }

        pub(super) fn get(i: usize) -> u64 {
            PAGE.reserved[i].load(Acquire)
        }
        fn set(i: usize, n: u64) {
            PAGE.reserved[i].store(n, Release);
        }
        fn save(start: usize, values: &[u64]) {
            for (i, &value) in values.iter().enumerate() {
                set(start + i, value)
            }
        }
        fn hash(p: *const u8) -> [u64; 4] {
            let bytes = Sha256::digest(unsafe { core::slice::from_raw_parts(p, SIZE) });
            core::array::from_fn(|i| {
                u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap())
            })
        }

        // Only CPU 0 sees these private, non-executable snapshots. The
        // dormant bank cannot be mapped until its full digest matches.
        // SAFETY: source and destination are disjoint SIZE-byte ranges.
        // The caller has exclusive access to the destination throughout.
        pub(super) unsafe fn copy_bank(src: *const u8, dst: *mut u8, backup: bool) -> [u8; 32] {
            let plan = unsafe { kagiroi_transfer_plan() };
            let chunk =
                super::super::copy_granule(plan, backup).expect("invalid transfer grouping");
            let begin = tick();
            let result = if chunk == 0 {
                unsafe { core::ptr::copy_nonoverlapping(src, dst, SIZE) };
                Sha256::digest(unsafe { core::slice::from_raw_parts(dst, SIZE) }).into()
            } else {
                let mut hash = crate::cap::sha256_accel::Sha256::new();
                for at in (0..SIZE).step_by(chunk) {
                    // SHA-256 consumes the private copy, never the sender's
                    // mutable bytes. Every permitted granule divides SIZE.
                    unsafe {
                        core::ptr::copy_nonoverlapping(src.add(at), dst.add(at), chunk);
                        hash.update(core::slice::from_raw_parts(dst.add(at), chunk));
                    }
                }
                hash.finalize()
            };
            let end = tick();
            // Two disjoint records. Receipt runs on the old bank. The
            // backup runs on the new bank after the four-CPU rendezvous.
            let version = unsafe { kagiroi_body_version() };
            save(
                212 + 5 * usize::from(backup),
                &[version, plan, begin, end, SIZE as u64],
            );
            result
        }

        fn clear() {
            unsafe {
                core::ptr::write_bytes(STAGING, 0, SIZE);
                asm!("dsb ish", options(nostack, preserves_flags));
            }
        }
        fn count(core: usize, format: u64) -> (u64, u64) {
            let row = &PAGE.rows[core];
            if format == 1 {
                (row.get(0), 0)
            } else {
                (row.get(1), row.get(2))
            }
        }
        // Each PE owns its counter up to its arrival in the switch island.
        // V1 has one running total, V2 has an immutable base and a delta.
        fn join(core: usize, epoch: u64, origin: u64) -> bool {
            let row = &PAGE.rows[core];
            let target = get(TARGET);
            let (base, delta) = count(core, get(FORMAT));
            let total = base.checked_add(delta).expect("entry counter overflow");
            row.set(3, total);
            row.set(26, base);
            row.set(27, delta);
            if target != get(FORMAT) {
                if target == 1 {
                    row.set(0, total)
                } else {
                    row.set(1, total);
                    row.set(2, 0)
                }
            }
            if enter(core, epoch) == 0 {
                return false;
            }
            observe(core, epoch, origin, target);

            if core != 0 {
                while get(EPOCH) < epoch {
                    core::hint::spin_loop();
                }
            }
            true
        }

        fn observe(core: usize, epoch: u64, origin: u64, target: u64) {
            let row = &PAGE.rows[core];
            let (base, delta) = count(core, target);
            row.set(4, base + delta);
            row.set(28, base);
            row.set(29, delta);
            row.set(5, tick());
            let clock = timer::live_clock_snapshot();
            let read = if clock[1] == 1 {
                timer::read_cntvct
            } else {
                timer::read_cntpct
            };
            row.set(30, read());
            row.set(6, timer::tick_count());
            row.set(31, read());
            let topology = cpu::live_topology_snapshot();
            assert_eq!((clock[0], topology[0]), (target, target));
            for (i, &value) in clock.iter().chain(topology.iter()).enumerate() {
                if epoch != 0 && i != 0 && i != 4 {
                    assert_eq!(value, get(16 + i));
                }
                row.set(7 + i, value);
            }
            let pc: u64;
            let vector: u64;
            unsafe {
                asm!("adr {pc}, .","mrs {vector}, vbar_el1",pc=out(reg)pc,vector=out(reg)vector,options(nostack,preserves_flags))
            }
            let body = unsafe { kagiroi_body_version() };
            let bank = epoch & 1;
            let offset = bank * SIZE as u64;
            let pa = physical(pc);
            let dest = physical(vector);
            assert_eq!(cpu::current_core_id(), core);
            assert_eq!(cpu::current_mpidr(), core as u64);
            assert_eq!(vector, tables()[bank as usize]);
            assert_eq!((pa, dest), (pc + offset, vector + offset));
            if epoch != 0 {
                assert_eq!(body, get(TARGET_VERSION));
            }
            for (i, value) in [core as u64, pc, pa, vector, dest, body, origin, epoch]
                .iter()
                .enumerate()
            {
                row.set(17 + i, *value);
            }
            if epoch != 0 {
                assert_eq!(row.get(3), row.get(4));
            }
            PAGE.control[6 + core].store(epoch + 1, Release);
        }

        fn reject(reason: u64) {
            clear();
            set(29, reason);
            PAGE.delivery[0].store(tick(), Relaxed);
            unsafe {
                (*core::ptr::addr_of!(__kagiroi_live_inbox))
                    .doorbell
                    .store(0, Release);
            }
            PAGE.delivery[7].store(4, Release);
        }

        fn exchange(epoch: u64, rollback: bool) {
            let info = &PAGE.delivery;
            let c = &PAGE.control;
            info[7].store(2, Release);
            set(29, 0);
            check_blocks(epoch & 1 != 0);
            let backup = core::ptr::addr_of_mut!(__kagiroi_live_backup);
            let old = get(VERSION);
            let schema = get(FORMAT);
            let (version, target) = if rollback {
                let expected = core::array::from_fn(|i| get(BACKUP_DIGEST + i));
                if get(PREVIOUS) == 0 || hash(backup) != expected {
                    return reject(9);
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(backup, STAGING, SIZE);
                }
                if hash(STAGING) != expected {
                    return reject(9);
                }
                sync_code(STAGING);
                (get(PREVIOUS), get(PREVIOUS_FORMAT))
            } else {
                if let Err(code) = receive() {
                    return reject(code);
                }
                let version = get(TARGET_VERSION);
                let target = get(TARGET);
                if version <= get(HIGH_WATER)
                    || version > 65535
                    || !matches!(target, 1 | 2)
                    || get(184) > 2
                {
                    return reject(7);
                }
                (version, target)
            };
            let Some((old_layout, old_pc)) = contract(ACTIVE) else {
                return reject(11);
            };
            let Some((new_layout, new_pc)) = contract(STAGING) else {
                return reject(11);
            };
            if old_layout != get(192) {
                return reject(11);
            }
            set(TARGET, target);
            set(TARGET_VERSION, version);
            let guard = cpu::acquire_online_topology_read_guard();
            if guard.snapshot().0 != 15 {
                return reject(4);
            }
            let Some(clock) = timer::prepare_clock(target) else {
                return reject(5);
            };
            // The descriptor is inside the digest-checked projection. It
            // must also be decoded on automatic rollback, from the saved bank.
            let offset = core::ptr::addr_of!(kagiroi_topology_layout) as usize - ACTIVE as usize;
            assert!(offset <= SIZE - 8 && offset % 8 == 0);
            let layout = unsafe { STAGING.add(offset).cast::<u64>().read_volatile() };
            let Some(topology) = cpu::stage_live_topology(target, layout) else {
                return reject(8);
            };
            save(16, &clock);
            save(20, &topology);
            save(26, &[timer::read_cntfrq(), timer::tick_count(), old]);
            let next = epoch + 1;
            // Keep pending return addresses separate from the last committed
            // trace. A rejected proposal cannot rewrite that evidence.
            save(208, &[old_pc, new_pc]);
            c[0].store(next, Release);
            // A tickless secondary may otherwise sleep past the rendezvous.
            // Publish the plan before the GIC notification. An SGI only
            // requests entry: the normal safe point and deadline still apply.
            let peers = guard.snapshot().0 & !1;
            unsafe { asm!("dsb ishst", options(nostack, preserves_flags)) };
            crate::arch::aarch64::gic::raise_execution_kick(peers);
            save(210, &[next, peers]);
            if !join(0, next, 0) {
                return reject(6);
            }
            let deadline = tick() + timer::read_cntfrq();
            while !c[6..10].iter().all(|a| a.load(Acquire) == next + 1) {
                assert!(tick() < deadline, "missing CPU after exchange");
                core::hint::spin_loop();
            }
            // All peers have acknowledged the mapping and remain parked
            // until EPOCH is published. No IRQ or scheduler operation can
            // interleave with these table conversions.
            set(185, target);
            check_blocks(next & 1 != 0);
            save(
                176,
                &crate::sched::migrate_live_accounting(old_layout, new_layout),
            );
            save(192, &[new_layout, old_layout, old_pc, new_pc]);
            save(
                180,
                &crate::arch::aarch64::irq::migrate_live_interrupts(schema, target),
            );
            set(186, if rollback { 0 } else { get(184) });
            set(187, 0);
            for row in &PAGE.rows {
                assert!(row.get(6) >= get(27));
            }
            // All peers are parked. The former bank is NX. Preserve exactly
            // one good image privately and never save a failed one.
            if rollback {
                for i in 0..4 {
                    set(ACTIVE_DIGEST + i, get(BACKUP_DIGEST + i));
                    set(BACKUP_DIGEST + i, 0);
                }
                unsafe {
                    core::ptr::write_bytes(backup, 0, SIZE);
                }
                set(PREVIOUS, 0);
                set(PREVIOUS_FORMAT, 0);
                set(ROLLBACKS, get(ROLLBACKS) + 1);
            } else {
                let bytes = unsafe { copy_bank(STAGING, backup, true) };
                assert_eq!(
                    core::array::from_fn::<_, 4, _>(|i| {
                        u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap())
                    }),
                    core::array::from_fn(|i| get(ACTIVE_DIGEST + i))
                );
                for i in 0..4 {
                    set(BACKUP_DIGEST + i, get(ACTIVE_DIGEST + i));
                    set(ACTIVE_DIGEST + i, info[3 + i].load(Acquire));
                }
                set(PREVIOUS, old);
                set(PREVIOUS_FORMAT, schema);
                set(HIGH_WATER, version);
            }
            clear();
            set(VERSION, version);
            set(FORMAT, target);
            set(HEALTHY, 0);
            let now = tick();
            set(COMMITTED, now);
            set(LAST_CHECK, now);
            info[0].store(now, Relaxed);
            unsafe {
                (*core::ptr::addr_of!(__kagiroi_live_inbox))
                    .doorbell
                    .store(0, Release);
            }
            set(EPOCH, next);
            info[7].store(if rollback { 5 } else { 3 }, Release);
        }

        // Restoring the VM also restores its admission nonce. The sole
        // external issuer seals the failed generation before another offer.
        // This command can only retire versions. It never selects code.
        fn retire_restored_offer() {
            let inbox = core::ptr::addr_of!(__kagiroi_live_inbox);
            let header = unsafe { core::ptr::addr_of!((*inbox).header).read_volatile() };
            let info = &PAGE.delivery;
            let version = header[2];
            let mut digest = Sha256::new();
            digest.update(b"KEL1ACK8");
            for word in &header[..3] {
                digest.update(word.to_le_bytes());
            }
            for i in 0..4 {
                digest.update(get(ACTIVE_DIGEST + i).to_le_bytes());
            }
            let expected = digest.finalize();
            if header[0] != info[0].load(Acquire)
                || header[1] != get(VERSION)
                || version <= get(HIGH_WATER)
                || version > 65535
                || !expected
                    .chunks_exact(8)
                    .zip(&header[3..])
                    .all(|(bytes, &word)| bytes == word.to_le_bytes())
            {
                return reject(10);
            }
            set(HIGH_WATER, version);
            set(QUARANTINE, version);
            set(ROLLBACKS, get(ROLLBACKS) + 1);
            info[0].store(tick(), Release);
            unsafe {
                (*inbox).doorbell.store(0, Release);
            }
        }

        pub(super) fn point(core: usize, origin: u64) {
            if core >= 4 {
                return;
            }
            let c = &PAGE.control;
            let info = &PAGE.delivery;
            let state = info[7].load(Acquire);
            let parked = get(187);
            if parked != 0 {
                park_fault(core, parked);
            }
            if state == 4 && matches!(get(29), 6 | 9) {
                return;
            }
            let epoch = get(EPOCH);
            let field = if epoch == 0 || get(FORMAT) == 1 { 0 } else { 2 };
            PAGE.rows[core].0[field].fetch_add(1, Relaxed);
            if c[6 + core].load(Acquire) == 0 {
                // Secondary timer interrupts can precede the BSP's final
                // clock selection. Never publish a pre-seal observation.
                if !timer::live_clock_sealed() {
                    return;
                }
                observe(core, 0, origin, 1);
            }
            if core != 0 {
                let requested = c[0].load(Acquire);
                if requested == epoch + 1 && c[6 + core].load(Acquire) == requested {
                    join(core, requested, origin);
                }
                return;
            }
            if state == 0 {
                if c[6..10].iter().all(|a| a.load(Acquire) == 1) {
                    check_blocks(false);
                    save(ACTIVE_DIGEST, &hash(ACTIVE));
                    let boot =
                        super::super::cold_version(core::array::from_fn(|i| PAGE.rows[i].get(22)))
                            .expect("inconsistent cold EL1 image");
                    set(VERSION, boot);
                    set(FORMAT, 1);
                    set(HIGH_WATER, boot);
                    let now = tick();
                    info[0].store(now, Relaxed);
                    set(COMMITTED, now);
                    set(HEALTHY, now);
                    set(LAST_CHECK, now);
                    info[7].store(1, Release);
                }
                return;
            }
            let now = tick();
            let hz = timer::read_cntfrq();
            if now.saturating_sub(get(LAST_CHECK)) >= hz / 16
                && now.saturating_sub(get(COMMITTED)) >= hz * 3 / 4
            {
                set(LAST_CHECK, now);
                let fault = get(186);
                // Leave a window for actual post-commit input and StorageOS
                // writes. Ordinary health checks keep running throughout.
                if fault != 0 && now.saturating_sub(get(COMMITTED)) >= 4 * hz {
                    set(187, fault);
                    park_fault(0, fault);
                }
                let (base, delta) = count(0, get(FORMAT));
                let actual = unsafe { kagiroi_count_read(base, delta) };
                if actual != base + delta {
                    set(FAULT_TICK, now);
                    set(QUARANTINE, get(VERSION));
                    save(12, &[base + delta, actual]);
                    exchange(epoch, true);
                    return;
                }
                set(HEALTHY, now);
            }
            if get(HEALTHY) != 0 {
                let command = unsafe {
                    (*core::ptr::addr_of!(__kagiroi_live_inbox))
                        .doorbell
                        .load(Acquire)
                };
                if command == u64::from_le_bytes(*b"KEL1ACK8") {
                    retire_restored_offer();
                } else if command != 0 {
                    exchange(epoch, false);
                }
            }
        }
    }

    // Dawn uses the existing exception boundary, not the hello_world trial's
    // fixed call sequence. Poll only the doorbell on the normal path. A PE
    // can join after releasing its user execution claim or from exact idle.
    #[cfg(feature = "aarch64-run-orchestrator")]
    mod desktop {
        use super::*;
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        use crate::arch::aarch64::timer;

        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        const WAITING: u64 = 1;
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        const STAGING: u64 = 2;
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        const INSTALLED: u64 = 3;
        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        const REJECTED: u64 = 4;

        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        fn write(index: usize, words: &[u64]) {
            for (cell, word) in PAGE.reserved[index..].iter().zip(words) {
                cell.store(*word, Relaxed);
            }
        }

        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        fn sample(index: usize) {
            let clock = timer::live_clock_snapshot();
            let read = if clock[1] != 0 {
                timer::read_cntvct
            } else {
                timer::read_cntpct
            };
            let first = read();
            let now = timer::tick_count();
            let last = read();
            write(index, &clock);
            write(index + 4, &[first, now, last]);
        }

        // Only sample after EL0 has presented the exact identity. Each
        // incarnation gets its own row. Reuse of a PID cannot increment its
        // earlier owner's counter. The verifier requires the same roots.
        pub(super) fn note(pid: u64, marker: u64) {
            let Some(id) = super::super::super::current_execution_user_access_identity() else {
                return;
            };
            if pid == 0 || u64::from(id.pid) != pid {
                return;
            }
            let next = usize::from(marker == tables()[1]);
            if marker != tables()[next] {
                return;
            }
            for row in PAGE.reserved[48..176].chunks_exact(8) {
                let owner = row[0].load(Acquire);
                if owner == 0
                    && row[0]
                        .compare_exchange(0, u64::MAX, Acquire, Relaxed)
                        .is_ok()
                {
                    row[1].store(id.root, Relaxed);
                    row[2].store(id.address_space_incarnation, Relaxed);
                    row[3].store(id.address_revision, Relaxed);
                    row[0].store(pid, Release);
                }
                if row[0].load(Acquire) == pid
                    && row[1].load(Relaxed) == id.root
                    && row[2].load(Relaxed) == id.address_space_incarnation
                    && row[3].load(Relaxed) == id.address_revision
                {
                    row[4 + next].fetch_add(1, Relaxed);
                    row[6 + next].store(tick(), Release);
                    return;
                }
            }
        }

        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        fn reject(reason: u64) {
            // Only before publication. No descriptors or live state changed.
            unsafe {
                core::ptr::write_bytes(0x4060_0000 as *mut u8, 0, SIZE);
            }
            PAGE.reserved[47].store(reason, Relaxed);
            PAGE.delivery[7].store(REJECTED, Release);
        }

        #[cfg(feature = "aarch64-live-entry-cycle")]
        pub(super) fn point(core: usize, origin: u64) {
            super::cycle::point(core, origin)
        }

        #[cfg(not(feature = "aarch64-live-entry-cycle"))]
        pub(super) fn point(core: usize, origin: u64) {
            let c = &PAGE.control;
            let info = &PAGE.delivery;
            let state = info[7].load(Acquire);
            if state == REJECTED || core >= 4 {
                return;
            }
            if state == INSTALLED {
                if c[core + 6].load(Acquire) == 2 {
                    kagiroi_bank_probe(core, 2, origin);
                }
                return;
            }
            if c[core + 6].load(Acquire) == 0 {
                kagiroi_bank_probe(core, 0, origin);
            }
            if core != 0 {
                if c[0].load(Acquire) == 1
                    && c[6 + core].load(Acquire) == 1
                    && c[1].load(Acquire) == 0
                {
                    if enter(core, 1) != 0 {
                        sample(16 + core * 7);
                        kagiroi_bank_probe(core, 1, origin);
                    }
                }
                return;
            }
            if state == 0 {
                if c[6..10].iter().all(|word| word.load(Acquire) == 1) {
                    info[0].store(tick(), Relaxed);
                    info[7].store(WAITING, Release);
                }
                return;
            }
            if state != WAITING
                || unsafe {
                    (*core::ptr::addr_of!(__kagiroi_live_inbox))
                        .doorbell
                        .load(Acquire)
                } == 0
            {
                return;
            }
            info[7].store(STAGING, Release);
            check_blocks(false);
            if let Err(code) = receive() {
                return reject(code);
            }
            let guard = cpu::acquire_online_topology_read_guard();
            if guard.snapshot().0 != 15 {
                return reject(4);
            }
            sample(0);
            let Some(plan) = timer::stage_live_clock() else {
                return reject(5);
            };
            write(8, &plan);
            c[0].store(1, Release);
            if enter(0, 1) == 0 {
                return reject(6);
            }
            check_blocks(true);
            sample(16);
            wait_for_probes(1);
            // Do not retire A on a reader mismatch, even if all PEs changed vector.
            for core in 0..4 {
                let index = 16 + core * 7;
                assert_eq!(PAGE.reserved[index].load(Acquire), 2);
                for field in 1..4 {
                    assert_eq!(
                        PAGE.reserved[index + field].load(Acquire),
                        PAGE.reserved[field].load(Acquire)
                    );
                }
                assert!(PAGE.reserved[index + 5].load(Acquire) >= PAGE.reserved[5].load(Acquire));
            }
            // All processors now execute B, including the clock read path.
            // A's retired physical bank has no remaining executable mapping.
            unsafe {
                core::ptr::write_bytes(0x4060_0000 as *mut u8, 0, SIZE);
                asm!("dsb ish", options(nostack, preserves_flags));
            }
            c[11].store(SIZE as u64, Release);
            c[1].store(2, Release);
            PAGE.reserved[44].store(tick(), Relaxed);
            info[7].store(INSTALLED, Release);
        }
    }

    fn select(table: Table) -> u64 {
        if table == Table::Alternate {
            check_blocks(false);
            if let Err(reason) = receive() {
                PAGE.rows[0].set(31, reason);
                return tables()[0];
            }
        }
        let guard = cpu::acquire_online_topology_read_guard();
        assert_eq!(guard.snapshot().0, 15);
        assert_eq!(cpu::current_core_id(), 0);
        let c = &PAGE.control;
        let stage = c[1].load(Acquire);
        if table == Table::Original && stage == 0 {
            return tables()[0];
        }
        assert_eq!(stage, u64::from(table != Table::Alternate));
        check_blocks(stage == 1);
        if stage == 0 {
            wait_for_probes(0);
        }
        if table == Table::Retire {
            // The former active slot now has only NX aliases. Release the
            // complete slot to the private staging area, not the frame heap.
            // The captured physical bytes must independently confirm the wipe.
            assert!(c[6..10].iter().all(|v| v.load(Acquire) == 2));
            unsafe {
                core::ptr::write_bytes(0x4060_0000 as *mut u8, 0, 0x400000);
                asm!("dsb ish", options(nostack, preserves_flags));
            }
            c[11].store(0x400000, Release);
            c[1].store(2, Release);
            wait_for_probes(2);
            return tables()[1];
        }
        let next = stage + 1;
        c[0].store(next, Release);
        let vector = enter(0, next);
        check_blocks(next == 1);
        wait_for_probes(next as usize);
        if next == 1 {
            // The watchdog bounds execution on B, excluding the mailbox wait.
            PAGE.rows[0].set(11, tick());
        }
        vector
    }

    pub(in crate::arch::aarch64::exception) fn irq(core: usize) {
        #[cfg(feature = "aarch64-run-orchestrator")]
        if cfg!(feature = "aarch64-run-orchestrator") {
            return desktop::point(core, 0);
        }
        if let Some(row) = KAGIROI_EL1_HANDOFF_V1.rows.get(core)
            && row.get(0) == super::SECOND
        {
            let now: u64;
            unsafe {
                asm!("mrs {now}, cntvct_el0",now=out(reg)now,options(nostack,preserves_flags));
            }
            row.timeout(now, crate::arch::aarch64::timer::read_cntfrq(), select);
        }
    }

    fn measured(esr: u64, nr: u64) -> bool {
        (esr >> 26) & 63 == 0x15 && nr == abi::syscall::SYS_EXO_NAMESPACE_QUERY as u64
    }

    // The successor additionally records actual dispatcher results. After
    // retirement its first two replies use the former executable slot as an
    // NX journal. Only fixed-size records fit and no pointer comes from EL0.
    #[inline(never)]
    fn account(row: &Slot, pid: u64, status: u64, pc: u64) {
        let sum = &PAGE.delivery[7];
        let next = unsafe { kagiroi_summary(sum.load(Relaxed), pid, row.get(1) + 1, status) };
        sum.store(next, Relaxed);
        if unsafe { kagiroi_body_version() } != 2 {
            return;
        }
        PAGE.outcomes[usize::from(status != 0)].fetch_add(1, Relaxed);
        if row.get(30) == 1 && row.get(24) < 2 && row.get(0) == super::RESTORED {
            let offset = row.get(24) as usize;
            let record = [row.get(1) + 1, pid, row.get(5), pc, status];
            unsafe {
                (0x4060_0000 as *mut [u64; 5])
                    .add(offset)
                    .write_volatile(record);
                asm!("dsb ish", options(nostack, preserves_flags));
            }
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn kagiroi_live_entry_result_v1(pc: u64, pid: u64, nr: u64, status: u64, esr: u64) {
        if !cfg!(feature = "aarch64-run-orchestrator")
            && measured(esr, nr)
            && cpu::current_core_id() == 0
        {
            let row = &PAGE.rows[0];
            if row.get(0) >= COMPLETE {
                return;
            }
            account(row, pid, status, pc);
            row.returned(
                pc,
                pid,
                status,
                tables(),
                cfg!(feature = "aarch64-live-entry-retire"),
                select,
            );
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn kagiroi_live_entry_observe_v1(pid: u64, marker: u64, esr: u64, nr: u64) {
        let core = cpu::current_core_id();
        #[cfg(feature = "aarch64-run-orchestrator")]
        if cfg!(feature = "aarch64-run-orchestrator") {
            if (esr >> 26) & 63 == 0x15 {
                desktop::note(pid, marker);
                desktop::point(core, 0);
            }
            return;
        }
        let Some(row) = KAGIROI_EL1_HANDOFF_V1.rows.get(core) else {
            return;
        };
        if core != 0 {
            return;
        }
        if row.get(0) >= COMPLETE {
            if matches!(row.get(0), COMPLETE | super::RECOVERED | super::REJECTED)
                && (esr >> 26) & 63 == 0x15
                && pid == row.get(4)
                && marker == row.get(10)
                && PAGE.outcomes[3].load(Relaxed) == 0
            {
                PAGE.outcomes[2].store(nr, Relaxed);
                PAGE.outcomes[3].store(tick(), Release);
            }
            return;
        }
        let mpidr = cpu::current_mpidr();
        let owner = super::super::current_execution_user_access_identity()
            .filter(|id| u64::from(id.pid) == pid && cpu::core_mpidr(core) == Some(mpidr))
            .map(|id| {
                [
                    mpidr,
                    pid,
                    id.root,
                    id.address_space_incarnation,
                    id.address_revision,
                ]
            })
            .unwrap_or([0; 5]);
        let installed: u64;
        let tick: u64;
        let pc: u64;
        unsafe {
            asm!("adr {pc}, .",pc=out(reg)pc,options(nostack,preserves_flags));
        }
        // EL0 sync entry saved all registers and consumed the active claim.
        // Both vector offsets are part of the currently mapped text.
        unsafe {
            asm!("mrs {installed}, vbar_el1","mrs {tick}, cntvct_el0",
            installed=out(reg) installed,tick=out(reg) tick,options(nostack,preserves_flags));
        }
        row.observe(
            Sample {
                owner,
                marker,
                installed,
                tick,
                pc,
                svc: measured(esr, nr),
            },
            tables(),
            select,
        );
    }
}
