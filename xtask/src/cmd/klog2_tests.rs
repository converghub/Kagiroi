use super::*;
use abi::klog2::{
    ArtifactAckV1, ArtifactChunkFrameV1, ArtifactStreamDescriptorV1,
    GUEST_COMMAND_FLAG_COMBINED_STDOUT_STDERR, GUEST_COMMAND_FLAG_OFFICIAL_IMAGE,
    GUEST_COMMAND_FLAG_OUTPUT_COMPLETE, GUEST_COMMAND_FLAG_OUTPUT_LOSS_FREE,
    GUEST_COMMAND_FLAG_STRICT_STDOUT_SINK_CAPABILITY, GUEST_COMMAND_FLAG_VERSION_PRECEDED,
    GUEST_COMMAND_FLAG_WORKSPACE_BOUND, GUEST_COMMAND_KIND_BACKEND_EXEC,
    GUEST_COMMAND_KIND_VERSION, KlogAppEffectEdge, KlogGateVerdict, KlogGuestCommandCompletedV1,
    KlogGuestCommandInvalidatedV1, KlogGuestCommandOutputChunkV1, KlogGuestCommandPlannedV1,
    KlogGuestCommandSpawnedV1, KlogNetworkSocketLossV1, KlogNetworkTransportAuthority,
    KlogPresentableSurfaceProcessEdge, KlogPresentableSurfaceSchedulerDecision, KlogProducerKind,
    KlogShellCommandEdge, KlogWaylandEdge, KlogWaylandWindowReady, ProofAuthority, ReasonCode,
};
use abi::proof::{Digest256, TraceId128};
use libos_common::trace::klog2::KlogRing;
use tempfile::tempdir;

fn bytes_of<T>(value: &T) -> Vec<u8> {
    unsafe {
        core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>())
            .to_vec()
    }
}

fn guest_command_event(event_id: KlogEventId, payload: Vec<u8>) -> ParsedEvent {
    ParsedEvent {
        file: "displayos.klog".to_string(),
        offset: 64,
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: 1,
        event_id: event_id as u32,
        event_name: event_name(event_id as u32),
        actor_id: ActorId::DisplayOS as u32,
        actor_name: "displayos",
        entity_id: 42,
        header_version: 2,
        correlation_id: 0x55,
        correlation_id_hi: 0,
        correlation_id_lo: 0x55,
        timestamp_delta: 1,
        monotonic_counter_delta: 1,
        event_class: "proof".to_string(),
        aux: 0,
        payload_len: payload.len() as u16,
        payload_version: 1,
        payload,
    }
}

