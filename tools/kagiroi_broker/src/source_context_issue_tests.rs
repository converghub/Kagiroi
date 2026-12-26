use super::*;
use autogenesis_core::source_context::ErrorCode;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

/// Tests that attach hold 196/197 of this process while their command
/// lives (a second holder is refused by design).
static LAUNCHES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn launches() -> std::sync::MutexGuard<'static, ()> {
    LAUNCHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn words(text: &str) -> Vec<Vec<u8>> {
    text.split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect()
}

/// A scratch directory with a controller checkout `checkout` (the shape the
/// context checks: a workspace manifest, xtask's manifest, `.git`), a
/// foreign repository `foreign` and a private directory `private`.
struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    checkout: PathBuf,
    foreign: PathBuf,
    private: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix("kagiroi-source-context-issue.")
        .tempdir_in("/tmp")
        .unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    let checkout = base.join("checkout");
    fs::create_dir_all(checkout.join("xtask")).unwrap();
    fs::create_dir_all(checkout.join(".git")).unwrap();
    fs::write(checkout.join("Cargo.toml"), "[workspace]\n").unwrap();
    fs::write(
        checkout.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\n",
    )
    .unwrap();
    for tool in [
        "out/cargo/debug/xtask",
        "out/cargo/controller/kagiroi-dev-controller",
    ] {
        fs::create_dir_all(checkout.join(tool).parent().unwrap()).unwrap();
        fs::write(checkout.join(tool), b"#!/bin/sh\n").unwrap();
        fs::set_permissions(checkout.join(tool), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::create_dir_all(checkout.join(".cargo")).unwrap();
    fs::write(
        checkout.join(".cargo/config.toml"),
        "[alias]\nxt = \"run --package xtask --\"\n",
    )
    .unwrap();
    fs::create_dir_all(base.join("cargo-home")).unwrap();
    let foreign = base.join("foreign");
    fs::create_dir_all(foreign.join(".git")).unwrap();
    fs::write(foreign.join("Cargo.toml"), "[package]\nname = \"xtask\"\n").unwrap();
    let private = base.join("private");
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    Fixture {
        _dir: dir,
        base,
        checkout,
        foreign,
        private,
    }
}

const GENERATION: &str = "6666666666666666666666666666666666666666666666666666666666666666";
const ACTION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NONCE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn facts<'a>(fixture: &'a Fixture, runner: &'a Path) -> Facts<'a> {
    Facts {
        repo_root: &fixture.checkout,
        source_generation: GENERATION,
        action: ACTION,
        owner_nonce: NONCE,
        private_dir: &fixture.private,
        runner,
    }
}

/// The child environment of the fixture flight: an empty Cargo home.
fn cargo_env(fixture: &Fixture) -> Env {
    vec![(
        b"CARGO_HOME".to_vec(),
        fixture
            .base
            .join("cargo-home")
            .as_os_str()
            .as_bytes()
            .to_vec(),
    )]
}

/// #239 K3-2b (decision 1a): only the prebuilt xtask or controller and a
/// `cargo run` of either get a context; `cargo test` (and every other cargo
/// verb) gets no runner, and a foreign repository gets nothing.
#[test]
fn only_prebuilt_tools_and_cargo_run_of_them_get_a_context() {
    let fixture = fixture();
    let checkout = &fixture.checkout;
    let host = host_triple().unwrap();
    let host_target = format!("cargo run --target {host} --package xtask -- dev");
    for (command, expected) in [
        (
            "out/cargo/debug/xtask dev --changed",
            Some(Shape::Prebuilt(checkout.join("out/cargo/debug/xtask"))),
        ),
        (
            "out/cargo/controller/kagiroi-dev-controller context",
            Some(Shape::Prebuilt(
                checkout.join("out/cargo/controller/kagiroi-dev-controller"),
            )),
        ),
        (
            "cargo run --package xtask -- dev --changed",
            Some(Shape::CargoRun { alias: false }),
        ),
        (
            "cargo run -p xtask -- autogenesis workspace-context",
            Some(Shape::CargoRun { alias: false }),
        ),
        (
            "cargo xt dev --changed",
            Some(Shape::CargoRun { alias: true }),
        ),
        (
            "cargo run --package kagiroi_dev_controller -- context",
            Some(Shape::CargoRun { alias: false }),
        ),
        (&host_target, Some(Shape::CargoRun { alias: false })),
        ("cargo test -p xtask", None),
        ("cargo test --package xtask --bin xtask", None),
        ("cargo test", None),
        ("cargo build -p xtask --bin xtask", None),
        ("cargo run -p kagiroi_broker -- --help", None),
        ("cargo run -p xtask", None),
        ("/bin/sh script.sh", None),
    ] {
        assert_eq!(shape(checkout, &words(command)), Ok(expected), "{command}");
    }
    let absolute = format!("{}/out/cargo/debug/xtask dev", checkout.display());
    assert_eq!(
        shape(checkout, &words(&absolute)),
        Ok(Some(Shape::Prebuilt(
            checkout.join("out/cargo/debug/xtask")
        )))
    );
    for command in [
        "out/cargo/debug/xtask dev",
        "cargo run --package xtask -- dev",
        "cargo run --manifest-path /elsewhere/Cargo.toml --package xtask -- dev",
    ] {
        assert_eq!(
            shape(&fixture.foreign, &words(command)),
            Ok(None),
            "{command}"
        );
    }
    assert_eq!(
        shape(checkout, &words("cargo run --package"))
            .unwrap_err()
            .code,
        "source_context_launch_shape_invalid"
    );
}

/// A prebuilt-shaped command whose executable is not
/// the checkout's own file (another directory ending in the same path, a
/// link out of the checkout, a missing file) is refused, not issued.
#[test]
fn a_prebuilt_outside_the_checkout_is_refused() {
    let fixture = fixture();
    let checkout = &fixture.checkout;
    let elsewhere = fixture.base.join("elsewhere/out/cargo/debug/xtask");
    fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    fs::write(&elsewhere, b"#!/bin/sh\n").unwrap();
    let refused = |command: String| shape(checkout, &words(&command)).unwrap_err().code;
    assert_eq!(
        refused(format!("{} dev", elsewhere.display())),
        "source_context_prebuilt_outside_checkout"
    );
    // The checkout's own path, but a link to the file elsewhere.
    let own = checkout.join("out/cargo/debug/xtask");
    fs::remove_file(&own).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &own).unwrap();
    assert_eq!(
        refused("out/cargo/debug/xtask dev".into()),
        "source_context_prebuilt_outside_checkout"
    );
    fs::remove_file(&own).unwrap();
    assert_eq!(
        refused("out/cargo/debug/xtask dev".into()),
        "source_context_prebuilt_outside_checkout"
    );
}

