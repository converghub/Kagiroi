//! Identify the actual Cargo-run/xtask `dev` or `autogenesis dev` verb.
//! Both existing CLI routes require the same owned cycle bookkeeping.
//! This selects cycle bookkeeping only; execution admission remains separate.
//!
//! One isolated prebuilt route is also a cycle owner: the checkout's sealed debug
//! xtask running `dev --isolated-candidate-execution seatbelt-cargo`. It is
//! selected here by shape only; the flight admits it only when the sealed
//! materialization was built from the checkout's committed HEAD
//! (`prebuilt::isolated_owner`), so the cycle code is base code while the
//! working tree holds a candidate that only isolated gates execute.
//! A clean committed checkout can also run the exact live command below
//! using its own producer. The flight binds that materialization to the owner.
use super::data;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const GLOBALS: &[&[u8]] = &[
    b"--arch",
    b"--kernel-features",
    b"--displayos-features",
    b"--qemu-binary",
];
const VALUES: &[&[u8]] = &[
    b"--base",
    b"--goal",
    b"--artifact-dir",
    b"--target",
    b"--baseline",
    b"--hotload",
    b"--guest-slot-ticket",
    ISOLATED,
];
/// The isolated candidate execution option of `dev` and its only value.
const ISOLATED: &[u8] = b"--isolated-candidate-execution";
const ISOLATED_SEATBELT: &[u8] = b"seatbelt-cargo";
/// The checkout's sealed debug xtask (`prebuilt::Profile::Debug`) and
/// controller (`prebuilt::Profile::ControllerDebug`, profile `controller`).
const PREBUILT: &[&[u8]] = &[
    b"out/cargo/debug/xtask",
    b"out/cargo/controller/kagiroi-dev-controller",
];
const CLEAN_LIVE_XTASK: &[u8] = crate::prebuilt::Profile::XtaskController
    .binary()
    .as_bytes();
const CARGO_GLOBAL_VALUES: &[&[u8]] = &[b"--color", b"--config", b"-Z", b"--explain"];
const CARGO_RUN_VALUES: &[&[u8]] = &[
    b"--package",
    b"-p",
    b"--bin",
    b"--example",
    b"--profile",
    b"--target",
    b"--target-dir",
    b"--manifest-path",
    b"--features",
    b"-F",
    b"--jobs",
    b"-j",
    b"--message-format",
    b"--lockfile-path",
];

/// Advance over one value option, including its `--key=value` spelling.
fn value<'a>(
    args: &'a [Vec<u8>],
    index: &mut usize,
    names: &[&[u8]],
) -> io::Result<Option<(&'a [u8], &'a [u8])>> {
    let Some(word) = args.get(*index).map(Vec::as_slice) else {
        return Ok(None);
    };
    let key = word.split(|b| *b == b'=').next().unwrap();
    if !names.contains(&key) {
        return Ok(None);
    }
    let argument = if word.len() > key.len() {
        *index += 1;
        &word[key.len() + 1..]
    } else {
        let argument = args
            .get(*index + 1)
            .ok_or_else(|| data::invalid("development_option_value_missing"))?;
        *index += 2;
        argument.as_slice()
    };
    Ok(Some((key, argument)))
}

fn cargo_global_flag(word: &[u8]) -> bool {
    matches!(
        word,
        b"-v"
            | b"-vv"
            | b"-vvv"
            | b"--verbose"
            | b"-q"
            | b"--quiet"
            | b"--frozen"
            | b"--locked"
            | b"--offline"
    ) || word.starts_with(b"-Z") && word.len() > 2
}

