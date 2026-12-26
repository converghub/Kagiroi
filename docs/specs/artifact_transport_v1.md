---
doc_id: SPEC-ARTIFACT-TRANSPORT-V1
type: spec
status: active
owner:
  - diagnostics
  - networkos
  - displayos
  - proof
  - autogenesis
  - xtask
version: artifact-transport-v1
source_of_truth: docs
applies_to:
  - abi/src/klog2.rs
  - crates/autogenesis_core/src/schema.rs
  - libraryOS/common/src/xchan2.rs
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/displayos/src/log/guest_command_output.rs
  - libraryOS/networkos/src/net/**
  - xtask/src/cmd/klog2.rs
related_tests:
  - abi/src/klog2.rs
  - crates/autogenesis_core/src/schema.rs
  - libraryOS/networkos/src/net/**
  - xtask/src/cmd/klog2.rs
supersedes: []
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: null
---
# Artifact Transport v1
最終更新: 2026-08-01 (JST)

## 目的
`artifact.transport.v1` は、KLog2 / presentable-surface / runtime-stop などの live acceptance evidence を host へ欠落なく運ぶための transport contract である。

Primary bulk lane は XChan2 ArtifactStream とし、digest-bound host ACK を持つ。現行 RemoteOps は security floor のみで、stream control verb も JSON / UDP dump も callable ではない。将来の authenticated control plane はこの bulk lane と独立に実装・検証する。

## Plane Separation
| Contract | 役割 | Acceptance role |
|---|---|---|
| `remoteops.authenticated_channel.v2` | future authenticated bounded stream-lifecycle control over the dedicated QEMU/DiagnosticsOS channel; production origin is currently absent | unavailable; never artifact proof by itself |
| `networkos.transport.v1` | packet substrate readiness / queue loss / backpressure evidence | independent network contract without a verifier today; structured loss can be an invalidation input |
| `klog2.artifact_stream.v1` | KLog2 / presentable-surface bulk evidence stream | primary artifact transport |
| `presentable_surface.runtime_stop.v1` | presentable-surface runtime stop structured report | primary presentable-surface stop artifact |
| `wayland.presentable_surface.v1` | Wayland presentable surface proof | primary lifecycle contract |

A run is accepted only when each of these passes on its own. There is no
command that merges them into one verdict:

- `wayland.presentable_surface.v1`: `xtask logs audit --gate wayland.presentable_surface.v1`
- `klog2.artifact_stream.v1`: the completeness report of the reader that took the stream
- `presentable_surface.runtime_stop.v1`: the stop report of the run

`klog2.artifact_stream.v1` must compose every structured loss/invalidation
event that overlaps the exact stream interval. Missing composition counters or
any overlapping loss makes the stream `Invalid`. This composition does not
prove `networkos.transport.v1`: packet authority, readiness, queue capacity,
and backpressure require their own NetworkOS artifact and verifier whenever a
product flow depends on the network service.

If any of them is `Invalid`, the run is not accepted even if the
presentable-surface lifecycle state is otherwise `Pass`.

## Descriptor
The producer publishes one descriptor per stream.

```rust
#[repr(C)]
pub struct ArtifactStreamDescriptorV1 {
    pub schema_version: u16,
    pub flags: u16,
    pub stream_id: [u8; 16],
    pub producer_id: u32,
    pub producer_kind: u16,
    pub chunk_size: u32,
    pub ring_base_res_id: u32,
    pub ring_len: u32,
    pub doorbell_res_id: u32,
    pub ack_doorbell_res_id: u32,
    pub chunk_seq_start: u64,
    pub max_inflight_chunks: u16,
    pub max_fragment_bytes: u16,
    pub xchan2_lane: u16,
    pub xchan2_reserved: u16,
    pub xchan2_ring_magic: u32,
    pub xchan2_ring_version: u32,
    pub descriptor_digest: [u8; 32],
}
```

ABI: `abi::klog2::ArtifactStreamDescriptorV1`.

Rules:
- XChan2 descriptor lane is `artifact_stream` (`XChan2LaneId::ArtifactStream`, lane `9`).
- XChan2 ring identity is `abi::klog2::KLOG2_ARTIFACT_STREAM_RING_MAGIC` with `KLOG2_ARTIFACT_STREAM_RING_VERSION_V1`.
- `xchan2_lane`, `xchan2_ring_magic`, and `xchan2_ring_version` are part of the digest-bound descriptor, so a host collector can reject a descriptor whose ring identity does not match the advertised ArtifactStream lane.
- `descriptor_digest` covers all descriptor fields except itself.
- Unknown `flags` are fail-closed by host collector.
- `ring_base_res_id`, `doorbell_res_id`, and `ack_doorbell_res_id` must be validated before the stream enters `Ready`.
- Descriptor resource ids are necessary but not sufficient for primary
  transport. Strict primary readiness also requires sealed XChan2 v2 authority:
  doorbell rights, doorbell MAC, lease id / epoch, waitset evidence, ring bounds,
  live descriptor/frame reader, and live host ACK writer.
- `max_fragment_bytes` is bounded by the ABI field width. A 64KiB producer
  chunk must not wrap this field to `0`; the advertised fragment limit is capped
  to a non-zero `u16` value until a wider ABI field exists.
- A stream cannot be acceptance eligible until descriptor validation succeeds.

## Chunk Frame
Each frame carries one contiguous chunk fragment. Fragmenting a KLog2 chunk is allowed, but `chunk_seq`, offset ordering, and digest verification are mandatory.

```rust
#[repr(C)]
pub struct ArtifactChunkFrameV1 {
    pub stream_id: [u8; 16],
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub offset: u32,
    pub len: u32,
    pub total_len: u32,
    pub flags: u32,
    pub event_seq_first: u64,
    pub event_seq_last: u64,
    pub payload_digest: [u8; 32],
}
```

ABI: `abi::klog2::ArtifactChunkFrameV1`.

Rules:
- `payload_digest` covers the frame payload bytes.
- `offset + len <= total_len`.
- `chunk_seq` must be monotonic per `stream_id`.
- A duplicate frame with identical digest is idempotent. A duplicate frame with a different digest invalidates the stream.
- A sequence gap invalidates the stream unless a structured `ArtifactStreamInvalidated` already explains the loss.

Implementation primitives:
- `libos_common::artifact_stream::ArtifactStreamRing` is the bounded no-JSON
  state holder for descriptor / frame / ACK validation.
- `libos_common::artifact_stream::ArtifactStreamSharedRingHeaderV1` and
  `ArtifactStreamRecordV1` define the fixed binary shared-memory record lane for
  descriptor / chunk frame / host ACK exchange.
- `libos_common::artifact_stream::validate_primary_xchan2_transport_authority`
  binds the digest-checked ArtifactStream descriptor to sealed stream / ACK
  `XChan2EndpointV2` authority before a live lane may be considered primary.

These are not RemoteOps payload formats. They are the shared-memory transport
state that a live XChan2 ArtifactStream lane must use before it can become
acceptance eligible.

## Host ACK
Host ACK is the only authority that bytes reached the host and were verified.

```rust
#[repr(C)]
pub struct ArtifactAckV1 {
    pub stream_id: [u8; 16],
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub committed_offset: u32,
    pub payload_digest: [u8; 32],
    pub host_commit_seq: u64,
}
```

ABI: `abi::klog2::ArtifactAckV1`.

Hard rules:
- KLog2 ring consumer ack advances only after digest-bound host ACK.
- Payload generation does not advance the KLog2 consumer cursor.
- ACK must include `stream_id`, `producer_id`, `chunk_seq`, `committed_offset`, and `payload_digest`.
- ACK with wrong `stream_id`, wrong digest, wrong `chunk_seq`, wrong `producer_id`, wrong lane, or regressing / mismatched `committed_offset` is rejected and emits `ArtifactAckRejected`.
- Unacked chunks remain in the frozen queue.
- Frozen queue overflow emits `ArtifactStreamInvalidated` and `TraceLoss`.

## State Machine
```text
Closed
  -> DescriptorPublished
  -> DescriptorVerified
  -> Ready
  -> Streaming
  -> Draining
  -> Complete

Any state
  -> Invalidated
  -> Closed
```

Required transitions:
| From | To | Required evidence |
|---|---|---|
| `Closed` | `DescriptorPublished` | `ArtifactStreamOpened` |
| `DescriptorPublished` | `DescriptorVerified` | descriptor digest and resource validation |
| `DescriptorVerified` | `Ready` | XChan2 ring + doorbells ready |
| `Ready` | `Streaming` | first `ArtifactChunkPublished` |
| `Streaming` | `Draining` | producer end-of-stream marker |
| `Draining` | `Complete` | all chunks digest-verified and host-acked |
| any | `Invalidated` | structured loss / reset / bad ACK / sequence gap |

## KLog2 Events
ArtifactStream uses structured KLog2 events. Serial prints may mirror them for human debugging, but serial text is never the acceptance source.

Required events:
- `ArtifactStreamOpened` (`0x00080012`)
- `ArtifactStreamDescriptorVerified` (`0x00080013`)
- `ArtifactChunkPublished` (`0x00080014`)
- `ArtifactChunkAcked` (`0x00080015`)
- `ArtifactAckRejected` (`0x00080016`)
- `ArtifactStreamCompleted` (`0x00080017`)
- `ArtifactStreamInvalidated` (`0x00080018`)
- `NetworkTransportLossObserved` (`0x00070003`)

NetworkOS must emit structured evidence for queue loss and backpressure:
- `NetworkSocketRxQueueOverflow` (`0x00070004`)
- `NetworkSocketDatagramDropped` (`0x00070005`)
- `NetworkSocketBackpressureEntered` (`0x00070006`)
- `NetworkSocketBackpressureExited` (`0x00070007`)

## Network Loss Payload
```rust
#[repr(C)]
pub struct KlogNetworkSocketLossV1 {
    pub service_id: u32,
    pub sock_id: u32,
    pub local_port: u16,
    pub queue_kind: u16,
    pub queue_depth: u16,
    pub queue_capacity: u16,
    pub dropped_datagrams: u32,
    pub dropped_bytes: u32,
    pub first_drop_seq: u64,
    pub last_drop_seq: u64,
    pub reason: u32,
}
```

ABI: `abi::klog2::KlogNetworkSocketLossV1`.

A structured NetworkOS loss event that overlaps a live artifact stream interval
makes the artifact verdict `Invalid(NetworkTransportLoss)`. Absence of such an
event is only ArtifactStream completeness evidence; it is never an independent
`networkos.transport.v1` pass.

## Retired RemoteOps Adapter Design Record

The former UDP / JSON-RPC adapter, artifact verbs, KLog2 dump/ack fallback,
host-capture metadata response, and DiagnosticsOS RemoteOps subtree are
caller-zero and physically deleted. They are not a supported diagnostic path.

A future control plane may carry only bounded stream lifecycle commands. It
must use a newly implemented `remoteops.authenticated_channel.v2`
descendant-contained production origin and may never carry bulk frames, claim
host receipt, advance the guest cursor from control fields, or make its own
response acceptance eligible. Until that origin exists, ArtifactStream
completeness depends only on the binary descriptor/frame/ACK lane and its
independently verified artifacts. The superseded V1 QUIC/TLS name is retained
only in historical/caller-zero records.

## Completeness Report
The host reads the stream from the RAM of the paused or running guest and writes
digest-bound `HostAck` records through the live XChan2 ACK lane. The readers are
the initial export of `xtask run` (`xtask/src/cmd/initial_export.rs`) and the
capture workers of the development cycle. They check the guest cursor through
structured KLog2 events. There is no RemoteOps ACK delivery or close verb.

`xtask logs audit` rebuilds the completeness report from the KLog bytes that it
was given. A report made from a copied file can show that the guest emitted
`ArtifactChunkAcked` / `ArtifactStreamCompleted`; it does not show that the host
received the stream, so it stays a diagnostic.

QMP/HMP `pmemsave` and direct RAM snapshots are never a live input.

Guest-side ACK consumption is modeled by
`libos_common::artifact_stream::drain_host_ack_records_into_klog_ring()`. It
drains fixed-binary `HostAck` records from an `ArtifactStreamSharedRingHeaderV1`
and advances the KLog2 consumer cursor only through
`KlogRing::artifact_accept_host_ack()`, after stream id, producer id, committed
offset, and payload digest validation succeed.

The report schema is:

```json
{
  "schema": "kagiroi.klog2.artifact_stream_report.v1",
  "source": "xchan2.artifact_stream",
  "contract": "klog2.artifact_stream.v1",
  "acceptance_eligible": true,
  "verdict": "pass",
  "primary_reason": "not_applicable",
  "stream_count": 1,
  "network_transport_loss_count": 0,
  "network_transport_loss_overlap_count": 0,
  "stream_invalidated_count": 0,
  "ack_rejected_count": 0,
  "digest_mismatch_count": 0,
  "missing_ack_count": 0,
  "streams": [
    {
      "stream_id": "...",
      "producer_id": 0,
      "opened": true,
      "descriptor_verified": true,
      "chunks_published": 1,
      "chunks_acked": 1,
      "completed": true
    }
  ]
}
```

`network_transport_loss_count` is the count of NetworkOS loss events that overlap
an `ArtifactStreamOpened`..`ArtifactStreamCompleted` or
`ArtifactStreamInvalidated` interval. Loss events before a stream opens or after
its terminal event remain visible in `network_transport_loss_total_count` and
`network_transport_loss_outside_stream_count`, but do not invalidate that stream.

`acceptance_eligible=true` requires:
- descriptor verified
- all expected chunks received
- all payload digests verified
- all chunks host-acked
- no sequence gap
- no bad duplicate
- no overlapping NetworkOS transport loss
- no stream reset without `ArtifactStreamInvalidated`

### Development cycle report

`kagiroi.autogenesis.artifact_transport_report.v1` is the report that the
development cycle writes after a live run. The writer must not fill in an
identity or a verdict that the stream did not carry: a missing schema, lane,
producer, verdict or blocking reason is a blocker. `run_id` is required on every
lane, and unknown fields in an accepted report are rejected. The exact fields
are in `crates/autogenesis_core/src/schema.rs`.

## Non-goals
- This contract does not define Wayland lifecycle semantics. That remains `wayland.presentable_surface.v1`.
- This contract does not grant RemoteOps additional policy authority.
- This contract does not use serial.log as an artifact transport.
