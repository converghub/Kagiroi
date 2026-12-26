//! Resolve the public boundary gate to its sole, fixed Containerization workload.
//! Producer custody and every input digest are rechecked by Session::prepare.
use super::command::{
    BOOT, BUILDER, BUILDER_RECORD, CLASS, EVIDENCE_PREFIX, FLAG, LAUNCHER, RUNNER, workload_root,
};
use crate::{
    argv::{self, Parsed},
    policy::Policy,
    protected_data as data, shapes,
};
use std::{io, os::unix::ffi::OsStrExt, path::Path};

const LOGICAL: &[&[u8]] = &[
    b"cargo",
    b"run",
    b"--package",
    b"xtask",
    b"--",
    b"check",
    b"boundary-policy",
];

pub(crate) fn requested(parsed: &Parsed, class: &str, redacted: bool) -> bool {
    class == CLASS
        && !redacted
        && parsed.scope.as_deref() == Some(b"boundary-policy")
        && parsed.command_boundary_seen
        && !parsed.broker_wait_seen
        && !parsed.capture_stdout
        && parsed
            .passthrough
            .iter()
            .map(Vec::as_slice)
            .eq([b"--timeout-secs".as_slice(), b"1800"])
        && parsed
            .command
            .iter()
            .map(Vec::as_slice)
            .eq(LOGICAL.iter().copied())
}

pub(crate) fn resolve(repo: &Path, source: &str, policy: &Policy) -> io::Result<Parsed> {
    if !data::hex64(source) {
        return Err(data::invalid("boundary_policy_request_generation_invalid"));
    }
    let boot = repo.join(BOOT);
    let builder = repo.join(BUILDER);
    let workload = repo.join(workload_root(source));
    let attempt = crate::hostproc::random_hex(32)
        .ok_or_else(|| data::invalid("boundary_policy_attempt_id_unavailable"))?;
    let capture = repo
        .join("out/run")
        .join(format!("{EVIDENCE_PREFIX}{source}-{attempt}"));
    let runner = repo.join(RUNNER);
    let mut args = [
        "--scope",
        "boundary-policy",
        "--execution-class",
        CLASS,
        "--timeout-secs",
        "900",
        "--",
        "bash",
        LAUNCHER,
        FLAG,
    ]
    .map(|s| s.as_bytes().to_vec())
    .to_vec();
    // Read only canonical, bounded files of this checkout. These digests select
    // the fixed inputs; they do not authenticate a producer or grant execution.
    for (root, file, max) in [
        (&runner, runner.clone(), 512 << 20),
        (&boot, boot.join("materialization.json"), 64 << 20),
        (&builder, builder.join(BUILDER_RECORD), 64 << 20),
        (&workload, workload.join("manifest.json"), 64 << 10),
    ] {
        args.push(root.as_os_str().as_bytes().to_vec());
        args.push(data::Blob::read(&file, max, None)?.digest.into_bytes());
    }
    args.push(capture.as_os_str().as_bytes().to_vec());
    let physical = argv::parse(policy, &args)
        .map_err(|_| data::invalid("boundary_policy_fixed_command_invalid"))?;
    if shapes::classify_containerization(policy, CLASS, &physical, false).is_some() {
        return Err(data::invalid("boundary_policy_fixed_command_invalid"));
    }
    Ok(physical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    #[test]
    fn only_the_documented_logical_command_selects_the_fixed_gate() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let parse = |args: &[&str]| {
            argv::parse(
                policy,
                &args
                    .iter()
                    .map(|s| s.as_bytes().to_vec())
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let exact = [
            "--scope",
            "boundary-policy",
            "--execution-class",
            "descendant-contained",
            "--timeout-secs",
            "1800",
            "--",
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "check",
            "boundary-policy",
        ];
        assert!(requested(&parse(&exact), "descendant-contained", false));
        assert!(!requested(
            &parse(&exact),
            "authority-free-local-diagnostic",
            false
        ));
        assert!(!requested(&parse(&exact), "descendant-contained", true));
        for (index, other) in [
            (1, "other"),
            (5, "900"),
            (7, "/bin/sh"),
            (10, "other"),
            (13, "other"),
        ] {
            let mut bad = exact;
            bad[index] = other;
            assert!(!requested(&parse(&bad), "descendant-contained", false));
        }
        for extra in ["--help", "--strict"] {
            let mut bad = exact.to_vec();
            bad.push(extra);
            assert!(!requested(&parse(&bad), "descendant-contained", false));
        }
        let mut extra_target = exact.to_vec();
        extra_target.splice(6..6, ["--artifact-dir", "/tmp"]);
        assert!(!requested(
            &parse(&extra_target),
            "descendant-contained",
            false
        ));
    }
}