fn cargo_runtime(command: &[Vec<u8>]) -> io::Result<Option<(&[Vec<u8>], bool)>> {
    // Prebuilt xtask and wrappers retain their existing, separate admission;
    // neither has been a DevelopmentCycle owner selector.
    // Same executable rule as the Cargo grammar (`classify_cargo`): an
    // absolute or relative path to `cargo` is still Cargo and keeps custody.
    if command.first().map(|word| crate::command::basename(word)) != Some(b"cargo".as_slice()) {
        return Ok(None);
    }
    let mut index = 1;
    if command
        .get(index)
        .is_some_and(|v| v.starts_with(b"+") && v.len() > 1)
    {
        index += 1;
    }
    while index < command.len() {
        if value(command, &mut index, CARGO_GLOBAL_VALUES)?.is_some() {
            continue;
        }
        if cargo_global_flag(&command[index]) {
            index += 1;
        } else {
            break;
        }
    }
    // `.cargo/config.toml` defines `xt = "run --package xtask --"`; the
    // alias is the same xtask runtime and must not bypass cycle custody.
    if command.get(index).map(Vec::as_slice) == Some(b"xt") {
        return Ok(Some((&command[index + 1..], false)));
    }
    if command.get(index).map(Vec::as_slice) != Some(b"run") {
        return Ok(None);
    }
    index += 1;
    let mut packages = Vec::new();
    let mut bins = Vec::new();
    let mut example = false;
    let mut unsupported = false;
    while index < command.len() && command[index] != b"--" {
        if let Some((key, argument)) = value(command, &mut index, CARGO_RUN_VALUES)? {
            match key {
                b"--package" | b"-p" => packages.push(argument),
                b"--bin" => bins.push(argument),
                b"--example" => example = true,
                _ => {}
            }
            continue;
        }
        if value(command, &mut index, CARGO_GLOBAL_VALUES)?.is_some() {
            continue;
        }
        let word = command[index].as_slice();
        if word.starts_with(b"-p") && word.len() > 2 {
            packages.push(&word[2..]);
        } else if !(cargo_global_flag(word)
            || matches!(
                word,
                b"--release"
                    | b"-r"
                    | b"--all-features"
                    | b"--no-default-features"
                    | b"--future-incompat-report"
                    | b"--keep-going"
                    | b"--timings"
            )
            || word.starts_with(b"--timings=")
            || (word.starts_with(b"-j") || word.starts_with(b"-F")) && word.len() > 2)
        {
            unsupported = true;
        }
        index += 1;
    }
    let tool = if packages.contains(&b"xtask".as_slice()) {
        b"xtask".as_slice()
    } else if packages.contains(&b"kagiroi_dev_controller".as_slice()) {
        b"kagiroi-dev-controller".as_slice()
    } else {
        return Ok(None);
    };
    if command.get(index).map(Vec::as_slice) != Some(b"--")
        || example
        || bins.iter().any(|bin| *bin != tool)
    {
        return Ok(None);
    }
    unsupported |= packages.len() != 1 || bins.len() > 1;
    Ok(Some((&command[index + 1..], unsupported)))
}

/// The prebuilt xtask named relative to the checkout or by an absolute path
/// ending in it (the flight checks that path is this checkout's binary).
fn prebuilt_runtime(command: &[Vec<u8>]) -> Option<&[Vec<u8>]> {
    prebuilt_tool(command).map(|_| &command[1..])
}

/// Whether `command` is a `cargo run` of xtask or of the development
/// controller in the exact shape this module reads (`cargo xt` included),
/// whatever the tool's own arguments: the flight child the broker hands a
/// launch grant and its target runner (#239 K3-2b). A malformed option value
/// is an error, never `false`.
pub fn cargo_runs_tool(command: &[Vec<u8>]) -> io::Result<bool> {
    Ok(cargo_runtime(command)?.is_some())
}

/// The checkout-relative prebuilt xtask or controller `command` starts, as
/// its first word names it (relative to the checkout or by an absolute path
/// ending in it): the flight child the broker hands a descriptor (#239
/// K3-2b).
pub fn prebuilt_tool(command: &[Vec<u8>]) -> Option<&'static [u8]> {
    if clean_live_owner(command) {
        return Some(CLEAN_LIVE_XTASK);
    }
    let first = command.first()?.as_slice();
    PREBUILT.iter().copied().find(|path| {
        first == *path || first.starts_with(b"/") && first.ends_with(&[b"/", *path].concat())
    })
}

/// Select only the ordinary, changed-impact live cycle of the dedicated controller-profile xtask.
/// The optional base is a full immutable commit id. Other options retain their
/// own routing (in particular retired and isolated candidate execution).
pub(crate) fn clean_live_owner(command: &[Vec<u8>]) -> bool {
    let [program, verb, changed, rest @ ..] = command else {
        return false;
    };
    if program != CLEAN_LIVE_XTASK || verb != b"dev" || changed != b"--changed" {
        return false;
    }
    let rest = match rest {
        [option, commit, tail @ ..] if option == b"--base" => {
            if commit.len() != 40
                || !commit
                    .iter()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return false;
            }
            tail
        }
        tail => tail,
    };
    match rest {
        [ensure] => ensure == b"--ensure-target",
        [ensure, directory, path] => {
            ensure == b"--ensure-target" && directory == b"--artifact-dir" && !path.is_empty()
        }
        _ => false,
    }
}

