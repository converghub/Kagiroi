//! An explicit, signed replacement of an existing Swift stamp. The old
//! inode is linked into the owner's private archive before its public name
//! is removed. Every incomplete topology is checked; a foreign slot is never
//! overwritten, and the old bytes remain available after success.
use super::{
    Binding, Kind,
    namespace::{self, Check},
};
use crate::{
    fsio,
    native_resources::{DirectoryBinding, PreparedFile},
    protected_data as data,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const DIRECTORY: &str = "native-containerization-producer-preimage";
const FILE: &str = "previous-swift-stamp.json";
const MAX_BYTES: usize = 64 << 10;

struct Frontier {
    mask: u8,
    slots: Vec<(PathBuf, Option<(data::Identity, File)>)>,
}

/// Minted only after this primitive's successful old public-name unlink,
/// durable archive and exact observed namespace difference. No Clone/serde.
pub(super) struct UnlinkWitness {
    scope: namespace::Scope,
    transition: namespace::Transition,
}
impl UnlinkWitness {
    pub(super) fn consume(
        self,
        binding: &Binding,
        plan: &[u8],
        receipt: &[u8],
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<namespace::Transition> {
        self.scope.matches(binding, plan, receipt)?;
        self.transition.require_current(observe)?;
        Ok(self.transition)
    }
}
impl Frontier {
    fn unchanged(&self) -> bool {
        self.slots.iter().all(|(path, slot)| match slot {
            Some((identity, descriptor)) => {
                identity.unchanged(path)
                    && descriptor
                        .metadata()
                        .is_ok_and(|m| data::Identity::from(&m) == *identity)
            }
            None => !fsio::lexists(path),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preimage {
    file: PreparedFile,
    observed: data::Identity,
    archive: DirectoryBinding,
    digest: String,
    payload_b64: String,
}

impl Preimage {
    /// The semantic validator must authenticate the existing producer
    /// receipt and its native owner chain. JSON shape alone is not authority.
    pub(super) fn observe(
        owner: &Path,
        destination: &Path,
        validate: &mut impl FnMut(&serde_json::Value) -> io::Result<()>,
    ) -> io::Result<Option<Self>> {
        let directory = owner.join(DIRECTORY);
        if fsio::lexists(&directory) {
            return Err(data::invalid("containerization_preimage_archive_exists"));
        }
        if !fsio::lexists(destination) {
            return Ok(None);
        }
        let blob = data::Blob::read(destination, MAX_BYTES, Some(0o600))?;
        validate(&blob.json()?)?;
        let descriptor = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(destination)?;
        let file = PreparedFile::observe_existing(destination, &descriptor)?;
        if !blob.unchanged() {
            return Err(data::invalid("containerization_preimage_changed"));
        }
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        fsio::fsync_dir(owner)?;
        let value = Self {
            observed: data::Identity::at(destination)?,
            file,
            archive: DirectoryBinding::observe(&directory, true)?,
            digest: fsio::sha256_label(&blob.bytes),
            payload_b64: STANDARD.encode(&blob.bytes),
        };
        if !blob.unchanged() {
            return Err(data::invalid("containerization_preimage_changed"));
        }
        value.validate(owner, destination)?;
        value.verify_before_exec()?;
        Ok(Some(value))
    }

    fn path(&self) -> PathBuf {
        self.archive.path.join(FILE)
    }

    fn bytes(&self) -> io::Result<Vec<u8>> {
        let bytes = STANDARD
            .decode(&self.payload_b64)
            .map_err(|_| data::invalid("containerization_preimage_payload_invalid"))?;
        if bytes.is_empty()
            || bytes.len() > MAX_BYTES
            || STANDARD.encode(&bytes) != self.payload_b64
            || fsio::sha256_label(&bytes) != self.digest
            || bytes.len() as u64 != self.observed.size
        {
            return Err(data::invalid("containerization_preimage_payload_invalid"));
        }
        data::unique_json(&bytes)?;
        Ok(bytes)
    }

    pub(super) fn validate(&self, owner: &Path, destination: &Path) -> io::Result<()> {
        PreparedFile::from_value(
            &serde_json::to_value(&self.file).map_err(io::Error::other)?,
            destination,
        )?;
        if self.archive.path != owner.join(DIRECTORY)
            || !self.archive.valid(true)
            || self.observed.device != self.file.identity.device
            || self.observed.inode != self.file.identity.inode
            || self.observed.uid != self.file.identity.uid
            || self.observed.mode & 0o7777 != 0o600
            || self.observed.mode & u32::from(libc::S_IFMT) != u32::from(libc::S_IFREG)
            || self.observed.nlink != 1
        {
            return Err(data::invalid("containerization_preimage_binding_invalid"));
        }
        self.bytes()?;
        Ok(())
    }

    fn namespace(&self) -> io::Result<()> {
        if !self.archive.unchanged(true) || !self.file.directory.unchanged(false) {
            return Err(data::invalid("containerization_preimage_directory_changed"));
        }
        for entry in fs::read_dir(&self.archive.path)? {
            if entry?.path() != self.path() {
                return Err(data::invalid("containerization_preimage_unknown_entry"));
            }
        }
        Ok(())
    }

    pub(super) fn verify_before_exec(&self) -> io::Result<()> {
        self.namespace()?;
        if fsio::lexists(&self.path())
            || !self.observed.unchanged(&self.file.path)
            || fsio::stable_read(&self.file.path, MAX_BYTES, &[1], Some(0o600))? != self.bytes()?
        {
            return Err(data::invalid(
                "containerization_preimage_changed_before_exec",
            ));
        }
        self.file.identity_at(&self.file.path, &[1])?;
        Ok(())
    }

    fn check_old(&self, path: &Path, links: u64, original: bool) -> io::Result<()> {
        let actual = self.file.identity_at(path, &[links])?;
        let mut expected = self.observed.clone();
        expected.nlink = links;
        // Creating/removing our explicit hard link changes ctime. All
        // content, birth identity, mode, mtime and every link are still fixed.
        if !original {
            expected.ctime = actual.ctime;
        }
        if actual != expected
            || fsio::stable_read(path, MAX_BYTES, &[links], Some(0o600))? != self.bytes()?
        {
            return Err(data::invalid("containerization_preimage_changed"));
        }
        self.file.identity_at(path, &[links])?;
        Ok(())
    }

    /// Returns public-old / archived-old. Public-new is accepted only after
    /// the archived old inode is complete and the signed new inode verifies.
    fn frontier(&self, replacement: &PreparedFile, payload: &[u8]) -> io::Result<u8> {
        self.namespace()?;
        let archived = fsio::lexists(&self.path());
        let public = fsio::lexists(&self.file.path);
        let public_old = public && self.file.identity_at(&self.file.path, &[1, 2]).is_ok();
        if !archived && !public_old {
            return Err(data::invalid("containerization_preimage_missing"));
        }
        let links = u64::from(archived) + u64::from(public_old);
        if archived {
            self.check_old(&self.path(), links, false)?;
        }
        if public_old {
            self.check_old(&self.file.path, links, !archived)?;
        } else if public {
            super::seal::verify_published(replacement, &self.file.path, payload, 0o600)?;
        }
        self.namespace()?;
        Ok(u8::from(public_old) | (u8::from(archived) << 1))
    }

    fn hold_frontier(&self, replacement: &PreparedFile, payload: &[u8]) -> io::Result<Frontier> {
        let mask = self.frontier(replacement, payload)?;
        let mut slots = Vec::new();
        for path in [self.file.path.clone(), self.path()] {
            let held = if fsio::lexists(&path) {
                let identity = data::Identity::at(&path)?;
                let descriptor = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
                    .open(&path)?;
                if data::Identity::from(&descriptor.metadata()?) != identity
                    || !identity.unchanged(&path)
                {
                    return Err(data::invalid("containerization_preimage_version_changed"));
                }
                Some((identity, descriptor))
            } else {
                None
            };
            slots.push((path, held));
        }
        let view = Frontier { mask, slots };
        if self.frontier(replacement, payload)? != mask || !view.unchanged() {
            return Err(data::invalid("containerization_preimage_version_changed"));
        }
        Ok(view)
    }

    #[cfg(test)]
    pub(super) fn preserve(
        &self,
        replacement: &PreparedFile,
        payload: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.preserve_inner(replacement, payload, None, &mut |_| fence())
    }

    pub(super) fn preserve_receipt(
        &self,
        binding: &Binding,
        plan: &[u8],
        payload: &[u8],
        fence: &mut impl FnMut(Check<UnlinkWitness>) -> io::Result<()>,
    ) -> io::Result<()> {
        binding.validate(binding.reservation.directory.path.parent().unwrap())?;
        if binding.kind != Kind::SwiftRunner || binding.previous.as_ref() != Some(self) {
            return Err(data::invalid(
                "containerization_preimage_witness_scope_invalid",
            ));
        }
        self.preserve_inner(
            &binding.reservation,
            payload,
            Some(namespace::Scope::new(binding, plan, payload)),
            fence,
        )
    }

    fn preserve_inner(
        &self,
        replacement: &PreparedFile,
        payload: &[u8],
        mut scope: Option<namespace::Scope>,
        fence: &mut impl FnMut(Check<UnlinkWitness>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut view = self.hold_frontier(replacement, payload)?;
        let checked = |view: &Frontier,
                       fence: &mut dyn FnMut(Check<UnlinkWitness>) -> io::Result<()>|
         -> io::Result<()> {
            if !view.unchanged() {
                return Err(data::invalid("containerization_preimage_version_changed"));
            }
            fence(Check::Full)?;
            if self.frontier(replacement, payload)? != view.mask || !view.unchanged() {
                return Err(data::invalid("containerization_preimage_version_changed"));
            }
            Ok(())
        };
        checked(&view, fence)?;
        if view.mask == 1 {
            checked(&view, fence)?;
            fs::hard_link(&self.file.path, self.path())?;
            fsio::fsync_dir(&self.archive.path)?;
            let next = self.hold_frontier(replacement, payload)?;
            if next.mask != 3 {
                return Err(data::invalid(
                    "containerization_preimage_link_frontier_changed",
                ));
            }
            view = next;
            checked(&view, fence)?;
        }
        if view.mask == 3 {
            checked(&view, fence)?;
            // Re-establish durability after a stop between the old inode's
            // archive link and the original directory fsync.
            fsio::fsync_dir(&self.archive.path)?;
            let captured = if scope.is_some() {
                Some(namespace::Capture::open(&self.file.path, &mut || {
                    fence(Check::Observe)
                })?)
            } else {
                None
            };
            checked(&view, fence)?;
            let original = view.slots[0].1.as_ref().unwrap().0.clone();
            if let Some(capture) = &captured {
                capture.unchanged(&mut || fence(Check::Observe))?;
                let name = capture.name()?;
                // SAFETY: a single held-directory name, never a recursive
                // removal. The original inode was validated above and is
                // already durable at the signed private archive path.
                if unsafe { libc::unlinkat(capture.fd(), name.as_ptr(), 0) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                fs::remove_file(&self.file.path)?;
            }
            fsio::fsync_dir(&self.file.directory.path)?;
            let next = self.hold_frontier(replacement, payload)?;
            if next.mask != 2 {
                return Err(data::invalid(
                    "containerization_preimage_unlink_frontier_changed",
                ));
            }
            view = next;
            if let Some(capture) = captured {
                let transition =
                    capture.unlinked(&original, self.file.created_unix_ns, &mut || {
                        fence(Check::Observe)
                    })?;
                fence(Check::Changed(UnlinkWitness {
                    scope: scope.take().unwrap(),
                    transition,
                }))?;
            }
            checked(&view, fence)?;
        }
        if view.mask != 2 {
            return Err(data::invalid(
                "containerization_preimage_archive_incomplete",
            ));
        }
        checked(&view, fence)
    }

    pub(super) fn verify_archived(
        &self,
        replacement: &PreparedFile,
        payload: &[u8],
    ) -> io::Result<()> {
        if self.frontier(replacement, payload)? != 2 || !crate::fsio::lexists(&self.file.path) {
            return Err(data::invalid(
                "containerization_preimage_archive_incomplete",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn replacement_preserves_the_original_inode_across_each_frontier() {
        for frontier in ["archived", "vacated", "published"] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let owner = root.join("owner");
            fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
            let destination = root.join("stamp.json");
            fs::write(&destination, b"{\"generation\":1}\n").unwrap();
            fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
            let old_inode = fs::metadata(&destination).unwrap().ino();
            let old = Preimage::observe(&owner, &destination, &mut |value| {
                if *value != serde_json::json!({"generation":1}) {
                    return Err(data::invalid("test_receipt_invalid"));
                }
                Ok(())
            })
            .unwrap()
            .unwrap();
            let replacement = super::super::seal::reserve(&owner).unwrap();
            let payload = b"{\"generation\":2}\n";
            let mut stopped = false;
            let first = old.preserve(&replacement, payload, &mut || {
                let reached = match frontier {
                    "archived" => old.path().exists() && destination.exists(),
                    "vacated" => old.path().exists() && !destination.exists(),
                    "published" => false,
                    _ => unreachable!(),
                };
                if reached && !stopped {
                    stopped = true;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, frontier));
                }
                Ok(())
            });
            if frontier != "published" {
                assert_eq!(first.unwrap_err().kind(), io::ErrorKind::Interrupted);
            } else {
                first.unwrap();
            }
            old.preserve(&replacement, payload, &mut || Ok(())).unwrap();
            super::super::seal::publish(&replacement, &destination, payload, 0o600, &mut || Ok(()))
                .unwrap();
            old.preserve(&replacement, payload, &mut || Ok(())).unwrap();
            assert_eq!(fs::metadata(old.path()).unwrap().ino(), old_inode);
            assert_eq!(fs::metadata(old.path()).unwrap().nlink(), 1);
            assert_eq!(fs::read(old.path()).unwrap(), b"{\"generation\":1}\n");
            assert_eq!(fs::read(&destination).unwrap(), payload);
            assert_eq!(
                fs::metadata(destination).unwrap().ino(),
                replacement.identity.inode
            );
        }
    }

    #[test]
    fn same_bytes_with_restored_mtime_during_archive_fence_are_not_a_new_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let owner = root.join("owner");
        fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
        let destination = root.join("stamp.json");
        let old_bytes = b"{\"generation\":1}\n";
        fs::write(&destination, old_bytes).unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
        let old = Preimage::observe(&owner, &destination, &mut |_| Ok(()))
            .unwrap()
            .unwrap();
        let signed_observed = old.observed.clone();
        let replacement = super::super::seal::reserve(&owner).unwrap();
        let mut changed = false;
        let result = old.preserve(&replacement, b"{\"generation\":2}\n", &mut || {
            if old.path().exists() && destination.exists() && !changed {
                let metadata = fs::metadata(&destination)?;
                crate::test_files::next_file_time();
                fs::write(&destination, old_bytes)?;
                let descriptor = OpenOptions::new().write(true).open(&destination)?;
                descriptor.set_times(fs::FileTimes::new().set_modified(metadata.modified()?))?;
                changed = true;
            }
            Ok(())
        });
        assert!(changed);
        assert!(result.is_err());
        assert_eq!(old.observed, signed_observed);
        assert_eq!(fs::read(&destination).unwrap(), old_bytes);
        assert_eq!(fs::read(old.path()).unwrap(), old_bytes);
        assert_eq!(fs::metadata(&destination).unwrap().nlink(), 2);
        assert_eq!(
            fs::metadata(old.path()).unwrap().ino(),
            old.file.identity.inode
        );
    }

    #[test]
    fn unvalidated_or_changed_slots_are_preserved_without_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let owner = root.join("owner");
        fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
        let destination = root.join("stamp.json");
        fs::write(&destination, b"{}\n").unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
        let before = data::Identity::at(&destination).unwrap();
        assert!(
            Preimage::observe(&owner, &destination, &mut |_| {
                Err(data::invalid("test_unauthenticated_receipt"))
            })
            .is_err()
        );
        assert!(before.unchanged(&destination));
        assert!(!owner.join(DIRECTORY).exists());
        let old = Preimage::observe(&owner, &destination, &mut |_| Ok(()))
            .unwrap()
            .unwrap();
        let replacement = super::super::seal::reserve(&owner).unwrap();
        fs::write(&destination, b"{\"changed\":true}\n").unwrap();
        let changed = data::Identity::at(&destination).unwrap();
        assert!(old.preserve(&replacement, b"{}\n", &mut || Ok(())).is_err());
        assert!(changed.unchanged(&destination));
        assert!(!old.path().exists());
    }
}
