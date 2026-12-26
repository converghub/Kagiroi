//! The desktop's main loop, which runs the version of its code that is in
//! charge.
//!
//! The loop and its stack belong to the version the desktop was started with
//! and stay for the whole run. Each step is a call of `live_turn_v1`: that of
//! a newer version, linked to use the same statics (`tools/kagiroi_pkg_tool`,
//! `live_core`), or this image's own. Older code stays in memory, because
//! what it made may lead back to it.
//!
//! Between two steps nothing of the desktop runs and no lock is held. There a
//! change of version takes place ([`switch`]): the loop first turns every
//! value the desktop holds into the shape the next version knows
//! (`kagiroi_pkg_format::live_data`), together with the pointers to functions
//! and tables of methods. Nothing the desktop still uses is written before all
//! of that has worked out, so a change that fails has not happened.
//!
//! A new version runs on trial. When it panics there, touches what is not its
//! own, finds no more memory or does not come back from a step (`watch`), its
//! step is left where it stands ([`abandon`]), the locks it held are opened by
//! the table it came with, and the values are turned back for the version
//! before it.
//!
//! One that falls later has nothing to go back to. Its step is left as well,
//! and the loop asks for a restart ([`fallen`]), after which the windows that
//! were open are offered again (`runtime::launch_report`).
//!
//! The statics of this module, the types here that cross versions and the
//! heap are the loop's own too: a version that changes them waits for the next
//! start of the desktop.

use super::{BasicDriver, ShellCtx, ShellTask, watch};
use crate::shell::pkg::core_code::{Change, Code, Outcome, Rebuilt};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::OnceCell;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering};
use kagiroi_pkg_format::live_code::word_parts;
use kagiroi_pkg_format::live_data::{self, Memory, Order, Plan, Shapes};
use kagiroi_rt::permit::{Continue, Driver, Hooks, Pending, Permit, Step, Task, TaskRunner};

/// What the loop holds beside the statics, in the shape of the version in
/// charge.
pub(crate) struct Held {
    ctx: ShellCtx,
    driver: BasicDriver,
}

/// The [`Held`]. Its type differs between versions, so it is not told here.
static HELD: AtomicPtr<()> = AtomicPtr::new(null_mut());
/// The version in charge, the one that comes back when it fails its trial, and
/// the last one that came; null while only the started one is known.
static IN_CHARGE: AtomicPtr<Code> = AtomicPtr::new(null_mut());
static BEFORE: AtomicPtr<Code> = AtomicPtr::new(null_mut());
static NEWEST: AtomicPtr<Code> = AtomicPtr::new(null_mut());
/// Asked for by the last step.
static NEXT: AtomicPtr<Change> = AtomicPtr::new(null_mut());
/// For the next step.
static OUTCOME: AtomicPtr<Outcome> = AtomicPtr::new(null_mut());
static ON_TRIAL: AtomicBool = AtomicBool::new(false);
/// A step fell that was not on trial.
static FELL: AtomicBool = AtomicBool::new(false);
/// A desktop that falls sooner after its start would only fall again.
const LASTED_MS: u64 = 60_000;
/// A change of version in this run gave values another shape or place.
static REBUILT: AtomicBool = AtomicBool::new(false);
/// The stack of the call under way, for [`abandon`].
static FRAME: AtomicUsize = AtomicUsize::new(0);
/// Of the heap a version on trial does not get so much: one that takes all
/// there is would leave nothing for the version before it.
const KEPT_BACK: usize = 48 << 20;
/// Where the image the desktop was started with lies.
static STARTED: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
/// Why the call before was left.
static FAILURE: [AtomicU8; 240] = [const { AtomicU8::new(0) }; 240];

