//! Retained presentable-surface closure publication. Transport publication is not host ACK
//! or live acceptance; the surrounding ring still owns both requirements.
use abi::klog2::ArtifactChunkFrameV1;
use abi::proof::{Digest256, TraceId128};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArtifactStreamPublishedChunkIdentity {
    pub(super) stream_id: TraceId128,
    pub(super) producer_id: u32,
    pub(super) chunk_seq: u64,
    pub(super) committed_offset: u32,
    pub(super) payload_digest: Digest256,
}

impl ArtifactStreamPublishedChunkIdentity {
    pub(super) const fn from_frame(frame: &ArtifactChunkFrameV1) -> Self {
        Self {
            stream_id: frame.stream_id,
            producer_id: frame.producer_id,
            chunk_seq: frame.chunk_seq,
            committed_offset: frame.total_len,
            payload_digest: frame.payload_digest,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresentableSurfaceArtifactPublication {
    pub(crate) emitted: usize,
    pub(crate) frames_published: usize,
    pub(crate) required_snapshot_published: bool,
    pub(crate) retained_snapshot: Option<ArtifactStreamPublishedChunkIdentity>,
    pub(crate) invalidated: bool,
    pub(crate) invalidation_event_emitted: bool,
}

impl PresentableSurfaceArtifactPublication {
    pub(crate) const fn accepted(self) -> bool {
        self.required_snapshot_published && !self.invalidated
    }
}

/// Emit a closure once, retaining its bytes across freeze/publication backpressure.
/// Return its source-event frontier only after the exact retained snapshot is published.
pub(crate) fn drive_presentable_surface_closure_publication(
    pending: &mut Option<(u64, Option<ArtifactStreamPublishedChunkIdentity>)>,
    latest_seq: u64,
    next_snapshot_seq: u64,
    ready: bool,
    emit: impl FnOnce() -> usize,
    publish: impl FnOnce(
        Option<ArtifactStreamPublishedChunkIdentity>,
    ) -> PresentableSurfaceArtifactPublication,
) -> (Option<u64>, PresentableSurfaceArtifactPublication) {
    let emitted = if pending.is_none() {
        if latest_seq < next_snapshot_seq || !ready {
            return (None, PresentableSurfaceArtifactPublication::default());
        }
        *pending = Some((latest_seq, None));
        emit()
    } else {
        0
    };
    let (through_seq, previous) = pending.expect("retained closure bytes");
    let mut publication = publish(previous);
    publication.emitted = publication.emitted.saturating_add(emitted);
    if let Some(snapshot) = publication.retained_snapshot {
        if previous.is_some_and(|previous| previous != snapshot) {
            publication.invalidated = true;
        } else {
            *pending = Some((through_seq, Some(snapshot)));
        }
    }
    if publication.accepted() {
        if publication.retained_snapshot.is_none() {
            publication.invalidated = true;
        } else {
            *pending = None;
            return (Some(through_seq), publication);
        }
    }
    (None, publication)
}

pub(super) fn snapshot_already_published(
    snapshot: ArtifactStreamPublishedChunkIdentity,
    last: Option<ArtifactStreamPublishedChunkIdentity>,
) -> bool {
    let Some(last) = last else {
        return false;
    };
    // The producer publishes every frame in sequence, stopping at backpressure.
    snapshot.stream_id == last.stream_id
        && snapshot.producer_id == last.producer_id
        && (snapshot.chunk_seq < last.chunk_seq || snapshot == last)
}

pub(super) const fn completion_ready(
    closure_published: bool,
    host_ack_observed: bool,
    unacked_chunks: usize,
    already_completed: bool,
    invalidated: bool,
) -> bool {
    closure_published
        && host_ack_observed
        && unacked_chunks == 0
        && !already_completed
        && !invalidated
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn presentable_surface_completion_requires_actual_digest_ack_not_notification_delivery() {
        use abi::klog2::{ActorId, ArtifactAckV1, KlogEventId, KlogProducerKind, KlogWaylandEdge};
        use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing};
        let mut backing = KlogAlignedBuffer::<512>::zeroed();
        let mut frozen = [0u8; 1024];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            512,
            2,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::WlSurfaceCreated as u32,
            ActorId::DisplayOS as u32,
            3,
            1,
            0,
            &KlogWaylandEdge {
                session_id: 1,
                client_id: 1,
                surface_id: 3,
                object_id: 3,
                serial: 2,
                level: 1,
                flags: 0,
            },
        )
        .unwrap();
        let retained = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let stream_id = TraceId128::from_bytes([7; 16]);
        let frame = ring
            .artifact_publish_frame(stream_id, 2, retained.chunk_seq)
            .unwrap();
        assert!(!completion_ready(
            true,
            true,
            ring.frozen_chunk_count(),
            false,
            false
        ));
        let mut ack = ArtifactAckV1 {
            stream_id,
            producer_id: 2,
            chunk_seq: frame.chunk_seq,
            committed_offset: frame.total_len,
            payload_digest: Digest256::zero(),
            host_commit_seq: 1,
        };
        assert!(ring.artifact_accept_host_ack(ack, stream_id, 2).is_err());
        assert!(!completion_ready(
            true,
            true,
            ring.frozen_chunk_count(),
            false,
            false
        ));
        ack.payload_digest = frame.payload_digest;
        ring.artifact_accept_host_ack(ack, stream_id, 2).unwrap();
        assert!(completion_ready(
            true,
            true,
            ring.frozen_chunk_count(),
            false,
            false
        ));
        assert!(!completion_ready(false, true, 0, false, false));
        assert!(!completion_ready(true, false, 0, false, false));
        assert!(!completion_ready(true, true, 0, true, false));
        assert!(!completion_ready(true, true, 0, false, true));
    }

    fn snapshot() -> ArtifactStreamPublishedChunkIdentity {
        ArtifactStreamPublishedChunkIdentity {
            stream_id: TraceId128::from_bytes([7; 16]),
            producer_id: 2,
            chunk_seq: 19,
            committed_offset: 512,
            payload_digest: Digest256::from_bytes([3; 32]),
        }
    }

    #[test]
    fn presentable_surface_closure_emits_once_across_freeze_and_publication_backpressure() {
        let mut pending = None;
        let emitted = Cell::new(0);
        let (frontier, _) = drive_presentable_surface_closure_publication(
            &mut pending,
            7,
            1,
            false,
            || panic!("full ring must not receive a replay"),
            |_| panic!("no bytes to publish"),
        );
        assert_eq!(frontier, None);
        assert_eq!(pending, None);
        let (frontier, first) = drive_presentable_surface_closure_publication(
            &mut pending,
            7,
            1,
            true,
            || {
                emitted.set(emitted.get() + 1);
                5
            },
            |retained| {
                assert_eq!(retained, None);
                PresentableSurfaceArtifactPublication::default()
            },
        );
        assert_eq!(frontier, None);
        assert_eq!(first.emitted, 5);
        assert_eq!(pending, Some((7, None)));
        let (_, blocked) = drive_presentable_surface_closure_publication(
            &mut pending,
            99,
            1,
            false,
            || panic!("retained active bytes must not be regenerated"),
            |retained| {
                assert_eq!(retained, None);
                PresentableSurfaceArtifactPublication {
                    retained_snapshot: Some(snapshot()),
                    ..PresentableSurfaceArtifactPublication::default()
                }
            },
        );
        assert!(!blocked.accepted());
        assert_eq!(pending, Some((7, Some(snapshot()))));
        let (frontier, published) = drive_presentable_surface_closure_publication(
            &mut pending,
            99,
            1,
            false,
            || panic!("retained frozen bytes must not be regenerated"),
            |retained| {
                assert_eq!(retained, Some(snapshot()));
                PresentableSurfaceArtifactPublication {
                    retained_snapshot: retained,
                    required_snapshot_published: true,
                    ..PresentableSurfaceArtifactPublication::default()
                }
            },
        );
        assert!(published.accepted());
        assert_eq!(
            frontier,
            Some(7),
            "bind the emitted event frontier, not newer events"
        );
        assert_eq!(pending, None);
        assert_eq!(emitted.get(), 1);
        let (frontier, _) = drive_presentable_surface_closure_publication(
            &mut pending,
            7,
            8,
            true,
            || panic!("published window must not repeat"),
            |_| panic!("already published"),
        );
        assert_eq!(frontier, None);
    }

    #[test]
    fn presentable_surface_closure_rejects_rebound_missing_or_invalidated_publication() {
        for kind in 0..3 {
            let mut pending = Some((7, Some(snapshot())));
            let mut wrong = snapshot();
            wrong.payload_digest = Digest256::zero();
            let (frontier, report) = drive_presentable_surface_closure_publication(
                &mut pending,
                7,
                1,
                true,
                || panic!("no re-emission"),
                |_| PresentableSurfaceArtifactPublication {
                    required_snapshot_published: true,
                    retained_snapshot: match kind {
                        0 => Some(wrong),
                        1 => None,
                        _ => Some(snapshot()),
                    },
                    invalidated: kind == 2,
                    ..PresentableSurfaceArtifactPublication::default()
                },
            );
            assert_eq!(frontier, None);
            assert!(!report.accepted());
            assert_eq!(pending, Some((7, Some(snapshot()))));
        }
    }

    #[test]
    fn presentable_surface_snapshot_frontier_is_scoped_and_digest_exact() {
        let original = snapshot();
        assert!(!snapshot_already_published(original, None));
        assert!(snapshot_already_published(original, Some(original)));
        for kind in 0..4 {
            let mut wrong = original;
            match kind {
                0 => wrong.stream_id = TraceId128::zero(),
                1 => wrong.producer_id += 1,
                2 => wrong.committed_offset += 1,
                _ => wrong.payload_digest = Digest256::zero(),
            }
            assert!(!snapshot_already_published(wrong, Some(original)));
        }
        let mut next = original;
        next.chunk_seq += 1;
        assert!(snapshot_already_published(original, Some(next)));
        assert!(!snapshot_already_published(next, Some(original)));
    }
}
