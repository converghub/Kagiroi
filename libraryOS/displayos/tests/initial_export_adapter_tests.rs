// Host-only aligned memory fixtures run the exact production adapter methods.
// They supply no Kernel allocation, sealed BootInfo or guest acceptance proof.
#[allow(dead_code)]
#[path = "../src/trace/klog2/dawn_completion.rs"]
mod dawn_completion;
#[allow(dead_code)]
#[path = "../src/trace/klog2/initial_export.rs"]
mod initial_export;

// Exercise the production closure state transitions on host without compiling
// the guest-only DisplayOS executable or substituting source-text assertions.
#[allow(dead_code)]
#[path = "../src/trace/klog2/presentable_surface_publication.rs"]
mod presentable_surface_publication;

// The production force-freeze latch consumed by the publish tick (#163).
#[path = "../src/trace/klog2/snapshot_freeze_request.rs"]
mod snapshot_freeze_request;

/// The status line of a surface capture never carries the token of the
/// legacy endpoint.
#[test]
fn a_surface_capture_returns_before_the_token_of_the_legacy_endpoint_is_made() {
    let producer = include_str!("../src/trace/klog2.rs");
    let (_, status) = producer
        .split_once("fn emit_artifact_stream_status_line(")
        .unwrap();
    let selected = status.find("if initial_export::selected()").unwrap();
    let returned = status[selected..].find("return Ok(());").unwrap() + selected;
    let token = status
        .find("artifact_stream_endpoint_authority_for_descriptor(descriptor)")
        .unwrap();
    assert!(returned < token);
}

#[test]
fn frame_publication_requires_prior_coherent_status_and_stops_on_status_failure() {
    // A source-order guard on the actual tick, not a model of its control flow.
    // The existing control-page producer tests cover the release seqlock write.
    let source = include_str!("../src/trace/klog2.rs");
    let tick = source
        .split("fn publish_artifact_stream_tick_with_ring(")
        .nth(1)
        .unwrap()
        .split("fn complete_artifact_stream_after_acks_if_ready(")
        .next()
        .unwrap();
    let compact: String = tick.chars().filter(|c| !c.is_whitespace()).collect();
    let gate = concat!(
        "ifletErr(reason)=artifact_stream_control_page_integration::publish(&descriptor,ring,control_page_slots){",
        "emit_artifact_stream_status_error_line(&descriptor,reason);",
        "returnArtifactStreamPublishTickResult{emitted:emitted.saturating_add(1),frames_published,required_snapshot_published,};}",
    );
    let loop_start = "forframeininitial_export::frames_in_sequence(frames).into_iter().flatten(){";
    let causal_order = |body: &str| {
        let Some(collected) = body.find("frames[slot_index]=Some(frame);") else {
            return false;
        };
        let Some(status) = body.find(gate) else {
            return false;
        };
        let Some(frames) = body.find(loop_start) else {
            return false;
        };
        let Some(push) = body.find("ifartifact_stream_push_frame_record(&frame){") else {
            return false;
        };
        collected < status && status + gate.len() <= frames && frames < push
    };
    assert_eq!(
        compact.matches(gate).count(),
        1,
        "one mandatory status gate"
    );
    assert!(
        causal_order(&compact),
        "coherent slots must precede frame visibility"
    );

    let without_gate = compact.replacen(gate, "", 1);
    assert_ne!(without_gate, compact, "missing-gate mutation must apply");
    assert!(!causal_order(&without_gate));
    let trailing = without_gate.find("letcontrol_page_publish_error=").unwrap();
    let mut late_status = without_gate.clone();
    late_status.insert_str(trailing, gate);
    assert!(
        !causal_order(&late_status),
        "post-frame status recreates the race"
    );
    let failed_status_continues = compact.replacen(
        "returnArtifactStreamPublishTickResult{emitted:emitted.saturating_add(1),frames_published,required_snapshot_published,};",
        "let_status_failed=true;", 1,
    );
    assert_ne!(
        failed_status_continues, compact,
        "failure-gate mutation must apply"
    );
    assert!(
        !causal_order(&failed_status_continues),
        "status failure must stop frame publication"
    );
}

