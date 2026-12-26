//! Guest linkage of package-scoped live rules (#131).
//!
//! A change under a broad libOS or application rule needs a guest observation
//! only when the changed code ends up in a guest image. Which code does is
//! derived, never listed by hand:
//! - the roots are the packages the image build compiles for a guest target
//!   (`build::guest_image_root_packages`, the same constants the build
//!   commands use);
//! - the closure is the resolved Cargo graph of the current source
//!   (`cargo metadata`, every feature, every platform, normal and build
//!   dependencies), so a package any guest build could link is guest-linked;
//! - the guest builds' own dep-info files add every file a guest compile read
//!   (an `include_bytes!` of another package's file, for example).
//!
//! The derivation shows which guest binaries are known to link or read a
//! change. It never proves that set complete: no build record binds a guest
//! build's dep-info to the binary the image actually used (its target, its
//! features, its profile, its bytes), so an absent, stale, foreign or partial
//! dep-info file cannot be told apart from a complete one. Neither "no guest
//! is affected" nor "exactly these guests are affected" is concluded; every
//! selection stays unresolved (`LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING`)
//! with the derivation recorded, until a producer binding exists. A path the
//! graph cannot attribute, a missing root or an unreadable graph has its own
//! typed reason.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const GUEST_LINKAGE_SCHEMA: &str = "kagiroi.autogenesis.guest_linkage_derivation.v1";
const METADATA_ARGS: &[&str] = &[
    "metadata",
    "--format-version",
    "1",
    "--all-features",
    "--locked",
    "--offline",
];
const DEP_INFO_MAX_BYTES: u64 = 8 * 1024 * 1024;
const DEP_INFO_MAX_FILES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LinkageError {
    pub(super) code: &'static str,
    pub(super) detail: String,
}

impl LinkageError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

/// The guest builds' top-level dep-info files read for the derivation, and
/// every file or directory that could not be read. The files only add known
/// consumers; they are never evidence that the set is complete.
#[derive(Default)]
pub(super) struct DepInfoScan {
    /// `triple/profile/stem` -> workspace-relative files the compile read.
    pub(super) artifacts: BTreeMap<String, BTreeSet<String>>,
    pub(super) files: Vec<Value>,
    pub(super) errors: Vec<String>,
}

/// The guest build graph of the current source.
pub(super) struct GuestBuildGraph {
    /// Local (path) packages: name -> directory relative to the workspace root.
    package_dirs: BTreeMap<String, String>,
    /// Guest root -> local packages its build links (the root included).
    closures: BTreeMap<String, BTreeSet<String>>,
    /// Guest build artifact -> workspace-relative files its compile read.
    dep_info: BTreeMap<String, BTreeSet<String>>,
    dep_info_errors: Vec<String>,
    provenance: Value,
}

/// The blocking reason of the selection and the derivation it carries.
pub(super) struct GuestLinkage {
    pub(super) blocking_reason: &'static str,
    /// The derivation; `guest_binaries_known_to_link_change` names the guest
    /// binaries found to link a changed package or read a changed file (graph
    /// roots and dep-info artifact names, without `lib`). The set is a lower
    /// bound, never the complete set of consumers.
    pub(super) record: Value,
}

fn graph_invalid(detail: &str) -> LinkageError {
    LinkageError::new("LIVE_GUEST_LINKAGE_GRAPH_INVALID", detail)
}

