//! APFS clones of the files of a checked tree (#195 R2).
//!
//! A copy the runtime makes of a commit's tree (the Task's workspace and
//! verification copy, the isolated candidate lane's copy) can be made of
//! clones of a checkout whose files are that tree: each clone is a new inode
//! (nlink 1) whose unchanged blocks are shared with the original, so a write
//! to either one never reaches the other, and the copy costs no blocks until
//! it is written. The original is never written: it is opened read-only,
//! without following a symlink, and must be a regular file.
//!
//! A clone is not trusted for its content. The caller compares every cloned
//! file with the tree's blob (git, with every converting attribute unset) and
//! has git rewrite any file that differs or is missing, then checks the copy
//! again; what the copy holds is still exactly the tree. When no file can be
//! cloned (another volume, a filesystem without clones, another platform),
//! the caller writes the copy from the objects as before. Either way the
//! record says which, and why: a copy is never silently made another way.
//!
//! Each clone gets the mode git would give the file (0644, or 0755 when the
//! tree records it executable), no file flags and no extended attributes.
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path};

/// `copy_mechanism` of a copy whose files are clones checked against the tree.
pub(crate) const APFS_CLONE: &str = "apfs_clone_checked";
/// `copy_mechanism` of a copy git wrote from the objects.
pub(crate) const GIT_OBJECTS: &str = "git_objects";

/// What [`clone_listed`] did.
#[derive(Debug, Default)]
pub(crate) struct Cloned {
    /// Files cloned (each one checked to be a new, independent inode).
    pub files: u64,
    /// Their logical size.
    pub bytes: u64,
    /// Why cloning stopped before the last file (`None`: every file).
    pub stopped: Option<String>,
}

impl Cloned {
    /// No clone was asked for (the caller has no checkout to clone from).
    pub(crate) fn not_requested(reason: &str) -> Self {
        Self {
            stopped: Some(reason.to_string()),
            ..Self::default()
        }
    }

    /// The record of the attempt; `verified` is the caller's check of the
    /// clones against the tree (`None` when nothing was cloned).
    pub(crate) fn record(&self, verified: Option<&str>) -> Value {
        json!({
            "schema": "kagiroi.task.tree_clone.v1",
            "copy_mechanism": if self.files > 0 { APFS_CLONE } else { GIT_OBJECTS },
            "cloned_files": self.files,
            "cloned_logical_bytes": self.bytes,
            "clone_stopped": self.stopped,
            "content_check": verified,
            "acceptance_eligible": false,
            "release_proof": false,
        })
    }
}

/// Clones each listed file `from/<path>` (a relative, already admitted path;
/// `true` when the tree records it executable) to `to/<path>`. `to` is an
/// existing directory the caller has just made and owns; its directories are
/// made here. Stops at the first file that cannot be cloned and says why;
/// the files cloned until then stay (the caller checks and completes them).
pub(crate) fn clone_listed<'a>(
    from: &Path,
    to: &Path,
    files: impl IntoIterator<Item = (&'a str, bool)>,
) -> Cloned {
    let mut cloned = Cloned::default();
    let same_volume = match (fs::metadata(from), fs::symlink_metadata(to)) {
        (Ok(from), Ok(to)) => from.dev() == to.dev(),
        _ => false,
    };
    if !same_volume {
        cloned.stopped = Some("source_on_another_volume".into());
        return cloned;
    }
    let mut made = BTreeSet::new();
    for (path, executable) in files {
        let relative = Path::new(path);
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            cloned.stopped = Some("listed_path_not_relative".into());
            return cloned;
        }
        if let Some(parent) = relative.parent()
            && !parent.as_os_str().is_empty()
            && made.insert(parent.to_path_buf())
            && let Err(error) = fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(to.join(parent))
        {
            cloned.stopped = Some(format!("directory_create:{}", errno_name(&error)));
            return cloned;
        }
        match clone_file(&from.join(relative), &to.join(relative), executable) {
            Ok(bytes) => {
                cloned.files += 1;
                cloned.bytes += bytes;
            }
            Err(reason) => {
                cloned.stopped = Some(reason);
                return cloned;
            }
        }
    }
    cloned
}