/// A cargo run with a manifest path, or for a
/// target other than the host's (argument, `CARGO_BUILD_TARGET`, config
/// `build.target`), or a `cargo xt` whose alias is not the checkout's, is
/// refused before the child.
#[test]
fn a_cargo_run_not_bound_to_the_checkout_and_host_is_refused() {
    let fixture = fixture();
    let checkout = &fixture.checkout;
    let refused = |command: &str| shape(checkout, &words(command)).unwrap_err().code;
    for command in [
        "cargo run --manifest-path /elsewhere/Cargo.toml --package xtask -- dev",
        "cargo run --manifest-path=/elsewhere/Cargo.toml --package xtask -- dev",
    ] {
        assert_eq!(
            refused(command),
            "source_context_cargo_manifest_path_forbidden",
            "{command}"
        );
    }
    for command in [
        "cargo run --target x86_64-unknown-linux-gnu --package xtask -- dev",
        "cargo run --target=x86_64-unknown-linux-gnu --package xtask -- dev",
    ] {
        assert_eq!(
            refused(command),
            "source_context_cargo_target_not_host",
            "{command}"
        );
    }
    let runner = Path::new("/opt/broker/kagiroi-broker");
    let issued = |shape: Shape, env: &Env| issue(&shape, &facts(&fixture, runner), env);
    let run = Shape::CargoRun { alias: false };
    let xt = Shape::CargoRun { alias: true };
    let mut env = cargo_env(&fixture);
    assert!(issued(run.clone(), &env).is_ok());
    assert!(issued(xt.clone(), &env).is_ok());
    env.push((
        b"CARGO_BUILD_TARGET".to_vec(),
        b"x86_64-unknown-linux-gnu".to_vec(),
    ));
    assert_eq!(
        issued(run.clone(), &env).unwrap_err().code,
        "source_context_cargo_target_not_host"
    );
    let mut env = cargo_env(&fixture);
    env.push((
        b"CARGO_ALIAS_XT".to_vec(),
        b"run --package other --".to_vec(),
    ));
    assert_eq!(
        issued(xt.clone(), &env).unwrap_err().code,
        "source_context_cargo_alias_changed"
    );
    let env = cargo_env(&fixture);
    let config = checkout.join(".cargo/config.toml");
    for (text, shape, code) in [
        (
            "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n[alias]\nxt = \"run --package xtask --\"\n",
            run.clone(),
            "source_context_cargo_target_not_host",
        ),
        (
            "[alias]\nxt = \"run --package other --\"\n",
            xt.clone(),
            "source_context_cargo_alias_changed",
        ),
        ("", xt.clone(), "source_context_cargo_alias_changed"),
        (
            "include = [\"other.toml\"]\n",
            run.clone(),
            "source_context_cargo_config_unobservable",
        ),
        (
            "[build\n",
            run.clone(),
            "source_context_cargo_config_unobservable",
        ),
    ] {
        fs::write(&config, text).unwrap();
        assert_eq!(issued(shape, &env).unwrap_err().code, code, "{text}");
    }
    // The Cargo home's config is read too.
    fs::write(&config, "[alias]\nxt = \"run --package xtask --\"\n").unwrap();
    fs::write(
        fixture.base.join("cargo-home/config.toml"),
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    assert_eq!(
        issued(run, &env).unwrap_err().code,
        "source_context_cargo_target_not_host"
    );
    assert_eq!(fs::read_dir(&fixture.private).unwrap().count(), 0);
}

/// A prebuilt child gets the descriptor of exactly its executable (the
/// flight's checkout, its fenced generation, its action and nonce); a
/// `cargo run` gets a grant and the runner variable, never replacing a
/// runner the request already sets.
#[test]
fn the_issued_handoff_names_the_flight_checkout_and_the_executable() {
    let fixture = fixture();
    let executable = fixture.checkout.join("out/cargo/debug/xtask");
    let runner = Path::new("/opt/broker/kagiroi-broker");
    let prebuilt = issue(
        &Shape::Prebuilt(executable.clone()),
        &facts(&fixture, runner),
        &Env::new(),
    )
    .unwrap();
    assert_eq!(prebuilt.sealed.slot(), launch::Slot::Descriptor);
    assert!(prebuilt.env.is_empty());
    let bytes = &prebuilt.record["bytes"];
    assert_eq!(bytes["schema"], context::SCHEMA);
    assert_eq!(bytes["role"], "controller_checkout");
    assert_eq!(bytes["root"], fixture.checkout.to_str().unwrap());
    assert_eq!(
        bytes["view"],
        json!({"kind": "kagiroi.source_view.git_generation.v1", "digest": format!("sha256:{GENERATION}")})
    );
    assert_eq!(bytes["attempt"], json!({"id": ACTION, "nonce": NONCE}));
    assert_eq!(
        bytes["compile_inputs"]["executable_sha256"],
        format!("sha256:{}", hex::encode(Sha256::digest(b"#!/bin/sh\n")))
    );
    assert_eq!(
        prebuilt.record["sha256"],
        format!(
            "sha256:{}",
            hex::encode(Sha256::digest(serde_json::to_vec(bytes).unwrap()))
        )
    );
    assert_eq!(prebuilt.record["acceptance_eligible"], false);

    let name = runner_env_name().unwrap();
    let cargo = issue(
        &Shape::CargoRun { alias: false },
        &facts(&fixture, runner),
        &cargo_env(&fixture),
    )
    .unwrap();
    assert_eq!(cargo.sealed.slot(), launch::Slot::Grant);
    assert_eq!(cargo.record["bytes"]["schema"], context::GRANT_SCHEMA);
    assert!(cargo.record["bytes"].get("compile_inputs").is_none());
    assert_eq!(
        cargo.env,
        vec![(
            name.as_bytes().to_vec(),
            b"/opt/broker/kagiroi-broker --source-context-runner".to_vec()
        )]
    );
    let mut preset = cargo_env(&fixture);
    preset.push((name.as_bytes().to_vec(), b"/usr/bin/env".to_vec()));
    assert_eq!(
        issue(
            &Shape::CargoRun { alias: false },
            &facts(&fixture, runner),
            &preset
        )
        .unwrap_err()
        .code,
        "source_context_runner_already_set"
    );
    let spaced = Path::new("/opt/a broker/kagiroi-broker");
    assert_eq!(
        issue(
            &Shape::CargoRun { alias: false },
            &facts(&fixture, spaced),
            &cargo_env(&fixture)
        )
        .unwrap_err()
        .code,
        "source_context_runner_path_invalid"
    );
}

#[test]
fn issuance_requires_the_prebuilt_to_still_be_in_the_checkout() {
    let fixture = fixture();
    let executable = fixture.checkout.join("out/cargo/debug/xtask");
    let command = vec![executable.as_os_str().as_bytes().to_vec()];
    let planned = shape(&fixture.checkout, &command).unwrap().unwrap();

    let debug = executable.parent().unwrap();
    let moved = fixture.foreign.join("debug");
    fs::rename(debug, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, debug).unwrap();
    let result = issue(
        &planned,
        &facts(&fixture, Path::new("/opt/broker")),
        &Env::new(),
    );
    assert_eq!(result.unwrap_err().code, "source_context_prebuilt_changed");
}

/// The issued root is the flight's canonical checkout: a root spelled
/// otherwise (a symlink to it) is refused before anything is sealed.
#[test]
fn a_root_that_is_not_the_canonical_checkout_is_refused() {
    let fixture = fixture();
    let link = fixture.base.join("link");
    std::os::unix::fs::symlink(&fixture.checkout, &link).unwrap();
    let runner = Path::new("/opt/broker/kagiroi-broker");
    let mut spelled = facts(&fixture, runner);
    spelled.repo_root = &link;
    assert_eq!(
        issue(
            &Shape::CargoRun { alias: false },
            &spelled,
            &cargo_env(&fixture)
        )
        .unwrap_err()
        .code,
        "source_context_root_not_repo_root"
    );
    assert_eq!(fs::read_dir(&fixture.private).unwrap().count(), 0);
}

fn grant(fixture: &Fixture, role: SourceRole) -> LaunchGrant {
    let request = ContextRequest {
        role,
        root: &fixture.checkout,
        view: match role {
            SourceRole::ControllerCheckout => ViewRequest::Attested {
                kind: ViewKind::GitGeneration,
                digest: "sha256:6666666666666666666666666666666666666666666666666666666666666666",
            },
            _ => ViewRequest::Walk,
        },
        attempt_id: ACTION,
        attempt_nonce: NONCE,
        read: &["."],
        write: &["out"],
        write_external: &[],
    };
    let sealed = launch::seal(&context::launch_grant(&request).unwrap(), &fixture.private).unwrap();
    // The pure form (the runner process reads its inherited 196 once).
    LaunchGrant::from_file(sealed.file(), sealed.sha256()).unwrap()
}

/// The runner starts the executable with the descriptor made for exactly
/// its bytes at 197, without the grant, the runner variable and cargo's
/// package metadata.
#[test]
fn the_runner_starts_the_executable_with_its_own_descriptor() {
    let _launches = launches();
    let fixture = fixture();
    let record = fixture.base.join("record.txt");
    let probe = fixture.checkout.join("out/cargo/debug/probe.sh");
    let body = format!(
        "#!/bin/bash\n{{ printf '%s\\n' \"$KAGIROI_SOURCE_CONTEXT\" \"${{KAGIROI_SOURCE_CONTEXT_GRANT-unset}}\" \"${{{name}-unset}}\" \"${{CARGO_PKG_NAME-unset}}\" \"$1\"; /bin/cat <&197; }} > {record:?}\n",
        name = runner_env_name().unwrap()
    );
    fs::write(&probe, &body).unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
    crate::test_files::wait_until_executable(&probe);
    let grant = grant(&fixture, SourceRole::ControllerCheckout);
    let mut command = runner_command(
        &grant,
        &probe,
        &[OsString::from("argument")],
        &fixture.base,
        &mut |_| {},
    )
    .unwrap();
    // The runner process inherits these from cargo; the command removes
    // them from what the executable inherits.
    let envs: Vec<_> = command
        .get_envs()
        .map(|(key, value)| (key.to_os_string(), value.map(|value| value.to_os_string())))
        .collect();
    for removed in [GRANT_ENV, runner_env_name().unwrap(), "CARGO_MANIFEST_DIR"] {
        assert!(
            envs.contains(&(OsString::from(removed), None)),
            "{removed}: {envs:?}"
        );
    }
    command.stdin(Stdio::null());
    let status = command.status().unwrap();
    drop(command);
    assert!(status.success());
    let text = fs::read_to_string(&record).unwrap();
    let mut lines = text.splitn(6, '\n');
    let handoff = lines.next().unwrap().to_string();
    let rest: Vec<_> = lines.collect();
    let bytes = rest[4];
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes.as_bytes())));
    assert_eq!(handoff, format!("fd:197,{digest}"));
    let value: Value = serde_json::from_str(bytes).unwrap();
    assert_eq!(value["schema"], context::SCHEMA);
    assert_eq!(
        value["compile_inputs"]["executable_sha256"],
        format!("sha256:{}", hex::encode(Sha256::digest(body.as_bytes())))
    );
    assert_eq!(rest[..4], ["unset", "unset", "unset", "argument"]);
    // No temporary directory is left behind.
    assert!(fs::read_dir(&fixture.base).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("kagiroi-source-context-runner.")
    }));
}