fn write_u64_le_at(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn write_u32_le_at(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn digest_bound_artifact_descriptor(
    xchan2_lane: u16,
    xchan2_ring_magic: u32,
) -> ArtifactStreamDescriptorV1 {
    let mut descriptor = ArtifactStreamDescriptorV1 {
        schema_version: 1,
        flags: 0,
        stream_id: TraceId128::from_bytes([0x71; 16]),
        producer_id: libos_common::spawn_policy::DISPLAYOS_PID,
        producer_kind: KlogProducerKind::DisplayOS as u16,
        chunk_size: 4096,
        ring_base_res_id: 10,
        ring_len: 8192,
        doorbell_res_id: 11,
        ack_doorbell_res_id: 12,
        chunk_seq_start: 7,
        max_inflight_chunks: 2,
        max_fragment_bytes: 1024,
        xchan2_lane,
        xchan2_reserved: 0,
        xchan2_ring_magic,
        xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        descriptor_digest: Digest256::zero(),
    };
    descriptor.descriptor_digest = Digest256::from_bytes(
        artifact_descriptor_digest_from_payload(&bytes_of(&descriptor))
            .expect("artifact descriptor digest"),
    );
    descriptor
}

fn write_artifact_descriptor_trace(path: &Path, descriptor: ArtifactStreamDescriptorV1) {
    let mut buffer = vec![0u8; 4096];
    let mut ring = KlogRing::init_v2(
        &mut buffer,
        libos_common::spawn_policy::DISPLAYOS_PID,
        KlogProducerKind::DisplayOS,
        0,
    )
    .expect("ring");
    ring.emit_pod(
        KlogEventId::ArtifactStreamOpened as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit stream opened");
    ring.emit_pod(
        KlogEventId::ArtifactStreamDescriptorVerified as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit descriptor verified");
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(path, &buffer[..len]).expect("write trace");
}

fn write_artifact_completed_without_chunk_trace(path: &Path) {
    let mut buffer = vec![0u8; 4096];
    let mut ring =
        KlogRing::init_v2(&mut buffer, 1, KlogProducerKind::DiagnosticsOS, 0).expect("ring");
    let descriptor = digest_bound_artifact_descriptor(
        XChan2LaneId::ArtifactStream.as_raw(),
        KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    );
    let ack = ArtifactAckV1 {
        stream_id: descriptor.stream_id,
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: descriptor.chunk_seq_start,
        committed_offset: 0,
        payload_digest: Digest256::zero(),
        host_commit_seq: 1,
    };
    ring.emit_pod(
        KlogEventId::ArtifactStreamOpened as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit stream opened");
    ring.emit_pod(
        KlogEventId::ArtifactStreamDescriptorVerified as u32,
        ActorId::DiagnosticsOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit descriptor verified");
    ring.emit_pod(
        KlogEventId::ArtifactStreamCompleted as u32,
        ActorId::DiagnosticsOS as u32,
        1,
        1,
        0,
        &ack,
    )
    .expect("emit stream completed");
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(path, &buffer[..len]).expect("write trace");
}

fn write_test_trace(path: &Path, events: &[u32]) {
    let mut buffer = vec![0u8; 8192];
    let mut ring = KlogRing::init(&mut buffer, 1, KlogProducerKind::DisplayOS, 0).expect("ring");
    for (idx, event_id) in events.iter().enumerate() {
        emit_structured_test_event(&mut ring, *event_id, 12, 99, 7, idx as u64);
    }
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(path, &buffer[..len]).expect("write trace");
}

fn write_artifact_stream_trace(path: &Path, ack_digest: [u8; 32], include_network_loss: bool) {
    let mut buffer = vec![0u8; 8192];
    let mut ring = KlogRing::init_v2(
        &mut buffer,
        libos_common::spawn_policy::DISPLAYOS_PID,
        KlogProducerKind::DisplayOS,
        0,
    )
    .expect("ring");
    let stream_id = TraceId128::from_bytes([0x71; 16]);
    let payload_digest = [0x82; 32];
    let authority = KlogNetworkTransportAuthority {
        service_id: ActorId::DiagnosticsOS as u32,
        namespace_id: 1,
        request_ring_state: 1,
        response_ring_state: 1,
        response_doorbell_state: 1,
        lane_state: 1,
        last_response_seq: 0,
        last_signal_seq: 0,
        failed_closed_reason: 0,
    };
    ring.emit_pod(
        KlogEventId::NetworkTransportAuthority as u32,
        ActorId::NetworkOS as u32,
        1,
        1,
        0,
        &authority,
    )
    .expect("emit network authority");
    let descriptor = digest_bound_artifact_descriptor(
        XChan2LaneId::ArtifactStream.as_raw(),
        KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    );
    assert_eq!(descriptor.stream_id, stream_id);
    ring.emit_pod(
        KlogEventId::ArtifactStreamOpened as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit stream opened");
    ring.emit_pod(
        KlogEventId::ArtifactStreamDescriptorVerified as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit descriptor verified");
    let frame = ArtifactChunkFrameV1 {
        stream_id,
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: 7,
        offset: 0,
        len: 64,
        total_len: 64,
        flags: 0,
        event_seq_first: 10,
        event_seq_last: 20,
        payload_digest: Digest256::from_bytes(payload_digest),
    };
    ring.emit_pod(
        KlogEventId::ArtifactChunkPublished as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        7,
        &frame,
    )
    .expect("emit chunk published");
    if include_network_loss {
        let loss = KlogNetworkSocketLossV1 {
            service_id: ActorId::NetworkOS as u32,
            sock_id: 3,
            local_port: 11000,
            queue_kind: 1,
            queue_depth: 32,
            queue_capacity: 32,
            dropped_datagrams: 1,
            dropped_bytes: 512,
            first_drop_seq: 8,
            last_drop_seq: 8,
            reason: ReasonCode::TraceLossProofCritical as u32,
        };
        ring.emit_pod(
            KlogEventId::NetworkTransportLossObserved as u32,
            ActorId::NetworkOS as u32,
            1,
            1,
            0,
            &loss,
        )
        .expect("emit network loss");
    }
    let ack = ArtifactAckV1 {
        stream_id,
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: 7,
        committed_offset: 64,
        payload_digest: Digest256::from_bytes(ack_digest),
        host_commit_seq: 30,
    };
    ring.emit_pod(
        KlogEventId::ArtifactChunkAcked as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        7,
        &ack,
    )
    .expect("emit chunk acked");
    ring.emit_pod(
        KlogEventId::ArtifactStreamCompleted as u32,
        ActorId::DisplayOS as u32,
        1,
        1,
        7,
        &ack,
    )
    .expect("emit stream completed");
    emit_structured_test_event(
        &mut ring,
        KlogEventId::DisplaySessionCreated as u32,
        12,
        99,
        7,
        31,
    );
    for (index, event_id) in
        strict_presentable_surface_trace_events(Some(KlogEventId::PresentableSurfaceReady))
            .into_iter()
            .enumerate()
    {
        emit_structured_test_event(&mut ring, event_id, 12, 99, 7, index as u64 + 32);
    }
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(path, &buffer[..len]).expect("write artifact stream trace");
}

fn default_artifact_frame() -> ArtifactChunkFrameV1 {
    ArtifactChunkFrameV1 {
        stream_id: TraceId128::from_bytes([0x71; 16]),
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: 7,
        offset: 0,
        len: 64,
        total_len: 64,
        flags: 0,
        event_seq_first: 10,
        event_seq_last: 20,
        payload_digest: Digest256::from_bytes([0x82; 32]),
    }
}

fn default_artifact_ack() -> ArtifactAckV1 {
    ArtifactAckV1 {
        stream_id: TraceId128::from_bytes([0x71; 16]),
        producer_id: ActorId::DisplayOS as u32,
        chunk_seq: 7,
        committed_offset: 64,
        payload_digest: Digest256::from_bytes([0x82; 32]),
        host_commit_seq: 30,
    }
}

fn network_transport_loss_parsed_event(event_id: KlogEventId, first_drop_seq: u64) -> ParsedEvent {
    ParsedEvent {
        file: "events.klog".to_string(),
        offset: 64,
        producer_id: ActorId::NetworkOS as u32,
        chunk_seq: 0,
        event_id: event_id as u32,
        event_name: event_name(event_id as u32),
        actor_id: ActorId::NetworkOS as u32,
        actor_name: "networkos",
        entity_id: 2,
        header_version: 2,
        correlation_id: 7,
        correlation_id_hi: 0,
        correlation_id_lo: 7,
        timestamp_delta: 0,
        monotonic_counter_delta: 0,
        event_class: "proof".to_string(),
        aux: 0,
        payload_len: core::mem::size_of::<KlogNetworkSocketLossV1>() as u16,
        payload_version: 1,
        payload: bytes_of(&KlogNetworkSocketLossV1 {
            service_id: ActorId::NetworkOS as u32,
            sock_id: 3,
            local_port: 11000,
            queue_kind: 1,
            queue_depth: 32,
            queue_capacity: 32,
            dropped_datagrams: 1,
            dropped_bytes: 512,
            first_drop_seq,
            last_drop_seq: first_drop_seq,
            reason: 1,
        }),
    }
}

fn write_artifact_stream_trace_with_frames(
    path: &Path,
    frames: &[ArtifactChunkFrameV1],
    ack: ArtifactAckV1,
    ack_event_id: KlogEventId,
    complete: bool,
) {
    let mut buffer = vec![0u8; 8192];
    let mut ring =
        KlogRing::init_v2(&mut buffer, 1, KlogProducerKind::DiagnosticsOS, 0).expect("ring");
    let descriptor = digest_bound_artifact_descriptor(
        XChan2LaneId::ArtifactStream.as_raw(),
        KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    );
    ring.emit_pod(
        KlogEventId::ArtifactStreamOpened as u32,
        ActorId::DiagnosticsOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit stream opened");
    ring.emit_pod(
        KlogEventId::ArtifactStreamDescriptorVerified as u32,
        ActorId::DiagnosticsOS as u32,
        1,
        1,
        0,
        &descriptor,
    )
    .expect("emit descriptor verified");
    for frame in frames {
        ring.emit_pod(
            KlogEventId::ArtifactChunkPublished as u32,
            ActorId::DiagnosticsOS as u32,
            1,
            1,
            frame.chunk_seq,
            frame,
        )
        .expect("emit chunk published");
    }
    ring.emit_pod(
        ack_event_id as u32,
        ActorId::DiagnosticsOS as u32,
        1,
        1,
        ack.chunk_seq,
        &ack,
    )
    .expect("emit ack");
    if complete {
        ring.emit_pod(
            KlogEventId::ArtifactStreamCompleted as u32,
            ActorId::DiagnosticsOS as u32,
            1,
            1,
            ack.chunk_seq,
            &ack,
        )
        .expect("emit stream completed");
    }
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(path, &buffer[..len]).expect("write artifact stream trace");
}

fn strict_presentable_surface_trace_events(terminal: Option<KlogEventId>) -> Vec<u32> {
    let mut events = vec![
        KlogEventId::WaylandRuntimeObserved as u32,
        KlogEventId::WaylandClientAttached as u32,
        KlogEventId::WaylandRegistrySeen as u32,
        KlogEventId::WlCompositorAdvertised as u32,
        KlogEventId::WlCompositorBound as u32,
        KlogEventId::WlSurfaceCreated as u32,
        KlogEventId::XdgWmBaseAdvertised as u32,
        KlogEventId::XdgGlobalQueued as u32,
        KlogEventId::XdgGlobalFlushed as u32,
        KlogEventId::ClientReadAfterXdgGlobal as u32,
        KlogEventId::XdgRegistryBindIntentObserved as u32,
        KlogEventId::KernelWriteAfterXdgBindIntent as u32,
        KlogEventId::WaylandRegistryBind as u32,
        KlogEventId::GetXdgSurfaceIntentObserved as u32,
        KlogEventId::KernelWriteGetXdgSurface as u32,
        KlogEventId::GetXdgSurface as u32,
        KlogEventId::XdgSurfaceCreated as u32,
        KlogEventId::GetToplevelIntentObserved as u32,
        KlogEventId::KernelWriteGetToplevel as u32,
        KlogEventId::GetToplevel as u32,
        KlogEventId::XdgToplevelCreated as u32,
        KlogEventId::ConfigureSent as u32,
        KlogEventId::ConfigureReadObserved as u32,
        KlogEventId::ConfigureDispatchObserved as u32,
        KlogEventId::AckConfigureIntentObserved as u32,
        KlogEventId::AckConfigureOutboundQueued as u32,
        KlogEventId::AckConfigureFlushIntent as u32,
        KlogEventId::KernelWriteAckConfigure as u32,
        KlogEventId::ServerDecodedAckConfigure as u32,
        KlogEventId::AckConfigureSeen as u32,
        KlogEventId::CommitAfterAckSeen as u32,
    ];
    if let Some(terminal) = terminal {
        events.push(terminal as u32);
    }
    events
}

fn emit_structured_test_event(
    ring: &mut KlogRing<'_>,
    event_id: u32,
    surface_id: u32,
    correlation_id: u64,
    serial: u32,
    aux: u64,
) {
    match event_id {
        x if is_presentable_surface_ready_event_id(x) => {
            let payload = KlogWaylandWindowReady {
                session_id: correlation_id as u32,
                client_id: 1,
                surface_id,
                xdg_surface_id: surface_id,
                xdg_toplevel_id: surface_id.saturating_add(1),
                configure_serial: serial,
                proof_authority: ProofAuthority::DisplayObserved as u16,
                role: 1,
                lifecycle_level: 8,
                reserved: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DisplayOS as u32,
                surface_id,
                correlation_id,
                serial as u64,
                &payload,
            )
            .expect("emit window ready");
        }
        x if is_presentable_surface_process_payload_event_id(x) => {
            let (resource_id, process_aux) = match x {
                y if y == KlogEventId::GetXdgSurfaceIntentObserved as u32 => {
                    (surface_id as u64, surface_id as u64)
                }
                y if y == KlogEventId::GetToplevelIntentObserved as u32 => {
                    (surface_id as u64, surface_id.saturating_add(1) as u64)
                }
                y if y == KlogEventId::ConfigureReadObserved as u32
                    || y == KlogEventId::ConfigureDispatchObserved as u32
                    || y == KlogEventId::AckConfigureIntentObserved as u32
                    || y == KlogEventId::AckConfigureOutboundQueued as u32
                    || y == KlogEventId::AckConfigureFlushIntent as u32
                    || y == KlogEventId::KernelWriteAckConfigure as u32 =>
                {
                    (surface_id as u64, serial as u64)
                }
                y if y == KlogEventId::KernelWriteAfterXdgBindIntent as u32 => (0, aux.max(1)),
                y if y == KlogEventId::KernelWriteGetXdgSurface as u32
                    || y == KlogEventId::KernelWriteGetToplevel as u32 =>
                {
                    (surface_id as u64, aux.max(1))
                }
                _ => (surface_id as u64, aux),
            };
            let payload = KlogPresentableSurfaceProcessEdge {
                session_id: correlation_id as u32,
                client_id: 1,
                tgid: 4102,
                tid: 4102,
                fd: 0,
                reserved: 0,
                endpoint_hash_lo: correlation_id,
                resource_id,
                aux: process_aux,
            };
            ring.emit_pod(
                event_id,
                ActorId::DisplayOS as u32,
                4102,
                correlation_id,
                process_aux,
                &payload,
            )
            .expect("emit presentable_surface process edge");
        }
        x if x == KlogEventId::NetworkTransportAuthority as u32
            || x == KlogEventId::LaneFailedClosed as u32 =>
        {
            let payload = KlogNetworkTransportAuthority {
                service_id: 1,
                namespace_id: 1,
                request_ring_state: 1,
                response_ring_state: 1,
                response_doorbell_state: 1,
                lane_state: 1,
                last_response_seq: 1,
                last_signal_seq: 1,
                failed_closed_reason: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DiagnosticsOS as u32,
                1,
                correlation_id,
                aux,
                &payload,
            )
            .expect("emit network authority");
        }
        x if x == KlogEventId::ArtifactStreamInvalidated as u32
            || x == KlogEventId::ArtifactAckRejected as u32 =>
        {
            let payload = ArtifactAckV1 {
                stream_id: TraceId128::from_bytes([0x44; 16]),
                producer_id: ActorId::DiagnosticsOS as u32,
                chunk_seq: aux,
                committed_offset: 0,
                payload_digest: Digest256::from_bytes([0x55; 32]),
                host_commit_seq: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DiagnosticsOS as u32,
                1,
                correlation_id,
                aux,
                &payload,
            )
            .expect("emit artifact stream invalidation");
        }
        x if x == KlogEventId::ShellCommandParsed as u32 => {
            let payload = KlogShellCommandEdge {
                line_seq: correlation_id,
                command_hash: 0x1234,
                command_len: 4,
                token_count: 1,
                source: 1,
                flags: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DisplayOS as u32,
                surface_id,
                correlation_id,
                aux,
                &payload,
            )
            .expect("emit shell command");
        }
        x if x == KlogEventId::AppEffectObserved as u32 => {
            let payload = KlogAppEffectEdge {
                line_seq: correlation_id,
                effect_code: 1,
                status_code: 1,
                target_entity_id: surface_id,
                flags: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DisplayOS as u32,
                surface_id,
                correlation_id,
                aux,
                &payload,
            )
            .expect("emit app effect");
        }
        _ => {
            let object_id = if event_id == KlogEventId::GetToplevel as u32
                || event_id == KlogEventId::XdgToplevelCreated as u32
            {
                surface_id.saturating_add(1)
            } else {
                surface_id
            };
            let payload_serial = if event_id == KlogEventId::GetToplevel as u32
                || event_id == KlogEventId::XdgToplevelCreated as u32
            {
                surface_id
            } else {
                serial
            };
            let payload = KlogWaylandEdge {
                session_id: correlation_id as u32,
                client_id: 1,
                surface_id,
                object_id,
                serial: payload_serial,
                level: 1,
                flags: 0,
            };
            ring.emit_pod(
                event_id,
                ActorId::DisplayOS as u32,
                surface_id,
                correlation_id,
                serial as u64,
                &payload,
            )
            .expect("emit structured edge");
        }
    }
}

#[test]
fn parses_v2_writer_chunk_with_correlation128() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("events-v2.klog");
    let mut buffer = vec![0u8; 4096];
    let mut ring = KlogRing::init_v2(&mut buffer, 1, KlogProducerKind::DisplayOS, 0).expect("ring");
    let payload = KlogGateVerdict {
        gate_id: 7,
        verdict: GateVerdictCode::Pass as u16,
        blocker_code: 0,
        missing_edge_count: 0,
        trace_loss_count: 0,
    };
    ring.emit_pod(
        KlogEventId::GateVerdict as u32,
        ActorId::DisplayOS as u32,
        12,
        0x1122_3344_5566_7788,
        0,
        &payload,
    )
    .expect("emit");
    let len = ring.committed_bytes().len();
    let _ = ring;
    fs::write(&path, &buffer[..len]).expect("write trace");

    let trace = parse_trace(&path).expect("parse");
    assert_eq!(trace.events.len(), 1);
    let event = &trace.events[0];
    assert_eq!(event.header_version, KLOG2_EVENT_HEADER_VERSION_V2);
    assert_eq!(event.timestamp_delta, 1);
    assert_eq!(event.monotonic_counter_delta, 0);
    assert_eq!(event.correlation_id_hi, 0);
    assert_eq!(event.correlation_id_lo, 0x1122_3344_5566_7788);
    assert_eq!(event.correlation_id, 0x1122_3344_5566_7788);
}

fn storage_file_test_chunk(
    completion: &abi::klog2::KlogStorageFileCompletedV1,
    aux: u64,
) -> Vec<u8> {
    let mut buffer = [0; 4096];
    let producer = ActorId::DisplayOS as u32;
    let mut ring =
        KlogRing::init_v2(&mut buffer, producer, KlogProducerKind::DisplayOS, 0).expect("ring");
    ring.emit_pod(
        KlogEventId::StorageFileCompleted as u32,
        producer,
        0,
        completion.request_seq,
        aux,
        completion,
    )
    .expect("emit");
    ring.committed_bytes().to_vec()
}

#[test]
fn strict_storage_reader_capture_binds_the_command_and_attachment() {
    use abi::klog2::KlogStorageReaderObservedV1;
    use abi::storage::reader::ReaderOutcomeV1;
    let producer = ActorId::DisplayOS as u32;
    let row = KlogStorageReaderObservedV1 {
        request_seq: 5,
        channel_generation: 4,
        attach_receipt_digest: [6; 32],
        command_digest: [7; 32],
        outcome: ReaderOutcomeV1::Stale,
    };
    let chunk = |seq, aux, actor_id, bytes: &[u8]| {
        let mut buffer = [0; 4096];
        let mut ring =
            KlogRing::init_v2(&mut buffer, producer, KlogProducerKind::DisplayOS, 0).unwrap();
        // SAFETY: bytes remain live throughout this synchronous event copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: KlogEventId::StorageReaderObserved as u32,
                meta: 0,
                actor_id,
                entity_id: 0,
                correlation_id: seq,
                aux,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
            .unwrap();
        }
        ring.committed_bytes().to_vec()
    };
    let mut buf = [0; KlogStorageReaderObservedV1::MAX_BYTES];
    let wire = row.encode(&mut buf);
    let bytes = chunk(5, 4, producer, wire);
    let good = parse_single_runtime_chunk_events(&bytes).unwrap();
    assert_eq!(decode_event_value(&good[0])["outcome"], "stale_generation");
    let raw = kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(&bytes).unwrap();
    assert_eq!(
        kagiroi_proof::storage_file::decode_storage_reader_event_v1(&raw[0]),
        Some(row)
    );
    for bad in [
        chunk(6, 4, producer, wire),
        chunk(5, 5, producer, wire),
        chunk(5, 4, 0, wire),
        chunk(5, 4, producer, &wire[..72]),
    ] {
        assert_eq!(
            parse_single_runtime_chunk_events(&bad)
                .unwrap_err()
                .to_string(),
            "STORAGE_READER_EVENT_INVALID"
        );
    }
}

#[test]
fn strict_storage_file_capture_rejects_missing_durability_receipt() {
    let completion = abi::klog2::KlogStorageFileCompletedV1 {
        request_seq: 1,
        channel_generation: 2,
        opcode: abi::storage_channel::STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        byte_len: 17,
        attach_receipt_digest: [1; 32],
        name_digest: [2; 32],
        payload_digest: [3; 32],
        save_receipt_digest: [0; 32],
    };
    let chunk = storage_file_test_chunk(&completion, completion.channel_generation);
    assert_eq!(
        parse_single_runtime_chunk_events(&chunk)
            .unwrap_err()
            .to_string(),
        "STORAGE_FILE_COMPLETED_EVENT_INVALID"
    );
}

#[test]
fn strict_storage_file_capture_checks_rejection_and_submission_identity() {
    use abi::klog2::KlogStorageFileRejectedV1;
    use abi::storage_channel::{
        STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1, StorageFileRejectionV1,
    };
    let chunk = |receipt: KlogStorageFileRejectedV1, aux: u64| {
        let mut buffer = [0; 4096];
        let producer = ActorId::DisplayOS as u32;
        let mut ring =
            KlogRing::init_v2(&mut buffer, producer, KlogProducerKind::DisplayOS, 0).unwrap();
        ring.emit_pod(
            KlogEventId::StorageFileRejected as u32,
            producer,
            0,
            receipt.request_seq,
            aux,
            &receipt,
        )
        .unwrap();
        ring.committed_bytes().to_vec()
    };
    let received = KlogStorageFileRejectedV1 {
        request_seq: 1,
        channel_generation: 2,
        opcode: STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        reason: StorageFileRejectionV1::FileNotCommitted,
        attach_receipt_digest: [1; 32],
        name_digest: [2; 32],
        payload_digest: [3; 32],
    };
    let unsubmitted = KlogStorageFileRejectedV1 {
        request_seq: 0,
        channel_generation: 0,
        reason: StorageFileRejectionV1::QueueNotAttached,
        attach_receipt_digest: [0; 32],
        ..received
    };
    for receipt in [received, unsubmitted] {
        let events =
            parse_single_runtime_chunk_events(&chunk(receipt, receipt.channel_generation)).unwrap();
        let value = decode_event_value(&events[0]);
        assert_eq!(value["reason_code"], receipt.reason as u32);
        assert_eq!(value["request_seq"], receipt.request_seq);
    }
    for bytes in [
        chunk(received, 3),
        chunk(
            KlogStorageFileRejectedV1 {
                request_seq: 1,
                ..unsubmitted
            },
            0,
        ),
        chunk(
            KlogStorageFileRejectedV1 {
                opcode: STORAGE_CHANNEL_OP_FILE_LOAD_V1,
                ..received
            },
            2,
        ),
    ] {
        assert_eq!(
            parse_single_runtime_chunk_events(&bytes)
                .unwrap_err()
                .to_string(),
            "STORAGE_FILE_REJECTED_EVENT_INVALID"
        );
    }
}

#[test]
fn strict_storage_file_capture_checks_readback_against_file_commit() {
    use abi::storage::file_record::{
        FILE_DATA_START_LBA, STORAGE_FILE_RECORD_VERSION_V1, StorageFileRecordV1,
    };
    use abi::storage_channel::{
        STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, file_name_digest, file_payload_digest,
    };
    use kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events as parse_raw;
    use kagiroi_proof::storage_file::{StorageFileReadbackError, verify_storage_file_readback_v1};
    let ns = STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1;
    let file = StorageFileRecordV1 {
        version: STORAGE_FILE_RECORD_VERSION_V1,
        namespace_id: ns,
        data_lba: FILE_DATA_START_LBA,
        block_count: 1,
        byte_len: 4,
        revision: 1,
        name_digest: file_name_digest(ns, b"notes"),
        payload_digest: file_payload_digest(b"test"),
    };
    let save_receipt = file.save_receipt_digest(&[4; 32]);
    let save = abi::klog2::KlogStorageFileCompletedV1 {
        request_seq: 1,
        channel_generation: 2,
        opcode: STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        byte_len: file.byte_len,
        attach_receipt_digest: [1; 32],
        name_digest: file.name_digest,
        payload_digest: file.payload_digest,
        save_receipt_digest: save_receipt,
    };
    let load = abi::klog2::KlogStorageFileCompletedV1 {
        opcode: STORAGE_CHANNEL_OP_FILE_LOAD_V1,
        attach_receipt_digest: [2; 32],
        save_receipt_digest: [0; 32],
        ..save
    };
    let save_chunk = storage_file_test_chunk(&save, save.channel_generation);
    let save_events = parse_raw(&save_chunk).expect("save chunk");
    let load_events =
        parse_raw(&storage_file_test_chunk(&load, load.channel_generation)).expect("load chunk");
    let (save_event, load_event) = (&save_events[0], &load_events[0]);
    assert_eq!(
        verify_storage_file_readback_v1(save_event, load_event, &file, &save_receipt),
        Ok(())
    );
    assert_eq!(
        verify_storage_file_readback_v1(load_event, save_event, &file, &save_receipt),
        Err(StorageFileReadbackError::WrongOperation)
    );
    let wrong_record_receipt = file.save_receipt_digest(&[5; 32]);
    assert_eq!(
        verify_storage_file_readback_v1(save_event, load_event, &file, &wrong_record_receipt),
        Err(StorageFileReadbackError::SaveReceiptMismatch)
    );
    let wrong_content = abi::klog2::KlogStorageFileCompletedV1 {
        payload_digest: file_payload_digest(b"lost"),
        ..load
    };
    let wrong_events = parse_raw(&storage_file_test_chunk(
        &wrong_content,
        wrong_content.channel_generation,
    ))
    .expect("well-formed load chunk");
    assert_eq!(
        verify_storage_file_readback_v1(save_event, &wrong_events[0], &file, &save_receipt),
        Err(StorageFileReadbackError::FileRecordMismatch)
    );
    assert_eq!(
        parse_raw(&storage_file_test_chunk(&load, load.channel_generation + 1)),
        Err("STORAGE_FILE_COMPLETED_EVENT_INVALID")
    );
    let rendered = parse_single_runtime_chunk_events(&save_chunk).expect("save chunk");
    assert_eq!(
        decode_event_value(&rendered[0])["save_receipt_digest"],
        hex_lower(&save_receipt)
    );
}

#[test]
fn decodes_idle_window_results() {
    let summary = ParsedEvent {
        event_id: KlogEventId::IdleWindowObserved as u32,
        event_name: "IdleWindowObserved",
        entity_id: 3,
        correlation_id: 1010,
        aux: 2000,
        payload_len: 24,
        payload: bytes_of(&abi::klog2::KlogAppEffectEdge {
            line_seq: 2000,
            effect_code: 2000,
            status_code: 500,
            target_entity_id: 1500,
            flags: 20,
        }),
        ..guest_command_event(KlogEventId::GuestCommandPlanned, Vec::new())
    };
    let decoded = decode_event_value(&summary);
    assert_eq!(decoded["payload_schema"], "idle_window_observed.v1");
    assert_eq!(decoded["window_ms"], 2000);
    assert_eq!(decoded["registered_resumes"], 2000);
    assert_eq!(decoded["event_wakes"], 500);
    assert_eq!(decoded["timer_wakes"], 1500);
    assert_eq!(decoded["nohang_boundaries"], 20);
    assert_eq!(decoded["cooperate_waits"], 3);
    assert_eq!(decoded["boundary_crossings_per_second"], 1010);
    let service = ParsedEvent {
        event_id: KlogEventId::IdleWindowServiceTicks as u32,
        event_name: "IdleWindowServiceTicks",
        payload: bytes_of(&abi::klog2::KlogAppEffectEdge {
            line_seq: 2000,
            effect_code: 4,
            status_code: 0,
            target_entity_id: 7,
            flags: 0,
        }),
        ..summary.clone()
    };
    let decoded = decode_event_value(&service);
    assert_eq!(decoded["payload_schema"], "idle_window_service_ticks.v1");
    assert_eq!(decoded["pid"], 4);
    assert_eq!(decoded["absent"], false);
    assert_eq!(decoded["total_ticks_delta"], 7);
    let work = ParsedEvent {
        event_id: KlogEventId::IdleWindowShellWork as u32,
        event_name: "IdleWindowShellWork",
        entity_id: 40,
        correlation_id: 80,
        payload: bytes_of(&abi::klog2::KlogAppEffectEdge {
            line_seq: 2000,
            effect_code: 1800,
            status_code: 3,
            target_entity_id: 9,
            flags: 0b1_0101,
        }),
        ..summary.clone()
    };
    let decoded = decode_event_value(&work);
    assert_eq!(decoded["payload_schema"], "idle_window_shell_work.v1");
    assert_eq!(decoded["registered_wait_ms"], 1800);
    assert_eq!(decoded["presents"], 3);
    assert_eq!(decoded["draw_calls"], 9);
    assert_eq!(decoded["compositor_dirty"], true);
    assert_eq!(decoded["render_pending"], false);
    assert_eq!(decoded["wayland_listener_ready"], true);
    assert_eq!(decoded["wayland_runtime_active"], false);
    assert_eq!(decoded["surfv2_active"], true);
    assert_eq!(decoded["deadline_waits"], 40);
    assert_eq!(decoded["deadline_ms_sum"], 80);
    let site = ParsedEvent {
        event_id: KlogEventId::IdleWindowSite as u32,
        event_name: "IdleWindowSite",
        entity_id: 2,
        correlation_id: 0,
        payload: bytes_of(&abi::klog2::KlogAppEffectEdge {
            line_seq: 2000,
            effect_code: 1,
            status_code: 140,
            target_entity_id: 0xdead_beef,
            flags: 666,
        }),
        ..summary.clone()
    };
    let decoded = decode_event_value(&site);
    assert_eq!(decoded["payload_schema"], "idle_window_site.v1");
    assert_eq!(decoded["kind"], "draw_all");
    assert_eq!(decoded["calls"], 140);
    assert_eq!(decoded["site_key_fnv1a32"], 0xdead_beef_u32);
    assert_eq!(decoded["line"], 666);
    assert_eq!(decoded["slot"], 2);
    assert_eq!(
        abi::klog2::overflow_policy_of(KlogEventId::IdleWindowShellWork as u32),
        abi::klog2::OverflowPolicy::LosslessOrInvalidate
    );
    assert_eq!(
        abi::klog2::overflow_policy_of(KlogEventId::IdleWindowObserved as u32),
        abi::klog2::OverflowPolicy::LosslessOrInvalidate
    );
}

#[test]
fn decodes_artifact_stream_payload_details() {
    let descriptor = ParsedEvent {
        file: "events.klog".to_string(),
        offset: 64,
        producer_id: ActorId::DiagnosticsOS as u32,
        chunk_seq: 0,
        event_id: KlogEventId::ArtifactStreamOpened as u32,
        event_name: "ArtifactStreamOpened",
        actor_id: ActorId::DiagnosticsOS as u32,
        actor_name: "diagnosticsos",
        entity_id: 1,
        header_version: 2,
        correlation_id: 1,
        correlation_id_hi: 0,
        correlation_id_lo: 1,
        timestamp_delta: 0,
        monotonic_counter_delta: 0,
        event_class: "proof".to_string(),
        aux: 0,
        payload_len: core::mem::size_of::<ArtifactStreamDescriptorV1>() as u16,
        payload_version: 1,
        payload: bytes_of(&ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: 2,
            stream_id: TraceId128::from_bytes([0x11; 16]),
            producer_id: ActorId::DiagnosticsOS as u32,
            producer_kind: KlogProducerKind::DiagnosticsOS as u16,
            chunk_size: 4096,
            ring_base_res_id: 10,
            ring_len: 8192,
            doorbell_res_id: 11,
            ack_doorbell_res_id: 12,
            chunk_seq_start: 13,
            max_inflight_chunks: 4,
            max_fragment_bytes: 1024,
            xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_reserved: 0,
            xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            descriptor_digest: Digest256::from_bytes([0x22; 32]),
        }),
    };
    let decoded = decode_event_value(&descriptor);
    assert_eq!(decoded["payload_schema"], "artifact_stream_descriptor.v1");
    assert_eq!(decoded["stream_id"], hex_lower(&[0x11; 16]));
    assert_eq!(decoded["descriptor_digest"], hex_lower(&[0x22; 32]));
    assert_eq!(decoded["ack_doorbell_res_id"], 12);
    assert_eq!(
        decoded["xchan2_lane"],
        XChan2LaneId::ArtifactStream.as_raw()
    );
    assert_eq!(
        decoded["xchan2_ring_magic"],
        KLOG2_ARTIFACT_STREAM_RING_MAGIC
    );
    assert_eq!(
        decoded["xchan2_ring_version"],
        KLOG2_ARTIFACT_STREAM_RING_VERSION_V1
    );

    let frame = ParsedEvent {
        event_id: KlogEventId::ArtifactChunkPublished as u32,
        event_name: "ArtifactChunkPublished",
        payload_len: core::mem::size_of::<ArtifactChunkFrameV1>() as u16,
        payload: bytes_of(&ArtifactChunkFrameV1 {
            stream_id: TraceId128::from_bytes([0x33; 16]),
            producer_id: ActorId::DiagnosticsOS as u32,
            chunk_seq: 21,
            offset: 128,
            len: 256,
            total_len: 1024,
            flags: 3,
            event_seq_first: 30,
            event_seq_last: 40,
            payload_digest: Digest256::from_bytes([0x44; 32]),
        }),
        ..descriptor.clone()
    };
    let decoded = decode_event_value(&frame);
    assert_eq!(decoded["payload_schema"], "artifact_chunk_frame.v1");
    assert_eq!(decoded["chunk_seq"], 21);
    assert_eq!(decoded["event_seq_last"], 40);
    assert_eq!(decoded["payload_digest"], hex_lower(&[0x44; 32]));

    let ack = ParsedEvent {
        event_id: KlogEventId::ArtifactAckRejected as u32,
        event_name: "ArtifactAckRejected",
        payload_len: core::mem::size_of::<ArtifactAckV1>() as u16,
        payload: bytes_of(&ArtifactAckV1 {
            stream_id: TraceId128::from_bytes([0x55; 16]),
            producer_id: ActorId::DiagnosticsOS as u32,
            chunk_seq: 34,
            committed_offset: 512,
            payload_digest: Digest256::from_bytes([0x66; 32]),
            host_commit_seq: 99,
        }),
        ..descriptor.clone()
    };
    let decoded = decode_event_value(&ack);
    assert_eq!(decoded["payload_schema"], "artifact_ack.v1");
    assert_eq!(decoded["chunk_seq"], 34);
    assert_eq!(decoded["committed_offset"], 512);
    assert_eq!(decoded["host_commit_seq"], 99);
}

#[test]
fn decodes_guest_command_proof_payloads_losslessly() {
    let run_id = TraceId128::from_bytes([0x11; 16]);
    let source_generation = Digest256::from_bytes([0x22; 32]);
    let challenge_digest = Digest256::from_bytes([0x33; 32]);
    let command_digest = Digest256::from_bytes([0x44; 32]);
    let image_digest = Digest256::from_bytes([0x55; 32]);
    let workspace_digest = Digest256::from_bytes([0x66; 32]);
    let output_digest = Digest256::from_bytes([0x77; 32]);
    let receipt_digest = Digest256::from_bytes([0x88; 32]);

    let planned = guest_command_event(
        KlogEventId::GuestCommandPlanned,
        bytes_of(&KlogGuestCommandPlannedV1 {
            run_id,
            source_generation,
            challenge_digest,
            command_digest,
            image_digest,
            workspace_digest,
            command_seq: 1,
            command_kind: GUEST_COMMAND_KIND_VERSION,
            argv_count: 2,
            flags: GUEST_COMMAND_FLAG_OFFICIAL_IMAGE | GUEST_COMMAND_FLAG_WORKSPACE_BOUND,
        }),
    );
    let decoded = decode_event_value(&planned);
    assert_eq!(decoded["payload_schema"], "guest_command_planned.v1");
    assert_eq!(decoded["run_id"], hex_lower(&[0x11; 16]));
    assert_eq!(decoded["source_generation"], sha256_hex(&[0x22; 32]));
    assert_eq!(decoded["challenge_digest"], sha256_hex(&[0x33; 32]));
    assert_eq!(decoded["command_digest"], sha256_hex(&[0x44; 32]));
    assert_eq!(decoded["image_digest"], sha256_hex(&[0x55; 32]));
    assert_eq!(decoded["workspace_digest"], sha256_hex(&[0x66; 32]));
    assert_eq!(decoded["command_seq"], 1);
    assert_eq!(decoded["command_kind"], GUEST_COMMAND_KIND_VERSION);
    assert_eq!(decoded["command_kind_name"], "version");
    assert_eq!(decoded["argv_count"], 2);
    assert_eq!(
        guest_command_kind_name(GUEST_COMMAND_KIND_BACKEND_EXEC),
        "backend_exec"
    );
    assert_eq!(
        decoded["flags"],
        GUEST_COMMAND_FLAG_OFFICIAL_IMAGE | GUEST_COMMAND_FLAG_WORKSPACE_BOUND
    );

    let spawned = guest_command_event(
        KlogEventId::GuestCommandSpawned,
        bytes_of(&KlogGuestCommandSpawnedV1 {
            run_id,
            source_generation,
            challenge_digest,
            command_digest,
            image_digest,
            command_seq: 2,
            spawn_trace_id: 0x1234,
            spawn_req_seq: 0x5678,
            pid: 99,
            stdout_sink_id: 7,
            stdout_sink_owner_pid: 2,
            stdout_sink_generation: 11,
            flags: GUEST_COMMAND_FLAG_COMBINED_STDOUT_STDERR
                | GUEST_COMMAND_FLAG_STRICT_STDOUT_SINK_CAPABILITY,
            reserved: 0xaabb_ccdd,
        }),
    );
    let decoded = decode_event_value(&spawned);
    assert_eq!(decoded["payload_schema"], "guest_command_spawned.v1");
    assert_eq!(decoded["command_seq"], 2);
    assert_eq!(decoded["spawn_trace_id"], 0x1234);
    assert_eq!(decoded["spawn_req_seq"], 0x5678);
    assert_eq!(decoded["pid"], 99);
    assert_eq!(decoded["stdout_sink_id"], 7);
    assert_eq!(decoded["stdout_sink_owner_pid"], 2);
    assert_eq!(decoded["stdout_sink_generation"], 11);
    assert_eq!(
        decoded["flags"],
        GUEST_COMMAND_FLAG_COMBINED_STDOUT_STDERR
            | GUEST_COMMAND_FLAG_STRICT_STDOUT_SINK_CAPABILITY
    );
    assert_eq!(decoded["reserved"], 0xaabb_ccddu32);

    let data = b"codex 1.2.3\n";
    let mut output_chunk = KlogGuestCommandOutputChunkV1 {
        run_id,
        source_generation,
        challenge_digest,
        command_digest,
        command_seq: 2,
        chunk_seq: 3,
        stream_offset: 512,
        data_digest: Digest256::from_bytes([0x99; 32]),
        cumulative_digest: Digest256::from_bytes([0xaa; 32]),
        data_len: data.len() as u16,
        flags: 0x1234,
        reserved: 0x5566_7788,
        ..KlogGuestCommandOutputChunkV1::default()
    };
    output_chunk.data[..data.len()].copy_from_slice(data);
    let output = guest_command_event(
        KlogEventId::GuestCommandOutputChunk,
        bytes_of(&output_chunk),
    );
    let decoded = decode_event_value(&output);
    assert_eq!(decoded["payload_schema"], "guest_command_output_chunk.v1");
    assert_eq!(decoded["chunk_seq"], 3);
    assert_eq!(decoded["stream_offset"], 512);
    assert_eq!(decoded["data_digest"], sha256_hex(&[0x99; 32]));
    assert_eq!(decoded["cumulative_digest"], sha256_hex(&[0xaa; 32]));
    assert_eq!(decoded["data_len"], data.len());
    assert_eq!(decoded["data_len_valid"], true);
    assert_eq!(decoded["flags"], 0x1234);
    assert_eq!(decoded["reserved"], 0x5566_7788u32);
    assert_eq!(decoded["data_hex"], hex_lower(data));
    assert_eq!(decoded["raw_data_hex"].as_str().unwrap().len(), 512);

    let completed = guest_command_event(
        KlogEventId::GuestCommandCompleted,
        bytes_of(&KlogGuestCommandCompletedV1 {
            run_id,
            source_generation,
            challenge_digest,
            command_digest,
            image_digest,
            output_digest,
            receipt_digest,
            command_seq: 2,
            spawn_trace_id: 0x1234,
            spawn_req_seq: 0x5678,
            output_bytes: 524,
            pid: 99,
            exit_status: -7,
            output_chunks: 3,
            sink_dropped: 4,
            flags: GUEST_COMMAND_FLAG_VERSION_PRECEDED
                | GUEST_COMMAND_FLAG_OUTPUT_COMPLETE
                | GUEST_COMMAND_FLAG_OUTPUT_LOSS_FREE,
            reserved: 0xdead_beef,
        }),
    );
    let decoded = decode_event_value(&completed);
    assert_eq!(decoded["payload_schema"], "guest_command_completed.v1");
    assert_eq!(decoded["output_digest"], sha256_hex(&[0x77; 32]));
    assert_eq!(decoded["receipt_digest"], sha256_hex(&[0x88; 32]));
    assert_eq!(decoded["output_bytes"], 524);
    assert_eq!(decoded["exit_status"], -7);
    assert_eq!(decoded["output_chunks"], 3);
    assert_eq!(decoded["sink_dropped"], 4);
    assert_eq!(decoded["reserved"], 0xdead_beefu32);

    let invalidated = guest_command_event(
        KlogEventId::GuestCommandInvalidated,
        bytes_of(&KlogGuestCommandInvalidatedV1 {
            run_id,
            source_generation,
            challenge_digest,
            command_digest,
            output_digest,
            command_seq: 2,
            spawn_trace_id: 0x1234,
            output_bytes: 512,
            pid: 99,
            reason_code: ReasonCode::GuestCommandOutputLoss as u32,
            sink_dropped: 4,
            flags: 0x10,
        }),
    );
    let decoded = decode_event_value(&invalidated);
    assert_eq!(decoded["payload_schema"], "guest_command_invalidated.v1");
    assert_eq!(
        decoded["reason_code"],
        ReasonCode::GuestCommandOutputLoss as u32
    );
    assert_eq!(decoded["reason"], "GUEST_COMMAND_OUTPUT_LOSS");
    assert_eq!(decoded["output_bytes"], 512);
    assert_eq!(decoded["sink_dropped"], 4);
}

#[test]
fn guest_command_decoder_rejects_malformed_payloads_without_panicking() {
    for (event_id, required_len) in [
        (
            KlogEventId::GuestCommandPlanned,
            core::mem::size_of::<KlogGuestCommandPlannedV1>(),
        ),
        (
            KlogEventId::GuestCommandSpawned,
            core::mem::size_of::<KlogGuestCommandSpawnedV1>(),
        ),
        (
            KlogEventId::GuestCommandOutputChunk,
            core::mem::size_of::<KlogGuestCommandOutputChunkV1>(),
        ),
        (
            KlogEventId::GuestCommandCompleted,
            core::mem::size_of::<KlogGuestCommandCompletedV1>(),
        ),
        (
            KlogEventId::GuestCommandInvalidated,
            core::mem::size_of::<KlogGuestCommandInvalidatedV1>(),
        ),
        (
            KlogEventId::GuestCommandLinuxCompatProvenance,
            core::mem::size_of::<KlogGuestCommandLinuxCompatProvenanceV1>(),
        ),
    ] {
        for malformed_len in [required_len - 1, required_len + 1] {
            let event = guest_command_event(event_id, vec![0; malformed_len]);
            let decoded = decode_event_value(&event);
            assert_eq!(decoded.get("payload_schema"), None, "{event_id:?}");
            assert_eq!(
                decoded["payload_len"],
                u64::from(malformed_len as u16),
                "{event_id:?}"
            );
        }
    }

    let mut wrong_version = guest_command_event(
        KlogEventId::GuestCommandPlanned,
        vec![0; core::mem::size_of::<KlogGuestCommandPlannedV1>()],
    );
    wrong_version.payload_version = 2;
    let decoded = decode_event_value(&wrong_version);
    assert_eq!(decoded.get("payload_schema"), None);
    assert_eq!(decoded["payload_version"], 2);

    let mut invalid_data_len = KlogGuestCommandOutputChunkV1::default();
    invalid_data_len.data_len = 257;
    let event = guest_command_event(
        KlogEventId::GuestCommandOutputChunk,
        bytes_of(&invalid_data_len),
    );
    let decoded = decode_event_value(&event);
    assert_eq!(decoded["data_len"], 257);
    assert_eq!(decoded["data_len_valid"], false);
    assert_eq!(decoded["data_hex"].as_str().unwrap().len(), 512);
    assert_eq!(decoded["raw_data_hex"].as_str().unwrap().len(), 512);
}

#[test]
fn artifact_stream_report_passes_digest_acked_completed_stream() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-pass.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["schema"], "kagiroi.klog2.artifact_stream_report.v1");
    assert_eq!(report["source"], "xchan2.artifact_stream");
    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["acceptance_eligible"], true);
    assert_eq!(report["primary_reason"], "not_applicable");
    assert_eq!(report["stream_count"], 1);
    assert_eq!(report["chunks_received"], 1);
    assert_eq!(report["chunks_missing"], 0);
    assert_eq!(report["duplicates"], 0);
    assert_eq!(report["digest_mismatches"], 0);
    assert_eq!(report["sequence_gaps"], 0);
    assert_eq!(report["host_acks_sent"], 1);
    assert_eq!(report["complete"], true);
    assert_eq!(report["missing_ack_count"], 0);
    assert_eq!(report["streams"][0]["chunks_published"], 1);
    assert_eq!(report["streams"][0]["chunks_acked"], 1);
    assert_eq!(report["streams"][0]["chunks_received"], 1);
    assert_eq!(report["streams"][0]["host_acks_sent"], 1);
    assert_eq!(report["streams"][0]["complete"], true);
    assert_eq!(report["streams"][0]["completed"], true);
}

#[test]
fn duplicate_frame_same_digest_is_idempotent() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-duplicate-same-digest.klog");
    let frame = default_artifact_frame();
    write_artifact_stream_trace_with_frames(
        &path,
        &[frame, frame],
        default_artifact_ack(),
        KlogEventId::ArtifactChunkAcked,
        true,
    );

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["acceptance_eligible"], true);
    assert_eq!(report["duplicates"], 1);
    assert_eq!(report["digest_mismatches"], 0);
    assert_eq!(report["chunks_received"], 1);
}

#[test]
fn artifact_frame_rejects_offset_len_overflow() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-frame-overflow.klog");
    let mut frame = default_artifact_frame();
    frame.offset = u32::MAX;
    frame.len = 2;
    write_artifact_stream_trace_with_frames(
        &path,
        &[frame],
        default_artifact_ack(),
        KlogEventId::ArtifactChunkAcked,
        true,
    );

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_FRAME_BOUNDS_INVALID");
    assert_eq!(report["frame_bounds_invalid_count"], 1);
}

