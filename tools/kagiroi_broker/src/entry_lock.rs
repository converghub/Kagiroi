//! Standard-entry self check of the installed binary (plan §4.1, §12.31).
//!
//! `scripts/kagiroi_broker_install.py` builds `kagiroi-broker` with the
//! `standard-entry` feature through broker-free `cargo install` into the
//! checkout's `out/broker` (no storage lifecycle kind reclaims it) and writes
//! the per-checkout lock `out/broker/entry-lock.v1.json`.  The release bytes
//! depend on the toolchain, host, SDK and dependency registry paths, so one
//! committed digest cannot be required of every checkout and host: the
//! committed part is the contract
//! `xtask/support/broker-entry.v1.json` (compiled in here and read by the
//! installer), and the digest lives in the checkout's own lock.
//!
//! Only a binary built with the feature calls [`check_running`]; it does so
//! after repository discovery and before its first effect (the source
//! generation query, the check-instructions delegate or a flight).  It
//! requires the exact entry path inside the discovered checkout, a private
//! lock that names that checkout and entry, its own sha256 equal to the lock,
//! and `git ls-tree -z HEAD -- <source inputs>` byte-identical to install
//! time.  Every other state is a typed block (exit 78) that names the lock;
//! nothing falls back to another binary, a PATH lookup or the bash broker.
//! Development builds without the feature (tests,
//! the Cargo artifact dependency) are not the standard entry and never claim
//! the lock.
//!
//! The lock and this check are diagnostic: no acceptance, release proof or
//! authority follows from them.

use crate::{fsio, gitio::Git, protected_data as data};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The committed contract shared with `scripts/kagiroi_broker_install.py`
/// (relative to this file: the build records no checkout location, #195).
pub const CONTRACT_JSON: &str = include_str!("../../../xtask/support/broker-entry.v1.json");
pub const STAGE: &str = "standard_entry";
const MAX_LOCK_BYTES: usize = 64 * 1024;
const LOCK_KEYS: &[&str] = &[
    "schema",
    "contract",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
    "checkout_root",
    "entry",
    "binary_sha256",
    "binary_size",
    "source",
    "toolchain",
    "build",
];
const SOURCE_KEYS: &[&str] = &["head", "inputs", "ls_tree_sha256"];

/// The fields of the committed contract the check uses.
#[derive(Debug, Clone)]
pub struct Contract {
    pub entry: String,
    pub lock: String,
    pub lock_schema: String,
    pub lock_contract: String,
    pub source_inputs: Vec<String>,
    pub build_profile: Value,
    package: String,
    binary: String,
    features: Vec<String>,
    install_root: String,
    pub exit_code: i32,
    reasons: BTreeMap<String, String>,
}

impl Contract {
    /// The compiled-in contract.  Its shape is a unit test, so a parse
    /// failure here is a build defect, reported as an invalid lock.
    pub fn compiled() -> Option<Self> {
        Self::parse(CONTRACT_JSON.as_bytes())
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value = data::unique_json(bytes).ok()?;
        let text = |key: &str| value[key].as_str().map(str::to_string);
        if value["schema"] != "kagiroi.build_broker.entry_contract.v1"
            || value["acceptance_eligible"] != false
            || value["release_proof"] != false
            || value["direct_merge"] != false
        {
            return None;
        }
        let entry = text("entry")?;
        let lock = text("lock")?;
        let install_root = text("install_root")?;
        let build_profile = value["build_profile"].clone();
        let package = text("package")?;
        let binary = text("binary")?;
        let features: Vec<String> = serde_json::from_value(value["features"].clone()).ok()?;
        if !relative(&entry)
            || !relative(&lock)
            || !Path::new(&entry).starts_with(&install_root)
            || !Path::new(&lock).starts_with(&install_root)
            || package != "kagiroi_broker"
            || binary != "kagiroi-broker"
            || features != ["standard-entry"]
            || !valid_profile(&build_profile)
        {
            return None;
        }
        let source_inputs: Vec<String> = serde_json::from_value(value["source_inputs"].clone())
            .ok()
            .filter(|inputs: &Vec<String>| {
                !inputs.is_empty() && inputs.iter().all(|input| relative(input))
            })?;
        let reasons: BTreeMap<String, String> =
            serde_json::from_value(value["reasons"].clone()).ok()?;
        let exit_code = i32::try_from(value["exit_code"].as_u64()?).ok()?;
        let contract = Self {
            entry,
            lock,
            lock_schema: text("lock_schema")?,
            lock_contract: text("lock_contract")?,
            source_inputs,
            build_profile,
            package,
            binary,
            features,
            install_root,
            exit_code,
            reasons,
        };
        REASON_KEYS
            .iter()
            .all(|key| contract.reasons.contains_key(*key))
            .then_some(contract)
            .filter(|contract| contract.reasons.len() == REASON_KEYS.len() && exit_code != 0)
    }

