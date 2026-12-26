---
doc_id: SPEC-KLOG2-BINARY-TRACE-V1
type: spec
status: active
owner:
  - diagnostics
  - displayos
  - xtask
version: klog2-v1
source_of_truth: docs
applies_to:
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
  - docs/reference/traceability/klog2-event-registry.md
related_tests:
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
supersedes:
  - docs/specs/trace_event_schema_v1.md
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: null
---
# KLog2 Binary Trace v1
最終更新: 2026-07-25 (JST)

## 目的
KLog2 は `serial.log` を primary evidence から外し、runtime / verifier / replay / release gate / AI debug が binary structured event と index を直接読むための物理層である。人間向け text / markdown は後段 render cache であり、source-of-truth ではない。

KLog2 は logging feature ではなく evidence stream である。Kagiroi の authority / readiness / proof / replay / AI-debug の共通 vocabulary を fixed binary record に落とす。

ECK-A3 の causal replay では、KLog2/structured JSONL から復元した `kagiroi.causal_event.v1` chain を acceptance primary truth とする。`serial.log` grep は migration diagnostic fallback であり、same-run `run_id` / `event_id` / `causal_parent` / `trace_id` / `payload_digest` chain の代替にはしない。

## Boundary
- Kernel が emit してよいのは protection / isolation / resource multiplexing / minimal mechanism の primitive event に限る。
- Kernel は B7 success、Wayland role semantics、DBus activation success、GTK action proof、WindowReady semantic verdict、RemoteOps protocol policy を emit しない。
- DisplayOS / OrchestratorOS / DiagnosticsOS / NetworkOS が各 authority event を emit する。

Strict `wayland.presentable_surface.v1` acceptance の terminal は `PresentableSurfaceReady` であり、`WindowReady` は old B7 trace の compatibility record としてのみ読む。`B7_*` reason code も compatibility-only で、new presentable-surface invalid / stop reasons は `PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE`、`PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG`、`PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_USED` などの canonical `PRESENTABLE_SURFACE_*` code を使う。

## Hot Path 禁止事項
producer hot path は次を行わない。

- `format!`
- `String` / `Vec` allocation
- decimal / hex string conversion
- JSON / serde
- compression
- CRC / hash
- global lock
- syscall / IO
- serial write
- hash map lookup
- dynamic schema lookup

producer は single-producer ring へ `reserve slot -> write fixed binary header -> write POD payload -> release commit -> return` のみを行う。

## Runtime Topology
```text
Kernel / DisplayOS / NetworkOS / DiagnosticsOS / OrchestratorOS
  -> per-core / per-service KLog2 rings
  -> async collector / TraceOS / host collector
  -> raw chunks + entity/correlation/gate/blocker indexes
  -> ai-summary.json and optional human render
```

各 ring は原則 single producer / single consumer とする。multi-producer queue を作らず、producer が増える場合は ring を増やす。

## Event Classes
| Class | Semantics | Overflow policy |
|---|---|---|
| `Proof` | WindowReady、Configure/Ack/Commit、NetworkTransportAuthority、GateVerdict、CapabilityReject、SpawnPlan など gate 証跡 | `LosslessOrInvalidate` |
| `Diagnostic` | waitset snapshot、fd readiness、scheduler hint など調査補助 | `LossyWithCounter` |
| `Perf` | high-frequency timing / sampling | `SampledDrop` |
| `Emergency` | panic / fatal / trace loss | `LosslessOrInvalidate` |

Proof-critical event が ring full で書けない場合、writer は可能なら `TraceLoss` event を出し、該当 gate を `invalid` に伝播させる。chunk rotate では、設定済みの frozen chunk slab に未 drain chunk をコピーして producer/consumer ack まで保持する。frozen slot が満杯、または chunk が slot に収まらず上書き loss が避けられない場合は、新 chunk の先頭へ `RingSnapshotBoundary` を出し、旧 chunk seq / 旧 committed offset / observer drain offset / lost byte estimate を残す。silent drop は禁止する。

