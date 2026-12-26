---
doc_id: OPS-RUNBOOK-INDEX
type: runbook
status: active
owner:
  - xtask
  - docs
version: 2026-07
source_of_truth: docs
applies_to:
  - docs/ops/runbooks/**
  - xtask/src/**
  - scripts/**
related_tests:
  - scripts/tests/host_bootstrap_contract_test.py
  - scripts/tests/measure_build_test.py
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/ops.md
validated_at:
  commit: working-tree
  ci_job: local-required
replaced_by: null
generated_from: null
---
# Operations umbrella runbook

This file is the active operations index. The former consolidated appendix and
its direct Cargo/QEMU/host-wrapper commands were removed: current procedures
live in focused runbooks and use one BuildFlightBrokerV1 contract.

## Canonical runbooks

- Dawn の中で Codex を使う: `docs/ops/runbooks/guest-codex-runtime-v1.md`
- Build and run: `docs/ops/runbooks/build-and-run-runbook.md`
- Workflow gates: `docs/ops/runbooks/workflow-gates.md`
- QEMU input: `docs/ops/runbooks/qemu-input-runbook.md`
- Troubleshooting: `docs/ops/runbooks/build-and-run-runbook.md`
- Rollback: `docs/ops/runbooks/rollback-runbook.md`
- RemoteOps: `docs/ops/runbooks/remote-ops-runbook.md`
- External AI reachability probe: `docs/ops/runbooks/external-ai-reachability-probe.md`
- GitHub Actions posture: `docs/ops/runbooks/github-actions-posture.md`
- Making a release, and the repository settings that matter for security: `docs/ops/runbooks/release-publication.md`
- Build cache and compiler wrapper (sccache retired): `docs/ops/runbooks/build-and-run-runbook.md`
- Surface support policy: `docs/ops/policies/surface_matrix.md`
- Interface governance:
  `docs/reference/traceability/interface-governance-matrix.md`
- Interface-governance exceptions:
  `xtask/support/boundary-policy/interface_governance_exceptions.yaml`

## Host entrypoint rule

Every executable broker invocation supplies exactly one execution class:

- `authority-free-local-diagnostic` is native local diagnostic execution.
  Success remains non-acceptance and non-release. The current native backend
  supports macOS/Linux, not Windows/MSYS; Windows-hosted development uses the
  Linux bootstrap and broker inside WSL.
- `descendant-contained` is required for QEMU/live, secret-bearing, strict,
  release, and governed work.

There is no default, inferred class, implicit downgrade, direct Cargo/QEMU
fallback, or retired build wrapper. Until the matching OS execution domain is
active, `descendant-contained` must typed-block before child execution.

## Standard local diagnostics

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed --artifact-dir out/reactor/development-cycle-v1

out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- build-all

out/broker/bin/kagiroi-broker --scope test --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test

out/broker/bin/kagiroi-broker --scope fmt --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo fmt --check
```

These commands can establish development diagnostics only. They cannot close
governed acceptance or release proof.

Test lanes, the compiler wrapper posture, cache statistics, and the dry-run-first KEX CAS
garbage-collection procedure are maintained in
`docs/ops/runbooks/build-and-run-runbook.md`.

## Governed/contained gates

Run boundary-policy through [Contained boundary-policy](workflow-gates.md#contained-boundary-policy).

```bash
out/broker/bin/kagiroi-broker --scope run --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run

out/broker/bin/kagiroi-broker --scope presentable-surface-audit --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- logs audit --input <episode-or-klog> --gate wayland.presentable_surface.v1 --json --strict --out out/review/presentable-surface-audit-current.json
```

Do not substitute a diagnostic class when these commands block.

## Documentation gates

Documentation generation/lint are authority-free local diagnostics. The
boundary-policy gate uses [Contained boundary-policy](workflow-gates.md#contained-boundary-policy).

```bash
out/broker/bin/kagiroi-broker --scope doc-index --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- docgen doc-index

out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- check doc-lint
```

## Evidence policy

Primary runtime/proof evidence is, in order:

1. KLog2 binary trace/episode
2. Contract VM audit JSON
3. presentable-surface/runtime structured stop report
4. Autogenesis structured artifact
5. run manifest
6. text/serial observation only as diagnostic fallback

`serial.log`, grep/regex, screenshots, host stdout, QEMU survival, generated
tool output, Obsidian notes, and Codex self-report do not prove acceptance.
Diagnostic fallback must remain
`role=diagnostic_fallback`, `acceptance_eligible=false`, and
`release_proof=false`.

## Failure posture

- Missing/unknown/duplicate execution class: fix the caller; never add a
  default.
- `blocked=true`: stop and report the typed `blocking_reason` and artifact.
- Timeout or surviving descendant: blocked/failed, never pass.
- Missing structured transition: extend the owning contract/state machine and
  artifact transport before changing scheduling/timing.
- Missing host dependency: rerun the platform setup script, which performs
  bootstrap/install/configuration only.
- LinuxForward uses `ForwardOnly` as its canonical mode. `Mixed` は rollback-only
  and must never be selected as an ambient or automatic fallback.
- Rollback: use `git revert` and the rollback runbook; never erase history.

## Retired host paths

Obsolete build wrappers were deleted with no current caller and no compatibility
shim. Platform setup scripts print canonical broker examples but do not execute
builds, tests, QEMU/live, or governed gates.