/// Runs the desktop with the code of whichever version is in charge.
pub(super) fn run(ctx: ShellCtx, driver: BasicDriver) -> ! {
    unsafe extern "C" {
        static __executable_start: u8;
        static _end: u8;
    }
    STARTED[0].store((&raw const __executable_start) as usize, Ordering::Relaxed);
    STARTED[1].store((&raw const _end) as usize, Ordering::Relaxed);
    let held = Box::into_raw(Box::new(Held { ctx, driver }));
    HELD.store(held.cast(), Ordering::Release);
    loop {
        let next = NEXT.swap(null_mut(), Ordering::AcqRel);
        if !next.is_null() {
            // SAFETY: `switch` put it there and gave it away.
            tell(change(*unsafe { Box::from_raw(next) }));
        }
        let turn = match in_charge() {
            Some(code) if code.entry != 0 => code.entry as usize,
            _ => live_turn_v1 as *const () as usize,
        };
        // SAFETY: the entry of a version that was checked against this run,
        // with what the loop holds in the shape of that version.
        if unsafe { enter(turn, HELD.load(Ordering::Acquire)) } {
            if FELL.load(Ordering::Acquire) {
                fallen();
            }
            tell(go_back());
        }
    }
}

/// The desktop does nothing more than have the machine started again. Only the
/// way to OrchestratorOS is still used; a step that fell while it held that
/// way open leaves the machine as it stands.
fn fallen() -> ! {
    crate::serial_println!("[PANIC] {}: the machine starts again", failure());
    let mut ask_at = 0;
    loop {
        let now = crate::orchestrator::monotonic_ms();
        if now >= ask_at {
            ask_at = now + 5_000;
            crate::orchestrator::spawn::spawn_enqueue_control_machine_power(
                abi::syscall::MACHINE_POWER_OP_RESTART_V1 as u32,
                ask_at,
                "desktop_fell",
            );
        }
        crate::orchestrator::spawn::spawn_transport_tick(now);
        kagiroi_rt::wait::wait(kagiroi_rt::WaitSet::TIMER0);
    }
}

/// The addresses of the image the desktop was started with.
pub(crate) fn started() -> core::ops::Range<u64> {
    let [start, end] = [0, 1].map(|index| STARTED[index].load(Ordering::Relaxed) as u64);
    start..end
}

/// One step of this version.
///
/// # Safety
/// Only the loop calls it, with the one [`Held`].
#[unsafe(no_mangle)]
unsafe extern "C" fn live_turn_v1(held: *mut ()) {
    struct Turn;
    impl Task<&mut ShellCtx> for Turn {
        type Out = ();
        fn step(
            &mut self,
            ctx: &mut &mut ShellCtx,
            hooks: &mut Hooks<'_>,
            permit: Permit,
        ) -> Step<()> {
            #[cfg(feature = "live-sentence-trial")]
            crate::runtime::live_trial::step_begins();
            let step = ShellTask.step(ctx, hooks, permit);
            #[cfg(feature = "live-sentence-trial")]
            crate::runtime::live_trial::step_ends(!NEXT.load(Ordering::Relaxed).is_null());
            step
        }
    }
    crate::boot::init::take_over_page_faults();
    // SAFETY: as above.
    let Held { ctx, driver } = unsafe { &mut *held.cast::<Held>() };
    TaskRunner::new(Turn, ctx, driver).drive_once();
}

impl Driver for &mut BasicDriver {
    fn start(&mut self) {
        (**self).start();
    }
    fn cont(&mut self, on: Continue) {
        (**self).cont(on);
    }
    fn wait(&mut self, pending: Pending) {
        (**self).wait(pending);
    }
    fn hooks(&mut self) -> Hooks<'_> {
        (**self).hooks()
    }
}

fn in_charge() -> Option<&'static Code> {
    // SAFETY: a `Code` is never freed.
    unsafe { IN_CHARGE.load(Ordering::Acquire).as_ref() }
}

/// Before the next step `change` takes place.
///
/// # Safety
/// The code of `change` was checked against this run, and came with its own
/// tables.
pub(crate) unsafe fn switch(change: Change) {
    let before = NEXT.swap(Box::into_raw(Box::new(change)), Ordering::AcqRel);
    if !before.is_null() {
        // SAFETY: as in `run`.
        drop(unsafe { Box::from_raw(before) });
    }
}

/// Whether the step under way is left when it falls, and the version before
/// goes on.
pub(crate) fn on_trial() -> bool {
    ON_TRIAL.load(Ordering::Acquire)
}

