//! Source identity of the broker (`source_paths_are_regular` and
//! `source_generation`): sha256 over HEAD, the staged and unstaged binary
//! diffs and the content of every untracked, non-ignored file, framed with
//! the NUL separators of the retired bash broker byte for byte.
//!
//! The generation is a content identity that fences, joins and reuse decisions
//! bind to, so every query that feeds it must succeed: a failed or truncated
//! git query is a `SourceError`, never a well-formed digest of partial input.

use crate::gitio::Git;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::Stdio;

const MAX_INDEX_ENTRIES: usize = 1_000_000;
const MAX_INDEX_PATH_BYTES: usize = 256 * 1024 * 1024;
const MAX_UNTRACKED_FILE: u64 = 256 * 1024 * 1024;
const MAX_UNTRACKED_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_UNTRACKED_PATHS: usize = 1_000_000;

/// Why a source generation could not be computed (bash prints only
/// "failed to compute source generation" and exits 74).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError(pub &'static str);

fn nul_records(payload: &[u8]) -> Result<Vec<&[u8]>, SourceError> {
    if payload.is_empty() {
        return Ok(Vec::new());
    }
    if payload.last() != Some(&0) {
        return Err(SourceError("nul record list is unterminated"));
    }
    Ok(payload[..payload.len() - 1]
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .collect())
}

/// `source_paths_are_regular`: every index entry is a regular file mode and
/// every present worktree path is a regular, non-symlink file.
pub fn source_paths_are_regular(git: &Git, repo_root: &Path) -> Result<(), SourceError> {
    let listing = git
        .stdout(repo_root, &["ls-files", "--stage", "-z"])
        .ok_or(SourceError("git ls-files --stage failed"))?;
    let records = nul_records(&listing)?;
    if records.len() > MAX_INDEX_ENTRIES {
        return Err(SourceError("tracked source index entry limit exceeded"));
    }
    let mut tracked: Vec<&[u8]> = Vec::with_capacity(records.len());
    let mut path_bytes = 0usize;
    for record in records {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            return Err(SourceError("tracked source index entry is malformed"));
        };
        let (header, path) = (&record[..tab], &record[tab + 1..]);
        if path.is_empty() {
            return Err(SourceError("tracked source index entry is malformed"));
        }
        path_bytes += path.len();
        if path_bytes > MAX_INDEX_PATH_BYTES {
            return Err(SourceError("tracked source index path limit exceeded"));
        }
        let mode = header
            .split(|byte| *byte == b' ')
            .next()
            .unwrap_or_default();
        if mode != b"100644" && mode != b"100755" {
            return Err(SourceError("tracked source symlink or gitlink rejected"));
        }
        tracked.push(path);
    }
    tracked.sort_unstable();
    tracked.dedup();
    for path in tracked {
        let absolute = repo_root.join(std::ffi::OsStr::from_bytes(path));
        match fs::symlink_metadata(&absolute) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(SourceError(
                        "tracked worktree source symlink or special file rejected",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(SourceError(
                    "tracked worktree source symlink or special file rejected",
                ));
            }
        }
    }
    Ok(())
}

/// Streams `git <args>` stdout into `hasher`. A spawn, read or wait failure
/// and a non-zero exit are all errors, including after a partial stream.
fn hash_git(
    git: &Git,
    repo_root: &Path,
    args: &[&str],
    hasher: &mut Sha256,
) -> Result<(), SourceError> {
    let mut child = git
        .command(repo_root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| SourceError("git diff spawn failed"))?;
    let mut read_error = false;
    if let Some(mut stdout) = child.stdout.take() {
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => hasher.update(&buffer[..read]),
                Err(_) => {
                    read_error = true;
                    break;
                }
            }
        }
    }
    let status = child
        .wait()
        .map_err(|_| SourceError("git diff wait failed"))?;
    if read_error || !status.success() {
        Err(SourceError("git diff failed"))
    } else {
        Ok(())
    }
}

fn unsafe_untracked(path: &[u8]) -> bool {
    path.first() == Some(&b'/') || path.split(|byte| *byte == b'/').any(|part| part == b"..")
}