## Event Headers
```rust
#[repr(C, align(8))]
pub struct KlogEventHeader {
    pub schema_event: u32,
    pub meta: u32,
    pub timestamp_delta: u64,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: u64,
    pub payload_len: u16,
    pub payload_version: u8,
    pub event_class: u8,
    pub aux: u64,
}
```

```rust
#[repr(C, align(8))]
pub struct KlogEventHeaderV2 {
    pub schema_event: u32,
    pub meta: u32,
    pub event_seq: u64,
    pub monotonic_counter_delta: u64,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: Correlation128,
    pub payload_len: u16,
    pub payload_version: u8,
    pub event_class: u8,
    pub aux: u64,
}
```

`schema_event` は upper 8 bits を schema id、lower 24 bits を event id とする。v1 header size は 48 bytes で固定する。`timestamp_delta` は ABI 互換名を維持するが、v1 writer では monotonic event sequence / order delta として扱う。V2 header size は 64 bytes で、chunk flag `KLOG2_CHUNK_FLAG_EVENT_HEADER_V2` が立っている chunk 全体に適用される。V2 は proof order key の `event_seq` と性能分析用の `monotonic_counter_delta` を分離し、correlation を `Correlation128` へ拡張する。Collector は V1/V2 の両方を読み、legacy query 用には V2 correlation の low 64 bits も `correlation_id` として公開する。

## Tiny Event
```rust
#[repr(C, align(8))]
pub struct KlogTinyEvent {
    pub event_id: u16,
    pub source: u8,
    pub flags: u8,
    pub timestamp_delta: u32,
    pub a: u32,
    pub b: u32,
}
```

TinyEvent は scheduler / waitset / perf sample 用であり、proof-critical chain には使わない。

## Chunk Header
```rust
#[repr(C, align(64))]
pub struct KlogChunkHeader {
    pub magic: [u8; 4],          // KLG2
    pub version: u16,
    pub chunk_kind: u16,
    pub chunk_seq: u64,
    pub producer_id: u32,
    pub producer_kind: u16,
    pub flags: u16,
    pub base_counter: u64,
    pub write_offset: u32,
    pub committed_offset: u32,
    pub event_count: u32,
    pub dropped_count: u32,
    pub reserved: [u8; 16],
}
```

`flags & KLOG2_CHUNK_FLAG_EVENT_HEADER_V2 != 0` の chunk は `KlogEventHeaderV2` を使う。未知 flag は collector が fail-closed に parse error として扱う。

Stage 1 は raw event chunk を `.klog` として保存する。archive format は `KlogFileHeader + dictionary chunks + event chunks + index chunks + footer` へ拡張できるが、runtime writer は chunk append だけを知ればよい。

## Frozen Chunk / Ack Cursor

V2 writer は `KlogRing::init_v2_with_frozen_chunks(active, frozen_slab, frozen_slot_len, ...)` で bounded frozen chunk pool を持てる。rotate 時に active chunk の未 drain 範囲が残っている場合、writer は旧 chunk header から committed offset までを空き frozen slot へコピーし、active buffer を新 chunk に切り替える。

Consumer は `KlogConsumerAck { chunk_seq, committed_offset }` を writer へ返す。ack が active chunk を指す場合は active drain cursor を更新し、frozen chunk を指す場合は該当 slot の observed drain offset を更新する。frozen chunk の committed offset まで ack された slot は再利用可能になる。

frozen slot がない、slot 長が不足する、または ack されない frozen chunk で pool が詰まった場合だけ `RingSnapshotBoundary(reason_code=CHUNK_ROTATION_LOSS)` を出す。読み取り位置の更新には必ず対象の `chunk_seq` を渡す。受け入れ判定にはダイジェストを照合した `ArtifactAckV1` を使う。

Runtime cold collectors must drain frozen chunks before the active chunk. Each dumped fragment carries its `chunk_seq` (`q`), offset (`o`), declared total (`t`), next offset (`n`), completion marker (`c`), and source (`src=active|frozen`). A collector that receives multiple complete `q` groups concatenates chunks in `chunk_seq` order; gaps, mixed `q` / non-`q` payloads, or incomplete chunk groups are fail-closed parse errors.

