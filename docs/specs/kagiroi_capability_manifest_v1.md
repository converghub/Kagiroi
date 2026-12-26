---
doc_id: SPEC-KAGIROI-CAPABILITY-MANIFEST-V1
type: spec
status: active
owner:
  - architecture
  - orchestrator
version: v1
source_of_truth: docs
applies_to:
  - docs/specs/**
  - docs/architecture/target/application_substrate_v1.md
  - libraryOS/orchestratoros/src/**
  - libraryOS/displayos/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: 10f83919dcd7738c2d3f05692af1b52b8d665dcf
  ci_job: local-v0.8.2-docs-preflight
replaced_by: null
generated_from: null
---
# Kagiroi Capability Manifest v1
最終更新: 2026-04-26 (JST)

## 目的
- App launch before runtime に必要な capability requirement を明示する。
- Native app と Linux/Wayland compatibility app を同じ manifest surface で表現する。
- Manifest は libOS/orchestrator-side contract であり、kernel に Wayland/DBus/GTK policy を加えるものではない。

## Core Fields
| Section | Required | Meaning |
|---|---|---|
| `[app]` | yes | app id and personality |
| `[requires.display]` | no | display surface/window/input requirements |
| `[requires.storage]` | no | storage read/write grants |
| `[requires.network]` | no | network mode or endpoint grants |
| `[requires.dbus]` | no | DBus activation/action needs for compatibility apps |
| `[requires.ipc]` | no | process IPC with the launching parent |
| `[requires.linux_abi]` | no | Linux personality syscall/fd/event-loop requirements |
| `[spawn]` | yes | isolation and restart posture |

## Runtime Subset
`orchestratoros::CapabilityManifest` implements the v1 runtime subset needed by application lifecycle substrate:

- `[app]` requires `id` and `personality`; accepted personalities are `kagiroi-native` and `linux-wayland`.
- `parse_strict` rejects app ids that are empty, single-label, dot-empty, or contain non ASCII identifier characters. This keeps manifest identity usable as auditable app lifecycle evidence.
- `[requires.display]` accepts native `surface = "create"` / `window = "toplevel"` and compatibility `protocol = "wayland"` / `xdg_shell = true` / `shm = true`.
- `[requires.dbus]` accepts `mode = "none"` or activation requirements via `activation` and `actions`.
- `[requires.network]` accepts `mode`; `mode = "none"` produces no network grant.
  On the browser target the launch contracts of the network clients (`orchestratoros::app_launch`) carry this section, and OrchestratorOS has the kernel issue their execution unit with the network right only when it resolves; the page does not choose it by app name.
- `[requires.ipc]` accepts `notify = "parent"` or `notify = "none"`. Any other receiver is a parse error in both parse modes: a manifest cannot name who it notifies.
- `[spawn]` records `isolation` and `restart`; omitted runtime values default to `strict` / `none` for fail-closed demo manifests. Strict parsing currently accepts only `isolation = "strict"` and `restart = "none"` / `"on-failure"`.
- `CapabilityManifest::parse` remains lenient for existing callers and ignores unsupported future sections. `CapabilityManifest::parse_strict` is the proof path: unknown sections, unknown keys, malformed booleans, unsupported personalities, invalid app ids, and unsupported spawn policies fail closed.

## Native App Example
```toml
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"

[requires.display]
surface = "create"
window = "toplevel"
input = "none"

[requires.storage]
read = []
write = []

[requires.network]
mode = "none"

[requires.dbus]
mode = "none"

[spawn]
isolation = "strict"
restart = "none"
```

## Linux/Wayland App Example
```toml
[app]
id = "org.gtk.Demo4"
personality = "linux-wayland"

[requires.display]
protocol = "wayland"
xdg_shell = true
shm = true

[requires.dbus]
activation = "org.freedesktop.Application"
actions = true

[requires.linux_abi]
fd = true
socket = true
poll = true
epoll = true
futex = true
mmap = true
clock = true

[spawn]
isolation = "strict"
restart = "none"
```

## Resolution Invariants
1. Missing required display capability blocks `SurfaceReady`.
2. Missing xdg-shell requirement blocks Wayland compatibility `WindowReady`.
3. DBus activation capability does not imply window capability.
4. Linux ABI event-loop capability does not imply the event loop is alive; runtime evidence is still required.
5. Capability grant resolution must be auditable as app lifecycle evidence.
6. Strict manifest parsing is required for proof artifacts; a stale or leniently ignored section is not evidence.

## Runtime Resolution Rules
- Unrequested display and DBus capability use is denied explicitly; absence of `[requires.display]` or a `none`-only display section does not create display grants.
- `surface = "create"` grants `display.surface.create` for the app.
- `protocol = "wayland"` grants both `display.surface.create` and `display.adapter.wayland`, but only when `personality = "linux-wayland"`.
- `window = "toplevel"` or `xdg_shell = true` grants `display.window.toplevel`; it is still only a capability edge and not live window evidence.
- DBus activation and action grants create service edges only; they do not imply `SurfaceReady` or `WindowReady`.
- `notify = "parent"` grants `ipc.notify.parent` (provider `orchestratoros`). The grant says only that the app may tell the parent that launched it to look at their shared state again. Binding the right to one sender and one receiver, and refusing it once either has ended, is the kernel's mechanism; how often a reply is adopted is the receiver's protocol (`orchestratoros::proc_ipc_receiver`). Both targets resolve the same contract and use the same receiver: on the browser target the page's supervisor holds it; on the native target the creating spawn server does (`spawn_server/proc_ipc_parent.rs`), which registers the request, maps the shared page into the app and publishes a notify-only projection of its own EventTx to the app before the app can run, and withdraws it when the app has ended.

## Failure Mapping
| Manifest/resolution failure | Lifecycle blocker |
|---|---|
| missing `[app]` identity | parse error `CapabilityManifestError::MissingApp` / `MissingAppId` / `MissingPersonality` |
| unsupported personality | parse error `CapabilityManifestError::UnsupportedPersonality` |
| display requirement unresolved | `APP_CAPABILITIES_UNRESOLVED` |
| DBus action requirement unresolved | `APP_SERVICE_NOT_READY` |
| Linux ABI requirement unresolved | not implemented (no blocker code) |

Parse errors are defined in `libraryOS/orchestratoros/src/capability_manifest.rs`. The lifecycle blocker labels are vocabulary for reviews; no code emits them.

## Done
- Native and Linux/Wayland examples exist.
- Manifest requirements are separated from live readiness evidence.
- Kernel policy additions are not implied by this spec.
