---
doc_id: SPEC-LINUX-PROCESS-REGISTRY-V1
type: spec
status: active
owner:
  - linux_compat
  - displayos
version: v1
source_of_truth: docs
applies_to:
  - libraryOS/common/src/process_identity.rs
  - libraryOS/linux_compat/src/process_registry.rs
  - libraryOS/displayos/src/runtime/tasks/wayland_runtime/**
related_tests:
  - libraryOS/common/src/process_identity.rs
  - libraryOS/linux_compat/src/process_registry.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-sched-progress-refresh-2026-05-05
replaced_by: null
generated_from: null
---
# Linux Process Registry V1

## Purpose
- Linux process identity must be available without reading procfs from DisplayOS hot paths.
- `/proc` is a compatibility view, not the truth source for pid, tgid, thread group, or runtime identity.
- The current implementation is a proc-stats-backed façade, not yet a full process-lifetime registry.

## Contract
- `tgid_of(pid)` must be non-blocking.
- `thread_group(pid)` must return a bounded snapshot.
- Missing identity must fail closed to `None`, not synthesize a false tgid.
- `pid_live(pid)` reflects current proc-stats membership only.
- Exit/zombie status is not yet represented; released or exited pids must appear as missing identity rather than stale live tasks.
- DisplayOS Wayland bootstrap must not read `/proc/<pid>/status` to normalize pid to tgid.

## Current Substrate
- `libos_common::process_identity` reads kernel proc-stats snapshots through `query_proc_stats`.
- `linux_compat::process_registry` exposes the Linux-facing registry façade.
- Identity truth today is kernel proc-stats plus the `libos_common::process_identity` substrate. The `linux_compat::process_registry` module is a facade over that substrate, not an owning process-lifetime registry.
- Tests cover pid-to-tgid lookup, bounded thread-group snapshots, live/dead pid membership, query-failure fail-closed behavior, and the current fail-closed behavior for exit-state absence.
- Wayland bootstrap identity normalization uses the non-procfs identity path.
- Wayland dispatch/app-id fallback fails closed instead of reading `/proc`.
- Kernel procfs status/cmdline/environ are compatibility views generated from captured Linux proc image snapshots where available.
- The boundary verifier blocks Wayland runtime hot paths from reintroducing `/proc/`, `procfs_read`, `proc_status`, or `open_readonly` identity reads.

## Procfs Compatibility View
- `/proc/<pid>/status` may render `Name`, `Tgid`, `Pid`, `PPid`, and `Threads` for Linux compatibility.
- `/proc/<pid>/cmdline` and `/proc/<pid>/environ` may render captured proc-image bytes for Linux compatibility.
- DisplayOS must not use these files as runtime identity truth. Hot paths must query `process_identity` or typed runtime state instead.

## Explicitly Not Implemented Yet
- Full exec image registry lifetime ownership is not implemented in `linux_compat::process_registry`.
- `cmdline_hash`, `environ_hash`, and typed `app_id` fields are not exposed by the facade.
- `Zombie` and `Exited` task states are not exposed by the proc-stats substrate.
- Explicit `register_exec_image`, `mark_exit`, and `mark_state` APIs are not implemented.
- The current facade must therefore return `None` for missing or query-failed identities instead of synthesizing stale lifecycle state.

## Future Work
- Unify kernel proc image snapshots and the libOS registry façade into a single typed `LinuxIdentity` surface.
- Add parent pid, wait reason, zombie/exit state, and proc slot release lifecycle to the public registry instead of inferring them from procfs.
