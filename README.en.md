# Kagiroi OS

[日本語](README.md) · [Status (Japanese)](STATUS.md) · [Contributing](CONTRIBUTING.md#your-first-contribution) · [Design documents (Japanese)](docs/README.md)

Kagiroi is an experimental operating system written in Rust. The goal is a kernel that only protects and isolates resources, while services and libraries outside the kernel decide how the screen, files, networking and Linux applications work. This kind of design is called an exokernel.

Kagiroi has not reached that goal. Today the kernel is about 330,000 lines long, tests and comments included, and still contains a USB input driver, signals, futexes, process creation and exit, namespaces and a default scheduling policy, among other things. [A table in the architecture document](docs/architecture/as-is/architecture.md#a162-いまカーネルにあるもの) (Japanese) lists what is there and which parts are to move out.

The desktop is called Dawn. It has nothing to do with Dawn, the WebGPU implementation.

![The Kagiroi desktop: a Files window with folders, photos and documents over a home screen with a clock and the sun setting over the sea, drawn in points of light, and a dock for opening applications below](docs/images/dawn-desktop.png)

The desktop opens on a home screen whose sky and sea change with the time of day. Open applications from the dock at the bottom, or start typing to search applications, files and settings.

Press `F4` on the desktop to see running services as a 3D city. This screenshot shows the Corridor of Memories (press `2`), rendered with GPU acceleration in QEMU.

![A golden paper crane flies past a red bridge and lantern-lit towers beneath a glowing blue sphere](docs/images/dawn-city.png)

Most of the documentation and source comments are in Japanese. Issues and pull requests in English are welcome.

## What works

Checked in December 2026 by booting the Arm64 build in QEMU, a program that runs virtual machines, on an Apple silicon Mac:

- Booting to the desktop
- Replacing a small test program with a new version while the OS keeps running, then switching back
- Saving a file and reading it back after a reboot
- Copying, moving and searching the files under `/home` in the Files window, and putting back what was thrown away
- Using QEMU's snapshots to put the virtual machine back to the moment before it boots, with the kernel loaded, and booting the OS again from there

Without booting the OS, you can try packaging and restoring a file, and a small demo that runs in the browser. On an Apple Silicon Mac, the desktop was also built as a [version that runs in the browser](web/dawn-wasm/README.md) (Japanese), and its display, input and saved notes were checked. Linux applications and updating parts of the OS without a reboot are still in progress.

## What does not work

- **Daily or production use.** Do not keep valuable data in Kagiroi or run untrusted programs on it. A default build trusts a signing key whose secret half is in this repository, so a valid signature does not tell you who made something ([SECURITY.md](SECURITY.md#security-policy-english)).
- **Booting on real hardware.** There is no record of it ever having been done.
- **The desktop on Linux or WSL.** Starting the desktop is only supported on macOS. On Linux, the OS image was built on Ubuntu 24.04 (Arm64), and the Arm64 build was booted there without a window. The desktop has not been tried on an Intel Mac.
- **Booting the x86_64 build.** The image builds on Linux, but this version has never been booted. It also has no way to run Linux applications.
- **Accepting TCP connections from other machines, IOMMU protection, and audio.** An IOMMU limits which memory a device can read and write.

[STATUS.md](STATUS.md) lists what was checked, when and how, along with what has not been checked yet. During 0.0.x the interface between the kernel and applications (ABI) and the disk formats may change without notice.

## First test

You need Python 3.11 or later and Git 2.28 or later. This step does not use Rust, QEMU or a virtual machine. Apple's Command Line Tools come with Python 3.9, so on macOS install a newer one with `brew install python` (Homebrew) or from [python.org](https://www.python.org/downloads/).

```sh
git clone https://github.com/converghub/Kagiroi.git
cd Kagiroi
python3 dev.py
```

This checks the product information, licenses, hashes of bundled files, and links in the documents. It passed if the last line says 「初回テストに合格しました」 ("the first test passed"). `dev.py` writes in Japanese and adds an English line when something fails. Lines that start with `kagiroi-broker:` are in English only.

A source from "Download ZIP" on GitHub has no Git history, so it cannot be used from `setup` on.

Here is what you can try next. [Install the tools](#1-install-the-tools) before you run `setup` or anything below it.

| Command | What it does | Time | Size of `out/` |
| --- | --- | --- | --- |
| `python3 dev.py` | First test | 1 s | none |
| `python3 dev.py setup` | Prepares this checkout for Rust builds | 40 s | 0.2 GB |
| `python3 dev.py example` | Adds a file, removes it, then restores it | 15 s | 0.5 GB |
| `python3 dev.py pkg` | All tests for the package format and tool | 20 s | 0.6 GB |
| `python3 dev.py web` | Unit tests for the web version of Dawn | 45 s | 0.9 GB |
| `python3 dev.py demo` | Serves a [small demo](web/wasm-web-demo/README.md) on `127.0.0.1:8080` (macOS, Linux) | 1.5 min | 4.8 GB |
| `python3 dev.py desktop` | Starts the [desktop](#trying-the-desktop) (macOS). Run it with `--prepare-only` first | 4.5 min | 17 GB |

Run `rustup target add wasm32-unknown-unknown` once before `web` or `demo`. `web` also needs Node.js 22.13 or later. The Node.js package in Ubuntu 24.04 is version 18, which is too old for `web`. The demo stays open until you press Ctrl+C. You can use the other commands meanwhile.

The times are a rough guide, measured in a fresh clone on an M4 Max Mac. Sizes are cumulative when the commands run in this order. The dependencies had already been downloaded, so allow extra time on a new machine. The sizes exclude the boot archive and Debian package cache in `dist/compat/`. The `out/` directory contains both build output and files saved on the desktop. Back up any files you need before deleting it. After deleting it, start again from `setup`.

## Building with Rust

### 1. Install the tools

If you already have Git, Python, Rustup and a C/C++ compiler, you only need to [install the pinned Rust version](#install-the-pinned-rust-version). Linux also needs pkg-config and the OpenSSL development files. Otherwise, read the script for your system before you run it.

| System | Preparation |
| --- | --- |
| macOS | Install the Command Line Tools (`xcode-select --install`) and Homebrew, then run `./scripts/setup_macos.sh --host-only`. |
| Linux | Run `./scripts/setup_linux.sh --host-only` as a regular user. It uses `sudo`. On Arch Linux it also upgrades the whole system. |
| Windows | Set up Linux with the [WSL guide](docs/howto/windows_setup.md#canonical-wsl-project-entrypoint), then follow the Linux steps. |

Both scripts remove any `rustup override` set for this folder and install the [pinned Rust toolchain](rust-toolchain.toml). If the steps fail for you, please [open an issue](https://github.com/converghub/Kagiroi/issues).

The Linux steps were tried from the preparation to `demo` on a new installation of Ubuntu 24.04 (an Arm64 virtual machine with 6 cores and 12 GB of memory). `web` was not tried. These are the times and sizes, with downloads included.

| Step | Time | Download | Disk space used |
| --- | --- | --- | --- |
| `./scripts/setup_linux.sh --host-only` | 40 s | 0.3 GB | 1.7 GB |
| `setup` | 30 s | 0.04 GB | 0.3 GB |
| `example` and `pkg` | 20 s | 0.01 GB | 0.5 GB |
| Adding Wasm support, then `demo` | 1.5 min | 0.05 GB | 4.6 GB |

The steps have not been tried from start to finish on other distributions, x86_64 Linux or WSL.

#### Install the pinned Rust version

If you do not use the scripts above, this line installs the Rust version that Kagiroi uses and the parts it needs.

```sh
rustup toolchain install nightly-2026-02-04 --profile minimal --component rustfmt,clippy,rust-src,llvm-tools-preview --target x86_64-unknown-none,x86_64-unknown-linux-gnu,aarch64-unknown-none
```

### 2. Install the broker

The broker starts Cargo and QEMU and records which sources and settings were used. It is installed inside this folder only. The first run needs a network connection.

```sh
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
python3 dev.py setup
```

The first line makes Cargo and Rustup available. Run it again in every new terminal.

If you see an error that starts with `broker_entry_` after updating the source, run `setup` again. `broker_entry_install_inputs_dirty` means that one of the [files the broker is built from](xtask/support/broker-entry.v1.json) has uncommitted changes. Commit them and try again.

While a `cargo` started without the broker, or rust-analyzer in your editor, is building the same source, the broker stops before it starts or waits for it to finish.

### 3. Restore a file

```sh
python3 dev.py example
```

This packages [greeting.txt](tools/kagiroi_pkg_tool/examples/greeting.txt), adds it to a temporary store, removes it, and goes back to the earlier generation. It passes if the restored file matches the original. The [package tool guide (Japanese)](tools/kagiroi_pkg_tool/README.md) goes through the same steps one at a time.

## Trying the desktop

This works on macOS only, and has only been checked on Apple silicon. Neither the source folder nor any of its parent folders may have a space in its name. The same applies to `demo`. Run `./scripts/setup_macos.sh` without `--host-only` first to install QEMU and its firmware, then run `python3 dev.py setup`.

```sh
python3 dev.py desktop --prepare-only
python3 dev.py desktop
```

The first command downloads about 0.1 GB of Debian packages and builds a boot archive of about 0.3 GB. The second builds the OS and starts it in a QEMU window. The first time, the window opens after about 4.5 minutes on an M4 Max, and `out/` grows to about 17 GB. The virtual machine uses about 2 GB of the Mac's memory. Files you save are kept in `out/desktop/disk.img`.

The first time it starts, a short guide asks where you are, which keyboard you have and how the desktop should look. The clock shows the time of the place you choose. You can change all of this later in Settings (設定) in the dock.

The desktop closes by itself 4 hours after you start the command, build time included. To use it longer, give the time in seconds, for example `python3 dev.py desktop --timeout-secs 28800`.

- To change the screen size or renderer, see [display and input](docs/ops/runbooks/qemu-input-runbook.md#デスクトップを人が使う起動) (Japanese).
- To open Dawn in a browser, see the [web version](web/dawn-wasm/README.md#ビルドとローカル起動) (Japanese). It needs more tools.
- On Linux, the OS image was built on Ubuntu 24.04 (Arm64), and the Arm64 build was booted there without a window. See [building on Linux](docs/ops/runbooks/build-and-run-runbook.md#build-on-linux).

## Finding your way around the source

| Folder | Contents |
| --- | --- |
| [boot](boot/src/main.rs), [kernel](kernel/src/main.rs), [abi](abi/src/lib.rs) | Boot loader, kernel, and the interface between the kernel and applications |
| [libraryOS](libraryOS/README.md) | Services for the screen, storage and networking, and the libraries that run Linux applications |
| [apps](apps/), [web](web/) | Applications that run on the OS, and the browser versions |
| [crates](crates/), [tools](tools/) | Shared libraries, and tools such as the package tool and the broker |
| [xtask](xtask/), [scripts](scripts/), [gen](gen/) | Build and check commands, scripts, and settings generated from `kxps.toml` |
| [tests](tests/), [kagiroi_test](kagiroi_test/) | Test data and a helper for kernel tests |
| [docs](docs/README.md) | Design notes, specifications, and guides to development and testing |

To follow the boot process, read the [boot loader](boot/src/main.rs), the [kernel](kernel/src/main.rs) and [OrchestratorOS](libraryOS/orchestratoros/src/main.rs), in that order. The overall design is described in the [architecture document](docs/architecture/as-is/architecture.md), and terms used in the code are explained in the [glossary](docs/reference/glossary.md) (both in Japanese). `AGENTS.md` contains rules for AI agents. If you are a person, read [CONTRIBUTING.md](CONTRIBUTING.md#your-first-contribution) instead.

## Starting from a source archive

Skip this if you cloned the repository. If someone gave you `kagiroi-source.tar.gz`, compare its SHA-256 with the value they published, then extract it into a new folder.

```sh
shasum -a 256 kagiroi-source.tar.gz  # sha256sum also works on Linux
mkdir kagiroi-work &&
  tar -xzf kagiroi-source.tar.gz -C kagiroi-work &&
  cd kagiroi-work/kagiroi &&
  python3 -I -S -B scripts/public_source/checkout.py --init-git
```

The last command checks that every file is present and unchanged, then makes a first commit that holds only the extracted source. It stops if it finds a `.git` folder or extra files. Leave out `--init-git` to check without creating a repository. Then stay in the folder and run `python3 dev.py` to start the [first test](#first-test).

## Where Kagiroi is heading

The goal is an OS that supports people's life and work, builds up its experience as memories and skills, and helps improve itself. The person using it decides which memories are kept, and can review, correct and delete them later. This is a goal and does not exist yet. The reasoning and the path are in the [roadmap](docs/plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md) (Japanese).

## Contact

- Bugs, questions and ideas: [Issues](https://github.com/converghub/Kagiroi/issues), in English or Japanese. See [SUPPORT.md](SUPPORT.md).
- Vulnerabilities: please do not open a public issue. Use [private reporting](SECURITY.md#security-policy-english).
- Changes: read [Your first contribution](CONTRIBUTING.md#your-first-contribution) first.

## License and names

Kagiroi is licensed under the [Apache License 2.0](LICENSE) (`Apache-2.0`). Fonts, dictionaries and other third-party material have their own terms, listed in [THIRD_PARTY.md](THIRD_PARTY.md) (Japanese).

The Apache License does not grant permission to use the Kagiroi name or logo (section 6). If you distribute a modified version, please give it a different name. Other product names belong to their owners. They are used here only to describe compatibility and connections, and do not imply any affiliation or endorsement.