    /// The blocking reason of `key` (one of [`REASON_KEYS`]).
    pub fn reason(&self, key: &str) -> &str {
        self.reasons
            .get(key)
            .map(String::as_str)
            .unwrap_or("broker_entry_lock_invalid")
    }

    /// `git ls-tree -z HEAD -- <source inputs>`.
    pub fn ls_tree_args(&self) -> Vec<&str> {
        let mut args = vec!["ls-tree", "-z", "HEAD", "--"];
        args.extend(self.source_inputs.iter().map(String::as_str));
        args
    }

    fn build_identity(&self, target: &str) -> Value {
        let profile = &self.build_profile;
        let name = profile["name"].as_str().unwrap();
        let mut argv: Vec<String> = [
            "install",
            "--path",
            &format!("tools/{}", self.package),
            "--locked",
            "--profile",
            name,
            "--target",
            target,
            "--target-dir",
            "out/cargo",
            "--features",
            &self.features.join(","),
            "--bin",
            &self.binary,
            "--root",
            &self.install_root,
            "--force",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let mut setting = |prefix: &str, key: &str, value: &Value| {
            argv.extend([
                "--config".into(),
                format!("{prefix}.{key}={}", fsio::canonical_json(value)),
            ]);
        };
        let prefix = format!("profile.{name}");
        let settings: BTreeMap<String, Value> =
            serde_json::from_value(profile["settings"].clone()).unwrap();
        for (key, value) in &settings {
            setting(&prefix, key, value);
        }
        for (key, value) in &settings {
            if !["lto", "panic", "rpath"].contains(&key.as_str()) {
                setting(&format!("{prefix}.package.{}", self.package), key, value);
            }
        }
        let overrides: BTreeMap<String, BTreeMap<String, Value>> =
            serde_json::from_value(profile["package_overrides"].clone()).unwrap();
        for (package, settings) in overrides {
            for (key, value) in settings {
                setting(
                    &format!("{prefix}.package.{}", fsio::canonical_json(&json!(package))),
                    &key,
                    &value,
                );
            }
        }
        json!({"argv":argv,"features":self.features,"profile":name,"profile_contract":profile,
            "profile_contract_sha256":fsio::sha256_label(fsio::canonical_json(profile).as_bytes()),
            "target":target,"rustflags":profile["rustflags"]})
    }
}

fn valid_profile(profile: &Value) -> bool {
    let settings = &profile["settings"];
    data::keys(
        profile,
        &[
            "name",
            "inherits",
            "settings",
            "package_overrides",
            "rustflags",
        ],
    ) && profile["name"] == "broker-entry"
        && profile["inherits"] == "release"
        && profile["rustflags"] == json!([])
        && data::keys(
            settings,
            &[
                "opt-level",
                "debug",
                "split-debuginfo",
                "strip",
                "debug-assertions",
                "overflow-checks",
                "lto",
                "panic",
                "incremental",
                "codegen-units",
                "rpath",
            ],
        )
        && settings["opt-level"].as_u64().is_some_and(|v| v <= 3)
        && settings["codegen-units"]
            .as_u64()
            .is_some_and(|v| (1..=256).contains(&v))
        && settings["debug"] == 0
        && settings["split-debuginfo"] == "off"
        && settings["strip"] == "none"
        && settings["lto"] == "off"
        && settings["panic"] == "abort"
        && [
            "debug-assertions",
            "overflow-checks",
            "incremental",
            "rpath",
        ]
        .iter()
        .all(|k| settings[k] == false)
        && profile["package_overrides"] == json!({"sha2@0.10.8":{"opt-level":3}})
}

fn native_target(toolchain: &Value) -> Option<&str> {
    let mut values = toolchain["rustc"]
        .as_str()?
        .lines()
        .filter_map(|line| line.strip_prefix("host: "));
    let target = values.next()?;
    if values.next().is_some()
        || target.len() > 128
        || !target
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
        || !target.starts_with(&format!("{}-", std::env::consts::ARCH))
        || !(cfg!(target_os = "macos") && target.ends_with("-apple-darwin")
            || cfg!(target_os = "linux") && target.contains("-linux-"))
    {
        return None;
    }
    Some(target)
}

/// Reason keys every contract defines.
pub const REASON_KEYS: &[&str] = &[
    "path_invalid",
    "lock_missing",
    "lock_invalid",
    "binary_digest_mismatch",
    "checkout_mismatch",
    "source_unavailable",
    "source_stale",
];

fn relative(path: &str) -> bool {
    let path = Path::new(path);
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

/// Why the running binary is not the checkout's standard entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub key: &'static str,
    pub detail: Value,
}

fn block(key: &'static str, detail: Value) -> Block {
    Block { key, detail }
}

/// The checkout an executable at `exe` belongs to, when `exe` is exactly
/// `<checkout>/<entry>`.
pub fn checkout_of(contract: &Contract, exe: &Path) -> Option<PathBuf> {
    let entry = Path::new(&contract.entry);
    if !exe.is_absolute() || !exe.ends_with(entry) {
        return None;
    }
    let mut checkout = exe.to_path_buf();
    for _ in entry.components() {
        checkout.pop();
    }
    (checkout.join(entry) == exe).then_some(checkout)
}

fn read_lock(contract: &Contract, checkout: &Path) -> Result<Value, Block> {
    let path = checkout.join(&contract.lock);
    let detail = json!({"lock": path});
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(block("lock_missing", detail));
        }
        Err(_) => return Err(block("lock_invalid", detail)),
        Ok(metadata) if metadata.mode() & 0o022 != 0 => {
            return Err(block("lock_invalid", detail));
        }
        Ok(_) => {}
    }
    let bytes = fsio::stable_read(&path, MAX_LOCK_BYTES, &[1], None)
        .map_err(|_| block("lock_invalid", detail.clone()))?;
    let lock = data::unique_json(&bytes).map_err(|_| block("lock_invalid", detail.clone()))?;
    if valid_lock(contract, checkout, &lock) {
        Ok(lock)
    } else {
        Err(block("lock_invalid", detail))
    }
}

