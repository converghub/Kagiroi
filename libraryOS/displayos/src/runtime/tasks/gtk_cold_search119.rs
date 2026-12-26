//! One diagnostic capture alongside the ordinary GTK lifecycle owner.
use super::mac_graphics_gtk_contract::SpawnReceipt;
use crate::util::sync::Mutex;
use crate::{log::output_capture::OutputCapture, orchestrator::spawn};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use libos_common::gtk_cold_capture as c;
use libos_common::{control_retirement_probe as clock, gtk_startup_boundary152 as startup};
static STARTUP: Mutex<startup::Recorder> = Mutex::new(startup::Recorder::new());
// Sticky loss flag, not an exact event count. No waiting in queue/GPU hooks.
static STARTUP_LOSS: AtomicU64 = AtomicU64::new(0);
fn observe_startup(f: impl FnOnce(&mut startup::Recorder)) {
    if let Some(mut recorder) = STARTUP.try_lock() {
        f(&mut recorder);
    } else {
        STARTUP_LOSS.fetch_or(1, Ordering::Relaxed);
    }
}
pub(super) fn startup_begin() {
    let c = clock::sample_counter();
    observe_startup(|r| r.begin(c));
}
pub(super) fn startup_prepared(namespace: u32, launch: [u8; 32], entry: [u8; 32]) {
    observe_startup(|r| r.prepared(namespace, launch, entry));
}
pub(super) fn startup_ring(
    trace: u64,
    seq: u64,
    before: Option<clock::Counter>,
    after: Option<clock::Counter>,
) {
    observe_startup(|r| r.ring(trace, seq, before, after));
}
pub(super) fn startup_owned(pid: u32, seq: u64, trace: u64) {
    let c = clock::sample_counter();
    observe_startup(|r| r.owned(pid, seq, trace, c));
}
pub(super) fn startup_gpu(
    pid: u32,
    seq: u64,
    trace: u64,
    frame: [u8; 32],
    flush: [u8; 32],
    accepted_ms: Option<u64>,
) {
    let c = clock::sample_counter();
    observe_startup(|r| r.gpu(pid, seq, trace, frame, flush, accepted_ms, c));
}
pub(super) fn startup_pid_work(helper: usize, work: startup::PidWork) {
    observe_startup(|r| r.work(helper, work));
}
pub(crate) fn startup_freeze() -> Option<Vec<u8>> {
    let mut r = STARTUP.try_lock()?;
    Some(
        r.freeze(STARTUP_LOSS.load(Ordering::Relaxed))
            .encode()
            .to_vec(),
    )
}