/// The version on trial stays.
pub(crate) fn keep() {
    ON_TRIAL.store(false, Ordering::Release);
    crate::GLOBAL_ALLOCATOR.keep_back(0);
}

fn tell(outcome: Outcome) {
    drop(take_outcome());
    OUTCOME.store(Box::into_raw(Box::new(outcome)), Ordering::Release);
}

/// What became of the last change, once.
pub(crate) fn take_outcome() -> Option<Outcome> {
    let told = OUTCOME.swap(null_mut(), Ordering::AcqRel);
    // SAFETY: `tell` put it there and gave it away.
    (!told.is_null()).then(|| *unsafe { Box::from_raw(told) })
}

fn change(change: Change) -> Outcome {
    let Change {
        from,
        to,
        newest,
        trial,
        // Whether the machine starts again is the Kernel's.
        again: _,
    } = change;
    NEWEST.store(core::ptr::from_ref(newest).cast_mut(), Ordering::Relaxed);
    let at = |code: &'static Code| core::ptr::from_ref(code).cast_mut();
    match rebuild(from, to, !trial) {
        Ok(rebuilt) => {
            BEFORE.store(at(from), Ordering::Relaxed);
            IN_CHARGE.store(at(to), Ordering::Release);
            ON_TRIAL.store(trial, Ordering::Release);
            crate::GLOBAL_ALLOCATOR.keep_back(if trial { KEPT_BACK } else { 0 });
            Outcome::Went(rebuilt)
        }
        Err(Trouble { why, .. }) => Outcome::Stayed(why),
    }
}

/// The version on trial was left in the middle of a step.
fn go_back() -> Outcome {
    let why = failure();
    // SAFETY: only a change of version starts a trial, and it stored both.
    let (left, to) = unsafe {
        (
            &*IN_CHARGE.load(Ordering::Acquire),
            &*BEFORE.load(Ordering::Acquire),
        )
    };
    for &word in left.words {
        // Nothing holds a lock now: the step that did is gone, and the loop
        // holds none.
        let (address, width) = word_parts(word);
        // SAFETY: the version's own statics.
        unsafe {
            match width {
                1 => core::ptr::write_volatile(address as *mut u8, 0),
                4 => core::ptr::write_volatile(address as *mut u32, 0),
                8 => core::ptr::write_volatile(address as *mut u64, 0),
                _ => {}
            }
        }
    }
    let rebuilt = match rebuild(left, to, true) {
        Ok(rebuilt) => rebuilt,
        // The values are as the version before knows them.
        Err(Trouble { changes: false, .. }) => Rebuilt::default(),
        Err(trouble) => panic!("{why}; {}", trouble.why),
    };
    IN_CHARGE.store(core::ptr::from_ref(to).cast_mut(), Ordering::Release);
    Outcome::Left { why, rebuilt }
}

struct Trouble {
    why: String,
    /// The versions hold values in different shapes or places.
    changes: bool,
}