/// The runner refuses a grant of another role, and an executable that is
/// replaced or written after it was hashed into its descriptor (its
/// identity before hashing is compared right before the command is made);
/// nothing is left in the private directory.
#[test]
fn the_runner_refuses_another_role_and_a_changed_executable() {
    let _launches = launches();
    let fixture = fixture();
    let probe = fixture.checkout.join("out/cargo/debug/probe.sh");
    fs::write(&probe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
    let code = |result: Result<Command, Refusal>| result.unwrap_err().code;

    // Only a file below the grant's checkout's
    // `out/cargo` is started (here: a script beside the checkout, and a link
    // in `out/cargo` to it).
    let controller_grant = grant(&fixture, SourceRole::ControllerCheckout);
    let outside = fixture.base.join("outside.sh");
    fs::write(&outside, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    let link = fixture.checkout.join("out/cargo/debug/link.sh");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    for executable in [&outside, &link] {
        assert_eq!(
            code(runner_command(
                &controller_grant,
                executable,
                &[],
                &fixture.base,
                &mut |_| {}
            )),
            "source_context_runner_executable_outside_checkout"
        );
    }

    let test_view = grant(&fixture, SourceRole::TestSourceView);
    assert_eq!(
        code(runner_command(
            &test_view,
            &probe,
            &[],
            &fixture.base,
            &mut |_| {}
        )),
        ErrorCode::WrongRole.as_str()
    );

    let controller = grant(&fixture, SourceRole::ControllerCheckout);
    // Replaced by another file under the same name after hashing.
    let replaced = |_: RunnerPhase| {
        let other = fixture.base.join("other.sh");
        fs::write(&other, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&other, &probe).unwrap();
    };
    assert_eq!(
        code(runner_command(
            &controller,
            &probe,
            &[],
            &fixture.base,
            &mut { replaced }
        )),
        "source_context_runner_executable_changed"
    );
    // Written in place after hashing.
    let written = |_: RunnerPhase| {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(&probe).unwrap();
        file.write_all(b"# appended\n").unwrap();
    };
    assert_eq!(
        code(runner_command(
            &controller,
            &probe,
            &[],
            &fixture.base,
            &mut { written }
        )),
        "source_context_runner_executable_changed"
    );
    assert!(fs::read_dir(&fixture.base).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("kagiroi-source-context-runner.")
    }));
    // Unchanged: accepted.
    assert!(runner_command(&controller, &probe, &[], &fixture.base, &mut |_| {}).is_ok());
}

