//! Bounded held-file reads shared by derived-input and guest projections. Every recheck hashes
//! the held file again; there is no cross-run or metadata-only digest cache.
//! The serialized binding keeps the existing Bash manifest format.
use crate::{
    bounded_payload_hash::Hasher, fsio::BindingIdentity, hostproc, protected_data as data,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_FILE: u64 = 1024 << 20;
const MAX_RECORD: u64 = 16 << 20;

fn check_deadline(deadline: u64) -> io::Result<()> {
    if hostproc::monotonic_ms() >= deadline {
        Err(data::invalid("protected_asset_read_deadline"))
    } else {
        Ok(())
    }
}
fn directory_identity(m: &fs::Metadata) -> Option<(u64, u64, u32, u32, u32)> {
    (m.is_dir() && !m.file_type().is_symlink())
        .then(|| (m.dev(), m.ino(), m.mode(), m.uid(), m.gid()))
}
struct Parent {
    path: PathBuf,
    file: File,
    identity: (u64, u64, u32, u32, u32),
}
impl Parent {
    fn read(path: &Path) -> io::Result<Self> {
        let invalid = || data::invalid("protected_asset_parent_invalid");
        let before = directory_identity(&fs::symlink_metadata(path)?).ok_or_else(invalid)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NONBLOCK)
            .open(path)?;
        let parent = Self {
            path: path.into(),
            file,
            identity: before,
        };
        if !parent.unchanged() {
            return Err(invalid());
        }
        Ok(parent)
    }
    fn unchanged(&self) -> bool {
        self.file
            .metadata()
            .ok()
            .as_ref()
            .and_then(directory_identity)
            == Some(self.identity)
            && fs::symlink_metadata(&self.path)
                .ok()
                .as_ref()
                .and_then(directory_identity)
                == Some(self.identity)
    }
}

