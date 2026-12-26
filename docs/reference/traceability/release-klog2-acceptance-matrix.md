---
doc_id: REF-RELEASE-KLOG2-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - diagnostics
  - displayos
  - xtask
version: klog2-v1
source_of_truth: docs
applies_to:
  - docs/specs/klog2_binary_trace_v1.md
  - docs/reference/traceability/klog2-event-registry.md
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
related_tests:
  - abi/src/klog2.rs
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/displayos/src/trace/klog2.rs
  - xtask/src/cmd/klog2.rs
supersedes: []
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: docs/specs/klog2_binary_trace_v1.md
---
# KLog2 Acceptance Matrix
最終更新: 2026-05-07 (JST)

KLog2 は binary/indexed evidence を primary data bus にする。初期 slice は仕様・ABI・writer・host tooling を固定し、B7 / DisplayContract / RemoteOps の primary 移行を fail-closed に進めるための土台を作る。

| Acceptance item | Requirement | Required artifact / command | Fail-closed condition | Current evidence | Carry-over |
|---|---|---|---|---|---|
| `Binary primary contract` | KLog2 v1 が event header / chunk / file / dictionary / index / gate / AI summary の source-of-truth contract を持ち、V2 event header は chunk flag で fail-closed に判別できる | `docs/specs/klog2_binary_trace_v1.md` | serial-only gate を primary と主張する、または V2 chunk を V1 と誤読する | V1 spec added; V2 header flag, writer, and collector support added | B7 / DisplayContract / RemoteOps full primary cutover |
| `ABI registry` | event id / actor id / event class / reason code / POD payload が shared ABI にある | `abi/src/klog2.rs`, `cargo test -p abi klog2` | runtime string lookup / dynamic schema lookup が必要 | ABI module added | schema hash generator |
| `Hot path no text` | writer は fixed binary append only で format / alloc / serial / JSON / compression / CRC / global lock を要求しない | `libraryOS/common/src/trace/klog2.rs`, `cargo test -p libos_common klog2` | hot path が String / Vec / formatting / IO を呼ぶ | no_std V1 writer added; `KlogRing::init_v2` writes 64-byte V2 headers without changing the emit hot path contract | Kernel-side writer and TraceOS drain |
| `Trace loss semantics` | proof-critical overflow / chunk rotation loss は counter と `TraceLoss` / `RingSnapshotBoundary` / invalid propagation を持つ | `KlogTraceLoss`, `KlogRingSnapshotBoundary`, `logs explain` invalid verdict | proof drop や undrained old chunk overwrite を silent pass 扱い | writer drop counters, consumer offset, rotation boundary event, and explain invalid handling | gate-specific proof-lane propagation |
| `Index generation path` | raw chunks を parse し entity / correlation / gate / blocker 相当の summary へ変換できる | `cargo run --package xtask -- trace collect --input <trace> --episode <dir>` / `cargo run --package xtask -- trace collect-live --episode <dir>` | AI が raw text 全読みしかできない | `trace collect`, `trace collect-live`, `trace index`, and `trace bundle` write schema-tagged `*.kidx` JSON, `KIX2` binary `*.kidx.bin`, `episode.manifest.json`, `release-evidence.json`, and `ai-summary.json` from binary `.klog` inputs | verifier-side direct binary index queries |
| `Gate direct read` | WPSC / B7 compatibility / display-contract の required edge set を KLog2 trace から fail-closed に判定し、WPSC/B7 と display-contract は same correlation / same surface lineage を要求する。KLog2 collection と XChan2 ArtifactStream completeness は RemoteOps から独立する | `cargo run --package xtask -- logs audit --input out/trace/episode --gate wayland.presentable_surface.v1 --strict` | KLog2 trace loss / missing edge / payload mismatch / lineage mismatch を pass 扱いする、または RemoteOps receipt を KLog2 / ArtifactStream evidence の代替にする | `logs audit`, KLog2-backed `logs wayland-audit --input <*.klog>`, and `display-contract --klog-input` remain current readers; `kagiroi_proof::EvidenceGraph` backs their gate evaluation. Removed `remote-ops audit --input` and the old `out/trace/klog2-live-r3/events.diagnosticsos.autotrim.klog` pass are historical invalidated evidence only and cannot change a current verdict | fresh WPSC / DisplayContract live KLog2 pass; define RemoteOps V2 events only after its descendant-contained production origin exists |
| `DisplayOS runtime emit` | DisplayOS authority emits WPSC / DisplaySession / input route / shell command / app effect edges as fixed binary payloads | `libraryOS/displayos/src/trace/klog2.rs`, `libraryOS/displayos/src/session/mod.rs`, `libraryOS/displayos/src/runtime/tasks/wayland_runtime/ladder.rs` | readiness proof exists only as text, emits only legacy `WindowReady`, or chunk rotation loss is invisible | WPSC ladder, DisplaySession, input-device, focus-route, input-route, ShellCommandParsed, and AppEffectObserved dual-write added; DisplayOS runtime now emits canonical `PresentableSurfaceReady` for Wayland/DisplaySession readiness while V1 `WindowReady` remains a proof/xtask compatibility alias; DisplayOS runtime ring emits V2 event headers, owns a bounded frozen chunk slab, drains frozen chunks before active chunks into log mesh fragments, carries `src` and `q`, and acks successful fragments by `chunk_seq`; `cargo test -p xtask klog2 -- --nocapture`, `cargo run --package xtask -- build-all`, and `cargo run --package xtask -- test` passed. Current binary episode `out/trace/ssot-20260507-klog2-ai-evidence-verify/episode` restores `DisplaySessionCreated`, `InputDeviceReady`, `ShellReady`, and `WaylandGlobalAdvertised`; its RemoteOps authority events are historical only and cannot change a verdict (see `RemoteOps lineage retirement`); strict live audit remains fail-closed with `KLOG2_MISSING_EDGE_WaylandRegistryBind` for WPSC/B7 and `KLOG2_MISSING_EDGE_FocusRouteChanged` for display-contract, not on KLog2 parse loss. | full WPSC / DisplayContract live pass after fresh DisplayOS/Wayland lineage artifact is produced |
| `RemoteOps lineage retirement` | unauthenticated RemoteOps authority/request/response/probe edges cannot satisfy KLog2 or product acceptance; current DiagnosticsOS exposes only the exact zero-effect security floor | `crates/remoteops_auth_protocol/src/lib.rs`, `libraryOS/diagnosticsos/src/remote_ops.rs`, `xtask/tests/remoteops_security_floor_cli.rs` | historical RemoteOps event, serial marker, host probe, response, or receipt changes a KLog2/product verdict | old DiagnosticsOS server/query/send queue and host RemoteOps audit path are caller 0 and removed; canonical floor reports `attempted=false`, `network_write_attempted=false`, `acceptance_eligible=false`, `release_proof=false` | implement `remoteops.authenticated_channel.v2` descendant-contained production origin before defining new runtime events |
| `Human render` | text / markdown / JSON render が可能 | `cargo run --package xtask -- logs render --input <trace> --format text` | human が binary しか読めない | render command added | render cache digest |
| `AI summary` | primary_blocker / causal_chain / not_suspected / minimal_files / next_probe を出せる | `cargo run --package xtask -- logs explain --input <trace> --gate <gate> --json-out out/review/ai-summary.json` | Codex に巨大 serial.log を読ませる | `logs explain` connects gate audit verdict/blocker/missing edges to AI summary; live DisplayContract summary at `out/trace/klog2-display-live-r1/display-contract-ai-summary.json` reports `KLOG2_MISSING_EDGE_FocusRouteChanged` with missing-edge causal nodes and next_probe events | impact-driven probe-plan generation |
| `Migration compare` | text parser と KLog2 parser の verdict drift を検出できる | `cargo run --package xtask -- logs compare --text serial.log --klog out/trace/episode` | verdict drift を見逃す | compare command added | B7 real dual-write |
| `Bench` | writer / collector / query の throughput を測れる | `cargo run --package xtask -- trace bench writer --events 100000 --payload-size 32 --rings 4` | performance regression を測れない | bench commands added; local writer bench 1,000,000 events / 32-byte payload / 4 rings: 16,800,369 events/sec and 1.34 GB/sec; collector bench: 4,108,575 events/sec | baseline storage and CI threshold |
| `Exokernel boundary` | Kernel は primitive event のみを emit し、高水準 Wayland / DBus / GTK / RemoteOps policy を持たない | `docs/specs/klog2_binary_trace_v1.md`, `docs/reference/traceability/klog2-event-registry.md` | kernel semantic leakage | boundary stated in spec and registry | boundary-policy automated check |

## Initial Focus
1. KLog2 spec / registry / acceptance matrix
2. ABI fixed IDs and POD payloads
3. no_std writer
4. host parser / render / query / explain / bench / compare
5. B7 dual-write runtime emit and KLog2 primary gates
6. live drain / host dump for DisplayOS and DiagnosticsOS rings
