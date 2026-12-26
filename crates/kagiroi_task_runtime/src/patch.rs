//! Shared text-patch policy extracted from Autogenesis's real patch loop.
use std::path::{Component, Path};

pub fn diff_contains_symlink(diff_text: &str) -> bool {
    diff_text
        .lines()
        .any(|line| line == "new file mode 120000" || line == "old file mode 120000")
}

pub fn diff_contains_binary_patch(diff_text: &str) -> bool {
    diff_text
        .lines()
        .any(|line| line == "GIT binary patch" || line.starts_with("Binary files "))
}

pub fn path_is_safe(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && !Path::new(path).is_absolute()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && path.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.eq_ignore_ascii_case(".git")
        })
}

/// The initial host adapter rejects filesystem case and Unicode aliases.
/// General Autogenesis callers retain ordinary uppercase and Unicode paths.
pub fn host_path_is_safe(path: &str) -> bool {
    path_is_safe(path) && path.is_ascii() && !path.bytes().any(|b| b.is_ascii_uppercase())
}

/// Paths of a committed snapshot or of an agent's change: the shared policy
/// plus ASCII only. Upper case is allowed (`Cargo.toml`); because the host
/// filesystem may ignore case, callers reject case aliases over the whole set
/// with [`CaseAliasGuard`].
pub fn snapshot_path_is_safe(path: &str) -> bool {
    path_is_safe(path) && path.is_ascii()
}

/// Detects two paths that differ only in ASCII case at any component prefix
/// (`src/a.rs` and `Src/b.rs`, or `a.rs` and `A.rs`).
#[derive(Default)]
pub struct CaseAliasGuard {
    seen: std::collections::HashMap<String, String>,
}

impl CaseAliasGuard {
    /// Records `path` and its prefixes. Returns false when one of them is a
    /// case alias of something recorded before.
    pub fn admit(&mut self, path: &str) -> bool {
        let mut prefix = String::new();
        for (index, part) in path.split('/').enumerate() {
            if index > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            let folded = prefix.to_ascii_lowercase();
            match self.seen.get(&folded) {
                Some(actual) if actual != &prefix => return false,
                Some(_) => {}
                None => {
                    self.seen.insert(folded, prefix.clone());
                }
            }
        }
        true
    }
}

/// Initial host tasks modify existing regular text files only. Git still parses
/// the actual patch; these checks constrain the set of effects before git runs.
pub fn validate_candidate(
    diff: &str,
    allowed: &[String],
    verifier: &str,
) -> Result<Vec<String>, &'static str> {
    if diff.is_empty()
        || diff.len() > 1024 * 1024
        || diff.as_bytes().contains(&0)
        || diff_contains_symlink(diff)
        || diff_contains_binary_patch(diff)
    {
        return Err("patch_format_forbidden");
    }
    let mut paths = Vec::new();
    let mut current = None;
    let mut old_header = false;
    let mut new_header = false;
    let mut hunk = false;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("diff --git a/") {
            if current.is_some() && !(old_header && new_header && hunk) {
                return Err("patch_headers_incomplete");
            }
            let (old, new) = header.split_once(" b/").ok_or("patch_header_invalid")?;
            if old != new
                || !host_path_is_safe(old)
                || !allowed.iter().any(|p| p == old)
                || old == verifier
                || paths.iter().any(|p| p == old)
            {
                return Err("patch_scope_rejected");
            }
            paths.push(old.to_string());
            current = Some(old);
            old_header = false;
            new_header = false;
            hunk = false;
        } else if !hunk {
            let path = current.ok_or("patch_header_missing")?;
            if line.starts_with("index ") {
                continue;
            }
            if let Some(p) = line.strip_prefix("--- a/") {
                if p != path || old_header {
                    return Err("patch_old_path_mismatch");
                }
                old_header = true;
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                if p != path || !old_header || new_header {
                    return Err("patch_new_path_mismatch");
                }
                new_header = true;
            } else if line.starts_with("@@ ") && old_header && new_header {
                hunk = true;
            } else {
                return Err("patch_metadata_forbidden");
            }
        } else if !line.starts_with([' ', '+', '-', '@', '\\']) {
            return Err("patch_hunk_invalid");
        }
    }
    if paths.is_empty() || !(old_header && new_header && hunk) {
        return Err("patch_headers_incomplete");
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    const DIFF: &str = "diff --git a/math.py b/math.py\n--- a/math.py\n+++ b/math.py\n@@ -1 +1 @@\n-x = 1\n+x = 2\n";
    #[test]
    fn shared_path_policy_preserves_general_names_without_host_aliases() {
        for path in ["docs/README.md", "src/計算.py", "src/café.py"] {
            assert!(path_is_safe(path), "{path}");
            assert!(!host_path_is_safe(path), "{path}");
        }
        assert!(host_path_is_safe("src/math.py"));
        for path in [
            "",
            ".git/config",
            ".Git/config",
            "dir/.GIT/config",
            "../x",
            "x/../y",
            "./x",
            "x//y",
            "/x",
            "x\\y",
            "x:y",
            "x\0y",
            "x\ny",
        ] {
            assert!(!path_is_safe(path), "{path:?}");
            assert!(!host_path_is_safe(path), "{path:?}");
        }
        // A snapshot keeps upper case, but no two names that differ by case.
        assert!(snapshot_path_is_safe("Cargo.toml"));
        assert!(!snapshot_path_is_safe("src/é.rs"));
        let mut guard = CaseAliasGuard::default();
        for path in ["Cargo.toml", "src/lib.rs", "src/main.rs", "Cargo.toml"] {
            assert!(guard.admit(path), "{path}");
        }
        for alias in ["cargo.toml", "SRC/new.rs", "src/Lib.rs"] {
            assert!(!guard.admit(alias), "{alias}");
        }
    }
    #[test]
    fn strict_scope_rejects_alternate_paths_and_verifier_mutation() {
        assert!(validate_candidate(DIFF, &["math.py".into()], "verify.py").is_ok());
        assert!(validate_candidate(DIFF, &["math.py".into()], "math.py").is_err());
        for replacement in ["../math.py", "/math.py", ".git/config", "a/../math.py"] {
            assert!(
                validate_candidate(
                    &DIFF.replace("math.py", replacement),
                    &[replacement.into()],
                    "verify.py"
                )
                .is_err()
            );
        }
        assert!(
            validate_candidate(
                &DIFF.replace("+++ b/math.py", "+++ b/other.py"),
                &["math.py".into()],
                "verify.py"
            )
            .is_err()
        );
        assert!(
            validate_candidate(
                &DIFF.replace("--- a/math.py", "new file mode 120000\n--- a/math.py"),
                &["math.py".into()],
                "verify.py"
            )
            .is_err()
        );
    }
}
