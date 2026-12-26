//! Classification of implemented authority-free host command lanes.
//! External compile inputs, development, docgen, prebuilt and C1
//! producers have their own closed contracts. Guest/class admission stays in
//! pre-exec; the authority-free deferred policy set is empty.

use crate::command::{self, CargoFacts};
use crate::identity::Consumer;
use std::path::Path;

fn arg(command: &[Vec<u8>], index: usize) -> &[u8] {
    command.get(index).map(Vec::as_slice).unwrap_or(b"")
}

fn xtask_command_may_build_kernel(item: &[u8]) -> bool {
    matches!(
        item,
        b"build-kernel"
            | b"build-all"
            | b"test"
            | b"clippy"
            | b"dev"
            | b"run"
            | b"soak"
            | b"storage-persist"
            | b"wasm-policy"
            | b"wasm-web-demo"
    )
}

/// The fixed browser preview builds only wasm_policy_sched, into a folder that
/// `python3 dev.py demo` serves after the run, or into the usual one. All other
/// wasm-web-demo invocations still bind the rootfs, including --shadow.
fn browser_preview(command: &[Vec<u8>]) -> bool {
    let build = b"cargo run --locked --package xtask -- wasm-web-demo --release";
    let mut words = command.iter().map(Vec::as_slice);
    build
        .split(|byte| *byte == b' ')
        .all(|word| words.next() == Some(word))
        && match (words.next(), words.next(), words.next()) {
            (None, ..) => true,
            (Some(b"--serve"), None, _) => true,
            (Some(b"--out-dir"), Some(folder), None) => !folder.starts_with(b"-"),
            _ => false,
        }
}

fn autogenesis_may_build_kernel(first: &[u8], second: &[u8]) -> bool {
    first == b"dev-loop" || (first == b"target" && second == b"start")
}

fn manifest_selects_kernel(repo_root: &Path, candidate: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let candidate = Path::new(std::ffi::OsStr::from_bytes(candidate));
    let path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        repo_root.join(candidate)
    };
    // `os.path.realpath` resolves a missing tail lexically; a missing
    // manifest can never equal the existing kernel manifest.
    std::fs::canonicalize(path)
        .is_ok_and(|resolved| resolved == repo_root.join("kernel/Cargo.toml"))
}

/// Both fixed planners own nested host/Cargo workers within their original
/// shared root budget. Only the development sample uses the small controller.
/// Keep the kernel input bound for direct xtask invocations of the same stage.
pub(crate) fn staged_gate_planner(argv: &[Vec<u8>]) -> bool {
    let words: Vec<&[u8]> = argv.iter().map(Vec::as_slice).collect();
    let [b"cargo", b"run", b"--package", tool @ ..] = words.as_slice() else {
        return false;
    };
    let (controller, arguments) = match tool {
        [b"kagiroi_dev_controller", b"--", b"gate-plan", args @ ..] => (true, args),
        [b"xtask", b"--", b"autogenesis", b"gate-plan", args @ ..] => (false, args),
        _ => return false,
    };
    let [
        b"--base",
        base,
        b"--artifact-dir",
        dir,
        b"--verification-stage",
        stage,
        b"--run-invalidated",
        tail @ ..,
    ] = arguments
    else {
        return false;
    };
    (!controller || *stage == b"development")
        && matches!(base.len(), 40 | 64)
        && base.iter().all(u8::is_ascii_hexdigit)
        && dir
            .strip_prefix(b"out/review/verification-stages/")
            .is_some_and(|s| s.len() == 32 && s.iter().all(u8::is_ascii_hexdigit))
        && ((matches!(*stage, b"development" | b"merge") && tail.is_empty())
            || (*stage == b"exhaustive" && tail == [b"--full".as_slice()]))
}

