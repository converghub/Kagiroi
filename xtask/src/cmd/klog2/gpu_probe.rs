//! Decoder for the diagnostic GPF1 CPU-close record emitted by DisplayOS.
use super::*;
use libos_common::virtio::gpu_probe::{control::ReadyV1, stage::ClosedObservationV1};
#[derive(Clone, Debug)]
pub(crate) struct Observation {
    pub(crate) pid: u32,
    pub(crate) trace: u64,
    pub(crate) seq: u64,
    pub(crate) image: Digest256,
    pub(crate) controls: [(u64, u64); 2],
    pub(crate) ready: ReadyV1,
    pub(crate) closed: ClosedObservationV1,
}
fn decode(bytes: &[u8]) -> Result<Observation> {
    anyhow::ensure!(
        bytes.len() == 320
            && bytes[..4] == 0x3146_5047u32.to_le_bytes()
            && bytes[4..8] == [1, 0, 64, 1]
            && bytes[8..12] == 7u32.to_le_bytes()
            && bytes[96..128].iter().all(|b| *b == 0),
        "GPU_PROBE_GPF1_SHAPE_INVALID"
    );
    let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
    let value = Observation {
        pid: u32::from_le_bytes(bytes[12..16].try_into()?),
        trace: u64_at(16),
        seq: u64_at(24),
        image: Digest256(bytes[32..64].try_into()?),
        controls: [(u64_at(64), u64_at(72)), (u64_at(80), u64_at(88))],
        ready: ReadyV1::decode(&bytes[128..256]).context("GPU_PROBE_READY_INVALID")?,
        closed: ClosedObservationV1::decode(&bytes[256..]).context("GPU_PROBE_CLOSED_INVALID")?,
    };
    anyhow::ensure!(
        abi::proc::is_dynamic_pid_v1(value.pid)
            && value.seq != 0
            && !value.image.is_zero()
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(value.trace)
            && value.controls.iter().all(|(trace, _)| {
                abi::spawn::spawn_trace_requires_stdout_sink_binding(*trace)
                    && *trace != value.trace
            })
            && value.controls[0].0 != value.controls[1].0
            && value.seq < value.controls[0].1
            && value.controls[0].1 < value.controls[1].1
            && value.ready.pid == value.pid
            && value.closed.pid == value.pid
            && value.closed.spawn_trace == value.trace
            && value.closed.spawn_seq == value.seq
            && value.ready.projection_generation == value.closed.projection_generation,
        "GPU_PROBE_GPF1_CORRELATION_INVALID"
    );
    Ok(value)
}
pub(crate) fn from_event(event: &ParsedEvent) -> Result<Observation> {
    let value = decode(&event.payload)?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuProbeCpuClosedObserved as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.payload_len == 320
            && event.entity_id == value.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.trace
            && event.aux == value.seq,
        "GPU_PROBE_GPF1_ENVELOPE_INVALID"
    );
    Ok(value)
}
pub(crate) fn mapped_completion_from_event(
    event: &ParsedEvent,
) -> Result<libos_common::virtio::gpu_probe::completion::CompletionV1> {
    let value = libos_common::virtio::gpu_probe::completion::CompletionV1::decode(&event.payload)
        .context("GPU_MAPPED_COMPLETION_INVALID")?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuMappedCommandCompleted as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.entity_id == value.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.trace
            && event.aux == value.seq,
        "GPU_MAPPED_COMPLETION_ENVELOPE_INVALID"
    );
    Ok(value)
}

pub(crate) fn scanout_from_event(
    event: &ParsedEvent,
) -> Result<libos_common::virtio::gpu_probe::scanout::ScanoutV3> {
    let value = libos_common::virtio::gpu_probe::scanout::ScanoutV3::decode(&event.payload)
        .context("GPU_SCANOUT_INVALID")?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuScanoutCompleted as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.entity_id == value.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.trace
            && event.aux == value.seq,
        "GPU_SCANOUT_ENVELOPE_INVALID"
    );
    Ok(value)
}

