//! Decodes the Dawn renderer and surface records of the guest KLog2 stream.
use abi::klog2::{ActorId, EventClass, KLOG2_EVENT_HEADER_VERSION_V2, KlogEventId};
use anyhow::{Result, ensure};
use kagiroi_proof::runtime_chunk::RuntimeEvent;
use serde_json::{Value, json};

/// One finished desktop animation, or `None` for one that was cut short.
pub fn sample(event: &RuntimeEvent) -> Result<Option<(usize, Value)>> {
    if event.event_id != KlogEventId::DawnAnimationTiming as u32 {
        return Ok(None);
    }
    let p = &event.payload;
    ensure!(
        event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.payload_version == 1
            && event.event_class == EventClass::Perf as u8
            && event.entity_id == 6
            && event.actor_id == ActorId::DisplayOS as u32
            && event.producer_id == event.actor_id
            && event.correlation_id_hi == 0
            && p.len() == 112
            && event.payload_len == 112,
        "DAWN_ANIMATION_TIMING_SHAPE"
    );
    let field = |i: usize| u64::from_le_bytes(p[i * 8..i * 8 + 8].try_into().unwrap());
    let kind = u32::from_le_bytes(p[104..108].try_into()?);
    let whole = u32::from_le_bytes(p[108..112].try_into()?);
    let (start, end, hz) = (field(0), field(1), field(2));
    ensure!(
        (1..=5).contains(&kind)
            && whole <= 1
            && event.aux == u64::from(kind)
            && event.correlation_id_lo == start
            && end >= start,
        "DAWN_ANIMATION_TIMING_BINDING"
    );
    if whole == 0 || field(3) == 0 || hz == 0 || end == start {
        return Ok(None);
    }
    let us = |ticks: u64| u64::try_from(u128::from(ticks) * 1_000_000 / u128::from(hz));
    let slot = kind as usize - 1;
    let names = ["boot", "boot_replay", "enter", "leave", "values"];
    let total_paint = (6..=9).map(field).map(u128::from).sum::<u128>();
    ensure!(
        total_paint <= u128::from(end - start),
        "DAWN_ANIMATION_TIMING_INTERVAL"
    );
    Ok(Some((
        slot,
        json!({
            "kind":names[slot], "start_ticks":start,"end_ticks":end,"counter_hz":hz,
            "event_seq":event.timestamp_delta,"chunk_seq":event.chunk_seq,"duration_us":us(end-start)?,
            "drawn":field(3),"painted_spots":field(12),"completed_2d_flushes":field(4),"completed_virgl_flushes":field(5),
            "restore_us":us(field(6))?,"compute_us":us(field(7))?,"raster_us":us(field(8))?,
            "other_paint_us":us(field(9))?,"compose_us":field(10),"present_call_us":field(11),
        }),
    )))
}

