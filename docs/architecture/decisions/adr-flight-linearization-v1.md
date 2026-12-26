---
doc_id: ADR-FLIGHT-LINEARIZATION-V1-2026-07-25
type: architecture
title: Flight Linearization V1
status: design_frozen_implementation_pending
owner:
  - build
  - autogenesis
  - proof
version: 2026-07-25
source_of_truth: docs/goal.md
depends_on:
  - tools/kagiroi_broker/src/flight.rs
applies_to:
  - tools/kagiroi_broker/**
  - xtask/src/cmd/boundary_policy.rs
  - xtask/support/boundary-policy/kernel_cargo_resolved_authority_v2.txt
  - .github/workflows/xtask-ci.yml
related_tests:
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-phase-3-architecture-adrs
  ci_job: not-run-phase-3-docs-only
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# Flight Linearization V1

## 1. Status, decision, and invariants

This ADR freezes design only. It does not assert that the current broker
implements the decision, that Phase 1 is green, or that any local result is
acceptance or release proof.

`BuildFlightBrokerV1` is one linearizable execution arbiter per exact
`FlightIdentityV1`. Once a request is admitted, its source generation and
semantic execution identity are immutable. The owner publishes exactly one
canonical terminal. Every owner/joiner admission has one broker-generated
`request_id` and returns one digest-bound `BuildRequestTerminalV1` observation
of that exact terminal. A later deadline, ambient source change, process
death, or joiner-local observation cannot replace, reinterpret, or
double-count it.

Phase 1 preserves the externally serialized
`BuildFlightBrokerTerminalV2`/broker receipt schema. `BuildRequestTerminalV1`
is the typed-core journal record introduced in Phase 2; its compatibility
adapter must reproduce the frozen Phase 1 JSON corpus byte-for-byte where that
corpus specifies canonical bytes. This ADR does not silently add a new public
request-ID option or change the current CLI.

The governing equations are:

```text
DistinctAdmittedRequestIds(flight)
  = DistinctBuildRequestTerminalIds(flight)

Admitted(request_id, flight) AND CanonicalTerminal(flight) exists
  => before caller return:
     ExactlyOneBuildRequestTerminal(request_id, CanonicalTerminal(flight))

TerminalPublished(flight)
  => QueueTimeout(flight) cannot be published
```

`broker_queue_timeout` is a terminal only when no valid owner terminal exists,
no bounded recovery transition can expose one, and the timeout publisher wins
the same empty-terminal publication frontier. Increasing a timeout or retrying
the outer queue loop is not a state transition.

Every `broker_queue_timeout` terminal freezes this exact minimum diagnostic
set from the same publication attempt:

```text
flight_id
owner_pid
owner_epoch
owner_nonce
last_observed_owner_state
terminal_frontier_observed
owner_liveness
wait_phase
deadline_kind
```

Missing, duplicate, unknown, stale-generation, or cross-flight fields make the
timeout terminal invalid. `terminal_frontier_observed` and `owner_liveness`
must be observations made after the final bounded recovery check and before
the empty-frontier publish attempt; neither may be reconstructed from an outer
timeout, caller exit, or text log.

## 2. Exact request and flight identity

At request entry the broker freezes exactly:

```rust
struct BuildRequestIdentityV3 {
    normalized_command_digest: Digest256,
    source_snapshot_digest: Digest256,
    semantic_environment_digest: Digest256,
    execution_class: ExecutionClassV1,
    authority_mode_digest: Digest256,
    capture_contract_digest: Digest256,
}
```

The canonical digest uses one versioned, domain-separated encoding with
length-framed fields in this order. Unknown, duplicate, missing, empty where
forbidden, or differently normalized fields fail before admission. The request
instance identity is generated once:

```text
request_nonce = CSPRNG(256 bits)
request_id =
  H("BuildFlightBrokerV1.request-id.v1"
    || BuildRequestIdentityV3.digest
    || request_nonce)
```

`request_nonce` is never inferred from PID, wall clock, queue position, or a
caller-supplied string. A new CLI invocation is a new request even when its
request identity is identical. Idempotent caller replay is not part of V1;
there is no unsupported public deduplication key.

The owner creates one execution episode identity:

```text
flight_id =
  H("BuildFlightBrokerV1.flight-id.v1"
    || BuildRequestIdentityV3.digest
    || lease_epoch
    || owner_nonce)
```

The owner-or-join decision atomically binds `request_id` to the exact
`flight_id`, owner identity, and admitted role. Journal capacity for that
binding and its terminal observation is reserved before admission; exhaustion
is a typed mutation-zero blocker.

Different source generations or execution classes never join. A joiner uses
the identity frozen at admission and does not recompute the result against the
current worktree. If the owner detects source drift before publication, it
publishes the exact `source_generation_changed_before_publish` terminal for
the admitted flight. All joiners inherit it. A request for the new generation
is a new flight.

The execution input becomes an immutable snapshot before child execution.
Publishing a result back to a changed workspace is a separate transition. A
conflicting destination produces `workspace_publish_conflict`; it does not
rewrite the completed execution result or silently run again against ambient
source.

## 3. State machine and linearization points

```text
Submitted
  -> IdentityFrozen
  -> RequestIdGenerated
  -> Queued
  -> OwnerAdmitted
  -> Executing
  -> TerminalPrepared
  -> TerminalPublished
  -> RequestTerminalCommitted
  -> OwnerReturned

Queued
  -> Joined
  -> WaitingForOwnerTerminal
  -> TerminalObserved
  -> RequestTerminalCommitted
  -> JoinerReturned

OwnerAdmitted | Executing | TerminalPrepared
  -> OwnerLost
  -> RecoveryInspected
     -> TerminalObserved
        -> RequestTerminalCommitted
        -> CallerReturned
     | OwnerAdopted
        -> Executing
     | OutcomeUnknownTerminalPublished
        -> RequestTerminalCommitted
        -> CallerReturned
```

The admission linearization point is the atomic owner-or-join decision for one
exact request and flight identity plus insertion of its broker-generated
`request_id` in the journal. The result linearization point is publication of
the digest-bound canonical terminal. Each caller return additionally requires
its own durable `BuildRequestTerminalV1`, but that record does not create a
second canonical terminal. Owner lease cleanup, captured-stdout publication,
or workspace publication is not a result linearization point.

At every wait/deadline boundary the observer order is fixed:

1. validate and adopt an already published canonical terminal;
2. load or commit the exact `BuildRequestTerminalV1` for this `request_id`;
3. inspect bounded owner-loss recovery and durable journal state;
4. complete an already prepared terminal publication when exact custody is
   provable;
5. only then evaluate the deadline;
6. publish a timeout only through an empty-terminal compare-and-publish
   frontier, then re-read the winning terminal.

`BuildRequestTerminalV1` binds:

```text
request_id and BuildRequestIdentityV3 digest
flight_id and source-snapshot digest
owner or joiner role
canonical terminal digest and disposition
terminal publication epoch
journal generation
observation sequence and record digest
acceptance_eligible=false
release_proof=false
```

Recovery of the same journaled request is idempotent and does not create a
second terminal record. A terminal or record with the same request/flight
identity but different bytes/digest, a second disposition, or an ambiguous
partial publication is an invalidation. It never becomes a successful retry.

## 4. Custody, trust, and proof boundary

The broker owns scheduling, source snapshot selection, child-process custody,
secret projection boundaries, captured-output custody, recovery, and terminal
publication. The command being executed, its stdout/stderr, mutable workspace,
joiner process, owner PID alone, and ambient filesystem observations are
untrusted.

Owner PID is not identity. Recovery binds the exact lease epoch, owner nonce,
flight identity, journal generation, OS-native process birth identity, request
admission, and `BuildRequestTerminalV1`. PID reuse, stale lease files, copied
terminal paths, and cross-flight request records are rejected. PID plus a
seconds-resolution start string is not an identity and cannot be an authority
fallback. On macOS the birth is read from the `KERN_PROC_PID` `kinfo_proc`
start time (seconds and microseconds) and must agree with libproc
`PROC_PIDTBSDINFO` whenever libproc can read the process; only libproc's EPERM
refusal (setuid or other-credential processes) is exempt, so such a live process
is an observed member, never an unknown or a dead one.

The shell may remain a narrow privileged pre-exec envelope for FD revocation,
environment scrubbing, executable resolution, signal forwarding, and starting
the typed broker. It must not remain the long-term owner of duplicate queue,
journal, recovery, and publication state machines.

All receipts produced while the execution class is
`authority-free-local-diagnostic` remain:

```text
acceptance_eligible=false
release_proof=false
```

A clean child exit, terminal publication, same-POSIX-session cleanup, local
test, host artifact, or broker self-report does not prove descendant
containment, guest execution, governed acceptance, or release.

Checked-in semantic baselines must not embed a broker action, source
generation, checkout path, terminal path, worktree identity, or raw captured
payload digest. Those values depend on the commit and execution episode, so
tracking them in the source generation they attest would create an impossible
self-referential fixed point.

For Cargo authority checks, the checked-in record therefore binds only the
portable canonical pre-input root, normalized metadata graph, and exact
resolved-edge digest. CI and local diagnostics create a fresh
`--capture-stdout` episode immediately before validation. The validator reads
only the immutable owner-sibling `captured-stdout.bin` after verifying its
`CapturedStdoutTerminalCommitV2`, provisional result, wrapper-capsule custody,
current source generation, and exact command/scope. The mutable canonical
capture destination and mixed broker log are not metadata inputs. Both the
runtime episode and checked-in semantic record remain:

```text
acceptance_eligible=false
release_proof=false
```

## 5. Dependency DAG and implementation slices

```text
F0 deterministic source-drift owner/joiner reproduction
 |
F1 terminal-first shell fix + exact terminal propagation
 |
F2 deadline/crash/recovery + request/observation cardinality corpus
 |
F3 pure typed transition core
 |
F4 durable journal/lease/publication store
 |
F5 immutable source snapshot execution
 |
F6 narrow privileged shell envelope
 |
B0 BuildFlightBroker linearizable
 |
+-- ABI/protected-endpoint activation
+-- execution-generation cohort publication
+-- lifecycle production-origin cutover
+-- RemoteOps production channel verification
+-- product GoalFact derivation
+-- Spawn V3 cutover
```

F1 is the immediate correction. F3 through F6 are staged refactors and must
preserve the frozen receipt corpus. No ABI, lifecycle production activation,
GoalFact promotion, or release-strict claim depends on a broker phase that has
not produced its own green typed evidence.

## 6. Rollback and removal conditions

The design rollback floor is
`ae4b0187b0626fdc279fe81b7ac396173a8f6cbe`. Implementation slices use
reviewed commits and `git revert`; history rewrite and destructive workspace
reset are forbidden.

Before terminal publication, rollback may release only resources whose exact
custody and mutation-zero or fully-restored state are proven. After terminal
publication, rollback cannot erase or replace the terminal. It may only
invalidate downstream use while preserving the terminal and journal.

The shell-owned queue/recovery implementation is removed only when:

1. the typed core reproduces the complete terminal and
   `BuildRequestTerminalV1` compatibility golden corpus;
2. source-drift, deadline, crash, PID-reuse, and publication-frontier tests are
   green;
3. all production callers use the typed owner/joiner API;
4. caller count for the removed shell transition path is zero;
5. a negative source guard prevents reintroduction;
6. the last pre-removal commit is recorded as a rollback anchor.

There is no dual active scheduler, hidden compatibility parser, or fallback
from the typed core to the old shell state machine.

## 7. Required negative corpus

- inject source drift at every transition boundary;
- owner source drift with joiners `1`, `2`, `32`, and `128`;
- owner death immediately before and immediately after terminal publication;
- terminal publication simultaneous with the joiner deadline;
- prove that an existing terminal wins over `broker_queue_timeout`;
- owner PID reuse and stale lease adoption;
- journal crash before and after durable commit;
- captured stdout crash during staging and publication;
- hardlink/rename or equivalent publication-frontier conflict;
- exact duplicate terminal replay versus conflicting duplicate terminal;
- repeated recovery of one journaled request without a second terminal record;
- conflicting request/flight binding in the durable journal;
- duplicate polling that must not create a second request terminal;
- journal-capacity exhaustion before admission;
- crash after request admission insert but before owner/join response;
- crash after terminal publication but before observation-receipt materialization;
- conflicting observation receipt for one request ID;
- G0 terminal publication followed by a G1 request that must not join G0;
- restart recovery with a prepared terminal;
- immutable result publication into a changed workspace;
- queue fairness without terminal substitution;
- diagnostic terminal, timeout survival, stdout, or self-report attempting to
  advance acceptance or release proof.

The invariant under the complete corpus is:

```text
accepted request
  => one distinct BuildRequestTerminalV1 for the exact canonical terminal
     or one explicit OutcomeUnknown terminal retaining ambiguous custody
```

Silence, retry, a different terminal reason, or an untyped timeout is not a
legal outcome.

## 8. Explicit non-goals

- no one-commit rewrite of the broker into Rust;
- no longer timeout as a correctness fix;
- no joiner-local retry that can miss an owner terminal;
- no suppression of a stale-source owner terminal;
- no re-evaluation against the current worktree after terminal publication;
- no acceptance or release-proof advancement from this ADR.