#[test]
fn ack_wrong_stream_id_rejected() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-wrong-stream-ack.klog");
    let frame = default_artifact_frame();
    let mut ack = default_artifact_ack();
    ack.stream_id = TraceId128::from_bytes([0x99; 16]);
    write_artifact_stream_trace_with_frames(
        &path,
        &[frame],
        ack,
        KlogEventId::ArtifactAckRejected,
        false,
    );

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_ACK_REJECTED");
    assert_eq!(report["ack_rejected_count"], 1);
}

#[test]
fn artifact_stream_report_rejects_completed_stream_without_chunks() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-completed-without-chunk.klog");
    write_artifact_completed_without_chunk_trace(&path);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_CHUNK_MISSING");
    assert_eq!(report["chunks_received"], 0);
    assert_eq!(report["complete"], false);
}

#[test]
fn artifact_stream_report_rejects_descriptor_identity_mismatch() {
    let dir = tempdir().expect("tempdir");
    let path = dir
        .path()
        .join("artifact-descriptor-identity-mismatch.klog");
    let descriptor = digest_bound_artifact_descriptor(XChan2LaneId::ProcIpc.as_raw(), 0x5052_4f43);
    write_artifact_descriptor_trace(&path, descriptor);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        report["primary_reason"],
        "ARTIFACT_DESCRIPTOR_IDENTITY_MISMATCH"
    );
    assert_eq!(report["descriptor_identity_mismatch_count"], 2);
}