/// Shared held parent descriptors bound once for one projection traversal.
/// A changed parent cannot be rebaselined by reading the next asset.
#[derive(Default)]
pub struct Reader {
    parents: BTreeMap<PathBuf, Arc<Parent>>,
}
impl Reader {
    pub fn read(
        &mut self,
        path: &Path,
        maximum: u64,
        capture: bool,
        deadline: u64,
    ) -> io::Result<Asset> {
        self.read_with(path, maximum, capture, deadline, || Ok(()))
    }
    fn read_with(
        &mut self,
        path: &Path,
        maximum: u64,
        capture: bool,
        deadline: u64,
        before_open: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Asset> {
        check_deadline(deadline)?;
        if maximum == 0
            || maximum > MAX_FILE
            || (capture && maximum > MAX_RECORD)
            || !path.is_absolute()
            || fs::canonicalize(path)?.as_os_str() != path.as_os_str()
        {
            return Err(data::invalid("protected_asset_path_or_bound_invalid"));
        }
        let mut parents = vec![];
        for path in path.ancestors().skip(1) {
            if !self.parents.contains_key(path) {
                self.parents
                    .insert(path.into(), Arc::new(Parent::read(path)?));
            }
            let parent = self.parents.get(path).unwrap().clone();
            if !parent.unchanged() {
                return Err(data::invalid("protected_asset_parent_changed"));
            }
            parents.push(parent);
        }
        let before = fs::symlink_metadata(path)?;
        if !before.is_file()
            || before.nlink() != 1
            || before.uid() != unsafe { libc::geteuid() }
            || before.mode() & 0o022 != 0
            || before.size() == 0
            || before.size() > maximum
        {
            return Err(data::invalid("protected_asset_identity_invalid"));
        }
        let expected = BindingIdentity::from(&before);
        before_open()?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        if BindingIdentity::from(&file.metadata()?) != expected {
            return Err(data::invalid("protected_asset_changed_before_open"));
        }
        let mut asset = Asset {
            file,
            parents,
            path: path.into(),
            identity: expected,
            size: before.size(),
            maximum,
            digest: String::new(),
            bytes: Vec::new(),
        };
        let (digest, bytes) = asset.hash(capture, deadline)?;
        asset.digest = digest;
        asset.bytes = bytes;
        if !asset.metadata_unchanged() {
            return Err(data::invalid("protected_asset_changed_during_read"));
        }
        Ok(asset)
    }
}
pub struct Asset {
    file: File,
    parents: Vec<Arc<Parent>>,
    path: PathBuf,
    identity: BindingIdentity,
    size: u64,
    maximum: u64,
    digest: String,
    bytes: Vec<u8>,
}
impl Asset {
    /// Final sweep after a batch has rehashed every held asset. This is not a
    /// replacement for `unchanged`: a later read may have raced an earlier one.
    pub fn metadata_unchanged(&self) -> bool {
        self.parents.iter().all(|p| p.unchanged())
            && [&self.file.metadata(), &fs::symlink_metadata(&self.path)]
                .iter()
                .all(|m| {
                    m.as_ref().is_ok_and(|m| {
                        m.is_file() && m.nlink() == 1 && BindingIdentity::from(m) == self.identity
                    })
                })
            && self.parents.iter().all(|p| p.unchanged())
    }
    fn hash(&self, capture: bool, deadline: u64) -> io::Result<(String, Vec<u8>)> {
        check_deadline(deadline)?;
        if !self.metadata_unchanged() {
            return Err(data::invalid("protected_asset_changed"));
        }
        let mut hasher = Hasher::new()?;
        let mut bytes = Vec::new();
        let mut offset = 0u64;
        let mut buffer = [0u8; 65536];
        loop {
            check_deadline(deadline)?;
            let count = self.file.read_at(&mut buffer, offset)?;
            if count == 0 {
                break;
            }
            offset = offset
                .checked_add(count as u64)
                .ok_or_else(|| data::invalid("protected_asset_oversized"))?;
            if offset > self.maximum {
                return Err(data::invalid("protected_asset_oversized"));
            }
            hasher.update(&buffer[..count])?;
            if capture {
                bytes.extend_from_slice(&buffer[..count]);
            }
        }
        if offset != self.size || !self.metadata_unchanged() {
            return Err(data::invalid("protected_asset_changed"));
        }
        #[cfg(test)]
        test_hooks::after_hash(&self.path);
        check_deadline(deadline)?;
        Ok((format!("sha256:{}", hex::encode(hasher.finalize()?)), bytes))
    }
    pub fn binding(&self) -> Value {
        json!({"path":self.path,"identity":self.identity,"sha256":self.digest})
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn json(&self) -> io::Result<Value> {
        if self.bytes.len() as u64 != self.size {
            return Err(data::invalid("protected_asset_not_a_retained_record"));
        }
        data::unique_json(&self.bytes)
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        let (digest, _) = self.hash(false, deadline)?;
        if digest != self.digest {
            return Err(data::invalid("protected_asset_digest_changed"));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::{cell::RefCell, path::Path};
    type Hook = Box<dyn FnMut(&Path)>;
    thread_local! {
        static AFTER_HASH: RefCell<Option<Hook>> = RefCell::new(None);
    }
    pub struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            AFTER_HASH.with(|hook| *hook.borrow_mut() = None);
        }
    }
    pub fn on_hash(hook: impl FnMut(&Path) + 'static) -> Reset {
        AFTER_HASH.with(|slot| {
            assert!(slot.borrow().is_none(), "nested protected-asset hook");
            *slot.borrow_mut() = Some(Box::new(hook));
        });
        Reset
    }
    pub(super) fn after_hash(path: &Path) {
        AFTER_HASH.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook(path);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let parent = root.join("inputs");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("asset.json");
        fs::write(&path, b"{\"a\":1}\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        (temp, path)
    }
    fn deadline() -> u64 {
        hostproc::monotonic_ms() + 5000
    }
    #[test]
    fn existing_binding_and_unique_record_are_rechecked_from_the_held_file() {
        let (_temp, path) = fixture();
        let mut reader = Reader::default();
        let asset = reader.read(&path, 1024, true, deadline()).unwrap();
        assert_eq!(asset.json().unwrap(), json!({"a":1}));
        let m = fs::metadata(&path).unwrap();
        let expected = json!({
            "dev":m.dev(),"ino":m.ino(),"mode":m.mode(),"uid":m.uid(),"gid":m.gid(),
            "size":m.size(),"mtime":m.mtime(),"mtime_nsec":m.mtime_nsec(),
            "ctime":m.ctime(),"ctime_nsec":m.ctime_nsec()
        });
        assert_eq!(
            asset.binding(),
            json!({"path":path,"identity":expected,"sha256":crate::fsio::sha256_label(&fs::read(&path).unwrap())})
        );
        asset.unchanged(deadline()).unwrap();
        let before = fs::metadata(&path).unwrap();
        crate::test_files::next_file_time();
        fs::write(&path, b"{\"a\":1}\n").unwrap();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
        assert!(asset.unchanged(deadline()).is_err());
    }
    #[test]
    fn full_asset_rechecks_match_workspace_sha256_across_read_boundaries() {
        let (_temp, path) = fixture();
        for len in [65_535, 65_536, 65_537, 3 * 65_536 + 17] {
            let bytes: Vec<_> = (0..len).map(|n| (n % 251) as u8).collect();
            fs::write(&path, &bytes).unwrap();
            let expected = crate::fsio::sha256_label(&bytes);
            for capture in [false, true] {
                let asset = Reader::default()
                    .read(&path, bytes.len() as u64, capture, deadline())
                    .unwrap();
                assert_eq!(asset.digest(), expected);
                assert_eq!(
                    asset.bytes.as_slice(),
                    if capture { bytes.as_slice() } else { &[] }
                );
                asset.unchanged(deadline()).unwrap();
            }
        }
    }
    #[test]
    fn replaced_parent_cannot_be_rebaselined_by_the_next_asset() {
        let (_temp, path) = fixture();
        let mut reader = Reader::default();
        let first = reader.read(&path, 1024, true, deadline()).unwrap();
        let parent = path.parent().unwrap();
        let old = parent.with_file_name("old-inputs");
        fs::rename(parent, &old).unwrap();
        fs::create_dir(parent).unwrap();
        fs::write(&path, b"{\"a\":1}\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(first.unchanged(deadline()).is_err());
        assert!(reader.read(&path, 1024, true, deadline()).is_err());
    }
    #[test]
    fn fifo_swap_does_not_block_and_duplicate_json_and_deadline_are_rejected() {
        let (_temp, path) = fixture();
        let mut reader = Reader::default();
        assert!(
            reader
                .read_with(&path, 1024, true, deadline(), || {
                    fs::remove_file(&path)?;
                    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
                    if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                })
                .is_err()
        );
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"{\"a\":1,\"a\":2}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let asset = reader.read(&path, 1024, true, deadline()).unwrap();
        assert!(asset.json().is_err());
        assert!(asset.unchanged(hostproc::monotonic_ms()).is_err());
    }
}
