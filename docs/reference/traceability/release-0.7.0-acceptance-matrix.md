---
doc_id: REF-RELEASE-0-7-0-ACCEPTANCE
type: reference
status: retired
owner:
  - docs
  - architecture
  - linux_compat
version: 0.7.0
source_of_truth: docs/plans/releases/0.7.0-linux-personality-evidence-lane.md
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - docs/architecture/target/linux_personality_v2.md
  - docs/ops/runbooks/ops.md
  - libraryOS/linux_compat/**
  - xtask/src/cmd/boundary_policy.rs
related_tests:
  - libraryOS/linux_compat/tests/compat_l0_contract.rs
  - libraryOS/linux_compat/tests/compat_l1_contract.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: review-bundle-provenance
  ci_job: historical-local-xtask-gates-pre-review
replaced_by: PLAN-LINUX-PROCESS-LIFECYCLE-TRANSPORT-V1-2026-07-19
generated_from: null
---

# 0.7.0 Acceptance Matrix — retired historical lanes

この matrix は `0.7.0` の historical closeout を追跡する。削除済み host-generated alias を operational command または current acceptance evidence として再公開しない。

| Item | Current classification | Current gate / artifact | Fail-closed condition | Carry-over |
| --- | --- | --- | --- | --- |
| L0/L1 unit contract | implementation regression only | broker 経由の `compat_l0_contract` / `compat_l1_contract` | test failure、broker blocked、unit result を live support と overclaim | live process lifecycle |
| Former aarch64 serial scenarios | retired / non-executable / non-acceptance | なし (`acceptance_eligible=false`, `release_proof=false`) | alias / generator / text-marker acceptance の復元 | なし。置換は structured contract |
| Kernel-disabled probe | build/test drift only | broker 経由 build/test + exact source boundary | runtime semantics、lifecycle registration、support success と overclaim | production lifecycle origin |
| Recovery text markers | diagnostic history only | なし。grep / FIFO / serial は acceptance 不可 | text marker だけで rollback / recovery complete と判定 | typed invalidation / rollback receipt |
| Source boundary | current regression guard | `scripts/kagiroi_build_broker.sh --scope boundary-policy --timeout-secs <n> -- cargo run --package xtask -- check boundary-policy` | Kernel への high-level Linux policy backflow、service direct-edge growth | residual compat burn-down |
| Live lifecycle | blocked | `docs/plans/linux-process-lifecycle-transport-v1.md` | exact endpoint / generation / ACK / permit / invalidation / same-run completeness の欠落 | `execution_lifecycle.v1` implementation |

## Proof boundary

- Former serial scenario identifiers may appear only as retired historical names.
- No former command is executable documentation.
- Unit tests and build probes are not live guest evidence.
- `serial.log`, FIFO, screenshot, host report, QEMU survival, and agent self-report remain `acceptance_eligible=false`.
- Governed strict release input is absent; `release_proof=false`.