struct Parsed<'a> {
    artifact: &'a [u8],
    plan: bool,
    merge_warnings: bool,
    prebuilt: bool,
}

fn parse(command: &[Vec<u8>]) -> io::Result<Option<Parsed<'_>>> {
    // This binary is issued a source descriptor only for its exact clean live invocation.
    if command.first().is_some_and(|program| {
        program == CLEAN_LIVE_XTASK
            || program.starts_with(b"/") && program.ends_with(&[b"/", CLEAN_LIVE_XTASK].concat())
    }) && !clean_live_owner(command)
    {
        return Err(data::invalid("development_clean_owner_command_invalid"));
    }
    let (runtime, unsupported_cargo, prebuilt) = match cargo_runtime(command)? {
        Some((runtime, unsupported)) => (runtime, unsupported, false),
        None => match prebuilt_runtime(command) {
            Some(runtime) => (runtime, false, true),
            None => return Ok(None),
        },
    };
    let mut index = 0;
    while value(runtime, &mut index, GLOBALS)?.is_some() {}
    // AutogenesisCommand::Dev dispatches to the same run_development_cycle
    // implementation as the top-level command. Do not downgrade its custody.
    if runtime.get(index).map(Vec::as_slice) == Some(b"autogenesis") {
        index += 1;
        while value(runtime, &mut index, GLOBALS)?.is_some() {}
    }
    if runtime.get(index).map(Vec::as_slice) != Some(b"dev") {
        return Ok(None);
    }
    if unsupported_cargo {
        return Err(data::invalid("development_cargo_run_shape_invalid"));
    }
    index += 1;
    let mut artifact = b"out/reactor/development-cycle-v1".as_slice();
    let (mut artifacts, mut plans) = (0, 0);
    let mut isolated = Vec::new();
    let mut guest_ticket = false;
    let mut merge_warnings = false;
    let mut merge_gates = false;
    let mut changed = false;
    let mut ensure_target = false;
    let mut incompatible = false;
    while index < runtime.len() {
        if value(runtime, &mut index, GLOBALS)?.is_some() {
            continue;
        }
        if let Some((key, argument)) = value(runtime, &mut index, VALUES)? {
            if key == b"--artifact-dir" {
                artifact = argument;
                artifacts += 1;
            } else if key == b"--guest-slot-ticket" {
                if guest_ticket
                    || argument.len() != 32
                    || !argument
                        .iter()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(data::invalid("invalid_shared_guest_slot_ticket"));
                }
                guest_ticket = true;
            } else if key == b"--target" {
                incompatible = true;
            } else if key == ISOLATED {
                isolated.push(argument);
            }
            continue;
        }
        match runtime[index].as_slice() {
            b"--feedback-only" => return Ok(None),
            b"--plan-only" => plans += 1,
            b"--merge-gates" if !prebuilt => merge_gates = true,
            b"--local-merge-warnings" if !prebuilt && !merge_warnings => merge_warnings = true,
            b"--changed" => changed = true,
            b"--ensure-target" => ensure_target = true,
            b"--no-live" | b"--strict" | b"--allow-blocked-exit-zero" => incompatible = true,
            b"--apply-owned-orphan-cleanup"
            // Run every planned gate instead of reusing a same-lane pass of
            // the same source generation: the same owner custody.
            | b"--no-gate-reuse" => {}
            b"--help" | b"-h" => return Ok(None),
            _ => return Err(data::invalid("development_runtime_option_invalid")),
        }
        index += 1;
    }
    if guest_ticket
        && (prebuilt
            || plans > 0
            || !isolated.is_empty()
            || !runtime.iter().any(|arg| arg == b"--ensure-target")
            || runtime.iter().any(|arg| arg == b"--no-live"))
    {
        return Err(data::invalid("unexpected_shared_guest_slot_ticket"));
    }
    if merge_warnings
        && (!merge_gates
            || !changed
            || !ensure_target
            || incompatible
            || plans != 0
            || !isolated.is_empty())
    {
        return Err(data::invalid("unexpected_local_merge_warnings"));
    }
    if artifacts > 1 {
        return Err(data::invalid("duplicate_development_artifact_root"));
    }
    if plans > 1 {
        return Err(data::invalid("duplicate_development_plan_mode"));
    }
    if isolated.len() > 1 || isolated.iter().any(|value| *value != ISOLATED_SEATBELT) {
        return Err(data::invalid("development_isolated_execution_invalid"));
    }
    if prebuilt && isolated.is_empty() && !clean_live_owner(command) {
        if runtime.iter().any(|word| word == b"--changed")
            && runtime.iter().any(|word| word == b"--ensure-target")
        {
            return Err(data::invalid("development_clean_owner_command_invalid"));
        }
        return Ok(None);
    }
    Ok(Some(Parsed {
        artifact,
        plan: plans == 1,
        merge_warnings,
        prebuilt,
    }))
}