## File Header
```rust
#[repr(C)]
pub struct KlogFileHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub endian: u8,
    pub pointer_width: u8,
    pub schema_hash: [u8; 16],
    pub boot_id: u64,
    pub episode_id: u64,
    pub started_counter: u64,
    pub counter_frequency: u64,
    pub chunk_count: u64,
    pub index_offset: u64,
}
```

`schema_hash` mismatch は fail-closed parse error とする。

## Payload
Payload は `repr(C)` POD のみ許可する。文字列は payload に入れず、static / dynamic dictionary ID を入れる。動的文字列の intern は setup / spawn / manifest parse の cold path で済ませる。

代表 payload:
- `KlogWaylandWindowReady`
- `KlogNetworkTransportAuthority`
- `KlogGateVerdict`
- `KlogTraceLoss`
- `KlogRingSnapshotBoundary`
- `KlogWaylandEdge`
- `KlogShellCommandEdge`
- `KlogAppEffectEdge`

Parser は event id ごとの expected payload size を検証し、mismatch を invalid trace として扱う。

## Indexes
Collector は raw chunks と同時に次の index を生成する。

| Index | Key | Use |
|---|---|---|
| `entities.kidx` / `entities.kidx.bin` | entity id | surface / fd / service の局所 timeline |
| `correlations.kidx` / `correlations.kidx.bin` | correlation id | session / request / gate causal chain |
| `gates.kidx` / `gates.kidx.bin` | gate id | required edge observed / missing / invalid |
| `blockers.kidx` / `blockers.kidx.bin` | blocker code | primary blocker から関連 event offset へ戻る |
| `timeline.kidx` / `timeline.kidx.bin` | timestamp / sequence | render / replay |

AI は raw binary 全体を読まず、index から生成された `ai-summary.json` を読む。

JSON `.kidx` は人間 review と diff 用の schema-tagged view である。Binary companion は ABI で固定した `KlogIndexHeader` + `KlogIndexEventRef[]` とし、magic は `KIX2`、version は `1` である。Verifier / replay / gate は binary `.kidx.bin` を直接読めるようにするが、JSON view と binary companion は同じ raw `.klog` から同時生成されなければならない。

## Gate Semantics
Gate は `serial.log` ではなく KLog2 trace + index を primary evidence として読む。

- `wayland.presentable_surface.v1`: xdg advertise / bind / get_xdg_surface / get_toplevel / configure / ack / commit-after-ack / PresentableSurfaceReady を event id + correlation id で判定する。
- `B7_WINDOW_READY_STRICT`: legacy compatibility alias。old trace 解析では `WindowReady` を互換 terminal として読めるが、strict presentable-surface / release acceptance の source-of-truth には使わない。新規 runtime source-of-truth は `wayland.presentable_surface.v1` と `PresentableSurfaceReady` である。

Proof-critical `TraceLoss` または `RingSnapshotBoundary.reason_code == CHUNK_ROTATION_LOSS` が対象 gate の lane に存在する場合、verdict は `invalid` であり `pass` ではない。

初期実装では次の fail-closed KLog2 gate reader を提供する。

```text
cargo run --package xtask -- logs audit \
  --input out/trace/episode-001 \
  --gate wayland.presentable_surface.v1 \
  --out out/review/presentable-surface-audit-klog2.json \
  --strict
```

## Runtime Emit Status
current runtime emit は owner libOS の structured ring と dedicated ArtifactStream を正とする。