#[test]
fn artifact_descriptor_digest_rejects_tampered_ring_magic() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-descriptor-tampered-magic.klog");
    let descriptor =
        digest_bound_artifact_descriptor(XChan2LaneId::ArtifactStream.as_raw(), 0xdead_beef);
    write_artifact_descriptor_trace(&path, descriptor);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        report["primary_reason"],
        "ARTIFACT_DESCRIPTOR_IDENTITY_MISMATCH"
    );
    assert_eq!(report["descriptor_identity_mismatch_count"], 2);
}

#[test]
fn artifact_descriptor_digest_rejects_wrong_lane() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-descriptor-wrong-lane.klog");
    let descriptor = digest_bound_artifact_descriptor(
        XChan2LaneId::ProcIpc.as_raw(),
        KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    );
    write_artifact_descriptor_trace(&path, descriptor);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        report["primary_reason"],
        "ARTIFACT_DESCRIPTOR_IDENTITY_MISMATCH"
    );
    assert_eq!(report["descriptor_identity_mismatch_count"], 2);
}

#[test]
fn artifact_stream_report_rejects_descriptor_digest_mismatch() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-descriptor-digest-mismatch.klog");
    let mut descriptor = digest_bound_artifact_descriptor(
        XChan2LaneId::ArtifactStream.as_raw(),
        KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    );
    descriptor.descriptor_digest = Digest256::from_bytes([0xee; 32]);
    write_artifact_descriptor_trace(&path, descriptor);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        report["primary_reason"],
        "ARTIFACT_DESCRIPTOR_DIGEST_MISMATCH"
    );
    assert_eq!(report["descriptor_digest_mismatch_count"], 2);
}

