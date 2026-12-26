//! Notices that a step of a version on trial does not end.
//!
//! A step that hangs calls nothing that could look at the time, and no other
//! program may reach into this one. The interrupts of the machine still come,
//! and the Kernel tells a program of its next return from one when a signal
//! waits for it (`abi::signal_upcall`). So one always waits: the desktop
//! sends it to itself before a step, the Kernel enters
//! `kagiroi_live_watch` with it, and there the time is looked at, the signal
//! is sent once more and the step goes on where it was. All of this is done
//! by the code the desktop was started with, on a stack of its own.
//!
//! What it does not see: a call to the Kernel that never returns, a desktop
//! that goes on stepping and only does nothing useful, and anything while no
//! version is on trial, when no signal is sent.

use super::live;
use abi::signal_upcall as signal;
use abi::svc_redirect as redirect;
use abi::syscall::{SYS_EXO_SIGNAL_V1, SYS_EXO_SVC_REDIRECT_V1};
use core::cell::UnsafeCell;
use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

/// A step that worked for so long is not coming back. The longest seen on a
/// machine with far too much to do took 0.9 s, and reading the largest
/// document takes less (`docs/ops/runbooks/qemu-input-runbook.md`).
const LIMIT_MS: u64 = 5_000;
/// More than this is not counted between two looks. The whole machine may
/// have stood still, or the step slept in the Kernel.
const GAP_MS: u64 = 250;

/// SIGURG: one that means nothing to a program that did not ask for it.
const SIGNAL: u64 = 23;

/// What `kagiroi_live_watch` works in. The step's own stack is not touched:
/// it may have no room.
#[repr(C, align(16))]
struct Room {
    frame: redirect::SvcRedirectFrameV1,
    simd: [u128; 32],
    control: [u64; 2],
    stack: [u8; 12 << 10],
}

struct Shared(UnsafeCell<Room>);
// SAFETY: the desktop is one thread, and no signal comes into the watch.
unsafe impl Sync for Shared {}
// SAFETY: numbers only.
static ROOM: Shared = Shared(UnsafeCell::new(unsafe { core::mem::zeroed() }));

/// Whether the Kernel was asked for this, and has it.
static THERE: AtomicU8 = AtomicU8::new(0);
/// A signal waits.
static SENT: AtomicBool = AtomicBool::new(false);
/// A step is watched; when it was looked at last, and how long it worked
/// until then, by the counter.
static WATCHED: AtomicBool = AtomicBool::new(false);
static LOOKED: AtomicU64 = AtomicU64::new(0);
static WORKED: AtomicU64 = AtomicU64::new(0);

/// A step on trial begins.
pub(super) fn begin() {
    if THERE.load(Relaxed) == 0 {
        THERE.store(1 + u8::from(ask_for_it()), Relaxed);
    }
    if THERE.load(Relaxed) != 2 {
        return;
    }
    LOOKED.store(counter().0, Relaxed);
    WORKED.store(0, Relaxed);
    WATCHED.store(true, Relaxed);
    if !SENT.swap(true, Relaxed) {
        ask([signal::OP_RAISE_V1, SIGNAL, 0, 0, 0, 0]);
    }
}

/// It is over. The signal that still waits is the last one.
pub(super) fn end() {
    WATCHED.store(false, Relaxed);
}

fn ask_for_it() -> bool {
    unsafe extern "C" {
        static kagiroi_live_watch: u8;
        static kagiroi_live_watch_end: u8;
    }
    let entry = &raw const kagiroi_live_watch as u64;
    let config = redirect::SvcRedirectConfigV1 {
        version: redirect::SVC_REDIRECT_CONFIG_VERSION_V1,
        flags: 0,
        // No call is redirected: the mask is empty.
        handler: entry,
        passthrough_lo: entry,
        passthrough_hi: &raw const kagiroi_live_watch_end as u64,
        mask: Default::default(),
    };
    let told = call(
        SYS_EXO_SVC_REDIRECT_V1,
        [
            redirect::SVC_REDIRECT_OP_REGISTER_V1,
            &raw const config as u64,
            size_of::<redirect::SvcRedirectConfigV1>() as u64,
            0,
            0,
            0,
        ],
    );
    let there = told == 0
        && ask([signal::OP_MASK_V1, 0, 0, 0, 0, 0]) == 0
        && ask([
            signal::OP_DISPOSITION_V1,
            SIGNAL,
            signal::DISPOSITION_HANDLER_V1,
            0,
            0,
            0,
        ]) == 0
        && except_at(0) == 0;
    if !there {
        crate::serial_println!("[UPDATE] a version that hangs will not be noticed: {told}");
    }
    there
}

