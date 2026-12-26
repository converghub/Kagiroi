//! #239 P3: the canonical profile's candidate snapshot.
//!
//! The canonical cycle never runs in a Task-side copy: its lane is created
//! from the source and applies the recorded diff itself. What a second copy
//! did for it was to apply that diff independently of the agent's index, to
//! give the tree's SHA-256 in its existing form, and to give the review diff
//! from that independent index. A Task-private index does all three without
//! writing or hashing a second copy of the source:
//!
//! - `candidate.git` is a bare repository in the run directory (owner-only).
//!   It reads the source's objects through an alternates entry (the same
//!   checked object directory as `archive.git`; the source commit is its
//!   HEAD, checked at the start and at `source-final`) and owns the objects
//!   it writes (the changed blobs). No lane's objects are referenced, so a
//!   lane's retirement leaves nothing here dangling. The closeout reclaims
//!   it with the other scratch areas once the review is recorded; nothing
//!   reads it after that (reflection rebuilds from the source and
//!   `review.diff`).
//! - Its index starts from the base tree the source names, never from the
//!   agent's index, and gets exactly the recorded diff (`apply --cached`).
//!   The resulting tree must be the agent's tree.
//! - The tree SHA-256 is the existing [`super::tree_digest`] form. Its base
//!   entries are the ones read from the agent's copy before the agent ran,
//!   when git had found that copy equal to the base tree; they are checked
//!   against git's listing of that tree. The changed entries come from the
//!   snapshot's blobs. The result is the map the old verify copy gave.
//!
//! A Git tree id, this SHA-256 and the broker's source generation stay three
//! different values; none is ever stored as another.

use super::{Run, git_oid, write_raw_attributes};
use crate::TaskError;
use crate::domain::{self, rejected, write_new};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// The scratch area of the snapshot (`closeout::SCRATCH_AREAS`).
pub(crate) const AREA: &str = "candidate.git";

/// The review's record of the snapshot.
pub(crate) const SCHEMA: &str = "kagiroi.task.candidate_snapshot.v1";

/// The private file the snapshot step writes the changed blobs to; inside
/// the area, so any closeout reclaims it.
const BLOBS: &str = "kagiroi-changed-blobs.batch";

/// The `sh -c` program of the `candidate-snapshot` step. Arguments: git, the
/// snapshot's git directory, the base tree, the recorded diff, the blob
/// file, then the changed blob ids. Reads the base tree into the index,
/// applies the diff to the index only, writes the tree and prints its id,
/// and writes the listed blobs (`cat-file --batch`) to the blob file, which
/// must not exist yet. The configuration git gets is the runtime's fixed one
/// (as `crate::tree_clone::CHECK_CLONE_SCRIPT`).
const SNAPSHOT_SCRIPT: &str = r#"set -u
git=$1; dir=$2; base=$3; patch=$4; out=$5; shift 5
g() { "$git" -c core.hooksPath=/dev/null -c init.templateDir= -c core.fsmonitor=false -c core.attributesFile=/dev/null --git-dir "$dir" "$@"; }
g read-tree "$base" || exit 70
g apply --cached -- "$patch" || exit 71
tree=$(g write-tree) || exit 72
set -C
if [ "$#" -gt 0 ]; then
  printf '%s\n' "$@" | g cat-file --batch > "$out" || exit 73
else
  : > "$out" || exit 73
fi
printf '%s\n' "$tree"
"#;

/// What the snapshot is made from. Every value was checked before: the
/// object directory by `source_root`, the trees by git, the diff and the
/// change record by the agent steps.
pub(super) struct Inputs<'a> {
    pub objects: &'a Path,
    pub format: &'a str,
    pub base_tree: &'a str,
    pub changed_tree: &'a str,
    pub patch: &'a str,
    /// `git diff-index --raw -z --no-renames --no-abbrev` of the agent's
    /// change, already accepted by `checked_changes`.
    pub raw: &'a [u8],
    /// [`super::tree_entries`] of the agent's copy before the agent ran.
    pub base_entries: &'a BTreeMap<String, String>,
    /// Git's listing of the base tree.
    pub names: &'a BTreeSet<String>,
    pub executable: &'a BTreeSet<String>,
}

pub(super) struct CandidateSnapshot {
    git_dir: String,
    base_tree: String,
    verified_tree: String,
    tree_sha256: String,
}

