//! Target resource file names and the tool-owned `out/` admission.
//!
//! DevelopmentCycleV1 finds orphan target resources by walking `out/` for the
//! four file names below. Every producer obtains a creatable path for those
//! files only through [`TargetResourceFile::admit_for_creation`], which rejects
//! a path inside a tool-owned `out/` subtree with a typed error before anything
//! is created or any child is spawned. Because no producer can place a resource
//! there, the orphan scan skips exactly [`TOOL_OWNED_OUT_ROOTS`]. The source
//! inventory test at the end of this file pins every site that names the files,
//! so a new producer cannot reopen the gap without changing that pin.

use anyhow::{Result, bail};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Root walked by the DevelopmentCycleV1 orphan target-resource scan, relative
/// to the process working directory.
pub(crate) const TARGET_RESOURCE_SCAN_OUT_ROOT: &str = "out";

pub(crate) const TOOL_OWNED_OUT_ROOT_REJECTED: &str =
    "TARGET_RESOURCE_TOOL_OWNED_OUT_ROOT_REJECTED";
pub(crate) const TARGET_RESOURCE_PATH_UNRESOLVABLE: &str = "TARGET_RESOURCE_PATH_UNRESOLVABLE";

/// A file the orphan target-resource scan classifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetResourceFile {
    OwnerManifest,
    VmstateSnapshot,
    HostMappableRam,
    ArtifactStreamPrimaryRam,
}

impl TargetResourceFile {
    pub(crate) const ALL: [Self; 4] = [
        Self::OwnerManifest,
        Self::VmstateSnapshot,
        Self::HostMappableRam,
        Self::ArtifactStreamPrimaryRam,
    ];

    /// The file name, for classifying, validating or reading an existing path.
    /// A producer never creates a resource from it; it uses
    /// [`Self::admit_for_creation`].
    pub(crate) const fn file_name_for_observation(self) -> &'static str {
        match self {
            Self::OwnerManifest => "target-resource-owner.json",
            Self::VmstateSnapshot => "target-vmstate.qcow2",
            Self::HostMappableRam => "host-mappable-ram.mem",
            Self::ArtifactStreamPrimaryRam => "artifact-stream-primary-ram.mem",
        }
    }

    pub(crate) fn from_observed_file_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|file| file.file_name_for_observation() == name)
    }

    pub(crate) const fn kind(self) -> &'static str {
        match self {
            Self::OwnerManifest => "target_resource_owner_manifest",
            Self::VmstateSnapshot => "vmstate_snapshot",
            Self::HostMappableRam => "host_mappable_ram",
            Self::ArtifactStreamPrimaryRam => "artifact_stream_primary_ram",
        }
    }

    /// The only way a producer obtains a path it may create or hand to a child
    /// (for example a QEMU `memory-backend-file` or vmstate drive).
    pub(crate) fn admit_for_creation(self, parent: &Path) -> Result<PathBuf> {
        let path = parent.join(self.file_name_for_observation());
        ensure_outside_tool_owned_out_roots(&path, self.kind())?;
        Ok(path)
    }
}

/// A top-level `out/` subtree written only by a build tool. No target resource
/// may be created inside it, so the orphan scan does not walk it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ToolOwnedOutRoot {
    pub(crate) name: &'static str,
    pub(crate) reason: &'static str,
}

pub(crate) const TOOL_OWNED_OUT_ROOTS: &[ToolOwnedOutRoot] = &[
    ToolOwnedOutRoot {
        name: "cargo",
        reason: "cargo_target_dir",
    },
    ToolOwnedOutRoot {
        name: "cargo-recovery-orchestrator",
        reason: "cargo_target_dir_for_orchestratoros_recovery_kex",
    },
    ToolOwnedOutRoot {
        name: "toolchains",
        reason: "host_toolchain_build_and_install_tree",
    },
    ToolOwnedOutRoot {
        name: "swiftpm",
        reason: "swiftpm_build_tree",
    },
    ToolOwnedOutRoot {
        name: "cache",
        reason: "xtask_build_and_tool_cache",
    },
    ToolOwnedOutRoot {
        name: "broker",
        reason: "build_broker_entry_and_flight_state",
    },
];

