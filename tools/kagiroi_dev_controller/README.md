# Lightweight development controller

`kagiroi_dev_controller` builds the trusted `kagiroi-dev-controller` binary for
DevelopmentCycleV1 without linking the xtask application graph. The cycle,
feedback, timing/SLO, artifact capability and gate runner use the existing
production source modules. Pure planning stays in `autogenesis_core`; isolated
Cargo gates stay in `kagiroi_task_runtime::isolated::GateLane`.

The runtime checkout is resolved from the broker's cwd and entry lock. There is
no fallback to a compiled-in producer checkout. Source-shared modules remain
producer inputs; the producer must fingerprint their actual dep-info closure.
Until those modules move physically, prejoin conservatively includes the
shared xtask source subtree rather than pretending Cargo metadata closes it.

The CLI preserves `dev`, `gate-plan`, `goal-current`, `impact`, and the finite
`autogenesis host-gate` shape. `context` is a read-only diagnostic query. A
controller in a candidate lane must be built and sealed from the trusted base
before the candidate patch is applied. This package alone does not authorize
switching the canonical entry or changing broker policy.

Source/JSON documentation checks and existing fixed host corpus commands are
compiled from their existing implementations. The large boundary-policy
implementation, preflight/live target execution, and target reclaim remain
verified worker operations. Worker execution uses the xtask Debug producer's
materialization, a single-link O_NOFOLLOW executable descriptor, before/after pathname and descriptor identity checks, and the existing supervisor. A durable
child birth record precedes its exec grant. Unknown termination remains a
blocked result with the evidence retained.

Worker activation requires the common admission parent/child handoff. The
controller adopts the immutable read-only FD201 and current ActiveV2 binding;
the broker bridge borrows and begins a managed child only when the verified
worker is ready to start. A retained or unknown child prevents the parent grant
from being released. A normal host-gate adopts the grant its spawning parent
already borrowed, without requesting another root reservation.

Feedback workers remain blocked until their exact artifact inventory and
supervision binding is connected. Neither an environment grant ID nor a
missing capability enables an unmanaged fallback. Shared-host ledger migration
is a separate operator-approved operation; this package does not activate it.

`SeatbeltCargo` still rejects non-Cargo candidate execution. A successful native
documentation cycle is not evidence that a docs-only isolated Task completed.
Likewise native success is diagnostic only and does not satisfy the formal
descendant-contained boundary gate, acceptance, release, or the P/G
capacity requirements.

The focused corpus checks executable link/byte/path replacement, bound native
execution, relocation to independent B/C contexts, foreign entry-lock rejection,
missing workspace and unverified worker refusal, and relocation while reads of
the producer checkout are denied. The integration owner must also check a real
Task's controller producer count, heavy worker count, independent source binding,
and actual unit/artifact graph on the integrated source.

Rollback uses `git revert` of the controller/integration commits. It never
rewrites prior receipts, changes their source generation, or deletes failed
attempt evidence.

The first descriptor-path exec experiment was rejected by macOS with EACCES.
That failed attempt is retained. The implemented launch uses the same exact
absolute-path plus retained descriptor identity contract as the existing host
gate executor; it does not claim an OS descriptor-exec guarantee.