/// K0 receives the current immutable rootfs. Subsequent generations read
/// only their already verified parent's image. Neither form accepts a path
/// to an alternative compiler input.
fn guest_build_volume_consumes_rootfs(command: &[Vec<u8>]) -> bool {
    let [exe, arch_flag, arch, subcommand, tail @ ..] = command else {
        return false;
    };
    if exe != b"out/cargo/debug/xtask"
        || arch_flag != b"--arch"
        || arch != b"aarch64"
        || subcommand != b"guest-build-volume"
    {
        return false;
    }
    let source = |value: &[u8]| {
        matches!(
            value,
            b"original"
                | b"one-process"
                | b"two-processes"
                | b"edit-one-process"
                | b"edit-service"
                | b"evolve-updater"
                | b"evolve-features"
                | b"evolve-packer"
                | b"swap-supervisor"
        )
    };
    match tail {
        [flag, path] => flag == b"--artifact-dir" && !path.is_empty(),
        [diag_flag, dir_flag, path] if diag_flag == b"--codegen-only" => {
            dir_flag == b"--artifact-dir" && !path.is_empty()
        }
        [dir_flag, path, diag_flag] => {
            dir_flag == b"--artifact-dir" && !path.is_empty() && diag_flag == b"--codegen-only"
        }
        [source_flag, value, dir_flag, path] if source_flag == b"--source" => {
            source(value) && dir_flag == b"--artifact-dir" && !path.is_empty()
        }
        [dir_flag, path, source_flag, value] => {
            dir_flag == b"--artifact-dir"
                && !path.is_empty()
                && source_flag == b"--source"
                && source(value)
        }
        _ => false,
    }
}

/// External compile input detection (`detect_external_compile_input_consumer`).
pub struct ExternalDetection {
    pub consumer: Consumer,
}

