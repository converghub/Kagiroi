// Passive observer and post-Final report owner. Public correlation never
// creates an endpoint lease; only the actual consumer's private context does.
use libos_common::{control_retirement_probe as p, control_retirement_transport as t};
pub(crate) static PROBE: p::Probe<{ p::CAPACITY }> = p::Probe::new(p::Actor::Orchestrator);
#[used]
#[unsafe(export_name = "KAGIROI_CONTROL_RETIREMENT_SNAPSHOT_V1")]
static SNAPSHOT: libos_common::control_retirement_snapshot::SnapshotMemoryV1 =
    libos_common::control_retirement_snapshot::SnapshotMemoryV1::new();
struct ReportOwner {
    pending: Option<(u64, alloc::vec::Vec<u8>)>,
    attempted: bool,
}
static REPORT: spin::Mutex<ReportOwner> = spin::Mutex::new(ReportOwner {
    pending: None,
    attempted: false,
});

pub(super) fn configure_candidate(candidate: u64) {
    if candidate == 0 {
        return;
    }
    if let Some(config) = crate::iommu_bootstrap::retirement_config() {
        let _ = PROBE.configure(config.mode, config.scope);
    }
}
pub(super) fn published(
    candidate: u64,
    flags: u32,
    kind: u32,
    len: usize,
    trace: u64,
    response: abi::spawn::SpawnResponseV2,
) {
    if let Some(key) = super::startup_wait_observation::response_key(
        candidate != 0,
        flags,
        kind,
        len,
        candidate,
        trace,
        response,
    ) {
        PROBE.milestone(
            0,
            p::StartupBinding {
                pid: key.pid,
                request_sequence: key.request_seq,
                trace: key.trace,
            },
            None,
            p::sample_counter,
        );
    }
}
pub(crate) fn first_frame_observed(key: Option<p::StartupBinding>) -> bool {
    if PROBE.mode() != Some(p::Mode::Off)
        && (key.is_none()
            || PROBE
                .try_ledger()
                .is_none_or(|s| Some(s.markers().key) != key))
    {
        PROBE.incomplete();
    }
    PROBE.freeze()
}
pub(crate) fn publish_frozen_snapshot() {
    let _ = SNAPSHOT.publish(&PROBE);
}
pub(super) fn request(
    request: &mut super::ConsumerBoundSpawnRequest,
) -> super::SpawnResponsePacket {
    let sequence = request.transport.transport_seq;
    let flags = request.transport.flags;
    let trace = request.transport.trace_id;
    let context = request.take_endpoint_context();
    let drain = t::decode_report_request(&request.transport.payload);
    let valid = context.as_ref().is_some_and(|ctx| {
        ctx.request_sequence != 0
            && ctx.endpoint_lease.endpoint_pid == libos_common::spawn_policy::ORCHESTRATOROS_PID
            && ctx.endpoint_lease.generation != 0
    }) && flags == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        && request.transport.kind == t::REPORT_REQUEST_KIND
        && drain.is_some_and(|d| crate::iommu_bootstrap::retirement_drain() == Some(d));
    let mut report = REPORT.lock();
    let bytes = if valid && !report.attempted {
        report.attempted = true;
        drain.and_then(|d| {
            SNAPSHOT
                .report_bytes()
                .and_then(|body| t::report_response(sequence, trace, d.config, &body))
        })
    } else {
        None
    };
    let success = bytes.is_some();
    if let Some(bytes) = bytes {
        report.pending = Some((trace, bytes));
    }
    super::build_response_packet(
        sequence,
        if success {
            abi::spawn::SPAWN_RESP_STATUS_OK
        } else {
            abi::spawn::SPAWN_RESP_STATUS_INVALID
        },
        if success {
            abi::spawn::SPAWN_REASON_NONE
        } else {
            abi::spawn::SPAWN_REASON_BAD_REQUEST
        },
        0,
        0,
    )
}
pub(super) fn flush(
    state: &mut super::SpawnServerState,
) -> Result<(), kagiroi_rt::spawn::SpawnRingError> {
    use kagiroi_rt::spawn::{SpawnRingError, SpawnRingLaneV2};
    let mut report = REPORT.lock();
    let Some((trace, bytes)) = report.pending.as_ref() else {
        return Ok(());
    };
    let Some(ring) = state.resp_ring.as_ref() else {
        return Err(SpawnRingError::BadLayout);
    };
    match ring.try_push_on_lane_with_trace(
        SpawnRingLaneV2::DisplayOs,
        t::REPORT_RESPONSE_KIND,
        abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        *trace,
        bytes,
    ) {
        Ok(_) => {
            report.pending = None;
            // Same existing notification primitive, not an extra run request.
            if let Some(cap) = state.resp_doorbell {
                let _ = libos_common::eventtx::event_signal(&cap);
            }
            Ok(())
        }
        Err(SpawnRingError::Full | SpawnRingError::ConsumerStalled) => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn producer(
    stage: p::Stage,
    lane: kagiroi_rt::spawn::SpawnRingLaneV2,
    kind: u32,
    flags: u32,
    trace: u64,
    seq: u64,
    payload: &[u8],
    capacity: usize,
) {
    if !PROBE.recording() {
        return;
    }
    PROBE.stage(
        stage,
        p::Identity::from_view(
            kagiroi_rt::spawn::SpawnRingEntryView {
                kind,
                flags,
                seq,
                trace_id: trace,
                transport_endpoint_generation: None,
                payload,
            },
            lane,
            capacity,
        ),
    );
}