static OUTPUT: OutputCapture<{ 262144 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
#[used]
#[unsafe(export_name = "KAGIROI_GTK_COLD_CAPTURE_PREFIX_V1")]
static MEMORY: c::PrefixMemory = c::PrefixMemory::new();
struct State {
    handle: Option<spawn::SpawnRequestHandle>,
    response_consumed: bool,
    run: [u8; 32],
    binding: Option<c::Binding>,
    config: Option<libos_common::control_retirement_transport::Config>,
    frozen: bool,
    failed: bool,
}
static STATE: Mutex<State> = Mutex::new(State {
    handle: None,
    response_consumed: false,
    run: [0; 32],
    binding: None,
    config: None,
    frozen: false,
    failed: false,
});

pub(crate) fn configure(config: libos_common::control_retirement_transport::Config) -> bool {
    let mut s = STATE.lock();
    if s.config.is_some() || config.scope.is_zero() || s.handle.is_some() {
        return false;
    }
    s.config = Some(config);
    true
}

pub(super) fn enqueue(payload: Vec<u8>, remaining: u64) -> bool {
    let Some(run) =
        ioos::elf::read_kernel_rootfs_only_file(c::RUN_PATH).and_then(|b| c::run_digest(&b))
    else {
        return false;
    };
    let mut s = STATE.lock();
    if s.handle.is_some() {
        return false;
    }
    let Some(sink) = OUTPUT.begin_capture() else {
        return false;
    };
    if !MEMORY.begin(
        run,
        match s.config {
            Some(v) => v,
            None => return false,
        },
        ioos::oci::gtk_cold_search119::DSO_SHA256,
        ioos::oci::sealed_kernel_config::GTK_ENTRY_SHA256,
    ) {
        return false;
    }
    let handle = spawn::spawn_reserve_tracked_handle();
    s.run = run;
    s.handle = Some(handle);
    let scope = s.config.map(|c| c.scope.0).unwrap_or([0; 32]);
    spawn::spawn_enqueue_payload_tracked_observed(
        handle,
        payload,
        super::mac_graphics_gtk::SOURCE,
        Some(remaining),
        sink,
        || {
            let c = clock::sample_counter();
            observe_startup(|r| r.queued(run, scope, handle.trace_id(), c));
        },
    )
    .is_ok()
}
pub(super) fn accepted(receipt: SpawnReceipt) -> bool {
    let mut s = STATE.lock();
    let Some(handle) = s.handle else {
        return false;
    };
    if s.binding.is_some() || receipt.binding.request_trace != handle.trace_id() {
        return false;
    }
    let key = c::Binding {
        run: s.run,
        pid: receipt.response.pid,
        generation: abi::proc::pid_generation_v1(receipt.response.pid),
        request_sequence: receipt.binding.request_seq,
        trace: receipt.binding.request_trace,
        scope: match s.config {
            Some(v) => v.scope.0,
            None => return false,
        },
    };
    s.binding = Some(key);
    let bound = MEMORY.bind(key);
    if bound {
        let c = clock::sample_counter();
        observe_startup(|r| r.response(key, c));
    }
    bound
}
fn drain(s: &mut State) {
    if s.frozen || s.failed || s.handle.is_none() {
        return;
    }
    let mut batch = None;
    OUTPUT.drain_published_records(|b| {
        if batch.is_none() {
            batch = MEMORY.batch();
        }
        if let Some(v) = batch.as_mut() {
            v.record(b);
        } else {
            s.failed = true;
            MEMORY.invalidate();
        }
    });
    if let Some(batch) = batch {
        if let Some(sample) = libos_common::control_retirement_probe::sample_counter() {
            batch.finish(
                OUTPUT.is_empty(),
                u64::from(OUTPUT.loss_count()),
                sample.counter,
                sample.frequency,
            );
        } else {
            s.failed = true;
            MEMORY.invalidate();
        }
    }
}
pub(crate) fn tick() {
    // Spawn custody and retirement remain with mac_graphics_gtk. This merely
    // consumes the duplicate tracked mailbox to prevent transport backpressure.
    let pending = {
        let s = STATE.lock();
        if s.response_consumed { None } else { s.handle }
    };
    if let Some(handle) = pending {
        if !matches!(
            spawn::spawn_take_tracked_response(handle),
            spawn::SpawnTrackedResponsePoll::Pending
        ) {
            STATE.lock().response_consumed = true;
        }
    }
    drain(&mut STATE.lock());
}
pub(crate) fn freeze(scope: abi::proof::Digest256) -> Option<Vec<u8>> {
    let mut s = STATE.lock();
    if s.frozen || s.failed {
        return None;
    }
    drain(&mut s);
    let binding = s.binding?;
    if binding.scope != scope.0 {
        return None;
    }
    let sample = libos_common::control_retirement_probe::sample_counter()?;
    if !MEMORY.observed(
        OUTPUT.is_empty(),
        u64::from(OUTPUT.loss_count()),
        sample.counter,
        sample.frequency,
    ) {
        s.failed = true;
        MEMORY.invalidate();
        return None;
    }
    let out = MEMORY.freeze()?;
    s.frozen = true;
    Some(out)
}