pub(crate) fn parent_observation_from_event(
    event: &ParsedEvent,
) -> Result<libos_common::virtio::gpu_probe::observation::GpuObservationV3> {
    use libos_common::virtio::gpu_probe::observation::GpuObservationV3;
    let v =
        GpuObservationV3::decode(&event.payload).context("GPU_PARENT_OBSERVATION_SHAPE_INVALID")?;
    let expected = match v {
        GpuObservationV3::FaultObserved(_) => KlogEventId::GpuFaultObserved,
        GpuObservationV3::IsolationClosed(_) => KlogEventId::GpuIsolationClosed,
        GpuObservationV3::Failure(_) => KlogEventId::GpuFaultDiagnosticFailure,
        _ => anyhow::bail!("GPU_PARENT_OBSERVATION_KIND_INVALID"),
    };
    let a = v.armed();
    anyhow::ensure!(
        event.event_id == expected as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.entity_id == a.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == a.spawn_trace
            && event.aux == a.spawn_seq,
        "GPU_PARENT_OBSERVATION_ENVELOPE_INVALID"
    );
    Ok(v)
}
pub(crate) fn armed_from_event(event: &ParsedEvent) -> Result<abi::gpu_arm::Observation> {
    let value =
        abi::gpu_arm::Observation::decode(&event.payload).context("GPU_ARMED_PAYLOAD_INVALID")?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuProbeArmedObserved as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.payload_len == abi::gpu_arm::BYTE_LEN as u16
            && event.entity_id == value.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.spawn_trace
            && event.aux == value.spawn_seq,
        "GPU_ARMED_ENVELOPE_INVALID"
    );
    Ok(value)
}

pub(crate) fn progress_from_event(event: &ParsedEvent) -> Result<abi::gpu_progress::ProgressV1> {
    let value = abi::gpu_progress::ProgressV1::decode(&event.payload)
        .context("GPU_PROGRESS_SHAPE_INVALID")?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuPrepareProgressObserved as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.entity_id == value.pid
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.trace
            && event.aux == value.request_seq,
        "GPU_PROGRESS_ENVELOPE_INVALID"
    );
    Ok(value)
}
pub(crate) fn progress_json(value: &abi::gpu_progress::ProgressV1) -> serde_json::Value {
    serde_json::json!({"pid":value.pid,"trace":value.trace,"request_seq":value.request_seq,
    "image_digest":hex::encode(value.image),"stage":value.stage,"transition":value.transition,
    "ordinal":value.ordinal,"completed":value.completed,"status":value.status,
    "monotonic_ms":value.monotonic_ms,"sample_seq":value.sample_seq,"loss":value.loss,
    "creator_poll":(value.stage == abi::gpu_progress::CREATOR_POLL).then(||serde_json::json!({
        "counter_scope":"shared_creator_lane_lifetime", "calls":value.ordinal,"eagain":value.completed,
        "counts_are_lower_bounds":value.ordinal==u32::MAX || value.completed==u32::MAX,
        "successful_dequeues":if value.status>=0 && value.ordinal<u32::MAX && value.completed<u32::MAX { Some(value.ordinal-value.completed) } else { None },
        "first_error_errno":if value.status<0 { Some(value.status.unsigned_abs()) } else { None },
        "exact_target_event_taken":if value.status<0 { None } else { Some(value.status>0) },"event_kind":if value.status>0 {Some(value.status)} else {None}
    }))})
}

