//! Purpose-limited temporary storage for gate streams and synchronous docgen.
//! No recursive deletion and no cleanup on Drop, timeout or unknown outcome.

use super::{hostproc, identity, invalid, uid};
use std::collections::BTreeSet;
use std::ffi::{CString, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const DOCGEN_NAMES: [&str; 5] = [
    "doc-index.generated.yaml",
    "traceability-matrix.md",
    "interface-governance-matrix.md",
    "release-0.3.0-acceptance-matrix.md",
    "release-0.4.0-acceptance-matrix.md",
];

fn token_name(prefix: &str) -> io::Result<CString> {
    let token = hostproc::random_hex(16).ok_or_else(|| invalid("urandom unavailable"))?;
    CString::new(format!("{prefix}{token}")).map_err(|_| invalid("temporary name invalid"))
}

fn parent_at(path: &Path) -> io::Result<(PathBuf, File)> {
    // macOS's standard temporary root can have symlink ancestors. Resolve the
    // parent once, then use the opened directory for creation and unlink.
    let path = fs::canonicalize(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    let before = fs::symlink_metadata(&path)?;
    let opened = file.metadata()?;
    if !opened.is_dir() || before.dev() != opened.dev() || before.ino() != opened.ino() {
        return Err(invalid("temporary parent identity changed"));
    }
    Ok((path, file))
}

fn open_at(parent: &File, name: &CString, flags: i32, mode: u32) -> io::Result<File> {
    // SAFETY: parent remains open and name is NUL-terminated for the call.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            // C varargs integer promotion: macOS mode_t is u16.
            mode as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn unlink_at(parent: &File, name: &CString, flags: i32) -> io::Result<()> {
    // SAFETY: the descriptor and NUL-terminated name are valid for this call.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// An owned, anonymous read/write spool. The name is removed before any child
/// is handed the descriptor. Closing a descriptor is not a termination proof;
/// supervision and custody remain the caller's responsibility.
pub fn anonymous_gate_spool() -> io::Result<File> {
    anonymous_gate_spool_at(&std::env::temp_dir())
}

fn anonymous_gate_spool_at(parent: &Path) -> io::Result<File> {
    let (_, parent) = parent_at(parent)?;
    for _ in 0..128 {
        let name = token_name("kagiroi-gate-spool-")?;
        let file = match open_at(
            &parent,
            &name,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            0o600,
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let named = open_at(&parent, &name, libc::O_RDONLY, 0)?;
        if !metadata.is_file()
            || metadata.uid() != uid()
            || metadata.nlink() != 1
            || metadata.mode() & 0o7777 != 0o600
            || identity(&metadata) != identity(&named.metadata()?)
        {
            return Err(invalid("gate spool identity changed; named file retained"));
        }
        unlink_at(&parent, &name, 0)?;
        if file.metadata()?.nlink() != 0 {
            return Err(invalid("gate spool has an unknown remaining link"));
        }
        return Ok(file);
    }
    Err(invalid("unable to create gate spool"))
}

/// Exactly one private flat directory for the five docgen outputs. Dropping
/// this handle intentionally retains the directory. Only the caller which has
/// returned from synchronous in-process docgen may request explicit cleanup.
pub struct DocgenStage {
    path: PathBuf,
    parent: File,
    name: CString,
    directory: File,
    device: u64,
    inode: u64,
}

impl DocgenStage {
    pub fn create() -> io::Result<Self> {
        Self::create_at(&std::env::temp_dir())
    }

    fn create_at(parent: &Path) -> io::Result<Self> {
        let (path, parent) = parent_at(parent)?;
        for _ in 0..128 {
            let name = token_name("kagiroi-docgen-currentness-")?;
            // SAFETY: directory descriptor and name remain live for mkdirat.
            if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(error);
            }
            let directory = open_at(&parent, &name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
            let metadata = directory.metadata()?;
            let stage = Self {
                path: path.join(std::ffi::OsStr::from_bytes(name.as_bytes())),
                parent,
                name,
                directory,
                device: metadata.dev(),
                inode: metadata.ino(),
            };
            stage.verify_directory()?;
            return Ok(stage);
        }
        Err(invalid("unable to create docgen stage"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn verify_directory(&self) -> io::Result<()> {
        let opened = self.directory.metadata()?;
        let named = open_at(
            &self.parent,
            &self.name,
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )?;
        let path = fs::symlink_metadata(&self.path)?;
        for metadata in [opened, named.metadata()?, path] {
            if !metadata.is_dir()
                || metadata.dev() != self.device
                || metadata.ino() != self.inode
                || metadata.uid() != uid()
                || metadata.mode() & 0o7777 != 0o700
            {
                return Err(invalid("docgen stage identity changed; retained"));
            }
        }
        Ok(())
    }

    fn names(&self) -> io::Result<BTreeSet<OsString>> {
        self.verify_directory()?;
        let mut names = BTreeSet::new();
        for entry in fs::read_dir(&self.path)?.take(DOCGEN_NAMES.len() + 1) {
            let name = entry?.file_name();
            if !DOCGEN_NAMES.iter().any(|allowed| name == *allowed) || !names.insert(name) {
                return Err(invalid("unknown docgen stage entry; retained"));
            }
        }
        self.verify_directory()?;
        Ok(names)
    }

    /// No child is launched by docgen; call only after its synchronous I/O
    /// has returned. Unknown names/types, identity drift or unlink errors are
    /// returned to the caller, which must report the retained stage as blocked.
    pub fn cleanup_after_synchronous_docgen(self) -> io::Result<()> {
        self.cleanup_with(|| {})
    }

    fn cleanup_with(self, before_unlink: impl FnOnce()) -> io::Result<()> {
        let names = self.names()?;
        let mut files = Vec::with_capacity(names.len());
        for name in &names {
            let name = CString::new(name.as_bytes()).map_err(|_| invalid("docgen name invalid"))?;
            let file = open_at(&self.directory, &name, libc::O_RDONLY, 0)?;
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.uid() != uid()
                || metadata.nlink() != 1
                || metadata.mode() & 0o022 != 0
            {
                return Err(invalid("unknown docgen output identity; retained"));
            }
            files.push((name, file, metadata));
        }
        before_unlink();
        if self.names()? != names {
            return Err(invalid("docgen output set changed; retained"));
        }
        for (name, file, metadata) in files {
            self.verify_directory()?;
            let current = open_at(&self.directory, &name, libc::O_RDONLY, 0)?;
            if identity(&current.metadata()?) != identity(&metadata)
                || identity(&file.metadata()?) != identity(&metadata)
            {
                return Err(invalid("docgen output changed before cleanup; retained"));
            }
            unlink_at(&self.directory, &name, 0)?;
            if file.metadata()?.nlink() != 0 {
                return Err(invalid("docgen output acquired an unknown link; retained"));
            }
        }
        self.verify_directory()?;
        unlink_at(&self.parent, &self.name, libc::AT_REMOVEDIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::symlink;

    #[test]
    fn spool_is_anonymous_private_cloexec_and_read_write() {
        let parent = tempfile::tempdir().unwrap();
        let mut spool = anonymous_gate_spool_at(parent.path()).unwrap();
        assert_eq!(spool.metadata().unwrap().nlink(), 0);
        assert_eq!(spool.metadata().unwrap().mode() & 0o7777, 0o600);
        // SAFETY: fcntl reads flags of an open owned descriptor.
        assert_ne!(
            unsafe { libc::fcntl(spool.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        spool.write_all(b"owned stream").unwrap();
        spool.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = Vec::new();
        spool.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"owned stream");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn docgen_known_outputs_are_removed_only_after_explicit_completion() {
        let parent = tempfile::tempdir().unwrap();
        let stage = DocgenStage::create_at(parent.path()).unwrap();
        let path = stage.path().to_owned();
        for name in DOCGEN_NAMES {
            fs::write(path.join(name), b"generated").unwrap();
        }
        stage.cleanup_after_synchronous_docgen().unwrap();
        assert!(!path.exists());
        let unknown = DocgenStage::create_at(parent.path()).unwrap();
        let path = unknown.path().to_owned();
        drop(unknown);
        assert!(path.is_dir(), "Drop cannot confirm an operation ended");
    }

    #[test]
    fn docgen_unknown_or_symlink_or_hardlinked_output_retains_everything() {
        let parent = tempfile::tempdir().unwrap();
        for kind in ["unknown", "symlink", "directory", "hardlink"] {
            let stage = DocgenStage::create_at(parent.path()).unwrap();
            let path = stage.path().to_owned();
            let first = path.join(DOCGEN_NAMES[0]);
            fs::write(&first, b"known").unwrap();
            match kind {
                "unknown" => fs::write(path.join("not-owned"), b"retain").unwrap(),
                "symlink" => symlink(&first, path.join(DOCGEN_NAMES[1])).unwrap(),
                "directory" => fs::create_dir(path.join(DOCGEN_NAMES[1])).unwrap(),
                "hardlink" => fs::hard_link(&first, parent.path().join("external-link")).unwrap(),
                _ => unreachable!(),
            }
            assert!(stage.cleanup_after_synchronous_docgen().is_err());
            assert_eq!(fs::read(&first).unwrap(), b"known");
        }
    }

    #[test]
    fn docgen_replaced_directory_is_retained_and_never_followed() {
        let parent = tempfile::tempdir().unwrap();
        let stage = DocgenStage::create_at(parent.path()).unwrap();
        let path = stage.path().to_owned();
        fs::write(path.join(DOCGEN_NAMES[0]), b"original").unwrap();
        let moved = parent.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join(DOCGEN_NAMES[0]), b"replacement").unwrap();
        assert!(stage.cleanup_after_synchronous_docgen().is_err());
        assert_eq!(fs::read(moved.join(DOCGEN_NAMES[0])).unwrap(), b"original");
        assert_eq!(
            fs::read(path.join(DOCGEN_NAMES[0])).unwrap(),
            b"replacement"
        );
    }

    #[test]
    fn docgen_mutation_between_plan_and_cleanup_retains_outputs() {
        let parent = tempfile::tempdir().unwrap();
        let stage = DocgenStage::create_at(parent.path()).unwrap();
        let path = stage.path().to_owned();
        let first = path.join(DOCGEN_NAMES[0]);
        fs::write(&first, b"old").unwrap();
        assert!(
            stage
                .cleanup_with(|| fs::write(&first, b"changed").unwrap())
                .is_err()
        );
        assert_eq!(fs::read(&first).unwrap(), b"changed");
    }
}