fn hash_untracked(
    git: &Git,
    repo_root: &Path,
    hasher: &mut Sha256,
    protected: Option<&[&str]>,
) -> Result<(), SourceError> {
    let listing = git
        .stdout(
            repo_root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )
        .ok_or(SourceError("git ls-files --others failed"))?;
    let mut records = nul_records(&listing)?;
    // `LC_ALL=C sort -z`.
    records.sort_unstable();
    if records.len() > MAX_UNTRACKED_PATHS
        || records.iter().map(|record| record.len()).sum::<usize>() > MAX_INDEX_PATH_BYTES
    {
        return Err(SourceError("untracked source path limit exceeded"));
    }
    let mut total = 0u64;
    let mut buffer = vec![0u8; 1 << 20];
    for raw in records {
        if unsafe_untracked(raw) {
            return Err(SourceError("unsafe untracked path"));
        }
        if protected.is_some_and(|paths| paths.iter().any(|path| path.as_bytes() == raw)) {
            continue;
        }
        let path = repo_root.join(std::ffi::OsStr::from_bytes(raw));
        let info =
            fs::symlink_metadata(&path).map_err(|_| SourceError("untracked lstat failed"))?;
        hasher.update(b"path\0");
        hasher.update(raw);
        hasher.update(b"\0");
        if info.file_type().is_symlink() {
            return Err(SourceError("untracked source symlink rejected"));
        }
        if !info.is_file() {
            return Err(SourceError("special untracked source rejected"));
        }
        if info.size() > MAX_UNTRACKED_FILE || total + info.size() > MAX_UNTRACKED_TOTAL {
            return Err(SourceError("untracked source size limit exceeded"));
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|_| SourceError("untracked open failed"))?;
        let opened = file
            .metadata()
            .map_err(|_| SourceError("untracked fstat failed"))?;
        if (opened.dev(), opened.ino(), opened.size()) != (info.dev(), info.ino(), info.size()) {
            return Err(SourceError("untracked source changed during open"));
        }
        hasher.update(b"file\0");
        hasher.update(info.size().to_string().as_bytes());
        hasher.update(b"\0");
        let mut content_digest = Sha256::new();
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|_| SourceError("untracked read failed"))?;
            if read == 0 {
                break;
            }
            if protected.is_some() {
                content_digest.update(&buffer[..read]);
            } else {
                hasher.update(&buffer[..read]);
            }
        }
        if protected.is_some() {
            hasher.update(content_digest.finalize());
        }
        hasher.update(b"\0");
        let closed = file
            .metadata()
            .map_err(|_| SourceError("untracked fstat failed"))?;
        let stamp = |metadata: &fs::Metadata| {
            (
                metadata.dev(),
                metadata.ino(),
                metadata.size(),
                metadata.mtime(),
                metadata.mtime_nsec(),
            )
        };
        if stamp(&closed) != stamp(&opened) {
            return Err(SourceError("untracked source changed during read"));
        }
        total += info.size();
    }
    Ok(())
}

/// HEAD is a symbolic ref to a branch that does not exist yet. Asked only
/// after `rev-parse --verify HEAD` failed, so a clean checkout pays nothing.
fn head_is_unborn(git: &Git, repo_root: &Path) -> bool {
    let Some(branch) = git.line(repo_root, &["symbolic-ref", "-q", "HEAD"]) else {
        return false;
    };
    let Ok(branch) = std::str::from_utf8(&branch) else {
        return false;
    };
    // `show-ref --verify --quiet` exits 1 only for a missing ref.
    git.output(repo_root, &["show-ref", "--verify", "--quiet", branch])
        .is_some_and(|output| output.status.code() == Some(1))
}