pub(crate) fn parent_state_from_event(
    event: &ParsedEvent,
) -> Result<abi::gpu_parent_state::ObservationV1> {
    let value = abi::gpu_parent_state::ObservationV1::decode(&event.payload)
        .context("GPU_PARENT_STATE_SHAPE_INVALID")?;
    anyhow::ensure!(
        event.event_id == KlogEventId::GpuProbeParentStateObserved as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.payload_len == 112
            && event.entity_id == 1
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == value.trace
            && event.aux == value.request_seq,
        "GPU_PARENT_STATE_ENVELOPE_INVALID"
    );
    Ok(value)
}
pub(crate) fn parent_state_json(v: &abi::gpu_parent_state::ObservationV1) -> serde_json::Value {
    serde_json::json!({"parent_pid":1,"target_pid":v.target_pid,"trace":v.trace,
        "request_seq":v.request_seq,"image_digest":hex::encode(v.image),"lookup":v.lookup,
        "state":v.state,"current_core":v.current_core,"observed_tick":v.observed_tick,
        "last_run_tick":v.last_run_tick,"total_ticks":v.total_ticks,"tick_fields":"raw_kernel_source",
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}
pub(crate) fn failure_from_event(event: &ParsedEvent) -> Result<serde_json::Value> {
    let b = &event.payload;
    anyhow::ensure!(
        b.len() == 20
            && b[..4] == 0x31585047u32.to_le_bytes()
            && b[4..8] == [1, 0, 20, 0]
            && b[8..12] == 7u32.to_le_bytes(),
        "GPU_FAILURE_SHAPE_INVALID"
    );
    let reason = u32::from_le_bytes(b[12..16].try_into()?);
    let detail = u32::from_le_bytes(b[16..20].try_into()?);
    anyhow::ensure!(
        (1..=10).contains(&reason)
            && event.event_id == KlogEventId::GpuProbeCycleInvalidated as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.payload_len == 20
            && event.correlation_id_hi == 0
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(event.correlation_id_lo)
            && (event.entity_id == 0 || abi::proc::is_dynamic_pid_v1(event.entity_id)),
        "GPU_FAILURE_ENVELOPE_INVALID"
    );
    Ok(
        serde_json::json!({"reason":reason,"detail":detail,"pid":event.entity_id,
        "trace":event.correlation_id_lo,"request_seq":event.aux,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false}),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn gpu_parent_kernel_snapshot_envelope_remains_diagnostic_and_rejects_wrong_binding() {
        use abi::klog2::KlogProducerKind;
        use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRawEventInput, KlogRing};
        let v = abi::gpu_parent_state::ObservationV1 {
            target_pid: 0x1007,
            lookup: abi::gpu_parent_state::FOUND,
            state: 2,
            current_core: -1,
            trace: (1 << 63) | 7,
            request_seq: 7,
            observed_tick: 80,
            last_run_tick: 70,
            total_ticks: 30,
            image: [3; 32],
        };
        let bytes = v.encode();
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut ring = KlogRing::init_v2(
            backing.as_mut_slice(),
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        unsafe {
            ring.emit_raw(KlogRawEventInput {
                event_id: KlogEventId::GpuProbeParentStateObserved as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: 1,
                correlation_id: v.trace,
                aux: v.request_seq,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
            .unwrap();
        }
        let events = parse_single_runtime_chunk_events(ring.committed_bytes()).unwrap();
        assert_eq!(parent_state_from_event(&events[0]).unwrap(), v);
        assert_eq!(parent_state_json(&v)["release_proof"], false);
        for mutation in 0..8 {
            let mut e = events[0].clone();
            match mutation {
                0 => e.entity_id = 2,
                1 => e.producer_id = 0,
                2 => e.actor_id = 0,
                3 => e.event_class = "proof".into(),
                4 => e.aux += 1,
                5 => e.correlation_id_hi = 1,
                6 => e.payload[8] = 0,
                _ => e.payload[104] = 1,
            }
            assert!(parent_state_from_event(&e).is_err());
        }
    }
    #[test]
    fn creator_poll_json_distinguishes_shared_lane_counts_from_exact_target_take() {
        let mut p = abi::gpu_progress::ProgressV1 {
            pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 41,
            trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            request_seq: 7,
            image: [7; 32],
            stage: abi::gpu_progress::CREATOR_POLL,
            transition: abi::gpu_progress::RETURNED,
            ordinal: 10000,
            completed: 9999,
            status: 2,
            monotonic_ms: 1,
            sample_seq: 1,
            loss: 0,
        };
        let value = progress_json(&p);
        assert_eq!(
            value["creator_poll"]["counter_scope"],
            "shared_creator_lane_lifetime"
        );
        assert_eq!(value["creator_poll"]["successful_dequeues"], 1);
        assert_eq!(value["creator_poll"]["exact_target_event_taken"], true);
        assert_eq!(value["creator_poll"]["event_kind"], 2);
        p.status = -1;
        let value = progress_json(&p);
        assert_eq!(value["creator_poll"]["first_error_errno"], 1);
        assert!(value["creator_poll"]["exact_target_event_taken"].is_null());
        assert!(value["creator_poll"]["successful_dequeues"].is_null());
        p.status = 0;
        p.ordinal = u32::MAX;
        let value = progress_json(&p);
        assert_eq!(value["creator_poll"]["counts_are_lower_bounds"], true);
        assert!(value["creator_poll"]["successful_dequeues"].is_null());
    }
    #[test]
    fn gpu_failure_decoder_preserves_cause_and_rejects_unknown_or_non_diagnostic_wire() {
        use abi::klog2::KlogProducerKind;
        use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRawEventInput, KlogRing};
        let mut bytes = [0u8; 20];
        bytes[..4].copy_from_slice(&0x31585047u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[1, 0, 20, 0]);
        bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&9u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&37u32.to_le_bytes());
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut ring = KlogRing::init_v2(
            backing.as_mut_slice(),
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        unsafe {
            ring.emit_raw(KlogRawEventInput {
                event_id: KlogEventId::GpuProbeCycleInvalidated as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: 0,
                correlation_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
                aux: 0,
                payload_ptr: bytes.as_ptr(),
                payload_len: 20,
            })
            .unwrap();
        }
        let events = parse_single_runtime_chunk_events(ring.committed_bytes()).unwrap();
        let event = &events[0];
        let value = failure_from_event(event).unwrap();
        assert_eq!(value["reason"], 9);
        assert_eq!(value["detail"], 37);
        assert_eq!(value["acceptance_eligible"], false);
        for mutation in 0..10 {
            let mut e = event.clone();
            match mutation {
                0 => e.payload[0] ^= 1,
                1 => e.payload[4] = 0,
                2 => e.payload[6] = 24,
                3 => e.payload[8] = 0,
                4 => e.payload[12] = 11,
                5 => e.producer_id = 0,
                6 => e.actor_id = 0,
                7 => e.correlation_id_hi = 1,
                8 => e.event_class = "proof".into(),
                _ => e.payload_len = 24,
            }
            assert!(failure_from_event(&e).is_err(), "mutation {mutation}");
        }
    }
    pub(crate) fn wire() -> [u8; 320] {
        let pid: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 41;
        let trace = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1;
        let mut b = [0; 320];
        b[..4].copy_from_slice(&0x3146_5047u32.to_le_bytes());
        b[4..8].copy_from_slice(&[1, 0, 64, 1]);
        b[8..12].copy_from_slice(&7u32.to_le_bytes());
        b[12..16].copy_from_slice(&pid.to_le_bytes());
        b[32..64].fill(7);
        for (o, v) in [
            (16, trace),
            (24, 4),
            (64, trace + 1),
            (72, 5),
            (80, trace + 2),
            (88, 6),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        let r = ReadyV1 {
            pid,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            projection_generation: 5,
            endpoint_incarnation: 2,
            address_space_incarnation: 3,
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            notify_offsets: [0, 4],
            queue_iovas: [0x40000000, 0x40002000],
        };
        let c = ClosedObservationV1 {
            pid,
            spawn_seq: 4,
            spawn_trace: trace,
            projection_generation: 5,
            nonce: 17,
            query_status: -(abi::errno::EPERM as i32),
        };
        b[128..256].copy_from_slice(&r.encode());
        b[256..].copy_from_slice(&c.encode());
        b
    }
    #[test]
    fn gpu_probe_decoder_rejects_wrong_shape_reserved_identity_and_control_order() {
        let bytes = wire();
        assert!(decode(&bytes).is_ok());
        for o in [
            0, 4, 6, 8, 12, 16, 24, 64, 72, 80, 88, 96, 127, 140, 268, 272, 280, 288, 304,
        ] {
            let mut b = bytes;
            if o == 88 {
                b[88..96].fill(0);
            } else {
                b[o] ^= 1;
            }
            assert!(decode(&b).is_err(), "offset {o}");
        }
        assert!(decode(&bytes[..319]).is_err());
        let mut b = bytes;
        b[32..64].fill(0);
        assert!(decode(&b).is_err());
    }
    #[test]
    fn gpu_probe_decoder_binds_the_actual_raw_klog_envelope() {
        use abi::klog2::KlogProducerKind;
        use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRawEventInput, KlogRing};
        let bytes = wire();
        let v = decode(&bytes).unwrap();
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut ring = KlogRing::init_v2(
            backing.as_mut_slice(),
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        unsafe {
            ring.emit_raw(KlogRawEventInput {
                event_id: KlogEventId::GpuProbeCpuClosedObserved as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: v.pid,
                correlation_id: v.trace,
                aux: v.seq,
                payload_ptr: bytes.as_ptr(),
                payload_len: 320,
            })
            .unwrap();
        }
        let events = parse_single_runtime_chunk_events(ring.committed_bytes()).unwrap();
        let e = &events[0];
        assert!(from_event(e).is_ok());
        for i in 0..8 {
            let mut e = e.clone();
            match i {
                0 => e.entity_id += 1,
                1 => e.correlation_id_hi = 1,
                2 => e.correlation_id_lo += 1,
                3 => e.aux += 1,
                4 => e.actor_id = 0,
                5 => e.event_class = "proof".into(),
                6 => e.payload_version = 0,
                _ => e.producer_id = 0,
            }
            assert!(from_event(&e).is_err());
        }
    }
}