#[test]
fn artifact_stream_report_rejects_wrong_digest_ack() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-digest-mismatch.klog");
    write_artifact_stream_trace(&path, [0xff; 32], false);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_DIGEST_MISMATCH");
    assert_eq!(report["digest_mismatch_count"], 1);
    assert_eq!(report["digest_mismatches"], 1);
    assert_eq!(report["complete"], false);
}

#[test]
fn ack_wrong_payload_digest_rejected() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-wrong-payload-digest.klog");
    write_artifact_stream_trace(&path, [0xff; 32], false);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_DIGEST_MISMATCH");
    assert_eq!(report["digest_mismatch_count"], 1);
}

#[test]
fn artifact_stream_report_rejects_duplicate_frame_different_digest() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-duplicate-digest-conflict.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    let frame_index = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactChunkPublished as u32)
        .expect("chunk published");
    let mut duplicate = trace.events[frame_index].clone();
    duplicate.payload[64..96].copy_from_slice(&[0x44; 32]);
    trace.events.insert(frame_index + 1, duplicate);

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_DIGEST_MISMATCH");
    assert_eq!(report["duplicate_chunk_count"], 1);
    assert_eq!(report["digest_mismatch_count"], 1);
}

#[test]
fn artifact_stream_report_rejects_missing_chunk_sequence() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-sequence-gap.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    let frame_index = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactChunkPublished as u32)
        .expect("chunk published");
    let ack_index = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactChunkAcked as u32)
        .expect("chunk acked");
    let mut gap_frame = trace.events[frame_index].clone();
    write_u64_le_at(&mut gap_frame.payload, 24, 9);
    let mut gap_ack = trace.events[ack_index].clone();
    write_u64_le_at(&mut gap_ack.payload, 24, 9);
    trace.events.insert(ack_index, gap_frame);
    trace.events.insert(ack_index + 1, gap_ack);

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_SEQUENCE_GAP");
    assert_eq!(report["sequence_gap_count"], 1);
}

