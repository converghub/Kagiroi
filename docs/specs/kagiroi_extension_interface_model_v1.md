---
doc_id: SPEC-KEIM-V1
type: spec
status: draft
owner:
  - improvementd
  - runtime
version: v1
source_of_truth: docs
applies_to:
  - tools/improvementd/**
  - libraryOS/kagiroi_rt/src/**
  - docs/specs/kagiroi_extension_interface_model_v1.md
related_tests:
  - tools/improvementd/src/keim.rs
supersedes: []
validated_at:
  commit: local-eck-s4-keim
  ci_job: local-eck-s4-keim
replaced_by: null
generated_from: null
---
# Kagiroi Extension Interface Model v1

KEIM v1 treats extensions as user-space proposals with explicit resources, forbidden capabilities, a proof contract, a fuel limit, and a trace-bound receipt. Kernel code must not accept an extension by name or policy. Kernel-facing effects must still arrive as tx + witness.

Required manifest fields:
- `required_resources`: non-empty resource names.
- `forbidden_capabilities`: must not contain `kernel_state_write`.
- `proof_contract`: non-empty witness/proof contract label.
- `fuel_limit`: non-zero execution budget.

Required receipt fields:
- `trace_id`: non-zero.
- `proof_digest`: non-zero digest.
- `fuel_used`: less than or equal to `fuel_limit`.

The executable validator lives in `tools/improvementd/src/keim.rs`.
