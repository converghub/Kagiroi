---
doc_id: ARCH-TARGET-RESIDENT-INTELLIGENCE-V1
type: target
status: active
owner:
  - architecture
  - orchestratoros
  - memoryos
  - displayos
  - proof
version: v1
source_of_truth: docs/architecture/target/resident_intelligence_v1.md
applies_to:
  - docs/architecture/target/resident_intelligence_v1.md
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:

validated_at:
  commit: pending-resident-intelligence-2.1-3.0-doc-pack
  ci_job: pending-doc-governance
replaced_by: null
generated_from: null
---
# Resident Intelligence Architecture v1

This is a long-term design. Kagiroi does not implement it. The sample types that
once checked these ideas were not reachable from any running program, and were
removed from the public version on 2026-12-25.

## First-Class Objects

- ResidentAgentSession
- AgentEpisode
- EvidenceTimeline
- ExperienceGraph
- PreferenceGraph
- TrustGraph
- TaskGraph
- IntentGraph
- ApprovalQueue
- RollbackAnchor
- ModePolicy
- SkillCandidate
- ToolCandidate
- AgentRole

## Ownership

| Subsystem | Ownership |
| --- | --- |
| OrchestratorOS | resident session, task graph, autonomy policy, approval queue, rollback enforcement |
| MemoryOS | experience, preference, trust, provenance, staleness, revocation |
| DisplayOS | Agent Home, evidence timeline UI, approvals, rollback view, UI receipts |
| Tool registry | toolsmith lifecycle, sandbox, registration, provenance, rollback recipe |
| Browser integration | external ingress receipts and screenshot non-proof discipline |
| kagiroi_proof | claim acceptance, evidence graph, negative corpus, forbidden patterns |
| xtask | run, audit, verify, doc gates, release gates |

## Non-Negotiables

- Memory is not truth without provenance.
- Preference is not permission.
- Trust is not authorization.
- Prompt personality is not personality.
- UI state and screenshots are not proof.
- Generated tool output is not proof.
- User authority remains the root of authority.

## Object Contracts and Rejection Baseline

| Object | Invariants |
| --- | --- |
| Effect authorization | Effect class and authorization mode are separate axes. The highest effect class stays forbidden. Action scope must stay within the lease. |
| Evidence timeline | Every event carries a source receipt. Screenshot-only entries are not proof. Causal order mismatch invalidates acceptance. |
| Experience graph | Records observations, not preferences. Derived claims carry provenance. Failure, user-correction, and rollback outcomes are retained. |
| Personal operating intelligence closeout | The support envelope bounds every daily-driver claim. A person can always inspect, pause, revoke, reset, and roll back. |

Rejection baseline for all four objects: missing provenance, digest mismatch,
self-report or UI screenshot certifying state, and a rollback-affecting
mutation without a receipt are rejected.

## Threat Model and Object Introduction

| Threat | From | Required evidence | Fail-closed rule |
| --- | --- | --- | --- |
| Memory treated as truth | 2.1.0 | provenance and staleness metadata | reject claim |
| Preference treated as permission | 2.2.0 | policy evaluation receipt | reject action |
| Generated tool privilege escalation | 2.5.0 | sandbox, manifest, verifier, rollback | reject registration |
| Hidden mode or personality mutation | 2.6.0 | mode switch receipt | reject mutation |
| Trust treated as authorization | 2.7.0 | explicit authorization mode | reject action |
| Daily-driver overclaim | 2.8.0 | support envelope closeout | reject claim |
| Agent ecology role escalation | 2.9.0 | role lease and approval receipt | reject delegation |
