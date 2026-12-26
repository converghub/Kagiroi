//! Consumption of latched snapshot-freeze requests by the publish tick.
//!
//! A record that a host window waits on asks for its own snapshot
//! (`request_artifact_stream_snapshot_freeze`). While completion is deferred
//! the publish tick freezes the active chunk only on such a request, so a
//! request that a tick drops leaves the record unpublished and the reader
//! waiting (the `kbd-04` stall shape). A request therefore stays latched until
//! a tick serves it: the tick froze the active chunk, or the active chunk held
//! nothing unpublished. A tick that finds every frozen slot occupied, or that
//! may not freeze, leaves it pending for the first tick that can. Requests that
//! arrive after a tick read the latch stay pending for the next one. There is
//! no retry count and no deadline: a slot frees only through the host's ACK.
use core::sync::atomic::{AtomicUsize, Ordering};
use libos_common::trace::klog2::KlogRing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotFreezeServiceV1 {
    /// No request is pending.
    Idle,
    /// The tick froze the active chunk; the requests it read are served.
    Frozen { chunk_seq: u64 },
    /// The active chunk held nothing unpublished; the requests it read are
    /// served by chunks already frozen.
    NothingToFreeze,
    /// The requests stay latched: every frozen slot is occupied, or this tick
    /// may not freeze (another freeze already took it).
    Deferred,
    /// The stream completed; nothing can be published any more.
    Closed,
}

/// One publish tick's service of the latch. `may_freeze` is false when the
/// tick already froze for another reason (the ACK-event frontier).
pub(crate) fn service_snapshot_freeze_requests(
    requests: &AtomicUsize,
    ring: &mut KlogRing<'_>,
    stream_completed: bool,
    may_freeze: bool,
    frozen_slot_capacity: usize,
) -> SnapshotFreezeServiceV1 {
    let pending = requests.load(Ordering::Acquire);
    if pending == 0 {
        return SnapshotFreezeServiceV1::Idle;
    }
    let outcome = if stream_completed {
        SnapshotFreezeServiceV1::Closed
    } else if !may_freeze || ring.frozen_chunk_count() >= frozen_slot_capacity {
        return SnapshotFreezeServiceV1::Deferred;
    } else {
        match ring.freeze_current_chunk_for_artifact_snapshot() {
            Some(snapshot) => SnapshotFreezeServiceV1::Frozen {
                chunk_seq: snapshot.chunk_seq,
            },
            None if !ring.artifact_snapshot_freeze_blocked_by_backpressure()
                && ring.frozen_chunk_count() < frozen_slot_capacity =>
            {
                SnapshotFreezeServiceV1::NothingToFreeze
            }
            None => return SnapshotFreezeServiceV1::Deferred,
        }
    };
    // Only the requests this tick read are served; later ones stay latched.
    let _ = requests.fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
        Some(current.saturating_sub(pending))
    });
    outcome
}