/// Decode the wire payload independently from the guest struct and bind it to
/// the frame/terminal in the KLog2 header. These samples are development data.
pub fn renderer_record(e: &RuntimeEvent) -> Result<Option<(&'static str, Value)>> {
    let payload = &e.payload;
    let tag = e.event_id;
    let id = KlogEventId::DawnRendererSelected as u32;
    let gpu = KlogEventId::DawnGpuFrame as u32;
    let work = KlogEventId::DawnFrameSubmission as u32;
    let prep = KlogEventId::DawnPreparedFrame as u32;
    let diff = KlogEventId::DawnPixelComparison as u32;
    let windows = KlogEventId::DawnWindowComparison as u32;
    let desktop = KlogEventId::DawnDesktopComparison as u32;
    let cells = KlogEventId::DawnCellsComparison as u32;
    let ink = KlogEventId::DawnInkComparison as u32;
    if ![id, gpu, prep, diff, windows, desktop, cells, ink, work].contains(&tag) {
        return Ok(None);
    }
    let len = if tag == id {
        24
    } else if tag == gpu || tag == prep || tag == work {
        72
    } else {
        136
    };
    ensure!(
        e.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && e.payload_version == 1
            && e.actor_id == ActorId::DisplayOS as u32
            && e.entity_id == 6
            && e.producer_id == e.actor_id
            && e.correlation_id_hi == 0
            && e.payload_len as usize == len
            && payload.len() == len
            && e.event_class == abi::klog2::event_class_of(tag) as u8,
        "DAWN_GPU_EVENT_SHAPE"
    );
    let q = |off: usize| u64::from_le_bytes(payload[off..off + 8].try_into().unwrap());
    let u = |off: usize| u32::from_le_bytes(payload[off..off + 4].try_into().unwrap());
    let generation = q(0);
    ensure!(generation != 0, "DAWN_GPU_GENERATION");
    if tag == id {
        let row = abi::klog2::KlogDawnRendererSelectedV1 {
            generation,
            backend: u(8),
            capset: u(12),
            reason: u(16),
            fallback: u(20),
        };
        ensure!(
            (1..=3).contains(&row.backend)
                && (1..=10).contains(&row.reason)
                && row.capset == u32::from(row.backend == 3)
                && row.fallback <= 1
                && e.correlation_id_lo == generation
                && e.aux == u64::from(row.backend),
            "DAWN_RENDERER_SELECTION"
        );
        return Ok(Some((
            "renderer",
            json!({"generation":generation,"backend":row.backend_name(),"reason":row.reason_name(),
            "capset":row.capset,"fallback":row.fallback!=0,"chunk_seq":e.chunk_seq,"event_seq":e.timestamp_delta}),
        )));
    }
    let ordinal = q(8);
    let fence = q(16);
    ensure!(
        ordinal > 0 && fence > 0 && e.correlation_id_lo == ordinal && e.aux == fence,
        "DAWN_GPU_FRAME_BINDING"
    );
    if tag == work {
        let (hz, scene, first, last, bytes, tx, submits) =
            (q(24), q(32), q(40), q(48), q(56), u(64), u(68));
        ensure!(
            hz > 0
                && first > 0
                && last >= first
                && scene <= last
                && submits > 0
                && (bytes > 0) == (tx > 0),
            "DAWN_SUBMISSION_CLOCK_OR_COMMANDS"
        );
        return Ok(Some((
            "submission",
            json!({"generation":generation,"ordinal":ordinal,"fence":fence,"counter_hz":hz,
            "scene_ticks":scene,"first_submit_ticks":first,"completed_ticks":last,"uploaded_bytes":bytes,"transfer_count":tx,
            "submit_3d_count":submits,"chunk_seq":e.chunk_seq,"event_seq":e.timestamp_delta}),
        )));
    }
    if tag == gpu || tag == prep {
        let (end, hz, cpu, start, bytes, count, kind, audit) =
            (q(24), q(32), q(40), q(48), u(56), u(60), u(64), u(68));
        ensure!(
            end != 0
                && hz != 0
                && cpu <= end
                && count > 0
                && count <= 50000
                && start != 0
                && kind <= 2
                && audit <= 1
                && (bytes == 0 || bytes == 288 + count * 64),
            "DAWN_GPU_WORK_RANGE"
        );
        return Ok(Some((
            if tag == prep {
                "prepared_frame"
            } else {
                "gpu_frame"
            },
            json!({"generation":generation,"ordinal":ordinal,"fence":fence,"completed_ticks":end,"counter_hz":hz,
            "cpu_ticks":cpu,"effect_start_ms":start,"upload_bytes":bytes,"instances":count,"motion":kind,"sampled":audit!=0,
            "event_seq":e.timestamp_delta,"chunk_seq":e.chunk_seq}),
        )));
    }
    let (flat, edge, touched, pixels) = (u(24), u(28), u(32), u(36));
    ensure!(
        flat <= 255
            && edge <= 255
            && pixels > 0
            && touched <= pixels
            && payload[40..].chunks_exact(32).all(|d| d != [0; 32]),
        "DAWN_PIXEL_RANGE"
    );
    Ok(Some((
        if tag == ink {
            "ink_comparison"
        } else if tag == cells {
            "cells_comparison"
        } else if tag == desktop {
            "desktop_comparison"
        } else if tag == windows {
            "window_comparison"
        } else {
            "pixel_comparison"
        },
        json!({"generation":generation,"ordinal":ordinal,"readback_fence":fence,"flat_max":flat,"edge_max":edge,"touched":touched,
        "pixels":pixels,"scene_sha256":hex::encode(&payload[40..72]),"gpu_sha256":hex::encode(&payload[72..104]),"cpu_sha256":hex::encode(&payload[104..136]),
        "event_seq":e.timestamp_delta,"chunk_seq":e.chunk_seq}),
    )))
}

