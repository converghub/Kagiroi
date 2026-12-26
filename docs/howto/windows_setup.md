---
doc_id: portal:docs-howto-windows-setup
title: Windows host setup
type: runbook
status: active
owner:
  - docs
source_of_truth: docs/howto/windows_setup.md
applies_to:
  - scripts/setup_windows.ps1
  - scripts/setup_linux.sh
related_tests:
  - out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 -I -S -B scripts/tests/host_bootstrap_contract_test.py
release_proof: false
screenshot_is_proof: false
serial_log_is_proof: false
codex_self_report_is_proof: false
replaced_by: null
generated_from: null
---

# Windows host setup

Build and test Kagiroi inside WSL2. The optional Windows tools below
are for native utilities. Installing them leaves the WSL toolchain unchanged.

The WSL steps have not been tried from start to finish. The Linux steps that
they use were tried on Ubuntu 24.04 (Arm64), outside WSL.

## Canonical WSL project entrypoint

Clone the repository into the Linux filesystem, for example at
`~/src/Kagiroi`. Git Bash reports Windows/MSYS, and a checkout below
`/mnt/c` can change executable modes and line endings.

1. In WSL, open a terminal at the root of the checkout. Follow the Linux
   row of the [host setup guide](../../README.md#rust-で動かす) to install
   missing dependencies. The [Linux setup script](../../scripts/setup_linux.sh)
   uses `sudo` for host packages and clears the Rust directory override for
   this checkout.
2. Go on to the [next step of that guide](../../README.md#2-broker-を入れる)
   in the same terminal. Its first line puts Cargo on the path. Run that line
   again in every new WSL terminal, because the script does not change your
   shell profile. `setup` checks the pinned toolchain and installs the broker
   for this checkout. `pkg` tests the package format. No guest image or
   firmware is needed.

```bash
python3 dev.py setup
python3 dev.py pkg
```

Use the [build and run guide](../ops/runbooks/build-and-run-runbook.md) to
prepare the external rootfs and check the local host budget before a development
cycle. The [contained boundary-policy check](../ops/runbooks/workflow-gates.md#contained-boundary-policy)
requires its specified macOS arm64 environment. A passing host test on WSL
covers only that local test.

## Native tool requirements

Skip this section if you only use WSL2. For the optional native host tools,
you will need the following.

- Windows 10/11 x64
- Windows PowerShell 5.1
- `winget`
- UAC permission for individual machine-package installations

The PowerShell bootstrap installs/configures optional native host tools:

- Git
- NASM
- LLVM / `lld-link`
- Visual Studio 2022 Build Tools with the C++ workload
- QEMU and OVMF
- `rustup`, the repository-pinned Rust toolchain, targets, and components

## Optional native Windows bootstrap

Review the [PowerShell setup script](../../scripts/setup_windows.ps1) before
running it from the repository root as a standard user. It requests UAC
for individual packages. If your system's script policy prevents execution,
follow the manual steps below.

- `-NoElevate` skips per-package UAC elevation.
- `-SkipVS` leaves Visual Studio Build Tools out of the installation.
- `-Force` installs missing packages without a prompt.

The script only performs bootstrap/install/configuration. It does not build,
test, clean, run QEMU, read `serial.log` as proof, or choose an acceptance
verdict.

## Manual bootstrap

If automated installation is unavailable, install the following packages with `winget`.

```powershell
winget install --exact --id Git.Git --source winget --scope machine
winget install --exact --id NASM.NASM --source winget --scope machine
winget install --exact --id LLVM.LLVM --source winget --scope machine
winget install --exact --id Microsoft.VisualStudio.2022.BuildTools --source winget --scope machine --override '--wait --quiet --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
winget install --exact --id SoftwareFreedomConservancy.QEMU --source winget --scope machine
winget install --exact --id Rustlang.Rustup --source winget --scope user
```

Open a new PowerShell at the repository root, remove any persisted directory
override for this checkout, and let `rustup` read `rust-toolchain.toml`.

```powershell
rustup override unset --path .
rustup toolchain install
cargo --version
qemu-system-x86_64 --version
```

If firmware discovery fails, use these paths for QEMU/edk2 firmware.

```text
ovmf/OVMF_CODE.fd
ovmf/OVMF_VARS.fd
```

## Troubleshooting

### A command is not visible after installation

Open a new terminal so it receives the updated user and machine `PATH`. If the
command is still unavailable, inspect those persistent `PATH` values. A child
PowerShell process cannot mutate the environment of its already-running parent.

### Visual Studio C++ tools are missing

Open Visual Studio Installer and add the “C++ Build Tools” workload, including
the x64/x86 compiler and Windows SDK. Then open a new terminal.

### OVMF is missing

Locate the QEMU/edk2 firmware installation and copy the code/variables files to
the canonical `ovmf/` names above. Firmware presence is a host prerequisite,
not a successful boot or release-proof claim.

### A contained command is blocked

Inside WSL this is the required fail-closed behavior while the Linux OS-backed
execution domain is unavailable or degraded. Do not change the execution class
or invoke QEMU directly. Inspect the typed broker rejection artifact.

On native Windows or Git Bash, the broker reports
`native_execution_platform_unsupported`. Return to the WSL terminal for project
commands.
