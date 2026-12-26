// Passive, one-shot GTK observation. It never changes spawn/wait outcomes.
use libos_common::mac_graphics_orchestrator_span::{Key, Probe, ServiceStage, Snapshot};
use libos_common::mac_graphics_physical_clock;
use spin::Mutex;

pub(super) struct Observer {
    probe: Option<Probe>,
    first_frame_digest: Option<[u8; 32]>,
}
impl Observer {
    pub(super) const fn new() -> Self {
        Self {
            probe: None,
            first_frame_digest: None,
        }
    }
    pub(super) fn arm_with(&mut self, key: Key, clock: impl FnOnce() -> Option<u64>) -> bool {
        if self.probe.is_some() {
            return false;
        }
        self.probe = Probe::new(key, clock);
        self.probe.is_some()
    }
    // Called only after actual response publication and cache-flush succeed.
    // Native regressions share this exact response selection/one-shot body.
    pub(super) fn arm_published_with(
        &mut self,
        candidate_request_seq: u64,
        owner_flags: u32,
        kind: u32,
        payload_len: usize,
        trace: u64,
        response: abi::spawn::SpawnResponseV2,
        clock: impl FnOnce() -> Option<u64>,
    ) -> bool {
        let Some(key) = response_key(
            candidate_request_seq != 0,
            owner_flags,
            kind,
            payload_len,
            candidate_request_seq,
            trace,
            response,
        ) else {
            return false;
        };
        if !self.arm_with(key, clock) {
            return false;
        }
        self.probe.as_mut().unwrap().bootstrap_remainder();
        true
    }
    pub(super) fn freeze_first_frame(
        &mut self,
        key: Key,
        digest: [u8; 32],
        end: Option<u64>,
    ) -> Option<Snapshot> {
        let probe = self.probe.as_mut()?;
        if !key.valid() || probe.snapshot().key() != key || digest == [0; 32] {
            return None;
        }
        if probe.snapshot().flags & libos_common::mac_graphics_orchestrator_span::FROZEN != 0 {
            return (self.first_frame_digest == Some(digest)).then(|| probe.snapshot());
        }
        self.first_frame_digest = Some(digest);
        Some(probe.freeze(end))
    }
}

static OBSERVER: Mutex<Observer> = Mutex::new(Observer::new());

pub(super) fn observe_consumer_result(
    probe: &mut Probe,
    result: &Result<kagiroi_rt::spawn::SpawnRingConsumeResultV2, kagiroi_rt::spawn::SpawnRingError>,
) {
    use kagiroi_rt::spawn::SpawnRingConsumeResultV2 as R;
    match result {
        Ok(R::Committed { .. } | R::Invalidated { .. }) => probe.consume_complete(),
        Err(_) => probe.consume_failed(),
        Ok(R::Empty { .. } | R::Retried { .. }) => {}
    }
}
pub(crate) fn consumer_result(
    result: &Result<kagiroi_rt::spawn::SpawnRingConsumeResultV2, kagiroi_rt::spawn::SpawnRingError>,
) {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        observe_consumer_result(probe, result);
    }
}

pub(crate) fn arm_published(
    candidate_request_seq: u64,
    owner_flags: u32,
    kind: u32,
    payload_len: usize,
    trace: u64,
    response: abi::spawn::SpawnResponseV2,
) -> bool {
    OBSERVER.lock().arm_published_with(
        candidate_request_seq,
        owner_flags,
        kind,
        payload_len,
        trace,
        response,
        mac_graphics_physical_clock::sample_ms,
    )
}

pub(crate) fn service_entry() {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        probe.execution_lifecycle_service_entry(mac_graphics_physical_clock::sample_ms);
    }
}
pub(crate) fn service_stage_end(stage: ServiceStage) {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        probe.service_stage_end(stage, mac_graphics_physical_clock::sample_ms);
    }
}
pub(crate) fn wait_enter() {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        probe.wait_enter(mac_graphics_physical_clock::sample_ms);
    }
}
pub(crate) fn wait_return() {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        probe.wait_return(mac_graphics_physical_clock::sample_ms);
    }
}

// Root's existing first-frame1 loan read supplies its passive kind2 boundary.
// StartupV3's scheduler clock is a separate outer binding, never this end.
pub(crate) fn freeze_first_frame(
    pid: u32,
    request_seq: u64,
    trace: u64,
    first_frame_digest: [u8; 32],
    first_frame_observed_ms: Option<u64>,
) -> Option<Snapshot> {
    OBSERVER.lock().freeze_first_frame(
        Key {
            pid,
            request_seq,
            trace,
        },
        first_frame_digest,
        first_frame_observed_ms,
    )
}
pub(crate) fn missed_first_frame() {
    if let Some(probe) = OBSERVER.lock().probe.as_mut() {
        probe.missed_first_frame();
    }
}
pub(crate) fn snapshot() -> Option<Snapshot> {
    OBSERVER.lock().probe.as_ref().map(Probe::snapshot)
}

// The existing consumer-owned ingress and handler retain all authority. This
// classification reuses the exact sealed GTK grammar and never reads rootfs.
pub(super) fn request_candidate(
    kind: u32,
    flags: u32,
    seq: u64,
    trace: u64,
    payload: &[u8],
) -> bool {
    if kind != abi::spawn::SPAWN_MSG_KIND_REQUEST
        || flags != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || seq == 0
        || trace == 0
        || trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK != 0
    {
        return false;
    }
    abi::spawn::validate_spawn_request_v3(payload)
        .is_ok_and(|request| super::sealed_oci_source::validate(&request).is_ok())
}

// Retain only the original request's seq. The existing pending `trace_id`
// retains its immutable ingress trace, including across deferred replacement.
// A response-ring message seq is not this request/response-prefix key.
pub(super) fn candidate_request_seq(
    kind: u32,
    flags: u32,
    seq: u64,
    trace: u64,
    payload: &[u8],
) -> u64 {
    if request_candidate(kind, flags, seq, trace, payload) {
        seq
    } else {
        0
    }
}

pub(super) fn response_key(
    candidate: bool,
    owner_flags: u32,
    kind: u32,
    payload_len: usize,
    request_seq: u64,
    trace: u64,
    response: abi::spawn::SpawnResponseV2,
) -> Option<Key> {
    let key = Key {
        pid: response.pid,
        request_seq,
        trace,
    };
    (candidate
        && key.valid()
        && owner_flags == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        && kind == abi::spawn::SPAWN_MSG_KIND_RESPONSE
        && payload_len == core::mem::size_of::<abi::spawn::SpawnResponseV2>()
        && response.req_seq == request_seq
        && response.status == abi::spawn::SPAWN_RESP_STATUS_OK
        && response.reason == abi::spawn::SPAWN_REASON_NONE
        && response.cap_count == 0)
        .then_some(key)
}
