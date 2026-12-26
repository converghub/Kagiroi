//! Exact wire request for the workspace-enabled build button and terminal command.
extern crate alloc;
use crate::spawn_request::{SpawnBuildError, SpawnRequestBuilderV2};
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
use alloc::vec::Vec;
pub const PYTHON: &str = "/usr/bin/python3.11";
pub const COMMAND: &str = "/usr/local/bin/kagiroi-build-hello";
pub const DIRECTORY: &str = "/workspace/kagiroi";
const ENTRY: &str = include_str!("dawn_build/entry.py");
const _: () = assert!(
    abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1 == 654
        && abi::linux_workspace::ATTACH_SELF == 1
);

// Keep the fixed loader's 480-byte pieces within the startup string budget.
const LOADER: &str =
    "import sys;i=sys.argv.index('--');s=''.join(sys.argv[1:i]);del sys.argv[1:i+1];exec(s)";
const _: () = assert!(ENTRY.is_ascii());
pub(super) fn fixed_python_argv(entry: &'static str) -> impl Iterator<Item = &'static str> {
    [PYTHON, "-I", "-S", "-c", LOADER]
        .into_iter()
        .chain(
            entry
                .as_bytes()
                .chunks(480)
                .map(|b| core::str::from_utf8(b).expect("ASCII entry")),
        )
        .chain(core::iter::once("--"))
}

fn text_arg(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}
pub fn args_valid(args: &[&str]) -> bool {
    match args {
        [] | ["--live"] => true,
        ["--expect", greeting] => text_arg(greeting),
        ["--check-edit" | "--try-greeting", greeting] => {
            text_arg(greeting)
                && greeting.is_ascii()
                && !greeting.starts_with('-')
                && !greeting.contains(['"', '\\'])
        }
        ["--expect", greeting, name] => text_arg(greeting) && text_arg(name),
        _ => false,
    }
}
pub fn request(digest: &[u8; 32], args: &[&str]) -> Result<Vec<u8>, SpawnBuildError> {
    if !args_valid(args) {
        return Err(SpawnBuildError::Unavailable);
    }
    fixed_python_request(digest, ENTRY, DIRECTORY, args)
}

pub(super) fn fixed_python_request(
    digest: &[u8; 32],
    entry: &'static str,
    cwd: &str,
    args: &[&str],
) -> Result<Vec<u8>, SpawnBuildError> {
    let mut request = SpawnRequestBuilderV2::new();
    request
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(digest)
        .set_image_with_flags(
            ImageKind::ELF,
            PYTHON.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        )
        .set_cwd(cwd);
    for arg in fixed_python_argv(entry) {
        request.add_arg(arg);
    }
    for arg in args {
        request.add_arg(arg);
    }
    request.build()
}

/// Reconstructing the approved request checks all flags, grants, environment
/// and mount records in addition to the executable and immutable Python code.
pub fn matches(req: &abi::spawn::SpawnRequestRefV2<'_>, digest: &[u8; 32]) -> bool {
    if req.image_bytes() != PYTHON.as_bytes() || req.integrity_hash_bytes() != digest {
        return false;
    }
    let mut args = heapless::Vec::<&str, 3>::new();
    let mut argv = req.argv().map(|arg| req.str_slice(arg));
    for expected in fixed_python_argv(ENTRY) {
        if argv.next() != Some(expected) {
            return false;
        }
    }
    for arg in argv {
        if args.push(arg).is_err() {
            return false;
        }
    }
    args_valid(&args) && request(digest, &args).is_ok_and(|canonical| canonical == req.wire_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_build_binds_the_interpreter_code_arguments_and_guest_directory() {
        let digest = [3; 32];
        let longest = "x".repeat(256);
        for args in [
            &["--expect", longest.as_str(), longest.as_str()][..],
            &[][..],
            &["--live"][..],
            &["--check-edit", "Hello from Dawn!"][..],
            &["--try-greeting", "Hello from Dawn!"][..],
            &["--expect", "みのりさん、こんにちは", "みのり"][..],
        ] {
            let bytes = request(&digest, args).unwrap();
            let parsed = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            assert!(matches(&parsed, &digest));
            let total: usize = parsed.argv().map(|arg| parsed.str_slice(arg).len()).sum();
            assert!(total <= abi::image_replacement::MAX_ARGV_BYTES_V2);
            assert!(!matches(&parsed, &[4; 32]));
            assert_eq!(parsed.str_slice(parsed.header.cwd), DIRECTORY);
            drop(parsed);
            let mut changed = bytes;
            let at = changed
                .windows(24)
                .position(|part| part == &ENTRY.as_bytes()[..24])
                .unwrap();
            changed[at] = b'#';
            let parsed = abi::spawn::validate_spawn_request_v2(&changed).unwrap();
            assert!(!matches(&parsed, &digest));
        }
        assert!(request(&digest, &["--check-edit", "hi", "extra"]).is_err());
        assert!(request(&digest, &["--live", "apply"]).is_err());
        assert!(request(&digest, &["--live", "-c", "print(1)"]).is_err());
        assert!(request(&digest, &["--try-greeting", "a\"b"]).is_err());
        assert!(request(&digest, &["--try-greeting", "a\\b"]).is_err());
        assert!(request(&digest, &["-c", "print(1)"]).is_err());
        assert!(request(&digest, &["--expect", "line\nsecond"]).is_err());
    }
}
