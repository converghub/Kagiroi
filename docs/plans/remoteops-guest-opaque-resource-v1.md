---
doc_id: PLAN-REMOTEOPS-GUEST-OPAQUE-RESOURCE-V1-2026-07-20
type: plan
title: RemoteOps Guest Opaque Boot Resource V1
status: proposed
owner:
  - abi
  - kernel
  - orchestratoros
  - diagnosticsos
  - xtask
  - remoteops
version: 2026-07-20
source_of_truth: docs/goal.md
depends_on:
  - docs/plans/remoteops-secret-file-authority-v1.md
applies_to:
  - scripts/kagiroi_remote_ops_authority.py
  - abi/src/bootinfo.rs
  - abi/src/cap.rs
  - abi/src/syscall.rs
  - abi/src/version.rs
  - kernel/src/arch/aarch64/entry.rs
  - kernel/src/arch/x86_64/usermode/tests.rs
  - kernel/src/iommu/arch/aarch64/fw_cfg.rs
  - kernel/src/iommu/arch/x86_64/fw_cfg.rs
  - kernel/src/exo/arch/aarch64.rs
  - kernel/src/exo/arch/x86_64.rs
  - libraryOS/common/src/bootinfo.rs
  - libraryOS/orchestratoros/src/bootinfo_lite.rs
  - libraryOS/orchestratoros/src/spawn_server/manifest_policy_grants.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v1.rs
  - libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - scripts/kagiroi_remote_ops_authority.py
  - xtask/src/qemu/run_parts/prelude_helpers.rs
  - xtask/src/qemu/run_parts/run_entry.rs
  - xtask/src/qemu/run_parts/aarch64_runner.rs
  - xtask/src/cmd/boundary_policy.rs