/// The signal does not come at `pc`, so that the step gets on.
fn except_at(pc: u64) -> isize {
    unsafe extern "C" {
        static kagiroi_live_watch: u8;
    }
    ask([
        signal::OP_REGISTER_V1,
        &raw const kagiroi_live_watch as u64,
        signal::RESERVE_MIN_V1,
        pc,
        pc + 4 * u64::from(pc != 0),
        0,
    ])
}

fn ask(arguments: [u64; 6]) -> isize {
    call(SYS_EXO_SIGNAL_V1, arguments)
}

fn call(number: usize, [a, b, c, d, e, f]: [u64; 6]) -> isize {
    use kagiroi_rt::sys::{Syscall6Args, raw_syscall6};
    let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(|one| one as usize);
    // SAFETY: the shapes are those of the two calls; what they point to lives
    // until they return.
    unsafe { raw_syscall6(Syscall6Args::new(number, a, b, c, d, e, f)) }
}

/// The virtual counter, and how fast it goes.
fn counter() -> (u64, u64) {
    let (now, hz): (u64, u64);
    // SAFETY: two registers a program may read.
    unsafe {
        core::arch::asm!("mrs {}, cntvct_el0", "mrs {}, cntfrq_el0", out(reg) now, out(reg) hz,
            options(nomem, nostack, preserves_flags));
    }
    (now, hz.max(1))
}

/// Looks at the step the Kernel left to enter the watch, and fills in where
/// it goes on. True when the signal is to be sent once more.
unsafe extern "C" fn kagiroi_live_look(room: *mut Room) -> bool {
    let mut record = signal::RecordV1::default();
    // A copy that is refused for the moment leaves the record where it is.
    while ask([
        signal::OP_FETCH_V1,
        &raw mut record as u64,
        signal::RECORD_BYTES_V1 as u64,
        0,
        0,
        0,
    ]) < 0
    {}
    SENT.store(false, Relaxed);
    let watched = WATCHED.load(Relaxed) && live::on_trial();
    let mut pc = record.pc;
    if watched {
        // SAFETY: the step was about to run what stands there.
        let next = unsafe { (pc as *const u32).read() };
        // A branch to itself is the end of a step, whatever the time.
        const STAYS: u32 = 0x1400_0000;
        if let Some(ms) = work(next == STAYS) {
            live::abandon_at_fault(&format_args!(
                "{ms} ミリ秒たっても処理が終わらない（{pc:#x}）"
            ));
        }
        // The signal would never come again to a loop that is always found at
        // one place. Those that wait are found at one of these, which can be
        // left out: nop (behind every wait, `kagiroi_rt::sys`), yield, wfe,
        // wfi, isb.
        if matches!(
            next,
            0xd503_201f | 0xd503_203f | 0xd503_205f | 0xd503_207f | 0xd503_3fdf
        ) {
            pc += 4;
        }
        SENT.store(except_at(pc) == 0, Relaxed);
    }
    // SAFETY: the room is the watch's alone.
    unsafe {
        (*room).frame = redirect::SvcRedirectFrameV1 {
            x: record.x,
            sp: record.sp,
            pc,
            pstate: record.pstate,
            ..Default::default()
        };
    }
    SENT.load(Relaxed)
}

/// Counts what passed since the last look; gives how long the step worked
/// when that is too long.
fn work(ends: bool) -> Option<u64> {
    let (now, hz) = counter();
    let ms = |ticks: u64| ticks.saturating_mul(1000) / hz;
    let gap = now.saturating_sub(LOOKED.swap(now, Relaxed));
    let worked = WORKED.load(Relaxed) + gap.min(hz * GAP_MS / 1000);
    WORKED.store(worked, Relaxed);
    // Not in the middle of a change to the heap, when that can be helped.
    let late = LIMIT_MS + LIMIT_MS * u64::from(crate::GLOBAL_ALLOCATOR.taken());
    (ends || ms(worked) >= late).then(|| ms(worked))
}

