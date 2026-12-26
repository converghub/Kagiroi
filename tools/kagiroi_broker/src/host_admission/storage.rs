//! Task storage ownership transported by the exact RAM owner capability.
//! These checks establish shape and physical path identity only. They never
//! replace the runtime's primary reservation or complete-consumer-index check.
use super::{data, invalid};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskStorageContext {
    pub store_root: PathBuf,
    pub store_device: u64,
    pub store_inode: u64,
    pub task_id: String,
    pub reservation_generation: u64,
    pub owner_nonce: String,
    pub ledger_revision: u64,
    pub lane_path: PathBuf,
    pub lane_device: u64,
    pub lane_inode: u64,
    pub lane_lease_generation: u64,
    pub lane_lease_sha256: String,
}
impl TaskStorageContext {
    /// Shape check shared with the Task runtime's own reservation nonce.
    pub fn owner_nonce_valid(nonce: &str) -> bool {
        reservation_nonce(nonce)
    }
    pub(super) fn validate_transport(&self, repo: &Path) -> io::Result<()> {
        if self.lane_path != repo
            || self.task_id.len() != 69
            || !self.task_id.strip_prefix("task-").is_some_and(data::hex64)
            || !reservation_nonce(&self.owner_nonce)
            || !data::hex64(&self.lane_lease_sha256)
            || self.reservation_generation == 0
            || self.lane_lease_generation == 0
            || self.ledger_revision == 0
        {
            return Err(invalid("host_admission_storage_context_invalid"));
        }
        for (path, device, inode) in [
            (&self.store_root, self.store_device, self.store_inode),
            (&self.lane_path, self.lane_device, self.lane_inode),
        ] {
            data::Directory::protected(path)?;
            let metadata = fs::symlink_metadata(path)?;
            if !path.is_absolute() || metadata.dev() != device || metadata.ino() != inode {
                return Err(invalid("host_admission_storage_context_identity_changed"));
            }
        }
        Ok(())
    }
}

/// The Task storage reservation's own owner nonce grammar
/// (`kagiroi_task_runtime::reservation`: `<pid>-<unix_ms>-<sequence>`, each a
/// decimal u64 without sign or leading zero, pid nonzero). This is shape only;
/// the store ledger lookup remains the authority for the current owner.
pub(super) fn reservation_nonce(nonce: &str) -> bool {
    let parts: Vec<&str> = nonce.split('-').collect();
    nonce.len() <= 64
        && parts.len() == 3
        && parts.iter().enumerate().all(|(index, part)| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u64>().is_ok_and(|v| index != 0 || v != 0)
        })
}

/// Only the command bound to the verified Active can identify maintenance.
/// It still needs all ordinary execution, identity and RAM checks.
pub(super) fn relief_command(_repo: &Path, command: &serde_json::Value) -> bool {
    let Some(args) = command.as_array().and_then(|argv| {
        argv.iter()
            .map(serde_json::Value::as_str)
            .collect::<Option<Vec<_>>>()
    }) else {
        return false;
    };
    let Some((program, tail)) = args.split_first() else {
        return true; // guard scan, no child
    };
    if *program == "cargo" {
        if matches!(
            tail,
            ["clean"] | ["clean", "--target-dir", "out/cargo"] | ["clean", "-p" | "--package", _]
        ) {
            return true;
        }
    } else if matches!(
        *program,
        "python3"
            | "/usr/bin/python3"
            | "/Library/Developer/CommandLineTools/usr/bin/python3"
            | "/Applications/Xcode.app/Contents/Developer/usr/bin/python3"
    ) {
        let words = match tail {
            ["-I", "-S", "-B", words @ ..] | ["-I", "-S", words @ ..] => words,
            ["-B", "scripts/kagiroi_storage_budget.py", ..] => return true,
            _ => return false,
        };
        if matches!(
            words,
            [
                "scripts/kagiroi_storage_lifecycle.py",
                "plan" | "apply" | "maintain" | "reclaim-released-cargo" | "enable" | "disable",
                ..
            ] | ["scripts/kagiroi_storage_budget.py", ..]
                | [
                    "scripts/kagiroi_parallel_workspace.py",
                    "release" | "status",
                    ..
                ]
                | [
                    "scripts/kagiroi_host_ram_release.py",
                    "status" | "release" | "release-lost",
                    ..
                ]
                | ["scripts/kagiroi_dev_cycle.py", "doctor", ..]
        ) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn pressure_relief_requires_the_real_command_and_operation() {
        use super::relief_command;
        use serde_json::json;
        let repo = std::path::Path::new("/fixture");
        let helper = "scripts/kagiroi_storage_lifecycle.py";
        for op in ["maintain", "plan", "apply", "reclaim-released-cargo"] {
            let cmd = json!(["/usr/bin/python3", "-I", "-S", "-B", helper, op]);
            assert!(relief_command(repo, &cmd));
        }
        assert!(relief_command(repo, &json!(["cargo", "clean"])));
        assert!(relief_command(
            repo,
            &json!(["cargo", "clean", "--target-dir", "out/cargo"])
        ));
        for cmd in [
            json!(["cargo", "build", "--package", "xtask"]),
            json!(["cargo", "test", "clean"]),
            json!(["cargo", "run", "--", "clean"]),
            json!(["cargo", "clean", "--dry-run"]),
            json!(["/tmp/python3", "-I", "-S", helper, "apply"]),
            json!(["python3", "-I", "-S", helper, "restore"]),
            json!(["python3", "-I", "-S", "elsewhere.py", "maintain"]),
            json!(["python3", "-c", "build()", helper, "maintain"]),
            json!(["/bin/sh", "-I", "-S", helper, "maintain"]),
            json!([null]),
            json!(null),
        ] {
            assert!(!relief_command(repo, &cmd), "{cmd}");
        }
    }

    use super::reservation_nonce;

    #[test]
    fn transport_accepts_only_the_runtime_reservation_nonce_grammar() {
        // Observed in the first managed real Task (B n1-managed01).
        assert!(reservation_nonce("75522-1794610457593-1"));
        assert!(reservation_nonce("1-0-0"));
        for invalid in [
            "",
            &"e".repeat(64),
            "0-1-1",
            "01-1-1",
            "1-1",
            "1-1-1-1",
            "-1-1",
            "1--1",
            "1-1-+1",
            "1-1-a",
            "1-18446744073709551616-1",
            &format!("1-1-{}", "1".repeat(70)),
        ] {
            assert!(!reservation_nonce(invalid), "{invalid:?}");
        }
    }
}
