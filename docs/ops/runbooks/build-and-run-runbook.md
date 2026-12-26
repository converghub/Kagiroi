---
doc_id: OPS-RUNBOOK-BUILD-AND-RUN
type: runbook
status: active
owner:
  - xtask
  - scripts
version: 2026-07
source_of_truth: docs
applies_to:
  - xtask/src/**
  - scripts/**
related_tests:
  - scripts/tests/host_bootstrap_contract_test.py
  - scripts/tests/measure_build_test.py
  - scripts/tests/test_kagiroi_self_host_source_selection.py
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/observe_failure_tests.rs
supersedes: []
validated_at:
  commit: working-tree
  ci_job: local-required
replaced_by: null
generated_from: null
---
# Build and run runbook

## Contract

Every mutable host build, test and launch uses this checkout's
BuildFlightBrokerV1. An invocation selects one
[execution class](agent-contracts.md#execution-custody).

- `authority-free-local-diagnostic` is the native macOS/Linux path for local
  checks. Results have `acceptance_eligible=false` and `release_proof=false`.
- `descendant-contained` requires an active OS-backed execution domain for
  governed work, release, strict checks or RemoteOps authority.
- `qemu-guest-contained` is restricted to the
  [specified direct QEMU](agent-contracts.md#direct-qemu-custody) workloads.
- `containerization-guest-contained` has
  [no workload now](agent-contracts.md#containerization-custody). Every command
  of this class is refused.

Stop on a blocked class. Do not switch classes or call Cargo or QEMU directly.

## Preconditions

1. Start in the root of a Git checkout. Use Python 3.11 or newer for the
   [offline version check](../../../README.md#最初のテスト).
2. For missing dependencies, use the [Linux bootstrap](../../../scripts/setup_linux.sh)
   or [macOS bootstrap](../../../scripts/setup_macos.sh). On Windows, use
   [WSL with a Linux filesystem](../../howto/windows_setup.md#canonical-wsl-project-entrypoint).
   The [Windows bootstrap](../../../scripts/setup_windows.ps1) configures
   optional native tools only.
3. Confirm `ovmf/OVMF_CODE.fd` and `ovmf/OVMF_VARS.fd` for targets that need
   QEMU/UEFI. The package format test below needs no firmware or guest image.

### First host test

Follow the [host setup and Rust selection steps](../../../README.md#rust-で動かす)
to refresh your shell and confirm the pinned toolchain. Install the broker in
this checkout. Repeat the installer if a later invocation reports
`broker_entry_*` with exit 78.

```bash
python3 -I -S scripts/kagiroi_broker_install.py
out/broker/bin/kagiroi-broker --check-instructions
out/broker/bin/kagiroi-broker --scope pkg-format --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo test --package kagiroi_pkg_format --locked
```

With a successful test, try the [package creation and rollback example](../../../tools/kagiroi_pkg_tool/README.md).

### Materialize the external compat rootfs

`dist/compat/rootfs.cpio` is an ignored, required Kernel compile input. On a
fresh clone, ensure `bsdtar` and `cpio` are on the host path. The builder
downloads and unpacks packages, so allow network access and space for the
cache. Before the first Kernel build, prepare the archive through the
[desktop helper](../../../README.md#デスクトップを試す) or use the broker
commands below. The helper checks the standard image, runs the builder if
needed, then verifies the result without starting a VM. If it reports a
different profile or conflicting stamp, inspect the JSON before proceeding.
Use separate checkouts for different profiles.

The standard image records the address of the checkout's `origin`, so that
the guest workspace knows its remote. Only a plain `https://` address is
recorded: no user name, token, port or query. An `origin` of the form
`git@github.com:OWNER/NAME.git` or `ssh://git@github.com/OWNER/NAME.git` is
recorded as the HTTPS address of the same repository. A checkout without
`origin`, such as one made from a source archive, builds an image without the
address. With any other `origin`, such as another SSH address or a local
path, the query stops with `COMPAT_ROOTFS_REMOTE_URL_INVALID`. In that case,
set `KAGIROI_AGENT_WORKSPACE_REMOTE_URL` to the HTTPS address of the same
repository, and keep that value for both preparation and the build. A
parallel workspace must agree with its creator's choice.

Inspect the expected inputs before changing the rootfs manually.
Use a new output path on each run. The following query is read-only.

```bash
out/broker/bin/kagiroi-broker --scope compat-rootfs-query --execution-class authority-free-local-diagnostic --timeout-secs 180 -- cargo run --package xtask -- check compat-rootfs --out out/review/compat-rootfs/freshness.json
```

The query runs before Tokio or Cargo-home initialization and exits 0 for
`fresh`, 3 for `stale`, and 1 for `unknown`. Its JSON is diagnostic only.
The optional report must be a new path under `out/`. Stop on `unknown`.
For `stale`, inspect the reasons and run the returned `materialize_argv` in
a separate `compat-rootfs-materialize` broker invocation. The example below
applies only when the query requests neither a URL nor extra packages.

```bash
out/broker/bin/kagiroi-broker --scope compat-rootfs-materialize --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 scripts/build_compat_rootfs.py --keep-cache
```

If the query requires a Codex native package or an agent workspace seed,
include the corresponding `--codex-native-package <path>` or
`--agent-workspace-remote-url <https-url>` argument. Run the Kernel build as
a separate broker operation. The broker binds the digest of the archive to
that build and rejects missing, symlinked, oversized or changed input.
The preparation step supplies an input. Run the required verification
separately before drawing conclusions about the Kernel or a release.

The builder records what it consumed in `dist/compat/rootfs.cpio.inputs.json`
(sha256 of the builder script, of the Codex native package and of the agent
workspace remote URL, plus the rootfs digest). The Kernel build decides whether
the rootfs is current by content only: that stamp, `rootfs.cpio.sha256` and the
rootfs bytes must agree with the current inputs; modification times are not
read, so a rootfs cloned together with its digest file and stamp stays current.
A stale rootfs is never rebuilt inside a broker flight that already bound its
digest: the flight fails with `COMPAT_ROOTFS_STALE_IN_BOUND_FLIGHT` and the
reasons, and the rootfs is materialized again with the command above.

The parallel workspace helper copies the stamp with the image and manifests,
checking the source identities before and after copying. It records the creator's
selected HTTPS remote URL independently in the bootstrap manifest. A lane with no
origin inherits that explicit input; a conflicting local choice is rejected.
The stamp cannot choose its own expected URL, and the exact URL digest comparison
is never skipped. A missing stamp stays stale and requires prior materialization.
The builder's default stamp path is beside `--out`, so candidate-image commands
cannot overwrite the standard image's stamp; an explicit `--inputs-stamp` wins.

An explicit Codex native package must exist and be a regular file for freshness
reuse. Directory packages have no content identity in the builder's current
`directory` marker, so the query reports `unknown` and the build precondition
rejects them, even if the directory still exists. Use a regular package archive;
neither a missing package nor a directory starts the builder inside a bound flight.

### Prepare offline crates for a self-host build

Only guest builds that run Cargo need these crates. From the repository root,
fetch the locked host dependencies once and locate the crates.io cache.

```bash
out/broker/bin/kagiroi-broker --scope guest-crates --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo fetch --locked
ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/index.crates.io-*
```

Use the directory containing the `.crate` files. If the glob matches several
directories, replace it with one exact path. Run the line for the guest profile
you plan to build.

```bash
# S2a builds hello_world.
out/broker/bin/kagiroi-broker --scope s2a-crates --execution-class authority-free-local-diagnostic --timeout-secs 300 -- python3 -I -S scripts/kagiroi_self_host_app_inputs.py --profile s2a --registry-cache "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/index.crates.io-*
# S2b builds DiagnosticsOS.
out/broker/bin/kagiroi-broker --scope s2b-crates --execution-class authority-free-local-diagnostic --timeout-secs 300 -- python3 -I -S scripts/kagiroi_self_host_app_inputs.py --profile s2b --registry-cache "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/index.crates.io-*
# S3 builds the OS image or runs its code generation diagnostic.
out/broker/bin/kagiroi-broker --scope s3-crates --execution-class authority-free-local-diagnostic --timeout-secs 300 -- python3 -I -S scripts/kagiroi_self_host_kernel_inputs.py --registry-cache "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/index.crates.io-*
```

Each command checks the guest lock against `Cargo.lock` and copies only
verified archives to `dist/compat/self-host-<profile>/`. You can rerun the
command after an interrupted copy. An existing archive with different bytes
stops preparation and remains untouched. The [signed Rust toolchain and
profile-specific rootfs](../../plans/guest-native-self-build-s0.md) are
separate inputs. Once those inputs are available, use `--stamp` in place of
`--registry-cache <directory>` to inspect the source and archive digests.

## Fast diagnostic loop

Use the [development CLI commands](../../../CONTRIBUTING.md#手元で検査する)
to check the host with `doctor`, test changes with `check` and complete the
development cycle with `run`. Select the base revision to include committed
changes. Consult the [Gate Matrix](workflow-gates.md#gate-matrix) for
additional requirements.

A new clone has no memory budget for the checks yet. On a Mac with 16 GB of
memory or more, `python3 dev.py setup --dev-cycle` writes it to
`.git/kagiroi/host-admission.json`. It never replaces an existing file. If
`doctor` reports `stop`, follow the reason and the command that it prints.

For specific local checks, select the relevant command below.

```bash
out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- build-all

out/broker/bin/kagiroi-broker --scope test --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test

out/broker/bin/kagiroi-broker --scope fmt --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo fmt --check
```

An exit code of 0 means the diagnostic child completed. It does not prove
descendant lifetime completion, OS containment, local acceptance, governed
acceptance, or release readiness.

### Build on Linux

This was tried on Ubuntu 24.04 (Arm64). Run the
[Linux bootstrap](../../../scripts/setup_linux.sh) without `--host-only`,
install the broker, then prepare the rootfs as described
[above](#materialize-the-external-compat-rootfs). `build-all` builds the
image for x86_64. Add `--arch aarch64` for Arm64. After `--host-only`, the
full bootstrap downloads about 0.2 GB and uses 1.8 GB of disk on top of that.

```bash
python3 dev.py setup
out/broker/bin/kagiroi-broker --scope compat-rootfs-materialize --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 scripts/build_compat_rootfs.py --keep-cache
out/broker/bin/kagiroi-broker --scope build-arm64 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 build-all
```

The image is written to `out/images/`. The first Arm64 build took about
2.5 minutes on 6 cores with 12 GB of memory, and `out/` grew to 13 GB. An
x86_64 build after it took about 2 minutes. The Debian packages for the
rootfs came from a Mac in this trial. Downloading them on Linux was not tried.

To start the Arm64 image without a window, run the command below. QEMU
emulates the CPU in software here. The line `[SHELL] shell ready` appears in
`serial.log`, in the root of the checkout, after about 30 seconds. The command
sends `route 0` and `storage bootstrap` to the shell and stops QEMU after the
given number of seconds. The graphics and input devices did not start in this
run, so the log check at the end reports `diagnostic_status=failed` and the
command still exits with 0. This command attaches no disk and no network device.

```bash
out/broker/bin/kagiroi-broker --scope run-arm64 --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- --arch aarch64 run --no-build --headless --timeout 120
```

### Test lanes

Use the smallest lane that covers the change. These remain local diagnostics:

```bash
out/broker/bin/kagiroi-broker --scope test-core --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test --lane core

out/broker/bin/kagiroi-broker --scope test-service --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test --lane service

out/broker/bin/kagiroi-broker --scope test-fullstack --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- test --lane fullstack
```

Every lane needs the [bootstrap rootfs](#materialize-the-external-compat-rootfs).
Without it the broker stops at once with exit code 64 and
`external_compile_input_missing`, and its receipt names the missing file.
The `core` lane also needs Node.js 22.13 or later for one test, and every crate
in `Cargo.lock`. Fetch the crates once with the broker command in
[the offline crates section](#prepare-offline-crates-for-a-self-host-build).
Two tests need 12 GiB of free disk space where the temporary files go. They
fail with `storage_capacity_insufficient` otherwise.
Three tests refuse a checkout that other accounts may write to.
`python3 dev.py setup` removes that permission, which the default `umask` of
Ubuntu gives.

`semantic-pr` and `semantic-nightly` use the same command shape with their
respective lane name. A green lane does not broaden its proof boundary.

### Build cache and compiler wrapper

The broker refuses a compiler wrapper that the caller sets, in the
environment or in a Cargo config file, so every build uses the compiler that
`rust-toolchain.toml` names. Use `cache stats` for xtask's build, Cargo
target, and KEX cache statistics. The bootstrap
`scripts/kagiroi_broker_install.py` refuses an ambient `RUSTC_WRAPPER`,
`RUSTC_WORKSPACE_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER` or
`CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER` with
`broker_entry_install_compiler_wrapper_override`. It builds with the `broker-entry` profile that `xtask/support/broker-entry.v1.json`
fixes, records the profile, the target, the flags and the digest in
`out/broker/entry-lock.v1.json`, and refuses a profile or `RUSTFLAGS` override
from the environment. The installed program compares itself with that lock at
every start.

```bash
out/broker/bin/kagiroi-broker --scope cache-stats --execution-class authority-free-local-diagnostic --timeout-secs 300 -- cargo run --package xtask -- cache stats
```

KEX CAS garbage collection is dry-run by default. Inspect its candidate list
before the separately authorized destructive `--apply` run:

```bash
out/broker/bin/kagiroi-broker --scope cache-gc-kex-cas-dry-run --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- cache gc --kex-cas --older-than-days 30

# Destructive: run only after reviewing the dry-run candidates.
out/broker/bin/kagiroi-broker --scope cache-gc-kex-cas-apply --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo run --package xtask -- cache gc --kex-cas --older-than-days 30 --apply
```

#### Windows host sccache install (retired)

The WSL `cargo install sccache` step and its `KAGIROI_SCCACHE=1` use were
retired with the implicit sccache discovery. Windows follows the same
broker-owned wrapper provider as every other host.

## QEMU/live and governed gates

For an interactive Dawn window, follow the [desktop launch
instructions](qemu-input-runbook.md#デスクトップを人が使う起動). The desktop is a
local diagnostic. `python3 dev.py desktop` supports macOS only. Starting the
desktop from Linux or WSL has not been tried. For the boundary-policy gate, use the
[contained boundary-policy procedure](workflow-gates.md#contained-boundary-policy).

The following commands require descendant containment. The first launches
the guest without the interactive desktop configuration.

```bash
out/broker/bin/kagiroi-broker --scope run --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run

out/broker/bin/kagiroi-broker --scope presentable-surface-audit --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- logs audit --input <episode-or-klog> --gate wayland.presentable_surface.v1 --json --strict --out out/review/presentable-surface-audit-current.json
```

If the execution domain is unavailable/degraded, the broker must emit a typed
blocked artifact. Do not rerun with the diagnostic class. A QEMU window,
timeout survival, screenshot, host stdout, or `serial.log` text cannot change
the verdict.

## Measuring builds

BuildFlightBrokerV1 remains the only mutable host entrypoint during timing.
Use a distinct scope to identify each sample. Scope is request metadata, not
part of the semantic action identity, so changing it does not force a new
child execution. Run each sample as an independent process:

```bash
/usr/bin/time -p out/broker/bin/kagiroi-broker --scope measure-build-all-warm-1 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- build-all
/usr/bin/time -p out/broker/bin/kagiroi-broker --scope measure-build-all-warm-2 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- build-all
/usr/bin/time -p out/broker/bin/kagiroi-broker --scope measure-build-all-warm-3 --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- build-all
```

These wall times measure broker invocations, including preparation, queueing,
execution or adoption. Before counting a sample as a build execution, inspect
its TerminalV2 role and any `adopted_owner_terminal`, then verify the owner
terminal, result and child receipt digest bindings. Report reused flights
separately; a distinct scope or exit 0 does not establish fresh child execution.
Do not change source, profile, features or child arguments merely to defeat
semantic flight reuse during a same-condition comparison.

The timing output and broker terminal remain diagnostic evidence only. Cargo
aliases, external manifests, build scripts, tests, and binaries may execute
code under the selected broker class.

## Evidence order

For runtime/proof work, inspect:

1. KLog2 binary trace/episode
2. Contract VM audit JSON
3. presentable-surface/runtime structured stop report
4. Autogenesis structured cycle/target/hotload artifact
5. run manifest
6. `serial.log` only as diagnostic fallback

Diagnostic fallback artifacts must carry
`role=diagnostic_fallback`, `acceptance_eligible=false`, and
`release_proof=false`.

## Failure handling

- Missing execution class: correct the caller; never introduce a default.
- `descendant-contained` unavailable: retain the typed blocker and implement/
  restore the OS execution domain; never downgrade.
- Broker reports `blocked=true`: stop and report the exact
  `blocking_reason` and artifact path. The lines on stderr that start with
  `kagiroi-broker:` give the reason in plain words and what to do next. A
  reason without such words is shown by its code; the record that stdout
  prints or names has the details.
- Too little free disk (`host_storage_headroom_insufficient`, exit 75): the
  lines show how much is free and how much is needed. `cargo clean` through
  the broker empties `out/cargo`, also while the disk is short. See
  [Storage Lifecycle](workflow-gates.md#storage-lifecycle) for more ways.
- Timeout or descendant survivor: treat as failed/blocked, not pass.
- QEMU/OVMF missing: rerun only the bootstrap/configuration step.
- Text-only evidence: promote the observation into a typed, digest-bound
  contract before using it for acceptance.

### Layer triage

- Record the exact failed command and its exit code before rerunning.
- `serial.log` / `serial.fifo-*.log` lines such as `PANIC`, `ERROR`,
  `PAGE FAULT`, `failed`, `[BOOTCHK][ERROR]`, `ring corrupt`, or DMA
  mismatch/inconsistency only locate the suspect layer. They are a diagnostic
  fallback (`role=diagnostic_fallback`, `acceptance_eligible=false`,
  `release_proof=false`) and never an evidence, acceptance, or live-closure
  condition (AGENTS.md Proof Boundary).
- Separate the layer (kernel / libOS / docs / host tool) against the as-is
  contracts in [runtime](../../architecture/as-is/runtime.md),
  [observability](../../architecture/as-is/observability.md),
  [remote_ops](../../architecture/as-is/remote_ops.md), and
  [orchestrator](../../architecture/as-is/orchestrator.md).
- Docs and implementation reference drift: run the brokered `check doc-lint`
  and `check boundary-policy` gates first.
- RemoteOps anomalies: follow the Failure handling section of
  [remote-ops-runbook.md](remote-ops-runbook.md).
- Keep the reproduction command, the matched diagnostic lines and their saved
  path, and the next suspected layer.

### 断られた要求を記録からたどる

ゲストのプログラムが `EFAULT` や `EBUSY` で失敗したときは、長いビルドをやり直す前に、保存済みの実行を読む。どの要求がどの段階で断られたか、まだ分からないことは何か、次に何を一つ試せばよいかが出る。

```bash
out/broker/bin/kagiroi-broker --scope observe-failures --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --locked --package xtask -- observe --run <保存先> --failures > <出力ファイル>
```

`--pid <番号>` でプロセスを絞れる。番号は世代を含む。`--format json` は、文章と同じ判定を JSON で出す。broker は同じコマンドを二度は実行しないので、出力はファイルに残す。終わりの `evidence=` の行は、ほかの道具へ渡す前に `sed '/^evidence=/d'` で除く。

読む記録は2つある。

| 記録 | 中身 |
| --- | --- |
| `libos-refusals.bin` | 失敗したシステムコール1回につき1行。返った errno と、互換層がそれを断った段階を、同じ要求番号で持つ |
| `image-replacement-timing.bin` | カーネルが断った所。種類ごとに最初の1件だけで、要求番号は無い |

2つの記録の間は結び付けない。プロセスの番号や errno が同じでも、同じ要求とは限らないから。

`libos-refusals.bin` の元は、プログラムを環境変数 `KAGIROI_REFUSALS=<ファイルの絶対パス>` 付きで動かしたときに、互換層がゲストの中のそのファイルへ足していく行。子のプロセスにも引き継がれる。指定しなければ何も書かない。自己ビルド（S3）は自分で指定し、失敗したときに最後の2行を結果に付ける。採取の道具は、固定プログラムの出力の終わりにある行を `libos-refusals.bin` に保存する。

残すのは EIO、E2BIG、ENOEXEC、ENOMEM、EFAULT、EBUSY、ENOSPC が返ったときだけ。1つのプログラムにつき 256 件で止まる。パス、引数、データの中身は書かない。システムコールのフィルターを入れたプロセスは書かない。途中で強制終了されたプロセスでは、まだ書いていない行が失われる。clone の失敗は、システムコールの errno としては残らず、カーネルの側にだけ残る。

記録を使えなかったときは、状態で次にすることが変わる。「無い」なら採取からやり直す。「版が非対応」なら、記録を採ったコミットの読取器を使う。「書込みの途中」なら採り直す。「壊れている」なら写しの途中で切れていないか、「ダイジェスト不一致」なら別の実行のファイルが混ざっていないかを確かめる。

出力は診断用で、受入れやリリースの根拠にはならない。

### StorageOS verbose log

- The StorageOS `verbose-log` Cargo feature is off by default. When enabled,
  `VERBOSE_LOG_ENABLED` adds detailed VRing, notify, descriptor/state, and IRQ
  polling logs to `serial.log`. Keep it off in CI.
- Enable it with `STORAGEOS_FEATURES=verbose-log` in the broker invocation
  environment (there is no xtask feature flag for it). The build passes
  `--features verbose-log` to the storageos build, and the broker binds the
  value into the semantic environment identity.
- Verbose output stays a diagnostic fallback. `verify-serial` is triage only,
  and StorageOS queue closure consumes only the same-run
  `storage.device_queue_incarnation.v1` structured receipt.

## Related documents

- `docs/ops/runbooks/ops.md`
- `docs/ops/runbooks/workflow-gates.md`
- `docs/ops/runbooks/qemu-input-runbook.md`
- `docs/ops/runbooks/rollback-runbook.md`