/// #239 K3-2b (kept out of `identity.rs`, whose source digest the
/// boundary policy pins): the source context handoff variables a caller passes
/// are `broker_internal_ignored`, so a request from inside a context
/// and one from a terminal have one identity. The contract change moves
/// every identity once (its digest is an input); nothing else of the
/// projection changes.
#[test]
fn source_context_handoff_variables_are_not_action_inputs() {
    use crate::identity::{
        Consumer, ProjectionInputs, X86Rustflags, external_projection, semantic_projection,
    };
    let raw = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("xtask/support/execution-input-contract-v1.json"),
    )
    .unwrap();
    let env = |items: &[(&str, &str)]| -> Env {
        items
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect()
    };
    // A later, deliberate contract update (K2-2c) adds compiler keys and
    // retires sccache. Retain the actual former bytes rather than deriving
    // a historical contract by editing the current one.
    let before = include_bytes!("testdata/execution-input-contract-before-k3-2b.json").as_slice();
    // The contract before K3-2b, byte for byte.
    assert_eq!(
        format!("sha256:{}", hex::encode(Sha256::digest(before))),
        "sha256:0ffd60123dab53e82b9d8f88a9de5a4895e4546d455538903bdbf01d06da9b2c"
    );
    let contract_value: Value = serde_json::from_slice(&raw).unwrap();
    let external =
        external_projection(&contract_value, Path::new("/"), Consumer::NotApplicable).unwrap();
    let x86 = X86Rustflags {
        applied: false,
        valid: true,
        blocking_reason: "not_applicable".into(),
    };
    let inputs = ProjectionInputs {
        execution_class: "authority-free-local-diagnostic",
        x86: &x86,
        command_audit_reason: "not_applicable",
        external: &external,
        prebuilt_consumer: None,
        internal_authority_present: false,
    };
    let terminal = env(&[("PATH", "/usr/bin:/bin"), ("HOME", "/h")]);
    let inside = env(&[
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/h"),
        ("KAGIROI_SOURCE_CONTEXT", "fd:197,sha256:00"),
        ("KAGIROI_SOURCE_CONTEXT_GRANT", "fd:196,sha256:11"),
    ]);
    let project = |contract: &[u8], env: &Env| semantic_projection(contract, env, &inputs).unwrap();
    for key in ["RUSTC", "RUSTC_WORKSPACE_WRAPPER"] {
        assert_ne!(
            project(&raw, &env(&[(key, "/tool/a")])).digest,
            project(&raw, &env(&[(key, "/tool/b")])).digest,
            "{key}",
        );
    }
    let now = project(&raw, &terminal);
    assert!(now.valid);
    assert_eq!(project(&raw, &inside).digest, now.digest);
    assert_eq!(project(&raw, &inside).value, now.value);
    // Before the classification, the inherited variables were inputs.
    let then = project(before, &terminal);
    assert_ne!(project(before, &inside).digest, then.digest);
    // Isolate the K3-2b change from later contract revisions. Installing
    // only the two ignored names must leave all other entries identical.
    let mut handoff_contract: Value = serde_json::from_slice(before).unwrap();
    let ignored = handoff_contract["broker_internal_ignored"]
        .as_array_mut()
        .unwrap();
    ignored.push(Value::from("KAGIROI_SOURCE_CONTEXT"));
    ignored.push(Value::from("KAGIROI_SOURCE_CONTEXT_GRANT"));
    let handoff_bytes = serde_json::to_vec(&handoff_contract).unwrap();
    let handoff = project(&handoff_bytes, &terminal);
    assert_eq!(project(&handoff_bytes, &inside).value, handoff.value);
    assert_eq!(handoff.value["entries"], then.value["entries"]);
    assert_ne!(handoff.digest, then.digest);
    assert_ne!(now.contract_digest, then.contract_digest);
}

