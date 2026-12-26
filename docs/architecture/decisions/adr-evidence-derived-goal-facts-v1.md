---
doc_id: ADR-EVIDENCE-DERIVED-GOAL-FACTS-V1-2026-07-25
type: architecture
title: Evidence-Derived Goal Facts V1
status: design_frozen_implementation_pending
owner:
  - architecture
  - proof
  - autogenesis
  - remoteops
  - lifecycle
  - networkos
  - codex_app
version: 2026-07-25
source_of_truth: docs/goal.md
depends_on:
  - docs/architecture/decisions/adr-flight-linearization-v1.md
  - docs/architecture/decisions/adr-execution-generation-cohort-v1.md
  - docs/architecture/decisions/adr-remoteops-authenticated-channel-v2.md
  - docs/specs/artifact_transport_v1.md
applies_to:
  - docs/goal.md
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/autogenesis/**
  - apps/codex_app_server/src/**
  - libraryOS/networkos/src/**
  - libraryOS/diagnosticsos/src/**
  - libraryOS/linux_compat/src/**
  - tools/mcp_bridge/src/**
related_tests:
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/autogenesis/tests.rs
supersedes:
  - direct-product-messaging-boolean-writes
  - health-as-product-proof
  - remoteops-response-as-product-proof
validated_at:
  commit: pending-phase-3-architecture-adrs
  ci_job: not-run-phase-3-docs-only
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# Evidence-Derived Goal Facts V1

## 1. Status and decision

This ADR freezes the derivation contract only. It does not edit
`docs/goal.md`, set
`active_execution_goal_remoteops_authenticated_transport`,
`active_execution_goal_initial_process_lifecycle_transport`,
`active_execution_goal_linux_process_lifecycle_production_origin_count`,
`active_execution_goal_product_messaging` or
`active_execution_goal_fresh_backend_response`, create an acceptance artifact,
or claim release proof. The current false/unresolved product facts remain
unchanged until a production evidence graph satisfies the pure verifier.

`docs/goal.md` defines predicates and milestone intent. Runtime truth is emitted
only by one deterministic verifier:

```text
immutable typed evidence graph
  -> schema and digest validation
  -> exact same-run identity join
  -> invalidation dominance
  -> pure predicate evaluation
  -> atomic kagiroi.goal_facts.v1 artifact
```

Health handlers, task handlers, RemoteOps responses, NetworkOS reports,
manifests, UI, and humans do not write product facts directly.

## 2. Fact classes are separate

The following are not aliases:

| Fact class | Meaning |
| --- | --- |
| `health_check_passed` | one component answered an operational health probe |
| `active_execution_goal_remoteops_authenticated_transport` | the exact V2 channel terminal receipt below verified |
| `active_execution_goal_initial_process_lifecycle_transport` | the exact lifecycle L0 cohort receipt and sole production origin below verified |
| `active_execution_goal_linux_process_lifecycle_production_origin_count` | the source-guarded count of distinct sealed lifecycle constructor origins |
| `active_execution_goal_product_messaging` | the complete causal product chain below verified |
| `active_execution_goal_fresh_backend_response` | product chain plus nonce/digest/sequence freshness verified |
| `acceptance_eligible` | an acceptance contract independently accepted the artifact |
| `release_proof` | a governed release run and its required evidence root verified |

One class never promotes another. In particular:

- RemoteOps completion is control-plane proof only;
- NetworkOS transport progress is data-plane progress only;
- app health is not task execution;
- stdout or an app response is not lifecycle or backend proof;
- true product facts do not automatically set acceptance or release flags.

Local `kagiroi.goal_facts.v1` output remains
`acceptance_eligible=false` and `release_proof=false` unless separate governed
verifiers produce their own artifacts. Those flags are not parameters to the
GoalFact evaluator.

### Canonical serialized field names

`kagiroi.goal_facts.v1` uses exactly:

```text
facts.active_execution_goal_remoteops_authenticated_transport.value
facts.active_execution_goal_initial_process_lifecycle_transport.value
facts.active_execution_goal_linux_process_lifecycle_production_origin_count.value
facts.active_execution_goal_product_messaging.value
facts.active_execution_goal_fresh_backend_response.value
```

These names match the predicate identifiers in `docs/goal.md`. Short keys
`remoteops_authenticated_transport`, `lifecycle_production_origin`,
`product_messaging`, and `fresh_backend_response` are legacy proposal/response
fields, not aliases in `kagiroi.goal_facts.v1`. The version-neutral
`active_execution_goal_remoteops_authenticated_transport` name is retained;
neither `_v1` nor `_v2` is appended to the GoalFact field. The V1 decoder
rejects short keys, duplicate long/short forms, unknown aliases, and
permissive fallback.

## 3. Exact same-run identity

Every positive edge used by
`active_execution_goal_product_messaging` and
`active_execution_goal_fresh_backend_response` joins on this complete tuple:

```text
(
  run_id,
  guest_boot_id,
  execution_domain_activation_receipt_digest,
  qemu_process_identity,
  remoteops_channel_instance_id,
  remoteops_terminal_receipt_digest,
  diagnosticsos_full_pid,
  diagnosticsos_root_generation,
  diagnosticsos_service_generation,
  diagnosticsos_authority_projection_receipt_digest,
  execution_cohort_id,
  service_generation,
  lifecycle_receipt_id,
  task_id,
  request_id,
  request_digest,
  request_nonce,
  process_full_pid,
  network_trace_id,
  backend_instance_id,
  backend_response_digest,
  artifact_stream_root
)
```

An artifact may authoritatively observe only its own subset, but the graph must
provide typed digest-bound edges that complete the whole tuple. Equal display
strings, timestamps, JSON IDs, PIDs without generation, source ports, filenames,
or a shared directory are not join keys.

The current generic evidence graph is insufficient unless it can represent
this complete product tuple, exact producer/verifier schemas, invalidation
edges, and artifact completeness. Existing artifacts are not retrospectively
promoted by filename or best-effort correlation.

## 4. Required evidence nodes and causal edges

The verifier consumes immutable, schema-validated nodes for:

1. authenticated RemoteOps ingress and exact V2 session terminal;
2. bounded task admission with request digest/nonce;
3. authoritative lifecycle launch receipt for the exact full PID;
4. Codex task dispatch and process-running transition;
5. NetworkOS request-consumed receipt for the exact trace/request;
6. authenticated backend response bound to nonce, digest, backend instance,
   and sequence;
7. guest response-consumed/delivered receipt;
8. process exit and wait/reap terminal where the task contract requires it;
9. ArtifactStream completeness root with chunk sequence, payload digest, host
   ACK, post-ACK guest cursor advance, and no loss/invalidation;
10. the source-guarded lifecycle production-origin inventory; and
11. all relevant cancellation, loss, contradiction, timeout, overflow, and
    terminal invalidation edges.

Each edge binds producer identity, verifier digest, artifact digest, predecessor
identity, transition sequence, and the exact tuple projection it carries.
Self-reported booleans are observations only.

### Trust and proof boundary

Each producer is trusted only for its typed local observation: DiagnosticsOS
for its authenticated dispatch/terminal edges, the V2 host verifier for the
exact channel observation, lifecycle for exact process transition, NetworkOS
for exact request/response transport transition, and ArtifactStream for its own
completeness ledger. The lifecycle source guard is trusted only for the exact
constructor-origin inventory at its bound source digest. No producer may assert
the composed product predicate. The sole GoalFact verifier is trusted only to
validate and join immutable inputs; it cannot manufacture authority or repair
a missing edge.

Guest JSON, component health, source endpoint, timestamps, filenames, mutable
current pointers, serial text, screenshots, stdout, UI state, and Codex
self-report are untrusted. The derived fact artifact is product observation,
not acceptance or release authority.

## 5. Invariants and pure predicates

The logical `RemoteOpsAuthenticatedTransport` predicate serialized only as
`active_execution_goal_remoteops_authenticated_transport` is:

```text
ExactlyOneSchemaValidated(
  schema = kagiroi.remoteops.authenticated_channel_terminal.v2
  contract = remoteops.authenticated_channel.v2
)
AND execution_class = descendant-contained
AND ActiveOsBackedExecutionDomainReceiptVerified
AND RemoteOpsChannelBindingV2Verified
AND DiagnosticsOsAuthorityProjectionReceiptVerified
AND RequestAndResponseMacVerified
AND ExactTerminalComplete
AND SameRun
AND NOT Invalidated
```

Only the immutable V2 channel terminal receipt defined by
`RemoteOps Authenticated Channel V2` can satisfy this predicate. A QUIC/TLS V1
receipt, security-floor report, protocol-unit result, channel progress event,
RemoteOps response, or compatibility projection always derives `false` or
invalidated. The GoalFact name remains version-neutral even though its sole
current evidence contract is V2.

The lifecycle source count serialized as
`active_execution_goal_linux_process_lifecycle_production_origin_count` is:

```text
CountDistinct(
  source-guarded real sealed constructor origins
  bound to LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1
)
```

The logical `InitialProcessLifecycleTransport` predicate serialized only as
`active_execution_goal_initial_process_lifecycle_transport` is:

```text
active_execution_goal_linux_process_lifecycle_production_origin_count = 1
AND ExactlyOneSchemaValidated(
  schema = kagiroi.execution_generation_cohort.receipt.v1
  profile = lifecycle_initial_registration
)
AND ExactLinuxCompatAndOrchestratorOsGenerations
AND BootInfoSealed
AND ProtectedEndpointProjectionComplete
AND RegistryAckPrepared
AND GenericCohortCommitV1TerminalComplete
AND RouteAndAdmissionShareCommitEpoch
AND SameRun
AND NOT Invalidated
```

A manually changed counter, an admitted-creator receipt without the cohort
terminal, a registry ACK without the generic commit, or a local mechanism test
cannot satisfy either lifecycle field.

The logical `ProductMessaging` predicate serialized only as
`active_execution_goal_product_messaging` is:

```text
RemoteOpsAuthenticatedTransport
AND InitialProcessLifecycleTransport
AND AuthoritativeTaskLaunch
AND NetworkRequestConsumed
AND BackendResponseAuthenticated
AND ResponseDeliveredToGuest
AND ArtifactStreamComplete
AND SameRun
AND NOT Invalidated
```

The logical `FreshBackendResponse` predicate serialized only as
`active_execution_goal_fresh_backend_response` is:

```text
ProductMessaging
AND response.request_nonce = request.request_nonce
AND response.request_digest = request.request_digest
AND response.backend_sequence > run_watermark
AND NOT ReplaySeen(response)
```

Wall-clock freshness is neither required nor sufficient. Changing a timestamp
cannot make an old response fresh. The run watermark is itself a typed
same-backend/run input fixed before request dispatch.

Invalidation dominates every positive observation. A later screenshot,
health response, duplicate terminal, stdout suffix, or best-effort retry cannot
mask a loss, sequence gap, wrong digest, cancellation race, or contradictory
terminal.

## 6. Verifier state machine

```text
InputsUnresolved
  -> EvidenceRootsLoaded
  -> SchemasAndDigestsVerified
  -> ProducerAuthorityVerified
  -> SameRunGraphJoined
  -> InvalidationClosureEvaluated
  -> PredicatesEvaluated
  -> FactSetCommitted

any validation contradiction
  -> InvalidatedFactSetCommitted
```

Missing evidence yields a completed false/unresolved fact with an explicit
missing-node or missing-edge reason. Malformed, contradictory, stale, or
wrong-run evidence yields an invalidated fact set. Neither case is an exception
that allows a caller to preserve a prior true value.

The verifier is deterministic and side-effect free with respect to fact
evaluation:

- no network, QEMU, process launch, mutable current-target lookup, or wall clock
  is consulted after the immutable input manifest is fixed;
- input order does not affect output;
- the same byte-identical input root and verifier digest produce the same fact
  set and output digest;
- the verifier cannot synthesize a missing receipt or mutate source evidence;
- output is published atomically only after the complete fact set is derived.

## 7. Sole-writer and source-guard rule

`out/review/goal-facts.json` is the derived observation artifact. It is not a
replacement source of truth for the predicate definitions in `docs/goal.md`.

Exactly one implementation module owns construction of
`kagiroi.goal_facts.v1`. All other code receives an immutable verified result.

### Legacy reader/writer inventory

Legacy callers remain. For example,
`apps/codex_app_server/src/lib.rs` writes the short false-only response keys
and `xtask/src/cmd/run_parts/run_command_impl.rs` emits them in diagnostic
records.
Those response fields are not `kagiroi.goal_facts.v1` and cannot be reclassified
as its canonical facts. Implementation must refresh the complete source,
fixture, generator, and artifact inventory before cutover; this list is not a
caller-zero claim.

The version-neutral RemoteOps and lifecycle fields currently exist in
`docs/goal.md` as `false`, `false`, and `0`. This docs slice does not change
them. No production
`kagiroi.remoteops.authenticated_channel_terminal.v2`,
`kagiroi.execution_generation_cohort.receipt.v1`, or sole GoalFact writer
exists yet, so reader-zero/writer-zero and positive derivation are not
satisfied.

Before cutover, the new sole writer and parser remain feature-off and
non-authoritative. Existing response surfaces remain false-only. No producer
may emit a positive legacy field, and no reader may infer a canonical fact from
one.

### Atomic caller-zero cutover

One reviewed source commit performs the entire cutover:

1. component producers emit only their own typed source receipts; specifically,
   RemoteOps emits only the V2 channel terminal receipt and lifecycle emits only
   the cohort receipt plus source-guard inventory;
2. the sole `kagiroi.goal_facts.v1` verifier writes all five canonical fields
   and no component writes a GoalFact;
3. every production consumer reads only the schema-validated, digest-bound,
   immutable GoalFact artifact;
4. every short-key production reader, writer, projector, fixture ingress, and
   artifact field is deleted;
5. every V1/unsigned RemoteOps receipt reader/writer and every unsealed
   lifecycle-origin reader/writer is deleted;
6. a complete source inventory proves legacy reader caller count and legacy
   writer caller count are both zero;
7. the sole writer/parser and the repo-wide negative guard become active in
   that same commit; and
8. the negative corpus passes before any derived fact can become true.

There is no staged dual-read, dual-write, alias, compatibility shim, cached
prior value, or fallback to the legacy response. If any caller remains, the
cutover is blocked and all derived facts remain false/unresolved.

### Repo-wide negative guard

Outside an explicit test-only and retired-document allowlist, the guard rejects:

- serialized short-key literals `"remoteops_authenticated_transport"`,
  `"lifecycle_production_origin"`, `"product_messaging"`, and
  `"fresh_backend_response"` in production readers, writers, fixtures,
  generators, schemas, and artifact projectors;
- active/future use of `remoteops.authenticated_transport.v1`,
  `remoteops_authenticated_transport_v1`, a QUIC/TLS V1 receipt, or an unsigned
  response outside historical, negative-test, and caller-zero inventory
  allowlists;
- direct positive assignment of
  `active_execution_goal_remoteops_authenticated_transport`,
  `active_execution_goal_initial_process_lifecycle_transport`,
  `active_execution_goal_linux_process_lifecycle_production_origin_count`,
  `active_execution_goal_product_messaging` or
  `active_execution_goal_fresh_backend_response` outside the sole writer;
- any version-suffixed alias for the version-neutral
  `active_execution_goal_remoteops_authenticated_transport` field;
- hand-built `kagiroi.goal_facts.v1` JSON outside the sole writer;
- health, RemoteOps, NetworkOS, app, MCP, or UI code mutating a GoalFact;
- a second verifier, compatibility writer, cached true fallback, aliasing
  parser, or permissive unknown-field parser; and
- fixtures that can enter production paths.

Negative-test fixtures use an explicit test-only allowlist and cannot be linked
as production origins. The guard scans every production source generator and
artifact writer, not only one known literal or directory. It also proves that
the canonical long fields have exactly one production writer.

## 8. Output contract

The atomic output includes:

```text
schema = kagiroi.goal_facts.v1
input evidence-root digest
verifier binary/source digest
run and guest-boot identity
complete same-run tuple digest
facts.active_execution_goal_remoteops_authenticated_transport.value: bool
facts.active_execution_goal_initial_process_lifecycle_transport.value: bool
facts.active_execution_goal_linux_process_lifecycle_production_origin_count.value: u64
facts.active_execution_goal_product_messaging.value: bool
facts.active_execution_goal_fresh_backend_response.value: bool
per-fact evidence-node and edge digests
missing/invalidated reasons
fact-set terminal disposition
acceptance_eligible = false
release_proof = false
```

Evidence lists are content-addressed. Mutable paths, host stdout, serial text,
screenshots, Codex self-report, or raw JSON payloads are not evidence roots.

The verifier may produce a true product fact while the artifact remains
non-acceptance and non-release. A later acceptance or release verifier consumes
the immutable GoalFact artifact as one input and must independently bind its
governed run.

## 9. Dependency DAG

```text
B0 linearizable BuildFlightBroker
 |
+-------------------------+---------------------------+
|                         |                           |
C0 RemoteOps Channel V2   G0 Execution Cohort        E0 evidence graph schema
|                         |                           |
C1 V2 terminal receipt    L0 lifecycle cohort receipt E1 pure verifier core
|                         |
|                         L1 TaskSpawnExecV1
|                         |
+-- R0 active_execution_goal_remoteops_authenticated_transport
|                         |
|                         G1 active_execution_goal_linux_process_lifecycle_production_origin_count
|                         |
|                         G2 active_execution_goal_initial_process_lifecycle_transport
|                         |
+-----------------------> A0 bounded Codex task engine
                          |
                          N0 NetworkOS request/response causal receipts
                          |
                          X0 ArtifactStream completeness
                          |
                          P0 same-run graph join
                          |
                          P1 active_execution_goal_product_messaging derivation
                          |
                          P2 active_execution_goal_fresh_backend_response derivation
```

E0/E1 may be built before the product nodes exist, but all product facts remain
false/unresolved. P1/P2 cannot be used to justify an upstream implementation.

## 10. Rollback and removal conditions

The design rollback floor is
`ae4b0187b0626fdc279fe81b7ac396173a8f6cbe`. Implementation rollback uses
reviewed commits and `git revert`.

Derived fact rollback never deletes or edits source evidence. It invalidates
the derived projection, records the superseding verifier/input root, and
recomputes. A verifier regression returns facts to false/unresolved or typed
unavailable; it does not preserve a prior true cache.

Legacy short-key readers and writers are removed only by the atomic cutover
above, and only when:

1. the pure verifier and output schema exist;
2. every current reader consumes only the immutable verified result;
3. legacy short-key reader caller count is zero;
4. legacy short-key writer caller count is zero;
5. V1/unsigned RemoteOps receipt reader and writer caller counts are zero;
6. unsealed/manual lifecycle-origin reader and writer caller counts are zero;
7. canonical writer caller count outside the sole module is zero;
8. the reader-zero, writer-zero, sole-writer activation, and negative-guard
   changes are in one reviewed commit;
9. the complete RemoteOps, lifecycle, and product-chain negative corpus is
   green;
10. the repo-wide negative guard rejects reintroduction; and
11. a pre-removal rollback anchor is recorded.

There is no dual truth between a hand-maintained boolean and a derived fact.
Rollback cannot restore health-as-proof, RemoteOps-as-product-proof, or a
fixture-derived true value. The current tree has non-zero legacy readers and
writers, so this removal gate is not yet satisfied.

## 11. Required negative corpus

Every case below derives both
`facts.active_execution_goal_product_messaging.value=false` and
`facts.active_execution_goal_fresh_backend_response.value=false`:

RemoteOps-specific cases also derive
`facts.active_execution_goal_remoteops_authenticated_transport.value=false`.
Lifecycle-specific cases derive
`facts.active_execution_goal_initial_process_lifecycle_transport.value=false`;
the origin-count field remains the exact source-guarded count or becomes
invalidated, never a caller-selected value.

- security floor exists but no V2 channel terminal receipt exists;
- a QUIC/TLS V1, unsigned-response, protocol-unit, or host-only receipt is
  substituted for
  `kagiroi.remoteops.authenticated_channel_terminal.v2`;
- the V2 receipt has the wrong execution-domain activation receipt,
  `RemoteOpsChannelBindingV2`, DiagnosticsOS identity/generation, authority
  projection receipt, request/response MAC, terminal, or run;
- lifecycle origin count is zero, greater than one, manually assigned, or
  detached from the source-guard inventory;
- lifecycle cohort receipt is absent, wrong-schema, wrong-profile, partial,
  or bound to a different generic commit epoch;
- RemoteOps completes but no task dispatch exists;
- task dispatch exists but no authoritative CLI launch receipt exists;
- CLI launches but NetworkOS never consumes the request;
- request is consumed but no response exists;
- response belongs to an old run or guest boot;
- response carries an old request nonce;
- response request digest differs;
- response sequence is at/below the run watermark or replayed;
- response exists but ArtifactStream is incomplete;
- stdout alone reports success;
- backend payload digest mismatches;
- response terminal precedes the required child/task terminal transition;
- cancellation races with response completion;
- task/event ring overflows;
- an artifact chunk, host ACK, guest cursor advance, or completeness report is
  missing;
- app health alone succeeds;
- full PID slot matches but generation differs;
- lifecycle, task, network, backend, or artifact edge joins a different
  cohort/service generation;
- any relevant invalidation is present;
- mutable path, serial marker, screenshot, JSON self-report, or Codex
  self-report is substituted for a typed edge;
- a local true fact attempts to set `acceptance_eligible` or `release_proof`;
- an artifact contains only a legacy short key;
- one artifact contains both the canonical field and a legacy short key;
- a legacy reader, writer, projector, or fixture ingress remains at cutover;
- a V1/unsigned RemoteOps or unsealed lifecycle reader/writer remains at
  cutover;
- a version-suffixed RemoteOps GoalFact alias is emitted;
- a consumer attempts dual-read or alias fallback;
- a producer attempts dual-write;
- a missing or invalidated input attempts to preserve a cached prior true
  value.

Positive tests additionally require deterministic output under input
permutation and byte-identical output for the same evidence root/verifier
digest.

## 12. Explicit non-goals

- no edit to `docs/goal.md` values in this ADR slice;
- no hand-set product truth;
- no acceptance or release conversion;
- no wall-clock-only freshness;
- no product proof from one RemoteOps response or one NetworkOS report;
- no GoalFact field rename to a V1/V2-suffixed RemoteOps name;
- no short-key alias, compatibility reader, dual-write migration, or legacy
  response fallback.