/// `source_generation`: the 64-hex source generation of `repo_root`.
pub fn source_generation(git: &Git, repo_root: &Path) -> Result<String, SourceError> {
    source_paths_are_regular(git, repo_root)?;
    let mut hasher = Sha256::new();
    hasher.update(b"BuildFlightBrokerV1.source-generation\0");
    hasher.update(b"head\0");
    match git.output(repo_root, &["rev-parse", "--verify", "HEAD"]) {
        Some(output) if output.status.success() => hasher.update(&output.stdout),
        // Only a HEAD that is confirmed unborn keeps the unborn framing; any
        // other failed or unrunnable HEAD query is not an observation.
        Some(output) if head_is_unborn(git, repo_root) => {
            hasher.update(&output.stdout);
            hasher.update(b"unborn\n");
        }
        Some(_) | None => return Err(SourceError("source HEAD query failed")),
    }
    hasher.update(b"\0staged-binary-diff\0");
    hash_git(
        git,
        repo_root,
        &[
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            ".",
        ],
        &mut hasher,
    )?;
    hasher.update(b"\0unstaged-binary-diff\0");
    hash_git(
        git,
        repo_root,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            ".",
        ],
        &mut hasher,
    )?;
    hasher.update(b"\0untracked-content\0");
    hash_untracked(git, repo_root, &mut hasher, None)?;
    Ok(hex::encode(hasher.finalize()))
}

/// The generation `source_generation` reports for a clean checkout of the
/// current HEAD: the same framing with empty staged and unstaged diffs and no
/// untracked content. It identifies the committed base of a checkout whose
/// working tree has since changed (a candidate applied as data), so a build
/// sealed at that base can be recognized as base code. Nothing in the working
/// tree is read.
pub fn clean_head_generation(git: &Git, repo_root: &Path) -> Result<String, SourceError> {
    let mut hasher = Sha256::new();
    hasher.update(b"BuildFlightBrokerV1.source-generation\0");
    hasher.update(b"head\0");
    match git.output(repo_root, &["rev-parse", "--verify", "HEAD"]) {
        Some(output) if output.status.success() => hasher.update(&output.stdout),
        // An unborn HEAD has no committed base.
        Some(_) | None => return Err(SourceError("source HEAD query failed")),
    }
    hasher.update(b"\0staged-binary-diff\0");
    hasher.update(b"\0unstaged-binary-diff\0");
    hasher.update(b"\0untracked-content\0");
    Ok(hex::encode(hasher.finalize()))
}

/// The existing docgen protected-generation framing. Its untracked records
/// contain a content digest, unlike the ordinary source-generation stream.
/// This observation cannot itself authorize any write; the caller must bind
/// the exact output roster, preimage and successful child transaction.
pub fn docgen_protected_generation(
    git: &Git,
    repo_root: &Path,
    outputs: &[&str],
) -> Result<String, SourceError> {
    source_paths_are_regular(git, repo_root)?;
    let mut hasher = Sha256::new();
    hasher.update(b"BuildFlightBrokerV1.docgen-protected-generation.v1\0head\0");
    match git.output(repo_root, &["rev-parse", "--verify", "HEAD"]) {
        Some(output) if output.status.success() => hasher.update(&output.stdout),
        Some(output) => {
            hasher.update(&output.stdout);
            hasher.update(b"unborn\n");
        }
        None => return Err(SourceError("protected source HEAD query failed")),
    }
    let excludes: Vec<String> = outputs.iter().map(|p| format!(":(exclude){p}")).collect();
    for staged in [true, false] {
        hasher.update(if staged {
            b"\0staged-binary-diff\0".as_slice()
        } else {
            b"\0unstaged-binary-diff\0".as_slice()
        });
        let mut args = vec!["diff"];
        if staged {
            args.push("--cached");
        }
        args.extend(["--binary", "--no-ext-diff", "--no-textconv", "--", "."]);
        args.extend(excludes.iter().map(String::as_str));
        hash_git(git, repo_root, &args, &mut hasher)?;
    }
    hasher.update(b"\0untracked-content\0");
    hash_untracked(git, repo_root, &mut hasher, Some(outputs))?;
    Ok(hex::encode(hasher.finalize()))
}