/// Exact-name lookup used by the scan for a directory entry directly under the
/// scan root.
pub(crate) fn tool_owned_out_root_named(name: &OsStr) -> Option<&'static ToolOwnedOutRoot> {
    TOOL_OWNED_OUT_ROOTS
        .iter()
        .find(|root| OsStr::new(root.name) == name)
}

/// Shared admission: rejects a resource path, or a directory that will hold
/// resources, inside a tool-owned subtree of the scan root.
pub(crate) fn ensure_outside_tool_owned_out_roots(path: &Path, kind: &str) -> Result<()> {
    ensure_outside_tool_owned_out_roots_at(path, Path::new(TARGET_RESOURCE_SCAN_OUT_ROOT), kind)
}

fn ensure_outside_tool_owned_out_roots_at(path: &Path, out_root: &Path, kind: &str) -> Result<()> {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => bail!(
            "{TARGET_RESOURCE_PATH_UNRESOLVABLE}:kind={kind}:path={}:cwd_unavailable:{error}",
            path.display()
        ),
    };
    let path_absolute = cwd.join(path);
    let out_absolute = cwd.join(out_root);
    // The lexical view catches a tool-owned root that is itself a symlink; the
    // resolved view catches a symlinked ancestor that leads into one.
    let views = [
        (
            lexical_normalize(&path_absolute),
            lexical_normalize(&out_absolute),
        ),
        (
            resolve_through_existing_ancestor(&path_absolute, path, kind)?,
            resolve_through_existing_ancestor(&out_absolute, path, kind)?,
        ),
    ];
    for (candidate, root) in &views {
        if let Some(tool_root) = tool_owned_root_containing(candidate, root) {
            bail!(
                "{TOOL_OWNED_OUT_ROOT_REJECTED}:kind={kind}:root={}/{}:reason={}:path={}",
                TARGET_RESOURCE_SCAN_OUT_ROOT,
                tool_root.name,
                tool_root.reason,
                path.display()
            );
        }
    }
    Ok(())
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(name) => normalized.push(name),
        }
    }
    normalized
}

fn resolve_through_existing_ancestor(
    absolute: &Path,
    reported: &Path,
    kind: &str,
) -> Result<PathBuf> {
    let components = absolute.components().collect::<Vec<_>>();
    for split in (1..=components.len()).rev() {
        let ancestor = components[..split].iter().collect::<PathBuf>();
        let Ok(mut resolved) = fs::canonicalize(&ancestor) else {
            continue;
        };
        for component in &components[split..] {
            match component {
                Component::Normal(name) => resolved.push(name),
                Component::CurDir => {}
                _ => bail!(
                    "{TARGET_RESOURCE_PATH_UNRESOLVABLE}:kind={kind}:path={}:non_normal_component_below_existing_ancestor",
                    reported.display()
                ),
            }
        }
        return Ok(resolved);
    }
    bail!(
        "{TARGET_RESOURCE_PATH_UNRESOLVABLE}:kind={kind}:path={}:no_existing_ancestor",
        reported.display()
    )
}

fn tool_owned_root_containing(
    candidate: &Path,
    out_root: &Path,
) -> Option<&'static ToolOwnedOutRoot> {
    let mut candidate_components = candidate.components();
    for root_component in out_root.components() {
        let component = candidate_components.next()?;
        if !os_eq_ignore_ascii_case(component.as_os_str(), root_component.as_os_str()) {
            return None;
        }
    }
    let Component::Normal(first) = candidate_components.next()? else {
        return None;
    };
    TOOL_OWNED_OUT_ROOTS
        .iter()
        .find(|root| os_eq_ignore_ascii_case(first, OsStr::new(root.name)))
}

