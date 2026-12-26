---
doc_id: REF-RELEASE-0-3-0-ACCEPTANCE
type: reference
status: active
owner:
  - docs
  - architecture
version: 0.3.0
source_of_truth: docs
applies_to:
  - docs/reference/traceability/**
  - docs/plans/releases/**
  - xtask/src/cmd/boundary_policy.rs
  - xtask/support/boundary-policy/**
related_tests:
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: generated
  ci_job: xtask-doc-index
replaced_by: null
generated_from: cargo run --package xtask -- docgen doc-index
---

# Roadmap 0.3.0 Acceptance Matrix

この文書は `cargo run --package xtask -- docgen doc-index` で更新される generated reference です。`0.3.0` closeout の required item と residual debt budget を同じ表で追跡します。

| Acceptance item | Requirement | Evidence | Status | Carry-over |
|---|---|---|---|---|
| `boundary budget` | release budget が category ごとの `baseline_total` と `target_total` を持ち、`xtask check boundary-policy` が target compare で fail-closed になる | `xtask/support/boundary-policy/release_budgets.yaml`, `xtask/src/cmd/boundary_policy.rs`, `docs/plans/releases/0.3.0-boundary-freeze-default.md` | required | `0.4.0+` は category ごとの burn-down 継続 |
| `ForwardOnly default` | `kernel-linux-personality-disabled + forward_only` の default knobs と dedicated exokernel-only evidence lane を維持し、main CI 全体は hybrid compatibility gate を併走させる。`Mixed` / `LegacyOnly` は rollback-only に限定する | `.github/workflows/xtask-ci.yml`, `docs/architecture/as-is/architecture.md`, `docs/architecture/as-is/orchestrator.md`, `docs/ops/runbooks/ops.md` | required | `0.7.0` で evidence lane/probe を固定し、primary promotion は `0.10.0` へ carry-over |
| `service -> linux_compat` | living service surface 上の direct edge を budget 管理し、新規 direct manifest edge は target-specific dependency table と `workspace = true` 継承を含む manifest/path dependency 監査で fail-closed に止める | `xtask/support/boundary-policy/service_linux_compat_file_counts.txt`, `xtask/support/boundary-policy/service_linux_compat_cargo_counts.txt`, `xtask/src/cmd/boundary_policy.rs`, `docs/architecture/as-is/runtime.md` | required | `0.7.0` で burn-down 継続 |
| `forbidden residual debt` | `ALLOW_UNSIGNED` / implicit root namespace / owner cutover / runtime-IPC closure の carry-over 境界を release contract で固定する | `docs/plans/releases/0.3.0-boundary-freeze-default.md`, `docs/plans/roadmap.md` | required | `0.4.0`, `0.5.0`, `0.6.0` |

## Release Budget Snapshot

| Category | Label | Baseline | Target | Carry-over | Residual debt |
|---|---|---|---|---|---|
| `allow_unsigned` | `ALLOW_UNSIGNED hotspots` | `14` | `14` | `0.4.0` | `strict sandbox mainline へ送る暫定 posture を 0.3.0 では増やさず固定する` |
| `kernel_linux_personality` | `kernel linux personality freeze` | `19842` | `19842` | `0.7.0` | `fixed kernel compat root set から mod/path/include で到達する surface を target compare で固定し、増加を fail-closed に止める` |
| `root_namespace` | `NamespaceId::root() hotspots` | `77` | `74` | `0.4.0` | `implicit root namespace の reject mainline は 0.4.0 に送るが 0.3.0 では baseline=77 / target=74 の target compare で固定する` |
| `service_linux_compat` | `service->linux_compat direct refs` | `0` | `0` | `0.7.0` | `living service surface 上の direct edge を target compare で固定し、新規 direct manifest edge は fail-closed に止める` |

## Notes

- `boundary budget` は ceiling-only ではなく、manifest total と actual total の両方を `baseline_total` / `target_total` で照合する。
- `ForwardOnly default` の証跡は main CI 全体の pin ではなく、default knob + dedicated `exokernel-only` evidence lane + rollback-only docs contract の組み合わせとして扱う。`0.7.0` では evidence lane/probe までを固定し、daily/PR lane の primary 化は `0.10.0` carry-over である。
- `service -> linux_compat` residual debt は active module graph 上の living surface に限定し、target-specific dependency table と `workspace = true` 継承を含む manifest/path dependency 監査で新規 direct edge を止める。orphan flat file は budget へ含めない。
- `common` / `kagiroi_rt` freeze は部分 facade ではなく、public module と正規化済み statement-level の module `pub` surface、multi-line `pub use` を含む `lib.rs` facade statement の drift を generated baseline で固定する。
