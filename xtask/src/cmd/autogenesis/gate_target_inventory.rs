//! Trusted filesystem observation of one Cargo package's complete default
//! target inventory. Unrecognised inputs retain the full-package obligation.
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const PACKAGE: &str = "crates/kagiroi_contract_checks";
pub(super) const MANIFEST_SHA: &str =
    "dc102c15edbc7a6bc4034a4b588497873a5af75c1abc69ced4b33283ddd42a8b";
const TARGETS: &[&str] = &["broker_policy_v1.rs", "power_controller_retirement.rs"];
type Identity = (u64, u64, u64, u32, u64, i64, i64, i64, i64);
fn identity(m: &Metadata) -> Identity {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mode(),
        m.nlink(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

/// No deserialization or candidate-supplied target list can construct this.
pub(super) struct AuditedPair {
    _private: (),
}
impl AuditedPair {
    pub(super) fn observe(root: &Path) -> Result<Self, &'static str> {
        let root = fs::canonicalize(root).map_err(|_| "TARGET_INVENTORY_ROOT_UNAVAILABLE")?;
        let mut directories = Vec::new();
        for relative in ["crates", PACKAGE, "crates/kagiroi_contract_checks/tests"] {
            let path = root.join(relative);
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)
                .map_err(|_| "TARGET_INVENTORY_DIRECTORY_UNAVAILABLE")?;
            let meta = file
                .metadata()
                .map_err(|_| "TARGET_INVENTORY_DIRECTORY_UNAVAILABLE")?;
            if !meta.is_dir() {
                return Err("TARGET_INVENTORY_DIRECTORY_INVALID");
            }
            directories.push((path, file, identity(&meta)));
        }
        let manifest = root.join(PACKAGE).join("Cargo.toml");
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&manifest)
            .map_err(|_| "TARGET_INVENTORY_MANIFEST_UNAVAILABLE")?;
        let before = file
            .metadata()
            .map_err(|_| "TARGET_INVENTORY_MANIFEST_UNAVAILABLE")?;
        if !before.is_file() || before.nlink() != 1 || before.len() > 8192 {
            return Err("TARGET_INVENTORY_MANIFEST_INVALID");
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(8193)
            .read_to_end(&mut bytes)
            .map_err(|_| "TARGET_INVENTORY_MANIFEST_UNAVAILABLE")?;
        if format!("{:x}", Sha256::digest(&bytes)) != MANIFEST_SHA {
            return Err("TARGET_INVENTORY_MANIFEST_UNAUDITED");
        }
        let absent = ["build.rs", "src", "examples", "benches"];
        for relative in absent {
            match fs::symlink_metadata(root.join(PACKAGE).join(relative)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err("TARGET_INVENTORY_EXTRA_DEFAULT_TARGET"),
            }
        }
        let mut targets = Vec::new();
        for entry in fs::read_dir(root.join(PACKAGE).join("tests"))
            .map_err(|_| "TARGET_INVENTORY_TESTS_UNAVAILABLE")?
        {
            if targets.len() >= TARGETS.len() {
                return Err("TARGET_INVENTORY_UNKNOWN_TEST_TARGET");
            }
            let entry = entry.map_err(|_| "TARGET_INVENTORY_TESTS_UNAVAILABLE")?;
            let kind = entry
                .file_type()
                .map_err(|_| "TARGET_INVENTORY_TESTS_UNAVAILABLE")?;
            if !kind.is_file() {
                return Err("TARGET_INVENTORY_UNKNOWN_TEST_TARGET");
            }
            targets.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "TARGET_INVENTORY_UNKNOWN_TEST_TARGET")?,
            );
        }
        targets.sort();
        if targets != TARGETS {
            return Err("TARGET_INVENTORY_UNKNOWN_TEST_TARGET");
        }
        recheck_file(&manifest, &file, identity(&before))?;
        for (path, file, before) in directories {
            recheck_file(&path, &file, before)?;
        }
        Ok(Self { _private: () })
    }

    pub(super) fn record(&self) -> serde_json::Value {
        serde_json::json!({"schema":"kagiroi.autogenesis.contract_checks_targets.v1",
            "observer":"trusted_planner_filesystem","manifest_sha256":format!("sha256:{MANIFEST_SHA}"),
            "default_integration_targets":TARGETS,"other_default_targets_absent":true,
            "mapping":"all tests in both targets; no test-name filtering",
            "acceptance_eligible":false,"release_proof":false})
    }
}
fn recheck_file(path: &Path, file: &File, before: Identity) -> Result<(), &'static str> {
    if file.metadata().map(|m| identity(&m)).ok() != Some(before)
        || fs::symlink_metadata(path).map(|m| identity(&m)).ok() != Some(before)
    {
        return Err("TARGET_INVENTORY_CHANGED");
    }
    Ok(())
}