// Entered by the Kernel on the stack of the step, with all registers kept in
// the record. The signal does not come while this code runs; before it was
// sent anew nothing can come at all.
core::arch::global_asm!(
    ".pushsection .text.kagiroi_live_watch,\"ax\",@progbits",
    ".globl kagiroi_live_watch",
    ".type kagiroi_live_watch,@function",
    "kagiroi_live_watch:",
    "adrp x19, {room}",
    "add x19, x19, :lo12:{room}",
    "mov x9, #{size}",
    "add x9, x19, x9",
    "mov sp, x9",
    "add x9, x19, #{simd}",
    "stp q0, q1, [x9]",
    "stp q2, q3, [x9, #32]",
    "stp q4, q5, [x9, #64]",
    "stp q6, q7, [x9, #96]",
    "stp q8, q9, [x9, #128]",
    "stp q10, q11, [x9, #160]",
    "stp q12, q13, [x9, #192]",
    "stp q14, q15, [x9, #224]",
    "stp q16, q17, [x9, #256]",
    "stp q18, q19, [x9, #288]",
    "stp q20, q21, [x9, #320]",
    "stp q22, q23, [x9, #352]",
    "stp q24, q25, [x9, #384]",
    "stp q26, q27, [x9, #416]",
    "stp q28, q29, [x9, #448]",
    "stp q30, q31, [x9, #480]",
    "mrs x10, fpcr",
    "mrs x11, fpsr",
    "str x10, [x19, #{control}]",
    "str x11, [x19, #{control} + 8]",
    "mov x0, x19",
    "bl {look}",
    "tbz w0, #0, 1f",
    "mov x0, #{raise}",
    "mov x1, #{signal}",
    "mov x2, xzr",
    "mov x3, xzr",
    "mov x4, xzr",
    "mov x5, xzr",
    "mov x8, #{ask}",
    "svc #0",
    "1:",
    "ldr x10, [x19, #{control}]",
    "ldr x11, [x19, #{control} + 8]",
    "msr fpcr, x10",
    "msr fpsr, x11",
    "add x9, x19, #{simd}",
    "ldp q0, q1, [x9]",
    "ldp q2, q3, [x9, #32]",
    "ldp q4, q5, [x9, #64]",
    "ldp q6, q7, [x9, #96]",
    "ldp q8, q9, [x9, #128]",
    "ldp q10, q11, [x9, #160]",
    "ldp q12, q13, [x9, #192]",
    "ldp q14, q15, [x9, #224]",
    "ldp q16, q17, [x9, #256]",
    "ldp q18, q19, [x9, #288]",
    "ldp q20, q21, [x9, #320]",
    "ldp q22, q23, [x9, #352]",
    "ldp q24, q25, [x9, #384]",
    "ldp q26, q27, [x9, #416]",
    "ldp q28, q29, [x9, #448]",
    "ldp q30, q31, [x9, #480]",
    "2:",
    "mov x0, #{go_on}",
    "add x1, x19, #{frame}",
    "mov x2, xzr",
    "mov x3, xzr",
    "mov x4, xzr",
    "mov x5, xzr",
    "mov x8, #{redirect}",
    "svc #0",
    "b 2b",
    ".globl kagiroi_live_watch_end",
    "kagiroi_live_watch_end:",
    ".size kagiroi_live_watch, . - kagiroi_live_watch",
    ".popsection",
    room = sym ROOM,
    look = sym kagiroi_live_look,
    size = const size_of::<Room>(),
    simd = const offset_of!(Room, simd),
    control = const offset_of!(Room, control),
    frame = const offset_of!(Room, frame),
    raise = const signal::OP_RAISE_V1,
    signal = const SIGNAL,
    ask = const SYS_EXO_SIGNAL_V1,
    go_on = const redirect::SVC_REDIRECT_OP_RETURN_V1,
    redirect = const SYS_EXO_SVC_REDIRECT_V1,
);