fn errno_name(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::EXDEV) => "cross_device".into(),
        Some(libc::ENOTSUP) | Some(libc::ENOSYS) => "filesystem_without_clone".into(),
        Some(libc::ENOENT) => "not_found".into(),
        Some(libc::ELOOP) => "symlink".into(),
        Some(libc::EEXIST) => "exists".into(),
        Some(libc::EACCES) | Some(libc::EPERM) => "permission".into(),
        Some(code) => format!("errno_{code}"),
        None => "io".into(),
    }
}

/// Clones the regular file `source` to the new path `target` and gives the
/// clone git's mode, no flags and no extended attributes. The clone's size.
#[cfg(target_os = "macos")]
pub(crate) fn clone_file(source: &Path, target: &Path, executable: bool) -> Result<u64, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let original = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(source)
        .map_err(|e| format!("source_open:{}", errno_name(&e)))?;
    let mode = if executable { 0o755 } else { 0o644 };
    clone_opened(&original, target, mode, None).map(|(_, size)| size)
}

/// Share extents from the exact descriptor checked by the Task owner.
/// A private artifact must never pass through a checkout's public git mode.
#[cfg(target_os = "macos")]
pub(crate) fn clone_private(
    original: &fs::File,
    target: &Path,
    size: u64,
) -> Result<fs::File, String> {
    clone_opened(original, target, 0o600, Some(size)).map(|(file, _)| file)
}

/// An exported guest product stays read-only, including during staging.
#[cfg(target_os = "macos")]
pub(crate) fn clone_readonly(
    original: &fs::File,
    target: &Path,
    size: u64,
) -> Result<fs::File, String> {
    clone_opened(original, target, 0o400, Some(size)).map(|(file, _)| file)
}

#[cfg(target_os = "macos")]
fn clone_opened(
    original: &fs::File,
    target: &Path,
    mode: libc::mode_t,
    private_size: Option<u64>,
) -> Result<(fs::File, u64), String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    /// `CLONE_NOOWNERCOPY` of `<sys/clonefile.h>`: the clone is owned by the
    /// caller, never the original's owner.
    const CLONE_NOOWNERCOPY: u32 = 0x0002;
    let before = original
        .metadata()
        .map_err(|e| format!("source_stat:{}", errno_name(&e)))?;
    if !before.is_file() {
        return Err("source_entry_not_regular".into());
    }
    if let Some(size) = private_size
        && (before.nlink() != 1
            || before.len() != size
            || before.mode() & 0o7777 != u32::from(mode))
    {
        return Err("private_source_changed".into());
    }
    let name = std::ffi::CString::new(target.as_os_str().as_bytes())
        .map_err(|_| "target_path_invalid".to_string())?;
    // SAFETY: a valid descriptor and a NUL-terminated path; no other memory.
    let result = unsafe {
        libc::fclonefileat(
            original.as_raw_fd(),
            libc::AT_FDCWD,
            name.as_ptr(),
            CLONE_NOOWNERCOPY,
        )
    };
    if result != 0 {
        return Err(format!(
            "clone:{}",
            errno_name(&std::io::Error::last_os_error())
        ));
    }
    let clone = fs::OpenOptions::new()
        .read(true)
        .write(private_size.is_some() && mode == 0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(target)
        .map_err(|e| format!("clone_open:{}", errno_name(&e)))?;
    let after = clone
        .metadata()
        .map_err(|e| format!("clone_stat:{}", errno_name(&e)))?;
    if !after.is_file()
        || after.nlink() != 1
        || (after.dev(), after.ino()) == (before.dev(), before.ino())
        || after.len() != before.len()
    {
        return Err("clone_not_independent".into());
    }
    let fd = clone.as_raw_fd();
    // The clone already carries the original mode. Change it only when it
    // differs from the required mode, including any special mode bits.
    // SAFETY: plain descriptor calls on the clone this function made.
    if after.mode() & 0o7777 != u32::from(mode) && unsafe { libc::fchmod(fd, mode) } != 0 {
        return Err("clone_mode".into());
    }
    if std::os::macos::fs::MetadataExt::st_flags(&after) != 0
        && unsafe { libc::fchflags(fd, 0) } != 0
    {
        return Err("clone_flags".into());
    }
    strip_xattrs(fd)?;
    Ok((clone, after.len()))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn clone_file(_source: &Path, _target: &Path, _executable: bool) -> Result<u64, String> {
    Err("platform_without_clone".into())
}

/// Removes every extended attribute of the clone (a clone carries the
/// original's; git writes a file without any) apart from the system's
/// `com.apple.provenance`, which every file this process writes gets and no
/// process can remove.
#[cfg(target_os = "macos")]
const PROVENANCE: &[u8] = b"com.apple.provenance";

#[cfg(target_os = "macos")]
fn strip_xattrs(fd: libc::c_int) -> Result<(), String> {
    // SAFETY: a null buffer asks only for the size of the name list.
    let size = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0, 0) };
    if size < 0 {
        return Err("clone_xattr_list".into());
    }
    if size == 0 {
        return Ok(());
    }
    let mut names = vec![0u8; size as usize];
    // SAFETY: the buffer holds `names.len()` bytes.
    let size = unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len(), 0) };
    if size < 0 {
        return Err("clone_xattr_list".into());
    }
    for name in names[..size as usize]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty() && *name != PROVENANCE)
    {
        let name = std::ffi::CString::new(name).map_err(|_| "clone_xattr_name".to_string())?;
        // SAFETY: a NUL-terminated name from the list just read.
        if unsafe { libc::fremovexattr(fd, name.as_ptr(), 0) } != 0 {
            return Err("clone_xattr_remove".into());
        }
    }
    Ok(())
}

