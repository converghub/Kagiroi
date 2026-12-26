//! Executes the shared production log gate, not heartbeat delivery/CPU service.
use abi::spawn::*;
use core::sync::atomic::{AtomicU32, Ordering};
use libos_common::{
    diagnostic_text as text, heartbeat_success_log as log, spawn_transport::SpawnRingEntryView,
};

fn entry(kind: u32, payload: &[u8]) -> SpawnRingEntryView<'_> {
    SpawnRingEntryView {
        kind,
        flags: spawn_ring_owner_flags(SPAWN_RING_OWNER_DISPLAYOS),
        seq: 11,
        trace_id: 77,
        transport_endpoint_generation: None,
        payload,
    }
}
fn request() -> SpawnControlRequestV1 {
    SpawnControlRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: SPAWN_CTRL_OP_HEARTBEAT,
        node: SPAWN_CTRL_NODE_DISPLAY_CORE,
        pid: 0,
        reserved0: 1234,
        reserved1: 0,
    }
}
fn response() -> SpawnResponseV2 {
    SpawnResponseV2 {
        status: SPAWN_RESP_STATUS_OK,
        reason: SPAWN_REASON_NONE,
        pid: 0,
        cap_count: 0,
        req_seq: 7,
    }
}

#[test]
fn ordinary_text_is_lazy_first_four_then_power_of_two_and_saturation_is_safe() {
    let counter = AtomicU32::new(0);
    let mut emitted = Vec::new();
    let mut sink_calls = 0;
    for _ in 0..512 {
        text::emit(&counter, true, |count| {
            // Both format allocation and two sinks are within the actual gate.
            let text = format!("sampled=true success_count={}", count.unwrap());
            assert!(text.starts_with("sampled=true"));
            emitted.push(count.unwrap());
            sink_calls += 2;
        });
    }
    assert_eq!(emitted, [1, 2, 3, 4, 8, 16, 32, 64, 128, 256, 512]);
    assert_eq!(counter.load(Ordering::Relaxed), 512);
    assert_eq!(sink_calls, 22);
    for _ in 0..16 {
        text::emit(&counter, false, |count| {
            assert_eq!(count, None);
            sink_calls += 2;
        });
    }
    assert_eq!(counter.load(Ordering::Relaxed), 512);
    assert_eq!(sink_calls, 54);
    counter.store(u32::MAX, Ordering::Relaxed);
    text::emit(&counter, true, |_| {
        panic!("ordinary saturation must not wrap or allocate")
    });
    text::emit(&counter, false, |count| assert_eq!(count, None));
    assert_eq!(counter.load(Ordering::Relaxed), u32::MAX);
}

fn payload(req: SpawnControlRequestV1) -> Vec<u8> {
    [
        req.abi_version,
        req.op,
        req.node,
        req.pid,
        req.reserved0,
        req.reserved1,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}

#[test]
fn client_keeps_unclassified_requests_errors_foreign_and_mismatched_replies_unsampled() {
    let bytes = [0u8; core::mem::size_of::<SpawnResponseV2>()];
    for (source, node) in [
        ("display_heartbeat", SPAWN_CTRL_NODE_DISPLAY_CORE),
        ("diag_heartbeat", SPAWN_CTRL_NODE_DIAGNOSTICS),
    ] {
        let mut req = request();
        req.node = node;
        let ordinary = log::ordinary_request(true, source, false, 77, &payload(req));
        let base = entry(SPAWN_MSG_KIND_RESPONSE, &bytes);
        assert!(log::ordinary_response(ordinary, 7, 77, &base, &response()));
        for defect in 0..14 {
            let mut e = entry(SPAWN_MSG_KIND_RESPONSE, &bytes);
            let mut resp = response();
            let (mut classification, mut seq, mut trace) = (ordinary, 7, 77);
            match defect {
                0 => classification = false,
                1 => seq = 0,
                2 => seq += 1,
                3 => resp.req_seq += 1,
                4 => trace = 0,
                5 => {
                    trace |= SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED;
                    e.trace_id = trace;
                }
                6 => e.trace_id += 1,
                7 => e.flags = spawn_ring_owner_flags(SPAWN_RING_OWNER_IOOS),
                8 => e.kind = SPAWN_MSG_KIND_REQUEST,
                9 => e.payload = &bytes[..bytes.len() - 1],
                10 => resp.status = SPAWN_RESP_STATUS_TIMEOUT,
                11 => resp.reason = SPAWN_REASON_BAD_REQUEST,
                12 => resp.pid = 4103,
                _ => resp.cap_count = 1,
            }
            let counter = AtomicU32::new(16);
            let ordinary = log::ordinary_response(classification, seq, trace, &e, &resp);
            assert!(!ordinary, "{source}/{defect}");
            let mut called = false;
            text::emit(&counter, ordinary, |count| {
                assert_eq!(count, None);
                called = true;
            });
            assert!(called);
            assert_eq!(counter.load(Ordering::Relaxed), 16);
        }
    }
}
