//! Input-local Cargo invalidation, separate from complete no-build identity.
#![allow(dead_code)]
#[path = "../../../xtask/src/env/compile_inputs.rs"]
mod compile_inputs;
#[path = "../../../xtask/src/cmd/boundary_policy/source_io.rs"]
mod source_io;
use source_io::{fs, glob};
#[path = "../../../xtask/src/cmd/boundary_policy/source_checks.rs"]
mod source_checks;

fn declared_boundary_root() -> Result<std::path::PathBuf, String> {
    let root = repo().to_path_buf();
    let runtime = std::env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| "boundary-policy test source declaration missing".to_string())?;
    let expected = root.join("crates/kagiroi_controller_checks");
    if std::path::Path::new(&runtime) != expected {
        return Err("boundary-policy test source declaration changed".into());
    }
    Ok(root)
}

use compile_inputs::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
const KEY: &str = "KAGIROI_UI_DIAGNOSTIC_SURFACE";
fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}
fn pairs(value: Option<&str>) -> Vec<(String, String)> {
    value
        .map(|v| vec![(KEY.into(), v.into())])
        .unwrap_or_default()
}
fn flags(value: Option<&str>, localized: bool) -> String {
    let digest = if localized {
        compute_global_compile_env_fingerprint(pairs(value))
    } else {
        compute_compile_env_fingerprint(pairs(value))
    };
    format!("--cfg kagiroi_build_env_fp=\"{digest}\"")
}

#[test]
fn localized_flags_keep_complete_stamp_identity_for_every_transition() {
    let empty_global = compute_global_compile_env_fingerprint(Vec::new());
    let empty_full = compute_compile_env_fingerprint(Vec::new());
    for (key, _) in LOCALIZED_COMPILE_INPUTS {
        let mut previous = empty_full.clone();
        for value in [Some("1"), Some("0"), Some(""), None] {
            let p = value
                .map(|v| vec![(key.to_string(), v.to_string())])
                .unwrap_or_default();
            assert_eq!(
                compute_global_compile_env_fingerprint(p.clone()),
                empty_global
            );
            let full = compute_compile_env_fingerprint(p);
            assert_ne!(full, previous, "complete stamp must miss: {key} {value:?}");
            previous = full;
        }
        assert_eq!(previous, empty_full);
    }
    // A stamp keyed only by the localized flags would be a false hit.
    assert_eq!(flags(None, true), flags(Some("1"), true));
    assert_ne!(
        compute_compile_env_fingerprint(pairs(None)),
        compute_compile_env_fingerprint(pairs(Some("1")))
    );
}

#[test]
fn unresolved_compile_inputs_remain_global_and_secrets_remain_excluded() {
    let empty = compute_global_compile_env_fingerprint(Vec::new());
    for key in [
        "KAGIROI_GPU_PERF_MODE",
        "KAGIROI_LINKER",
        "NET_SOCKET_V1_DEMO_REQUIRE_BACKPRESSURE",
        "NET_SOCKET_V1_DEMO_REQUIRE_NAMESPACE_DENY",
        "NET_SOCKET_V1_DEMO_REQUIRE_TCP_CLOSE",
    ] {
        assert_ne!(
            compute_global_compile_env_fingerprint(vec![(key.into(), "1".into())]),
            empty,
            "{key}"
        );
    }
    for key in [
        "KAGIROI_REMOTE_OPS_PORT",
        "KAGIROI_CLIENT_SECRET",
        "KAGIROI_UNKNOWN_INPUT",
    ] {
        assert_eq!(
            compute_global_compile_env_fingerprint(vec![(
                key.into(),
                "not-a-compile-input".into()
            )]),
            empty,
            "{key}"
        );
        assert_eq!(
            compute_compile_env_fingerprint(vec![(key.into(), "not-a-compile-input".into())]),
            empty,
            "{key}"
        );
    }
}

fn contract_literal(token: &str) -> Result<Option<String>, String> {
    // Source-path literals intentionally reject line continuations. Normalize
    // only Rust continuation whitespace for this input-name audit; keep the
    // production source-path verifier unchanged.
    let mut normalized = String::new();
    let mut chars = token.chars().peekable();
    while let Some(character) = chars.next() {
        if token.starts_with('"') && character == '\\' {
            if chars.peek() == Some(&'\n') {
                chars.next();
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                continue;
            }
            normalized.push(character);
            if let Some(escaped) = chars.next() {
                normalized.push(escaped);
            }
        } else {
            normalized.push(character);
        }
    }
    // A value containing a newline cannot be any of the ASCII contract keys.
    if normalized.contains(['\n', '\r']) {
        return Ok(None);
    }
    Ok(
        source_checks::parse_rust_static_string_literal(&normalized, 0)?
            .filter(|(_, end)| *end == normalized.len())
            .map(|(literal, _)| literal),
    )
}

fn local_references(source: &str, owner: &str) -> Result<BTreeSet<String>, String> {
    let tokens = source_checks::rust_semantic_tokens_v2(source, owner)?;
    let mut found = BTreeSet::new();
    for (index, token) in tokens.iter().enumerate() {
        let Some(literal) = contract_literal(token)? else {
            continue;
        };
        if !LOCALIZED_COMPILE_INPUTS
            .iter()
            .any(|(key, _)| literal == *key)
        {
            continue;
        }
        if index < 3
            || tokens[index - 3..index] != ["option_env", "!", "("]
            || tokens.get(index + 1).map(String::as_str) != Some(")")
        {
            return Err(format!(
                "unreviewed localized compile consumer: {owner}: {literal}"
            ));
        }
        found.insert(literal);
    }
    Ok(found)
}

fn rust_sources(directory: &Path, found: &mut Vec<String>) {
    const SKIPPED: &[&str] = &["out", "target", "dist", "tmp", "vendor", "node_modules"];
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() && !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
            rust_sources(&entry.path(), found);
        } else if kind.is_file() && name.ends_with(".rs") {
            let path = entry.path();
            found.push(path.strip_prefix(repo()).unwrap().to_str().unwrap().into());
        }
    }
}

#[test]
fn reviewed_literal_consumers_are_exact_and_runtime_reader_drift_is_rejected() {
    let mut observed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sources = Vec::new();
    rust_sources(repo(), &mut sources);
    for relative in sources {
        // The declaration and test fixtures are data, not product consumers.
        if relative == "xtask/src/env/compile_inputs.rs" || relative.contains("/tests/") {
            continue;
        }
        let source = fs::read_to_string(repo().join(&relative)).unwrap();
        if !LOCALIZED_COMPILE_INPUTS
            .iter()
            .any(|(key, _)| source.contains(key))
        {
            continue;
        }
        for key in local_references(&source, &relative).unwrap() {
            observed.entry(key).or_default().insert(relative.clone());
        }
    }
    let expected = LOCALIZED_COMPILE_INPUTS
        .iter()
        .map(|(key, paths)| {
            (
                key.to_string(),
                paths.iter().map(|p| p.to_string()).collect(),
            )
        })
        .collect();
    assert_eq!(observed, expected);
    assert!(
        local_references(
            &format!("fn f() {{ std::env::var(\"{KEY}\"); }}"),
            "new-build.rs"
        )
        .is_err()
    );
    assert!(
        local_references(
            &format!("fn f() {{ option_env!(\"{KEY}\"); }}"),
            "consumer.rs"
        )
        .is_ok()
    );
    let continued = KEY.replace("KAGIROI_", "KAGIROI_\\\n   ");
    assert!(
        local_references(
            &format!("fn f() {{ std::env::var(\"{continued}\"); }}"),
            "new-build.rs"
        )
        .is_err()
    );
}
