//! Sampling of diagnostic text only. Registry, delivery and response effects
//! must run independently of this helper; missing text means nothing about them.
use abi::spawn::*;

use crate::spawn_transport::SpawnRingEntryView;

fn known_untracked_trace(trace: u64) -> bool {
    trace != 0 && trace & !SPAWN_TRACE_ID_VALUE_MASK == 0
}

fn ordinary_shape(req: &SpawnControlRequestV1) -> bool {
    req.abi_version == SPAWN_CONTROL_REQUEST_ABI_V1
        && req.op == SPAWN_CTRL_OP_HEARTBEAT
        && matches!(
            req.node,
            SPAWN_CTRL_NODE_DISPLAY_CORE | SPAWN_CTRL_NODE_DIAGNOSTICS
        )
        && req.pid == 0
}

/// The wire has no source string. Recognize only the exact ordinary DisplayOS
/// or Diagnostics heartbeat shape from DisplayOS, preserving other metadata.
pub fn ordinary_control(entry: &SpawnRingEntryView<'_>, req: &SpawnControlRequestV1) -> bool {
    entry.kind == SPAWN_MSG_KIND_REQUEST
        && entry.flags == spawn_ring_owner_flags(SPAWN_RING_OWNER_DISPLAYOS)
        && known_untracked_trace(entry.trace_id)
        && entry.payload.len() == core::mem::size_of::<SpawnControlRequestV1>()
        && ordinary_shape(req)
}

/// Inspect the actual published payload before it is cleared. Keep only this
/// log classification in the matching in-flight entry, never request bytes.
pub fn ordinary_request(
    control: bool,
    source: &str,
    tracked: bool,
    trace: u64,
    payload: &[u8],
) -> bool {
    if !control
        || tracked
        || !known_untracked_trace(trace)
        || payload.len() != core::mem::size_of::<SpawnControlRequestV1>()
    {
        return false;
    }
    let word = |at| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
    let req = SpawnControlRequestV1 {
        abi_version: word(0),
        op: word(4),
        node: word(8),
        pid: word(12),
        reserved0: word(16),
        reserved1: word(20),
    };
    ordinary_shape(&req)
        && matches!(
            (source, req.node),
            ("display_heartbeat", SPAWN_CTRL_NODE_DISPLAY_CORE)
                | ("diag_heartbeat", SPAWN_CTRL_NODE_DIAGNOSTICS)
        )
}

/// The caller supplies the classification from the same in-flight request.
/// A success response must also match its actual sequence and trace.
pub fn ordinary_response(
    ordinary_request: bool,
    request_seq: u64,
    request_trace: u64,
    entry: &SpawnRingEntryView<'_>,
    response: &SpawnResponseV2,
) -> bool {
    ordinary_request
        && request_seq != 0
        && response.req_seq == request_seq
        && known_untracked_trace(request_trace)
        && entry.trace_id == request_trace
        && entry.kind == SPAWN_MSG_KIND_RESPONSE
        && entry.flags == spawn_ring_owner_flags(SPAWN_RING_OWNER_DISPLAYOS)
        && entry.payload.len() == core::mem::size_of::<SpawnResponseV2>()
        && response.status == SPAWN_RESP_STATUS_OK
        && response.reason == SPAWN_REASON_NONE
        && response.pid == 0
        && response.cap_count == 0
}