pub(super) fn surface_record(
    e: &kagiroi_proof::runtime_chunk::RuntimeEvent,
) -> anyhow::Result<Option<(&'static str, serde_json::Value)>> {
    use abi::klog2::{ActorId, EventClass, KlogEventId};
    use anyhow::ensure;
    use serde_json::json;
    let ready = e.event_id == KlogEventId::PresentableSurfaceReady as u32;
    if e.event_id == KlogEventId::DawnSharedPageScanout as u32 {
        let p = &e.payload;
        ensure!(
            p.len() == 152
                && e.header_version == 2
                && e.payload_version == 1
                && e.event_class == EventClass::Proof as u8
                && e.actor_id == ActorId::DisplayOS as u32
                && e.producer_id == e.actor_id,
            "DAWN_SHARED_RECORD"
        );
        let q = |i| u64::from_le_bytes(p[i..i + 8].try_into().unwrap());
        let u = |i| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
        ensure!(
            q(0) > 0
                && q(8) > 0
                && q(8) == e.correlation_id_lo
                && q(16) > 0
                && q(24) > 0
                && q(32) > 0
                && q(32) < q(40)
                && q(40) < q(48)
                && q(48) < q(56)
                && q(56) < q(64)
                && q(64) == e.aux
                && q(80) > 0
                && u(88) > 0
                && u(92) == e.entity_id
                && u(92) > 0
                && u(96) > 0
                && matches!(u(100), 1 | 2)
                && u(104) > 0
                && u(108) > 0
                && u(112) > 0
                && u(116) > 0
                && q(72) > 0
                && (u(112) as u64)
                    .checked_mul(u(116) as u64)
                    .and_then(|n| n.checked_mul(4))
                    .is_some_and(|n| q(72) >= n)
                && p[120..].iter().any(|b| *b != 0),
            "DAWN_SHARED_PAGE_LINEAGE"
        );
        return Ok(Some((
            "shared_page",
            json!({"generation":q(0),"ordinal":q(8),"session":q(16),"commit":q(24),
            "attach":q(32),"transfer":q(40),"detach":q(48),"readback_fence":q(56),"flush":q(64),"bytes":q(72),"mapping_generation":q(80),
            "client":u(88),"surface":u(92),"buffer":u(96),"kind":u(100),"segments":u(104),"domain":u(108),"width":u(112),"height":u(116),"gpu_sha256":hex::encode(&p[120..]),"event_seq":e.timestamp_delta}),
        )));
    }
    if !ready && e.event_id != KlogEventId::DawnSurfaceScanout as u32 {
        return Ok(None);
    }
    let p = &e.payload;
    ensure!(
        e.header_version == 2
            && e.payload_version == 1
            && e.event_class == EventClass::Proof as u8
            && e.actor_id == ActorId::DisplayOS as u32
            && e.producer_id == e.actor_id
            && p.len() == if ready { 32 } else { 120 },
        "DAWN_SURFACE_RECORD"
    );
    let u = |i| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
    let q = |i| u64::from_le_bytes(p[i..i + 8].try_into().unwrap());
    if ready {
        if u(4) == 0 {
            return Ok(None);
        } // Display authority's general surface event has no client identity.
        ensure!(
            u(0) > 0
                && u(8) == e.entity_id
                && u(8) > 0
                && u(12) > 0
                && u(16) > 0
                && u(20) > 0
                && u64::from(u(20)) == e.aux
                && u64::from(u(0)) == e.correlation_id_lo,
            "DAWN_SURFACE_READY_BINDING"
        );
        return Ok(Some((
            "wayland_ready",
            json!({"session":u(0),"client":u(4),"surface":u(8),"serial":u(20),"event_seq":e.timestamp_delta}),
        )));
    }
    ensure!(
        q(0) > 0
            && q(8) == e.correlation_id_lo
            && q(8) > 0
            && q(16) > 0
            && q(24) > q(16)
            && q(24) == e.aux
            && q(32) > 0
            && q(40) > 0
            && q(48) > 0
            && u(56) > 0
            && u(60) == e.entity_id
            && u(60) > 0
            && u(64) > 0
            && u(68) > 0
            && u(72) > 0
            && u(76) > 0
            && u(80) > 0
            && u(84) == 0
            && p[88..].iter().any(|b| *b != 0),
        "DAWN_SURFACE_SCANOUT_BINDING"
    );
    Ok(Some((
        "surface_scanout",
        json!({"generation":q(0),"ordinal":q(8),"readback_fence":q(16),"flush":q(24),
        "session":q(32),"window_generation":q(40),"commit":q(48),"client":u(56),"surface":u(60),"serial":u(64),
        "buffer":u(68),"window":u(72),"width":u(76),"height":u(80),"gpu_sha256":hex::encode(&p[88..]),
        "event_seq":e.timestamp_delta,"chunk_seq":e.chunk_seq}),
    )))
}