/// `print_source_generation_json`.
pub fn query_json(generation: &str) -> String {
    format!(
        "{{\"schema\":\"kagiroi.build_source_generation.v1\",\"algorithm\":\"sha256\",\"digest\":\"sha256:{generation}\",\"internal_key\":\"{generation}\"}}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;
    use std::process::Command;

    fn git_fixture(root: &Path, args: &[&str]) {
        let status = Command::new("/usr/bin/git")
            .args(args)
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/var/empty")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn os_git() -> Option<Git> {
        let loaded = checkout_policy();
        let system = crate::runtime::host_identity().system;
        crate::runtime::os_owned_runtime(&loaded.policy.preexec.os_owned_runtime, &system)
            .map(|runtime| Git::new(&loaded.policy, &runtime.git))
    }

    #[test]
    fn generation_tracks_head_diffs_and_untracked_content() {
        let Some(git) = os_git() else {
            eprintln!("skipped: OS-owned git unavailable");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        git_fixture(&root, &["init", "-q"]);
        git_fixture(&root, &["add", "-A"]);
        git_fixture(&root, &["commit", "-q", "-m", "seed"]);
        let clean = source_generation(&git, &root).unwrap();
        assert_eq!(clean.len(), 64);
        assert_eq!(source_generation(&git, &root).unwrap(), clean);
        fs::write(root.join("seed.txt"), b"seed\nchanged\n").unwrap();
        let dirty = source_generation(&git, &root).unwrap();
        assert_ne!(dirty, clean);
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        fs::write(root.join("new.txt"), b"x").unwrap();
        let untracked = source_generation(&git, &root).unwrap();
        assert_ne!(untracked, clean);
        fs::remove_file(root.join("new.txt")).unwrap();
        assert_eq!(source_generation(&git, &root).unwrap(), clean);
        std::os::unix::fs::symlink("seed.txt", root.join("link")).unwrap();
        assert!(source_generation(&git, &root).is_err());
    }

    #[test]
    fn clean_head_generation_is_the_generation_of_a_clean_checkout() {
        let Some(git) = os_git() else {
            eprintln!("skipped: OS-owned git unavailable");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        git_fixture(&root, &["init", "-q"]);
        git_fixture(&root, &["add", "-A"]);
        git_fixture(&root, &["commit", "-q", "-m", "seed"]);
        let clean = source_generation(&git, &root).unwrap();
        assert_eq!(clean_head_generation(&git, &root).unwrap(), clean);
        // A candidate applied to the index and working tree changes the
        // generation, never the clean HEAD generation.
        fs::write(root.join("seed.txt"), b"seed\ncandidate\n").unwrap();
        git_fixture(&root, &["add", "seed.txt"]);
        fs::write(root.join("new.txt"), b"x").unwrap();
        assert_ne!(source_generation(&git, &root).unwrap(), clean);
        assert_eq!(clean_head_generation(&git, &root).unwrap(), clean);
        // A new commit is a new base.
        git_fixture(&root, &["commit", "-q", "-m", "next"]);
        assert_ne!(clean_head_generation(&git, &root).unwrap(), clean);
        let unborn = tempfile::tempdir().unwrap();
        let unborn = fs::canonicalize(unborn.path()).unwrap();
        git_fixture(&unborn, &["init", "-q"]);
        assert!(clean_head_generation(&git, &unborn).is_err());
    }

    /// The deleted shell suite's `source_generation_matches_reference`
    /// cases that the native test above does not reach: a staged-only edit,
    /// the same edit staged versus unstaged, a tracked deletion, and a
    /// same-size untracked byte change A -> B -> A.
    #[test]
    fn generation_tracks_the_index_deletions_and_same_size_untracked_bytes() {
        let Some(git) = os_git() else {
            eprintln!("skipped: OS-owned git unavailable");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        fs::write(root.join("other.txt"), b"other\n").unwrap();
        git_fixture(&root, &["init", "-q"]);
        git_fixture(&root, &["add", "-A"]);
        git_fixture(&root, &["commit", "-q", "-m", "seed"]);
        let clean = source_generation(&git, &root).unwrap();
        fs::write(root.join("seed.txt"), b"seed\nedit\n").unwrap();
        let unstaged = source_generation(&git, &root).unwrap();
        git_fixture(&root, &["add", "seed.txt"]);
        let staged = source_generation(&git, &root).unwrap();
        assert_ne!(staged, clean, "a staged-only edit is source");
        assert_ne!(
            staged, unstaged,
            "the index and the worktree are framed apart"
        );
        git_fixture(&root, &["reset", "-q", "--hard"]);
        assert_eq!(source_generation(&git, &root).unwrap(), clean);
        fs::remove_file(root.join("other.txt")).unwrap();
        let deleted = source_generation(&git, &root).unwrap();
        assert_ne!(deleted, clean, "a tracked deletion is source");
        git_fixture(&root, &["rm", "-q", "--cached", "other.txt"]);
        let deletion_staged = source_generation(&git, &root).unwrap();
        assert_ne!(deletion_staged, clean);
        assert_ne!(deletion_staged, deleted);
        git_fixture(&root, &["reset", "-q", "--hard"]);
        assert_eq!(source_generation(&git, &root).unwrap(), clean);
        fs::write(root.join("new.txt"), b"AAAA").unwrap();
        let a = source_generation(&git, &root).unwrap();
        fs::write(root.join("new.txt"), b"BBBB").unwrap();
        let b = source_generation(&git, &root).unwrap();
        assert_ne!(a, clean);
        assert_ne!(b, a, "a same-size untracked byte change is source");
        fs::write(root.join("new.txt"), b"AAAA").unwrap();
        assert_eq!(source_generation(&git, &root).unwrap(), a, "A -> B -> A");
    }

    /// A git wrapper that runs the OS git for every query except the one
    /// whose argv contains `fault`, which it answers as `failure` describes.
    fn faulty_git(scripts: &Path, name: &str, fault: &str, failure: &str) -> Git {
        use std::os::unix::fs::PermissionsExt;
        let loaded = checkout_policy();
        let wrapper = scripts.join(name);
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \" $* \" in\n  *\" {fault} \"*) {failure} ;;\nesac\nexec /usr/bin/git \"$@\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        crate::test_files::wait_until_executable(&wrapper);
        Git::from_settings(
            &wrapper,
            &loaded.policy.environment.helper_git_environment,
            &loaded.policy.environment.helper_git_config_overrides,
        )
    }

    /// Every git query feeding the generation must succeed. A diff that
    /// fails before or after streaming part of its output, or a HEAD query
    /// that cannot run, is an error and never a well-formed digest.
    #[test]
    fn generation_fails_closed_when_a_git_query_fails() {
        let Some(git) = os_git() else {
            eprintln!("skipped: OS-owned git unavailable");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let scripts = tempfile::tempdir().unwrap();
        let scripts = fs::canonicalize(scripts.path()).unwrap();
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        fs::write(root.join("staged.txt"), b"staged\n").unwrap();
        git_fixture(&root, &["init", "-q"]);
        git_fixture(&root, &["add", "-A"]);
        git_fixture(&root, &["commit", "-q", "-m", "seed"]);
        fs::write(root.join("staged.txt"), b"staged\nedit\n").unwrap();
        git_fixture(&root, &["add", "staged.txt"]);
        fs::write(root.join("seed.txt"), b"seed\nedit\n").unwrap();
        let expected = source_generation(&git, &root).unwrap();
        // The wrapper itself is transparent: a fault that never matches
        // yields the OS git generation, so each failure below is the
        // injected one.
        let transparent = faulty_git(&scripts, "transparent", "no-such-arg", "exit 1");
        assert_eq!(source_generation(&transparent, &root).unwrap(), expected);
        let staged_failure = "diff --cached --binary";
        let unstaged_failure = "diff --binary";
        let cases = [
            ("staged-exit", staged_failure, "exit 1"),
            (
                "staged-partial",
                staged_failure,
                "/usr/bin/git \"$@\"; exit 1",
            ),
            ("unstaged-exit", unstaged_failure, "exit 128"),
            (
                "unstaged-partial",
                unstaged_failure,
                "/usr/bin/git \"$@\"; exit 1",
            ),
            ("unstaged-signal", unstaged_failure, "kill -9 $$"),
        ];
        for (name, fault, failure) in cases {
            let faulty = faulty_git(&scripts, name, fault, failure);
            assert_eq!(
                source_generation(&faulty, &root),
                Err(SourceError("git diff failed")),
                "{name}"
            );
        }
        // A HEAD query that fails on a born branch is not an unborn HEAD.
        for (name, failure) in [("head-exit", "exit 128"), ("head-signal", "kill -9 $$")] {
            let faulty = faulty_git(&scripts, name, "rev-parse --verify HEAD", failure);
            assert_eq!(
                source_generation(&faulty, &root),
                Err(SourceError("source HEAD query failed")),
                "{name}"
            );
        }
        let missing = Git::from_settings(
            &scripts.join("missing-git"),
            &checkout_policy().policy.environment.helper_git_environment,
            &[],
        );
        assert!(source_generation(&missing, &root).is_err());
        assert_eq!(source_generation(&git, &root).unwrap(), expected);
    }

    /// An unborn HEAD is still a completed observation: its framing is kept
    /// and the staged and unstaged diffs of the empty tree succeed.
    #[test]
    fn unborn_head_keeps_its_framing() {
        let Some(git) = os_git() else {
            eprintln!("skipped: OS-owned git unavailable");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        git_fixture(&root, &["init", "-q"]);
        assert!(head_is_unborn(&git, &root));
        let empty = source_generation(&git, &root).unwrap();
        fs::write(root.join("seed.txt"), b"seed\n").unwrap();
        git_fixture(&root, &["add", "seed.txt"]);
        let staged = source_generation(&git, &root).unwrap();
        assert_ne!(staged, empty, "a staged file on an unborn HEAD is source");
        fs::write(root.join("seed.txt"), b"seed\nedit\n").unwrap();
        assert_ne!(source_generation(&git, &root).unwrap(), staged);
        git_fixture(&root, &["commit", "-q", "-m", "born"]);
        assert!(!head_is_unborn(&git, &root));
        git_fixture(&root, &["checkout", "-q", "--detach"]);
        assert!(
            !head_is_unborn(&git, &root),
            "a detached HEAD is not unborn"
        );
    }

    #[test]
    fn query_json_is_byte_identical_to_bash_printf() {
        assert_eq!(
            query_json(&"f".repeat(64)),
            format!(
                "{{\"schema\":\"kagiroi.build_source_generation.v1\",\"algorithm\":\"sha256\",\"digest\":\"sha256:{0}\",\"internal_key\":\"{0}\"}}\n",
                "f".repeat(64)
            )
        );
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        assert!(unsafe_untracked(b"/abs"));
        assert!(unsafe_untracked(b"a/../b"));
        assert!(!unsafe_untracked(b"a/..b"));
    }

    #[test]
    fn protected_generation_ignores_only_the_generated_outputs() {
        let Some(git) = os_git() else {
            return;
        };
        let outputs = [
            "docs/reference/traceability/doc-index.generated.yaml",
            "docs/reference/traceability/traceability-matrix.md",
            "docs/reference/traceability/interface-governance-matrix.md",
            "docs/reference/traceability/release-0.3.0-acceptance-matrix.md",
            "docs/reference/traceability/release-0.4.0-acceptance-matrix.md",
        ];
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        fs::create_dir_all(root.join("docs/reference/traceability")).unwrap();
        for path in outputs {
            fs::write(root.join(path), b"generated v0\n").unwrap();
        }
        fs::write(root.join("seed.txt"), b"input\n").unwrap();
        git_fixture(&root, &["init", "-q"]);
        git_fixture(&root, &["add", "-A"]);
        git_fixture(&root, &["commit", "-q", "-m", "protected source fixture"]);
        let observe = || docgen_protected_generation(&git, &root, &outputs).unwrap();
        let clean = observe();
        fs::write(root.join(outputs[0]), b"generated v1\n").unwrap();
        assert_eq!(observe(), clean);
        git_fixture(&root, &["add", outputs[0]]);
        assert_eq!(observe(), clean);
        fs::write(root.join("untracked.bin"), b"\0\xff\n").unwrap();
        let untracked = observe();
        assert_ne!(untracked, clean);
        fs::write(root.join("seed.txt"), b"other input\n").unwrap();
        assert_ne!(observe(), untracked);
        std::os::unix::fs::symlink("seed.txt", root.join("untracked-link")).unwrap();
        assert!(docgen_protected_generation(&git, &root, &outputs).is_err());
    }
}
