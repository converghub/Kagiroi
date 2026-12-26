//! Held, bounded producer inputs. Opening hashes every byte. The hash stays
//! valid only while all held file/parent versions and names remain exact. Only
//! a consumed, primitive-local receipt namespace witness can explain a changed
//! parent version.
//! No asset path, digest or claimed length is trusted from a receipt alone.
use super::namespace::{Transition, birth};
use crate::{bounded_payload_hash::Hasher, protected_data as data};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
};

struct Parent {
    directory: data::Directory,
    file: File,
    version: data::Identity,
    birth: u64,
    // The initial version above is immutable. This separate observation is
    // installed only after an exact, consumed local syscall witness. It is
    // never serialized, inherited by fresh readers or refreshed on mismatch.
    transition_after: RefCell<Option<data::Identity>>,
}
impl Parent {
    fn open(path: &Path) -> io::Result<Self> {
        let directory = data::Directory::protected(path)?;
        let before = fs::symlink_metadata(path)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let value = Self {
            directory,
            file,
            version: data::Identity::from(&before),
            birth: birth(&before)?,
            transition_after: RefCell::new(None),
        };
        value.check(None)?;
        Ok(value)
    }
    fn check(&self, transition: Option<&Transition>) -> io::Result<()> {
        let held = self.file.metadata()?;
        let named = fs::symlink_metadata(&self.directory.path)?;
        let current = data::Identity::from(&held);
        let observation = self.transition_after.borrow();
        let original_or_proven = observation.as_ref().unwrap_or(&self.version);
        let expected = match transition.filter(|value| value.path() == self.directory.path) {
            Some(value) => {
                if value.before() != (original_or_proven, self.birth)
                    || value.after().1 != self.birth
                {
                    return Err(data::invalid("containerization_asset_transition_gap"));
                }
                value.after().0
            }
            None => original_or_proven,
        };
        if !self.directory.unchanged()
            || birth(&held)? != self.birth
            || birth(&named)? != self.birth
            || data::Identity::from(&named) != current
            || current != *expected
        {
            return Err(data::invalid("containerization_asset_parent_changed"));
        }
        Ok(())
    }
    fn named_descriptor(&self, path: &Path, descriptor: &File, directory: bool) -> io::Result<()> {
        if path.parent() != Some(self.directory.path.as_path()) {
            return Err(data::invalid("containerization_asset_parent_scope_invalid"));
        }
        let name = CString::new(
            path.file_name()
                .ok_or_else(|| data::invalid("containerization_asset_name_missing"))?
                .as_bytes(),
        )
        .map_err(|_| data::invalid("containerization_asset_name_invalid"))?;
        // SAFETY: the held parent and NUL-terminated single-component name
        // remain valid. The returned fd is uniquely owned by `named`.
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | libc::O_CLOEXEC
                    | if directory { libc::O_DIRECTORY } else { 0 },
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let named = unsafe { File::from_raw_fd(fd) };
        let a = named.metadata()?;
        let b = descriptor.metadata()?;
        if data::Identity::from(&a) != data::Identity::from(&b) || birth(&a)? != birth(&b)? {
            return Err(data::invalid("containerization_asset_name_rebound"));
        }
        Ok(())
    }
}

pub(super) struct Asset {
    path: PathBuf,
    file: File,
    identity: data::Identity,
    birth: u64,
    parents: Vec<Parent>,
    digest: String,
}

impl Asset {
    pub(super) fn open(
        workspace: &Path,
        path: &Path,
        maximum: u64,
        mode: Option<u32>,
        executable: bool,
        payload: bool,
    ) -> io::Result<(Self, Vec<u8>)> {
        if !path.starts_with(workspace)
            || !path.is_absolute()
            || data::normalized(path)? != path
            || fs::canonicalize(path)? != path
        {
            return Err(data::invalid(
                "containerization_producer_asset_path_invalid",
            ));
        }
        let before = fs::symlink_metadata(path)?;
        if !before.is_file()
            || before.file_type().is_symlink()
            || before.uid() != unsafe { libc::geteuid() }
            || before.nlink() != 1
            || before.len() == 0
            || before.len() > maximum
            || before.mode() & 0o022 != 0
            || mode.is_some_and(|mode| before.mode() & 0o7777 != mode)
            || executable && before.mode() & 0o100 == 0
        {
            return Err(data::invalid(
                "containerization_producer_asset_shape_invalid",
            ));
        }
        let parents = path
            .ancestors()
            .skip(1)
            .take_while(|parent| parent.starts_with(workspace))
            .map(Parent::open)
            .collect::<io::Result<Vec<_>>>()?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        let mut asset = Self {
            path: path.into(),
            file,
            identity: data::Identity::from(&before),
            birth: birth(&before)?,
            parents,
            digest: String::new(),
        };
        let (digest, bytes) = asset.read(payload)?;
        asset.digest = digest;
        Ok((asset, bytes))
    }

    fn check_identity(&self) -> io::Result<()> {
        self.check_with_transition(None)
    }
    fn check_with_transition(&self, transition: Option<&Transition>) -> io::Result<()> {
        for parent in &self.parents {
            parent.check(transition)?;
        }
        for adjacent in self.parents.windows(2) {
            adjacent[1].named_descriptor(&adjacent[0].directory.path, &adjacent[0].file, true)?;
        }
        self.parents
            .first()
            .ok_or_else(|| data::invalid("containerization_asset_parent_missing"))?
            .named_descriptor(&self.path, &self.file, false)?;
        if data::Identity::from(&self.file.metadata()?) != self.identity
            || birth(&self.file.metadata()?)? != self.birth
            || birth(&fs::symlink_metadata(&self.path)?)? != self.birth
            || !self.identity.unchanged(&self.path)
        {
            return Err(data::invalid("containerization_producer_asset_changed"));
        }
        for parent in &self.parents {
            parent.check(transition)?;
        }
        Ok(())
    }