impl CandidateSnapshot {
    /// `candidate-init` and `candidate-snapshot`: the Task-private index of
    /// the base tree with the recorded diff applied, its tree equal to the
    /// agent's, and the tree SHA-256.
    pub(super) fn build(run: &mut Run<'_>, inputs: &Inputs<'_>) -> Result<Self, TaskError> {
        check_base(inputs.base_entries, inputs.names, inputs.executable)?;
        let changes = parse_changes(inputs.raw)?;
        let dir = run.dir.clone();
        let repository = dir.join(AREA);
        let git_dir = repository
            .to_str()
            .ok_or_else(|| rejected("candidate_path_non_utf8"))?
            .to_string();
        let objects = inputs
            .objects
            .to_str()
            .filter(|path| !path.contains(['\n', '\r']))
            .ok_or_else(|| rejected("source_object_directory_unresolved"))?;
        run.git(
            "candidate-init",
            &dir,
            &[
                "init",
                "--bare",
                "--quiet",
                &format!("--object-format={}", inputs.format),
                &git_dir,
            ],
        )?;
        fs::create_dir_all(repository.join("objects/info"))?;
        write_new(
            &repository.join("objects/info/alternates"),
            format!("{objects}\n").as_bytes(),
        )?;
        write_raw_attributes(&repository)?;
        let blobs = repository.join(BLOBS);
        let blobs_text = blobs
            .to_str()
            .ok_or_else(|| rejected("candidate_path_non_utf8"))?
            .to_string();
        let wanted: Vec<&str> = changes
            .iter()
            .filter_map(|change| change.blob.as_deref())
            .collect();
        let mut args = vec![
            git_dir.as_str(),
            inputs.base_tree,
            inputs.patch,
            blobs_text.as_str(),
        ];
        args.extend(wanted.iter().copied());
        let command = domain::git_script_command(&dir, SNAPSHOT_SCRIPT, &args);
        let receipt = run.step("candidate-snapshot", command, "host-trusted-git-diagnostic")?;
        if receipt.exit_code != Some(0) {
            return Err(rejected("candidate-snapshot_failed"));
        }
        let verified_tree = git_oid(&receipt.stdout, inputs.format)?;
        if verified_tree != inputs.changed_tree {
            return Err(rejected("candidate_tree_differs_from_agent_tree"));
        }
        let contents = read_batch(&blobs, &wanted)?;
        fs::remove_file(&blobs)?;
        let entries = overlay(inputs.base_entries, &changes, &contents)?;
        Ok(Self {
            git_dir,
            base_tree: inputs.base_tree.to_string(),
            verified_tree,
            tree_sha256: super::entries_digest(&entries)?,
        })
    }

    pub(super) fn verified_tree(&self) -> &str {
        &self.verified_tree
    }

    pub(super) fn tree_sha256(&self) -> &str {
        &self.tree_sha256
    }

    /// `candidate-status`: after the cycle, the private index still writes
    /// the verified tree.
    pub(super) fn sealed(&self, run: &mut Run<'_>, format: &str) -> Result<bool, TaskError> {
        let dir = run.dir.clone();
        let tree = run.git(
            "candidate-status",
            &dir,
            &["--git-dir", &self.git_dir, "write-tree"],
        )?;
        Ok(git_oid(&tree, format)? == self.verified_tree)
    }

    /// `review-diff`: the review diff, from the private index.
    pub(super) fn review_diff(
        &self,
        run: &mut Run<'_>,
        diff_args: &[&str],
    ) -> Result<Vec<u8>, TaskError> {
        let dir = run.dir.clone();
        let mut args = vec!["--git-dir", self.git_dir.as_str()];
        args.extend_from_slice(diff_args);
        run.git("review-diff", &dir, &args)
    }

    /// The review's record. The area is reclaimed by the closeout, so it
    /// is named, never offered as a workspace to read.
    pub(super) fn record(&self) -> Value {
        json!({
            "schema": SCHEMA,
            "area": AREA,
            "reclaimed_by": "closeout",
            "objects": "task_owned_with_source_alternate",
            "base_git_tree": self.base_tree,
            "verified_git_tree": self.verified_tree,
            "tree_sha256": self.tree_sha256,
            "tree_sha256_basis": "base_copy_entries_checked_against_git_listing_with_snapshot_blobs",
        })
    }
}