mod snapshot_freeze_latch {
    use super::snapshot_freeze_request::{
        SnapshotFreezeServiceV1, service_snapshot_freeze_requests,
    };
    use abi::klog2::{ActorId, ArtifactAckV1, KlogEventId, KlogProducerKind, KlogShellCommandEdge};
    use abi::proof::TraceId128;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing};

    const SLOTS: usize = 8;
    const CHUNK: usize = 4096;
    const STREAM: TraceId128 = TraceId128([3; 16]);

    fn emit(ring: &mut KlogRing<'_>, line_seq: u64) {
        let actor = ActorId::DisplayOS as u32;
        ring.emit_pod(
            KlogEventId::ShellCommandParsed as u32,
            actor,
            0,
            line_seq,
            line_seq,
            &KlogShellCommandEdge {
                line_seq,
                ..KlogShellCommandEdge::default()
            },
        )
        .unwrap();
    }

    fn release(ring: &mut KlogRing<'_>, chunk_seq: u64, host_commit_seq: u64) {
        let actor = ActorId::DisplayOS as u32;
        let frame = ring
            .artifact_publish_frame(STREAM, actor, chunk_seq)
            .unwrap();
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id: STREAM,
                producer_id: actor,
                chunk_seq,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq,
            },
            STREAM,
            actor,
        )
        .unwrap();
    }

    /// A request that meets a tick with every frozen slot occupied stays
    /// latched, and the first tick after a slot frees publishes the record
    /// that asked for it. The previous publish tick swapped the counter to
    /// zero here and the record waited for an unrelated later freeze.
    #[test]
    fn a_request_that_meets_full_slots_is_kept_and_served_after_an_ack() {
        let mut backing = KlogAlignedBuffer::<CHUNK>::zeroed();
        let mut frozen = vec![0u8; CHUNK * SLOTS];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            CHUNK,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        for seq in 0..SLOTS as u64 {
            emit(&mut ring, seq + 1);
            assert_eq!(
                ring.freeze_current_chunk_for_artifact_snapshot()
                    .unwrap()
                    .chunk_seq,
                seq
            );
        }
        assert_eq!(ring.frozen_chunk_count(), SLOTS);
        // The confirming record and its request arrive while every slot is
        // occupied by an unacknowledged chunk.
        emit(&mut ring, 100);
        let requests = AtomicUsize::new(1);
        for _ in 0..3 {
            assert_eq!(
                service_snapshot_freeze_requests(&requests, &mut ring, false, true, SLOTS),
                SnapshotFreezeServiceV1::Deferred
            );
            assert_eq!(requests.load(Ordering::Acquire), 1);
        }
        // A tick that may not freeze also keeps it.
        release(&mut ring, 0, 1);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, false, SLOTS),
            SnapshotFreezeServiceV1::Deferred
        );
        assert_eq!(requests.load(Ordering::Acquire), 1);
        // The first tick with a free slot freezes the waiting record.
        let served = service_snapshot_freeze_requests(&requests, &mut ring, false, true, SLOTS);
        assert_eq!(
            served,
            SnapshotFreezeServiceV1::Frozen {
                chunk_seq: SLOTS as u64
            }
        );
        assert_eq!(requests.load(Ordering::Acquire), 0);
        let snapshot = (0..SLOTS)
            .filter_map(|slot| ring.frozen_chunk_snapshot(slot))
            .find(|snapshot| snapshot.chunk_seq == SLOTS as u64)
            .unwrap();
        assert_eq!(snapshot.event_count, 1);
        // Nothing pending: an idle tick changes nothing.
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, true, SLOTS),
            SnapshotFreezeServiceV1::Idle
        );
    }

    #[test]
    fn a_slow_dawn_reader_reserves_slots_for_a_burst_without_losing_the_pending_snapshot() {
        let mut backing = KlogAlignedBuffer::<CHUNK>::zeroed();
        let mut frozen = vec![0u8; CHUNK * SLOTS];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            CHUNK,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        let requests = AtomicUsize::new(1);
        emit(&mut ring, 1);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, true, 1),
            SnapshotFreezeServiceV1::Frozen { chunk_seq: 0 }
        );
        requests.store(1, Ordering::Release);
        for event in 2..CHUNK as u64 {
            emit(&mut ring, event);
            assert_eq!(
                service_snapshot_freeze_requests(&requests, &mut ring, false, true, 1),
                SnapshotFreezeServiceV1::Deferred
            );
            if ring.chunk_seq() == 2 {
                break;
            }
        }
        assert_eq!(ring.frozen_chunk_count(), 2);
        assert!(!ring.artifact_stream_status().invalidated);
        release(&mut ring, 0, 1);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, true, 1),
            SnapshotFreezeServiceV1::Deferred
        );
        release(&mut ring, 1, 2);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, true, 1),
            SnapshotFreezeServiceV1::Frozen { chunk_seq: 2 }
        );
        assert_eq!(requests.load(Ordering::Acquire), 0);
    }

    #[test]
    fn an_empty_active_chunk_or_a_completed_stream_serves_the_request() {
        let mut backing = KlogAlignedBuffer::<CHUNK>::zeroed();
        let mut frozen = vec![0u8; CHUNK * SLOTS];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            CHUNK,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        let requests = AtomicUsize::new(2);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, false, true, SLOTS),
            SnapshotFreezeServiceV1::NothingToFreeze
        );
        assert_eq!(requests.load(Ordering::Acquire), 0);
        emit(&mut ring, 1);
        requests.store(1, Ordering::Release);
        assert_eq!(
            service_snapshot_freeze_requests(&requests, &mut ring, true, true, SLOTS),
            SnapshotFreezeServiceV1::Closed
        );
        assert_eq!(requests.load(Ordering::Acquire), 0);
        assert_eq!(ring.frozen_chunk_count(), 0);
    }
}