#[test]
fn artifact_stream_report_rejects_regressing_ack_offset() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-regressing-ack-offset.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    let ack_index = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactChunkAcked as u32)
        .expect("chunk acked");
    write_u32_le_at(&mut trace.events[ack_index].payload, 32, 63);

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "ARTIFACT_ACK_REGRESSING_OFFSET");
    assert_eq!(report["ack_regressing_offset_count"], 1);
}

#[test]
fn artifact_stream_report_rejects_network_transport_loss() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-network-loss.klog");
    write_artifact_stream_trace(&path, [0x82; 32], true);

    let trace = parse_trace(&path).expect("parse");
    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "NETWORK_TRANSPORT_LOSS_OBSERVED");
    assert_eq!(report["network_transport_loss_count"], 1);
    assert_eq!(report["network_transport_loss_overlap_count"], 1);
    assert_eq!(report["network_transport_loss_total_count"], 1);
    assert_eq!(report["network_transport_loss_outside_stream_count"], 0);
    assert_eq!(
        report["network_transport_loss_events"][0]["overlaps_artifact_stream"],
        true
    );
}

#[test]
fn artifact_stream_report_does_not_invalidate_for_loss_before_stream() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-network-loss-before-stream.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    let insert_at = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactStreamOpened as u32)
        .expect("opened event");
    trace.events.insert(
        insert_at,
        network_transport_loss_parsed_event(KlogEventId::NetworkSocketRxQueueOverflow, 1),
    );

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["acceptance_eligible"], true);
    assert_eq!(report["primary_reason"], "not_applicable");
    assert_eq!(report["network_transport_loss_count"], 0);
    assert_eq!(report["network_transport_loss_overlap_count"], 0);
    assert_eq!(report["network_transport_loss_total_count"], 1);
    assert_eq!(report["network_transport_loss_outside_stream_count"], 1);
    assert_eq!(
        report["network_transport_loss_events"][0]["overlaps_artifact_stream"],
        false
    );
}