/// The exact lock form of `checkout` under `contract`: what [`verify`]
/// accepts before it hashes the executable and lists the sources. A broker
/// entry placed from a verified origin ([`crate::prebuilt::broker_entry`])
/// is given only a lock of this same form.
pub fn valid_lock(contract: &Contract, checkout: &Path, lock: &Value) -> bool {
    let inputs: Option<Vec<String>> = serde_json::from_value(lock["source"]["inputs"].clone()).ok();
    let digest = |value: &Value| {
        value
            .as_str()
            .and_then(|text| text.strip_prefix("sha256:"))
            .is_some_and(data::hex64)
    };
    data::keys(lock, LOCK_KEYS)
        && data::keys(&lock["source"], SOURCE_KEYS)
        && lock["schema"] == contract.lock_schema.as_str()
        && lock["contract"] == contract.lock_contract.as_str()
        && lock["role"] == "diagnostic_fallback"
        && lock["acceptance_eligible"] == false
        && lock["release_proof"] == false
        && lock["direct_merge"] == false
        && lock["entry"] == contract.entry.as_str()
        && lock["checkout_root"].as_str() == checkout.to_str()
        && digest(&lock["binary_sha256"])
        && lock["binary_size"].is_u64()
        && digest(&lock["source"]["ls_tree_sha256"])
        && inputs.as_ref() == Some(&contract.source_inputs)
        && native_target(&lock["toolchain"])
            .is_some_and(|target| lock["build"] == contract.build_identity(target))
}

