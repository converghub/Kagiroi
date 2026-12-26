//! Host facts and the OS-owned governance runtime check.
//!
//! bash reads `uname -s`/`uname -m` with `/usr/bin/uname` and requires the
//! python and git helpers (and their resolved paths) to be root-owned and not
//! group/other writable along every ancestor.  The binary performs the same
//! check with `lstat` before it may start its first helper.

use crate::policy::OsOwnedRuntime;
use std::ffi::{CStr, CString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// `uname -s` and `uname -m` of this process.
pub struct HostIdentity {
    pub system: String,
    pub machine: String,
}

fn field(raw: &[libc::c_char]) -> String {
    // SAFETY: `uname` NUL-terminates every field inside its fixed buffer.
    let text = unsafe { CStr::from_ptr(raw.as_ptr()) };
    text.to_string_lossy().into_owned()
}

pub fn host_identity() -> HostIdentity {
    // SAFETY: `utsname` is plain old data and `uname` only writes into it.
    let mut name: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is a valid, writable `utsname`.
    if unsafe { libc::uname(&mut name) } != 0 {
        return HostIdentity {
            system: "unavailable".to_string(),
            machine: "unavailable".to_string(),
        };
    }
    HostIdentity {
        system: field(&name.sysname),
        machine: field(&name.machine),
    }
}

pub fn executable_by_caller(path: &Path) -> bool {
    let Ok(raw) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `raw` is a valid NUL-terminated path for the duration of the call.
    unsafe { libc::access(raw.as_ptr(), libc::X_OK) == 0 }
}

fn trusted_component(spec: &OsOwnedRuntime, uid: u32, mode: u32, linux_link: bool) -> bool {
    // Linux symlink permissions are always 0777 and do not control access
    // (symlink(7)). The owner, containing directory and target still matter.
    uid == spec.owner_uid && (linux_link || mode & 0o7777 & spec.forbidden_mode_bits == 0)
}

fn trusted_chain(spec: &OsOwnedRuntime, path: &Path, links_left: &mut u8) -> bool {
    path.ancestors().all(|part| {
        let Ok(metadata) = fs::symlink_metadata(part) else {
            return false;
        };
        let linux_link = cfg!(target_os = "linux") && metadata.file_type().is_symlink();
        if !trusted_component(spec, metadata.uid(), metadata.mode(), linux_link) {
            return false;
        }
        if !linux_link {
            return true;
        }
        // Check each intermediate spelling too, including directories left via "..".
        let (Some(parent), Ok(target)) = (part.parent(), fs::read_link(part)) else {
            return false;
        };
        if *links_left == 0 {
            return false;
        }
        *links_left -= 1;
        trusted_chain(spec, &parent.join(target), links_left)
    })
}

fn root_owned_runtime_path(spec: &OsOwnedRuntime, candidate: &Path) -> bool {
    let bytes = candidate.as_os_str().as_bytes();
    if !candidate.is_absolute() || bytes.contains(&b'\n') {
        return false;
    }
    let Ok(metadata) = fs::metadata(candidate) else {
        return false;
    };
    if !metadata.is_file() || !executable_by_caller(candidate) {
        return false;
    }
    trusted_chain(spec, candidate, &mut 40)
}

/// Resolved helper paths of an admitted OS-owned runtime.
pub struct GovernanceRuntime {
    pub git: PathBuf,
    pub python: PathBuf,
}

/// Returns the resolved git helper when both helpers and their resolved
/// paths are OS-owned, otherwise `None` (a typed pre-exec block).
pub fn os_owned_runtime(spec: &OsOwnedRuntime, system: &str) -> Option<GovernanceRuntime> {
    let paths = spec.platforms.get(system)?;
    let python = Path::new(&paths.python);
    let git = Path::new(&paths.git);
    let python_resolved = fs::canonicalize(python).ok()?;
    let git_resolved = fs::canonicalize(git).ok()?;
    let admitted = root_owned_runtime_path(spec, python)
        && root_owned_runtime_path(spec, &python_resolved)
        && root_owned_runtime_path(spec, git)
        && root_owned_runtime_path(spec, &git_resolved);
    admitted.then_some(GovernanceRuntime {
        git: git_resolved,
        python: python_resolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    #[test]
    fn only_linux_link_modes_are_ignored_and_ownership_is_always_checked() {
        let loaded = checkout_policy();
        let spec = &loaded.policy.preexec.os_owned_runtime;
        assert!(trusted_component(spec, 0, 0o777, true));
        assert!(!trusted_component(spec, 1, 0o777, true));
        assert!(!trusted_component(spec, 0, 0o777, false));
        assert!(!trusted_component(spec, 0, 0o775, false));
        assert!(trusted_component(spec, 0, 0o755, false));
    }

    #[test]
    fn user_owned_paths_are_not_governance_runtime() {
        let loaded = checkout_policy();
        let spec = &loaded.policy.preexec.os_owned_runtime;
        let directory = tempfile::tempdir().unwrap();
        let tool = directory.path().join("tool");
        fs::write(&tool, b"#!/bin/sh\n").unwrap();
        assert!(!root_owned_runtime_path(spec, &tool));
        assert!(!root_owned_runtime_path(spec, Path::new("relative/tool")));
    }

    /// The host's world-writable temporary directory, reached as a real
    /// directory component (macOS `/tmp` is a root-owned symlink to it).
    fn writable_root_owned_directory() -> &'static Path {
        let path = Path::new(if cfg!(target_os = "macos") {
            "/private/tmp"
        } else {
            "/tmp"
        });
        let metadata = fs::symlink_metadata(path).unwrap();
        assert!(metadata.is_dir() && metadata.uid() == 0, "{path:?}");
        assert_ne!(metadata.mode() & 0o022, 0, "{path:?} is not writable");
        path
    }

    /// A root-owned executable is admitted only on a path every component of
    /// which (as written, not only as resolved) is root-owned and not group
    /// or other writable: a writable ancestor that `..` walks back out of, a
    /// user-owned symlinked ancestor, and a user-owned file are all
    /// rejected, while the canonical path of the same file is admitted.
    #[test]
    fn writable_or_user_owned_ancestors_are_not_governance_runtime() {
        let loaded = checkout_policy();
        let spec = &loaded.policy.preexec.os_owned_runtime;
        let canonical = Path::new("/bin/sh");
        assert!(root_owned_runtime_path(spec, canonical), "host /bin/sh");
        let tmp = writable_root_owned_directory();
        let through_writable = tmp.join(if cfg!(target_os = "macos") {
            "../../bin/sh"
        } else {
            "../bin/sh"
        });
        assert_eq!(
            fs::canonicalize(&through_writable).unwrap(),
            fs::canonicalize(canonical).unwrap()
        );
        assert!(!root_owned_runtime_path(spec, &through_writable));
        let directory = tempfile::tempdir().unwrap();
        let alias = directory.path().join("alias");
        std::os::unix::fs::symlink("/bin", &alias).unwrap();
        let through_alias = alias.join("sh");
        assert!(fs::metadata(&through_alias).unwrap().is_file());
        assert!(!root_owned_runtime_path(spec, &through_alias));
        let copy = directory.path().join("sh");
        fs::copy(canonical, &copy).unwrap();
        assert!(!root_owned_runtime_path(spec, &copy));
    }

    /// `os_owned_runtime` admits a platform only when both helpers pass on
    /// the configured and on the resolved path.
    #[test]
    fn one_inadmissible_helper_path_withholds_the_whole_runtime() {
        let loaded = checkout_policy();
        let policy = &loaded.policy.preexec.os_owned_runtime;
        let system = host_identity().system;
        let paths = policy.platforms.get(&system).expect("host platform");
        assert!(os_owned_runtime(policy, &system).is_some(), "host runtime");
        let tmp = writable_root_owned_directory();
        let escape = if cfg!(target_os = "macos") {
            "../.."
        } else {
            ".."
        };
        let directory = tempfile::tempdir().unwrap();
        let alias = directory.path().join("alias");
        std::os::unix::fs::symlink(Path::new(&paths.python).parent().unwrap(), &alias).unwrap();
        let python_name = Path::new(&paths.python).file_name().unwrap();
        for (python, git) in [
            (
                format!("{}/{escape}{}", tmp.display(), paths.python),
                paths.git.clone(),
            ),
            (
                paths.python.clone(),
                format!("{}/{escape}{}", tmp.display(), paths.git),
            ),
            (
                alias.join(python_name).to_string_lossy().into_owned(),
                paths.git.clone(),
            ),
        ] {
            let mut platforms = serde_json::Map::new();
            platforms.insert(
                system.clone(),
                serde_json::json!({"python": python, "git": git}),
            );
            let spec: OsOwnedRuntime = serde_json::from_value(serde_json::json!({
                "platforms": platforms,
                "owner_uid": policy.owner_uid,
                "forbidden_mode_bits": policy.forbidden_mode_bits,
                "blocking_reason": policy.blocking_reason,
            }))
            .unwrap();
            assert!(
                os_owned_runtime(&spec, &system).is_none(),
                "{python} / {git}"
            );
        }
    }

    #[test]
    fn unknown_system_has_no_runtime() {
        let loaded = checkout_policy();
        assert!(os_owned_runtime(&loaded.policy.preexec.os_owned_runtime, "Plan9").is_none());
    }
}