related_tests:
  - abi/src/bootinfo.rs
  - kernel/src/iommu/arch/aarch64/fw_cfg.rs
  - kernel/src/iommu/arch/x86_64/fw_cfg.rs
  - kernel/src/exo/arch/aarch64.rs
  - kernel/src/exo/arch/x86_64.rs
  - libraryOS/orchestratoros/src/bootinfo_lite.rs
  - libraryOS/orchestratoros/src/spawn_server/manifest_policy_grants.rs
  - libraryOS/diagnosticsos/src/remote_ops.rs
  - xtask/src/qemu/run_parts/**
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending-remoteops-channel-v2-canonicalization
  ci_job: not-run-docs-only
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
product_milestone: 3/6
---

# RemoteOps Guest Opaque Boot Resource V1

Status: architecture and implementation contract

Acceptance: local implementation and same-run development evidence only;
`acceptance_eligible=false`; `release_proof=false`; product truth remains `3/6`

## 1. Decision

The public fixed development credential is permanently retired. RemoteOps guest
authority is supplied by one generic, one-shot, opaque boot resource:

```text
external mode-0600 token file
  -> BuildFlightBrokerV1 rooted validation and keyed flight binding
  -> one unlinked O_RDONLY authority descriptor
  -> QEMU-only inherited descriptor projection
  -> architecture boot transport
  -> Kernel-protected opaque page and exact capability
  -> OrchestratorOS policy-owned exact transfer
  -> DiagnosticsOS one-shot acquire and authentication state
```

The Kernel owns only protection, isolation, bounded resource storage, exact
capability transfer, one-shot consumption, and invalidation. It does not know
RemoteOps, DiagnosticsOS, token syntax, authentication policy, service roles,
fallback order, or retry policy.

The fixed symbols and every behavior derived from them are deleted:

- `LOCAL_DEV_REMOTE_OPS_TOKEN_BYTES`;
- `LOCAL_DEV_REMOTE_OPS_TOKEN_HEX`;
- debug-only `generate_token()`;
- zero-token construction used as a disabled placeholder;
- any debug/release split that makes a compiled credential available;
- public-surface manifest entries that preserve those symbols.

The UDP port is not authority and may remain under a non-secret name. Git
history is not rewritten; the former public value is treated as permanently
compromised and boundary policy prevents it or an equivalent compiled default
from becoming authority again.

If the secure resource is absent, malformed, stale, lost, transferred to the
wrong protection domain, or already consumed, RemoteOps is typed unavailable.
It never falls back to a fixed value, zero value, argv, ambient raw-token env,
serial text, prior artifact, host screenshot, or diagnostic observation.

## 2. Current mechanism inventory

| Concern | Current mechanism | Required change |
| --- | --- | --- |
| Host ingress | `scripts/kagiroi_remote_ops_authority.py` validates `KAGIROI_REMOTE_OPS_TOKEN_FILE`, builds an unlinked read-only projection, and passes FD 7 plus a keyed-HMAC identity | Retain sole external ingress; add one broker-generated run binding and make the descriptor an owned, lazy-read authority in xtask |
| Host consumer | Retired: `xtask/src/util/remote_ops_secret.rs` is deleted and listed in boundary policy `RETIRED_REMOTE_OPS_LEGACY_PATHS`, which rejects its reintroduction | Own the sealed FD; validate with bounded `pread`; expose zeroizing scoped reads; add a one-shot QEMU projection without `Debug`, `Clone`, or serialization |
| x86 QEMU | `xtask/src/qemu/run_parts/run_entry.rs` builds and spawns `std::process::Command`; no secret FD is projected | Project only the validated authority FD to one fixed child FD in `pre_exec`; add `-fw_cfg file=/dev/fd/<fixed-fd>` with no external path or raw value |
| AArch64 QEMU | `aarch64_runner.rs` uses `-fw_cfg` for non-secret metadata and loader files for reserved boot inputs | Prefer verified fw_cfg MMIO; otherwise select a build-time AArch64 loader adapter that reads directly from the inherited fixed FD, never a copied secret tempfile |
| x86 guest reader | `kernel/src/iommu/arch/x86_64/fw_cfg.rs` has a bounded PIO `read_fw_cfg_file` implementation | Add exact-name, exact-size opaque-resource ingestion and duplicate detection |
| AArch64 guest reader | `kernel/src/iommu/arch/aarch64/fw_cfg.rs` contains an MMIO implementation, but `USE_FWCFG_MMIO` is currently false and boot inputs use reserved loader memory | Prove MMIO against actual QEMU before enabling; otherwise implement the explicit reserved-loader adapter and wipe the aperture immediately after ingestion |
| Initial BootInfo | AArch64 `kernel/src/arch/aarch64/entry.rs::setup_bootinfo`; x86 production boot assembly currently resides in `kernel/src/arch/x86_64/usermode/tests.rs::start_user_mode_test` | Publish metadata plus an exact Kernel-minted cap only; never publish payload bytes |
| BootInfo parsing | `abi/src/bootinfo.rs` and `libraryOS/common/src/bootinfo.rs` fail closed on known-record shape and capability ranges | Add a known opaque-resource grant/status record with strict count, length, generation, and cap-reference validation |
| Per-service projection | `libraryOS/orchestratoros/src/bootinfo_lite.rs` builds exact Display, Storage, Network, Diagnostics, and Minimal projections | Include grant/status metadata and cap only in the Diagnostics projection; exclude both from all other projections |
| Capability transfer | `kernel/src/exo/arch/{x86_64,aarch64}.rs::exo_grant_with_publication_custody` performs exact `T` transfer or `D` delegation | Reuse exact `T` transfer; add a shared type-0x0F lifecycle hook and prepared-publication rollback/invalidation, with no service-name branch in Kernel |
| Diagnostics authority | `parse_timeline.rs::generate_token()` returns the public debug constant; `core_transport.rs` hex-encodes it; release mode disables because injection is absent | Consume the opaque resource once, own a zeroizing secret type, and enter Enabled only after exact acquire succeeds |
| Authentication | `query_dispatch.rs` compares incoming auth against `token_hex`; `send_queue.rs` uses the same material for session MAC | Use constant-time comparison over canonical bytes and scoped MAC access; no printable credential field |

## 3. Why raw BootInfo secret TLV is rejected

A raw secret TLV is architecturally invalid even if its record is marked
Diagnostics-only later:

1. the initial BootInfo page is readable by the initial OrchestratorOS;
2. `bootinfo_lite.rs` constructs and caches multiple service-specific blobs as
   `Vec<u8>`;
3. the raw record would be copied into policy buffers before target selection;
4. BootInfo signatures, dumps, debug formatting, and malformed-record reports
   would become content-derived side channels;
5. a future generic BootInfo copier could accidentally project the record;
6. zeroization cannot be proven across cached immutable byte vectors.

The selected representation is therefore:

```text
BootInfo TLV: non-secret descriptor/status only
CapTable:     exact Kernel-minted opaque-resource capability
Payload:      one Kernel-owned, non-generically-mappable protected page
```

This is a page-backed capability, but not an ordinary readable page
capability. Generic page-map, DMA, claim, dump, and BootInfo APIs cannot map or
observe it. Resource type `0x0F` is already Kernel-minted and
`ClaimScopeClassV1::NotObservable`; it becomes the named
`OPAQUE_BOOT_RESOURCE_TYPE_V1`. Only the typed one-shot acquire operation may
copy bytes from its sealed backing page.

This choice is preferable to a raw TLV because service selection changes
capability custody rather than copying data. It is preferable to an ordinary
page cap because an ordinary `R` page mapping would let the initial controller
read the bytes before policy transfer and would leave mapped aliases after
consumption.

## 4. ABI contract

Add `abi/src/opaque_boot_resource.rs` and export it from `abi/src/lib.rs`.
Names below are normative even if field packing is adjusted for ABI alignment.

### 4.1 Resource identity

```text
contract:       opaque_boot_resource.v1
resource_type:  OPAQUE_BOOT_RESOURCE_TYPE_V1 = 0x0F
resource_key:   128-bit opaque semantic key; Kernel compares but never interprets
generation:     non-zero monotonically unique within the boot
payload_len:    1..=4096
authority_id:   full 256-bit broker keyed-HMAC identity
run_binding_id: full 256-bit broker keyed-HMAC flight/run identity
flags:          ONE_SHOT | SINGLE_CONSUMER | BOOT_ORIGIN
```

For this use, OrchestratorOS maps the stable opaque resource key to the policy
name `remoteops.auth.secret.v1`. The string mapping lives outside the Kernel.
Neither `resource_key` nor a string name authorizes access.

`authority_id` is a keyed comparison identity, not a content SHA. It may be
carried in a typed manifest or event only in full. Truncated prefixes, suffixes,
raw content hashes, payload lengths outside the generic record, and payload
bytes are forbidden in logs and artifacts.

### 4.2 BootInfo record

Add one known record type such as
`BOOTREC_OPAQUE_BOOT_RESOURCE_GRANTS_V1`. Its header contains schema version,
entry size, count, and reserved-zero fields. Each entry contains only:

- `resource_key`;
- exact `ResId`;
- expected rights;
- generation;
- payload length;
- full `authority_id`;
- full `run_binding_id`;
- state/status enum;
- typed invalidation reason, or zero when not invalidated;
- index/reference to the exact capability in the BootInfo capability array;
- one-shot flags and reserved-zero fields.

The record contains no payload and no content digest. A missing resource can be
represented by a policy-generated Diagnostics status record with no cap
reference. A transport-invalid resource may be represented by a Kernel status
entry with no cap. `Available` requires an exact capability reference.

Both Kernel construction and libOS parsing reject:

- unknown version, entry size, state, flag, or non-zero reserved field;
- zero generation or zero/oversize payload length;
- duplicate resource key, `ResId`, generation, or cap reference;
- a cap whose `ResId`, rights, MAC, namespace, or resource type differs;
- an Available entry without a cap, or a non-Available entry with a cap;
- more entries than fit the containing TLV exactly;
- overlapping or out-of-range capability references.

### 4.3 Capability rights

The initial controller receives one exact `R|T` cap, without `W`, `M`, `D`,
`S`, or `A`:

- `T` permits the authorized policy owner to move custody exactly once;
- `R` permits typed acquire only after first transfer;
- lack of `D` forbids cloning;
- lack of ordinary memory rights and `NotObservable` forbid mapping or
  reconstructing the resource through generic claim.

The generic opaque-resource state machine rejects acquire while the original
controller still owns the resource. Thus the initial Orchestrator cannot read
the secret even though the future-consumer cap contains `R`. After exact `T`
transfer, the source slot is removed and the destination becomes the sole
owner. A second transfer attempt invalidates the one-shot resource.

The Kernel does not decide that the destination is DiagnosticsOS. OrchestratorOS
owns that policy. Other libOS instances are denied because their exact BootInfo
contains neither record nor cap and generic claim cannot mint type `0x0F`.
An Orchestrator holding `T` is explicitly authorized to delegate; deliberate
misdelegation by that policy authority is not hidden by a Kernel service-name
special case and is covered by policy tests and structured evidence.

### 4.4 Typed syscall

Add a generic operation such as
`SYS_EXO_OPAQUE_BOOT_RESOURCE_ACQUIRE`:

```text
input:  exact capability, resource key, generation, destination pointer, exact length
output: typed result and no payload metadata beyond the declared length
effect: one prepared copy followed by terminal consume and zeroization
```

The syscall must:

1. validate all scalar inputs and prepare the entire user write before any
   resource state mutation;
2. verify the exact resident cap and current resource authority snapshot;
3. require `R`, type `0x0F`, matching key/generation, and current process
   ownership;
4. require state `Transferred` and current owner different from the original
   controller;
5. require destination length exactly equal to the descriptor length;
6. perform one bounded copy;
7. transition to `Consumed`, destroy the cap/resource authority, and
   volatile-zero the Kernel page;
8. on an unexpected copy or authority race after preparation, transition to
   `Invalidated`, zeroize, and never retry with the same generation.

Invalid pointer or wrong length detected before the prepared-copy frontier has
no state transition. Replay after consumption returns typed `Consumed`; it
does not recreate or compare the prior payload.

## 5. Generic Kernel state machine

```text
Absent
  -> Loaded
  -> ControllerPublished
  -> Transferred
  -> Consumed

Loaded | ControllerPublished | Transferred
  -> Invalidated
```

- `Absent`: no well-formed host resource exists. No cap is minted.
- `Loaded`: architecture transport supplied an exact bounded payload and
  metadata into a Kernel-only page.
- `ControllerPublished`: resource-table authority, exact cap-table slot, and
  metadata-only initial BootInfo entry have committed as one logical unit.
- `Transferred`: generic exact `T` transfer committed to one non-controller
  PID. The first destination PID is frozen as the only consumer.
- `Consumed`: typed acquire copied once, terminalized authority, and zeroized
  the page.
- `Invalidated`: malformed metadata, duplicate input, wrong binding, failed
  publication, second transfer, owner loss before consume, copy anomaly, or
  explicit teardown made the generation permanently unusable.

The shared lifecycle implementation belongs in a new file such as
`kernel/src/opaque_boot_resource.rs`. Architecture files only ingest bytes and
call the shared constructor. The `exo_grant` architecture adapters call one
shared type-0x0F preflight/commit hook; they contain no RemoteOps or service
branch.

Process teardown checks whether the exiting PID owns a Transferred resource.
If so, it invalidates and zeroizes it. Boot/shutdown teardown zeroizes every
nonterminal page.

The state query/result is typed ABI data. OrchestratorOS and DiagnosticsOS turn
the observed state into KLog2 events; serial text is diagnostic only and cannot
change a verdict.

## 6. Host descriptor and QEMU projection

### 6.1 Broker binding

The broker remains the sole raw-secret ingress. It additionally generates:

```text
authority_id = HMAC(identity_key,
  "opaque_boot_resource.v1" || source_generation || invocation_digest || token)

run_binding_id = HMAC(identity_key,
  "opaque_boot_resource.run.v1" || authority_id || invocation_digest)
```

The exact domain separation and binary framing must be length-prefixed, not
string concatenation in the implementation. The broker projects only the
unlinked O_RDONLY FD, full `authority_id`, full `run_binding_id`, and contract
names. The key, raw token, external path, content SHA, and token prefix never
cross the broker boundary.

`run_binding_id` is allocated before the owner exec and becomes the authoritative
opaque-resource run identity in QEMU run metadata and guest structured events.
One broker projection may enter at most one QEMU process. A restart or second
VM requires a new broker flight and a new binding. This prevents a prior-run FD
or guest event from satisfying same-run verification.

### 6.2 Owned lazy authority

Refactor `RemoteOpsSecretFdAuthorityV1` to retain an `OwnedFd`, not a boxed
printable token:

- set `FD_CLOEXEC` immediately on owner entry;
- require O_RDONLY, current euid, regular type, exact `0600`, `nlink=0`, exact
  size, and stable double `pread`;
- implement neither `Clone`, `Debug`, `Display`, nor `Serialize`;
- expose host use only through a bounded callback receiving a zeroizing scratch;
- expose QEMU projection only through a consuming one-shot projection guard;
- close the FD at flight teardown; a surviving owner process group invalidates
  the flight.

The owner FD may remain open for later host RemoteOps control-plane requests,
but only the QEMU command receives an inheritable duplicate. Every other child
inherits nothing because the owner FD remains close-on-exec.

### 6.3 Child-only QEMU inheritance

Do not put the projection in `RunOptions`: that type currently derives
`Debug` and `Clone`. Pass a separate non-clone, redacted
`OpaqueBootResourceProjectionV1` to the final QEMU spawn function.

On Unix, the final `Command` uses one audited `CommandExt::pre_exec` closure to:

1. `dup2` the sealed source FD to one fixed high child FD;
2. clear `FD_CLOEXEC` only on that fixed duplicate;
3. close the source FD in the child when it differs;
4. return failure without allocation, formatting, logging, locks, or other
   non-async-signal-safe work.

QEMU receives only a stable locator such as `/dev/fd/<fixed-fd>`. This locator
is not an external secret path and contains no credential. It may appear in
`qemu_args`; raw bytes and the original file path may not. After successful
spawn the projection guard marks itself consumed, and a second projection
fails closed. Spawn failure invalidates the run and closes the child projection.

QEMU itself is part of the trusted local VM boundary and necessarily retains a
device-model copy while the VM runs. Its inherited FD is not evidence and is
closed with the QEMU process.

### 6.4 x86_64 transport

Use two fw_cfg entries:

- `opt/kagiroi/opaque_boot_resource.v1`: `file=/dev/fd/<fixed-fd>`, payload only;
- `opt/kagiroi/opaque_boot_resource_meta.v1`: non-secret schema, key,
  generation, full HMAC identities, exact length, and flags.

The x86 reader performs exact-name lookup, rejects duplicates, reads at most
one page, verifies EOF/exact length, and then transfers ownership of the
protected buffer to the shared lifecycle. It never renders bytes or computes a
content hash.

### 6.5 AArch64 transport decision gate

The current AArch64 fw_cfg MMIO implementation is present but disabled. The
implementation must first add a focused real-QEMU probe and unit tests for
selector, size, exact read, duplicate file, truncation, and oversize behavior.

If that gate proves fw_cfg MMIO on the supported QEMU `virt` machine, use the
same two entries and core contract as x86_64.

If it does not, select an explicit AArch64 boot-loader adapter at build time:

- QEMU `-device loader` reads the payload directly from the inherited fixed FD;
- no host secret tempfile or copied artifact is created;
- non-secret metadata uses a separately reserved loader record;
- the physical aperture is reserved before allocation, exact-size checked,
  copied once into the protected page, then volatile-zeroed before userspace;
- the selected adapter is recorded as typed metadata;
- there is no runtime fallback from failed fw_cfg to loader, or from either
  adapter to a credential default.

The loader adapter is acceptance-ineligible until its own x86-parity negative
tests and live structured artifact are green. An unavailable adapter is a typed
blocked run, not a reason to use serial or a fixed token.

## 7. Initial publication and Orchestrator policy

### 7.1 Initial publication

Both boot architectures must perform one fail-closed publication transaction:

1. ingest and seal the payload;
2. allocate a Kernel-minted type-0x0F `ResId` and authority generation;
3. prepare an exact `R|T` capability for the initial Orchestrator owner;
4. build the metadata-only BootInfo entry referencing that exact cap;
5. publish the resource table, cap-table slot, and BootInfo as one logical
   commit;
6. on any failure, remove partial authority, zeroize payload, and publish only
   typed invalidation status.

AArch64 integrates this with `setup_bootinfo(owner_pid)` and explicit root/cap
publication. x86 integrates with the current production initial-image path
that presently shares `usermode/tests.rs`; extracting the production builder
from that misleading path is part of the slice rather than duplicating it.

Generic later-process BootInfo allocation stays policy-free. The Kernel does
not synthesize Diagnostics-specific BootInfo.

### 7.2 Exact service projection

`bootinfo_lite.rs` parses and caches only the non-secret descriptor. Its
`BootInfoProjectionPolicyV1` adds an exact rule:

| Target | Status descriptor | Capability | Payload |
| --- | --- | --- | --- |
| Diagnostics | yes | exact one-shot cap when Available | never |
| Display | no | no | never |
| Storage | no | no | never |
| Network | no | no | never |
| Minimal/User/Broker | no | no | never |

The policy matches exact `BootInfoLiteKind::Diagnostics`, exact resource key,
exact generation, and exact cap. Dynamic PID heuristics, substring service
names, and compatibility aliases are forbidden.

An Absent or Invalidated status is projected to Diagnostics without a cap so
it can enter typed unavailable state. This status is not authority.

### 7.3 Transfer and rollback

The opaque cap is added to the existing staged spawn authority plan. Transfer
must occur while the Diagnostics target is non-runnable and be coupled to the
exact BootInfo mapping. The preferred implementation extends the existing
prepared publication custody so `T` transfer can be committed with the target
image/namespace authority transaction.

Required outcomes are:

- pre-commit failure: original controller retains the resource and target is
  aborted;
- commit success: target alone owns the cap and state is `Transferred`;
- ambiguous or partially committed outcome: resource becomes Invalidated,
  payload is zeroized, target remains non-runnable or is aborted;
- target death before acquire: Invalidated and zeroized;
- retry after invalidation: rejected; a fresh VM/run binding is required.

There is no rollback to the public debug credential. Rollback means reverting
the implementation milestone or starting a fresh broker-bound run with the
secure path.

## 8. DiagnosticsOS consumption

DiagnosticsOS replaces `generate_token()` with a boot-authority state machine:

```text
Uninitialized
  -> Unavailable(reason)
  -> Loaded(secret)
  -> Active(secret)
  -> Zeroized
```

The actual transitions are:

- Available descriptor + exact cap + successful acquire -> `Loaded`;
- listener/auth initialization succeeds -> `Active`;
- missing/invalid descriptor, cap mismatch, acquire error, transport disabled,
  shutdown, or fatal auth error -> `Unavailable`/`Zeroized`;
- no transition out of Unavailable may invent authority.

Acquire uses a 32-byte stack/owned scratch because the current external
credential format is canonical lowercase ASCII hex. Diagnostics validates the
encoding, decodes once to a 16-byte zeroizing secret type, and volatile-zeroes
the 32-byte scratch. The long-lived server stores only the 16 canonical bytes,
not a printable hex array.

Inbound authentication parses exactly 32 hex bytes into a zeroizing 16-byte
scratch and compares all bytes in constant time. Session MAC generation
borrows the same non-printable secret through a scoped API. `Debug`, `Display`,
serialization, token-prefix rendering, and raw KLog payloads are forbidden.

Disabled RemoteOps has no token field. `RemoteOpsServer` carries an explicit
authority enum/option, and auth/query dispatch returns typed
`REMOTE_OPS_AUTHORITY_UNAVAILABLE` before comparison. A zeroed array is never a
valid placeholder credential.

Debug and release builds use identical secure-resource semantics. Build mode
does not grant authority. Release remains disabled unless governed secure
injection and release inputs independently exist; local guest injection does
not become release proof.

## 9. Structured evidence contract

The Kernel exposes typed lifecycle state and reason through the ABI. This
contract requires OrchestratorOS and DiagnosticsOS to report the following
events through the shared KLog2 interface in `libraryOS/common/src/trace/klog2.rs`:

- `OpaqueBootResourceAvailable`;
- `OpaqueBootResourceTransferred`;
- `OpaqueBootResourceConsumed`;
- `OpaqueBootResourceInvalidated`;
- `RemoteOpsAuthorityUnavailable`;
- `RemoteOpsAuthorityActive`.

Each event may contain only:

- event/schema version;
- resource key and generation;
- full authority and run-binding identities;
- exact producer/consumer PID or protection-domain identifier;
- state and typed reason;
- declared payload length;
- `raw_secret_present=false`;
- `acceptance_eligible=false` and `release_proof=false` for local evidence.

Events contain no raw payload, content SHA, token prefix/suffix, printable
credential, external path, argv copy, or user-provided file metadata. Serial
rendering may summarize the typed reason for diagnostics, but serial text is
never parsed back into state or acceptance.

The strict local verifier requires the same full `run_binding_id` in broker
receipt, QEMU `RunMeta`, Kernel-origin state, Diagnostics consume event, and the
fresh RemoteOps response. It rejects mixed-run, missing, duplicated, or
truncated identities. A host receipt alone, QEMU transport readiness, guest
listener readiness, screenshot, serial line, or Codex self-report cannot close
the chain.

## 10. Copy and zeroization budget

| Boundary | Allowed secret copy | Lifetime and zeroization |
| --- | --- | --- |
| External file -> broker validation scratch | one bounded canonicalization copy | volatile-zero before broker helper returns |
| Broker -> anonymous inode | one canonical 32-byte snapshot | unlinked; read-only projection; inode dies at flight teardown |
| Host RemoteOps operation | one transient `pread` scratch per bounded operation | zeroized when callback returns; no boxed persistent hex string |
| Anonymous inode -> QEMU fw_cfg/loader | one device-model copy, unavoidable in trusted VM host | dies with exact QEMU process; no other child inherits FD |
| fw_cfg/loader -> Kernel protected page | one exact bounded copy | fw_cfg selection/buffer and loader aperture wiped where writable; protected page terminally wiped |
| Kernel -> Diagnostics acquire scratch | one prepared copy | 32-byte scratch zeroized after decode |
| Diagnostics retained secret | one 16-byte canonical secret | zeroized on unavailable/shutdown/drop |

Forbidden extra copies include BootInfo payloads, per-service cached blobs,
temporary host files, run artifacts, JSON fields, formatted strings, serial
buffers, `Debug` output, screenshots, and content-digest inputs.

Compiler-elidable ordinary fills are insufficient. Secret-owning types use a
small audited volatile-zero primitive plus compiler fence, with tests proving
all terminal branches call it. This is best-effort memory hygiene; QEMU and CPU
microarchitectural copies remain inside the trusted local execution boundary
and are not overclaimed as erased.

## 11. Required negative corpus

### 11.1 Broker and host FD

- missing external authority produces Absent/Unavailable, never a default;
- relative path, symlink, wrong owner/mode/type, mutation, malformed hex,
  newline abuse, wrong length, and oversize input;
- wrong projection contract, linked FD, writable FD, non-regular FD, wrong
  owner/mode/length, FD identity change, and unstable double read;
- wrong `authority_id`, wrong `run_binding_id`, source-generation drift, and
  invocation drift;
- copied prior-flight FD, replayed prior-run metadata, and second QEMU
  projection from one guard;
- QEMU spawn failure, broker owner loss, and surviving process group;
- a non-QEMU child proving the fixed child FD is closed;
- `RunOptions` debug/serialization output proving no FD, path, or payload.

### 11.2 Architecture transport

- missing payload entry and missing metadata entry;
- duplicate payload or metadata entry;
- unknown schema/flag, zero generation, wrong key, wrong run binding, wrong
  declared length, short read, long read, sequence mismatch, and stale input;
- x86 selector/read error and AArch64 MMIO selector/read error;
- AArch64 loader address overlap, truncation, oversize, or wipe failure;
- chosen adapter unavailable; no cross-adapter runtime fallback;
- payload bytes, content hash, prefix, or external path absent from run meta,
  stdout/stderr, serial, and artifact trees.

### 11.3 ABI and Kernel lifecycle

- malformed/overlapping BootInfo record, duplicate key/ResId/cap/generation,
  and non-zero reserved fields;
- Available without exact cap and Invalidated/Absent with a cap;
- generic claim of resource type `0x0F`;
- controller acquire before transfer;
- forged capability MAC, wrong `ResId`, rights, namespace, key, generation,
  pointer, or length;
- `D` clone, ordinary page map, DMA map, and resource dump attempts;
- duplicate transfer, transfer after consume, acquire twice, and replayed cap;
- target exit before consume, initial-publication failure, partial transfer,
  prepared-copy failure, and teardown before consume;
- every invalidation path zeroizes and remains terminal.

### 11.4 Orchestrator and Diagnostics policy

- Display, Storage, Network, Minimal, User, and Broker projections contain
  neither opaque record nor cap;
- wrong service flavor, alias, dynamic PID heuristic, resource key, generation,
  or cap reference;
- Diagnostics Absent/Invalidated status cannot be converted to Available;
- failed staged spawn/BootInfo mapping/authority commit cannot schedule target;
- debug and release builds behave identically for authority origin;
- the former fixed public value, all-zero value, serial-observed value, argv,
  raw env, dependency file, target JSON, and prior artifact are rejected;
- auth before acquire, after zeroization, with malformed hex, wrong value, or
  timing-differentiating prefix;
- disabled fallback can never return authenticated, listener-ready acceptance,
  product messaging, or a passing strict verdict.

### 11.5 Proof-boundary attacks

- host-only broker success without guest consume;
- QEMU alive without typed guest state;
- listener ready without fresh authenticated response;
- response from a different run binding;
- serial marker, screenshot, frame, RemoteOps response alone, or Codex
  self-report attempting to promote acceptance;
- diagnostic fallback artifact with missing or true `acceptance_eligible`;
- local evidence attempting to set `release_proof=true`.

## 12. Implementation slices and milestone commits

Each slice is independently reviewable and must keep the tree buildable. The
runtime cutover and constant retirement land atomically before any live claim.

### Slice 1: ABI and parser contract

Files:

- new `abi/src/opaque_boot_resource.rs`;
- `abi/src/lib.rs`, `bootinfo.rs`, `cap.rs`, `syscall.rs`, `version.rs`;
- `libraryOS/common/src/bootinfo.rs` and focused tests.

Deliverable: strict metadata/status record, type-0x0F naming, syscall/result
types, full malformed-record negative corpus. No payload path is enabled.

Suggested commit:

```text
feat(abi,bootinfo): 不透明ブート資源契約を追加
```

### Slice 2: Broker-bound QEMU projection

Files:

- `scripts/kagiroi_remote_ops_authority.py`;
- `scripts/tests/kagiroi_build_broker_test.sh`;
- `xtask/src/util/remote_ops_secret.rs` (deleted; boundary policy `RETIRED_REMOTE_OPS_LEGACY_PATHS` rejects its reintroduction);
- `xtask/src/qemu/run_parts/prelude_helpers.rs`;
- `xtask/src/qemu/run_parts/run_entry.rs`;
- `xtask/src/qemu/run_parts/aarch64_runner.rs` and tests.

Deliverable: full run HMAC binding, lazy OwnedFd, child-only fixed-FD
projection, one-QEMU guard, secret-free run meta, both architecture argument
builders, and inheritance negative tests. Guest acceptance remains false.

Suggested commit:

```text
feat(broker,qemu): 不透明資源FDを実行単位で投影
```

### Slice 3: shared Kernel lifecycle and architecture ingestion

Files:

- new `kernel/src/opaque_boot_resource.rs`;
- Kernel module/syscall/teardown registration;
- both fw_cfg readers;
- AArch64 loader adapter only if the explicit MMIO gate selects it;
- `kernel/src/arch/aarch64/entry.rs`;
- extracted x86 initial BootInfo production builder;
- both `exo_grant` architecture adapters and tests.

Deliverable: protected page, exact initial publication, shared FSM, one-shot
transfer/acquire, terminal zeroization, x86/AArch64 parity, and typed state.

Suggested commit:

```text
feat(kernel,cap): 一回限りの不透明資源保護機構を実装
```

### Slice 4: Orchestrator exact policy and transactional transfer

Files:

- `libraryOS/orchestratoros/src/bootinfo_lite.rs`;
- `libraryOS/orchestratoros/src/spawn_server/manifest_policy_grants.rs`;
- `request_v1.rs`, `request_v2_inner.rs`, shared spawn lifecycle as required;
- Orchestrator trace and policy tests.

Deliverable: Diagnostics-only descriptor/cap projection, all-other-service
negative matrix, prepared exact transfer, rollback/invalidation, and KLog2
lifecycle events. Kernel remains policy-free.

Suggested commit:

```text
feat(orchestratoros): 診断OSへ不透明資源権限を限定委譲
```

### Slice 5: Diagnostics production consumer and authenticated transport cutover

Files:

- a new DiagnosticsOS implementation owned by
  `remoteops.authenticated_channel.v2` (do not restore the deleted server tree);
- `libraryOS/diagnosticsos/src/remote_ops.rs` security-floor replacement;
- shared authenticated-envelope protocol and exact opaque-resource consumer;
- `xtask/src/cmd/boundary_policy.rs` and caller-zero/negative tests.

Deliverable: one-shot acquire, zeroizing canonical secret, constant-time auth,
descendant-contained execution-domain receipt, exact
QEMU-channel/DiagnosticsOS generation binding, typed invalidation, and atomic
replacement of the security floor. The deleted UDP/QUIC
parser/query/send-queue implementation is not a starting point or compatibility
layer. Production origin, authenticated terminal receipt, and negative corpus
must land in the same cutover commit.

Suggested commit:

```text
feat(diagnosticsos,remoteops): 認証済み単一channelへ原子的移行
```

### Slice 6: same-run local verification and traceability

Files:

- strict verifier/Contract VM input and tests;
- relevant architecture and runbook documents;
- `docs/goal.md` checklist row only after objective evidence exists;
- generated evidence under an untracked/ignored `out/` root.

Deliverable: broker -> QEMU -> Kernel -> Orchestrator -> Diagnostics -> fresh
authenticated response chain with one full run binding, plus full negative
corpus. It remains a local product-development artifact.

Suggested commit:

```text
test(remoteops,proof): 同一実行のゲスト資格情報連鎖を検証
```

## 13. Verification gates to run during implementation

All cargo, xtask, formatting, and QEMU commands go through
BuildFlightBrokerV1. Exact focused test selectors may be refined as code lands.

```bash
scripts/kagiroi_build_broker.sh --scope fmt --execution-class authority-free-local-diagnostic -- cargo fmt --check

scripts/kagiroi_build_broker.sh --scope opaque-resource-abi --execution-class authority-free-local-diagnostic --timeout-secs 900 -- \
  cargo test -p abi opaque_boot_resource

scripts/kagiroi_build_broker.sh --scope opaque-resource-kernel --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- \
  cargo test -p kagiroi_kernel opaque_boot_resource

scripts/kagiroi_build_broker.sh --scope opaque-resource-libos --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- \
  cargo test -p orchestratoros opaque_boot_resource

scripts/kagiroi_build_broker.sh --scope opaque-resource-xtask --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- \
  cargo test -p xtask opaque_boot_resource

scripts/kagiroi_build_broker.sh --scope test --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- \
  cargo run --package xtask -- test

scripts/kagiroi_build_broker.sh --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- \
  cargo run --package xtask -- build-all

scripts/kagiroi_build_broker.sh --scope doc-index --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- \
  cargo run --package xtask -- docgen doc-index

scripts/kagiroi_build_broker.sh --scope doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- \
  cargo run --package xtask -- check doc-lint

scripts/kagiroi_build_broker.sh --scope boundary-policy --execution-class descendant-contained --timeout-secs 1200 -- \
  cargo run --package xtask -- check boundary-policy
```

Live development starts with the canonical fast path after the relevant slice
is committed:

```bash
scripts/kagiroi_build_broker.sh --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 3600 -- \
  cargo run --package xtask -- dev --changed \
  --artifact-dir out/reactor/development-cycle-v1
```

Kernel/ABI/QEMU changes make hotload insufficient. The cycle must produce a
typed rebuild/live decision. Any timeout, missing substrate, invalid adapter,
incomplete KLog2 chain, child-process survivor, or broker `blocked=true` is a
blocked attempt, not pass.

The final local strict gate must consume structured KLog2/Contract VM artifacts
and a fresh authenticated response. It must not consume serial text as
acceptance. Governed release validation is separate and unavailable in this
plan.

## 14. Acceptance and proof boundary

Implementation acceptance requires all of the following:

- no compiled/default/fixed/zero/serial/artifact credential authority remains;
- raw secret absent from argv, env, paths exposed to QEMU, run meta, logs,
  BootInfo, per-service caches, and artifacts;
- only the exact QEMU child inherits the fixed descriptor;
- x86_64 and AArch64 each have one selected, tested, fail-closed transport;
- Kernel has no RemoteOps, DiagnosticsOS, token, protocol, or service-policy
  branch;
- other libOS BootInfo/capability projections are empty for the resource;
- Diagnostics acquires once and authenticates through constant-time canonical
  bytes;
- availability, transfer, consumption, invalidation, and fresh response share
  one full broker-bound run identity;
- every negative-corpus case is green or produces a typed blocked artifact;
- strict verifier cannot promote diagnostic, host-only, screenshot-only,
  serial-only, or Codex-self-report evidence.

Even when these are green, the resulting local evidence has:

```json
{
  "product_milestone": "3/6",
  "product_messaging": false,
  "fresh_backend_response": false,
  "acceptance_eligible": false,
  "release_proof": false
}
```

The product milestone changes only through the separate `docs/goal.md`
acceptance contract after a fresh same-run Codex message exchange and all
preceding product/runtime gates close. This plan must not predeclare that
outcome.

## 15. Rollback posture

Each milestone commit is a rollback anchor. If a regression is proven, use
`git revert` on the smallest complete milestone; never restore the fixed token
or add a compatibility reader.

- Before Slice 5, the new mechanism is unreachable and therefore cannot be
  claimed as acceptance.
- Slice 5 is atomic: secure acquire and fixed-credential deletion revert
  together if necessary.
- After Slice 5, inability to ingest the secure resource means typed Disabled,
  not a fallback.
- Any run containing an ambiguous transfer or zeroization result is terminally
  invalid and must be restarted under a fresh broker flight.
- Evidence generated by a reverted implementation remains non-release and
  cannot be reused by a later run.

## 16. Architecture review verdict

The design is feasible without adding RemoteOps policy to the Kernel. Resource
type `0x0F`, exact capability custody, a protected page, and one-shot typed
acquire are reusable Exokernel mechanisms for future boot-origin opaque
resources. RemoteOps naming, target selection, authentication, listener state,
and unavailable behavior remain in libOS/tooling.

The only material implementation risk is AArch64 fw_cfg MMIO, which is present
but disabled today. The risk has an explicit decision gate and a non-secret-path
loader adapter; it does not justify a credential fallback or an acceptance
overclaim. No architecture blocker prevents starting Slice 1 and Slice 2.

## Root Cause Closure

```text
Contract: opaque_boot_resource.v1 carrying remoteops.auth.secret.v1 as libOS policy
State before: guest authority can be a public compiled debug credential; broker FD stops at host owner
Missing transition: broker-bound unlinked authority -> QEMU-only projection -> protected guest resource -> exact policy transfer -> one-shot Diagnostics acquire
Structured event added or consumed: OpaqueBootResourceAvailable/Transferred/Consumed/Invalidated and RemoteOpsAuthorityUnavailable/Active
Artifact path: broker receipt -> QEMU RunMeta -> KLog2/Contract VM -> fresh RemoteOps response, all bound to one full run identity
Completeness condition: exact FD projection, selected arch transport, atomic Kernel publication, exact transfer, terminal acquire, fresh response, negative corpus green
Invalidation condition: missing/malformed/duplicate/stale resource, binding mismatch, publication/transfer/copy loss, wrong owner, target death, replay, or teardown
Legacy/fallback excluded: fixed debug constant, zero token, argv, ambient raw env, serial text, prior artifact, host-only and screenshot-only observations
Tests added: positive path plus broker/transport/ABI/capability/policy/auth/proof negative corpus in section 11
Live artifact expected: same-run local broker-QEMU-Kernel-Orchestrator-Diagnostics-fresh-response chain
Resident session: not authority and not proof
Evidence root: ignored out/ structured artifacts; acceptance_eligible=false; release_proof=false
Effect class: local guest RemoteOps authentication bootstrap
Authorization mode: explicit mode-0600 external secret-file reference bound by BuildFlightBrokerV1
Rollback anchor: six milestone commits; Slice 5 secure cutover and fixed removal are atomic
Preference/trust/memory mutation: none
Negative corpus: section 11
```