/// Whether the cycle owner must be admitted as a sealed prebuilt executable.
pub fn prebuilt_owner(command: &[Vec<u8>]) -> io::Result<bool> {
    Ok(parse(command)?.is_some_and(|parsed| parsed.prebuilt))
}

pub fn artifact_root(root: &Path, command: &[Vec<u8>]) -> io::Result<Option<PathBuf>> {
    let Some(parsed) = parse(command)? else {
        return Ok(None);
    };
    Ok(Some(data::absolute(
        root,
        Path::new(std::ffi::OsStr::from_bytes(parsed.artifact)),
    )?))
}

pub(super) fn allows_merge_warnings(command: &[Vec<u8>]) -> bool {
    matches!(parse(command), Ok(Some(parsed)) if parsed.merge_warnings)
}

pub fn command_plan_only(command: &[Vec<u8>]) -> io::Result<bool> {
    let parsed = parse(command)?.ok_or_else(|| data::invalid("development_command_is_not_dev"))?;
    Ok(parsed.plan)
}

#[cfg(test)]
mod tests {
    use super::{
        CLEAN_LIVE_XTASK, artifact_root, command_plan_only, prebuilt_owner, prebuilt_tool,
    };
    use std::path::Path;

    fn argv(words: &[&str]) -> Vec<Vec<u8>> {
        words.iter().map(|word| word.as_bytes().to_vec()).collect()
    }

    #[test]
    fn warning_mode_is_only_for_the_explicit_local_merge_command() {
        let cmd = argv(&[
            "cargo",
            "xt",
            "dev",
            "--changed",
            "--ensure-target",
            "--merge-gates",
            "--local-merge-warnings",
        ]);
        assert!(super::allows_merge_warnings(&cmd));
        for i in 3..cmd.len() {
            let mut missing = cmd.clone();
            missing.remove(i);
            assert!(!super::allows_merge_warnings(&missing));
        }
        for flag in [
            "--plan-only",
            "--strict",
            "--feedback-only",
            "--no-live",
            "--allow-blocked-exit-zero",
            "--local-merge-warnings",
        ] {
            let mut other = cmd.clone();
            other.push(flag.as_bytes().to_vec());
            assert!(!super::allows_merge_warnings(&other), "{flag}");
        }
    }

    #[test]
    fn the_xt_alias_and_a_cargo_path_keep_development_cycle_custody() {
        let root = Path::new("/repo");
        for command in [
            argv(&["cargo", "xt", "dev", "--changed"]),
            argv(&[
                "/usr/local/bin/cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "dev",
            ]),
            argv(&["cargo", "+nightly", "--locked", "xt", "autogenesis", "dev"]),
        ] {
            assert_eq!(
                artifact_root(root, &command).unwrap(),
                Some(root.join("out/reactor/development-cycle-v1")),
                "{command:?}"
            );
            assert!(!command_plan_only(&command).unwrap(), "{command:?}");
        }
        let plan = argv(&["cargo", "xt", "dev", "--changed", "--plan-only"]);
        assert!(command_plan_only(&plan).unwrap());
        // Running every gate again is the same cycle owner, not a plan.
        let full_rerun = argv(&["cargo", "xt", "dev", "--changed", "--no-gate-reuse"]);
        assert_eq!(
            artifact_root(root, &full_rerun).unwrap(),
            Some(root.join("out/reactor/development-cycle-v1"))
        );
        assert!(!command_plan_only(&full_rerun).unwrap());
        let artifact = argv(&["cargo", "xt", "dev", "--artifact-dir", "out/x"]);
        assert_eq!(
            artifact_root(root, &artifact).unwrap(),
            Some(root.join("out/x"))
        );
    }