pub fn detect_external(
    repo_root: &Path,
    command: &[Vec<u8>],
    cargo: &CargoFacts,
) -> ExternalDetection {
    let plain = |consumer| ExternalDetection { consumer };
    if browser_preview(command) {
        return plain(Consumer::NotApplicable);
    }
    // This owner dispatches the same kernel Cargo gates as the Cargo-launched
    // development cycle. Its sealed executable is admitted separately.
    if crate::devcycle::clean_live_owner(command) || staged_gate_planner(command) {
        return plain(Consumer::XtaskKernelBuild);
    }
    if guest_build_volume_consumes_rootfs(command) {
        return plain(Consumer::XtaskKernelBuild);
    }
    // The no-build capture consumes the same immutable rootfs as build-all,
    // but must start outside Cargo's dynamic-loader environment.
    if arg(command, 0) == b"out/cargo/debug/xtask"
        && arg(command, 1) == b"--arch"
        && arg(command, 2) == b"aarch64"
        && arg(command, 3) == b"storage-persist"
        && command[4..]
            .windows(2)
            .any(|pair| pair[0] == b"--scenario" && pair[1] == b"build-workspace")
        && command[4..].iter().any(|arg| arg == b"--no-build")
    {
        return plain(Consumer::XtaskKernelBuild);
    }
    let normalized = &cargo.normalized;
    if normalized.is_empty() || command::basename(&normalized[0]) != b"cargo" {
        return plain(Consumer::NotApplicable);
    }
    let mut kernel_package = false;
    let mut xtask_package = false;
    let mut workspace = false;
    let mut explicit = false;
    let mut verb: Option<&[u8]> = None;
    let mut runtime_index: Option<usize> = None;
    let mut index = 1;
    while index < normalized.len() {
        let item = normalized[index].as_slice();
        let next = normalized.get(index + 1).map(Vec::as_slice).unwrap_or(b"");
        match item {
            b"--" => {
                runtime_index = Some(index + 1);
                break;
            }
            _ if item.starts_with(b"+") => {}
            b"--workspace" | b"--all" => {
                workspace = true;
                explicit = true;
            }
            b"run" => {
                verb.get_or_insert(b"run");
            }
            b"xt" => {
                verb.get_or_insert(b"xt");
                xtask_package = true;
                runtime_index = Some(index + 1);
                break;
            }
            b"--package" | b"-p" => {
                explicit = true;
                if next == b"kagiroi_kernel" || next.starts_with(b"kagiroi_kernel@") {
                    kernel_package = true;
                } else if next == b"xtask" || next.starts_with(b"xtask@") {
                    xtask_package = true;
                }
                index += 1;
            }
            _ if [&b"--package="[..], b"-p", b"-p="].iter().any(|prefix| {
                item.strip_prefix(*prefix).is_some_and(|rest| {
                    rest == b"kagiroi_kernel" || rest.starts_with(b"kagiroi_kernel@")
                })
            }) =>
            {
                explicit = true;
                kernel_package = true;
            }
            _ if [&b"--package="[..], b"-p", b"-p="].iter().any(|prefix| {
                item.strip_prefix(*prefix)
                    .is_some_and(|rest| rest == b"xtask" || rest.starts_with(b"xtask@"))
            }) =>
            {
                explicit = true;
                xtask_package = true;
            }
            _ if item.starts_with(b"--package=") || (item.starts_with(b"-p") && item.len() > 2) => {
                explicit = true;
            }
            b"--manifest-path" => {
                explicit = true;
                if manifest_selects_kernel(repo_root, next) {
                    kernel_package = true;
                }
                index += 1;
            }
            _ if item.starts_with(b"--manifest-path=") => {
                explicit = true;
                if manifest_selects_kernel(repo_root, &item[b"--manifest-path=".len()..]) {
                    kernel_package = true;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if cargo.compile_action && (kernel_package || workspace || !explicit) {
        return plain(Consumer::DirectKernelCargo);
    }
    if xtask_package
        && matches!(verb, Some(b"run") | Some(b"xt"))
        && let Some(mut runtime) = runtime_index
    {
        while runtime < normalized.len() {
            let item = normalized[runtime].as_slice();
            let next = normalized
                .get(runtime + 1)
                .map(Vec::as_slice)
                .unwrap_or(b"");
            if xtask_command_may_build_kernel(item)
                || (item == b"dawn-virgl-shared" && next == b"build")
            {
                return plain(Consumer::XtaskKernelBuild);
            }
            if item == b"autogenesis"
                && autogenesis_may_build_kernel(
                    next,
                    normalized
                        .get(runtime + 2)
                        .map(Vec::as_slice)
                        .unwrap_or(b""),
                )
            {
                return plain(Consumer::XtaskKernelBuild);
            }
            runtime += 1;
        }
    }
    plain(Consumer::NotApplicable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    fn argv(items: &[&str]) -> Vec<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    fn consumer(items: &[&str]) -> Consumer {
        let loaded = checkout_policy();
        let command = argv(items);
        let facts = command::cargo_facts(&loaded.policy, &command, &Vec::new());
        detect_external(Path::new("/nonexistent"), &command, &facts).consumer
    }

    #[test]
    fn browser_preview_has_no_kernel_input_but_shadow_and_unknown_options_do() {
        let build = [
            "cargo",
            "run",
            "--locked",
            "--package",
            "xtask",
            "--",
            "wasm-web-demo",
            "--release",
        ];
        for rest in [&[][..], &["--serve"], &["--out-dir", "out/dev/demo-1/site"]] {
            let preview = [&build[..], rest].concat();
            assert_eq!(consumer(&preview), Consumer::NotApplicable, "{rest:?}");
            for arg in ["--shadow", "--shadow=true", "--unknown"] {
                for position in 7..=preview.len() {
                    let mut args = preview.clone();
                    args.insert(position, arg);
                    assert_eq!(consumer(&args), Consumer::XtaskKernelBuild, "{args:?}");
                }
            }
        }
        for rest in [
            &["--out-dir"][..],
            &["--out-dir", "--serve"],
            &["--serve", "--serve"],
        ] {
            let args = [&build[..], rest].concat();
            assert_eq!(consumer(&args), Consumer::XtaskKernelBuild, "{rest:?}");
        }
        for other in ["wasm-policy", "build-kernel", "build-all"] {
            let mut args = build;
            args[6] = other;
            assert_eq!(consumer(&args), Consumer::XtaskKernelBuild);
        }
    }

    #[test]
    fn prebuilt_build_volume_capture_binds_its_plain_rootfs() {
        assert_eq!(
            consumer(&[
                "out/cargo/debug/xtask",
                "--arch",
                "aarch64",
                "guest-build-volume",
                "--artifact-dir",
                "out/review/attempt"
            ]),
            Consumer::XtaskKernelBuild
        );
        let mut diagnostic = [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            "guest-build-volume",
            "--codegen-only",
            "--artifact-dir",
            "out/review/codegen",
        ];
        assert_eq!(consumer(&diagnostic), Consumer::XtaskKernelBuild);
        diagnostic[4] = "--arbitrary-input";
        assert_eq!(consumer(&diagnostic), Consumer::NotApplicable);
        let mut owner = [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            "storage-persist",
            "--no-build",
            "--scenario",
            "build-workspace",
        ];
        assert_eq!(consumer(&owner), Consumer::XtaskKernelBuild);
        owner[6] = "readback";
        assert_eq!(consumer(&owner), Consumer::NotApplicable);
        owner[6] = "build-workspace";
        owner[4] = "--release";
        assert_eq!(consumer(&owner), Consumer::NotApplicable);
    }

    #[test]
    fn only_the_initial_fixed_source_build_reads_the_checkout_rootfs() {
        let prefix = [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            "guest-build-volume",
        ];
        for case in [
            "original",
            "one-process",
            "two-processes",
            "edit-one-process",
            "edit-service",
            "evolve-updater",
            "evolve-features",
            "evolve-packer",
            "swap-supervisor",
        ] {
            for options in [
                ["--source", case, "--artifact-dir", "/trial"],
                ["--artifact-dir", "/trial", "--source", case],
            ] {
                assert_eq!(
                    consumer(&[prefix, options].concat()),
                    Consumer::XtaskKernelBuild
                );
            }
        }
        for bad in [
            ["--source", "/other/input", "--artifact-dir", "/trial"],
            ["--source", "edit-service-x", "--artifact-dir", "/trial"],
            ["--source", "edit-one-processx", "--artifact-dir", "/trial"],
            ["--source", "evolve-updater-x", "--artifact-dir", "/trial"],
            ["--source", "evolve-updater", "--kernel", "/other/input"],
            ["--source", "evolve-features-x", "--artifact-dir", "/trial"],
            ["--source", "evolve-features", "--kernel", "/other/input"],
            ["--source", "replay-features", "--artifact-dir", "/trial"],
            ["--source", "extend-recovery", "--artifact-dir", "/trial"],
            ["--source", "evolve-packer-x", "--artifact-dir", "/trial"],
            ["--source", "evolve-packer", "--kernel", "/other/input"],
            ["--source", "replay-packer", "--artifact-dir", "/trial"],
            ["--source", "swap-supervisor", "--kernel", "/other/input"],
            ["--source", "one-process", "--artifact-dir", ""],
            ["--source", "original", "--kernel", "/other/input"],
        ] {
            assert_eq!(consumer(&[prefix, bad].concat()), Consumer::NotApplicable);
        }
        for case in [
            "original",
            "edit-one-process",
            "edit-service",
            "evolve-updater",
            "evolve-features",
            "replay-features",
            "evolve-packer",
            "replay-packer",
            "swap-supervisor",
        ] {
            let options = [
                "--source",
                case,
                "--artifact-dir",
                "/trial",
                "--codegen-only",
            ];
            let mut mixed = prefix.to_vec();
            mixed.extend(options);
            assert_eq!(consumer(&mixed), Consumer::NotApplicable);
        }
        for case in [
            "one-process",
            "edit-one-process",
            "edit-service",
            "evolve-updater",
            "evolve-features",
            "replay-features",
            "evolve-packer",
            "replay-packer",
            "swap-supervisor",
        ] {
            assert_eq!(
                consumer(&[
                    "out/cargo/debug/xtask",
                    "--arch",
                    "aarch64",
                    "guest-image-rebuild",
                    "--source",
                    case,
                    "--artifact-dir",
                    "/trial"
                ]),
                Consumer::NotApplicable
            );
        }
    }

    #[test]
    fn clean_prebuilt_cycle_binds_the_plain_rootfs_for_kernel_gates() {
        let owner = [
            crate::prebuilt::Profile::XtaskController.binary(),
            "dev",
            "--changed",
            "--base",
            "0123456789abcdef0123456789abcdef01234567",
            "--ensure-target",
        ];
        let command = argv(&owner);
        let facts = command::cargo_facts(&checkout_policy().policy, &command, &Vec::new());
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let selected = detect_external(root, &command, &facts);
        assert_eq!(
            selected.consumer,
            consumer(&["cargo", "xt", "dev", "--changed"])
        );
        assert_eq!(selected.consumer, Consumer::XtaskKernelBuild);

        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let contract =
            std::fs::read(checkout.join("xtask/support/execution-input-contract-v1.json")).unwrap();
        let contract = serde_json::from_slice(&contract).unwrap();
        let project =
            || crate::identity::external_projection(&contract, root, selected.consumer).unwrap();
        assert_eq!(
            project()["blocking_reason"],
            "external_compile_input_missing"
        );
        let rootfs = root.join("dist/compat/rootfs.cpio");
        std::fs::create_dir_all(rootfs.parent().unwrap()).unwrap();
        std::fs::write(&rootfs, b"rootfs contents").unwrap();
        let observed = project();
        assert_eq!(observed["valid"], true);
        assert_eq!(
            observed["contract_entry"]["path"],
            "dist/compat/rootfs.cpio"
        );
        assert_eq!(
            observed["sha256"],
            crate::fsio::sha256_label(b"rootfs contents")
        );
        assert!(crate::identity::external_still_matches(&observed, root));
        std::fs::write(rootfs, b"changed").unwrap();
        assert!(!crate::identity::external_still_matches(&observed, root));

        for (index, replacement) in [
            (0, "/foreign/out/cargo/controller/xtask"),
            (0, "out/cargo/debug/xtask"),
            (4, "HEAD"),
            (5, "--feedback-only"),
        ] {
            let mut other = owner;
            other[index] = replacement;
            assert_eq!(consumer(&other), Consumer::NotApplicable);
        }
        assert_eq!(
            consumer(&[
                "out/cargo/debug/xtask",
                "dev",
                "--changed",
                "--isolated-candidate-execution",
                "seatbelt-cargo"
            ]),
            Consumer::NotApplicable
        );
    }

    #[test]
    fn staged_planners_bind_the_kernel_input_and_delegate_only_their_exact_command() {
        let mut command = vec![
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "autogenesis",
            "gate-plan",
            "--base",
            "0123456789012345678901234567890123456789",
            "--artifact-dir",
            "out/review/verification-stages/01234567890123456789012345678901",
            "--verification-stage",
            "development",
            "--run-invalidated",
        ];
        assert_eq!(consumer(&command), Consumer::XtaskKernelBuild);
        let mut development = command.clone();
        development[3] = "kagiroi_dev_controller";
        development.remove(5);
        assert_eq!(consumer(&development), Consumer::XtaskKernelBuild);
        for (index, invalid) in [
            (3, "xtask"),
            (5, "dev"),
            (7, "HEAD"),
            (9, "out/other"),
            (11, "merge"),
            (12, "--strict"),
        ] {
            let mut other = development.clone();
            other[index] = invalid;
            assert_eq!(consumer(&other), Consumer::NotApplicable);
        }
        development.extend(["--mac-vz-diagnostic-matrix", "macos-27.2.1-sdk-27.2"]);
        assert_eq!(consumer(&development), Consumer::NotApplicable);
        command[12] = "merge";
        assert_eq!(consumer(&command), Consumer::XtaskKernelBuild);
        let mut retired = command.clone();
        retired.extend(["--mac-vz-diagnostic-matrix", "macos-27.2.1-sdk-27.2"]);
        assert_eq!(consumer(&retired), Consumer::NotApplicable);

        command[12] = "exhaustive";
        assert_eq!(consumer(&command), Consumer::NotApplicable);
        command.push("--full");
        assert_eq!(consumer(&command), Consumer::XtaskKernelBuild);
        command[12] = "merge";
        assert_eq!(consumer(&command), Consumer::NotApplicable);
        command[12] = "exhaustive";
        command.push("--strict");
        assert_eq!(consumer(&command), Consumer::NotApplicable);
    }

    #[test]
    fn kernel_compile_consumers_follow_bash() {
        assert_eq!(consumer(&["cargo", "build"]), Consumer::DirectKernelCargo);
        assert_eq!(
            consumer(&["cargo", "check", "--workspace"]),
            Consumer::DirectKernelCargo
        );
        assert_eq!(
            consumer(&["cargo", "check", "-p", "kagiroi_broker", "--all-targets"]),
            Consumer::NotApplicable
        );
        assert_eq!(
            consumer(&["cargo", "test", "-pkagiroi_kernel"]),
            Consumer::DirectKernelCargo
        );
        assert_eq!(
            consumer(&["cargo", "fmt", "--check"]),
            Consumer::NotApplicable
        );
        assert_eq!(
            consumer(&[
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "check",
                "doc-lint"
            ]),
            Consumer::NotApplicable
        );
        assert_eq!(
            consumer(&["cargo", "run", "--package", "xtask", "--", "build-kernel"]),
            Consumer::XtaskKernelBuild
        );
        assert_eq!(
            consumer(&["cargo", "xt", "autogenesis", "target", "start"]),
            Consumer::XtaskKernelBuild
        );
        assert_eq!(
            consumer(&[
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "autogenesis",
                "target",
                "start",
                "--profile",
                "qemu-aarch64-virt"
            ]),
            Consumer::XtaskKernelBuild
        );
        assert_eq!(
            consumer(&["cargo", "xt", "autogenesis", "target", "status"]),
            Consumer::NotApplicable
        );
        assert_eq!(
            consumer(&["cargo", "metadata", "--format-version", "1"]),
            Consumer::NotApplicable
        );
    }
}
