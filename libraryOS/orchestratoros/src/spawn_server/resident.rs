//! The original entry and root stay in place. No image gets a second
//! admission of the lifecycle endpoint or a fresh bootstrap.
use super::{BootInfo, LaunchImageWarmup, native_bootstrap::NativeBootstrapDriverV1};
use libos_common::resident;

pub(super) struct Driver {
    next: bool,
}
struct Frame<'a> {
    boot_info: &'a BootInfo,
    bootstrap: &'a mut NativeBootstrapDriverV1,
    launch_images: &'a mut LaunchImageWarmup,
}
impl Driver {
    pub(super) fn new() -> Self {
        assert!(resident::ready(), "supervisor entry check");
        Self { next: false }
    }
    pub(super) fn step(
        &mut self,
        boot_info: &BootInfo,
        bootstrap: &mut NativeBootstrapDriverV1,
        launch_images: &mut LaunchImageWarmup,
    ) {
        let mut frame = Frame {
            boot_info,
            bootstrap,
            launch_images,
        };
        let mut consumed = false;
        // SAFETY: no other runner holds these resources. The selected
        // executable receives synchronous, unique reborrows only.
        let ok = unsafe {
            resident::invoke(
                self.next,
                core::ptr::from_mut(&mut frame).cast(),
                core::ptr::from_mut(&mut consumed).cast(),
            )
        };
        assert!(ok && consumed, "supervisor pass consumed");
        self.next = SECOND.load(Ordering::Acquire);
    }
}

/// # Safety
/// Only Driver::step can supply these disjoint objects. Neither is retained.
pub unsafe fn resident_turn(owner: *mut (), marker: *mut ()) {
    // SAFETY: the pair links the same library. This is the sole owner until return.
    let (f, consumed) = unsafe { (&mut *owner.cast::<Frame<'_>>(), &mut *marker.cast::<bool>()) };
    assert!(
        !core::mem::replace(consumed, true),
        "duplicate supervisor pass"
    );
    super::initial_lifecycle_pass(f.boot_info, f.bootstrap, f.launch_images);
    record(Stage::Wait);
}

// The controller never consumes the failure-observation page. Its counters
// belong to the service pass itself and are read only for a bound query.
#[derive(Clone, Copy)]
pub(super) enum Stage {
    Pass,
    Recheck,
    Service,
    Wait,
}
use abi::supervisor_turn::{Receipt, Request};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
static PASSES: AtomicU64 = AtomicU64::new(0);
static RECHECKS: AtomicU64 = AtomicU64::new(0);
static WAITS: AtomicU64 = AtomicU64::new(0);
static SERVICE: AtomicU64 = AtomicU64::new(0);
static SECOND: AtomicBool = AtomicBool::new(false);

pub(super) fn record(stage: Stage) {
    let n = match stage {
        Stage::Pass => &PASSES,
        Stage::Recheck => &RECHECKS,
        Stage::Service => &SERVICE,
        Stage::Wait => &WAITS,
    };
    n.fetch_add(1, Ordering::Relaxed);
}

static JOURNAL: spin::Mutex<super::supervisor::Journal> =
    spin::Mutex::new(super::supervisor::Journal::new());

pub(super) fn reply(request: Request, pid: u32, sequence: u64, trace: u64) -> Option<Receipt> {
    let (endpoint, binding) = super::execution_lifecycle_production::linux_compat_ready_v1()?;
    let row = Receipt {
        request,
        pid,
        sequence,
        trace,
        endpoint,
        binding,
        passes: PASSES.load(Ordering::Relaxed),
        rechecks: RECHECKS.load(Ordering::Relaxed),
        waits: WAITS.load(Ordering::Relaxed),
        service: SERVICE.load(Ordering::Relaxed),
        image: resident::executing() as u8,
        code: resident::text_digest()?,
    };
    JOURNAL.lock().reserve(row).then_some(row)
}

/// Only a matching, released response may select the next pass. A failed
/// push leaves the pending record for the original backpressured packet.
pub(super) fn published(row: Receipt) {
    if let Some(selected) = JOURNAL.lock().publish(row) {
        SECOND.store(selected, Ordering::Release);
    }
}