/// Checks the executable `exe` (canonical) against the lock of the
/// discovered checkout `repo_root`; `listing` runs the source listing only
/// after every file check has passed.
pub fn verify(
    contract: &Contract,
    exe: &Path,
    repo_root: &Path,
    listing: impl FnOnce() -> Option<Vec<u8>>,
) -> Result<(), Block> {
    let Some(checkout) = checkout_of(contract, exe) else {
        return Err(block(
            "path_invalid",
            json!({"executable": exe, "entry": contract.entry}),
        ));
    };
    if checkout != repo_root {
        return Err(block(
            "checkout_mismatch",
            json!({"entry_checkout": checkout, "repository": repo_root}),
        ));
    }
    let lock = read_lock(contract, &checkout)?;
    let executable = fs::symlink_metadata(exe)
        .ok()
        .filter(|metadata| {
            metadata.is_file() && metadata.uid() == fsio::uid() && metadata.mode() & 0o022 == 0
        })
        .ok_or_else(|| block("path_invalid", json!({"executable": exe})))?;
    let observed = fsio::hash_file(exe)
        .map(|hex| format!("sha256:{hex}"))
        .map_err(|_| block("binary_digest_mismatch", json!({"executable": exe})))?;
    if observed != lock["binary_sha256"].as_str().unwrap_or_default()
        || Some(executable.size()) != lock["binary_size"].as_u64()
    {
        return Err(block(
            "binary_digest_mismatch",
            json!({"executable": exe, "expected": lock["binary_sha256"], "observed": observed}),
        ));
    }
    let Some(listing) = listing() else {
        return Err(block("source_unavailable", json!({})));
    };
    let observed = fsio::sha256_label(&listing);
    if observed
        != lock["source"]["ls_tree_sha256"]
            .as_str()
            .unwrap_or_default()
    {
        return Err(block(
            "source_stale",
            json!({
                "expected": lock["source"]["ls_tree_sha256"],
                "observed": observed,
                "installed_head": lock["source"]["head"],
            }),
        ));
    }
    Ok(())
}