impl GuestBuildGraph {
    pub(super) fn from_metadata(
        metadata: &Value,
        roots: &[&str],
        scan: DepInfoScan,
        provenance: Value,
    ) -> std::result::Result<Self, LinkageError> {
        let workspace_root = metadata
            .get("workspace_root")
            .and_then(Value::as_str)
            .map(Path::new)
            .ok_or_else(|| graph_invalid("workspace_root"))?;
        let packages = metadata
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| graph_invalid("packages"))?;
        let mut names = BTreeMap::<&str, &str>::new();
        let mut local_ids = BTreeSet::<&str>::new();
        let mut package_dirs = BTreeMap::new();
        for package in packages {
            let id = package
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| graph_invalid("package id"))?;
            let name = package
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| graph_invalid("package name"))?;
            names.insert(id, name);
            // Registry and git packages carry a source; local packages do not.
            if package
                .get("source")
                .is_some_and(|source| !source.is_null())
            {
                continue;
            }
            let manifest = package
                .get("manifest_path")
                .and_then(Value::as_str)
                .map(Path::new)
                .ok_or_else(|| graph_invalid("manifest_path"))?;
            let Some(dir) = manifest
                .parent()
                .and_then(|dir| dir.strip_prefix(workspace_root).ok())
            else {
                continue;
            };
            local_ids.insert(id);
            package_dirs.insert(name.to_string(), dir.to_string_lossy().into_owned());
        }
        let nodes = metadata
            .pointer("/resolve/nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                LinkageError::new("LIVE_GUEST_LINKAGE_GRAPH_UNRESOLVED", "resolve.nodes")
            })?;
        let mut edges = BTreeMap::<&str, Vec<&str>>::new();
        for node in nodes {
            let id = node
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| graph_invalid("node id"))?;
            let deps = node
                .get("deps")
                .and_then(Value::as_array)
                .ok_or_else(|| graph_invalid("node deps"))?;
            let entry = edges.entry(id).or_default();
            for dep in deps {
                let pkg = dep
                    .get("pkg")
                    .and_then(Value::as_str)
                    .ok_or_else(|| graph_invalid("dep pkg"))?;
                // A dependency is linked unless every kind it has is `dev`;
                // a dependency without kinds counts as linked.
                let linked = dep
                    .get("dep_kinds")
                    .and_then(Value::as_array)
                    .is_none_or(|kinds| {
                        kinds.is_empty()
                            || kinds.iter().any(|kind| {
                                matches!(
                                    kind.get("kind").and_then(Value::as_str),
                                    None | Some("build")
                                )
                            })
                    });
                if linked {
                    entry.push(pkg);
                }
            }
        }
        let mut closures = BTreeMap::new();
        for root in roots {
            let start = local_ids
                .iter()
                .copied()
                .filter(|id| names.get(id) == Some(root))
                .collect::<Vec<_>>();
            if start.is_empty() {
                return Err(LinkageError::new(
                    "LIVE_GUEST_LINKAGE_ROOT_MISSING",
                    root.to_string(),
                ));
            }
            let mut seen = BTreeSet::<&str>::new();
            let mut stack = start;
            while let Some(id) = stack.pop() {
                if !seen.insert(id) {
                    continue;
                }
                stack.extend(edges.get(id).into_iter().flatten().copied());
            }
            let linked = seen
                .into_iter()
                .filter(|id| local_ids.contains(id))
                .filter_map(|id| names.get(id).map(|name| name.to_string()))
                .collect::<BTreeSet<_>>();
            closures.insert(root.to_string(), linked);
        }
        Ok(Self {
            package_dirs,
            closures,
            dep_info: scan.artifacts,
            dep_info_errors: scan.errors,
            provenance,
        })
    }

    /// The local package whose directory is the longest prefix of `path`.
    fn owning_package(&self, path: &str) -> Option<&str> {
        self.package_dirs
            .iter()
            .filter(|(_, dir)| {
                dir.is_empty()
                    || path
                        .strip_prefix(dir.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|(_, dir)| dir.len())
            .map(|(name, _)| name.as_str())
    }

    pub(super) fn derive(&self, changed: &BTreeSet<String>) -> GuestLinkage {
        let mut entries = Vec::new();
        let mut unattributed = Vec::new();
        let mut guest_packages = BTreeSet::new();
        let mut host_packages = BTreeSet::new();
        let mut roots_linking = BTreeSet::new();
        let mut artifacts_reading = BTreeSet::new();
        for path in changed {
            let package = self.owning_package(path);
            let linked_into = package
                .map(|package| {
                    self.closures
                        .iter()
                        .filter(|(_, closure)| closure.contains(package))
                        .map(|(root, _)| root.clone())
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default();
            let read_by = self
                .dep_info
                .iter()
                .filter(|(_, inputs)| inputs.contains(path))
                .map(|(artifact, _)| artifact.clone())
                .collect::<BTreeSet<_>>();
            match package {
                None => unattributed.push(path.clone()),
                Some(package) if linked_into.is_empty() && read_by.is_empty() => {
                    host_packages.insert(package.to_string());
                }
                Some(package) => {
                    guest_packages.insert(package.to_string());
                }
            }
            entries.push(json!({
                "path": path,
                "package": package,
                "linked_into_guest_roots": linked_into,
                "read_by_guest_dep_info": read_by,
            }));
            roots_linking.extend(linked_into);
            artifacts_reading.extend(read_by);
        }
        let binaries = roots_linking
            .iter()
            .cloned()
            .chain(artifacts_reading.iter().map(|artifact| {
                let stem = artifact.rsplit('/').next().unwrap_or(artifact);
                stem.strip_prefix("lib").unwrap_or(stem).to_string()
            }))
            .collect::<BTreeSet<_>>();
        let blocking_reason = if changed.is_empty() {
            "LIVE_GUEST_LINKAGE_SELECTION_EMPTY"
        } else if !unattributed.is_empty() {
            "LIVE_GUEST_LINKAGE_PATH_UNATTRIBUTED"
        } else {
            // Known consumers are a lower bound: an absent, stale, foreign or
            // partial dep-info file is indistinguishable from a complete one
            // without a producer binding, so neither an empty nor a non-empty
            // set is concluded.
            "LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING"
        };
        let record = json!({
            "schema": GUEST_LINKAGE_SCHEMA,
            "graph": self.provenance,
            "guest_roots": self.closures.keys().collect::<Vec<_>>(),
            "guest_build_dep_info_artifacts": self.dep_info.keys().collect::<Vec<_>>(),
            "guest_build_dep_info_errors": self.dep_info_errors,
            "changed": entries,
            "unattributed_paths": unattributed,
            "guest_linked_packages": guest_packages,
            "packages_without_known_guest_link": host_packages,
            "guest_roots_linking_change": roots_linking,
            "guest_dep_info_artifacts_reading_change": artifacts_reading,
            "guest_binaries_known_to_link_change": binaries,
            "consumer_set_complete": false,
            "producer_binding": "absent",
            "verdict": "unresolved",
            "blocking_reason": blocking_reason,
            "release_proof": false,
        });
        GuestLinkage {
            blocking_reason,
            record,
        }
    }
}

/// Inputs of one Makefile-style dep-info file (`target: input input ...`);
/// a space inside a name is escaped as `\ `.
fn dep_info_inputs(text: &str) -> Vec<String> {
    let mut inputs = Vec::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(": ") else {
            continue;
        };
        let mut current = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(character) = chars.next() {
            if character == '\\' && chars.peek() == Some(&' ') {
                current.push(' ');
                chars.next();
            } else if character.is_whitespace() {
                if !current.is_empty() {
                    inputs.push(std::mem::take(&mut current));
                }
            } else {
                current.push(character);
            }
        }
        if !current.is_empty() {
            inputs.push(current);
        }
    }
    inputs
}

/// Every top-level dep-info file the guest builds left under the Cargo
/// target directory, for every given guest triple and profile. The files only
/// add known consumers (stale ones included). Anything that keeps a file from
/// being read is recorded as an error, never skipped silently.
fn read_guest_dep_info(
    workspace_root: &Path,
    cargo_target_dir: &Path,
    triples: &[&str],
    max_files: usize,
) -> DepInfoScan {
    let mut scan = DepInfoScan::default();
    let sorted_entries = |dir: &Path, errors: &mut Vec<String>| {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                errors.push(format!("{}: {error}", dir.display()));
                return Vec::new();
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => paths.push(entry.path()),
                Err(error) => errors.push(format!("{}: {error}", dir.display())),
            }
        }
        paths.sort();
        paths
    };
    let mut accepted = 0usize;
    'scan: for triple in triples {
        let mut errors = Vec::new();
        let profiles = sorted_entries(&cargo_target_dir.join(triple), &mut errors);
        for profile in profiles {
            if !fs::symlink_metadata(&profile).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            for file in sorted_entries(&profile, &mut errors) {
                if file.extension().and_then(|ext| ext.to_str()) != Some("d") {
                    continue;
                }
                let stem = file
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if accepted >= max_files {
                    errors.push(format!(
                        "{}: dep-info file limit {max_files} reached",
                        file.display()
                    ));
                    scan.errors.append(&mut errors);
                    break 'scan;
                }
                accepted += 1;
                match fs::symlink_metadata(&file) {
                    Ok(meta) if meta.is_file() && meta.len() <= DEP_INFO_MAX_BYTES => {}
                    Ok(meta) if meta.is_file() => {
                        errors.push(format!(
                            "{}: {} bytes exceeds {DEP_INFO_MAX_BYTES}",
                            file.display(),
                            meta.len()
                        ));
                        continue;
                    }
                    Ok(_) => {
                        errors.push(format!("{}: not a regular file", file.display()));
                        continue;
                    }
                    Err(error) => {
                        errors.push(format!("{}: {error}", file.display()));
                        continue;
                    }
                }
                let bytes = match fs::read(&file) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        errors.push(format!("{}: {error}", file.display()));
                        continue;
                    }
                };
                let text = String::from_utf8_lossy(&bytes);
                let inputs = dep_info_inputs(&text)
                    .into_iter()
                    .map(PathBuf::from)
                    .filter_map(|input| {
                        if input.is_absolute() {
                            input
                                .strip_prefix(workspace_root)
                                .ok()
                                .map(|relative| relative.to_string_lossy().into_owned())
                        } else {
                            Some(input.to_string_lossy().into_owned())
                        }
                    })
                    .collect::<BTreeSet<_>>();
                let profile_name = profile
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let artifact = format!("{triple}/{profile_name}/{stem}");
                scan.files.push(json!({
                    "artifact": artifact,
                    "sha256": format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
                    "workspace_inputs": inputs.len(),
                }));
                scan.artifacts.insert(artifact, inputs);
            }
        }
        scan.errors.append(&mut errors);
    }
    scan
}