/// The `sh -c` program that checks a copy made of clones against `<tree>` and
/// completes it, in one command: git reads the tree into the copy's private
/// index (`GIT_INDEX_FILE`), hashes every file of the copy with the
/// repository's attributes (every converting one unset), and, when any file
/// is missing or differs, rewrites exactly those from the objects
/// (`read-tree --reset -u` keeps an entry whose file hashed equal) and checks
/// again. Arguments: git, its git directory, the copy, the tree. Prints
/// `verified_clone` or `rewritten_by_git`; exits non-zero when the copy still
/// differs. The configuration git gets is the runtime's fixed one.
pub(crate) const CHECK_CLONE_SCRIPT: &str = r#"set -u
git=$1; dir=$2; copy=$3; tree=$4
g() { "$git" -c core.hooksPath=/dev/null -c init.templateDir= -c core.fsmonitor=false -c core.attributesFile=/dev/null --git-dir "$dir" --work-tree "$copy" "$@"; }
g read-tree "$tree" || exit 70
g update-index -q --refresh >/dev/null 2>&1
g diff-files --quiet
status=$?
if [ "$status" -eq 0 ]; then echo verified_clone; exit 0; fi
[ "$status" -eq 1 ] || exit 71
g read-tree --reset -u "$tree" || exit 72
g diff-files --quiet || exit 73
echo rewritten_by_git
"#;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("/usr/bin/git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A committed checkout and a private bare repository reading its
    /// objects with every converting attribute unset (as the runtime's).
    fn checkout(root: &Path) -> (PathBuf, PathBuf, String) {
        let source = root.join("source");
        fs::create_dir_all(source.join("src")).unwrap();
        fs::write(source.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(source.join("src/lib.rs"), vec![b'x'; 1 << 20]).unwrap();
        fs::write(source.join("run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(source.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        git(&source, &["init", "-q"]);
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "c"]);
        let tree = git(&source, &["rev-parse", "HEAD^{tree}"]);
        let archive = root.join("archive.git");
        git(root, &["init", "-q", "--bare", archive.to_str().unwrap()]);
        fs::write(
            archive.join("objects/info/alternates"),
            format!("{}\n", source.join(".git/objects").display()),
        )
        .unwrap();
        crate::runner::write_raw_attributes(&archive).unwrap();
        (source, archive, tree)
    }

    const FILES: [(&str, bool); 3] = [
        ("Cargo.toml", false),
        ("run.sh", true),
        ("src/lib.rs", false),
    ];

    fn check(archive: &Path, copy: &Path, tree: &str, index: &Path) -> (i32, String) {
        let mut command = crate::domain::git_script_command(
            copy,
            CHECK_CLONE_SCRIPT,
            &[archive.to_str().unwrap(), copy.to_str().unwrap(), tree],
        );
        command.env("GIT_INDEX_FILE", index);
        let out = command.output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8(out.stdout).unwrap(),
        )
    }

    #[test]
    fn clones_are_independent_inodes_with_git_modes_and_no_shared_writes() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (source, archive, tree) = checkout(&root);
        fs::set_permissions(source.join("Cargo.toml"), fs::Permissions::from_mode(0o600)).unwrap();
        let copy = root.join("copy");
        fs::create_dir(&copy).unwrap();
        let cloned = clone_listed(&source, &copy, FILES);
        assert_eq!((cloned.files, cloned.stopped.as_deref()), (3, None));
        assert_eq!(
            cloned.bytes,
            fs::metadata(source.join("src/lib.rs")).unwrap().len() + 31
        );
        for (name, executable) in FILES {
            let (a, b) = (
                fs::metadata(source.join(name)).unwrap(),
                fs::metadata(copy.join(name)).unwrap(),
            );
            assert_ne!((a.dev(), a.ino()), (b.dev(), b.ino()), "{name}");
            assert_eq!(b.nlink(), 1, "{name}");
            let mode = if executable { 0o755 } else { 0o644 };
            assert_eq!(b.permissions().mode() & 0o7777, mode, "{name}");
        }
        assert_eq!(
            check(&archive, &copy, &tree, &root.join("index")),
            (0, "verified_clone\n".into())
        );
        // Copy on write both ways: a write to the copy never reaches the
        // checkout, and one to the checkout never reaches the copy.
        let original = fs::read(source.join("src/lib.rs")).unwrap();
        fs::write(copy.join("src/lib.rs"), "candidate\n").unwrap();
        assert_eq!(fs::read(source.join("src/lib.rs")).unwrap(), original);
        fs::write(source.join("Cargo.toml"), "trusted side changed\n").unwrap();
        assert_eq!(
            fs::read_to_string(copy.join("Cargo.toml")).unwrap(),
            "[package]\nname = \"x\"\n"
        );
        let record = cloned.record(Some("verified_clone"));
        assert_eq!(record["copy_mechanism"], APFS_CLONE);
        assert_eq!(record["acceptance_eligible"], false);
    }

    #[test]
    fn a_clone_that_differs_from_the_tree_is_rewritten_and_a_missing_file_written() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (source, archive, tree) = checkout(&root);
        // The checkout's working tree no longer holds the commit's bytes.
        fs::write(source.join("Cargo.toml"), "edited after the status check\n").unwrap();
        let copy = root.join("copy");
        fs::create_dir(&copy).unwrap();
        let cloned = clone_listed(&source, &copy, FILES.iter().copied().take(2));
        assert_eq!(cloned.files, 2);
        let kept = fs::metadata(copy.join("run.sh")).unwrap().ino();
        assert_eq!(
            check(&archive, &copy, &tree, &root.join("index")),
            (0, "rewritten_by_git\n".into())
        );
        assert_eq!(
            fs::read_to_string(copy.join("Cargo.toml")).unwrap(),
            "[package]\nname = \"x\"\n"
        );
        assert_eq!(
            fs::read(copy.join("src/lib.rs")).unwrap(),
            vec![b'x'; 1 << 20]
        );
        assert_eq!(
            fs::metadata(copy.join("run.sh")).unwrap().ino(),
            kept,
            "a checked clone stays"
        );
    }

    #[test]
    fn a_non_regular_or_missing_original_stops_cloning_and_says_why() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (source, _, _) = checkout(&root);
        std::os::unix::fs::symlink("/etc/hosts", source.join("link")).unwrap();
        let copy = root.join("copy");
        fs::create_dir(&copy).unwrap();
        let cloned = clone_listed(&source, &copy, [("Cargo.toml", false), ("link", false)]);
        assert_eq!(cloned.files, 1);
        assert_eq!(cloned.stopped.as_deref(), Some("source_open:symlink"));
        assert!(
            fs::symlink_metadata(copy.join("link")).is_err(),
            "nothing followed"
        );
        let copy = root.join("copy2");
        fs::create_dir(&copy).unwrap();
        let cloned = clone_listed(&source, &copy, [("absent", false)]);
        assert_eq!(
            (cloned.files, cloned.stopped.as_deref()),
            (0, Some("source_open:not_found"))
        );
        let cloned = clone_listed(&source, &copy, [("../escape", false)]);
        assert_eq!(cloned.stopped.as_deref(), Some("listed_path_not_relative"));
    }
}