    fn read(&self, payload: bool) -> io::Result<(String, Vec<u8>)> {
        self.check_identity()?;
        let mut digest = Hasher::new()?;
        let mut bytes = Vec::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut offset = 0u64;
        loop {
            let limit = (self.identity.size + 1 - offset).min(buffer.len() as u64) as usize;
            let count = self.file.read_at(&mut buffer[..limit], offset)?;
            if count == 0 {
                break;
            }
            offset += count as u64;
            if offset > self.identity.size {
                return Err(data::invalid("containerization_producer_asset_grew"));
            }
            digest.update(&buffer[..count])?;
            if payload {
                bytes.extend_from_slice(&buffer[..count]);
            }
        }
        self.check_identity()?;
        if offset != self.identity.size {
            return Err(data::invalid("containerization_producer_asset_short_read"));
        }
        Ok((format!("sha256:{}", hex::encode(digest.finalize()?)), bytes))
    }

    /// The file, its parents and all their names are still the ones hashed.
    pub(super) fn verify(&self) -> io::Result<()> {
        self.check_identity()
    }

    pub(super) fn check_transition(&self, transition: &Transition) -> io::Result<()> {
        self.check_with_transition(Some(transition))
    }

    pub(super) fn covers_transition(&self, transition: &Transition) -> bool {
        self.parents
            .iter()
            .any(|parent| parent.directory.path == transition.path())
    }

    /// Call only after every asset accepted the same consumed witness. No
    /// filesystem observation is taken here and no original version changes.
    pub(super) fn retain_transition(&self, transition: &Transition) {
        for parent in &self.parents {
            if parent.directory.path == transition.path() {
                *parent.transition_after.borrow_mut() = Some(transition.after().0.clone());
            }
        }
    }

    pub(super) fn reference(&self) -> Value {
        json!({"path":self.path,"identity":self.identity,"created_unix_ns":self.birth,"sha256":self.digest})
    }

    pub(super) fn digest(&self) -> &str {
        &self.digest
    }

    pub(super) fn size(&self) -> u64 {
        self.identity.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsio;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_held_asset_rejects_an_original_mtime_restored_after_a_same_inode_write() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = root.join("kernel.elf");
        fs::write(&path, b"original bytes").unwrap();
        let writer = OpenOptions::new().write(true).open(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let before = fs::metadata(&path).unwrap();
        let (asset, _) = Asset::open(&root, &path, 64, Some(0o400), false, false).unwrap();
        crate::test_files::next_file_time();
        writer.write_at(b"original bytes", 0).unwrap();
        writer
            .set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            before.modified().unwrap()
        );
        assert!(asset.verify().is_err());
    }

    #[test]
    fn a_held_asset_rejects_unknown_entries_and_a_restored_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = root.join("kernel.elf");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let (asset, _) = Asset::open(&root, &path, 64, Some(0o400), false, false).unwrap();
        crate::test_files::next_file_time();
        fs::write(root.join("unknown"), b"foreign").unwrap();
        assert!(asset.verify().is_err());
        fs::remove_file(root.join("unknown")).unwrap();
        assert!(asset.verify().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn every_parent_descriptor_and_its_current_name_must_remain_original() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let directory = root.join("assets");
        fs::create_dir(&directory).unwrap();
        let path = directory.join("kernel.elf");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let (asset, _) = Asset::open(&root, &path, 64, Some(0o400), false, false).unwrap();
        let original = root.join("original-assets");
        fs::rename(&directory, &original).unwrap();
        fs::create_dir(&directory).unwrap();
        fs::copy(original.join("kernel.elf"), &path).unwrap();
        assert!(asset.verify().is_err());
        assert_eq!(fs::read(original.join("kernel.elf")).unwrap(), b"original");
    }

    #[test]
    fn streaming_binds_bytes_and_rejects_same_bytes_in_a_foreign_inode() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = root.join("worker");
        let bytes = vec![0x37; (2 << 20) + 1];
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
        let (asset, read) = Asset::open(&root, &path, 64 << 20, Some(0o500), true, true).unwrap();
        assert_eq!(read, bytes);
        assert_eq!(asset.digest(), fsio::sha256_label(&bytes));
        assert_eq!(asset.size(), bytes.len() as u64);
        asset.verify().unwrap();
        let old = root.join("original-worker");
        fs::rename(&path, &old).unwrap();
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(asset.verify().is_err());
        assert_eq!(fs::read(old).unwrap(), bytes);
    }

    #[test]
    fn a_writable_or_out_of_scope_input_is_not_a_producer_asset() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = root.join("kernel.elf");
        fs::write(&path, b"input").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Asset::open(&root, &path, 32, Some(0o400), false, false).is_err());
        assert!(Asset::open(&root.join("different"), &path, 32, None, false, false).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(Asset::open(&root, &path, 4, Some(0o400), false, false).is_err());
        assert!(Asset::open(&root, &path, 32, Some(0o400), true, false).is_err());
    }
}