/// The guest build graph of the current working tree.
pub(super) fn load_guest_build_graph() -> std::result::Result<GuestBuildGraph, LinkageError> {
    let root = crate::env::env_utils::workspace_root();
    let output = Command::new("cargo")
        .args(METADATA_ARGS)
        .current_dir(&root)
        .output()
        .map_err(|error| {
            LinkageError::new("LIVE_GUEST_LINKAGE_METADATA_UNAVAILABLE", error.to_string())
        })?;
    if !output.status.success() {
        return Err(LinkageError::new(
            "LIVE_GUEST_LINKAGE_METADATA_UNAVAILABLE",
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| graph_invalid(&error.to_string()))?;
    let mut triples = [TargetArch::X86_64, TargetArch::Aarch64]
        .map(|arch| arch.kernel_target())
        .to_vec();
    triples.push(crate::cmd::wasm::WASM_POLICY_TARGET);
    triples.sort_unstable();
    triples.dedup();
    let scan = read_guest_dep_info(
        &root,
        &out_paths::resolve_cargo_target_dir(),
        &triples,
        DEP_INFO_MAX_FILES,
    );
    let dep_info_files = scan.files.clone();
    let roots = crate::cmd::build::guest_image_root_packages();
    let provenance = json!({
        "command": std::iter::once("cargo").chain(METADATA_ARGS.iter().copied()).collect::<Vec<_>>(),
        "metadata_stdout_sha256": format!("sha256:{}", hex::encode(Sha256::digest(&output.stdout))),
        "dependency_kinds": ["normal", "build"],
        "features": "all",
        "platform_filter": "none (union of every target platform)",
        "roots_source": "xtask build::guest_image_root_packages",
        "guest_build_dep_info_triples": triples,
        "guest_build_dep_info_files": dep_info_files,
        "guest_build_dep_info_role": "known consumers only; not bound to the binaries the image used",
    });
    GuestBuildGraph::from_metadata(&metadata, &roots, scan, provenance)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKED: &str = "LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING";

    fn package(id: &str, name: &str, dir: &str) -> Value {
        json!({"id": id, "name": name, "source": null, "manifest_path": format!("/ws/{dir}/Cargo.toml")})
    }

    fn dep(pkg: &str, kind: Option<&str>) -> Value {
        json!({"pkg": pkg, "dep_kinds": [{"kind": kind, "target": null}]})
    }

    fn fixture_metadata() -> Value {
        json!({
            "workspace_root": "/ws",
            "packages": [
                package("svc", "svc", "libraryOS/svc"),
                package("net", "netsvc", "libraryOS/netsvc"),
                package("common", "libos_common", "libraryOS/common"),
                package("gen", "codegen", "libraryOS/codegen"),
                package("browser", "browseros", "libraryOS/browseros"),
                package("testkit", "testkit", "crates/testkit"),
                {"id": "reg", "name": "serde", "source": "registry+https://example", "manifest_path": "/home/reg/serde/Cargo.toml"},
            ],
            "resolve": {"nodes": [
                {"id": "svc", "deps": [dep("common", None), dep("gen", Some("build")), dep("testkit", Some("dev")), dep("reg", None)]},
                {"id": "net", "deps": []},
                {"id": "common", "deps": []},
                {"id": "gen", "deps": []},
                {"id": "browser", "deps": [dep("common", None)]},
                {"id": "testkit", "deps": []},
                {"id": "reg", "deps": []},
            ]},
        })
    }

    fn scan(dep_info: &[(&str, &[&str])]) -> DepInfoScan {
        DepInfoScan {
            artifacts: dep_info
                .iter()
                .map(|(artifact, inputs)| {
                    (
                        artifact.to_string(),
                        inputs.iter().map(|input| input.to_string()).collect(),
                    )
                })
                .collect(),
            ..DepInfoScan::default()
        }
    }

    fn graph_of(scan: DepInfoScan) -> GuestBuildGraph {
        GuestBuildGraph::from_metadata(&fixture_metadata(), &["svc", "netsvc"], scan, json!({}))
            .expect("fixture graph")
    }

    fn graph(dep_info: &[(&str, &[&str])]) -> GuestBuildGraph {
        graph_of(scan(dep_info))
    }

    fn known(linkage: &GuestLinkage) -> BTreeSet<String> {
        linkage.record["guest_binaries_known_to_link_change"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    fn paths(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        paths(items)
    }

    const DEP_INFO: &[(&str, &[&str])] = &[(
        "aarch64-unknown-none/dev/svc",
        &["libraryOS/svc/src/main.rs", "assets/font.ttf"],
    )];

    /// Every attributed selection stays blocked, linked or not; the graph and
    /// dep-info only add known consumers to the record.
    #[test]
    fn every_selection_stays_blocked_and_records_known_consumers() {
        let graph = graph(DEP_INFO);
        for path in [
            "libraryOS/common/src/lib.rs",
            "libraryOS/codegen/src/lib.rs",
            "libraryOS/svc/src/main.rs",
        ] {
            let linkage = graph.derive(&paths(&[path]));
            assert_eq!(linkage.blocking_reason, BLOCKED, "{path}");
            assert_eq!(known(&linkage), set(&["svc"]), "{path}");
            assert_eq!(linkage.record["consumer_set_complete"], false);
            assert_eq!(linkage.record["producer_binding"], "absent");
            assert_eq!(linkage.record["verdict"], "unresolved");
        }
        // No known link is not "no guest": the selection is blocked the same way.
        for path in [
            "libraryOS/browseros/src/lib.rs",
            "crates/testkit/src/lib.rs",
        ] {
            let linkage = graph.derive(&paths(&[path]));
            assert_eq!(linkage.blocking_reason, BLOCKED, "{path}");
            assert_eq!(known(&linkage), BTreeSet::new(), "{path}");
        }
        let linkage = graph.derive(&paths(&[
            "libraryOS/browseros/src/lib.rs",
            "libraryOS/common/src/lib.rs",
        ]));
        assert_eq!(
            linkage.record["guest_linked_packages"],
            json!(["libos_common"])
        );
        assert_eq!(
            linkage.record["packages_without_known_guest_link"],
            json!(["browseros"])
        );
        assert_eq!(linkage.record["guest_roots"], json!(["netsvc", "svc"]));
    }

    /// The four dep-info shapes a producer binding would have to rule out all
    /// leave the selection blocked: a library's file in place of the
    /// production binary's, an empty file, one consumer's file missing, and a
    /// file from another profile.
    #[test]
    fn no_dep_info_shape_concludes_the_consumer_set() {
        let asset = "libraryOS/browseros/assets/page.html";
        for dep_info in [
            vec![("aarch64-unknown-none/dev/libsvc_core", &[asset][..])],
            vec![("aarch64-unknown-none/dev/svc", &[][..])],
            vec![("aarch64-unknown-none/dev/svc", &[asset][..])],
            vec![("aarch64-unknown-none/release/netsvc", &[asset][..])],
            vec![
                ("aarch64-unknown-none/dev/svc", &[asset][..]),
                ("aarch64-unknown-none/dev/netsvc", &[asset][..]),
            ],
        ] {
            let linkage = graph(&dep_info).derive(&paths(&[asset]));
            assert_eq!(linkage.blocking_reason, BLOCKED, "{dep_info:?}");
            assert_eq!(linkage.record["consumer_set_complete"], false);
        }
        // A file a guest build read is a known consumer even outside the graph,
        // and a partial set is recorded as found, not as complete.
        let linkage = graph(&[("aarch64-unknown-none/dev/svc", &[asset])]).derive(&paths(&[asset]));
        assert_eq!(known(&linkage), set(&["svc"]));
        // An unreadable file is recorded and does not change the reason.
        let mut unreadable = scan(DEP_INFO);
        unreadable
            .errors
            .push("aarch64-unknown-none/dev/netsvc.d: denied".to_string());
        let linkage = graph_of(unreadable).derive(&paths(&[asset]));
        assert_eq!(linkage.blocking_reason, BLOCKED);
        assert_eq!(
            linkage.record["guest_build_dep_info_errors"],
            json!(["aarch64-unknown-none/dev/netsvc.d: denied"])
        );
    }

    #[test]
    fn empty_unattributed_and_unresolved_graphs_have_their_own_reasons() {
        let graph = graph(DEP_INFO);
        assert_eq!(
            graph.derive(&BTreeSet::new()).blocking_reason,
            "LIVE_GUEST_LINKAGE_SELECTION_EMPTY"
        );
        assert_eq!(
            graph
                .derive(&paths(&[
                    "libraryOS/README.md",
                    "libraryOS/browseros/src/lib.rs"
                ]))
                .blocking_reason,
            "LIVE_GUEST_LINKAGE_PATH_UNATTRIBUTED"
        );
        let missing_root = GuestBuildGraph::from_metadata(
            &fixture_metadata(),
            &["svc", "not_in_workspace"],
            DepInfoScan::default(),
            json!({}),
        )
        .err()
        .expect("a build root missing from the graph is refused");
        assert_eq!(missing_root.code, "LIVE_GUEST_LINKAGE_ROOT_MISSING");
        let mut unresolved = fixture_metadata();
        unresolved
            .as_object_mut()
            .expect("object")
            .remove("resolve");
        let error = GuestBuildGraph::from_metadata(
            &unresolved,
            &["svc"],
            DepInfoScan::default(),
            json!({}),
        )
        .err()
        .expect("a graph without resolve is refused");
        assert_eq!(error.code, "LIVE_GUEST_LINKAGE_GRAPH_UNRESOLVED");
    }

    fn write_dep_info(path: &Path, inputs: &[&Path]) {
        fs::create_dir_all(path.parent().expect("parent")).expect("profile dir");
        let listed = inputs
            .iter()
            .map(|input| input.display().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        fs::write(path, format!("/out/artifact: {listed}\n")).expect("dep-info");
    }

    /// The reader records every file it could not read instead of skipping
    /// it, and stops at the file limit with an error.
    #[test]
    fn dep_info_reader_records_every_unreadable_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("ws");
        let target = dir.path().join("target");
        let source = workspace.join("libraryOS/svc/src/main.rs");
        let profile = target.join("aarch64-unknown-none").join("dev");
        write_dep_info(&profile.join("svc.d"), &[&source]);
        fs::write(profile.join("empty.d"), "").expect("empty dep-info");
        let triples = ["aarch64-unknown-none", "wasm32-unknown-unknown"];
        let scan = read_guest_dep_info(&workspace, &target, &triples, 16);
        assert_eq!(scan.errors, Vec::<String>::new());
        assert_eq!(
            scan.artifacts["aarch64-unknown-none/dev/svc"],
            set(&["libraryOS/svc/src/main.rs"])
        );
        assert_eq!(
            scan.artifacts["aarch64-unknown-none/dev/empty"],
            BTreeSet::new()
        );

        fs::File::create(profile.join("huge.d"))
            .and_then(|file| file.set_len(DEP_INFO_MAX_BYTES + 1))
            .expect("oversized dep-info");
        fs::create_dir_all(profile.join("dir.d")).expect("directory named .d");
        let scan = read_guest_dep_info(&workspace, &target, &triples, 16);
        assert_eq!(scan.errors.len(), 2, "{:?}", scan.errors);
        assert!(scan.errors.iter().any(|error| error.contains("huge.d")));
        assert!(
            scan.errors
                .iter()
                .any(|error| error.contains("not a regular file"))
        );
        let scan = read_guest_dep_info(&workspace, &target, &triples, 1);
        assert!(
            scan.errors
                .iter()
                .any(|error| error.contains("file limit 1 reached")),
            "{:?}",
            scan.errors
        );
    }

    #[test]
    fn dep_info_parser_reads_every_input_with_escaped_spaces() {
        let inputs =
            dep_info_inputs("/out/svc: /ws/a.rs /ws/dir\\ with\\ space/b.rs\n\n/ws/a.rs:\n");
        assert_eq!(inputs, vec!["/ws/a.rs", "/ws/dir with space/b.rs"]);
    }

    /// The real workspace: the shared libOS runtime is a known consumer of the
    /// guest services, the host package tool of none; both stay blocked.
    #[test]
    fn real_workspace_graph_links_libos_common_into_guest_services() {
        let root = crate::env::env_utils::workspace_root();
        let output = Command::new("cargo")
            .args(METADATA_ARGS)
            .current_dir(&root)
            .output()
            .expect("cargo metadata");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let metadata: Value = serde_json::from_slice(&output.stdout).expect("metadata json");
        let roots = crate::cmd::build::guest_image_root_packages();
        // The graph alone: no dep-info is required, so the verdicts below come
        // from the resolved Cargo graph of the real workspace.
        let graph =
            GuestBuildGraph::from_metadata(&metadata, &roots, DepInfoScan::default(), json!({}))
                .expect("workspace graph");
        let common = graph.derive(&paths(&["libraryOS/common/src/lib.rs"]));
        assert_eq!(common.blocking_reason, BLOCKED);
        for service in ["displayos", "orchestratoros", "storageos", "networkos"] {
            assert!(known(&common).contains(service), "{service}");
        }
        // DisplayOS embeds the Wasm policy the image build compiles from this
        // package (`kwasm-policy`), so its source is a known guest consumer
        // although no Cargo edge leads from a guest service to it.
        let policy = graph.derive(&paths(&["apps/wasm_policy_sched/src/lib.rs"]));
        assert!(
            known(&policy).contains(crate::cmd::wasm::WASM_POLICY_PACKAGE),
            "{}",
            policy.record
        );
        // A package no root links has no known consumer, and is still blocked.
        let host_tool = graph.derive(&paths(&["tools/kagiroi_pkg_tool/src/main.rs"]));
        assert_eq!(host_tool.blocking_reason, BLOCKED);
        assert_eq!(known(&host_tool), BTreeSet::new(), "{}", host_tool.record);
    }
}