    #[test]
    fn non_dev_and_feedback_commands_are_not_cycle_owners() {
        let root = Path::new("/repo");
        for command in [
            argv(&["cargo", "xt", "check", "boundary-policy"]),
            argv(&["cargo", "xt", "dev", "--changed", "--feedback-only"]),
            argv(&["/usr/local/bin/cargo", "test", "--package", "xtask"]),
            argv(&["/bin/sh", "xt", "dev"]),
            argv(&["out/cargo/debug/xtask", "dev"]),
            argv(&[
                "out/cargo/debug/xtask",
                "dev",
                "--changed",
                "--feedback-only",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ]),
            argv(&[
                "out/cargo/release/xtask",
                "dev",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ]),
            argv(&[
                "/elsewhere/xtask",
                "dev",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ]),
        ] {
            assert_eq!(artifact_root(root, &command).unwrap(), None, "{command:?}");
            assert!(!prebuilt_owner(&command).unwrap(), "{command:?}");
        }
    }

    #[test]
    fn clean_live_owner_requires_the_exact_local_xtask_and_fixed_base() {
        let root = Path::new("/repo");
        let xtask = crate::prebuilt::Profile::XtaskController.binary();
        let base = "0123456789abcdef0123456789abcdef01234567";
        let default = argv(&[xtask, "dev", "--changed", "--ensure-target"]);
        assert!(prebuilt_owner(&default).unwrap());
        assert_eq!(prebuilt_tool(&default), Some(CLEAN_LIVE_XTASK));
        assert!(!command_plan_only(&default).unwrap());
        for mut owner in [argv(&[xtask]), argv(&["cargo", "xt"])] {
            owner.extend(argv(&[
                "dev",
                "--changed",
                "--mac-vz-diagnostic-matrix",
                "macos-27.2.1-sdk-27.2",
                "--ensure-target",
            ]));
            assert!(artifact_root(root, &owner).is_err());
        }
        let args = [
            xtask,
            "dev",
            "--changed",
            "--base",
            base,
            "--ensure-target",
            "--artifact-dir",
            "out/attempt",
        ];
        assert_eq!(
            artifact_root(root, &argv(&args)).unwrap(),
            Some(root.join("out/attempt"))
        );
        for (index, other) in [
            (0, "/foreign/out/cargo/controller/xtask"),
            (0, "out/cargo/debug/xtask"),
            (0, "out/cargo/controller/kagiroi-dev-controller"),
            (4, "refs/heads/master"),
            (4, "0123456"),
            (4, "0123456789abcdef0123456789abcdef0123456A"),
        ] {
            let mut bad = args;
            bad[index] = other;
            assert!(artifact_root(root, &argv(&bad)).is_err(), "{bad:?}");
        }
        for other in ["out/cargo/release/xtask", "/bin/false"] {
            let mut bad = args;
            bad[0] = other;
            assert_eq!(artifact_root(root, &argv(&bad)).unwrap(), None, "{bad:?}");
        }
        for extra in [
            "--plan-only",
            "--allow-blocked-exit-zero",
            "--no-live",
            "--ensure-target",
        ] {
            let mut bad = default.clone();
            bad.push(extra.as_bytes().to_vec());
            assert!(prebuilt_tool(&bad).is_none());
            assert!(artifact_root(root, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_sealed_isolated_prebuilt_xtask_keeps_its_cycle_owner() {
        let root = Path::new("/repo");
        for command in [
            argv(&[
                "out/cargo/debug/xtask",
                "dev",
                "--changed",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ]),
            argv(&[
                "/lanes/t-1/out/cargo/debug/xtask",
                "dev",
                "--changed",
                "--base",
                "abc",
                "--no-live",
                "--isolated-candidate-execution=seatbelt-cargo",
                "--artifact-dir",
                "out/reactor/task-development-cycle",
            ]),
        ] {
            assert!(
                artifact_root(root, &command).unwrap().is_some(),
                "{command:?}"
            );
            assert!(prebuilt_owner(&command).unwrap(), "{command:?}");
            assert!(!command_plan_only(&command).unwrap());
        }
        // The cargo route may name the option too; it stays a cargo owner.
        let cargo = argv(&[
            "cargo",
            "xt",
            "dev",
            "--isolated-candidate-execution",
            "seatbelt-cargo",
        ]);
        assert!(artifact_root(root, &cargo).unwrap().is_some());
        assert!(!prebuilt_owner(&cargo).unwrap());
        for invalid in [
            argv(&[
                "out/cargo/debug/xtask",
                "dev",
                "--isolated-candidate-execution",
                "host",
            ]),
            argv(&[
                "out/cargo/debug/xtask",
                "dev",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ]),
        ] {
            assert!(artifact_root(root, &invalid).is_err(), "{invalid:?}");
        }
    }
}