pub(super) fn matches_surface_readback(
    ready: &[Value],
    comparisons: &[Value],
    row: &Value,
) -> bool {
    ready.iter().any(|ready| {
        ["client", "session", "surface", "serial"]
            .iter()
            .all(|k| ready[*k] == row[*k])
            && ready["event_seq"].as_u64() < row["event_seq"].as_u64()
    }) && comparisons.iter().any(|c| {
        ["ordinal", "generation", "readback_fence", "gpu_sha256"]
            .iter()
            .all(|k| c[*k] == row[*k])
            && c["flat_max"] == 0
            && c["edge_max"].as_u64().is_some_and(|v| v <= 1)
            && c["touched"].as_u64().is_some_and(|v| v > 0)
            && c["pixels"].as_u64()
                == row["width"]
                    .as_u64()
                    .zip(row["height"].as_u64())
                    .and_then(|(w, h)| w.checked_mul(h))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::KlogDawnAnimationTimingV1;
    use libos_common::trace::klog2::KlogPod;
    #[test]
    fn binds_the_protocol_ready_to_the_same_completed_window_pass() {
        let ready = json!({"client":2,"session":3,"surface":4,"serial":5,"event_seq":7});
        let pixel = json!({"ordinal":11,"generation":1,"readback_fence":17,"gpu_sha256":"ab","flat_max":0,"edge_max":1,"touched":30,"pixels":64});
        let row = json!({"client":2,"session":3,"surface":4,"serial":5,"event_seq":13,
            "ordinal":11,"generation":1,"readback_fence":17,"gpu_sha256":"ab","width":8,"height":8});
        let matches = |r: &Value| {
            matches_surface_readback(
                core::slice::from_ref(&ready),
                core::slice::from_ref(&pixel),
                r,
            )
        };
        assert!(matches(&row));
        for k in [
            "serial",
            "surface",
            "session",
            "readback_fence",
            "generation",
            "width",
            "event_seq",
        ] {
            let mut wrong = row.clone();
            wrong[k] = json!(0);
            assert!(!matches(&wrong), "{k}");
        }
        let mut wrong = row;
        wrong["gpu_sha256"] = json!("different");
        assert!(!matches(&wrong));
    }

    #[test]
    fn mismatched_identity_or_impossible_times_are_rejected_and_cut_motion_does_not_close() {
        let mut e = event();
        e.correlation_id_lo += 1;
        assert!(sample(&e).is_err());
        let mut e = event();
        e.payload[48..56].copy_from_slice(&201u64.to_le_bytes());
        assert!(sample(&e).is_err());
        let mut e = event();
        e.payload[108..112].copy_from_slice(&0u32.to_le_bytes());
        assert!(sample(&e).unwrap().is_none());
    }

    fn event() -> RuntimeEvent {
        let row = KlogDawnAnimationTimingV1 {
            kind: 3,
            ran_whole: 1,
            start_ticks: 100,
            end_ticks: 300,
            counter_hz: 2_000_000,
            drawn: 4,
            flush_2d: 2,
            compute_ticks: 40,
            painted_spots: 80,
            ..Default::default()
        };
        let mut payload = vec![0; KlogDawnAnimationTimingV1::BYTE_LEN];
        row.encode_le(&mut payload);
        RuntimeEvent {
            offset: 0,
            producer_id: ActorId::DisplayOS as u32,
            chunk_seq: 9,
            event_id: KlogEventId::DawnAnimationTiming as u32,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: 6,
            header_version: KLOG2_EVENT_HEADER_VERSION_V2,
            correlation_id: 100,
            correlation_id_hi: 0,
            correlation_id_lo: 100,
            timestamp_delta: 75,
            monotonic_counter_delta: 0,
            event_class: EventClass::Perf as u8,
            aux: 3,
            payload_len: payload.len() as u16,
            payload_version: 1,
            payload,
        }
    }
}
