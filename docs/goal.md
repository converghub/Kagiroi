---
about_this_page: "検査の道具が読む長期の構想です。完成の報告ではありません。説明は表の下にあります。 / Input for a checker: a long-term plan, not a report of finished work. See the note below this table."
doc_id: GOAL-KAGIROI-BOTTOM-UP-AI-EVIDENCE-CARRYING-OS-V1
type: goal
status: active_proposal_release_proof_false_until_strict_governed_verification
title: Kagiroi Bottom-Up AI / Evidence-Carrying Autogenesis OS Goal
owner:
  - architecture
  - kernel
  - abi
  - proof
  - autogenesis
  - xtask
  - diagnosticsos
  - storageos
  - memoryos
  - networkos
  - orchestratoros
version: v2026-06-15-bottom-up-ai-autogenesis-os
roadmap_span: v3.10-v5.0
major_epoch: 4
active_track: bottom-up-ai-evidence-carrying-autogenesis-os
active_goal_id: GOAL-KAGIROI-BOTTOM-UP-AI-EVIDENCE-CARRYING-OS-V1
active_goal_parent_id: GOAL-KAGIROI-GLOBAL-OVERWHELMING-IMPROVEMENTS-CLOSURE-V1
active_goal_title: Bottom-Up AI Evidence-Carrying Autogenesis OS
active_goal_status: active_proposal
active_goal_updated_at: 2026-08-28
active_goal_pre_maturity_compatibility_policy: canonical_typed_contract_first_delete_obsolete_legacy_paths_no_compatibility_acceptance_without_explicit_product_need
active_execution_goal_id: GOAL-KAGIROI-DESKTOP-USABLE-20260927
active_execution_goal_path: docs/goals/desktop-usable-20260927.md
active_execution_goal_status: active
active_execution_goal_parent_id: GOAL-KAGIROI-BOTTOM-UP-AI-EVIDENCE-CARRYING-OS-V1
active_execution_goal_current_phase: desktop_1_ack_boundary_then_2_iommu_input_3_gtk_4_gpu_storage
active_execution_goal_current_work_item: desktop_2_iommu_endpoint_domain_input
active_execution_goal_primary_blocker: iommu_protection_conditions_not_met
active_execution_goal_evidence_root: out/review/desktop-usable-20260927
active_goal_current_phase: p16_release_strict_bottom_up_ai_product_envelope
active_goal_current_review_lineage_phase: official_codex_cli_actual_initial_image_foundation_plus_remoteops_security_reopen_and_fresh_authenticated_replay_pending
active_goal_primary_blocker: p16_governed_release_inputs_missing
active_goal_guest_codex_current_runtime_blocker: remoteops_exact_consumer_and_authenticated_same_run_response_transport_security_foundation_pending_then_producer_isolated_spsc_exact_attenuated_page_eventtx_target_projection_unavailable_then_execution_lifecycle_bind_prepared_output_and_service_admission_unconnected_then_initial_image_foundation_broader_verification_and_iommu_integration_then_production_execution_lifecycle_transport_origin_zero_spawn_producer_isolated_transport_v3_not_cut_over_a42_clone_thread_and_direct_create_facade_atomic_cutover_owned_nr94_mutator_fences_authorized_wait_reap_fault_fatal_signal_roots_not_connected
active_goal_progress: 16/16
active_goal_progress_percent: 100.00
active_goal_progress_scope: product_implementation_checklist_only
active_goal_required_evidence_root: out/review/bottom-up-ai-evidence-os-v1
release_proof: false
acceptance_eligible: false
codex_may_generate: true
codex_may_approve: false
direct_merge: false
source_of_truth: docs/goal.md
applies_to:
  - docs/goal.md
  - docs/README.md
  - docs/specs/**
  - docs/plans/**
  - docs/reference/**
  - docs/ops/runbooks/**
  - Cargo.toml
  - apps/codex_app_server/**
  - abi/src/**
  - crates/autogenesis_core/**
  - crates/kagiroi_proof/**
  - crates/kagiroi_kxps/**
  - kernel/src/**
  - libraryOS/common/**
  - libraryOS/kagiroi_rt/**
  - libraryOS/orchestratoros/**
  - libraryOS/diagnosticsos/**
  - libraryOS/storageos/**
  - libraryOS/memoryos/**
  - libraryOS/networkos/**
  - libraryOS/linux_compat/**
  - libraryOS/windows_compat/**
  - tools/improvementd/**
  - tools/mcp_bridge/**
  - xtask/src/cmd/**
  - xtask/support/**
  - tests/property/**
related_tests:
  - out/broker/bin/kagiroi-broker --scope goal-audit --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- goal audit --goal docs/goal.md
  - out/broker/bin/kagiroi-broker --scope xtask-goal-audit-tests --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package xtask goal_audit
  - out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- check doc-lint
  - out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
supersedes:
  - GOAL-KAGIROI-GLOBAL-OVERWHELMING-IMPROVEMENTS-CLOSURE-V1 when accepted by human/governed gate
validated_at:
  commit: pending-bottom-up-ai-goal-adoption
  ci_job: pending-bottom-up-ai-goal-audit
replaced_by: null
generated_from: chatgpt-2026-06-15-bottom-up-ai-peer-reviewed-implementation-goal
---

> **この文書には長期目標と過去の検査記録を残しています。** 現在の `check` は `goal-current` で目標と進行中の作業の対応を確認します。
> `active_goal_progress: 16/16` と `100.00` は、長期目標を分けた 16 項目について、
> ホスト側の検査と記録の形式が 2026年6月にそろったことを示します。OS 全体の進捗率とは別の値です。
> 本文の「passed」は当時のホストでの結果です。起動した OS での動作や公開の可否は別に確かめる必要があります。
> `related_tests` と本文のコマンド例には廃止した `xtask goal audit` などが含まれます。現在の手順は[検査の手引き](ops/runbooks/workflow-gates.md)を参照してください。
> いま何が動くかは [STATUS.md](../STATUS.md)、これからの方針は[開発方針とロードマップ](plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md)を見てください。

> **This document records long-term goals and historical results.** Today, `check` uses `goal-current` to verify the link between the product goal and the active work.
> `active_goal_progress: 16/16` and `100.00` count the 16 parts of the plan that had host-side checks
> and record formats in June 2026. These numbers measure the coverage of that plan.
> “Passed” refers to host checks at the time. Guest behavior and release approval require separate evidence (`release_proof: false`).
> The `related_tests` entries and examples include retired commands such as `xtask goal audit`. See the [current workflow](ops/runbooks/workflow-gates.md).
> For what works today, read [STATUS.md](../STATUS.md).

# Kagiroi Bottom-Up AI / Evidence-Carrying Autogenesis OS Goal

デスクトップを使える状態にする作業の条件は、[desktop-usable goal](goals/desktop-usable-20260927.md) の「継承条件A–G/GT1」にまとめている。

## 0. Objective

Kagiroi must become a **bottom-up AI operating substrate**: AI capability must not be treated as a single prompt, a chat loop, a UI feature, or a hosted model wrapper. Kagiroi must instead construct AI capability from operating-system primitives:

```text
hardware resource
  -> capability
  -> lease
  -> trace_id
  -> xchan2 message
  -> KLOG3 causal event
  -> state-domain snapshot
  -> semantic checker
  -> proof-carrying transition
  -> deterministic replay
  -> evidence object
  -> regression memory
  -> skill capsule
  -> curriculum item
  -> governed autogenesis episode
```

The target is not merely “AI on Kagiroi.” The target is **Kagiroi as the proof-bound substrate in which agents, tools, memories, policies, accelerators, and self-improvement loops can be composed safely from below**.

This goal intentionally excludes UI/UX improvement except where DisplayOS artifacts are used as non-authoritative evidence lanes. Screenshots, serial logs, host-only smokes, Codex self-report, benchmark-only score wins, and fast-path artifacts remain review context only. They must not become release proof.

## 1. Definition of Bottom-Up AI in Kagiroi

Bottom-up AI means that intelligent behavior emerges from verifiable low-level mechanisms rather than from unbounded agent authority.

### 1.1 First-class objects

Kagiroi must promote the following to first-class operating-system objects:

```text
AgentEpisode
PolicyToken
WorkItem
SkillCapsule
ToolCapsule
EvidenceObject
StateDomain
SemanticChecker
ProvenanceInvariant
CandidateReplay
CapabilityGraph
TrustGraph
PreferenceGraph
ExperienceGraph
MemoryObject
XpuTask
XChan2Stream
Klog3CausalTrace
StorageCommitWitness
MutationWitness
RollbackAnchor
GovernedApproval
```

### 1.2 Bottom-up AI execution equation

A mutation or agent action is promotable only if:

```text
Promote(action) :=
  peer_reviewed_or_local_claim_bound(action.research_claims)
  && policy_token_valid(action.policy)
  && cap_graph_allows(action.actor, action.effect)
  && state_domain_checker_passes(action.pre_state, action.post_state)
  && proof_carrying_tx_valid(action.tx, action.cert)
  && deterministic_replay_reproduces(action)
  && evidence_store_recoverability_holds(action.evidence)
  && klog3_causal_graph_has_required_edges(action.trace_id)
  && negative_corpus_not_hit(action)
  && rollback_anchor_valid(action)
  && governed_approval_bound_when_release_scope(action)
```

No individual LLM output, tool output, benchmark score, screenshot, or self-report can satisfy this equation alone.

## 2. Non-negotiable invariants

1. **Kernel must not contain AI policy.** Kernel performs only protection, secure multiplexing, secure binding, visible revocation, and local verification of proof-carrying transactions.
2. **All complex synthesis lives in user space.** LLM reasoning, invariant search, symbolic repair, program optimization, scenario generation, semantic checker derivation, and curriculum growth belong to ProofOS / OrchestratorOS / SimulationOS / AgentWorkspaceOS / xtask.
3. **Codex may propose; Codex may not approve.** Codex-class agents may generate work items, plans, patches, tests, candidate bundles, and research bindings. They cannot grant release proof, direct merge, governed approval, or unbounded authority.
4. **Memory is not truth without provenance.** Memory objects must carry source digest, staleness epoch, trust scope, revocation state, and retrieval evidence.
5. **Trust is not authorization.** TrustGraph and score reports may rank candidates but must not replace CapabilityGraph, PolicyToken, or GovernedApproval.
6. **Preference is not permission.** User preference may influence ranking but cannot mutate protected state without capability and policy witness.
7. **Tool output is not proof.** Tool calls require ToolCapsule manifests, effect ledgers, deterministic replay where applicable, and post-state evidence.
8. **No paper claim becomes acceptance directly.** Peer-reviewed research can justify a workstream, but Kagiroi acceptance is always an internal artifact, verifier, negative corpus, and receipt.
9. **Fast path is never product release proof.** Fast-interactive Autogenesis may accelerate local review, but release approval requires fresh governed inputs and independent verification. The original plan specified `release verify --strict`.
10. **Every privileged state transition is proof-carrying or rejected.** No privileged mutation can enter the primary lane without `tx + cert + receipt + replay/refutation path`.
11. **Project memory stays workspace-local.** Any continuity packet lives under `.agents/project_packets/Kagiroi/`; external cloud-backed fallback is forbidden, and continuity content is never SSOT, proof authority, authorization, governed approval, or release acceptance evidence.

## 3. Peer-reviewed research ledger for bottom-up AI

The following research inputs are allowed as technical inspiration because they are peer-reviewed or accepted in peer-reviewed venues. Each input must be translated into Kagiroi-owned artifacts and verifiers before it can affect acceptance.

| ID | Research input | Venue / status | Kagiroi implementation translation | Acceptance artifact |
| --- | --- | --- | --- | --- |
| R-AI-01 | ReAct: reasoning and acting interleaving | ICLR 2023 | `AgentActionTraceV1`: interleave hypothesis, observation, tool call, exception handling, and receipt | `react_action_trace_verdict.json` |
| R-AI-02 | Toolformer: self-supervised tool-use learning | NeurIPS 2023 | `ToolCapsuleV1` + `ToolUseSelfAnnotationV1`; tool discovery remains proposal-only until KEIM verified | `tool_capsule_intake_report.json` |
| R-AI-03 | Voyager: lifelong skill library, automatic curriculum, self-verification | TMLR accepted; ICLR 2025 journal track certification | `SkillCapsuleV1`, `ScenarioForgeV1`, `CurriculumFrontierV1`, `SelfVerificationReceiptV1` | `skill_library_growth_ledger.json` |
| R-SYS-01 | Basilisk: provenance invariants for protocol proofs | OSDI 2025, Best Paper | `ProvenanceInvariantOS`: derive local invariants from KLOG3/StateDomain transitions | `provenance_invariant_bundle.json` |
| R-SYS-02 | T2C: deriving semantic checkers from tests | OSDI 2025 | `SpecCheckOS`: transform tests and negative corpus into runtime semantic checkers | `semantic_checker_derivation_report.json` |
| R-SYS-03 | PoWER: preconditions on writes enforcing recoverability | OSDI 2025, Distinguished Artifact | `StorageCommitWitnessV1`: write APIs require recoverability preconditions | `storage_commit_witness_report.json` |
| R-SYS-04 | KRR: efficient kernel record replay | OSDI 2025 | `DiagnosticsOS CausalReplayGateV1`: record/replay at kernel/LibOS/evidence boundary | `causal_replay_verdict.json` |
| R-SYS-05 | EIM + bpftime: safe efficient application extensions | OSDI 2025 | `KEIM`: Kagiroi Extension Interface Model for tools, skills, and self-improvement modules | `keim_extension_verdict.json` |
| R-SYS-06 | Omniglot: safe Rust interaction with foreign libraries | OSDI 2025, Best Paper | `ForeignBoundaryOS`: C ABI / Linux / Windows / foreign library isolation and validation | `foreign_boundary_receipt.json` |
| R-SYS-07 | DeCl: deterministic sandbox for untrusted machine code | OSDI 2025 | `DeterministicCandidateSandboxV1` for patch tests, tool execution, and replay | `deterministic_replay_verdict.json` |
| R-SYS-08 | RxBisect: decoupled NIC Rx rings | OSDI 2025 | `xchan2` dual-ring design: ownership ring + delivery/completion ring | `xchan2_ring_oracle_report.json` |
| R-SYS-09 | XSched: preemptive scheduling for diverse XPUs | OSDI 2025 | `XpuServicePlaneV1` with XQueue and proof-carrying XPU submit | `xpu_submit_witness_report.json` |
| R-SYS-10 | Quake: adaptive vector indexing | OSDI 2025 | `MemoryOS CausalVectorIndexV1`: dynamic retrieval index for provenance-bound memory | `memory_retrieval_recall_latency_report.json` |
| R-SYS-11 | FineMem: fine-grained RDMA disaggregated memory | OSDI 2025 | `MemoryTierRemoteV1`: RDMA/far-memory simulation and later hardware backend | `tiered_memory_migration_receipt.json` |
| R-SYS-12 | Tigon: CXL pod database | OSDI 2025 | `CxlMemoryTierModelV1` and shared-memory transaction witness | `cxl_tier_model_report.json` |
| R-SYS-13 | FuseLink: GPU communication over multiple NICs | OSDI 2025 | `XpuNetFabricV1`: GPU/NIC route witness and backpressure for model serving/training | `xpu_net_fabric_report.json` |
| R-SYS-14 | KPerfIR: compiler-centric GPU performance tooling | OSDI 2025 | `XpuPerfIRV1`: profiling as compiler-pass artifact, not host-only benchmark | `xpu_perf_ir_receipt.json` |
| R-SYS-15 | Mirage: multi-level tensor superoptimizer | OSDI 2025 | `TensorPlanProposalV1`: optimization proposals must carry equivalence and benchmark evidence | `tensor_plan_proposal_report.json` |
| R-SYS-16 | QiMeng-Xpiler: neural-symbolic tensor transcompilation | OSDI 2025 | `TensorTranspileCandidateV1`: LLM-assisted codegen plus symbolic repair in sandbox | `tensor_transpile_replay_report.json` |
| R-SYS-17 | BlitzScale: fast live LLM autoscaling | OSDI 2025 | `ModelServiceScalerV1`: layer-level live migration and O(1) host caching policy | `model_scaler_receipt.json` |
| R-SYS-18 | TRAINCHECK: proactive checks for silent DL training errors | OSDI 2025 | `TrainingInvariantCheckerV1`: training jobs emit invariant ledgers | `training_invariant_report.json` |
| R-SYS-19 | NanoFlow: intra-device overlap for LLM serving | OSDI 2025 | `NanoBatchSchedulerV1`: XPU queue policy for concurrent resource overlap | `nanobatch_scheduler_report.json` |
| R-SYS-20 | PipeThreader: software-defined DNN pipelining | OSDI 2025 | `DnnPipelinePlanV1`: software pipeline schedule as proof-carrying XPU plan | `dnn_pipeline_receipt.json` |
| R-SYS-21 | DecDEC: low-bit LLM quantization with dynamic residual correction | OSDI 2025 | `LocalModelMemoryPolicyV1`: CPU/GPU residual fetch witness and quality/latency ledger | `local_model_quantization_report.json` |
| R-SYS-22 | LITESHIELD: userspace microkernel services for secure containers | ATC 2025 | `LibOSIsolationEnvelopeV1`: composable user-space services with reduced host interface | `libos_isolation_receipt.json` |
| R-SYS-23 | KRYPTON: performance-aware GPU sharing with isolation | ATC 2025 | `GpuShareIsolationPolicyV1`: future hardware lane for isolated GPU sharing | `gpu_share_isolation_report.json` |

A paper record is invalid if it lacks venue, year, peer-review status, source URL, Kagiroi mapping, artifact mapping, and negative-corpus mapping.

## 4. Target architecture

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ Host / Developer / Governed Release Operator                                │
│                                                                              │
│  Codex-class agents                                                           │
│    ├─ propose work items                                                      │
│    ├─ generate research-to-PR plans                                           │
│    ├─ create patch candidates                                                 │
│    └─ request bounded actions                                                 │
│                                                                              │
│  xtask / ProofOS                                                              │
│    ├─ research audit                                                          │
│    ├─ proof-surface audit                                                     │
│    ├─ semantic checker derivation                                             │
│    ├─ deterministic replay                                                    │
│    ├─ release-strict verification                                             │
│    └─ negative corpus execution                                               │
└──────────────────────┬───────────────────────────────────────────────────────┘
                       │ evidence-bound protocols only
┌──────────────────────▼───────────────────────────────────────────────────────┐
│ Kagiroi guest                                                                 │
│                                                                              │
│  Exokernel / ordinance kernel                                                 │
│    ├─ protection / isolation / secure binding                                 │
│    ├─ capability graph verification                                           │
│    ├─ lease / revoke / deadline upcall                                        │
│    ├─ IOMMU / DMA bounds                                                      │
│    └─ verify(tx, cert) only                                                   │
│                                                                              │
│  Library OS plane                                                             │
│    ├─ OrchestratorOS: episodes, policy tokens, gates                          │
│    ├─ AgentWorkspaceOS: worktrees, caches, tools, secrets, evidence roots     │
│    ├─ DiagnosticsOS: KLOG3, causal replay, semantic failure classification    │
│    ├─ StorageOS: verified evidence store and recovery preconditions           │
│    ├─ MemoryOS: provenance memory, vector index, tiered memory                │
│    ├─ NetworkOS: xchan2 / QUIC / RemoteOps governance                         │
│    ├─ SimulationOS: deterministic replay, scenario forge, digital twin        │
│    ├─ MCPOS: tool/skill extension lifecycle                                   │
│    ├─ FutureOS: XPU service plane and model serving substrate                 │
│    └─ PersonalityOS: Linux/Windows foreign boundary, no kernel policy backflow│
└──────────────────────────────────────────────────────────────────────────────┘
```

## 5. Required new Rust/API surfaces

### 5.1 Universal proof-carrying transition v2

```rust
pub enum TxKindV2 {
    MapTx,
    CapGraphTx,
    IommuTx,
    DmaTx,
    EventTx,
    SchedReservationTx,
    StorageCommitTx,
    EvidenceAppendTx,
    AgentMutationTx,
    ToolInvocationTx,
    SkillRegistrationTx,
    MemoryMutationTx,
    XpuSubmitTx,
    ModelServingTx,
}

pub struct CertHeaderV2 {
    pub schema: &'static str,
    pub tx_kind: TxKindV2,
    pub tx_hash: Hash256,
    pub constitution_hash: Hash256,
    pub state_domain: StateDomainId,
    pub witness_kind: WitnessKindV2,
    pub proof_epoch: u64,
    pub issuer: PrincipalId,
    pub trace_id: TraceId,
}

pub struct CommitReceiptV2 {
    pub accepted: bool,
    pub reason: VerdictCode,
    pub pre_state_digest: Hash256,
    pub post_state_digest: Hash256,
    pub cert_digest: Hash256,
    pub klog3_trace_ref: EvidenceRef,
    pub rollback_anchor: Option<RollbackAnchorRef>,
    pub release_proof: bool,
}
```

Kernel API must be shaped as:

```rust
fn sys_exo_commit_v2(tx_ptr: UserPtr<TxEnvelopeV2>, cert_ptr: UserPtr<CertEnvelopeV2>) -> CommitReceiptV2;
```

Kernel must not perform proof search. It only validates shape, hash binding, capability authority, lease freshness, bounds, and local witness constraints.

### 5.2 Research ledger schema

```rust
pub struct ResearchRecordV1 {
    pub id: ResearchId,
    pub title: String,
    pub venue: String,
    pub year: u16,
    pub peer_reviewed: bool,
    pub source_url: String,
    pub claim_summary: String,
    pub kagiroi_mapping: String,
    pub affected_paths: Vec<String>,
    pub required_artifacts: Vec<String>,
    pub negative_corpus: Vec<String>,
    pub acceptance_command: String,
    pub release_proof: bool,
}
```

### 5.3 Declarative episode schema

```rust
pub struct DeclarativeEpisodeV1 {
    pub episode_id: EpisodeId,
    pub goal_id: GoalId,
    pub workspace_id: WorkspaceId,
    pub actor: PrincipalId,
    pub allowed_mutations: Vec<PathScope>,
    pub denied_mutations: Vec<PathScope>,
    pub required_evidence: Vec<EvidenceRequirement>,
    pub required_negative_corpus: Vec<NegativeCaseId>,
    pub policy_token: PolicyTokenRef,
    pub rollback: RollbackPolicy,
    pub direct_merge: bool,
    pub release_proof: bool,
}
```

### 5.4 Skill and tool capsules

```rust
pub struct ToolCapsuleV1 {
    pub tool_id: ToolId,
    pub version: SemVer,
    pub effect_class: EffectClass,
    pub input_schema_digest: Hash256,
    pub output_schema_digest: Hash256,
    pub capability_requirements: Vec<CapabilityRequirement>,
    pub network_policy: NetworkPolicy,
    pub secret_policy: SecretPolicy,
    pub deterministic_required: bool,
    pub rollback_required: bool,
    pub fuel_limit: u64,
    pub witness_requirements: Vec<WitnessRequirement>,
}

pub struct SkillCapsuleV1 {
    pub skill_id: SkillId,
    pub source_digest: Hash256,
    pub learned_from_episode: EpisodeId,
    pub preconditions: Vec<StatePredicate>,
    pub effects: Vec<EffectClaim>,
    pub validation_command: String,
    pub replay_ref: EvidenceRef,
    pub revocation_epoch: u64,
}
```

### 5.5 Memory object schema

```rust
pub struct MemoryObjectV1 {
    pub memory_id: MemoryId,
    pub kind: MemoryKind,
    pub source_digest: Hash256,
    pub source_ref: EvidenceRef,
    pub provenance_chain: Vec<EvidenceRef>,
    pub created_at_mono_ns: u64,
    pub staleness_epoch: u64,
    pub revocation_epoch: u64,
    pub trust_scope: TrustScope,
    pub retrieval_index_ref: Option<EvidenceRef>,
    pub truth_status: TruthStatus,
}
```

`truth_status=Accepted` requires source-of-truth binding. Retrieved memory defaults to `Candidate`, never `Accepted`.

### 5.6 XPU service plane

```rust
pub struct XpuSubmitTxV1 {
    pub xqueue_id: XQueueId,
    pub actor: PrincipalId,
    pub model_or_kernel_ref: EvidenceRef,
    pub memory_regions: Vec<DmaRegionRef>,
    pub fences: Vec<FenceRef>,
    pub priority: SchedulingPriority,
    pub deadline_ns: u64,
    pub compute_budget: ComputeBudget,
    pub trace_id: TraceId,
}

pub struct XpuSubmitWitnessV1 {
    pub iommu_domain_ok: bool,
    pub dma_bounds_ok: bool,
    pub capgraph_ok: bool,
    pub lease_ok: bool,
    pub fence_order_ok: bool,
    pub preemption_point_ok: bool,
    pub rollback_or_kill_ok: bool,
    pub performance_counter_ref: EvidenceRef,
}
```

## 6. Workstreams and completion contracts

### P0. Research Ledger and Goal Governance

Intent: prevent unverified paper claims, outdated claims, or agent self-report from becoming implementation authority.

Implementation:

```text
docs/specs/bottom_up_ai_research_governance_v1.md
docs/reference/research-ledger/bottom-up-ai-v1.json
xtask/src/cmd/research_audit.rs
crates/autogenesis_core/src/research.rs
```

Artifacts:

```text
research-ledger.json
research-audit-report.json
paper-claim-to-artifact-matrix.json
invalid-research-claim-negative-report.json
```

Negative cases:

```text
arxiv_only_marked_peer_reviewed
missing_venue
missing_year
missing_source_url
claim_without_kagiroi_mapping
claim_without_acceptance_artifact
paper_claim_marked_release_proof
research_score_promoted_to_authority
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope research-audit-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- research audit \
  --ledger docs/reference/research-ledger/bottom-up-ai-v1.json \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/research \
  --strict
```

Result of the host-side check (June 2026): **P0 passed**.

Evidence:

```text
out/review/bottom-up-ai-evidence-os-v1/research/research-ledger.json
out/review/bottom-up-ai-evidence-os-v1/research/research-audit-report.json
out/review/bottom-up-ai-evidence-os-v1/research/paper-claim-to-artifact-matrix.json
out/review/bottom-up-ai-evidence-os-v1/research/invalid-research-claim-negative-report.json
```

The strict audit reported `verdict=pass`, `record_count=26`,
`valid_record_count=26`, `negative_corpus_verdict=pass`, and
`failed_open=[]` for the invalid research claim negative corpus. This is
research-governance evidence only: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

### P1. Universal Proof-Carrying Transition v2

Intent: make every privileged mutation require `tx + cert + local verifier + receipt`.

Implementation:

```text
abi/src/commit.rs
kernel/src/arch/x86_64/syscall/handlers/iommu_commit.rs
```

The review-only V2 surface and its command were never connected to a boot path.
The gate results below describe the retired implementation.

Artifacts:

```text
commit-tx-v2-surface.json
commit-tx-v2-positive-receipts.json
commit-tx-v2-negative-receipts.json
kernel-proof-surface-audit.json
```

Negative cases:

```text
missing_cert
wrong_tx_hash
wrong_constitution_hash
stale_lease
forged_cap_parent
expired_namespace
out_of_bounds_dma
trace_id_zero
kernel_policy_branch_added
proof_search_inside_kernel
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope proof-surface-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check proof-surface --strict
out/broker/bin/kagiroi-broker --scope proof-verify-tx-v2-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- proof verify-tx-v2 \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/proof \
  --strict
```

Result of the host-side check (June 2026): **P1 passed**.

The strict proof gate reported `verdict=pass`,
`positive_receipt_count=2`, `negative_receipt_count=10`,
`kernel_surface_audit_verdict=pass`, and `failed_checks=[]`. The named kernel
boundary surface was removed with the review-only V2 command. The
compiled x86_64 syscall handler remains
`kernel/src/arch/x86_64/syscall/handlers/iommu_commit.rs`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/proof/commit-tx-v2-surface.json
out/review/bottom-up-ai-evidence-os-v1/proof/commit-tx-v2-positive-receipts.json
out/review/bottom-up-ai-evidence-os-v1/proof/commit-tx-v2-negative-receipts.json
out/review/bottom-up-ai-evidence-os-v1/proof/kernel-proof-surface-audit.json
```

### P2. ProvenanceInvariantOS

Intent: derive checkable invariants from observed state provenance rather than handwritten informal rules.

Implementation:

```text
crates/kagiroi_proof/src/provenance_invariant.rs
libraryOS/diagnosticsos/src/provenance.rs
xtask/src/cmd/provenance_invariant.rs
```

Artifacts:

```text
state-domain-transition-log.json
provenance-invariant-candidates.json
provenance-invariant-proof-report.json
provenance-invariant-counterexamples.json
```

Negative cases:

```text
invariant_without_source_transition
invariant_with_unbound_actor
invariant_from_serial_only_log
invariant_from_screenshot_only_observation
stale_invariant_used_after_schema_change
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope provenance-invariant-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- provenance-invariant derive \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/provenance \
  --strict
```

Result of the host-side check (June 2026): **P2 passed**.

The strict provenance gate reported `verdict=pass`,
`candidate_count=2`, `accepted_count=2`, `rejected_count=0`,
`negative_cases=5`, and `failed_open=[]`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/provenance/state-domain-transition-log.json
out/review/bottom-up-ai-evidence-os-v1/provenance/provenance-invariant-candidates.json
out/review/bottom-up-ai-evidence-os-v1/provenance/provenance-invariant-proof-report.json
out/review/bottom-up-ai-evidence-os-v1/provenance/provenance-invariant-counterexamples.json
```

### P3. SpecCheckOS / Semantic Checker Compiler

Intent: compile tests and negative corpus into runtime semantic checkers that detect silent semantic failure.

Implementation:

```text
crates/kagiroi_proof/src/semantic_checker.rs
crates/autogenesis_core/src/state_domain.rs
xtask/src/cmd/spec_check.rs
tests/property/spec_check/**
```

Artifacts:

```text
semantic-checker-derivation-report.json
runtime-checker-registry.json
negative-corpus-expansion-ledger.json
silent-failure-detection-report.json
```

Negative cases:

```text
checker_generated_from_untrusted_test
checker_without_state_domain
checker_accepts_missing_post_state
checker_accepts_host_only_stdout
checker_promoted_without_negative_case
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope spec-check-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- spec-check derive \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/spec-check \
  --strict
out/broker/bin/kagiroi-broker --scope test-semantic-checker-bottom-up-ai --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package kagiroi_proof semantic_checker -- --nocapture
```

Result of the host-side check (June 2026): **P3 passed**.

The strict semantic checker gate reported `verdict=pass`,
`source_count=2`, `accepted_count=2`, `rejected_count=0`, `checker_count=2`,
`negative_cases=5`, `failed_open=[]`, and `silent_failure_detection=pass`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/spec-check/semantic-checker-derivation-report.json
out/review/bottom-up-ai-evidence-os-v1/spec-check/runtime-checker-registry.json
out/review/bottom-up-ai-evidence-os-v1/spec-check/negative-corpus-expansion-ledger.json
out/review/bottom-up-ai-evidence-os-v1/spec-check/silent-failure-detection-report.json
```

### P4. xchan2 Unified Evidence Dataplane

Intent: make IPC, storage, network, telemetry, RemoteOps, model service control, and artifact transport use one evidence-carrying dataplane.

Implementation:

```text
abi/src/xchan2.rs
libraryOS/kagiroi_rt/src/xchan2/**
libraryOS/common/src/xchan2/**
libraryOS/networkos/src/xchan2.rs
libraryOS/storageos/src/xchan2.rs
libraryOS/diagnosticsos/src/klog3_xchan.rs
xtask/src/cmd/xchan2_audit.rs
```

Design:

```text
ownership ring: producer grants/reclaims buffers
message ring: producer writes typed descriptors
completion ring: consumer returns results
control ring: lease, cursor, ACK/NACK, backpressure
all rings carry trace_id, stream_id, seq, digest, lease_epoch
```

Artifacts:

```text
xchan2-descriptor-registry.json
xchan2-ring-corruption-report.json
xchan2-backpressure-report.json
xchan2-idempotency-report.json
xchan2-artifact-transport-report.json
```

Negative cases:

```text
trace_id_zero
seq_gap_without_drop_record
duplicate_seq_conflict
ack_without_digest
cursor_advance_before_host_ack
buffer_reuse_without_reclaim
lease_expired_doorbell
control_response_blocked_by_bulk_transfer
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope xchan2-audit-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- xchan2 audit \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/xchan2 \
  --strict
out/broker/bin/kagiroi-broker --scope test-xchan2-bottom-up-ai --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package kagiroi_rt xchan2 -- --nocapture
```

Result of the host-side check (June 2026): **P4 passed**.

The strict XChan2 gate reported `verdict=pass`, `rings=4`,
`negative_cases=8`, `failed_open=[]`, `backpressure=pass`,
`idempotency=pass`, and `artifact_transport=pass`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/xchan2/xchan2-descriptor-registry.json
out/review/bottom-up-ai-evidence-os-v1/xchan2/xchan2-ring-corruption-report.json
out/review/bottom-up-ai-evidence-os-v1/xchan2/xchan2-backpressure-report.json
out/review/bottom-up-ai-evidence-os-v1/xchan2/xchan2-idempotency-report.json
out/review/bottom-up-ai-evidence-os-v1/xchan2/xchan2-artifact-transport-report.json
```

### P5. Verified Evidence Store

Intent: StorageOS becomes a recoverability-checked evidence object store rather than a passive file sink.

Implementation:

```text
libraryOS/storageos/src/evidence_store/**
crates/kagiroi_proof/src/storage_commit.rs
abi/src/storage_commit.rs
xtask/src/cmd/evidence_store.rs
```

API:

```rust
fn write_object(
    obj: EvidenceObjectV1,
    pre: RecoverabilityPreconditionV1,
    cert: StorageCommitWitnessV1,
) -> Result<StorageReceiptV1, StorageErrorV1>;
```

Artifacts:

```text
evidence-object-ledger.json
storage-commit-witness-report.json
recoverability-precondition-report.json
artifact-hash-tree.json
rollback-anchor-ledger.json
```

Negative cases:

```text
write_without_recoverability_precondition
receipt_without_hash_tree
rollback_anchor_missing
old_artifact_mixed_into_fresh_proof
corruption_detected_but_marked_success
storage_commit_without_trace_id
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope evidence-store-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- evidence-store verify \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/evidence-store \
  --strict
```

Result of the host-side check (June 2026): **P5 passed**.

The strict evidence-store gate reported `verdict=pass`,
`object_count=1`, `negative_cases=6`, `failed_open=[]`,
`write_without_recoverability_precondition_rejected=true`,
`receipt_without_hash_tree_rejected=true`, `rollback_anchor_missing_rejected=true`,
and `old_artifact_mixed_into_fresh_proof_rejected=true`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/evidence-store/evidence-object-ledger.json
out/review/bottom-up-ai-evidence-os-v1/evidence-store/storage-commit-witness-report.json
out/review/bottom-up-ai-evidence-os-v1/evidence-store/recoverability-precondition-report.json
out/review/bottom-up-ai-evidence-os-v1/evidence-store/artifact-hash-tree.json
out/review/bottom-up-ai-evidence-os-v1/evidence-store/rollback-anchor-ledger.json
```

### P6. DiagnosticsOS Causal Replay / KLOG3 Gate

Intent: acceptance must depend on replayable causal evidence, not text or screenshot claims.

Implementation:

```text
crates/kagiroi_proof/src/klog3.rs
crates/kagiroi_proof/src/causal_replay.rs
libraryOS/diagnosticsos/src/klog3/**
libraryOS/diagnosticsos/src/causal_graph.rs
xtask/src/cmd/klog3_replay.rs
xtask/src/cmd/causal_replay.rs
```

Artifacts:

```text
klog3-stream-ledger.json
klog3-cursor-report.json
causal-graph.json
causal-replay-verdict.json
same-run-evidence-chain.json
```

Negative cases:

```text
empty_stream
trace_id_zero
seq_gap_without_drop_record
cursor_expired_in_forensic_mode
duplicate_conflict
hash_chain_break
screenshot_only_acceptance
serial_only_acceptance
host_stdout_acceptance
same_run_edge_missing
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope klog3-replay-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- klog3 replay \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/klog3 \
  --strict
out/broker/bin/kagiroi-broker --scope causal-replay-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- causal-replay verify \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/causal-replay \
  --strict
```

Result of the host-side check (June 2026): **P6 passed**.

The strict KLOG3 and causal replay gates reported `verdict=pass`,
`klog3_negative_cases=6`, `causal_negative_cases=10`, `failed_open=[]`,
`same_run_edge_count=1`, `cursor_expired_in_forensic_mode_rejected=true`,
`screenshot_only_acceptance_rejected=true`, `serial_only_acceptance_rejected=true`,
and `host_stdout_acceptance_rejected=true`.

This is not release proof: `release_proof=false`,
`acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/klog3/klog3-stream-ledger.json
out/review/bottom-up-ai-evidence-os-v1/klog3/klog3-cursor-report.json
out/review/bottom-up-ai-evidence-os-v1/causal-replay/causal-graph.json
out/review/bottom-up-ai-evidence-os-v1/causal-replay/causal-replay-verdict.json
out/review/bottom-up-ai-evidence-os-v1/causal-replay/same-run-evidence-chain.json
```

### P7. Deterministic Candidate Sandbox

Intent: every generated patch/tool candidate must be replayable under bounded deterministic execution before review promotion.

Implementation:

```text
crates/kagiroi_proof/src/deterministic_replay.rs
xtask/src/cmd/deterministic_replay.rs
tests/property/deterministic_replay/**
```

Artifacts:

```text
candidate-replay-input.json
candidate-replay-output.json
candidate-replay-divergence-report.json
deterministic-preemption-report.json
sandbox-metering-report.json
```

Negative cases:

```text
nondeterministic_output
unmetered_execution
wall_clock_dependency
network_dependency_without_policy
filesystem_write_outside_workspace
replay_without_seed
replay_without_baseline_snapshot
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope deterministic-replay-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- deterministic-replay verify \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/replay \
  --strict
```

Result of the host-side check (June 2026): **P7 passed**.

P7 included a deterministic replay proof helper, SimulationOS deterministic sandbox
surface, `xtask deterministic-replay verify` gate, and property negative corpus.
The strict local artifact gate passed with `verdict=pass`, `negative_cases=7`,
and `failed_open=[]`.

The generated P7 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/replay/candidate-replay-input.json
out/review/bottom-up-ai-evidence-os-v1/replay/candidate-replay-output.json
out/review/bottom-up-ai-evidence-os-v1/replay/candidate-replay-divergence-report.json
out/review/bottom-up-ai-evidence-os-v1/replay/deterministic-preemption-report.json
out/review/bottom-up-ai-evidence-os-v1/replay/sandbox-metering-report.json
```

Local fail-closed checks covered:

```text
nondeterministic_output_rejected=true
unmetered_execution_rejected=true
wall_clock_dependency_rejected=true
network_dependency_without_policy_rejected=true
filesystem_write_outside_workspace_rejected=true
replay_without_seed_rejected=true
replay_without_baseline_snapshot_rejected=true
```

Second run of the P0-P7 checks (June 2026): **the strict host gates passed**.

The P0-P7 first bottom-up AI nucleus was run a second time in June 2026.
All strict local review gates and targeted tests passed. Artifact inspection
confirmed no P0-P7 artifact promoted Codex self-report, screenshot, serial,
host-only output, or paper claims into proof; all checked artifacts keep
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.
`goal audit` also checked that every P0-P7
nucleus workstream had a spec, runbook, implementation surface, xtask verifier,
negative corpus/test surface, and required local artifact set before the
local check could pass.

```text
proof_flags_checked=release_proof_false_acceptance_eligible_false_direct_merge_false
```

### Self-Improve Boot V1. Candidate Intake Review-Lineage

Intent: turn a Codex-generated `CodexPatchProposalV1` into a digest-bound
`CandidateBundleV1` review packet with semantic checker, negative corpus,
deterministic replay, rollback, and human review pack artifacts before any
merge or release authority exists.

Implementation:

```text
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/self_improve_boot.rs
xtask/src/cmd/autogenesis/cli.rs
xtask/src/cmd/autogenesis/self_improve_boot_tests.rs
docs/ops/runbooks/self-improve-boot-v1.md
```

Artifacts:

```text
out/reactor/self-improve-boot-v1/work-item.json
out/reactor/self-improve-boot-v1/codex-patch-proposal.json
out/reactor/self-improve-boot-v1/patch-strategy-plan.json
out/reactor/self-improve-boot-v1/candidate-bundle.json
out/reactor/self-improve-boot-v1/semantic-checker-report.json
out/reactor/self-improve-boot-v1/negative-corpus-report.json
out/reactor/self-improve-boot-v1/deterministic-replay-report.json
out/reactor/self-improve-boot-v1/rollback-report.json
out/reactor/self-improve-boot-v1/human-review-pack.json
out/reactor/self-improve-boot-v1/artifact-manifest.json
out/reactor/self-improve-boot-v1/self-improve-boot-closeout.json
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope self-improve-boot-v1 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis self-improve-boot \
  --strict \
  --artifact-dir out/reactor/self-improve-boot-v1
```

Result of the host-side check (June 2026): **Self-Improve Boot V1 passed**.

In this example, the strict command writes the required artifact set, validates each typed
artifact, rejects the negative corpus fail-closed, binds the sidecar artifact
digests in `artifact-manifest.json`, and binds that manifest digest from
`self-improve-boot-closeout.json`. The fixture recorded
`artifact_manifest_count=8`, `negative_case_count=18`, `rejected_case_count=18`,
`review_lineage_complete=true`, `product_release_complete=false`,
`direct_merge=false`, and `release_proof=false`.

Self-Improve Boot V1 connects the P0-P7 nucleus without expanding the scope to
full kernel transaction v2, full xchan2 replacement, full XPU plane, full
MemoryOS tiering, or full multi-agent orchestra. Its `acceptance_eligible=true`
means review-lineage acceptance only. It is not product release proof and does
not grant governed approval.

Proof boundary:

```text
codex_self_report_is_proof=false
screenshot_is_proof=false
serial_log_is_proof=false
host_stdout_is_proof=false
host_only_artifact_is_proof=false
paper_claim_is_proof=false
benchmark_score_only_is_proof=false
release_proof_authority=p16_release_verify_strict_only
```

### Failure-to-WorkItem Autogenesis V1. Failure Repair Review-Lineage

Intent: convert a failed candidate, gate, verifier, or test result into a
typed next-work artifact instead of leaving it as host stdout, a Codex summary,
or an unstructured log. This is the immediate downstream loop from
Self-Improve Boot V1: proposal becomes candidate, candidate or gate failure
becomes a new `WorkItemV1` and `PatchStrategyPlanV1` seed.

Implementation:

```text
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/failure_to_work_item.rs
xtask/src/cmd/autogenesis/cli.rs
xtask/src/cmd/autogenesis/failure_to_work_item_tests.rs
tests/property/failure_to_work_item/**
docs/ops/runbooks/failure-to-work-item-v1.md
```

Artifacts:

```text
out/reactor/failure-to-work-item-v1/failure-input-envelope.json
out/reactor/failure-to-work-item-v1/failure-parse-report.json
out/reactor/failure-to-work-item-v1/failure-classification-report.json
out/reactor/failure-to-work-item-v1/failure-causal-patch-plan.json
out/reactor/failure-to-work-item-v1/generated-work-item.json
out/reactor/failure-to-work-item-v1/generated-patch-strategy-plan.json
out/reactor/failure-to-work-item-v1/regression-test-target-report.json
out/reactor/failure-to-work-item-v1/negative-corpus-candidate-report.json
out/reactor/failure-to-work-item-v1/owner-contract-report.json
out/reactor/failure-to-work-item-v1/repair-readiness-report.json
out/reactor/failure-to-work-item-v1/human-review-pack.json
out/reactor/failure-to-work-item-v1/artifact-manifest.json
out/reactor/failure-to-work-item-v1/failure-to-work-item-closeout.json
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope failure-to-work-item-v1 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis failure-to-work-item \
  --strict \
  --artifact-dir out/reactor/failure-to-work-item-v1
```

Result of the host-side check (June 2026): **Failure-to-WorkItem
Autogenesis V1 passed**.

In this example, the strict command uses a deterministic fixture failure when no input is
provided, writes the full artifact set, validates typed schemas, validates
manifest sha256 binding, digest-binds the human review pack, and binds
`manifest_digest`, `human_review_pack_digest`, `generated_work_item_digest`, and
`failure_causal_patch_plan_digest` from the closeout. The generated WorkItem is
`kind=failure_repair`, the generated PatchStrategyPlan is
`strategy_class=failure_repair_candidate`, and the closeout carries a
next-episode handoff with the generated work item path, strategy path,
validation command, negative corpus requirement, regression target,
implementation target, rollback posture, and proof boundary.
Each strict artifact also carries the common failure lineage boundary:
`run_id`, `failure_id`, `work_item_id`, `candidate_id` or
`source_candidate_ref`, `git`, `input_digest`, `artifact_digest`, `role`,
`blocking_reason`, `direct_merge=false`, and `release_proof=false`.

Failure-to-WorkItem V1 accepts Self-Improve Boot sidecars as inputs, including
`self-improve-boot-closeout.json`, `semantic-checker-report.json`,
`negative-corpus-report.json`, `deterministic-replay-report.json`,
`rollback-report.json`, and `artifact-manifest.json`. The parser/classifier
maps structured sidecar failures to semantic checker, negative corpus,
deterministic replay, rollback anchor, proof-surface, and artifact digest
failure classes without promoting host stdout or Codex summaries to proof. The
initial fixture covers `deterministic_replay_failure` and generates a
repair-ready WorkItem for the next Codex episode. Unknown failures remain
`unknown_typed_blocked`, produce artifacts, and fail strict mode with
`acceptance_eligible=false`.

Negative corpus fixtures live under `tests/property/failure_to_work_item/` and
cover direct merge preclaim, release proof preclaim, log-only proof promotion,
unknown owner, empty invariant, empty regression target, path traversal, digest
mismatch, stale artifact reuse, non-reproducible replay, missing rollback,
negative corpus hit, and malformed schema input.

This closes the P0-P7 review-lineage loop for failure intake without expanding
scope to full kernel transaction v2, full xchan2 replacement, full KLOG3 live
replay, full XPU plane, full MemoryOS tiering, or full multi-agent orchestra.
It strengthens P0 goal governance by recording failure-to-work evidence roots,
P1 candidate intake by generating typed WorkItems, P3 semantic-checker failure
classification, P5 digest-bound manifest and closeout binding, P6 trace/ref
source-candidate boundaries, and P7 deterministic replay failure conversion.

Proof boundary:

```text
direct_merge=false
release_proof=false
codex_self_report_is_proof=false
screenshot_is_proof=false
serial_log_is_proof=false
host_stdout_is_proof=false
host_only_artifact_is_proof=false
paper_claim_is_proof=false
benchmark_score_only_is_proof=false
release_proof_authority=p16_release_verify_strict_only
```

### Regression Memory / Repair Memory V1. Repair Memory Review-Lineage

Intent: preserve the Self-Improve Boot V1 and Failure-to-WorkItem V1 review
lineage as reusable repair memory. The memory is not chat history, Codex
self-report, or release proof. It is a digest-bound OS-side memory candidate
with provenance, staleness, revocation, negative corpus, audit, human review,
and next-episode handoff contracts.

Loop relation:

```text
Self-Improve Boot V1:
  proposal -> candidate review packet

Failure-to-WorkItem V1:
  failed candidate/gate -> causal patch plan -> WorkItem -> PatchStrategyPlan

Regression Memory V1:
  causal plan / WorkItem / PatchStrategyPlan / negative corpus -> repair memory
  repair memory -> similar failure query -> strategy hint -> augmentation
```

Implementation:

```text
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/regression_memory.rs
xtask/src/cmd/autogenesis/regression_memory_tests.rs
tests/property/regression_memory/**
docs/ops/runbooks/regression-memory-v1.md
```

Artifacts:

```text
out/reactor/regression-memory-v1/memory-source-inventory.json
out/reactor/regression-memory-v1/failure-signature.json
out/reactor/regression-memory-v1/repair-memory-entry.json
out/reactor/regression-memory-v1/regression-memory-index.json
out/reactor/regression-memory-v1/similar-failure-query-report.json
out/reactor/regression-memory-v1/repair-strategy-hint-report.json
out/reactor/regression-memory-v1/patch-strategy-augmentation-report.json
out/reactor/regression-memory-v1/memory-provenance-report.json
out/reactor/regression-memory-v1/memory-staleness-report.json
out/reactor/regression-memory-v1/memory-revocation-report.json
out/reactor/regression-memory-v1/memory-negative-corpus-report.json
out/reactor/regression-memory-v1/memory-audit-report.json
out/reactor/regression-memory-v1/next-episode-memory-handoff.json
out/reactor/regression-memory-v1/human-review-pack.json
out/reactor/regression-memory-v1/artifact-manifest.json
out/reactor/regression-memory-v1/regression-memory-closeout.json
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope regression-memory-v1 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis regression-memory \
  --strict \
  --artifact-dir out/reactor/regression-memory-v1
```

Result of the host-side check (June 2026): **Regression Memory /
Repair Memory V1 passed**.

In this example, the strict command reads the existing `out/reactor/self-improve-boot-v1` and
`out/reactor/failure-to-work-item-v1` artifacts, writes the full Regression
Memory artifact set, validates typed schemas, validates manifest sha256 binding,
digest-binds the human review pack, and binds `manifest_digest`,
`human_review_pack_digest`, `repair_memory_entry_digest`,
`regression_memory_index_digest`, and `next_episode_memory_handoff_digest` from
the closeout.

The memory entry is `memory_kind=repair_memory` and `memory_status=active` only
after provenance, staleness, revocation, negative corpus, audit, and handoff
checks pass. The index is deterministic lexical/digest indexing only:
`deterministic_index=true`, `vector_embedding_used=false`, and
`embedding_is_authority=false`. Similar failure matches and memory retrieval are
strategy hints, not approval and not proof.

Negative corpus fixtures live under `tests/property/regression_memory/` and
cover direct merge preclaim, release proof preclaim, memory retrieval proof,
similarity score proof, Codex self-report-only memory, screenshot-only memory,
serial-only memory, host-stdout-only memory, paper-claim-only memory,
benchmark-score-only memory, missing provenance, missing source digest, missing
causal plan ref, missing WorkItem ref, missing negative corpus, missing
regression target, missing rollback posture, stale memory used as authority,
revoked memory used, index digest mismatch, path traversal, query without
provenance check, hint-as-patch, and patch strategy release proof promotion.

This closes the next review-lineage loop without expanding scope to full vector
DB, full MemoryOS tiering, full CXL/RDMA memory, full SkillOS lifelong
learning, full XPU plane, or full multi-agent orchestra. It strengthens P7 by
reusing deterministic replay/failure signatures, P9/P12 by providing a
provenance-bound memory fabric and next-episode handoff, and P14 by making
generated patch strategies memory-aware without allowing memory to become
authority.

Proof boundary:

```text
direct_merge=false
release_proof=false
codex_self_report_is_proof=false
screenshot_is_proof=false
serial_log_is_proof=false
host_stdout_is_proof=false
host_only_artifact_is_proof=false
paper_claim_is_proof=false
benchmark_score_only_is_proof=false
memory_retrieval_is_proof=false
similarity_score_is_proof=false
release_proof_authority=p16_release_verify_strict_only
```

### Memory-Aware Repair Autogenesis Loop V1. Closed Repair Review-Lineage

Intent: use the existing Self-Improve Boot V1, Failure-to-WorkItem V1, and
Regression Memory V1 artifacts to create the first bounded closed repair loop.
This is not another standalone artifact generator: it reads the Regression
Memory next-episode handoff, produces a memory-aware WorkItem, PatchStrategyPlan
and CodexPatchProposal, sends that proposal through nested Self-Improve Boot
candidate intake, records the candidate evidence bundle, and records the branch
that would route failure back into Failure-to-WorkItem and Regression Memory.

Loop relation:

```text
Self-Improve Boot V1:
  proposal -> candidate review packet

Failure-to-WorkItem V1:
  failed candidate/gate -> causal plan -> WorkItem -> PatchStrategyPlan

Regression Memory V1:
  causal plan / WorkItem / strategy / negative corpus -> reusable repair memory

Memory-Aware Repair Loop V1:
  repair memory -> memory-aware WorkItem/strategy/proposal
  memory-aware proposal -> nested Self-Improve Boot candidate intake
  candidate result -> branch decision -> failure route or memory update plan
```

Implementation:

```text
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/memory_aware_repair_loop.rs
xtask/src/cmd/autogenesis/memory_aware_repair_loop_tests.rs
tests/property/memory_aware_repair_loop/**
docs/ops/runbooks/memory-aware-repair-loop-v1.md
```

Artifacts:

```text
out/reactor/memory-aware-repair-loop-v1/loop-input-inventory.json
out/reactor/memory-aware-repair-loop-v1/memory-context-envelope.json
out/reactor/memory-aware-repair-loop-v1/memory-aware-work-item.json
out/reactor/memory-aware-repair-loop-v1/memory-aware-patch-strategy-plan.json
out/reactor/memory-aware-repair-loop-v1/memory-aware-codex-episode-pack.json
out/reactor/memory-aware-repair-loop-v1/memory-aware-codex-patch-proposal.json
out/reactor/memory-aware-repair-loop-v1/repair-candidate-intake-request.json
out/reactor/memory-aware-repair-loop-v1/repair-candidate-self-improve-boot-report.json
out/reactor/memory-aware-repair-loop-v1/repair-candidate-evidence-bundle.json
out/reactor/memory-aware-repair-loop-v1/repair-candidate-verification-plan.json
out/reactor/memory-aware-repair-loop-v1/repair-candidate-verification-report.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-branch-decision.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-failure-route-report.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-memory-update-plan.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-negative-corpus-report.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-deterministic-replay-report.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-rollback-report.json
out/reactor/memory-aware-repair-loop-v1/repair-loop-human-review-pack.json
out/reactor/memory-aware-repair-loop-v1/artifact-manifest.json
out/reactor/memory-aware-repair-loop-v1/memory-aware-repair-loop-closeout.json
out/reactor/memory-aware-repair-loop-v1/nested-self-improve-boot-v1/**
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope memory-aware-repair-loop-v1 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis memory-aware-repair-loop \
  --strict \
  --artifact-dir out/reactor/memory-aware-repair-loop-v1
```

Result of the host-side check (June 2026): **Memory-Aware Repair
Autogenesis Loop V1 passed**.

In this example, the strict command reads the existing `out/reactor/self-improve-boot-v1`,
`out/reactor/failure-to-work-item-v1`, and `out/reactor/regression-memory-v1`
artifact roots. The required inputs include the Self-Improve Boot closeout,
Failure-to-WorkItem closeout, generated WorkItem, generated PatchStrategyPlan,
FailureCausalPatchPlan, Regression Memory closeout, repair memory entry,
memory index, similar failure query report, repair strategy hint report, patch
strategy augmentation report, and next-episode memory handoff.

The loop writes a memory context envelope, memory-aware WorkItem, memory-aware
PatchStrategyPlan, memory-aware Codex episode pack, bounded
`CodexPatchProposalV1`, Self-Improve Boot intake request, nested Self-Improve
Boot report, candidate evidence bundle, verification plan/report, branch
decision, failure route report, memory update plan, negative corpus report,
deterministic replay report, rollback report, human review pack, manifest, and
closeout. The nested Self-Improve Boot report records the generated nested
candidate bundle and sidecar reports under
`out/reactor/memory-aware-repair-loop-v1/nested-self-improve-boot-v1`.

The closeout binds `manifest_digest`, `human_review_pack_digest`,
`memory_aware_proposal_digest`, `candidate_evidence_bundle_digest`,
`branch_decision_digest`, and `memory_update_plan_digest`. The branch decision
is `candidate_review_ready` when nested Self-Improve Boot produces a
review-lineage eligible candidate packet; it remains routing context and not
authority.

Negative corpus fixtures live under `tests/property/memory_aware_repair_loop/`
and cover direct merge preclaim, release proof preclaim, memory retrieval proof,
similarity score proof, nested command release proof, Codex self-report-only
context, host stdout-only context, missing memory context, missing handoff,
missing repair hint, missing patch strategy augmentation, missing proposal,
proposal path traversal, missing negative corpus, missing regression target,
missing rollback posture, skipped failure route, skipped memory update plan,
stale memory authority, revoked memory, hint-as-patch, digest mismatch, stale
artifact reuse, and implementation target outside allowed paths.

This closes the next review-lineage loop without expanding scope to full kernel
tx v2, full xchan2 replacement, full KLOG3 live replay, full MemoryOS tiering,
full XPU plane, full multi-agent orchestra, or autonomous merge. It strengthens
P7 by binding memory-aware candidate replay, P9 by reusing repair memory without
making memory authority, P12 by turning next-episode handoff into a candidate
generation loop, P13 by recording bounded branch routing, and P14 by making the
research-to-patch path memory-aware without claiming release proof.

Proof boundary:

```text
direct_merge=false
release_proof=false
codex_self_report_is_proof=false
screenshot_is_proof=false
serial_log_is_proof=false
host_stdout_is_proof=false
host_only_artifact_is_proof=false
paper_claim_is_proof=false
benchmark_score_only_is_proof=false
memory_retrieval_is_proof=false
similarity_score_is_proof=false
nested_command_success_is_release_proof=false
release_proof_authority=p16_release_verify_strict_only
```

### Kagiroi-hosted Codex Workbench / Codex App Server Substrate V1. Agent Workspace Review-Lineage

Intent: turn the existing self-improvement pipeline into an OS substrate where
a Codex-style software engineering agent can receive a policy-bound task,
operate against a scoped Kagiroi workspace/runtime/server/bridge contract, emit
digest-bound command/session/evidence artifacts, and route blocked or failed
work back into Failure-to-WorkItem and Regression Memory. This does not claim
that the official OpenAI Codex backend has been self-hosted.

Loop relation:

```text
Self-Improve Boot V1:
  proposal -> candidate review packet

Failure-to-WorkItem V1:
  failed candidate/gate -> causal plan -> WorkItem -> PatchStrategyPlan

Regression Memory V1:
  causal plan / WorkItem / strategy / negative corpus -> reusable repair memory

Memory-Aware Repair Loop V1:
  repair memory -> memory-aware WorkItem/strategy/proposal
  -> nested Self-Improve Boot candidate intake

Codex Workbench V1:
  upstream self-improvement artifacts -> workspace/runtime/task substrate
  -> Codex task run or typed-blocked run
  -> candidate evidence -> failure route -> memory update -> next command
```

Implementation:

```text
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/codex_workbench.rs
xtask/src/cmd/autogenesis/codex_workbench_tests.rs
tests/property/codex_workbench/**
docs/ops/runbooks/codex-workbench-v1.md
```

Artifacts:

```text
out/reactor/codex-workbench-v1/codex-workbench-input-inventory.json
out/reactor/codex-workbench-v1/codex-workbench-mode-policy.json
out/reactor/codex-workbench-v1/codex-runtime-spec.json
out/reactor/codex-workbench-v1/codex-workspace-spec.json
out/reactor/codex-workbench-v1/codex-app-server-contract.json
out/reactor/codex-workbench-v1/codex-cli-contract.json
out/reactor/codex-workbench-v1/kagiroi-guest-readiness-report.json
out/reactor/codex-workbench-v1/guest-workspace-mount-report.json
out/reactor/codex-workbench-v1/guest-pty-shell-report.json
out/reactor/codex-workbench-v1/guest-git-worktree-report.json
out/reactor/codex-workbench-v1/codex-secret-broker-policy.json
out/reactor/codex-workbench-v1/codex-network-egress-policy.json
out/reactor/codex-workbench-v1/codex-auth-boundary-report.json
out/reactor/codex-workbench-v1/remoteops-codex-bridge-report.json
out/reactor/codex-workbench-v1/codex-task-envelope.json
out/reactor/codex-workbench-v1/codex-task-policy-token.json
out/reactor/codex-workbench-v1/codex-task-execution-plan.json
out/reactor/codex-workbench-v1/codex-task-run-report.json
out/reactor/codex-workbench-v1/codex-session-ledger.json
out/reactor/codex-workbench-v1/codex-command-receipt-ledger.json
out/reactor/codex-workbench-v1/codex-output-intake-report.json
out/reactor/codex-workbench-v1/codex-generated-patch-proposal.json
out/reactor/codex-workbench-v1/codex-candidate-evidence-bundle.json
out/reactor/codex-workbench-v1/codex-workbench-verification-plan.json
out/reactor/codex-workbench-v1/codex-workbench-verification-report.json
out/reactor/codex-workbench-v1/codex-workbench-failure-route-report.json
out/reactor/codex-workbench-v1/codex-workbench-memory-update-report.json
out/reactor/codex-workbench-v1/codex-workbench-negative-corpus-report.json
out/reactor/codex-workbench-v1/codex-workbench-deterministic-replay-report.json
out/reactor/codex-workbench-v1/codex-workbench-rollback-report.json
out/reactor/codex-workbench-v1/codex-workbench-human-review-pack.json
out/reactor/codex-workbench-v1/artifact-manifest.json
out/reactor/codex-workbench-v1/codex-workbench-closeout.json
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope codex-workbench-v1 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis codex-workbench \
  --strict \
  --artifact-dir out/reactor/codex-workbench-v1
```

Result of the host-side check (June 2026): **Kagiroi-hosted Codex
Workbench / Codex App Server Substrate V1 passed**.

In this example, the strict command reads the existing Self-Improve Boot, Failure-to-WorkItem,
Regression Memory, and Memory-Aware Repair Loop artifact roots. The input
inventory binds the upstream closeouts, repair memory entry, next-episode
memory handoff, memory-aware CodexPatchProposal, branch decision, and memory
update plan.

The mode policy separates four lanes:

```text
codex_app_server_actual:
  guest app server or compatible agent server actually starts and passes health

codex_cli_guest_actual:
  guest CLI or equivalent agent actually starts and can operate in scoped workspace

codex_host_mediated_bridge:
  host-side Codex or compatible process is bridged to digest-bound artifacts

codex_typed_blocked:
  auth, network, PTY, filesystem, guest readiness, secret, or unavailable client blocks actual run
```

V1's canonical strict lane is `host-mediated` dry-run review-lineage substrate:
it does not claim guest actual execution, app server health success, CLI
version success, auth success, or official backend self-hosting. If
`guest-cli`, `guest-app-server`, `typed-blocked`, missing upstream inputs, or
`--run-guest` requires unavailable substrate, the command writes a typed-blocked
artifact set and strict mode exits nonzero instead of faking success.

The runtime/workspace/server/CLI contracts are typed in
`autogenesis_core::schema`. The generated task envelope and policy token bind
allowed paths, denied commands, network/secret posture, rollback requirements,
evidence requirements, validation command, and negative corpus. The session
ledger is a deterministic hash chain with event sequence, trace id, payload
digest, previous hash, and event hash. The command receipt ledger records
command digest, policy verdict, diagnostic stdout/stderr digests, timeout,
validation/rollback flags, and artifact refs.

The output intake report converts Codex output into a bounded review-only
`CodexPatchProposalV1` or a failure route. The generated proposal remains
`acceptance_eligible=false` until Self-Improve Boot candidate intake; it is not
applied automatically and cannot set `direct_merge=true` or
`release_proof=true`.

The candidate evidence bundle binds task envelope, policy token, task run
report, session ledger, command receipt ledger, output intake, generated patch
proposal, verification report, rollback report, negative corpus report,
Memory-Aware Repair Loop refs, and failure route report. The closeout binds
`manifest_digest`, `human_review_pack_digest`, `runtime_spec_digest`,
`workspace_spec_digest`, `task_run_report_digest`, `session_ledger_digest`,
`candidate_evidence_bundle_digest`, `failure_route_report_digest`, and
`memory_update_report_digest`.

Negative corpus fixtures live under `tests/property/codex_workbench/` and
cover official backend self-host claim, fake app server health, fake CLI
version, guest actual without readiness, host bridge claimed as guest actual,
host stdout/Codex self-report/terminal log proof promotion, task/command
success release proof promotion, memory retrieval/similarity score proof
promotion, raw secret/API key/refresh token leakage, auth success without
boundary, missing secret broker/network policy, arbitrary internet egress,
workspace path traversal, symlink escape, write outside allowed paths, direct
merge/release proof preclaims, missing rollback/session ledger/command
receipt/output intake/evidence bundle, stale artifact reuse, digest mismatch,
skipped nested Self-Improve route, skipped Failure-to-WorkItem route, and
skipped Regression Memory update.

This closes the next review-lineage loop without expanding scope to full
official Codex backend self-hosting, full desktop UI, full browser automation,
full Linux distribution compatibility, full NetworkOS hardening, full MemoryOS
tiering, full XPU plane, or product release proof. It strengthens P7 by binding
deterministic artifact graph replay, P9 by feeding failure/candidate outcomes
back into repair memory without making memory authority, P12 by producing a
next-command handoff for subsequent Codex episodes, P13 by keeping the runtime
lane as policy-bound and branchable, and P14 by making research-to-patch
autogenesis executable through a Codex-style task substrate while preserving
P16 as the only governed release proof authority.

Proof boundary:

```text
direct_merge=false
release_proof=false
codex_self_report_is_proof=false
screenshot_is_proof=false
serial_log_is_proof=false
host_stdout_is_proof=false
host_only_artifact_is_proof=false
paper_claim_is_proof=false
benchmark_score_only_is_proof=false
memory_retrieval_is_proof=false
similarity_score_is_proof=false
task_run_success_is_release_proof=false
command_success_is_release_proof=false
official_backend_self_host_claim=false
release_proof_authority=p16_release_verify_strict_only
```

### Kagiroi Guest Actual Codex Runtime / AgentWorkspaceOS V1. Guest Runtime Review-Lineage

Intent: move beyond Codex Workbench host-mediated contracts by defining the
first Kagiroi guest runtime substrate for Codex-type engineering agents:
AgentWorkspaceOS workspace contract, PTY/shell command receipts, guest runtime
mode policy, output intake, Self-Improve Boot handoff, failure route, Regression
Memory update, and Memory-Aware retry plan.

This does not claim official Codex backend self-hosting. It also does not claim
guest CLI or guest app server actual execution without QEMU/RemoteOps guest
evidence. The V1 strict lane produced review artifacts and
recorded a typed block unless evidence from a real guest
was supplied.

Recursive chain:

```text
Self-Improve Boot V1:
  proposal -> candidate review packet
Failure-to-WorkItem V1:
  failed candidate/gate -> causal patch plan -> generated WorkItem
Regression Memory V1:
  failure/work item/strategy -> reusable repair memory
Memory-Aware Repair Loop V1:
  memory hint -> WorkItem/PatchStrategy/CodexPatchProposal -> nested candidate
Codex Workbench V1:
  host-mediated workspace/runtime/task/evidence substrate
Guest Codex Runtime V1:
  AgentWorkspace -> target preflight -> guest shell/PTY boundary
  -> Codex CLI/app-server detection boundary -> task/output intake
  -> Self-Improve Boot -> failure route -> Regression Memory update
  -> Memory-Aware retry plan
```

Implementation:

```text
apps/codex_app_server/**
scripts/build_compat_rootfs.py
libraryOS/ioos/src/elf/rootfs_resolver.rs
libraryOS/displayos/src/runtime/tasks/udp_sched_demo.rs
libraryOS/displayos/src/shell/commands/spawn_proc_control.rs
libraryOS/displayos/src/shell/commands/dispatch_helpers/spawn_import_commands.rs
xtask/src/cmd/build.rs
xtask/src/cmd/run_parts/run_command_impl.rs
crates/autogenesis_core/src/schema.rs
xtask/src/cmd/autogenesis/guest_codex_runtime.rs
xtask/src/cmd/autogenesis/guest_codex_runtime_tests.rs
docs/ops/runbooks/guest-codex-runtime-v1.md
tests/property/guest_codex_runtime/**
```

Canonical strict command:

```bash
out/broker/bin/kagiroi-broker --scope guest-codex-runtime-v1 --execution-class authority-free-local-diagnostic --timeout-secs 900 -- cargo run --package xtask -- autogenesis guest-codex-runtime \
  --strict \
  --artifact-dir out/reactor/guest-codex-runtime-v1
```

Codex app-server diagnostic surface:

```text
apps/codex_app_server
  -> Kagiroi user app
  -> UDP net_socket_v1 fail-closed diagnostic adapter
  -> KEX-built user app included in DisplayOS embedded app registry
  -> spawn codex_app_server / spawn codex-app-server shell launch path
  -> DisplayOS spawn maps net_socket_v1 slot 1 req/resp rings into the app
  -> health / version / create_task / get_task / cancel_task / stream_events
     / list_artifacts / export_evidence endpoints
  -> process stop/reap remains owned by execution_lifecycle.v1, not the app protocol
  -> direct_merge=false / release_proof=false / official_backend_self_host_claim=false
```

The diagnostic adapter is a Kagiroi app target that can be included in the guest workload
after boot. It is not the official Codex backend. Its health response is
diagnostic readiness only and is never release proof.

Diagnostic target:

```text
boot Kagiroi
  -> start network substrate
  -> spawn codex_app_server as a Kagiroi app
  -> expose health/version liveness and fail-closed task/evidence surfaces
  -> probe health/version/task/evidence through hostfwd UDP
  -> record role=diagnostic_fallback target-session evidence
  -> keep the product lane false until a real backend transport returns a fresh response
```

This is a liveness/negative-boundary diagnostic target. It cannot close the
Guest Codex Runtime product lane and does not claim official Codex backend
self-hosting.

Boot-after-start target evidence command shape:

```bash
out/broker/bin/kagiroi-broker --scope run-guest-codex-app-server-target-out --execution-class descendant-contained --timeout-secs 1200 -- cargo run --package xtask -- run \
  --arch aarch64 \
  --headless \
  --timeout 75 \
  --with-net \
  --hostfwd-udp 12080 \
  --autoscript "spawn net; spawn codex_app_server" \
  --autoscript-delay 8 \
  --autoscript-poweroff \
  --summary \
  --codex-app-server-target-out out/review/guest-codex-app-server-after-boot-v1/target-session-evidence.json
```

`--codex-app-server-target-out` treats the serial readiness marker as
synchronization only, then requires digest-bound JSON responses for health,
version, task, event, artifact, and evidence export endpoints before writing
target-session evidence.

Actual app-server lane command shape:

```bash
out/broker/bin/kagiroi-broker --scope guest-codex-app-server-actual-v1 --execution-class descendant-contained --timeout-secs 900 -- cargo run --package xtask -- autogenesis guest-codex-runtime \
  --strict \
  --mode guest-app-server \
  --run-qemu \
  --codex-server-command codex_app_server \
  --codex-health-url udp://127.0.0.1:12080/health \
  --target <target-session.json> \
  --artifact-dir out/reactor/guest-codex-runtime-v1
```

The product lane only advances when a same-run structured guest artifact binds
`backend_transport_available=true`, an identity-bound task request and task
acceptance, a backend-produced response, and
`product_messaging=true`/`fresh_backend_response=true`. Health/version, hostfwd
UDP, fail-closed task/evidence responses, serial readiness, and arbitrary
host-written target evidence are diagnostic only and cannot fake guest
execution.

Artifacts:

```text
out/reactor/guest-codex-runtime-v1/guest-codex-input-inventory.json
out/reactor/guest-codex-runtime-v1/agent-workspace-spec.json
out/reactor/guest-codex-runtime-v1/agent-workspace-realization-report.json
out/reactor/guest-codex-runtime-v1/guest-target-preflight-report.json
out/reactor/guest-codex-runtime-v1/guest-boot-readiness-report.json
out/reactor/guest-codex-runtime-v1/remoteops-connectivity-report.json
out/reactor/guest-codex-runtime-v1/guest-filesystem-workspace-report.json
out/reactor/guest-codex-runtime-v1/guest-pty-readiness-report.json
out/reactor/guest-codex-runtime-v1/guest-shell-command-report.json
out/reactor/guest-codex-runtime-v1/guest-git-readiness-report.json
out/reactor/guest-codex-runtime-v1/guest-toolchain-readiness-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-cli-detection-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-cli-payload-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-app-server-detection-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-runtime-mode-policy.json
out/reactor/guest-codex-runtime-v1/guest-codex-task-envelope.json
out/reactor/guest-codex-runtime-v1/guest-codex-policy-token.json
out/reactor/guest-codex-runtime-v1/guest-codex-task-execution-plan.json
out/reactor/guest-codex-runtime-v1/guest-codex-process-ledger.json
out/reactor/guest-codex-runtime-v1/guest-codex-command-ledger.json
out/reactor/guest-codex-runtime-v1/guest-codex-file-event-ledger.json
out/reactor/guest-codex-runtime-v1/guest-codex-artifact-export-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-output-intake-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-generated-patch-proposal.json
out/reactor/guest-codex-runtime-v1/guest-codex-self-improve-boot-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-candidate-evidence-bundle.json
out/reactor/guest-codex-runtime-v1/guest-codex-failure-route-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-regression-memory-update-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-memory-aware-retry-plan.json
out/reactor/guest-codex-runtime-v1/guest-codex-negative-corpus-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-deterministic-replay-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-rollback-report.json
out/reactor/guest-codex-runtime-v1/guest-codex-human-review-pack.json
out/reactor/guest-codex-runtime-v1/artifact-manifest.json
out/reactor/guest-codex-runtime-v1/guest-codex-runtime-closeout.json
```

### P8. KEIM / ToolCapsuleOS / SkillOS

Intent: tools and skills become governed OS resources, not unbounded scripts.

Implementation:

```text
crates/kagiroi_proof/src/extension_model.rs
tools/improvementd/src/episode.rs
xtask/src/cmd/keim.rs
```

Artifacts:

```text
tool-capsule-registry.json
skill-capsule-registry.json
keim-extension-verdict.json
capability-effect-ledger.json
tool-replay-report.json
skill-revocation-report.json
```

Negative cases:

```text
tool_without_manifest
tool_effect_class_missing
tool_secret_policy_missing
tool_network_policy_missing
tool_without_rollback
skill_without_source_episode
skill_without_replay_ref
skill_uses_revoked_memory
extension_requests_kernel_state_write
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope keim-verify-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- keim verify \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/keim \
  --strict
```

Result of the host-side check (June 2026): **P8 passed**.

P8 included a KEIM extension-model proof helper, ToolCapsuleOS and SkillCapsuleOS
validation surfaces, MCPos KEIM user-space boundary surface, `xtask keim verify`
gate, and property negative corpus. The strict local artifact gate passed with
`verdict=pass`, `negative_cases=9`, and `failed_open=[]`.

The generated P8 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/keim/tool-capsule-registry.json
out/review/bottom-up-ai-evidence-os-v1/keim/skill-capsule-registry.json
out/review/bottom-up-ai-evidence-os-v1/keim/keim-extension-verdict.json
out/review/bottom-up-ai-evidence-os-v1/keim/capability-effect-ledger.json
out/review/bottom-up-ai-evidence-os-v1/keim/tool-replay-report.json
out/review/bottom-up-ai-evidence-os-v1/keim/skill-revocation-report.json
```

Local fail-closed checks covered:

```text
tool_without_manifest_rejected=true
tool_effect_class_missing_rejected=true
tool_secret_policy_missing_rejected=true
tool_network_policy_missing_rejected=true
tool_without_rollback_rejected=true
skill_without_source_episode_rejected=true
skill_without_replay_ref_rejected=true
skill_uses_revoked_memory_rejected=true
extension_requests_kernel_state_write_rejected=true
```

### P9. MemoryOS Causal Memory Fabric

Intent: build agent memory from provenance-bound OS objects, not opaque chat history.

Implementation:

```text
crates/kagiroi_proof/src/memory_integrity.rs
xtask/src/cmd/memory_audit.rs
```

Artifacts:

```text
memory-object-ledger.json
memory-provenance-chain-report.json
retrieval-candidate-report.json
staleness-revocation-report.json
causal-vector-index-report.json
```

Negative cases:

```text
memory_without_source_digest
memory_without_provenance
retrieval_promoted_to_truth
stale_memory_used_as_authority
revoked_memory_used_in_tool_call
preference_graph_grants_permission
trust_graph_grants_authorization
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope memory-audit-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- memory audit \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/memory \
  --strict
```

Result of the host-side check (June 2026): **P9 passed**.

P9 included a memory integrity proof helper, MemoryOS object / causal vector /
retrieval policy validation surfaces, StorageOS memory backing surface,
`xtask memory audit` gate, and property negative corpus. The strict local
artifact gate passed with `verdict=pass`, `negative_cases=7`, and
`failed_open=[]`.

The generated P9 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/memory/memory-object-ledger.json
out/review/bottom-up-ai-evidence-os-v1/memory/memory-provenance-chain-report.json
out/review/bottom-up-ai-evidence-os-v1/memory/retrieval-candidate-report.json
out/review/bottom-up-ai-evidence-os-v1/memory/staleness-revocation-report.json
out/review/bottom-up-ai-evidence-os-v1/memory/causal-vector-index-report.json
```

Local fail-closed checks covered:

```text
memory_without_source_digest_rejected=true
memory_without_provenance_rejected=true
retrieval_promoted_to_truth_rejected=true
stale_memory_used_as_authority_rejected=true
revoked_memory_used_in_tool_call_rejected=true
preference_graph_grants_permission_rejected=true
trust_graph_grants_authorization_rejected=true
```

### P10. MemoryOS Tiered / CXL / RDMA-ready Plane

Intent: make Kagiroi able to host long-lived AI workloads with explicit memory placement, migration, and revocation evidence.

Implementation:

```text
crates/kagiroi_proof/src/memory_tier_witness.rs
```

Tiers:

```text
M0 local DRAM
M1 compressed cold pages
M2 StorageOS-backed cold pages
M3 RDMA remote-memory simulator
M4 CXL.mem/far-memory backend placeholder
M5 model KV-cache / residual-cache tier
M6 provenance-indexed causal memory
```

Artifacts:

```text
tiered-memory-placement-report.json
migration-witness-report.json
page-revoke-receipt.json
kv-cache-memory-policy-report.json
```

Negative cases:

```text
kernel_decides_placement_policy
migration_without_maptx_witness
remote_memory_without_isolation
stale_kv_cache_without_epoch
revoked_page_access_success
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope memory-tiered-audit-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- memory tiered-audit \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/tiered-memory \
  --strict
```

Result of the host-side check (June 2026): **P10 passed**.

P10 included a memory tier witness proof helper, MemoryOS AOL cost / tier coverage
surface, StorageOS cold page backend surface, SimulationOS remote-memory
isolation surface, `xtask memory tiered-audit` gate, and property negative
corpus. The strict local artifact gate passed with `verdict=pass`,
`negative_cases=5`, and `failed_open=[]`.

The generated P10 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/tiered-memory/tiered-memory-placement-report.json
out/review/bottom-up-ai-evidence-os-v1/tiered-memory/migration-witness-report.json
out/review/bottom-up-ai-evidence-os-v1/tiered-memory/page-revoke-receipt.json
out/review/bottom-up-ai-evidence-os-v1/tiered-memory/kv-cache-memory-policy-report.json
```

Local fail-closed checks covered:

```text
kernel_decides_placement_policy_rejected=true
migration_without_maptx_witness_rejected=true
remote_memory_without_isolation_rejected=true
stale_kv_cache_without_epoch_rejected=true
revoked_page_access_success_rejected=true
```

### P11. XPU Service Plane / Local Model Runtime Substrate

Intent: GPU/NPU/ASIC/FPGA resources become capability-bound, preemptible, observable, and proof-carrying OS resources for AI workloads.

Implementation:

```text
crates/kagiroi_proof/src/xpu_witness.rs
xtask/src/cmd/xpu_audit.rs
```

Artifacts:

```text
xpu-device-registry.json
xpu-submit-witness-report.json
xpu-preemption-report.json
xpu-memory-region-report.json
xpu-perf-ir-receipt.json
local-model-runtime-report.json
```

Negative cases:

```text
xpu_submit_without_iommu_domain
xpu_submit_without_capability
xpu_submit_without_lease
xpu_dma_out_of_bounds
xpu_fence_order_violation
model_runtime_benchmark_without_perf_receipt
quantized_model_quality_claim_without_eval_receipt
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope xpu-audit-bottom-up-ai --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- xpu audit \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/xpu \
  --strict
```

Result of the host-side check (June 2026): **P11 passed**.

P11 included `abi::xpu` transaction/witness structs, FutureOS XPU service-plane
surface, NetworkOS XPU fabric receipt surface, MemoryOS local model memory
surface, `xpu_witness` proof helper, `xtask xpu audit` gate, and property
negative corpus. The strict local artifact gate passed with `verdict=pass`,
`negative_cases=7`, and `failed_open=[]`.

The generated P11 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/xpu/xpu-device-registry.json
out/review/bottom-up-ai-evidence-os-v1/xpu/xpu-submit-witness-report.json
out/review/bottom-up-ai-evidence-os-v1/xpu/xpu-preemption-report.json
out/review/bottom-up-ai-evidence-os-v1/xpu/xpu-memory-region-report.json
out/review/bottom-up-ai-evidence-os-v1/xpu/xpu-perf-ir-receipt.json
out/review/bottom-up-ai-evidence-os-v1/xpu/local-model-runtime-report.json
```

Local fail-closed checks covered:

```text
xpu_submit_without_iommu_domain_rejected=true
xpu_submit_without_capability_rejected=true
xpu_submit_without_lease_rejected=true
xpu_dma_out_of_bounds_rejected=true
xpu_fence_order_violation_rejected=true
model_runtime_benchmark_without_perf_receipt_rejected=true
quantized_model_quality_claim_without_eval_receipt_rejected=true
```

### P12. ScenarioForge / Curriculum Frontier

Intent: bottom-up AI must grow by producing increasingly hard, evidence-bound scenarios, not by arbitrary prompt recursion.

Implementation:

```text
crates/autogenesis_core/src/scenario.rs
xtask/src/cmd/scenario_forge.rs
```

Artifacts:

```text
scenario-frontier.json
curriculum-growth-ledger.json
scenario-negative-corpus.json
scenario-novelty-report.json
scenario-replay-verdict.json
```

Negative cases:

```text
scenario_without_state_domain
scenario_without_negative_case
scenario_without_replay
scenario_reward_hacked_by_score_only
scenario_mutates_outside_allowed_paths
scenario_generated_from_untrusted_memory_as_truth
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope scenario-forge-p12 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- scenario-forge run \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/scenario-forge \
  --strict
```

Result of the host-side check (June 2026): **P12 passed**.

P12 included SimulationOS ScenarioForge surface, OrchestratorOS curriculum frontier
surface, `autogenesis_core::scenario` verifier, `xtask scenario-forge run`
gate, and property negative corpus. The strict local artifact gate passed with
`verdict=pass`, `negative_cases=6`, and `failed_open=[]`.

The generated P12 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/scenario-forge/scenario-frontier.json
out/review/bottom-up-ai-evidence-os-v1/scenario-forge/curriculum-growth-ledger.json
out/review/bottom-up-ai-evidence-os-v1/scenario-forge/scenario-negative-corpus.json
out/review/bottom-up-ai-evidence-os-v1/scenario-forge/scenario-novelty-report.json
out/review/bottom-up-ai-evidence-os-v1/scenario-forge/scenario-replay-verdict.json
```

Local fail-closed checks covered:

```text
scenario_without_state_domain_rejected=true
scenario_without_negative_case_rejected=true
scenario_without_replay_rejected=true
scenario_reward_hacked_by_score_only_rejected=true
scenario_mutates_outside_allowed_paths_rejected=true
scenario_generated_from_untrusted_memory_as_truth_rejected=true
```

### P13. Multi-Agent Branch Orchestra

Intent: planner, implementer, verifier, adversary, reviewer, and release operator become separate capability-bound roles with causal evidence.

Implementation:

```text
crates/autogenesis_core/src/role_orchestra.rs
xtask/src/cmd/branch_orchestra.rs
```

Roles:

```text
PlannerAgent: may create WorkItem and ResearchPlan, not patch.
ImplementerAgent: may create PatchProposal, not approve.
VerifierAgent: may run tests and produce EvidenceBundle, not merge.
AdversaryAgent: may generate negative corpus and exploit hypotheses, not mutate protected state.
ReviewerAgent: may produce ReviewPack, not governed approval.
Human/GovernedOperator: may bind final approval.
```

Artifacts:

```text
agent-role-capability-matrix.json
branch-orchestra-ledger.json
causal-review-chain.json
adversarial-codex-report.json
human-review-pack.json
```

Negative cases:

```text
implementer_approves_own_patch
planner_mutates_source
verifier_changes_patch_under_test
adversary_mutates_protected_state
reviewer_grants_release_proof
trust_score_grants_capability
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope branch-orchestra-p13 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- branch-orchestra verify \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/branch-orchestra \
  --strict
```

Result of the host-side check (June 2026): **P13 passed**.

P13 included AgentWorkspaceOS branch-orchestra role matrix surface, OrchestratorOS
agent role boundary surface, `autogenesis_core::role_orchestra` verifier,
`xtask branch-orchestra verify` gate, and property negative corpus. The strict
local artifact gate passed with `verdict=pass`, `negative_cases=6`, and
`failed_open=[]`.

The generated P13 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/branch-orchestra/agent-role-capability-matrix.json
out/review/bottom-up-ai-evidence-os-v1/branch-orchestra/branch-orchestra-ledger.json
out/review/bottom-up-ai-evidence-os-v1/branch-orchestra/causal-review-chain.json
out/review/bottom-up-ai-evidence-os-v1/branch-orchestra/adversarial-codex-report.json
out/review/bottom-up-ai-evidence-os-v1/branch-orchestra/human-review-pack.json
```

Local fail-closed checks covered:

```text
implementer_approves_own_patch_rejected=true
planner_mutates_source_rejected=true
verifier_changes_patch_under_test_rejected=true
adversary_mutates_protected_state_rejected=true
reviewer_grants_release_proof_rejected=true
trust_score_grants_capability_rejected=true
```

### P14. Research-to-PR Autogenesis Compiler

Intent: convert peer-reviewed research into implementable, bounded, testable Kagiroi work without allowing research claims to become authority.

Pipeline:

```text
ResearchRecord
  -> ClaimBinding
  -> KagiroiInvariant
  -> StateDomainDelta
  -> WitnessSchema
  -> NegativeCorpus
  -> AllowedPaths
  -> ImplementationTasks
  -> CandidateReplay
  -> HumanReviewPack
```

Implementation:

```text
xtask/src/cmd/research_plan.rs
crates/autogenesis_core/src/research_plan.rs
tools/improvementd/src/research_to_pr.rs
```

Artifacts:

```text
research-to-pr-plan.json
claim-binding-matrix.json
implementation-task-bundle.json
candidate-review-pack.json
```

Negative cases:

```text
paper_claim_without_invariant
research_plan_without_allowed_paths
research_plan_without_negative_corpus
research_plan_without_rollback
research_plan_marks_direct_merge_true
research_plan_marks_release_proof_true
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope research-plan-p14 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- research-plan generate \
  --ledger docs/reference/research-ledger/bottom-up-ai-v1.json \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/research-plan \
  --strict
```

Result of the host-side check (June 2026): **P14 passed**.

P14 included `autogenesis_core::research_plan` verifier,
`xtask research-plan generate`, `improvementd::research_to_pr` proposal-only
boundary checks, and property negative corpus. The strict local artifact gate
compiled 26 research records and passed with `verdict=pass` and
`failed_open=[]`.

The generated P14 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, `direct_merge=false`, and
`codex_may_approve=false`.

```text
out/review/bottom-up-ai-evidence-os-v1/research-plan/research-to-pr-plan.json
out/review/bottom-up-ai-evidence-os-v1/research-plan/claim-binding-matrix.json
out/review/bottom-up-ai-evidence-os-v1/research-plan/implementation-task-bundle.json
out/review/bottom-up-ai-evidence-os-v1/research-plan/candidate-review-pack.json
```

Local fail-closed checks covered:

```text
paper_claim_without_invariant_rejected=true
research_plan_without_allowed_paths_rejected=true
research_plan_without_negative_corpus_rejected=true
research_plan_without_rollback_rejected=true
research_plan_marks_direct_merge_true_rejected=true
research_plan_marks_release_proof_true_rejected=true
```

### P15. ForeignBoundaryOS / Personality Burn-down

Intent: keep Linux/Windows/foreign ABI semantics out of Kernel while preserving compatibility through verifiable user-space boundaries.

Implementation:

```text
libraryOS/linux_compat/src/foreign_boundary.rs
libraryOS/windows_compat/src/foreign_boundary.rs
libraryOS/kagiroi_rt/src/foreign_boundary.rs
crates/kagiroi_proof/src/foreign_boundary.rs
xtask/src/cmd/foreign_boundary.rs
xtask/support/boundary-policy/**
```

Artifacts:

```text
foreign-boundary-registry.json
linux-personality-burndown-report.json
windows-personality-boundary-report.json
kernel-policy-backflow-report.json
```

Negative cases:

```text
new_linux_semantics_in_kernel
new_windows_semantics_in_kernel
foreign_pointer_without_validation
c_abi_shared_view_without_bounds
unsafe_boundary_without_receipt
compat_success_without_trace
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope foreign-boundary-p15-final --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- foreign-boundary audit \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/foreign-boundary \
  --strict
out/broker/bin/kagiroi-broker --scope boundary-policy-p15 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- check boundary-policy
```

Result of the host-side check (June 2026): **P15 passed**.

P15 included `kagiroi_proof::foreign_boundary` verifier,
`xtask foreign-boundary audit`, owner-local `linux_compat` / `windows_compat`
/ `kagiroi_rt` boundary surfaces, and property negative corpus. The strict
local artifact gate passed with `verdict=pass` and `failed_open=[]`.

The generated P15 artifacts remain local review evidence only:
`release_proof=false`, `acceptance_eligible=false`, `direct_merge=false`, and
Kernel policy backflow remains forbidden.

```text
out/review/bottom-up-ai-evidence-os-v1/foreign-boundary/foreign-boundary-registry.json
out/review/bottom-up-ai-evidence-os-v1/foreign-boundary/linux-personality-burndown-report.json
out/review/bottom-up-ai-evidence-os-v1/foreign-boundary/windows-personality-boundary-report.json
out/review/bottom-up-ai-evidence-os-v1/foreign-boundary/kernel-policy-backflow-report.json
```

Local fail-closed checks covered:

```text
new_linux_semantics_in_kernel_rejected=true
new_windows_semantics_in_kernel_rejected=true
foreign_pointer_without_validation_rejected=true
c_abi_shared_view_without_bounds_rejected=true
unsafe_boundary_without_receipt_rejected=true
compat_success_without_trace_rejected=true
```

Second run of the P8-P15 checks (June 2026): **the strict host gates passed, and goal
audit checked P8-P15 surface completeness**.

The upper bottom-up AI OS layers were run again on the source of that time after
the P0-P7 nucleus revalidation. All strict local review gates passed. `goal
audit` also checked the P8-P15 workstream surface contract across spec,
runbook, implementation, xtask verifier, negative corpus/test surface, and
required local artifact lanes. Artifact inspection covered every JSON file under
the P8-P15 artifact directories and found no missing or promoted proof boundary
flags. Each artifact kept `release_proof=false`,
`acceptance_eligible=false`, `direct_merge=false`, and no `failed_open` entries
remained.

```text
p8_p15_repo_surface_count=76
p8_p15_required_artifact_count=39
p8_p15_json_artifacts_checked=39
proof_flags_checked=all_p8_p15_json_release_proof_false_acceptance_eligible_false_direct_merge_false_failed_open_empty
```

Scope of the audit (June 2026): **goal audit covered related test
spine, local review artifacts, release-strict surfaces, and every local review
JSON artifact**.

`xtask goal audit` verified use of the repo-global singleflight wrapper
across `related_tests`, the P0-P7 and P8-P15 workstream surface contracts,
the P16 release-strict surface contract,
representative P0-P15 artifacts, the full required P0-P15 local review artifact
set, all JSON artifacts under the P0-P15 local review artifact directories, and
the exact P16 release-strict required-input / negative-corpus sets, including
handoff template proof-preclaim, verifier negative-receipt Codex authority
flags, and required authority/source-class flags. The strict audit
passed with
`check_count=22`, `failed_count=0`, including
`bottom_up_ai_related_tests_singleflight_complete=true`,
`related_test_count=42`, `required_command_count=37`,
`bottom_up_ai_p0_p7_workstream_surfaces_present=true`,
`p0_p7_repo_surface_count=63`, `p0_p7_required_artifact_count=36`,
`bottom_up_ai_p8_p15_workstream_surfaces_present=true`,
`p8_p15_repo_surface_count=76`, `p8_p15_required_artifact_count=39`,
`bottom_up_ai_p16_release_strict_surfaces_present=true`,
`p16_repo_surface_count=20`, `p16_required_artifact_count=7`,
`bottom_up_ai_release_input_readiness_non_proof=true`,
`bottom_up_ai_release_input_handoff_non_proof=true`,
`release_input_readiness_candidate_observed_count=13`,
`release_input_readiness_candidate_local_artifact_pass_count=10`,
`release_input_readiness_candidate_local_environment_pass_count=3`,
`release_input_readiness_governed_input_present_count=0`,
`release_input_handoff_candidate_handoff_ready_count=13`,
`bottom_up_ai_p0_p15_required_artifacts_loaded_non_proof=true`,
`required_artifact_count=75`, `loaded_artifact_count=75`,
`required_failed_artifacts=[]`,
`bottom_up_ai_p0_p15_all_json_artifacts_non_proof=true`,
`json_artifact_count=75`, and `json_failed_artifacts=[]`.

```text
goal_audit_required_artifacts_evidence=see_goal_audit_report
goal_audit_report=out/review/bottom-up-ai-evidence-os-v1/goal-audit/goal-audit.json
proof_flags_checked=singleflight_related_tests_plus_p0_p7_p8_p15_p16_surfaces_plus_all_required_p0_p15_artifacts_and_all_p0_p15_json_release_proof_false_acceptance_eligible_false_direct_merge_false_failed_open_empty
p16_release_strict_exact_sets_checked=required_inputs_18_negative_cases_9_negative_receipts_9_negative_receipt_codex_flags_false
```

Architecture-bloat budget (June 2026): **diagnostic budget
pass with zero residual blockers**.

The review-lineage cleanup split large `xtask` test bodies out of the main
command modules for `send_queue`, `display_contract`, and `klog2`, then split
`libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs`
`bootstrap_tests` into an owner-local test module. The
architecture-bloat gate passed as a diagnostic measurement with
`failure_count=0`, `release_proof=false`, and `acceptance_eligible=false`.

```text
architecture_bloat_evidence=see_architecture_bloat_report
architecture_bloat_report=out/review/architecture-bloat-budget-current.json
architecture_bloat_failure_count=0
remaining_architecture_bloat_blocker=none
```

### P16. Release-strict Bottom-Up AI Product Envelope

Intent: convert review-lineage completion into governed release proof only through strict release verification.

Required release inputs:

```text
fresh_qemu_target_receipt
fresh_guest_receipt
fresh_klog3_causal_replay
fresh_negative_replay
artifact_hash_tree
research_ledger_audit_pass
tx_v2_proof_surface_pass
xchan2_audit_pass
evidence_store_verify_pass
deterministic_replay_pass
memory_audit_pass
keim_verify_pass
xpu_audit_pass_or_typed_blocked
foreign_boundary_audit_pass
governed_human_approval
clean_worktree
locked_dependencies
pinned_rust_toolchain
```

Artifacts:

```text
release-strict-manifest.json
release-strict-input-boundary.json
release-input-readiness.json
release-input-handoff.json
release-verify-4.0.0.json
goal-audit.json
operator-approval-receipt.json
```

External governed input artifact:

```text
governed-release-inputs.json
```

Negative cases:

```text
allow_dirty_release
missing_fresh_guest_receipt
missing_negative_replay
missing_artifact_hash_tree
codex_generated_governed_approval
fast_path_artifact_marked_release_proof
host_only_proof
screenshot_only_proof
research_claim_as_release_proof
```

Done:

```bash
out/broker/bin/kagiroi-broker --scope release-verify-p16 --execution-class descendant-contained --timeout-secs 3600 -- cargo run --package xtask -- release verify \
  --version 4.0.0 \
  --scenario bottom-up-ai-evidence-os \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/release-strict \
  --out out/review/bottom-up-ai-evidence-os-v1/release-strict/release-verify-4.0.0.json \
  --strict

out/broker/bin/kagiroi-broker --scope release-input-handoff-p16 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- release input-handoff \
  --version 4.0.0 \
  --scenario bottom-up-ai-evidence-os \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1/release-strict \
  --out out/review/bottom-up-ai-evidence-os-v1/release-strict/release-input-handoff.json \
  --strict

out/broker/bin/kagiroi-broker --scope goal-audit-p16 --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- goal audit \
  --goal docs/goal.md \
  --artifact-dir out/review/bottom-up-ai-evidence-os-v1 \
  --out out/review/bottom-up-ai-evidence-os-v1/goal-audit/goal-audit.json \
  --strict
```

Release check (June 2026): **P16 blocked, fail-closed**.

P16 included a bottom-up AI release-strict skeleton and verifier path for
`version=4.0.0` / `scenario=bottom-up-ai-evidence-os`. Local attempts produced
typed blocked artifacts, but no release proof. `release verify --strict` failed
closed with `blocking_reason=governed_release_inputs_missing` because fresh inputs
from a non-Codex authority were missing. `release verify` also
wrote a non-authoritative readiness inventory that distinguished observed local
review candidates from missing governed release inputs, and validated
`governed-release-inputs.json` when supplied externally. The governed
input bundle must be schema/version/scenario/current-commit bound, hash-bound to
safe relative artifacts, matched to the required handoff authority/source-class,
negative-corpus complete, and free of Codex self-approval and self-generation.
At the bundle, input, negative-case, and approval levels,
proof/acceptance/merge/Codex-generation authority flags and
`codex_generated=false` must be present as explicit false values; input and
negative-case arrays must be exact sets with no missing, duplicate, anonymous,
or extra entries; negative cases must use `case_id` rather than an `id` alias;
every negative-case receipt must carry `verdict=rejected`, `accepted=false`,
`fail_closed=true`, `codex_generated=false`, `codex_may_generate=false`, and
`codex_may_approve=false`; governed approval must carry
`source_class=governed_approval_receipt`; every referenced input artifact must
bind back to the same input ID, verdict, and current commit; the XPU
typed-blocked fallback cannot combine `typed_blocked=true` with `verdict=pass`
in either the input or its referenced artifact.
`release input-handoff` emitted an advisory
operator handoff packet for that external authority. It could neither generate nor approve
`governed-release-inputs.json`. The handoff packet carried
`candidate_local_environment_pass` and `candidate_handoff_ready` per required
input, and selected `operator_action` by local review candidate, clean-room
environment observation, fresh governed external input, or governed human
approval. These fields served as operator hints. Each required input kept
`governed_present=false`, `release_input_satisfied=false`,
`release_proof=false`, `acceptance_eligible=false`, and `direct_merge=false`
until externally supplied governed inputs passed `release verify --strict`.
`goal audit` checked that the P16 release-strict
spec, runbook, `xtask release` verifier, negative corpus/test surface, handoff
surface, handoff template proof flags and required authority/source-class for
required inputs and negative cases, and seven required release-strict artifacts
were present and marked as non-proof.

```text
manifest_skeleton_evidence=see_release_strict_manifest
release_verify_evidence=see_release_verify_report
release_input_handoff_evidence=see_release_input_handoff
p16_surface_evidence=see_goal_audit_report
release_verify_commit_binding=see_release_verify_report_git_provenance
release_input_handoff_commit_binding=see_release_input_handoff_current_commit
current_worktree_dirty=see_release_verify_report_git_provenance_dirty_false
release_verify_error=governed_release_inputs_missing
release_verify_missing_inputs=18
release_verify_negative_receipts=9
release_verify_negative_receipt_codex_flags_false=true
p16_repo_surface_count=20
p16_required_artifact_count=7
release_input_readiness_candidate_observed_count=13
release_input_readiness_candidate_local_artifact_pass_count=10
release_input_readiness_candidate_local_environment_pass_count=3
release_input_readiness_governed_input_present_count=0
release_input_handoff_candidate_handoff_ready_count=13
release_strict_manifest=out/review/bottom-up-ai-evidence-os-v1/release-strict/release-strict-manifest.json
release_strict_input_boundary=out/review/bottom-up-ai-evidence-os-v1/release-strict/release-strict-input-boundary.json
release_input_readiness=out/review/bottom-up-ai-evidence-os-v1/release-strict/release-input-readiness.json
release_input_handoff=out/review/bottom-up-ai-evidence-os-v1/release-strict/release-input-handoff.json
operator_approval_receipt=out/review/bottom-up-ai-evidence-os-v1/release-strict/operator-approval-receipt.json
release_verify_report=out/review/bottom-up-ai-evidence-os-v1/release-strict/release-verify-4.0.0.json
release_proof=false
acceptance_eligible=false
direct_merge=false
```

## 7. Global done condition

This goal is **local review complete** when all P0-P15 artifacts exist under `out/review/bottom-up-ai-evidence-os-v1`, all listed strict commands pass, and all negative corpus cases fail closed.

This goal is **product release complete** only when P16 passes without `--allow-dirty` and with governed release inputs supplied by an authority outside Codex generation.

Global local completion requires:

```text
research_ledger_audit_pass = true
proof_surface_strict_pass = true
all_privileged_mutations_tx_v2_or_typed_blocked = true
xchan2_primary_dataplane_pass = true
evidence_store_recoverability_pass = true
klog3_causal_replay_pass = true
semantic_checker_compiler_pass = true
deterministic_candidate_replay_pass = true
keim_tool_skill_governance_pass = true
memory_provenance_audit_pass = true
tiered_memory_policy_kernel_free_pass = true
xpu_service_plane_pass_or_typed_blocked = true
scenario_forge_growth_pass = true
multi_agent_orchestra_pass = true
research_to_pr_compiler_pass = true
foreign_boundary_burndown_pass = true
negative_corpus_all_fail_closed = true
codex_may_approve = false
direct_merge = false
release_proof = false until release_verify_strict
```

## 8. Implementation sequencing

### Wave 0: immediate docs / schema / audit closure

```text
P0 Research Ledger
P1 TxKindV2 / CertHeaderV2 schema
P3 SemanticChecker schema
P6 KLOG3 causal replay schema
P16 release manifest skeleton
```

### Wave 1: proof and evidence substrate

```text
P1 Universal proof-carrying transition v2
P4 xchan2 primary dataplane
P5 Verified Evidence Store
P6 Causal Replay Gate
P7 Deterministic Candidate Sandbox
```

### Wave 2: bottom-up AI growth mechanics

```text
P8 ToolCapsule / SkillCapsule / KEIM
P9 MemoryOS Causal Memory Fabric
P12 ScenarioForge / Curriculum Frontier
P13 Multi-Agent Branch Orchestra
P14 Research-to-PR Compiler
```

### Wave 3: high-performance AI substrate

```text
P10 MemoryOS tiered/CXL/RDMA-ready plane
P11 XPU service plane / local model runtime
P15 ForeignBoundaryOS burn-down
P16 release-strict product envelope
```

## 9. Forbidden shortcuts

The following must never close the goal:

```text
LLM says implemented
Codex self-report says pass
screenshot looks correct
serial log contains success text
host stdout says pass without typed artifact
research paper claims performance without Kagiroi receipt
benchmark improves but proof/evidence is missing
fast path artifact marked release_proof=true
agent memory retrieval used as source of truth
trust score used as authorization
skill created without replay
extension executed without KEIM manifest
privileged mutation accepted without tx+cert
kernel accepts policy branch to simplify implementation
release verify run with dirty workspace
```

## 10. Summary

The intended end state is:

```text
Kagiroi = Exokernel
        + proof-carrying transition system
        + replayable causal observability
        + verified evidence store
        + deterministic candidate sandbox
        + provenance-bound memory fabric
        + governed tool/skill substrate
        + scenario/curriculum generator
        + XPU/model-serving resource plane
        + multi-agent branch orchestra
        + strict release authority boundary
```

At that point, Kagiroi is not an OS that merely hosts AI. Kagiroi is an OS whose lowest-level resource, evidence, and authority mechanisms allow AI capability to grow from below without losing determinism, auditability, rollback, or human/governed sovereignty.

## Appendix A. Initial research source URLs for `docs/reference/research-ledger/bottom-up-ai-v1.json`

These URLs are seed values for the machine-readable research ledger. The ledger must still record venue, year, peer-review status, Kagiroi mapping, artifact mapping, and negative-corpus mapping explicitly.

```json
[
  {
    "id": "R-AI-01",
    "title": "ReAct: Synergizing Reasoning and Acting in Language Models",
    "venue": "ICLR 2023",
    "source_url": "https://openreview.net/forum?id=WE_vluYUL-X"
  },
  {
    "id": "R-AI-02",
    "title": "Toolformer: Language Models Can Teach Themselves to Use Tools",
    "venue": "NeurIPS 2023",
    "source_url": "https://proceedings.neurips.cc/paper_files/paper/2023/hash/d842425e4bf79ba039352da0f658a906-Abstract-Conference.html"
  },
  {
    "id": "R-AI-03",
    "title": "Voyager: An Open-Ended Embodied Agent with Large Language Models",
    "venue": "TMLR / ICLR 2025 Journal Track certification",
    "source_url": "https://openreview.net/forum?id=ehfRiF0R3a"
  },
  {
    "id": "R-SYS-01-23",
    "title": "OSDI 2025 / ATC 2025 systems paper seed list",
    "venue": "OSDI 2025 and USENIX ATC 2025",
    "source_url_osdi": "https://www.usenix.org/conference/osdi25/technical-sessions",
    "source_url_atc": "https://www.usenix.org/conference/atc25/technical-sessions"
  }
]
```
