---
doc_id: ADR-REMOTEOPS-AUTHENTICATED-CHANNEL-V2-2026-07-25
type: architecture
title: RemoteOps Authenticated Channel V2
status: design_frozen_implementation_pending
owner:
  - architecture
  - remoteops
  - diagnosticsos
  - qemu
  - xtask
  - mcp
  - proof
version: 2026-07-25
source_of_truth: docs/goal.md
depends_on:
  - docs/architecture/decisions/adr-flight-linearization-v1.md
  - docs/plans/remoteops-secret-file-authority-v1.md
  - docs/plans/remoteops-guest-opaque-resource-v1.md
  - docs/specs/artifact_transport_v1.md
applies_to:
  - crates/remoteops_auth_protocol/**
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - libraryOS/common/src/**
  - kernel/src/cap/**
  - tools/kagiroi_broker/**
  - scripts/kagiroi_remote_ops_authority.py
  - xtask/src/cmd/remote_ops.rs
  - xtask/src/cmd/app.rs
  - xtask/src/cmd/autogenesis/**
  - xtask/src/qemu/run_parts/**
  - tools/mcp_bridge/src/**
related_tests:
  - crates/remoteops_auth_protocol/src/tests.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/tests/remoteops_security_floor_cli.rs
  - tools/mcp_bridge/tests/probe_security_floor.rs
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

# RemoteOps Authenticated Channel V2

## 1. Status and decision

This ADR supersedes the QUIC/TLS product-critical-path decision of the
former RemoteOps Response Authenticated Transport V1 plan (removed; see git history).
It freezes design only. No V2 production origin, authenticated session,
product fact, acceptance, or release proof is claimed.

The sole target design for the product-critical RemoteOps control plane is:

```text
host broker
  -> owner-only endpoint opened by the broker
  -> exact FD passed to QEMU chardev
  -> dedicated virtio-serial multiport binary port
  -> guest RemoteOps channel driver
  -> DiagnosticsOS authenticated protocol FSM
```

The contract name is:

```text
remoteops.authenticated_channel.v2
```

It is not NetworkOS transport, debug serial, raw JSON/UDP, or a bulk artifact
lane. RemoteOps control messages open, close, query, authorize, and acknowledge
operations. KLog2/presentable-surface and other bulk evidence remains on the dedicated
digest-bound ArtifactStream/XChan2 plane.

Until V2 has a real production origin, the current zero-effect RemoteOps
security floor remains authoritative: every entry stops before authority read,
network/channel write, or mutation and remains
`acceptance_eligible=false`/`release_proof=false`.

Therefore `remoteops.authenticated_channel.v2` is the sole canonical
active/future contract reference, but it is not an active runtime capability
yet. “Canonical contract” in this ADR means the only permitted implementation
target, not current availability or acceptance.

### Required execution containment

Every live or production V2 host/guest run requires:

```text
execution_class = descendant-contained
AND active OS-backed execution domain
AND exact execution-domain activation receipt
```

The active domain is `LinuxCgroupExecutionDomainV1` on Linux. macOS has none:
its prototype, `MacVzExecutionDomainV1`, was retired on 2026-12-24, and the
request stays refused there. Native host execution currently
implements only `authority-free-local-diagnostic`; it cannot open a V2 channel,
read/project RemoteOps authority, launch QEMU, or emit a V2 session artifact.

If the requested class is missing, unknown, diagnostic, or the OS-backed domain
is unavailable/degraded, the broker returns the typed blocker
`remoteops_authenticated_channel_descendant_containment_unavailable` before the
first endpoint, child, chardev FD, authority projection, or network/channel
effect. There is no downgrade to `authority-free-local-diagnostic`, native
same-POSIX-session custody, another transport, or a host-only mock.

Authority-free local protocol/unit tests may exercise pure framing, HMAC,
replay, and FSM logic. Their output is diagnostic only and cannot contain a
production `SessionBound` transition.

## 2. Why V1 is not the active product path

The V1 plan selected an exact-pinned TLS 1.3 QUIC server plus application MAC.
That security model is coherent for an untrusted IP network, but it makes the
control plane depend on a new NetworkOS listener, TLS server, QUIC packet
protection, handshake, ACK/loss/retransmit/ordering, certificate provisioning,
no-std crypto integration, and interoperability test program.

RemoteOps is also needed to diagnose and operate NetworkOS. Making its
availability depend on the NetworkOS product data plane creates a circular
critical path. V2 breaks that cycle:

```text
RemoteOps control plane
  host -> dedicated QEMU/guest channel -> DiagnosticsOS

Product data plane
  guest Codex process -> NetworkOS outbound connection -> backend
```

NetworkOS can fail while RemoteOps remains diagnosable. RemoteOps can fail
while NetworkOS protocol tests remain independent.

If traversal of an external untrusted IP network becomes a future product
requirement, exact-pinned TLS/QUIC may be proposed as a separate milestone. A
build has one active RemoteOps transport only; there is no runtime QUIC-to-V2,
V2-to-QUIC, QUIC-to-UDP, or UDP fallback.

## 3. V1 mechanism reuse boundary

The existing `remoteops_auth_protocol` mechanisms are reusable because they
already provide:

- exact bounded binary framing;
- domain-separated HMAC;
- constant-time verification;
- run/session/request/response binding;
- bounded replay ledger;
- sequence and terminal-contradiction rejection.

They may survive only as non-active private implementation internals under the
V2 contract. Reuse does not preserve an active V1 transport, V1 capability,
V1 wire parser, V1 certificate/channel-binding field, V1 receipt schema, or a
public V1/V2 negotiation surface.

During migration:

- the current V1-named zero-effect security-floor report may remain as a
  fail-closed diagnostic floor;
- no `remoteops.authenticated_transport.v1` production origin is introduced;
- host and guest V2 callsites use one shared V2 codec/verifier;
- any internal V1 helper is unreachable as a standalone transport and is
  source-guarded against public activation.

At cutover, public capability and artifact contracts name only
`remoteops.authenticated_channel.v2`.

## 4. Channel construction and authority custody

`KAGIROI_REMOTE_OPS_TOKEN_FILE` remains the only external RemoteOps authority
reference. BuildFlightBroker validates and flight-binds it, then projects an
unlinked read-only FD only to an allowlisted runtime consumer after the
authority-free build and source fence. No raw token appears in argv, ambient
environment, guest image, chardev command text, artifact, or wire frame.

For each run the broker:

1. verifies the exact descendant-contained execution-domain activation receipt;
2. creates a fresh owner-only host endpoint and retains its exact identity;
3. if a filesystem node is needed for setup, creates and verifies the exact
   broker-owner node with mode `0600`, opens that same inode, and removes path
   authority before use; any mode, owner, type, link-count, or identity
   mismatch blocks before endpoint publication, child creation, QEMU exec, or
   authority projection;
4. binds the already-open exact FD to one QEMU chardev inside that domain;
5. selects one dedicated virtio-serial port that carries binary RemoteOps
   frames only;
6. creates a fresh channel instance identity and nonces;
7. projects the application authentication resource only to the exact
   DiagnosticsOS generation;
8. records non-secret binding and containment metadata in a MAC-authenticated
   host descriptor;
9. invalidates the run on execution-domain, FD, QEMU, DiagnosticsOS root/service
   generation, port-instance, or authority-projection drift.

The channel is distinct from debug serial. It emits no text markers, accepts no
line protocol, and cannot be inferred from screenshot, stdout, serial content,
source IP, or source port.

The dedicated local channel does not require TLS network confidentiality.
Its required properties are exact endpoint custody, integrity, replay
protection, same-run and same-boot binding, ordered terminal completeness, and
fail-closed invalidation. This does not claim isolation from arbitrary
same-euid code that can independently access the external `0600` token path.

## 5. Trust model

| Trusted for this contract | Scope |
| --- | --- |
| broker owner process | flight identity, external authority validation, exact endpoint creation |
| active OS-backed execution domain | descendant containment of QEMU/channel processes, bound by activation receipt |
| exact QEMU process | custody of the passed chardev FD and virtio-serial device instance |
| exact chardev FD | host endpoint identity; the path or configured port name is not authority |
| Kernel generic opaque-resource mechanism | protect/project/revoke the DiagnosticsOS authority resource |
| DiagnosticsOS verifier | bind session, authorize request, enforce replay and terminal FSM |

The following are untrusted:

- other host processes and ambient filesystem paths;
- NetworkOS and every other libOS;
- guest application processes;
- JSON fields and guest self-reports;
- source IP/port and configured port strings;
- debug serial, screenshots, stdout/stderr, and text logs;
- a copied descriptor, stale run artifact, or previous boot receipt.

QEMU/device progress proves only channel transport progress. It cannot claim
DiagnosticsOS authorization, product completion, acceptance, or release proof.

## 6. Exact channel binding

The application MAC and session artifact bind the exact
`RemoteOpsChannelBindingV2`:

```text
RemoteOpsChannelBindingV2 {
  run_id,
  guest_boot_id,
  qemu_process_identity,
  channel_instance_id,
  host_endpoint_identity,
  guest_port_instance,
  authority_generation,
  diagnosticsos_full_pid,
  diagnosticsos_root_generation,
  diagnosticsos_service_generation,
  diagnosticsos_authority_projection_receipt_digest,
}
```

The verified host descriptor additionally binds the explicitly selected target
identity/generation, descendant-contained execution-domain identity and
activation-receipt digest, descriptor expiry, exact binary protocol version,
and descriptor MAC. Those fields do not alter the exact
`RemoteOpsChannelBindingV2` wire member list.

A peer cannot supply a replacement descriptor, channel instance, boot
identity, DiagnosticsOS identity/projection receipt, or endpoint identity.
Loading an arbitrary old descriptor,
accepting a configured port name without the consumed device instance, or
deriving identity from the QEMU PID alone is forbidden.

## 7. Session and request flow

```text
broker verifies descendant-contained OS-backed execution domain
  -> broker creates exact channel + opaque secret
  -> QEMU boots the dedicated virtio-serial port
  -> secret projects only to exact DiagnosticsOS full PID/root/service generation
  -> host sends non-authoritative ClientBindHelloV2
  -> DiagnosticsOS returns a MAC-bound challenge
  -> host verifies challenge and returns MAC response
  -> SessionBound
  -> host sends authenticated request
  -> DiagnosticsOS verifies channel/run/boot/session/sequence/MAC
  -> DiagnosticsOS authorizes and dispatches
  -> authenticated progress or terminal response
  -> host verifies raw envelope before parse/print/persist/verdict
  -> host emits same-run terminal session artifact
```

The bind hello contains no raw credential or privileged application request.
The request/response MAC covers the exact channel binding, including the
DiagnosticsOS full PID/root/service generation and projection receipt digest,
both session nonces, sequence, request identity, method class, payload length
and digest, terminal disposition, and exact payload bytes.

JSON, when used, is opaque authenticated payload. JSON canonicalization, JSON
`id`, CRC32C, parse success, source endpoint, or a safe-looking error is not
authentication.

## 8. State machines

### Host

```text
NoExecutionDomain
  -> DescendantContainmentVerified
  -> AuthorityLoaded
  -> ChannelDescriptorVerified
  -> ExactEndpointConnected
  -> BindHelloSent
  -> SessionChallengeVerified
  -> RequestAuthenticated
  -> AwaitingAuthenticatedResponse
  -> ResponseAuthenticated
  -> TerminalComplete
  -> Closed
```

Failure before `DescendantContainmentVerified` returns the typed blocker with
zero child/channel/authority effect. Any later failure transitions once to
`Invalidated`. There is
no edge from `Invalidated` to a different FD, port, descriptor, transport, or
legacy protocol.

### QEMU/channel transport

```text
EndpointUnavailable
  -> ExactFdConsumed
  -> VirtioPortInstantiated
  -> GuestPortObserved
  -> BinaryChannelOpen
  -> Draining
  -> Closed
```

FD loss, device reset without an invalidation event, port replacement,
unreported frame loss, or guest-port generation drift transitions to
`Invalidated`.

### DiagnosticsOS

```text
AuthorityUnavailable
  -> AuthorityResourceConsumed
  -> AwaitingBind
  -> ChallengeIssued
  -> HostAuthorityVerified
  -> RequestAccepted
  -> ResponseMacCommitted
  -> ResponseEnqueued
  -> TerminalAcked
  -> Closed
```

`ResponseMacCommitted` precedes visibility to the channel. An enqueue failure
after commit produces a structured invalidation for that sequence; the response
is not silently regenerated.

Exact duplicates may return the same digest-bound terminal through the bounded
replay ledger. A sequence gap, reorder, same sequence with different bytes,
terminal after terminal, progress after terminal, or reconnect under an old
session invalidates the session.

## 9. Completeness, invariants, and proof boundary

RemoteOps channel completion requires:

```text
request sent
AND guest authority authenticated
AND request MAC verified
AND dispatch observed
AND response MAC verified
AND exact terminal observed
AND channel closed or retained under terminal custody
AND no invalidation
```

The session artifact binds the channel descriptor digest, descendant-contained
execution-domain activation receipt digest, exact channel binding, exact
DiagnosticsOS identity/projection receipt, request/response digests, ordered
event root, replay-ledger terminal, close or retained-custody receipt, and
verifier digest.

Its exact typed schema is:

```text
schema = kagiroi.remoteops.authenticated_channel_terminal.v2
contract = remoteops.authenticated_channel.v2
terminal = complete | invalidated
```

Only `terminal=complete` with every required binding and no invalidation can be
consumed as the V2 channel terminal receipt. Schema presence alone is not
completion proof.

Even a complete V2 session means only authenticated RemoteOps control-plane
completion. It does not prove:

- a Codex process was authoritatively launched;
- NetworkOS consumed a backend request;
- the backend response is fresh or authenticated;
- ArtifactStream is complete;
- a positive `active_execution_goal_product_messaging` fact;
- local acceptance or governed release proof.

Every implementation and local live artifact remains
`acceptance_eligible=false` and `release_proof=false` until separate governing
contracts close those boundaries.

## 10. Dependency DAG

```text
B0 linearizable BuildFlightBroker
 |
D0 descendant-contained OS-backed execution domain active
 |
C0 exact host endpoint + FD-bound QEMU chardev inside D0
 |
C1 dedicated virtio-serial guest channel driver
 |
C2 DiagnosticsOS V2 bind/request/response FSM
 |
C3 shared V2 host verifier for xtask and MCP
 |
C4 same-run terminal session artifact + negative corpus
 |
RemoteOpsAuthenticatedChannelV2

Independent product lane:
L1 authoritative TaskSpawnExecV1
 |
A0 bounded Codex task engine
 |
N0 NetworkOS outbound backend roundtrip
 |
P0 evidence-derived product facts
```

`C4` and `N0` do not imply each other. Product derivation joins their
independent receipts later.

## 11. Rollback and removal conditions

The design rollback floor is
`ae4b0187b0626fdc279fe81b7ac396173a8f6cbe`. Each implementation slice uses a
reviewed commit and `git revert`. Restart always creates a fresh run, guest
boot, channel instance, endpoint identity, session, and nonces.

Before V2 cutover, rollback keeps the current zero-effect security floor. It
does not activate QUIC/TLS V1, raw UDP, debug serial, or a host-only mock.
After V2 cutover, a regression makes RemoteOps typed unavailable or is fixed
forward; no legacy runtime fallback is restored.

No V1 production transport is active. Any residual V1-shaped public symbol,
reader, writer, descriptor, parser, or negotiation surface is historical debt,
not an “active V1 contract.” That residual surface is removed only when:

1. V2 host, QEMU, guest, DiagnosticsOS, xtask, and MCP callers require
   `descendant-contained` and consume an exact active OS-backed domain receipt;
2. the V2 negative corpus and same-run terminal artifact are green;
3. a reviewed inventory proves caller-zero for every remaining V1 public
   contract reader and writer: `remoteops_auth_protocol` exported contract
   and security-floor constants, `RemoteOpsSecurityFloorReportV1`, and framing /
   codec / parser / descriptor / request / response symbols; DiagnosticsOS,
   xtask, app, and MCP security-floor report readers/writers; `remote_ops_secret`
   V1 key imports and derivation surface; MCP RemoteOps action normalization /
   validation, inferred capability, capability catalog, and diff reader;
   `goal_audit` `replacement_contract` report writers/readers; and the
   `remote_ops` V1 contract comment or descriptor;
4. those V1 symbol, parser, descriptor, capability, catalog, and report
   readers/writers are deleted atomically with V2 consumer cutover;
5. reused HMAC/replay/terminal helpers are private, V2-bound internals only;
6. raw UDP, `SkipServerVerification`, fixed guest identity, QUIC fallback, and
   debug-serial fallback have negative source guards;
7. the pre-cutover commit is recorded as a rollback anchor.

The superseded V1 plan remains a historical decision record only.

## 12. Required negative corpus

- wrong run ID or selected target generation;
- wrong guest boot ID;
- wrong QEMU process identity or PID-reuse alias;
- missing/degraded OS-backed execution domain or wrong activation receipt;
- requested `descendant-contained` downgraded to
  `authority-free-local-diagnostic` or native same-session custody;
- wrong channel instance or host endpoint identity;
- wrong guest port instance or configured-name-only substitution;
- wrong authority generation, MAC, request digest, or response digest;
- wrong DiagnosticsOS full PID, root generation, or service generation;
- wrong/missing DiagnosticsOS authority-projection receipt digest;
- replay, sequence gap, reorder, duplicate sequence with different bytes;
- exact duplicate request with same digest returning a different terminal;
- duplicate terminal or progress after terminal;
- oversized, truncated, trailing, partial, or unknown-version frame;
- half-close before terminal custody;
- host death, QEMU death, guest driver death, or DiagnosticsOS replacement;
- endpoint FD replacement or path/inode replacement;
- secret page/resource replacement;
- foreign DiagnosticsOS generation;
- missing terminal session artifact;
- channel/device reset without structured invalidation;
- JSON self-report, source endpoint, CRC, debug serial, stdout, screenshot, or
  host-only unit result used as peer or completion proof;
- successful RemoteOps session used to set product, acceptance, or release
  truth;
- public V1/V2 dual runtime, QUIC/UDP fallback, or internal V1 helper exposed
  as an active transport.

## 13. Explicit non-goals

- no TLS/QUIC implementation on the product-critical RemoteOps path;
- no NetworkOS dependency for the control channel;
- no bulk evidence over RemoteOps frames;
- no raw token, environment token, or path-as-authority;
- no live V2 session on native authority-free diagnostic execution;
- no goal truth or acceptance advancement in this ADR.

## 14. HostView V1 is not a RemoteOps transport

`HostView V1` (wire `kagiroi.desktop.host_view.v1`, codec
`libos_common::host_view`) is a display lane from the launcher of the
interactive desktop to DisplayOS. `xtask run --desktop --workbench` reads
`GET /owner/desktop-view` of the work server on the same Mac and writes bounded
snapshots of recorded facts into an anonymous pipe that QEMU reads as the input
side of the existing serial file chardev. DisplayOS alone drains it under the
kernel's existing `OpaqueUartRxLeaseV1`.

It is named here only to keep it apart from this contract:

- It carries no request and no response, and nothing from the guest to the
  host. It controls nothing: no approval, admission, grant, stop, command,
  key, code, token, path, diff, prompt or output travels over it. Its frame
  kinds are closed at three (snapshot, beat, bye), and the decoder refuses
  everything else.
- Its digest finds damage and authenticates nobody. Continuity is the pipe
  that has no name, the exact-PID lease, and the first valid frame of a boot;
  none of these is peer identity, and the four-character run code is for
  recognition only. The launcher advances its displayed code on a RESET event from its private QMP connection and sends a fresh snapshot. Guest stdout cannot advance it.
- It runs only in the `authority-free-local-diagnostic` class that
  `run --desktop` has. It cannot open a V2 channel, project RemoteOps
  authority, or emit a V2 session artifact, and its screen is never evidence:
  `acceptance_eligible=false`, `release_proof=false`.
- The rules of this ADR and of the zero-effect security floor are unchanged.
  The prohibition of debug serial, unauthenticated reception and downgrade
  applies to RemoteOps control and reception; HostView neither controls nor
  receives anything for RemoteOps, and is not a fallback for it.
- No status, receipt, panel or text may call it RemoteOps, a connection or
  authenticated, and no reader may infer a RemoteOps capability from it.
- It is removed whole, or replaced by a V2 consumer, when V2 can carry the same
  facts. It is never extended into a request path.

A desktop built without `--workbench` contains no receiver: it acquires no
lease, and its serial console is as it was.