/// [`verify`] for the running process, with the scrubbed OS git of the
/// discovered checkout.
pub fn check_running(git: &Git, repo_root: &Path) -> Result<(), (Contract, Block)> {
    let Some(contract) = Contract::compiled() else {
        let fallback = Contract {
            entry: String::new(),
            lock: String::new(),
            lock_schema: String::new(),
            lock_contract: String::new(),
            source_inputs: Vec::new(),
            build_profile: Value::Null,
            package: String::new(),
            binary: String::new(),
            features: Vec::new(),
            install_root: String::new(),
            exit_code: 78,
            reasons: BTreeMap::new(),
        };
        return Err((
            fallback,
            block("lock_invalid", json!({"contract": "invalid"})),
        ));
    };
    let exe = std::env::current_exe()
        .ok()
        .and_then(|path| fs::canonicalize(path).ok())
        .unwrap_or_default();
    let args = contract.ls_tree_args();
    verify(&contract, &exe, repo_root, || git.stdout(repo_root, &args)).map_err(|b| (contract, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        exe: PathBuf,
        contract: Contract,
    }

    const LISTING: &[u8] = b"040000 tree 0123\ttools/kagiroi_broker/src\0";

    fn lock(fixture: &Fixture) -> Value {
        let payload = fs::read(&fixture.exe).unwrap();
        let target = format!(
            "{}-{}",
            std::env::consts::ARCH,
            if cfg!(target_os = "macos") {
                "apple-darwin"
            } else {
                "unknown-linux-gnu"
            }
        );
        json!({
            "schema": "kagiroi.build_broker.entry_lock.v1",
            "contract": "KagiroiBrokerEntryLockV1",
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
            "checkout_root": fixture.root,
            "entry": fixture.contract.entry,
            "binary_sha256": fsio::sha256_label(&payload),
            "binary_size": payload.len(),
            "source": {
                "head": "0".repeat(40),
                "inputs": fixture.contract.source_inputs,
                "ls_tree_sha256": fsio::sha256_label(LISTING),
            },
            "toolchain": {"cargo": "cargo", "rustc": format!("rustc fixture\nhost: {target}\n")},
            "build": fixture.contract.build_identity(&target),
        })
    }

    fn write_lock(fixture: &Fixture, value: &Value) {
        let path = fixture.root.join(&fixture.contract.lock);
        let _ = fs::remove_file(&path);
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("checkout");
        let contract = Contract::compiled().expect("compiled contract");
        let exe = root.join(&contract.entry);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"\x7fELF binary bytes").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let fixture = Fixture {
            _dir: dir,
            root,
            exe,
            contract,
        };
        write_lock(&fixture, &lock(&fixture));
        fixture
    }

    fn check(fixture: &Fixture, listing: Option<&[u8]>) -> Result<(), &'static str> {
        verify(&fixture.contract, &fixture.exe, &fixture.root, || {
            listing.map(<[u8]>::to_vec)
        })
        .map_err(|block| block.key)
    }

    #[test]
    fn compiled_contract_is_valid_and_matches_the_policy_schema_inputs() {
        let contract = Contract::compiled().expect("contract parses");
        assert_eq!(contract.entry, "out/broker/bin/kagiroi-broker");
        assert_eq!(contract.exit_code, 78);
        assert!(
            contract
                .source_inputs
                .contains(&"tools/kagiroi_broker/src".to_string())
        );
        for path in [
            "crates/autogenesis_core/Cargo.toml",
            "crates/autogenesis_core/src",
            "crates/kagiroi_task_runtime/src/supervisor_tree.py",
        ] {
            assert!(contract.source_inputs.contains(&path.to_string()), "{path}");
        }
        assert!(
            contract
                .source_inputs
                .contains(&"xtask/support/broker-policy.v1.schema.json".to_string())
        );
        for key in REASON_KEYS {
            assert!(contract.reason(key).starts_with("broker_entry_"));
        }
        let mut sorted = contract.source_inputs.clone();
        sorted.sort();
        assert_eq!(sorted, contract.source_inputs);
    }

    #[test]
    fn installed_entry_with_matching_lock_passes() {
        let fixture = fixture();
        assert_eq!(check(&fixture, Some(LISTING)), Ok(()));
    }

    #[test]
    fn every_mismatch_is_a_typed_block() {
        let fixture = fixture();
        // Not at the entry path.
        let elsewhere = fixture.root.join("out/cargo/release/kagiroi-broker");
        assert_eq!(
            verify(&fixture.contract, &elsewhere, &fixture.root, || None).map_err(|b| b.key),
            Err("path_invalid")
        );
        // Another checkout's entry.
        assert_eq!(
            verify(
                &fixture.contract,
                &fixture.exe,
                &fixture.root.join("other"),
                || None
            )
            .map_err(|b| b.key),
            Err("checkout_mismatch")
        );
        // Source listing failure and drift.
        assert_eq!(check(&fixture, None), Err("source_unavailable"));
        assert_eq!(check(&fixture, Some(b"changed")), Err("source_stale"));
        // Binary bytes changed after install.
        fs::write(&fixture.exe, b"\x7fELF binary bytez").unwrap();
        assert_eq!(
            check(&fixture, Some(LISTING)),
            Err("binary_digest_mismatch")
        );
        write_lock(&fixture, &lock(&fixture));
        assert_eq!(check(&fixture, Some(LISTING)), Ok(()));
        // Group-writable binary.
        fs::set_permissions(&fixture.exe, fs::Permissions::from_mode(0o775)).unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Err("path_invalid"));
        fs::set_permissions(&fixture.exe, fs::Permissions::from_mode(0o755)).unwrap();
        // Lock missing, unprotected, linked, malformed or rebound.
        let path = fixture.root.join(&fixture.contract.lock);
        fs::remove_file(&path).unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Err("lock_missing"));
        write_lock(&fixture, &lock(&fixture));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o620)).unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Err("lock_invalid"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = fixture.root.join("second-link");
        fs::hard_link(&path, &link).unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Err("lock_invalid"));
        fs::remove_file(&link).unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Ok(()));
        let base = lock(&fixture);
        let mutations: Vec<Box<dyn Fn(&mut Value)>> = vec![
            Box::new(|v| v["build"]["profile"] = json!("release")),
            Box::new(|v| v["build"]["profile_contract"]["settings"]["panic"] = json!("unwind")),
            Box::new(|v| {
                v["build"]["profile_contract_sha256"] =
                    json!("sha256:".to_owned() + &"0".repeat(64))
            }),
            Box::new(|v| v["build"]["target"] = json!("aarch64-unknown-none")),
            Box::new(|v| v["build"]["rustflags"] = json!(["-Cpanic=unwind"])),
            Box::new(|v| {
                v["build"]["argv"].as_array_mut().unwrap().pop();
            }),
            Box::new(|v| v["acceptance_eligible"] = json!(true)),
            Box::new(|v| v["checkout_root"] = json!("/elsewhere")),
            Box::new(|v| v["entry"] = json!("out/broker/bin/other")),
            Box::new(|v| v["binary_sha256"] = json!("sha256:1234")),
            Box::new(|v| v["source"]["inputs"] = json!(["Cargo.lock"])),
            Box::new(|v| v["source"]["extra"] = json!(1)),
            Box::new(|v| v["unknown"] = json!(1)),
            Box::new(|v| v["schema"] = json!("kagiroi.build_broker.entry_lock.v2")),
            Box::new(|v| {
                v.as_object_mut().unwrap().remove("toolchain");
            }),
        ];
        for mutate in mutations {
            let mut candidate = base.clone();
            mutate(&mut candidate);
            write_lock(&fixture, &candidate);
            assert_eq!(
                check(&fixture, Some(LISTING)),
                Err("lock_invalid"),
                "{candidate}"
            );
        }
        fs::write(&path, b"{\"schema\":1,\"schema\":2}").unwrap();
        assert_eq!(check(&fixture, Some(LISTING)), Err("lock_invalid"));
    }

    #[test]
    fn listing_runs_only_after_the_file_checks() {
        let fixture = fixture();
        fs::write(&fixture.exe, b"tampered").unwrap();
        let mut called = false;
        let result = verify(&fixture.contract, &fixture.exe, &fixture.root, || {
            called = true;
            Some(LISTING.to_vec())
        });
        assert_eq!(result.map_err(|b| b.key), Err("binary_digest_mismatch"));
        assert!(!called);
    }

    #[test]
    fn contract_rejects_unsafe_or_incomplete_shapes() {
        let base: Value = serde_json::from_str(CONTRACT_JSON).unwrap();
        let mutations: Vec<Box<dyn Fn(&mut Value)>> = vec![
            Box::new(|v| v["build_profile"]["name"] = json!("release")),
            Box::new(|v| v["build_profile"]["settings"]["panic"] = json!("unwind")),
            Box::new(|v| v["build_profile"]["settings"]["codegen-units"] = json!(0)),
            Box::new(|v| {
                v["build_profile"]["package_overrides"]["sha2@0.10.8"]["opt-level"] = json!(0)
            }),
            Box::new(|v| v["entry"] = json!("/abs/kagiroi-broker")),
            Box::new(|v| v["entry"] = json!("out/cargo/release/kagiroi-broker")),
            Box::new(|v| v["lock"] = json!("../lock.json")),
            Box::new(|v| v["source_inputs"] = json!([])),
            Box::new(|v| {
                v["reasons"].as_object_mut().unwrap().remove("source_stale");
            }),
            Box::new(|v| v["exit_code"] = json!(0)),
            Box::new(|v| v["release_proof"] = json!(true)),
        ];
        assert!(Contract::parse(&serde_json::to_vec(&base).unwrap()).is_some());
        for mutate in mutations {
            let mut candidate = base.clone();
            mutate(&mut candidate);
            assert!(
                Contract::parse(&serde_json::to_vec(&candidate).unwrap()).is_none(),
                "{candidate}"
            );
        }
    }
}