#[test]
fn artifact_stream_report_does_not_invalidate_for_loss_after_completed_stream() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-network-loss-after-complete.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    trace.events.push(network_transport_loss_parsed_event(
        KlogEventId::NetworkTransportLossObserved,
        10,
    ));

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["acceptance_eligible"], true);
    assert_eq!(report["primary_reason"], "not_applicable");
    assert_eq!(report["network_transport_loss_count"], 0);
    assert_eq!(report["network_transport_loss_overlap_count"], 0);
    assert_eq!(report["network_transport_loss_total_count"], 1);
    assert_eq!(report["network_transport_loss_outside_stream_count"], 1);
    assert_eq!(
        report["network_transport_loss_events"][0]["overlaps_artifact_stream"],
        false
    );
}

#[test]
fn artifact_stream_report_rejects_network_socket_rxq_overflow() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("artifact-network-rxq-overflow.klog");
    write_artifact_stream_trace(&path, [0x82; 32], false);
    let mut trace = parse_trace(&path).expect("parse");
    let loss_event = ParsedEvent {
        file: "events.klog".to_string(),
        offset: 64,
        producer_id: ActorId::NetworkOS as u32,
        chunk_seq: 0,
        event_id: KlogEventId::NetworkSocketRxQueueOverflow as u32,
        event_name: "NetworkSocketRxQueueOverflow",
        actor_id: ActorId::NetworkOS as u32,
        actor_name: "networkos",
        entity_id: 2,
        header_version: 2,
        correlation_id: 7,
        correlation_id_hi: 0,
        correlation_id_lo: 7,
        timestamp_delta: 0,
        monotonic_counter_delta: 0,
        event_class: "proof".to_string(),
        aux: 0,
        payload_len: core::mem::size_of::<KlogNetworkSocketLossV1>() as u16,
        payload_version: 1,
        payload: bytes_of(&KlogNetworkSocketLossV1 {
            service_id: ActorId::NetworkOS as u32,
            sock_id: 3,
            local_port: 11000,
            queue_kind: 1,
            queue_depth: 32,
            queue_capacity: 32,
            dropped_datagrams: 1,
            dropped_bytes: 512,
            first_drop_seq: 10,
            last_drop_seq: 10,
            reason: 1,
        }),
    };
    let insert_at = trace
        .events
        .iter()
        .position(|event| event.event_id == KlogEventId::ArtifactChunkAcked as u32)
        .expect("acked event");
    trace.events.insert(insert_at, loss_event);

    let report = build_artifact_stream_report(&trace);

    assert_eq!(report["verdict"], "invalid");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["primary_reason"], "NETWORK_TRANSPORT_LOSS_OBSERVED");
    assert_eq!(report["network_transport_loss_count"], 1);
    assert_eq!(report["network_transport_loss_total_count"], 1);
}

