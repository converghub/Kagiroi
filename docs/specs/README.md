---
doc_id: DOCS-SPECS-CATEGORY
type: category
status: active
owner:
  - docs
  - abi
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/specs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Specs

- 役割: ABI、wire format、契約、固定インターフェースの正規参照
- current canonical:
  - `abi.md`
  - `spawn_kex.md`
  - `artifact_transport_v1.md`
  - `test_strategy_v1.md`
  - `gpu_service_protocol.md`
- 補助仕様:
  - `waitset_v1.md`
  - `scheduling_reservation_v1.md`
  - `perf_protocol_v1.md`
  - `fs_cow.md`
  - `spec_codegen.md`
- その他:
  - `commit_tx_cert_v1.md`
  - `declarative_episode_v1.md`
  - `dev_hotload_v2.md`
  - `evidence_store_v1.md`
  - `external_resident_v1.md`: 外部AIが所有者の許可したTaskへ参加する共通契約
  - `kagiroi_app_lifecycle.md`
  - `kagiroi_capability_manifest_v1.md`
  - `kagiroi_event_substrate_v1.md`
  - `kagiroi_extension_interface_model_v1.md`
  - `klog2_binary_trace_v1.md`
  - `linux_process_registry_v1.md`
  - `progress_engine_v1.md`
  - `remoteops_governance_v1.md`
  - `scheduler_handoff_v1.md`
  - `storage_evidence_v1.md`
  - `trace_event_schema_v1.md`
  - `wayland_minimal_ladder.md`
  - `xchan2_unified_dataplane_v1.md`

この配下は規範仕様に限定する。
`その他` 節は上の分類に入れていない spec の file 名一覧であり、各 spec の status と位置づけは各 file の frontmatter を正とする。
