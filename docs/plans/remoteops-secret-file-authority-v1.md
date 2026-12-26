---
doc_id: PLAN-REMOTEOPS-SECRET-FILE-AUTHORITY-V1-2026-07-20
type: plan
title: RemoteOps Secret File Authority V1 Atomic Cutover
status: foundation_complete_runtime_consumer_absent
owner:
  - xtask
  - remoteops
  - autogenesis
  - tooling
version: 2026-07-20
source_of_truth: docs/goal.md
applies_to:
  - tools/kagiroi_broker/**
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/remote_ops.rs
  - xtask/src/cmd/run_parts/run_command_impl.rs
  - xtask/src/qemu/run_parts/**
  - xtask/src/cmd/autogenesis/**
  - tools/mcp_bridge/src/**
  - xtask/src/cmd/boundary_policy.rs
  - docs/architecture/as-is/remote_ops.md
  - docs/ops/runbooks/remote-ops-runbook.md
related_tests:
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/autogenesis/tests.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
---

# RemoteOps Secret File Authority V1 Atomic Cutover

Status: active implementation contract

Acceptance: local security and control-plane foundation only;
`acceptance_eligible=false`; `release_proof=false`

## 1. Problem

RemoteOps previously had multiple authority origins. Host paths could recover a
raw token from serial text, command-line arguments, ambient variables, build
dependency files, target/session JSON, copied run artifacts, or a development
default. Those consumers and the UDP/QUIC transport trees are now deleted. The
current RemoteOps surface is an authority-free zero-effect security floor, so
no token is read or projected.

This is a missing authority contract, not a token lookup bug. It must not be
repaired by precedence changes, another fallback, token-prefix comparison,
redaction after serialization, or a compatibility parser.

## 2. Boundary ownership

- The Kernel owns no RemoteOps token, authentication policy, secret parser, or
  fallback. No Kernel or ABI change is permitted for this cutover.
- The build broker owns external secret-file validation, semantic flight
  binding, anonymous descriptor projection, and end-of-flight revocation.
- A future exact host consumer may own bounded use of the broker-projected
  descriptor capability; no such RemoteOps production consumer is active now.
- A future DiagnosticsOS authenticated-transport implementation will own guest
  request authentication. The current flat module owns only the exact security floor.
- Artifact writers own secret rejection. They persist only a non-reversible,
  domain-separated authority identity and proof posture.

## 3. Canonical external ingress

The sole external authority reference is
`KAGIROI_REMOTE_OPS_TOKEN_FILE`. This reference exists only at the broker
ingress and is removed from the owner-child environment. Before a flight can
start, the broker must validate all of the following through one rooted
descriptor:

1. the reference resolves to a regular file and the path itself is not a
   symlink;
2. the file is owned by the current effective user;
3. permission bits are exactly `0600`;
4. the descriptor identity equals the pre-open `dev`/`ino` identity;
5. the file does not change in `dev`, `ino`, size, nanosecond mtime, or
   nanosecond ctime between open, bounded read, and close validation;
6. the payload is exactly 32 ASCII hexadecimal bytes, optionally followed by
   one LF or CRLF, and contains no NUL, whitespace padding, or additional
   record;
7. a domain-separated keyed-HMAC authority identity is included in the
   semantic flight identity, while raw bytes and a reusable prefix are absent
   from receipts and command rendering.

After the authority-free build and source-generation fence, immediately before
the allowlisted exact runtime consumer starts, the broker revalidates the same
keyed identity, creates an empty current-user, exact-`0600` regular temporary file,
opens the same empty inode read-only, unlinks the pathname, and only then writes
and `fsync`s the canonical 32 bytes through the private writer. It verifies the
shared inode and final metadata, closes the writable descriptor, and passes
only the inherited read-only descriptor plus the non-reversible flight
identity into that exact runtime exec. Thus a crash cannot leave credential
bytes at a pathname and the consumer never receives a writable credential
capability. Singleflight, Cargo, rustc, the linker, build scripts, and joiners
do not receive the descriptor.
The internal projection contract is `remoteops.secret_fd_projection.v1`. Its
environment contains only `KAGIROI_REMOTE_OPS_AUTHORITY_FD`,
`KAGIROI_REMOTE_OPS_AUTHORITY_ID`, and
`KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT`; it contains neither the external file
reference nor a raw token variable. Consumers use stable `pread(2)` from the
unlinked descriptor and require current euid, regular type, exact `0600`,
`O_ACCMODE=O_RDONLY`, `st_nlink=0`, size 32, and unchanged descriptor identity.
The typed consumer marks the inherited descriptor `FD_CLOEXEC` before
any validation result can return, so processes spawned after consumption
cannot inherit the authority accidentally. The delegation scope is recorded as
`exact_runtime_consumer` and is not release proof. This removes inherited
authority but does not claim isolation from arbitrary same-euid code that
independently discovers the external mode-`0600` reference path.

Missing reference, wrong owner/mode/type, symlink, oversize input, malformed
payload, replacement, concurrent mutation, or semantic identity drift is a
typed broker blocker. No caller may fall back to an argv value, ambient raw
token, serial text, compiled dependency file, target JSON, prior run artifact,
or development constant.

## 4. Authority state machine

```text
Unbound
  -> FileValidated
  -> FlightBound
  -> AuthorityFreeBuildComplete
  -> SourceFenceVerified
  -> AnonymousSnapshotCreated
  -> ExactRuntimeConsumerProjected
  -> Revoked

Unbound | FileValidated | FlightBound | AuthorityFreeBuildComplete |
SourceFenceVerified | AnonymousSnapshotCreated | ExactRuntimeConsumerProjected
  -> Invalidated
```

- `FileValidated` owns the rooted descriptor observation and exact file
  identity.
- `FlightBound` binds the keyed-HMAC authority identity to semantic source and
  environment generation.
- `AuthorityFreeBuildComplete` proves that singleflight and every compiler-side
  process ran without the authority descriptor.
- `SourceFenceVerified` proves that the executable source generation still
  matches the flight before authority projection.
- `AnonymousSnapshotCreated` freezes the exact flight-bound credential behind
  an unlinked descriptor; later external-file replacement cannot change the
  bytes used for a side effect.
- `ExactRuntimeConsumerProjected` permits only the verified allowlisted runtime
  exec to consume the descriptor. Joined and queued flights never receive it
  or raw material, and the typed consumer marks it close-on-exec before later
  child execution.
- `Revoked` follows exact-consumer completion and closes the final inherited
  descriptor. A surviving process group is an invalidation, not success.
- `Invalidated` is terminal for replacement, mutation, owner loss, source or
  semantic-environment drift, projection failure, or cleanup failure.

No retry may cross an invalidation. A new attempt requires a new file
validation and flight identity.

## 5. Artifact contract

Every RemoteOps-related JSON writer must reject fields or values carrying:

- raw token bytes;
- token prefixes or suffixes;
- `--token` values;
- `KAGIROI_REMOTE_OPS_TOKEN` or `KAGIROI_REMOTE_OPS_FIXED_TOKEN` values;
- copied token-file contents;
- target/session fields whose value is sufficient to authenticate.

Negative booleans emitted by the component that could have leaked the authority
are not evidence. Fields such as `raw_secret_present=false`,
`authority_free_build=true`, `token_path_persisted=false`, and FD-inheritance
booleans are retired rather than retained as compatibility posture. A subject
artifact records only a positive typed state and externally bindable digests:

```json
{
  "schema": "kagiroi.remoteops_host_artifact.v1",
  "authority": {
    "contract": "remoteops.secret_fd_projection.v1",
    "state": "consumed",
    "secret_identity": "hmac-sha256:<non-reversible-flight-bound-identity>",
    "grant_digest": "sha256:<one-shot-grant-binding>"
  },
  "evidence": {
    "kind": "artifact_control",
    "value": "authority_consumed"
  },
  "acceptance_eligible": false,
  "release_proof": false
}
```

The identity is comparison-only inside the same authorized flight. It is not a
credential, permission, acceptance proof, or release proof.

## 6. Atomic caller cutover

The cutover is complete only when all of these happen together:

1. broker validation adds exact mode, owner, file type, bounded payload,
   identity, and mutation checks plus negative tests;
2. `app`, `remote-ops`, old QUIC, old Wayland RemoteOps glue, MCP bridge, and
   Autogenesis host clients delete raw `--token`, raw-env, serial, depfile,
   target JSON, prior artifact, and default-token authority origins. Actual
   RemoteOps operations stop at the shared floor; generic Wayland/presentable-surface +
   ArtifactStream remains independent;
3. x86_64 and AArch64 QEMU paths delete live serial-token capture and
   post-run serial-to-file persistence;
4. Autogenesis target, state-snapshot, hotload, and old QUIC artifacts delete raw
   token fields and do not consume a descriptor while the transport floor is active;
5. DiagnosticsOS deletes the old server and stops rendering any reusable token or token prefix;
6. boundary policy establishes caller-zero and artifact-field negative guards;
7. active architecture and runbooks name the file authority as the only
   external ingress and remove compatibility commands.

Dual-read and fallback migration are forbidden. A removed origin may remain in
negative corpus only when the fixture itself cannot affect a runtime verdict.

## 7. Required negative corpus

- absent reference;
- relative/path traversal or symlink substitution according to the canonical
  path policy;
- directory, FIFO, socket, device, or non-regular file;
- wrong owner or any mode other than `0600`;
- empty, short, long, non-hex, multi-record, NUL-bearing, or oversized payload;
- file replacement between metadata and open;
- concurrent append or rewrite during the bounded read;
- secret file or semantic environment drift before owner start;
- external-file rotation after anonymous snapshot creation cannot change the
  bytes read by the owner and makes final publication fail closed;
- linked, wrong-mode, wrong-owner, non-regular, wrong-size, mutable, or
  offset-consuming descriptor projection;
- joined flight descriptor and raw-secret isolation;
- owner loss and projection cleanup failure;
- serial line containing a valid token;
- argv/raw-env/depfile/default/prior-artifact/target-JSON token source;
- raw token or reusable prefix in any receipt, manifest, snapshot, QUIC report,
  command rendering, stdout/stderr capture, or generated evidence tree;
- diagnostic fallback attempting to alter an authentication or acceptance
  verdict.

## 8. Verification and proof boundary

The minimum closeout is:

- broker unit/regression tests for every file and lifecycle invalidation;
- focused host-client tests proving sole-source descriptor authority and
  caller-zero;
- QEMU/run source guards proving serial capture and persistence are absent;
- Autogenesis/MCP security-floor tests plus Wayland RemoteOps-decoupling and
  ArtifactStream negative tests;
- repo-wide secret-field and legacy-origin boundary-policy checks;
- brokered `cargo fmt --check`, `cargo check -p xtask`, relevant package tests,
  doc generation/lint, and boundary policy;
- a secret scan over tracked diffs and generated evidence names without
  printing candidate secret values.

Current implementation status: external artifact-tree negative verification,
BuildFlightBrokerV1 bootstrap custody, and repository execution lease V2 are
locally sealed. Legacy RemoteOps host/guest consumers are caller 0 and the shared
security floor prevents authority projection. The foundation milestone is closed;
activation remains deliberately blocked because an exact DiagnosticsOS runtime
consumer inside an active descendant-contained OS-backed execution domain,
guest opaque-resource handoff, and `remoteops.authenticated_channel.v2`
production origin do not yet exist.

These checks close a local security foundation only. They do not prove guest
RemoteOps availability, Codex product messaging, fresh backend response, or a
governed release. Product truth remains `3/6`, `product_messaging=false`,
`fresh_backend_response=false`, `acceptance_eligible=false`, and
`release_proof=false` until the independent execution-lifecycle and same-run
live contracts close.

## Root Cause Closure

```text
Contract: remoteops.secret_file_authority.v1 -> remoteops.secret_fd_projection.v1
State before: multiple caller-selected or diagnostic-derived raw-token origins
Missing transition: rooted secret-file validation -> flight binding -> anonymous immutable snapshot -> owner-only fd projection -> revocation
Structured event added or consumed: broker typed blocker/receipt with non-reversible authority identity
Artifact path: BuildFlightBrokerV1 receipt plus secret-free control-plane artifacts
Completeness condition: canonical file validated, anonymous fd is regular/0600/unlinked/stable and flight-bound, all callers cut over, caller-zero guards green, no raw secret artifact
Invalidation condition: type/owner/mode/payload/identity/mutation/source/environment/fd projection/process-tree cleanup drift
Legacy/fallback excluded: argv, ambient caller token, serial, depfile, target JSON, prior artifact, dev default
Tests added: positive file authority plus full negative corpus and artifact secret rejection
Live artifact expected: separate same-run RemoteOps and Codex messaging evidence after execution lifecycle closure
Resident session: not authority
Evidence root: local broker receipts and focused test artifacts; release_proof=false
Effect class: local build/control-plane authentication
Authorization mode: explicit secret-file reference
Rollback anchor: milestone commit and typed revert plan; no compatibility fallback
Preference/trust/memory mutation: none
Negative corpus: required in section 7
```
