// SPDX-License-Identifier: Apache-2.0
//! Canonical package CLI requests and their disk/network scopes.
extern crate alloc;

use crate::spawn_request::{SpawnBuildError, SpawnRequestBuilderV2};
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
use alloc::vec::Vec;

// The Python worker and C runner call the same guest ABI after their bound launch.
const _: () = assert!(
    abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1 == 654
        && abi::linux_workspace::ATTACH_SELF == 1
);

pub const PYTHON: &str = "/usr/bin/python3.11";
pub const WORKER: &str = "/usr/bin/pkg";

fn image_request<'a>(hash: &'a [u8; 32], path: &'static str) -> SpawnRequestBuilderV2<'a> {
    let mut req = SpawnRequestBuilderV2::new();
    req.set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(hash)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_cwd("/")
        .set_image_with_flags(
            ImageKind::ELF,
            path.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        );
    req
}

const CATALOG: &str = include_str!("../../../apps/pkg/catalog.tsv");
const PREFIX: &[&str] = &["python3.11", "-I", "-S", "-B", WORKER, "--dawn"];

pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+._-".contains(b))
}

fn entry(name: &str) -> Option<(&str, &str)> {
    CATALOG
        .lines()
        .filter_map(|line| {
            let (pkg, details) = line.split_once('\t')?;
            (pkg == name).then(|| details.split_once('\t')).flatten()
        })
        .next()
}

/// Whether `pkg install` brings this name from its publisher.
pub fn catalogued(name: &str) -> bool {
    entry(name).is_some()
}

pub fn windows_package(name: &str) -> bool {
    matches!(entry(name), Some((_, "win32")))
}

fn operation<'a>(args: &'a [&'a str]) -> Option<(&'a str, &'a str)> {
    let args = args.strip_suffix(&["--json"]).unwrap_or(args);
    if args == ["list", "--user"] {
        return Some(("list", "--user"));
    }
    let args = args.strip_suffix(&["--user"]).unwrap_or(args);
    let [verb, name] = args else { return None };
    match *verb {
        "install" | "uninstall" | "show" if valid_name(name) => Some((verb, name)),
        _ => None,
    }
}

pub fn valid_cli_args(args: &[&str]) -> bool {
    args == ["--help"] || args == ["-h"] || operation(args).is_some()
}

pub fn request(hash: &[u8; 32], args: &[&str]) -> Result<Vec<u8>, SpawnBuildError> {
    if !valid_cli_args(args) {
        return Err(SpawnBuildError::Unavailable);
    }
    let mut req = image_request(hash, PYTHON);
    for arg in PREFIX.iter().chain(args) {
        req.add_arg(arg);
    }
    req.add_env("LANG=C.UTF-8");
    req.build()
}

pub const RUNNER: &str = "/usr/bin/winrun";

pub fn run_request(hash: &[u8; 32], args: &[&str]) -> Result<Vec<u8>, SpawnBuildError> {
    if !args.first().is_some_and(|name| windows_package(name)) {
        return Err(SpawnBuildError::Unavailable);
    }
    let mut req = image_request(hash, RUNNER);
    for arg in ["winrun", "--installed"]
        .into_iter()
        .chain(args.iter().copied())
    {
        req.add_arg(arg);
    }
    for env in [
        "LANG=C.UTF-8",
        "XDG_RUNTIME_DIR=/run/user/0",
        "WAYLAND_DISPLAY=wayland-0",
        "KAGIROI_APP_ID=kagiroi-windows",
    ] {
        req.add_env(env);
    }
    req.build()
}

pub fn may_bind_workspace(req: &abi::spawn::SpawnRequestRefV2<'_>, packet: &[u8]) -> bool {
    let Ok(hash) = <&[u8; 32]>::try_from(req.integrity_hash_bytes()) else {
        return false;
    };
    let argv: Vec<_> = req.argv().map(|arg| req.str_slice(arg)).collect();
    if req.image_bytes() == PYTHON.as_bytes() {
        argv.strip_prefix(PREFIX)
            .is_some_and(|args| request(hash, args).is_ok_and(|p| p == packet))
    } else {
        req.image_bytes() == RUNNER.as_bytes()
            && argv
                .strip_prefix(&["winrun", "--installed"])
                .is_some_and(|args| run_request(hash, args).is_ok_and(|p| p == packet))
    }
}

/// Only an install fetched by a publisher named in the image needs network.
pub fn may_fetch(packet: &[u8], hash: &[u8]) -> bool {
    let Ok(req) = abi::spawn::validate_spawn_request_v2(packet) else {
        return false;
    };
    let Ok(hash) = <&[u8; 32]>::try_from(hash) else {
        return false;
    };
    let argv: Vec<_> = req.argv().map(|arg| req.str_slice(arg)).collect();
    let Some(args) = argv.strip_prefix(PREFIX) else {
        return false;
    };
    matches!(operation(args), Some(("install", name)) if matches!(entry(name), Some(("publisher", _))))
        && request(hash, args).is_ok_and(|p| p == packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_verbs_use_the_same_cli_and_only_a_known_publisher_can_fetch() {
        let hash = [7; 32];
        for args in [
            ["install", "jwcad"].as_slice(),
            &["install", "jwcad", "--json"],
            &["uninstall", "jwcad"],
            &["show", "jwcad"],
            &["list", "--user"],
            &["install", "example+native"],
            &["uninstall", "example+native", "--json"],
        ] {
            let packet = request(&hash, args).unwrap();
            let parsed = abi::spawn::validate_spawn_request_v2(&packet).unwrap();
            assert!(may_bind_workspace(&parsed, &packet));
            assert_eq!(
                may_fetch(&packet, &hash),
                args[0] == "install" && args[1] == "jwcad"
            );
            assert!(!may_fetch(&packet, &[0; 32]));
        }
        for args in [
            &["install", "../jwcad"][..],
            &["uninstall", "-x"],
            &["show", "BAD"],
            &["install", "jwcad", "extra"],
            &["upgrade", "jwcad"],
            &["list", "other"],
        ] {
            assert!(request(&hash, args).is_err());
        }
        let mut gui = run_request(&hash, &["jwcad", "--document", "/home/dawn/test.jww"]).unwrap();
        assert!(may_bind_workspace(
            &abi::spawn::validate_spawn_request_v2(&gui).unwrap(),
            &gui
        ));
        assert!(!may_fetch(&gui, &hash));
        let at = gui.windows(5).position(|w| w == b"LANG=").unwrap();
        gui[at..at + 4].copy_from_slice(b"LD_X");
        assert!(!may_bind_workspace(
            &abi::spawn::validate_spawn_request_v2(&gui).unwrap(),
            &gui
        ));
        assert!(run_request(&hash, &["example+native"]).is_err());
    }
}