/// Case-insensitive file systems (the macOS default) map `out/Cargo` onto
/// `out/cargo`, so admission compares names without ASCII case.
fn os_eq_ignore_ascii_case(left: &OsStr, right: &OsStr) -> bool {
    match (left.to_str(), right.to_str()) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::ops::Range;
    use std::process::Command;

    fn rejected_root(error: anyhow::Error) -> String {
        let message = error.to_string();
        assert!(
            message.starts_with(TOOL_OWNED_OUT_ROOT_REJECTED),
            "unexpected admission error: {message}"
        );
        message
            .split(':')
            .find_map(|field| field.strip_prefix("root="))
            .expect("root field")
            .to_string()
    }

    #[test]
    fn admission_rejects_every_tool_owned_out_root_and_accepts_review_runs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = dir.path().join("out");
        fs::create_dir_all(out.join("review/run")).expect("review run");
        for root in TOOL_OWNED_OUT_ROOTS {
            for path in [
                out.join(root.name),
                out.join(root.name).join("nested/target-vmstate.qcow2"),
                out.join(root.name.to_ascii_uppercase()).join("x.mem"),
                out.join("review/../").join(root.name).join("x.mem"),
            ] {
                let error = ensure_outside_tool_owned_out_roots_at(&path, &out, "test")
                    .expect_err("tool-owned root must be rejected");
                assert_eq!(rejected_root(error), format!("out/{}", root.name));
            }
        }
        for path in [
            out.join("review/run/target-vmstate.qcow2"),
            out.join("review/new/hotload/host-mappable-ram.mem"),
            out.join("cargo-like/target-vmstate.qcow2"),
            out.join("reactor/cargo/target-vmstate.qcow2"),
            dir.path().join("elsewhere/cargo/target-vmstate.qcow2"),
        ] {
            ensure_outside_tool_owned_out_roots_at(&path, &out, "test")
                .unwrap_or_else(|error| panic!("{} must be admitted: {error}", path.display()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn admission_follows_symlinked_ancestors_and_symlinked_tool_roots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = dir.path().join("out");
        fs::create_dir_all(out.join("cargo/debug")).expect("cargo dir");
        fs::create_dir_all(out.join("review")).expect("review dir");
        std::os::unix::fs::symlink(out.join("cargo/debug"), out.join("review/link"))
            .expect("symlink into cargo");
        let error = ensure_outside_tool_owned_out_roots_at(
            &out.join("review/link/target-vmstate.qcow2"),
            &out,
            "test",
        )
        .expect_err("symlinked ancestor into a tool-owned root");
        assert_eq!(rejected_root(error), "out/cargo");

        let external = dir.path().join("external-toolchains");
        fs::create_dir_all(&external).expect("external dir");
        std::os::unix::fs::symlink(&external, out.join("toolchains")).expect("tool root symlink");
        let error = ensure_outside_tool_owned_out_roots_at(
            &out.join("toolchains/host-mappable-ram.mem"),
            &out,
            "test",
        )
        .expect_err("symlinked tool-owned root");
        assert_eq!(rejected_root(error), "out/toolchains");
    }

    #[test]
    fn admission_fails_closed_for_parent_components_below_missing_ancestors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = dir.path().join("out");
        fs::create_dir_all(out.join("review")).expect("review dir");
        let error = ensure_outside_tool_owned_out_roots_at(
            &out.join("review/missing/../target-vmstate.qcow2"),
            &out,
            "test",
        )
        .expect_err("unresolvable parent component");
        assert!(
            error
                .to_string()
                .starts_with(TARGET_RESOURCE_PATH_UNRESOLVABLE),
            "{error}"
        );
    }

    #[test]
    fn admitted_creation_path_joins_the_exact_file_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        for file in TargetResourceFile::ALL {
            let admitted = file.admit_for_creation(dir.path()).expect("outside out/");
            assert_eq!(admitted, dir.path().join(file.file_name_for_observation()));
            assert_eq!(
                TargetResourceFile::from_observed_file_name(file.file_name_for_observation()),
                Some(file)
            );
        }
        assert_eq!(TargetResourceFile::from_observed_file_name("ram.mem"), None);
        assert_eq!(
            tool_owned_out_root_named(OsStr::new("cargo")).map(|root| root.name),
            Some("cargo")
        );
        assert_eq!(tool_owned_out_root_named(OsStr::new("review")), None);
    }

    const THIS_MODULE: &str = "xtask/src/paths/target_resource_paths.rs";

    #[test]
    fn target_resource_file_names_reach_producers_only_through_admission() {
        // Includes the definitions and imports of the RAM path helpers. Review the
        // observer/producer split on any change, even if the filename stays hidden.
        const OBSERVATION: &[&str] = &[
            "file_name_for_observation",
            "from_observed_file_name",
            "ram_backend_path",
        ];
        const ADMISSION: &[&str] = &[
            "admit_for_creation",
            "ensure_outside_tool_owned_out_roots",
            "admitted_ram_backend_path",
        ];
        let mut observed = BTreeMap::new();
        let repository = crate::env::workspace_context::test_source_root();
        let output = Command::new("git")
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .current_dir(repository)
            .output()
            .expect("git ls-files");
        assert!(output.status.success(), "git ls-files failed");
        let names = TargetResourceFile::ALL.map(TargetResourceFile::file_name_for_observation);
        let mut literal_sites = Vec::new();
        for raw in output.stdout.split(|byte| *byte == 0) {
            let Ok(relative) = std::str::from_utf8(raw) else {
                continue;
            };
            if relative.is_empty()
                || relative == THIS_MODULE
                || relative.starts_with("docs/")
                || relative.ends_with(".md")
            {
                continue;
            }
            let Ok(bytes) = fs::read(repository.join(relative)) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let rust = relative.ends_with(".rs");
            let uses_api = rust
                && OBSERVATION
                    .iter()
                    .chain(ADMISSION)
                    .any(|name| text.contains(name));
            if !uses_api && !names.iter().any(|name| text.contains(name)) {
                continue;
            }
            let test_regions = if !rust {
                Vec::new()
            } else if rust_test_file(relative) {
                vec![0..text.len()]
            } else {
                rust_test_regions(&text)
            };
            let production = |offset: usize| !test_regions.iter().any(|r| r.contains(&offset));
            if uses_api {
                // Preserve token boundaries across comments. Ignore quoted examples
                // and test-only consumers without masking any production identifier.
                let mut code = vec![b' '; text.len()];
                for (offset, ch) in rust_code_chars(&text) {
                    if production(offset) && ch.is_ascii() {
                        code[offset] = ch as u8;
                    }
                }
                let words = std::str::from_utf8(&code)
                    .unwrap()
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                let count =
                    |names: &[&str]| words.clone().filter(|word| names.contains(word)).count();
                let counts = (count(OBSERVATION), count(ADMISSION));
                if counts != (0, 0) {
                    observed.insert(relative, counts);
                }
            }
            for name in names {
                for (offset, _) in text.match_indices(name) {
                    if production(offset) {
                        let line = text[..offset].matches('\n').count() + 1;
                        literal_sites.push(format!("{relative}:{line}: {name}"));
                    }
                }
            }
        }
        assert!(
            literal_sites.is_empty(),
            "target resource file names must be named only in {THIS_MODULE}; producers use \
             TargetResourceFile::admit_for_creation and observers use file_name_for_observation: \
             {literal_sites:#?}"
        );
        let expected = BTreeMap::from([
            ("xtask/src/cmd/autogenesis/development_cycle.rs", (3, 0)),
            ("xtask/src/cmd/autogenesis/target/run.rs", (3, 5)),
            ("xtask/src/cmd/autogenesis/target/runtime.rs", (0, 2)),
            ("xtask/src/cmd/initial_export.rs", (2, 3)),
            ("xtask/src/cmd/initial_export/ram_backend.rs", (1, 1)),
            ("xtask/src/cmd/run_parts/run_command_impl.rs", (0, 1)),
            ("xtask/src/storage/persist_reboot.rs", (0, 1)),
        ]);
        assert_eq!(
            observed, expected,
            "review target resource (observation, admission) sites and route every producer through admission"
        );
    }

    #[test]
    fn rust_test_regions_cover_cfg_test_items_and_skip_literals_and_comments() {
        let source = concat!(
            "fn production() { let _ = \"#[cfg(test)] fn x() {\"; }\n",
            "// #[cfg(test)] mod hidden {\n",
            "#[cfg(test)]\n",
            "#[allow(dead_code)]\n",
            "fn helper(x: [u8; 4]) -> char { let _ = '}'; let _: &'static str = r#\"}\"#; 'a' }\n",
            "fn after_helper() {}\n",
            "#[cfg(test)]\n",
            "mod declared;\n",
            "#[cfg(all(test, unix))]\n",
            "mod tests {\n    fn inner() { /* } */ }\n}\n",
            "fn tail() {}\n",
        );
        let regions = rust_test_regions(source);
        let covered = |needle: &str| {
            let offset = source.find(needle).expect("needle");
            regions.iter().any(|region| region.contains(&offset))
        };
        assert!(!covered("production"));
        assert!(!covered("hidden"));
        assert!(covered("helper"));
        assert!(!covered("after_helper"));
        assert!(covered("declared"));
        assert!(covered("inner"));
        assert!(!covered("tail"));
        let whole = "#![cfg(test)]\nfn all() {}\n";
        assert_eq!(rust_test_regions(whole), vec![0..whole.len()]);
    }

    fn rust_test_file(relative: &str) -> bool {
        let path = Path::new(relative);
        path.components()
            .any(|component| matches!(component.as_os_str().to_str(), Some("tests" | "benches")))
            || path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| {
                    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
                })
    }

    /// Byte ranges of items gated by `#[cfg(test)]` or `#[cfg(all(test, ..))]`,
    /// or the whole file for a top-level `#![cfg(test)]`. Comments and string,
    /// raw string and char literals are skipped while matching braces. An item
    /// ends at its outermost closing brace, or at `;` or `,` outside any
    /// bracket; unusual shapes therefore end early and count as production.
    fn rust_test_regions(source: &str) -> Vec<Range<usize>> {
        let code = rust_code_chars(source);
        let mut regions = Vec::new();
        let mut depth = 0usize;
        let mut index = 0;
        while index < code.len() {
            let (offset, ch) = code[index];
            match ch {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                '#' => {
                    let mut cursor = index + 1;
                    let inner = code.get(cursor).is_some_and(|(_, c)| *c == '!');
                    if inner {
                        cursor += 1;
                    }
                    if code.get(cursor).is_some_and(|(_, c)| *c == '[') {
                        let mut bracket = 0usize;
                        let mut text = String::new();
                        let mut end = cursor;
                        while end < code.len() {
                            let c = code[end].1;
                            if !c.is_whitespace() {
                                text.push(c);
                            }
                            if c == '[' {
                                bracket += 1;
                            } else if c == ']' {
                                bracket -= 1;
                                if bracket == 0 {
                                    break;
                                }
                            }
                            end += 1;
                        }
                        let test_gate = text == "[cfg(test)]" || text.starts_with("[cfg(all(test,");
                        if test_gate && inner && depth == 0 {
                            return vec![0..source.len()];
                        }
                        if test_gate && !inner {
                            let (item_end, next) = rust_item_end(&code, end + 1, source.len());
                            regions.push(offset..item_end);
                            index = next;
                            continue;
                        }
                        index = end + 1;
                        continue;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        regions
    }

    fn rust_item_end(code: &[(usize, char)], start: usize, source_len: usize) -> (usize, usize) {
        let (mut brace, mut paren, mut bracket) = (0usize, 0usize, 0usize);
        for (index, (offset, ch)) in code.iter().enumerate().skip(start) {
            match ch {
                '{' => brace += 1,
                '}' => {
                    if brace == 0 {
                        return (*offset, index);
                    }
                    brace -= 1;
                    if brace == 0 && paren == 0 && bracket == 0 {
                        return (offset + 1, index + 1);
                    }
                }
                '(' => paren += 1,
                ')' => paren = paren.saturating_sub(1),
                '[' => bracket += 1,
                ']' => bracket = bracket.saturating_sub(1),
                ';' | ',' if brace == 0 && paren == 0 && bracket == 0 => {
                    return (offset + 1, index + 1);
                }
                _ => {}
            }
        }
        (source_len, code.len())
    }

    /// Code characters with their byte offsets. Comments are dropped and each
    /// string, raw string or char literal becomes a single `"` placeholder.
    fn rust_code_chars(source: &str) -> Vec<(usize, char)> {
        let chars = source.char_indices().collect::<Vec<_>>();
        let at = |index: usize| chars.get(index).map(|(_, c)| *c);
        let mut code = Vec::with_capacity(chars.len());
        let mut index = 0;
        while index < chars.len() {
            let (offset, ch) = chars[index];
            let previous_is_word =
                index > 0 && at(index - 1).is_some_and(|c| c.is_alphanumeric() || c == '_');
            if ch == '/' && at(index + 1) == Some('/') {
                while index < chars.len() && chars[index].1 != '\n' {
                    index += 1;
                }
                continue;
            }
            if ch == '/' && at(index + 1) == Some('*') {
                let mut nesting = 0usize;
                while index < chars.len() {
                    if at(index) == Some('/') && at(index + 1) == Some('*') {
                        nesting += 1;
                        index += 2;
                    } else if at(index) == Some('*') && at(index + 1) == Some('/') {
                        nesting -= 1;
                        index += 2;
                        if nesting == 0 {
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
                continue;
            }
            // Raw strings: r"..", r#".."#, br"..", cr#".."#.
            let mut raw_start = None;
            if !previous_is_word {
                let mut cursor = index;
                if matches!(ch, 'b' | 'c') && at(index + 1) == Some('r') {
                    cursor += 1;
                }
                if at(cursor) == Some('r') {
                    let mut hashes = 0;
                    while at(cursor + 1 + hashes) == Some('#') {
                        hashes += 1;
                    }
                    if at(cursor + 1 + hashes) == Some('"') {
                        raw_start = Some((cursor + 2 + hashes, hashes));
                    }
                }
            }
            if let Some((mut cursor, hashes)) = raw_start {
                code.push((offset, '"'));
                while cursor < chars.len() {
                    if at(cursor) == Some('"') && (1..=hashes).all(|n| at(cursor + n) == Some('#'))
                    {
                        cursor += 1 + hashes;
                        break;
                    }
                    cursor += 1;
                }
                index = cursor;
                continue;
            }
            let string_start = if ch == '"' {
                Some(index + 1)
            } else if matches!(ch, 'b' | 'c') && !previous_is_word && at(index + 1) == Some('"') {
                Some(index + 2)
            } else {
                None
            };
            if let Some(mut cursor) = string_start {
                code.push((offset, '"'));
                while cursor < chars.len() {
                    match at(cursor) {
                        Some('\\') => cursor += 2,
                        Some('"') => {
                            cursor += 1;
                            break;
                        }
                        _ => cursor += 1,
                    }
                }
                index = cursor;
                continue;
            }
            if ch == '\'' {
                if at(index + 1) == Some('\\') {
                    let mut cursor = index + 3;
                    while cursor < chars.len() && at(cursor) != Some('\'') {
                        cursor += 1;
                    }
                    code.push((offset, '"'));
                    index = cursor + 1;
                    continue;
                }
                if at(index + 2) == Some('\'') {
                    code.push((offset, '"'));
                    index += 3;
                    continue;
                }
            }
            code.push((offset, ch));
            index += 1;
        }
        code
    }
}