/// Turns all values from the shapes of `from` into those of `to`. On an error
/// nothing the desktop uses was written.
fn rebuild(from: &'static Code, to: &'static Code, lenient: bool) -> Result<Rebuilt, Trouble> {
    struct Work {
        from: &'static Code,
        to: &'static Code,
        lenient: bool,
        changes: bool,
        done: Result<Rebuilt, String>,
    }
    fn all(work: &mut Work) -> Result<Rebuilt, String> {
        let read = |code: &Code| Shapes::decode(code.shapes).ok_or("データの形の表を読めない");
        let (was, now) = (read(work.from)?, read(work.to)?);
        let plan = Plan::new(&was, &now);
        work.changes = plan.changes();
        let order = Order {
            state: Some(HELD.load(Ordering::Acquire) as u64),
            lenient: work.lenient,
            changed: REBUILT.load(Ordering::Relaxed),
        };
        let mut memory = Own {
            // SAFETY: a `Code` is never freed.
            newest: unsafe { NEWEST.load(Ordering::Relaxed).as_ref() },
            older: OnceCell::new(),
        };
        let done = live_data::carry(&plan, &mut memory, &order).map_err(|failure| failure.0)?;
        if let Some(held) = done.state {
            HELD.store(held as *mut (), Ordering::Release);
        }
        REBUILT.fetch_or(done.changed, Ordering::Relaxed);
        Ok(Rebuilt {
            made: done.made,
            ms: 0,
            anew: done.restarted,
        })
    }
    unsafe extern "C" fn begin(work: *mut ()) {
        // SAFETY: `rebuild` waits for this call.
        let work = unsafe { &mut *work.cast::<Work>() };
        work.done = all(work);
    }
    let began = crate::orchestrator::monotonic_ms();
    let mut work = Work {
        from,
        to,
        lenient,
        changes: false,
        done: Err(String::new()),
    };
    // A panic in here leaves things as they are, like one on trial.
    let trial = ON_TRIAL.swap(true, Ordering::AcqRel);
    // SAFETY: `work` lives until the call returns or is left for good.
    let left = unsafe { enter(begin as *const () as usize, (&raw mut work).cast()) };
    ON_TRIAL.store(trial, Ordering::Release);
    let done = match left {
        true => Err(failure()),
        false => work.done,
    };
    match done {
        Ok(rebuilt) => Ok(Rebuilt {
            ms: crate::orchestrator::monotonic_ms().saturating_sub(began),
            ..rebuilt
        }),
        Err(why) => Err(Trouble {
            why,
            changes: work.changes,
        }),
    }
}

/// The desktop's own memory.
struct Own {
    newest: Option<&'static Code>,
    /// Names of the code of every version, by address.
    older: OnceCell<Vec<(u64, u64)>>,
}

impl Own {
    fn versions(&self) -> impl Iterator<Item = &'static Code> {
        core::iter::successors(self.newest, |code| code.older)
    }
}

impl Memory for Own {
    fn read(&self, at: u64, into: &mut [u8]) {
        // SAFETY: the shapes of the version in charge tell where its values
        // are, and nothing else runs.
        unsafe { core::ptr::copy_nonoverlapping(at as *const u8, into.as_mut_ptr(), into.len()) }
    }

    fn write(&mut self, at: u64, bytes: &[u8]) {
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) }
    }

    fn copy(&mut self, from: u64, to: u64, length: u64) {
        // SAFETY: as above.
        unsafe { core::ptr::copy(from as *const u8, to as *mut u8, length as usize) }
    }

    fn clear(&mut self, at: u64, length: u64) {
        // SAFETY: as above.
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, length as usize) }
    }

    fn allocate(&mut self, size: u64, align: u64) -> Option<u64> {
        let layout = core::alloc::Layout::from_size_align(size as usize, align as usize).ok()?;
        if size == 0 {
            return Some(align);
        }
        // SAFETY: the size is not zero.
        let at = unsafe { alloc::alloc::alloc_zeroed(layout) };
        (!at.is_null()).then_some(at as u64)
    }

    fn fixed(&self, at: u64) -> bool {
        self.versions()
            .flat_map(|code| code.fixed)
            .any(|(start, length)| (start..start + length).contains(&at))
    }

    fn older_code(&self, at: u64) -> Option<u64> {
        let all = self.older.get_or_init(|| {
            let mut all: Vec<(u64, u64)> = self
                .versions()
                .filter_map(|code| Shapes::decode(code.shapes))
                .flat_map(|shapes| shapes.code.into_iter().map(|code| (code.at, code.name)))
                .collect();
            all.sort_unstable();
            all
        });
        let &(found, name) = all.get(all.partition_point(|(one, _)| *one < at))?;
        (found == at).then_some(name)
    }
}