/// One accepted change of the agent's record.
#[derive(Debug, PartialEq)]
struct Change {
    path: String,
    kind: Kind,
    /// The new git mode and blob id; `None` for a deletion.
    mode: Option<String>,
    blob: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Added,
    Modified,
    Deleted,
}

/// The change record `checked_changes` accepted, with the new modes and ids.
fn parse_changes(raw: &[u8]) -> Result<Vec<Change>, TaskError> {
    let invalid = || rejected("candidate_change_record_invalid");
    let mut fields = raw.split(|byte| *byte == 0);
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        if meta.is_empty() {
            break;
        }
        let path = fields.next().ok_or_else(invalid)?;
        let meta = std::str::from_utf8(meta).map_err(|_| invalid())?;
        let path = std::str::from_utf8(path).map_err(|_| invalid())?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [_, new_mode, _, new_oid, status] = parts[..] else {
            return Err(invalid());
        };
        let regular = matches!(new_mode, "100644" | "100755");
        let hex = !new_oid.is_empty() && new_oid.bytes().all(|b| b.is_ascii_hexdigit());
        let kind = match status {
            "A" if regular && hex => Kind::Added,
            "M" if regular && hex => Kind::Modified,
            "D" if new_mode == "000000" => Kind::Deleted,
            _ => return Err(invalid()),
        };
        let (mode, blob) = match kind {
            Kind::Deleted => (None, None),
            _ => (Some(new_mode.to_string()), Some(new_oid.to_string())),
        };
        changes.push(Change {
            path: path.to_string(),
            kind,
            mode,
            blob,
        });
    }
    Ok(changes)
}

/// The base entries are exactly git's listing of the base tree: the same
/// paths, executable exactly where git records 100755.
fn check_base(
    base: &BTreeMap<String, String>,
    names: &BTreeSet<String>,
    executable: &BTreeSet<String>,
) -> Result<(), TaskError> {
    let same = base.len() == names.len()
        && base.iter().all(|(path, entry)| {
            names.contains(path)
                && entry.starts_with(if executable.contains(path) {
                    "100755 "
                } else {
                    "100644 "
                })
        });
    if !same {
        return Err(rejected("candidate_base_entries_differ_from_listing"));
    }
    Ok(())
}

/// Reads `cat-file --batch` output for exactly `wanted`, in order, and
/// returns each blob's content SHA-256. The content is streamed, never held.
fn read_batch(path: &Path, wanted: &[&str]) -> Result<BTreeMap<String, String>, TaskError> {
    let invalid = || rejected("candidate_blob_batch_invalid");
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut digests = BTreeMap::new();
    let mut header = Vec::new();
    for oid in wanted {
        header.clear();
        reader.read_until(b'\n', &mut header)?;
        let line = std::str::from_utf8(&header).map_err(|_| invalid())?;
        let mut fields = line.trim_end_matches('\n').split(' ');
        let (Some(id), Some("blob"), Some(size), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid());
        };
        if id != *oid {
            return Err(invalid());
        }
        let size: u64 = size.parse().map_err(|_| invalid())?;
        let mut hasher = Sha256::new();
        let copied = std::io::copy(&mut (&mut reader).take(size), &mut hasher)?;
        let mut end = [0u8; 1];
        if copied != size || reader.read(&mut end)? != 1 || end != *b"\n" {
            return Err(invalid());
        }
        digests.insert(id.to_string(), format!("{:x}", hasher.finalize()));
    }
    if reader.read(&mut [0u8; 1])? != 0 {
        return Err(invalid());
    }
    Ok(digests)
}

/// The base entries with the changes applied, in [`super::tree_entries`]'s
/// form: `<git mode> <content sha256>` by path.
fn overlay(
    base: &BTreeMap<String, String>,
    changes: &[Change],
    contents: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, TaskError> {
    let mut entries = base.clone();
    for change in changes {
        let present = entries.contains_key(&change.path);
        // An addition is new to the base; a change or deletion is in it.
        if present == (change.kind == Kind::Added) {
            return Err(rejected("candidate_change_differs_from_base"));
        }
        match (&change.mode, &change.blob) {
            (Some(mode), Some(blob)) => {
                let content = contents
                    .get(blob)
                    .ok_or_else(|| rejected("candidate_blob_batch_invalid"))?;
                entries.insert(change.path.clone(), format!("{mode} {content}"));
            }
            _ => {
                entries.remove(&change.path);
            }
        }
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "candidate_snapshot_tests.rs"]
mod tests;
