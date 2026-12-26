//! #239 P3: the candidate snapshot's tree SHA-256 equals the digest of a
//! copy with the diff applied (the verify copy it replaces), and its blob,
//! change and base checks refuse what does not match.

use super::super::{entries_digest, tree_digest, tree_entries};
use super::{Change, Kind, check_base, overlay, parse_changes, read_batch};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("/usr/bin/git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output.stdout
}

fn batch(dir: &Path, oids: &[&str]) -> Vec<u8> {
    let mut child = Command::new("/usr/bin/git")
        .args(["cat-file", "--batch"])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for oid in oids {
        writeln!(input, "{oid}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    output.stdout
}

fn write(root: &Path, path: &str, content: &str, mode: u32) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, content).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
}

/// A committed checkout: its working tree is the base copy.
fn checkout(root: &Path) -> BTreeMap<String, String> {
    write(root, "Cargo.toml", "[package]\nname = \"x\"\n", 0o644);
    write(root, "src/lib.rs", "pub fn f() {}\n", 0o644);
    write(root, "run.sh", "#!/bin/sh\n", 0o755);
    write(root, "docs/a b/notes.md", "spaced\n", 0o644);
    write(root, "docs/gone.md", "old\n", 0o644);
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    tree_entries(root).unwrap()
}

fn listing(base: &BTreeMap<String, String>) -> (BTreeSet<String>, BTreeSet<String>) {
    let names = base.keys().cloned().collect();
    let executable = base
        .iter()
        .filter(|(_, entry)| entry.starts_with("100755 "))
        .map(|(path, _)| path.clone())
        .collect();
    (names, executable)
}

#[test]
fn the_snapshot_digest_equals_the_digest_of_a_copy_with_the_diff_applied() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let base = checkout(root);
    let (names, executable) = listing(&base);
    check_base(&base, &names, &executable).unwrap();
    // A file git does not list, or another executable bit, is not the base.
    let mut extra = base.clone();
    extra.insert("stray.txt".into(), "100644 00".into());
    assert!(check_base(&extra, &names, &executable).is_err());
    assert!(check_base(&base, &names, &BTreeSet::new()).is_err());

    // Modify (and make executable), add in a new directory, delete, and
    // change only the mode of another file.
    write(root, "src/lib.rs", "pub fn f() {}\npub fn g() {}\n", 0o755);
    write(root, "src/new/mod.rs", "pub mod new;\n", 0o644);
    fs::remove_file(root.join("docs/gone.md")).unwrap();
    fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
    git(root, &["add", "-A"]);
    let raw = git(
        root,
        &[
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-abbrev",
            "HEAD",
            "--",
        ],
    );
    let changes = parse_changes(&raw).unwrap();
    assert_eq!(changes.len(), 4, "{changes:?}");
    let wanted: Vec<&str> = changes.iter().filter_map(|c| c.blob.as_deref()).collect();
    let file = root.join(".git/batch");
    fs::write(&file, batch(root, &wanted)).unwrap();
    let contents = read_batch(&file, &wanted).unwrap();
    let entries = overlay(&base, &changes, &contents).unwrap();

    // The old verify copy: the changed working tree, hashed from its files.
    assert_eq!(entries, tree_entries(root).unwrap());
    assert_eq!(
        entries_digest(&entries).unwrap(),
        tree_digest(root).unwrap()
    );
    assert_ne!(entries_digest(&base).unwrap(), tree_digest(root).unwrap());
}

#[test]
fn a_batch_that_is_not_exactly_the_wanted_blobs_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    checkout(root);
    let blob = String::from_utf8(git(root, &["rev-parse", "HEAD:src/lib.rs"])).unwrap();
    let blob = blob.trim();
    let other = String::from_utf8(git(root, &["rev-parse", "HEAD:Cargo.toml"])).unwrap();
    let other = other.trim();
    let tree = String::from_utf8(git(root, &["rev-parse", "HEAD:src"])).unwrap();
    let tree = tree.trim();
    let file = root.join(".git/batch");
    let refused = |bytes: &[u8], wanted: &[&str]| {
        fs::write(&file, bytes).unwrap();
        let error = read_batch(&file, wanted).unwrap_err().to_string();
        assert!(error.contains("candidate_blob_batch_invalid"), "{error}");
    };
    let good = batch(root, &[blob]);
    fs::write(&file, &good).unwrap();
    assert_eq!(read_batch(&file, &[blob]).unwrap().len(), 1);

    // Another object, a missing one, a tree, a cut and a trailing record.
    refused(&batch(root, &[other]), &[blob]);
    refused(format!("{blob} missing\n").as_bytes(), &[blob]);
    refused(&batch(root, &[tree]), &[tree]);
    refused(&good[..good.len() - 3], &[blob]);
    refused(&[good.as_slice(), good.as_slice()].concat(), &[blob]);
    let mut wrong_end = good.clone();
    *wrong_end.last_mut().unwrap() = b'x';
    refused(&wrong_end, &[blob]);
    // Fewer records than wanted.
    refused(&good, &[blob, blob]);
}

#[test]
fn a_change_record_must_match_the_base_and_the_accepted_kinds() {
    let base: BTreeMap<String, String> = [("a.rs".to_string(), "100644 aa".to_string())].into();
    let contents: BTreeMap<String, String> = [("b1".to_string(), "bb".to_string())].into();
    let change = |path: &str, kind: Kind| Change {
        path: path.into(),
        kind,
        mode: (kind != Kind::Deleted).then(|| "100644".into()),
        blob: (kind != Kind::Deleted).then(|| "b1".into()),
    };
    let refused = |changes: &[Change]| {
        let error = overlay(&base, changes, &contents).unwrap_err().to_string();
        assert!(
            error.contains("candidate_change_differs_from_base"),
            "{error}"
        );
    };
    refused(&[change("a.rs", Kind::Added)]);
    refused(&[change("new.rs", Kind::Modified)]);
    refused(&[change("new.rs", Kind::Deleted)]);
    let entries = overlay(
        &base,
        &[change("a.rs", Kind::Modified), change("n.rs", Kind::Added)],
        &contents,
    )
    .unwrap();
    assert_eq!(entries["a.rs"], "100644 bb");
    assert_eq!(entries["n.rs"], "100644 bb");
    assert!(
        overlay(&base, &[change("a.rs", Kind::Deleted)], &contents)
            .unwrap()
            .is_empty()
    );

    // Only regular files added, modified or deleted; renames are never asked
    // for (`--no-renames`), and a symlink or submodule mode is refused.
    let oid = "1".repeat(40);
    let zero = "0".repeat(40);
    let record = |meta: String, path: &str| format!("{meta}\0{path}\0").into_bytes();
    for meta in [
        format!(":100644 120000 {oid} {oid} M"),
        format!(":000000 160000 {zero} {oid} A"),
        format!(":100644 100644 {oid} {oid} R100"),
        format!(":100644 100644 {oid} {oid} T"),
        format!(":100644 100644 {oid} zz M"),
        format!(":100644 000000 {oid} {zero}"),
    ] {
        assert!(
            parse_changes(&record(meta.clone(), "a.rs")).is_err(),
            "{meta}"
        );
    }
    assert_eq!(
        parse_changes(&record(format!(":100644 000000 {oid} {zero} D"), "a.rs")).unwrap(),
        vec![Change {
            path: "a.rs".into(),
            kind: Kind::Deleted,
            mode: None,
            blob: None
        }]
    );
}