#[test]
fn decodes_presentable_surface_scheduler_decision_payload() {
    let event = ParsedEvent {
        file: "events.klog".to_string(),
        offset: 64,
        producer_id: 0,
        chunk_seq: 0,
        event_id: KlogEventId::WriterCandidateSelected as u32,
        event_name: "WriterCandidateSelected",
        actor_id: ActorId::DisplayOS as u32,
        actor_name: "displayos",
        entity_id: 4106,
        header_version: 2,
        correlation_id: 77,
        correlation_id_hi: 0,
        correlation_id_lo: 77,
        timestamp_delta: 0,
        monotonic_counter_delta: 0,
        event_class: "proof".to_string(),
        aux: 4106,
        payload_len: core::mem::size_of::<KlogPresentableSurfaceSchedulerDecision>() as u16,
        payload_version: 2,
        payload: bytes_of(&KlogPresentableSurfaceSchedulerDecision {
            session_id: 77,
            wayland_endpoint_id: 0,
            client_tag: 7,
            target_pid: 4102,
            selected_tid: 4106,
            progress_target_pid: 4106,
            lane_state: 11,
            reason: 2,
            flags: 0,
        }),
    };

    let decoded = decode_event_value(&event);

    assert_eq!(
        decoded["payload_schema"],
        "presentable_surface_scheduler_decision.v1"
    );
    assert_eq!(decoded["wayland_endpoint_id"], 0);
    assert_eq!(decoded["target_pid"], 4102);
    assert_eq!(decoded["selected_tid"], 4106);
    assert_eq!(decoded["progress_target_pid"], 4106);
    assert_eq!(decoded["lane_state"], 11);
    assert_eq!(decoded["reason"], 2);
}

#[test]
fn query_predicate_matches_event_name() {
    let predicate = parse_predicates("event=WindowReady && entity=surface:12").expect("parse");
    let event = ParsedEvent {
        file: "events.klog".to_string(),
        offset: 64,
        producer_id: 0,
        chunk_seq: 0,
        event_id: KlogEventId::WindowReady as u32,
        event_name: "WindowReady",
        actor_id: ActorId::DisplayOS as u32,
        actor_name: "displayos",
        entity_id: 12,
        header_version: 1,
        correlation_id: 99,
        correlation_id_hi: 0,
        correlation_id_lo: 99,
        timestamp_delta: 0,
        monotonic_counter_delta: 0,
        event_class: "proof".to_string(),
        aux: 0,
        payload_len: 0,
        payload_version: 1,
        payload: Vec::new(),
    };
    assert!(predicate.iter().all(|p| p.matches(&event)));
}

#[test]
fn presentable_surface_klog2_audit_rejects_legacy_window_ready_event() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("events.klog");
    write_test_trace(
        &path,
        &strict_presentable_surface_trace_events(Some(KlogEventId::WindowReady)),
    );

    let report = audit_gate_report(&path, Klog2AuditGate::PresentableSurface).expect("audit");
    assert_eq!(report.gate, "wayland.presentable_surface.v1");
    assert_eq!(report.verdict, "fail");
    assert_eq!(report.missing_edges, vec!["PresentableSurfaceReady"]);
    assert_eq!(
        report.primary_blocker,
        "PRESENTABLE_SURFACE_COMMIT_AFTER_ACK_NO_PRESENTABLE_SURFACE_READY"
    );
}

#[test]
fn presentable_surface_klog2_audit_passes_with_presentable_surface_ready() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("events.klog");
    write_test_trace(
        &path,
        &strict_presentable_surface_trace_events(Some(KlogEventId::PresentableSurfaceReady)),
    );

    let report = audit_gate_report(&path, Klog2AuditGate::PresentableSurface).expect("audit");
    assert_eq!(report.gate, "wayland.presentable_surface.v1");
    assert_eq!(report.verdict, "pass");
    assert!(report.missing_edges.is_empty());
}

#[test]
fn presentable_surface_klog2_audit_reports_presentable_surface_ready_edge_name() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("events.klog");
    write_test_trace(&path, &strict_presentable_surface_trace_events(None));

    let report = audit_gate_report(&path, Klog2AuditGate::PresentableSurface).expect("audit");
    assert_eq!(report.verdict, "fail");
    assert_eq!(report.missing_edges, vec!["PresentableSurfaceReady"]);
    assert_eq!(
        report.primary_blocker,
        "PRESENTABLE_SURFACE_COMMIT_AFTER_ACK_NO_PRESENTABLE_SURFACE_READY"
    );
}

#[test]
fn portable_runtime_chunk_matches_existing_offline_decoder_and_rejects_tail() {
    for version in [1, 2] {
        let mut buffer = vec![0u8; 4096];
        let mut ring = if version == 1 {
            KlogRing::init(
                &mut buffer,
                ActorId::DisplayOS as u32,
                KlogProducerKind::DisplayOS,
                0,
            )
        } else {
            KlogRing::init_v2(
                &mut buffer,
                ActorId::DisplayOS as u32,
                KlogProducerKind::DisplayOS,
                0,
            )
        }
        .unwrap();
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            37,
            41,
            43,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let committed = ring.committed_bytes().to_vec();
        let portable = parse_single_runtime_chunk_events(&committed).unwrap();
        let mut offline = ParsedTrace {
            input_files: Vec::new(),
            chunks: Vec::new(),
            events: Vec::new(),
            errors: Vec::new(),
        };
        parse_file_chunks(
            Path::new("initial-export-runtime-chunk"),
            &committed,
            &mut offline,
        );
        assert!(offline.errors.is_empty());
        assert_eq!(
            serde_json::to_value(&portable).unwrap(),
            serde_json::to_value(&offline.events).unwrap()
        );
        for length in [0, 1, 63, committed.len() - 1] {
            assert!(parse_single_runtime_chunk_events(&committed[..length]).is_err());
        }
        let mut tail = committed.clone();
        tail.extend_from_slice(&[0; 8]);
        assert!(parse_single_runtime_chunk_events(&tail).is_err());
        let tail_len = tail.len() as u32;
        tail[36..40].copy_from_slice(&tail_len.to_le_bytes());
        assert!(parse_single_runtime_chunk_events(&tail).is_err());
    }
}