/// The GateLane grant is sealed for the gitless workspace. Cargo uses the
/// package cwd, the lane's scratch and target, and exactly the inventory filter.
#[test]
fn isolated_runner_uses_only_the_inventory_gate_in_the_granted_lane() {
    let _launches = launches();
    let f = fixture();
    let root = f.base.join("workspace");
    let package = root.join("crates/autogenesis_core");
    let scratch = f.base.join("tmp");
    let probe = f.base.join("target/debug/deps/input-probe");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir_all(root.join("xtask")).unwrap();
    fs::copy(f.checkout.join("Cargo.toml"), root.join("Cargo.toml")).unwrap();
    fs::copy(
        f.checkout.join("xtask/Cargo.toml"),
        root.join("xtask/Cargo.toml"),
    )
    .unwrap();
    fs::create_dir(&scratch).unwrap();
    fs::create_dir_all(probe.parent().unwrap()).unwrap();
    fs::copy("/usr/bin/true", &probe).unwrap();
    let request = ContextRequest {
        role: SourceRole::TestSourceView,
        root: &root,
        view: ViewRequest::Attested {
            kind: ViewKind::GitTree,
            digest: &GENERATION[..40],
        },
        attempt_id: ACTION,
        attempt_nonce: NONCE,
        read: &["."],
        write: &[],
        write_external: &[],
    };
    let sealed = launch::seal(&context::launch_grant(&request).unwrap(), &f.private).unwrap();
    let view = LaunchGrant::from_file(sealed.file(), sealed.sha256()).unwrap();
    let args = [OsString::from("cross_package_inputs")];
    let cmd = isolated_input_runner(&view, &probe, &args, &package, &scratch).unwrap();
    assert_eq!(Path::new(cmd.get_program()), probe);
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == context::DESCRIPTOR_ENV && v.is_some())
    );
    drop(cmd);
    let docs = root.join("xtask");
    {
        let command = autogenesis_core::gate_plan::ISOLATED_DOC_GOVERNANCE;
        let (_, filter) = command.split_once(" -- ").unwrap();
        let args: Vec<_> = filter.split_whitespace().map(OsString::from).collect();
        isolated_input_runner(&view, &probe, &args, &docs, &scratch).unwrap();
        assert!(isolated_input_runner(&view, &probe, &args, &package, &scratch).is_err());
        assert!(isolated_input_runner(&view, &probe, &args[1..], &docs, &scratch).is_err());
    }
    for (cwd, temp, selected) in [
        (root.as_path(), scratch.as_path(), args.as_slice()),
        (package.as_path(), f.base.as_path(), args.as_slice()),
        (package.as_path(), scratch.as_path(), &[]),
    ] {
        assert_eq!(
            isolated_input_runner(&view, &probe, selected, cwd, temp)
                .unwrap_err()
                .code,
            "source_context_isolated_layout_invalid"
        );
    }
    assert_eq!(
        isolated_input_runner(&view, Path::new("/usr/bin/true"), &args, &package, &scratch)
            .unwrap_err()
            .code,
        "source_context_runner_executable_outside_checkout"
    );
    for role in [SourceRole::TestSourceView, SourceRole::ControllerCheckout] {
        let wrong = grant(&f, role);
        assert_eq!(
            isolated_input_runner(&wrong, &probe, &args, &package, &scratch)
                .unwrap_err()
                .code,
            ErrorCode::WrongRole.as_str()
        );
    }
}

/// The isolated Cargo runs inside Seatbelt, which only macOS has.
#[cfg(target_os = "macos")]
#[test]
fn isolated_target_check_reads_only_configs_visible_to_sandboxed_cargo() {
    let f = fixture();
    let cargo_home = f.base.join("cargo-home");
    let parent_config = f.base.join(".cargo");
    fs::create_dir(&parent_config).unwrap();
    fs::write(
        parent_config.join("config.toml"),
        "[build]\ntarget='another-host'\n",
    )
    .unwrap();
    let check = || {
        check_isolated_test_target(&f.checkout, &cargo_home, |p| {
            p.starts_with(&f.checkout) || p.starts_with(&cargo_home)
        })
    };
    check().unwrap();
    fs::write(
        f.checkout.join(".cargo/config.toml"),
        "[build]\ntarget='another-host'\n",
    )
    .unwrap();
    assert_eq!(
        check().unwrap_err().code,
        "source_context_cargo_target_not_host"
    );
}