- Wayland B7 ladder: `WaylandGlobalAdvertised` / `WaylandRegistryBind` / `XdgBound` / `GetXdgSurface` / `GetToplevel` / `ConfigureSent` / `AckConfigureSeen` / `CommitAfterAckSeen` / `PresentableSurfaceReady` / `FirstFrameReady`
- DisplaySession authority: `SurfaceCreated` / `WindowRoleAssigned` / `ConfigureSent` / `AckConfigureSeen` / `CommitAfterAckSeen` / `PresentableSurfaceReady` / `FirstFrameReady`
- Shell/application authority: `ShellCommandParsed` / `AppEffectObserved`
- Retired RemoteOps events: `NetworkTransportAuthority` / `LaneFailedClosed` / `RemoteOpsRequest` / `RemoteOpsResponse` / `HostProbeAttempted` / `HostProbeResponseReceived` / `RemoteOpsResponseBlocked` / `RemoteOpsResponseDropped` は unauthenticated historical lineage で current acceptance から除外する
- ArtifactStream authority: `ArtifactStreamOpened` / `ArtifactStreamDescriptorVerified` / `ArtifactChunkPublished` / `ArtifactChunkAcked` / `ArtifactAckRejected` / `ArtifactStreamCompleted` / `ArtifactStreamInvalidated`
- NetworkOS transport loss authority: `NetworkTransportLossObserved` / `NetworkSocketRxQueueOverflow` / `NetworkSocketDatagramDropped` / `NetworkSocketBackpressureEntered` / `NetworkSocketBackpressureExited`

これらは既存 payload layout を壊さないため、Wayland edge 形の event は `KlogWaylandEdge`、`PresentableSurfaceReady` / V1 `WindowReady` は `KlogWaylandWindowReady`、shell/app edge は `KlogShellCommandEdge` / `KlogAppEffectEdge` を使う。DisplayOS が emit する high-level readiness event は libOS authority であり、Kernel event ではない。

V2 chunk header を持つ owner runtime ring では、collector が chunk flag で V1 / V2 event header を判別し、未知 flag を fail-closed parse error とする。current DiagnosticsOS RemoteOps module は security floor だけで、ring dump server を持たない。

旧 RemoteOps event/parser は authenticated response origin を証明しなかったため
削除対象であり、V1 compatibility parser や digest-prefix reconstruction を
acceptance に残さない。将来 `remoteops.authenticated_channel.v2` が生成する event は
descendant-contained execution-domain receipt、exact channel/DiagnosticsOS
generation、authority projection、same-run MAC、terminal completeness を持つ新
contract として定義し、NetworkOS primitive transport readiness や guest
self-report から導出しない。旧 V1 QUIC/TLS 名は
historical/negative/caller-zero 文脈に限定する。

ArtifactStream event は KLog2 / presentable-surface bulk evidence plane の authority として emit する。Payload は `ArtifactStreamDescriptorV1`、`ArtifactChunkFrameV1`、`ArtifactAckV1`、`KlogNetworkSocketLossV1` の固定 ABI record を使う。`ArtifactChunkAcked` は host digest ACK を guest が検証した後だけ emit し、payload generation だけで KLog2 consumer cursor を進めない。NetworkOS loss / backpressure event が stream interval と重なる場合、collector は artifact verdict を invalid にする。

RemoteOps JSON/UDP cold dump、`log_tail`、`klog2_trace_dump` は caller 0 として削除済みで、diagnostic fallback にも復元しない。Primary transport は XChan2 ArtifactStream とし、descriptor、chunk sequence、payload digest、host ACK、host ACK 後の guest cursor advance、loss/invalidation、completeness を全て検証する。host digest ACK 前に guest consumer cursor を進めず、control response、text fragment、serial、screenshot で bulk evidence を代替しない。

## Collection
runtime の記録は、専用の ArtifactStream でホストへ送った raw `.klog` を入力にする。RemoteOps や log-mesh の文字列から `.klog` を作り直さない。`xtask logs query` / `render` / `explain` / `audit` は raw `.klog` を毎回読むので、索引のファイルは作らない。

## Human Render
Human render は後段変換である。

```text
cargo run --package xtask -- logs render --input out/trace/episode-001 --format text --gate wayland.presentable_surface.v1
cargo run --package xtask -- logs render --input out/trace/episode-001 --format markdown --entity surface:12
```

## AI Summary
```text
cargo run --package xtask -- logs explain \
  --input out/trace/episode-001 \
  --gate wayland.presentable_surface.v1 \
  --json-out out/review/ai-summary.json
```

`ai-summary.json` は最低限 `verdict`, `primary_blocker`, `causal_chain`, `not_suspected`, `minimal_files_to_inspect`, `next_probe` を含む。