/// Why the last call was left, once.
fn failure() -> String {
    let mut text = Vec::new();
    for byte in &FAILURE {
        match byte.swap(0, Ordering::Relaxed) {
            0 => {}
            byte => text.push(byte),
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// Leaves the step under way, for the version before it or a restart. Returns
/// when neither would help.
pub(crate) fn abandon(why: &dyn core::fmt::Display) {
    if let Some(frame) = given_up(why) {
        // SAFETY: the frame of the step this code runs in, saved by `enter`.
        unsafe { leave(frame) }
    }
}

/// The same from the page-fault upcall, which runs on a stack of its own and
/// ends in the Kernel, or from a place not known, which may lie in it.
pub(crate) fn abandon_at_fault(why: &dyn core::fmt::Display) {
    if let Some(frame) = given_up(why) {
        // Refused when no fault is being handled.
        let _ = libos_common::exo_pgfault_resume_at(
            kagiroi_live_leave as *const () as usize,
            frame,
            frame,
        );
        // SAFETY: as in `abandon`.
        unsafe { leave(frame) }
    }
}

/// The frame to go back to, with `why` kept for [`failure`].
fn given_up(why: &dyn core::fmt::Display) -> Option<usize> {
    let frame = FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return None;
    }
    if !ON_TRIAL.swap(false, Ordering::AcqRel)
        && (crate::orchestrator::monotonic_ms() < LASTED_MS || FELL.swap(true, Ordering::AcqRel))
    {
        return None;
    }
    crate::GLOBAL_ALLOCATOR.keep_back(0);
    struct Note(usize);
    impl core::fmt::Write for Note {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            for byte in text.bytes() {
                let place = FAILURE.get(self.0).ok_or(core::fmt::Error)?;
                place.store(byte.max(1), Ordering::Relaxed);
                self.0 += 1;
            }
            Ok(())
        }
    }
    let _ = core::fmt::write(&mut Note(0), format_args!("{why}"));
    Some(frame)
}

/// Runs `turn(argument)`. True when the step was left by [`leave`].
unsafe fn enter(turn: usize, argument: *mut ()) -> bool {
    unsafe extern "C" {
        fn kagiroi_live_enter(turn: usize, argument: *mut (), frame: *const AtomicUsize) -> u64;
    }
    if on_trial() {
        watch::begin();
    }
    let left = unsafe { kagiroi_live_enter(turn, argument, &raw const FRAME) != 0 };
    watch::end();
    left
}

unsafe extern "C" {
    fn kagiroi_live_leave(frame: usize) -> !;
}

unsafe fn leave(frame: usize) -> ! {
    unsafe { kagiroi_live_leave(frame) }
}

// `enter` keeps what a C function keeps on its stack and the stack itself in
// `FRAME`. `leave`, of any version, goes back there and returns 1 from it.
// The form of the frame is the same in every version.
core::arch::global_asm!(
    ".pushsection .text.kagiroi_live_enter,\"ax\",@progbits",
    ".globl kagiroi_live_enter",
    ".type kagiroi_live_enter,@function",
    "kagiroi_live_enter:",
    "sub sp, sp, #176",
    "stp x29, x30, [sp]",
    "stp x19, x20, [sp, #16]",
    "stp x21, x22, [sp, #32]",
    "stp x23, x24, [sp, #48]",
    "stp x25, x26, [sp, #64]",
    "stp x27, x28, [sp, #80]",
    "stp d8, d9, [sp, #96]",
    "stp d10, d11, [sp, #112]",
    "stp d12, d13, [sp, #128]",
    "stp d14, d15, [sp, #144]",
    "str x2, [sp, #160]",
    "mov x29, sp",
    "str x29, [x2]",
    "mov x9, x0",
    "mov x0, x1",
    "blr x9",
    "mov x0, #0",
    "2:",
    "ldr x9, [sp, #160]",
    "str xzr, [x9]",
    "ldp x19, x20, [sp, #16]",
    "ldp x21, x22, [sp, #32]",
    "ldp x23, x24, [sp, #48]",
    "ldp x25, x26, [sp, #64]",
    "ldp x27, x28, [sp, #80]",
    "ldp d8, d9, [sp, #96]",
    "ldp d10, d11, [sp, #112]",
    "ldp d12, d13, [sp, #128]",
    "ldp d14, d15, [sp, #144]",
    "ldp x29, x30, [sp]",
    "add sp, sp, #176",
    "ret",
    ".size kagiroi_live_enter, . - kagiroi_live_enter",
    ".globl kagiroi_live_leave",
    ".type kagiroi_live_leave,@function",
    "kagiroi_live_leave:",
    "mov sp, x0",
    "mov x0, #1",
    "b 2b",
    ".size kagiroi_live_leave, . - kagiroi_live_leave",
    ".popsection",
);
