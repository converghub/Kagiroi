//! Verifier-owned read closure for the initially audited power contract.
//!
//! The test has no runtime I/O and exactly five include_str! inputs. The
//! checker digest deliberately does not auto-update with include_str!: a new
//! implementation or include must be audited before reuse becomes eligible.
//!
//! The build graph is not pinned through whole-workspace descriptor digests
//! (an unrelated member or lock entry would make the gate unreusable). The
//! verifier instead parses and audits only what decides this test's build
//! (#195 C work 4), and refuses anything it does not recognise:
//! - `Cargo.lock`: the resolved subgraph reachable from the one path package
//!   `kagiroi_contract_checks` must equal [`AUDITED_LOCK_SUBGRAPH`] (names,
//!   versions, crates.io source, checksums and edges). Lock entries outside
//!   that subgraph are not inputs of this build; a change inside it is an
//!   unaudited build graph.
//! - `Cargo.toml`: only the keys Cargo reads for this package's test build
//!   form the key (resolver, `workspace.package`, `workspace.lints`, profiles
//!   `dev` and `test`). The member list must name the package and is
//!   otherwise excluded together with `workspace.metadata` and
//!   `workspace.dependencies` (the package manifest may not inherit one).
//!   `patch`, `replace`, a root package, custom profile inheritance or any
//!   other key is refused.
//! - The package manifest and `.cargo/config.toml` stay byte inputs of the key
//!   and must additionally pass a structural audit (no build script, target
//!   declarations, path/git dependencies, wrapper, include, env, host
//!   rustflags or unknown key).
//! Workspace loadability of unselected members is not proven by a reuse; the
//! changed paths that could break it select fresh workspace-level gates.
use super::{POWER_CONTRACT, Refusal, ReuseResult, require_digest, sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::fs::{File, Metadata, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub(super) const CHECKER: &str =
    "crates/kagiroi_contract_checks/tests/power_controller_retirement.rs";
pub(super) const MANIFEST: &str = "crates/kagiroi_contract_checks/Cargo.toml";
const CHECKER_SHA: &str = "sha256:254ae1166abd0bad4aec60cd716dfa40a9b5bd0ecccb9bee182ced2d9441fa1b";
pub(super) const WORKSPACE_MANIFEST: &str = "Cargo.toml";
pub(super) const LOCK: &str = "Cargo.lock";
pub(super) const CONFIG: &str = ".cargo/config.toml";
const PACKAGE: &str = "kagiroi_contract_checks";
const PACKAGE_DIR: &str = "crates/kagiroi_contract_checks";
const HOST_TARGET: &str = "aarch64-apple-darwin";
const KIND_FILE: &str = "file";
const KIND_PROJECTION: &str = "cargo_workspace_projection";
const KIND_SUBGRAPH: &str = "cargo_lock_subgraph";
// Audited at integration 1d954eddd (#195 C work 4). The selected package has
// no build script, workspace/path dependencies or lib target. Its sole dev
// dependency is crates.io serde_json; Cargo.lock lists the union of optional
// edges, so the serde_derive/syn/quote/proc-macro2/unicode-ident edges appear
// even though the default-feature build does not need them. Build scripts in
// this subgraph (serde_json, serde, serde_core, zmij, quote, proc-macro2)
// consume only the captured compiler, target, sealed environment and
// Cargo-generated constants (quote/proc-macro2 probe the sealed RUSTC);
// itoa/memchr/serde_derive/syn/unicode-ident have none. The dependency-area
// loader validates crate archives against these checksums and prepared
// execution seals the unpacked bytes. Any other subgraph must fall back to
// fresh execution, even when a previous fresh execution of it succeeded.
pub(super) const AUDITED_LOCK_SUBGRAPH: &[(&str, &str, &str, &[&str])] = &[
    (
        "itoa",
        "1.0.18",
        "8f42a60cbdf9a97f5d2305f08a87dc4e09308d1276d28c869c684d7777685682",
        &[],
    ),
    (
        "kagiroi_contract_checks",
        "0.0.4",
        "",
        &["serde_json 1.0.149"],
    ),
    (
        "memchr",
        "2.8.0",
        "f8ca58f447f06ed17d5fc4043ce1b10dd205e060fb3ce5b979b8ed8e59ff3f79",
        &[],
    ),
    (
        "proc-macro2",
        "1.0.106",
        "8fd00f0bb2e90d81d1044c2b32617f68fcb9fa3bb7640c23e9c748e53fb30934",
        &["unicode-ident 1.0.24"],
    ),
    (
        "quote",
        "1.0.45",
        "41f2619966050689382d2b44f664f4bc593e129785a36d6ee376ddf37259b924",
        &["proc-macro2 1.0.106"],
    ),
    (
        "serde",
        "1.0.228",
        "9a8e94ea7f378bd32cbbd37198a4a91436180c5bb472411e48b5ec2e2124ae9e",
        &["serde_core 1.0.228", "serde_derive 1.0.228"],
    ),
    (
        "serde_core",
        "1.0.228",
        "41d385c7d4ca58e59fc732af25c3983b67ac852c1a25000afe1175de458b67ad",
        &["serde_derive 1.0.228"],
    ),
    (
        "serde_derive",
        "1.0.228",
        "d540f220d3187173da220f885ab66608367b6574e925011a9353e4badda91d79",
        &["proc-macro2 1.0.106", "quote 1.0.45", "syn 2.0.117"],
    ),
    (
        "serde_json",
        "1.0.149",
        "83fc039473c5595ace860d8c4fafa220ff474b3fc6bfdb4293327f1a37e94d86",
        &[
            "itoa 1.0.18",
            "memchr 2.8.0",
            "serde 1.0.228",
            "serde_core 1.0.228",
            "zmij 1.0.21",
        ],
    ),
    (
        "syn",
        "2.0.117",
        "e665b8803e7b1d2a727f4023456bbbbe74da67099c585258af0ad9c5013b9b99",
        &[
            "proc-macro2 1.0.106",
            "quote 1.0.45",
            "unicode-ident 1.0.24",
        ],
    ),
    (
        "unicode-ident",
        "1.0.24",
        "e6e4313cd5fcd3dad5cafa179702e2b244f760991f45397d14d4ebf38247da75",
        &[],
    ),
    (
        "zmij",
        "1.0.21",
        "b8848ee67ecc8aedbaf3e4122217aff892639231befc6a1b58d29fff4c2cabaa",
        &[],
    ),
];
pub(super) const FILES: &[&str] = &[
    CONFIG,
    LOCK,
    WORKSPACE_MANIFEST,
    "boot/build.rs",
    MANIFEST,
    CHECKER,
    "libraryOS/displayos/src/runtime/tasks/shell_loop_verify.rs",
    "libraryOS/displayos/src/runtime/tasks/tls_power_surface.rs",
    "rust-toolchain.toml",
    "xtask/src/qemu/run_parts/run_entry.rs",
];
const ABSENT: &[&str] = &[
    ".cargo/config",
    "crates/kagiroi_contract_checks/build.rs",
    "crates/kagiroi_contract_checks/src",
    "crates/kagiroi_contract_checks/tests/power_controller_retirement",
    "rust-toolchain",
];
const MEMBERSHIP: &[&str] = &[
    "crates/kagiroi_contract_checks",
    "crates/kagiroi_contract_checks/tests",
];
const AUDIT_RULES: &str = "contract-revision-3;lock=exact-audited-subgraph-from-path-root;\
    workspace=resolver+package+lints+profile.dev+profile.test,member-required,no-patch/replace/root-package/inherits;\
    license=workspace.Apache-2.0+package.workspace-required;\
    manifest=bytes+package{name,version,edition,publish,license}+lints.workspace+registry-dev-dependencies;\
    config=bytes+unstable.bindeps+build.target-dir+alias+non-host-target{linker,rustflags}";
const MAX_FILE_BYTES: u64 = 8 << 20;
const MAX_TOTAL_BYTES: u64 = 32 << 20;
const MAX_DIRECTORY_ENTRIES: usize = 128;
const MAX_LOCK_PACKAGES: usize = 4096;

fn kind_of(path: &str) -> &'static str {
    match path {
        WORKSPACE_MANIFEST => KIND_PROJECTION,
        LOCK => KIND_SUBGRAPH,
        _ => KIND_FILE,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputEntryV1 {
    pub path: String,
    pub kind: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSnapshotV1 {
    pub contract: String,
    pub contract_sha256: String,
    pub entries: Vec<InputEntryV1>,
}

impl InputSnapshotV1 {
    pub(super) fn validate(&self) -> ReuseResult<()> {
        if self.contract != POWER_CONTRACT || self.contract_sha256 != contract_digest() {
            return Err(Refusal::NotReusableGate);
        }
        let mut expected: Vec<_> = FILES
            .iter()
            .map(|path| (*path, kind_of(path)))
            .chain(ABSENT.iter().map(|path| (*path, "absent")))
            .chain(
                MEMBERSHIP
                    .iter()
                    .map(|path| (*path, "directory_membership")),
            )
            .collect();
        expected.sort();
        if self.entries.len() != expected.len() {
            return Err(Refusal::InvalidIdentity);
        }
        for (entry, (path, kind)) in self.entries.iter().zip(expected) {
            if entry.path != path || entry.kind != kind {
                return Err(Refusal::InvalidIdentity);
            }
            require_digest(&entry.sha256)?;
            if (kind == "absent" && entry.sha256 != sha256(b"absent"))
                || (path == CHECKER && entry.sha256 != CHECKER_SHA)
            {
                return Err(Refusal::UnauditedChecker);
            }
            // The audited subgraph is fixed; a serialized snapshot cannot
            // declare another graph. Projection/manifest/config digests are
            // key inputs produced only by the trusted capture.
            if kind == KIND_SUBGRAPH && entry.sha256 != audited_subgraph_digest() {
                return Err(Refusal::UnauditedBuildGraph);
            }
        }
        Ok(())
    }
}

/// Cannot be constructed from candidate-provided JSON. The opened source
/// root remains pinned and is used again immediately before adoption.
pub struct CapturedInputs {
    root: File,
    root_path: PathBuf,
    snapshot: InputSnapshotV1,
}

impl CapturedInputs {
    pub fn snapshot(&self) -> &InputSnapshotV1 {
        &self.snapshot
    }

    pub fn recheck(&self) -> ReuseResult<()> {
        let named = open_root(&self.root_path)?;
        let before = self
            .root
            .metadata()
            .map_err(|_| Refusal::InputUnavailable)?;
        let after = named.metadata().map_err(|_| Refusal::InputUnavailable)?;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(Refusal::InputChangedDuringRead);
        }
        let snapshot = capture_snapshot(&self.root)?;
        let final_root = open_root(&self.root_path)?
            .metadata()
            .map_err(|_| Refusal::InputUnavailable)?;
        if snapshot != self.snapshot
            || (before.dev(), before.ino()) != (final_root.dev(), final_root.ino())
        {
            return Err(Refusal::InputChangedDuringRead);
        }
        Ok(())
    }
}

pub fn capture_power_inputs(root: &Path) -> ReuseResult<CapturedInputs> {
    let pinned = open_root(root)?;
    let snapshot = capture_snapshot(&pinned)?;
    let captured = CapturedInputs {
        root: pinned,
        root_path: root.to_path_buf(),
        snapshot,
    };
    captured.recheck()?;
    Ok(captured)
}

fn contract_digest() -> String {
    // Read-closure declarations, audited implementation and exclusions all
    // participate. This is not Cargo dep-info and claims no runtime I/O proof
    // for any other test target, especially broker_policy_v1's recursive reads.
    sha256(
        &serde_json::to_vec(&(
            POWER_CONTRACT,
            FILES.iter().map(|p| (*p, kind_of(p))).collect::<Vec<_>>(),
            ABSENT,
            MEMBERSHIP,
            CHECKER_SHA,
            AUDITED_LOCK_SUBGRAPH,
            AUDIT_RULES,
            "std-only;2-tests;no-runtime-io;no-secrets;no-artifact-generation",
        ))
        .expect("fixed serializable contract"),
    )
}

fn capture_snapshot(root: &File) -> ReuseResult<InputSnapshotV1> {
    let mut entries = Vec::new();
    let mut total = 0;
    for path in FILES {
        let bytes = read_file(root, path)?;
        total += bytes.len() as u64;
        if total > MAX_TOTAL_BYTES {
            return Err(Refusal::InputBudgetExceeded);
        }
        let digest = match *path {
            WORKSPACE_MANIFEST => workspace_projection_digest(&bytes)?,
            LOCK => lock_subgraph_digest(&bytes)?,
            MANIFEST => {
                audit_package_manifest(&bytes)?;
                sha256(&bytes)
            }
            CONFIG => {
                audit_cargo_config(&bytes)?;
                sha256(&bytes)
            }
            _ => sha256(&bytes),
        };
        entries.push(InputEntryV1 {
            path: (*path).into(),
            kind: kind_of(path).into(),
            sha256: digest,
        });
    }
    for path in ABSENT {
        let (parent, name) = parent_at(root, path)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let code = unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if code == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::NotFound {
            return Err(Refusal::UnauditedChecker);
        }
        entries.push(InputEntryV1 {
            path: (*path).into(),
            kind: "absent".into(),
            sha256: sha256(b"absent"),
        });
    }
    for path in MEMBERSHIP {
        entries.push(InputEntryV1 {
            path: (*path).into(),
            kind: "directory_membership".into(),
            sha256: membership(root, path)?,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let snapshot = InputSnapshotV1 {
        contract: POWER_CONTRACT.into(),
        contract_sha256: contract_digest(),
        entries,
    };
    snapshot.validate()?;
    Ok(snapshot)
}

fn toml_table(bytes: &[u8]) -> ReuseResult<toml::Table> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .ok_or(Refusal::UnauditedBuildGraph)
}

fn only_keys(table: &toml::Table, allowed: &[&str]) -> ReuseResult<()> {
    if table.keys().all(|key| allowed.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(Refusal::UnauditedBuildGraph)
    }
}

fn sub_table<'a>(table: &'a toml::Table, key: &str) -> ReuseResult<Option<&'a toml::Table>> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Table(value)) => Ok(Some(value)),
        Some(_) => Err(Refusal::UnauditedBuildGraph),
    }
}

fn workspace_inherited(value: &toml::Value) -> bool {
    value
        .as_table()
        .is_some_and(|t| t.len() == 1 && t.get("workspace") == Some(&toml::Value::Boolean(true)))
}

/// The digest of exactly the workspace-manifest keys Cargo reads for this
/// package's `cargo test` build; refuses anything that could redirect it.
pub(super) fn workspace_projection_digest(bytes: &[u8]) -> ReuseResult<String> {
    let doc = toml_table(bytes)?;
    only_keys(&doc, &["workspace", "profile"])?;
    let workspace = sub_table(&doc, "workspace")?.ok_or(Refusal::UnauditedBuildGraph)?;
    only_keys(
        workspace,
        &[
            "members",
            "exclude",
            "default-members",
            "resolver",
            "package",
            "lints",
            "metadata",
            "dependencies",
        ],
    )?;
    if sub_table(workspace, "package")?
        .and_then(|package| package.get("license"))
        .and_then(toml::Value::as_str)
        != Some("Apache-2.0")
    {
        return Err(Refusal::UnauditedBuildGraph);
    }
    let names = |key: &str| -> ReuseResult<Vec<&str>> {
        match workspace.get(key) {
            None => Ok(Vec::new()),
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().ok_or(Refusal::UnauditedBuildGraph))
                .collect(),
            Some(_) => Err(Refusal::UnauditedBuildGraph),
        }
    };
    let members = names("members")?;
    if members.iter().filter(|m| **m == PACKAGE_DIR).count() != 1
        || names("exclude")?
            .iter()
            .any(|e| PACKAGE_DIR == *e || PACKAGE_DIR.starts_with(&format!("{e}/")))
    {
        return Err(Refusal::UnauditedBuildGraph);
    }
    let profiles = sub_table(&doc, "profile")?;
    let profile = |name: &str| -> ReuseResult<Option<&toml::Table>> {
        let Some(profiles) = profiles else {
            return Ok(None);
        };
        let value = sub_table(profiles, name)?;
        if value.is_some_and(|v| v.contains_key("inherits")) {
            return Err(Refusal::UnauditedBuildGraph);
        }
        Ok(value)
    };
    let projection = json!({
        "resolver": workspace.get("resolver"),
        "package": workspace.get("package"),
        "lints": workspace.get("lints"),
        "profile.dev": profile("dev")?,
        "profile.test": profile("test")?,
    });
    Ok(sha256(
        &serde_json::to_vec(&projection).map_err(|_| Refusal::UnauditedBuildGraph)?,
    ))
}

/// Structural audit of the selected package manifest; its bytes remain a
/// key input, so a comment edit is a miss, never a refusal.
pub(super) fn audit_package_manifest(bytes: &[u8]) -> ReuseResult<()> {
    let doc = toml_table(bytes)?;
    only_keys(&doc, &["package", "lints", "dev-dependencies"])?;
    let package = sub_table(&doc, "package")?.ok_or(Refusal::UnauditedBuildGraph)?;
    only_keys(
        package,
        &[
            "name",
            "version",
            "edition",
            "publish",
            "license",
            "repository",
        ],
    )?;
    if package.get("name").and_then(toml::Value::as_str) != Some(PACKAGE)
        || !package.get("license").is_some_and(workspace_inherited)
    {
        return Err(Refusal::UnauditedBuildGraph);
    }
    for key in ["version", "edition"] {
        match package.get(key) {
            Some(toml::Value::String(_)) => {}
            Some(value) if workspace_inherited(value) => {}
            _ => return Err(Refusal::UnauditedBuildGraph),
        }
    }
    if doc
        .get("lints")
        .is_some_and(|lints| !workspace_inherited(lints))
    {
        return Err(Refusal::UnauditedBuildGraph);
    }
    for value in sub_table(&doc, "dev-dependencies")?
        .into_iter()
        .flat_map(|deps| deps.values())
    {
        match value {
            toml::Value::String(_) => {}
            toml::Value::Table(table) => {
                only_keys(table, &["version", "default-features", "features"])?;
                if !table.contains_key("version") {
                    return Err(Refusal::UnauditedBuildGraph);
                }
            }
            _ => return Err(Refusal::UnauditedBuildGraph),
        }
    }
    Ok(())
}

/// Structural audit of the checkout's Cargo configuration; its bytes remain
/// a key input. Only keys that cannot change a host `cargo test` are allowed.
pub(super) fn audit_cargo_config(bytes: &[u8]) -> ReuseResult<()> {
    let doc = toml_table(bytes)?;
    only_keys(&doc, &["unstable", "build", "alias", "target"])?;
    if let Some(unstable) = sub_table(&doc, "unstable")? {
        only_keys(unstable, &["bindeps"])?;
        if unstable.values().any(|v| !v.is_bool()) {
            return Err(Refusal::UnauditedBuildGraph);
        }
    }
    if let Some(build) = sub_table(&doc, "build")? {
        only_keys(build, &["target-dir"])?;
        if build.values().any(|v| !v.is_str()) {
            return Err(Refusal::UnauditedBuildGraph);
        }
    }
    if let Some(alias) = sub_table(&doc, "alias")? {
        if alias.values().any(|v| !(v.is_str() || v.is_array())) {
            return Err(Refusal::UnauditedBuildGraph);
        }
    }
    if let Some(targets) = sub_table(&doc, "target")? {
        for (triple, value) in targets {
            let table = value.as_table().ok_or(Refusal::UnauditedBuildGraph)?;
            if triple == HOST_TARGET || triple.starts_with("cfg(") {
                return Err(Refusal::UnauditedBuildGraph);
            }
            only_keys(table, &["linker", "rustflags"])?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    version: Option<i64>,
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LockPackage {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

type SubgraphNode = (String, String, String, String, Vec<String>);

fn canonical_subgraph(nodes: Vec<SubgraphNode>) -> ReuseResult<String> {
    let mut nodes = nodes;
    for node in &mut nodes {
        node.4.sort();
    }
    nodes.sort();
    Ok(sha256(
        &serde_json::to_vec(&nodes).map_err(|_| Refusal::InvalidIdentity)?,
    ))
}

pub(super) fn audited_subgraph_digest() -> String {
    canonical_subgraph(
        AUDITED_LOCK_SUBGRAPH
            .iter()
            .map(|(name, version, checksum, deps)| {
                (
                    (*name).to_string(),
                    (*version).to_string(),
                    if checksum.is_empty() {
                        String::new()
                    } else {
                        crate::deps::CRATES_IO.to_string()
                    },
                    (*checksum).to_string(),
                    deps.iter().map(|d| (*d).to_string()).collect(),
                )
            })
            .collect(),
    )
    .expect("fixed serializable subgraph")
}

/// The subgraph of the lock reachable from the one path package
/// `kagiroi_contract_checks`, which must equal the audited one.
pub(super) fn lock_subgraph_digest(bytes: &[u8]) -> ReuseResult<String> {
    let text = std::str::from_utf8(bytes).map_err(|_| Refusal::UnauditedBuildGraph)?;
    let lock: LockFile = toml::from_str(text).map_err(|_| Refusal::UnauditedBuildGraph)?;
    if lock.version != Some(4) || lock.package.len() > MAX_LOCK_PACKAGES {
        return Err(Refusal::UnauditedBuildGraph);
    }
    let mut by_name: BTreeMap<&str, Vec<&LockPackage>> = BTreeMap::new();
    for package in &lock.package {
        by_name.entry(&package.name).or_default().push(package);
    }
    let resolve = |dependency: &str| -> ReuseResult<&LockPackage> {
        let mut parts = dependency.split(' ');
        let name = parts.next().ok_or(Refusal::UnauditedBuildGraph)?;
        let version = parts.next();
        let source = parts
            .next()
            .map(|s| s.strip_prefix('(').and_then(|s| s.strip_suffix(')')));
        if parts.next().is_some() || matches!(source, Some(None)) {
            return Err(Refusal::UnauditedBuildGraph);
        }
        let found: Vec<_> = by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|p| version.is_none_or(|v| p.version == v))
            .filter(|p| {
                source
                    .flatten()
                    .is_none_or(|s| p.source.as_deref() == Some(s))
            })
            .collect();
        match found.as_slice() {
            [one] => Ok(*one),
            _ => Err(Refusal::UnauditedBuildGraph),
        }
    };
    let roots: Vec<_> = by_name
        .get(PACKAGE)
        .into_iter()
        .flatten()
        .copied()
        .filter(|p| p.source.is_none())
        .collect();
    let [root] = roots.as_slice() else {
        return Err(Refusal::UnauditedBuildGraph);
    };
    let mut seen = BTreeSet::new();
    let mut nodes = Vec::new();
    let mut stack = vec![*root];
    while let Some(package) = stack.pop() {
        if !seen.insert((package.name.as_str(), package.version.as_str())) {
            continue;
        }
        if seen.len() > AUDITED_LOCK_SUBGRAPH.len() {
            return Err(Refusal::UnauditedBuildGraph);
        }
        let is_root = std::ptr::eq(package, *root);
        let source = package.source.clone().unwrap_or_default();
        let checksum = package.checksum.clone().unwrap_or_default();
        if is_root != (source.is_empty() && checksum.is_empty())
            || (!is_root && source != crate::deps::CRATES_IO)
        {
            return Err(Refusal::UnauditedBuildGraph);
        }
        let mut edges = Vec::new();
        for dependency in &package.dependencies {
            let target = resolve(dependency)?;
            edges.push(format!("{} {}", target.name, target.version));
            stack.push(target);
        }
        nodes.push((
            package.name.clone(),
            package.version.clone(),
            source,
            checksum,
            edges,
        ));
    }
    let digest = canonical_subgraph(nodes)?;
    if digest != audited_subgraph_digest() {
        return Err(Refusal::UnauditedBuildGraph);
    }
    Ok(digest)
}

fn open_root(path: &Path) -> ReuseResult<File> {
    if !path.is_absolute() || std::fs::canonicalize(path).ok().as_deref() != Some(path) {
        return Err(Refusal::InputUnavailable);
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| Refusal::InputUnavailable)
}

fn parent_at(root: &File, path: &str) -> ReuseResult<(File, CString)> {
    let mut names = Vec::new();
    for part in Path::new(path).components() {
        let Component::Normal(name) = part else {
            return Err(Refusal::InvalidIdentity);
        };
        names.push(CString::new(name.as_encoded_bytes()).map_err(|_| Refusal::InvalidIdentity)?);
    }
    let name = names.pop().ok_or(Refusal::InvalidIdentity)?;
    let mut parent = root.try_clone().map_err(|_| Refusal::InputUnavailable)?;
    for name in names {
        parent = open_at(&parent, &name, libc::O_DIRECTORY)?;
    }
    Ok((parent, name))
}

fn open_at(parent: &File, name: &CStr, extra: i32) -> ReuseResult<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK | extra,
        )
    };
    if fd < 0 {
        return Err(Refusal::InputUnavailable);
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn identity(meta: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

fn read_file(root: &File, path: &str) -> ReuseResult<Vec<u8>> {
    let (parent, name) = parent_at(root, path)?;
    let mut file = open_at(&parent, &name, 0)?;
    let before = file.metadata().map_err(|_| Refusal::InputUnavailable)?;
    if !before.is_file() || before.nlink() != 1 || before.len() > MAX_FILE_BYTES {
        return Err(Refusal::InputUnavailable);
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::InputUnavailable)?;
    let after = file.metadata().map_err(|_| Refusal::InputUnavailable)?;
    let named = open_at(&parent, &name, 0)?
        .metadata()
        .map_err(|_| Refusal::InputUnavailable)?;
    if identity(&before) != identity(&after)
        || identity(&after) != identity(&named)
        || bytes.len() as u64 != after.len()
    {
        return Err(Refusal::InputChangedDuringRead);
    }
    Ok(bytes)
}

fn membership(root: &File, path: &str) -> ReuseResult<String> {
    let (parent, name) = parent_at(root, path)?;
    let dir = open_at(&parent, &name, libc::O_DIRECTORY)?;
    let before = dir.metadata().map_err(|_| Refusal::InputUnavailable)?;
    let descriptor = unsafe { libc::dup(dir.as_raw_fd()) };
    if descriptor < 0 {
        return Err(Refusal::InputUnavailable);
    }
    let stream = unsafe { libc::fdopendir(descriptor) };
    if stream.is_null() {
        unsafe {
            libc::close(descriptor);
        }
        return Err(Refusal::InputUnavailable);
    }
    struct Stream(*mut libc::DIR);
    impl Drop for Stream {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let stream = Stream(stream);
    let mut names = Vec::new();
    loop {
        unsafe {
            *errno_pointer() = 0;
        }
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            if unsafe { *errno_pointer() } != 0 {
                return Err(Refusal::InputUnavailable);
            }
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(Refusal::InputChangedDuringRead);
        }
        let kind = unsafe { stat.assume_init() }.st_mode & libc::S_IFMT;
        if kind != libc::S_IFREG && kind != libc::S_IFDIR {
            return Err(Refusal::InputUnavailable);
        }
        names.push((name.to_bytes().to_vec(), kind));
        if names.len() > MAX_DIRECTORY_ENTRIES {
            return Err(Refusal::InputBudgetExceeded);
        }
    }
    let after = dir.metadata().map_err(|_| Refusal::InputUnavailable)?;
    if identity(&before) != identity(&after) {
        return Err(Refusal::InputChangedDuringRead);
    }
    names.sort();
    Ok(sha256(
        &serde_json::to_vec(&names).map_err(|_| Refusal::InvalidIdentity)?,
    ))
}

#[cfg(target_os = "macos")]
unsafe fn errno_pointer() -> *mut libc::c_int {
    unsafe { libc::__error() }
}

#[cfg(not(target_os = "macos"))]
unsafe fn errno_pointer() -> *mut libc::c_int {
    unsafe { libc::__errno_location() }
}
