//! Resume only the exact legal no-replace link frontiers. A partial write,
//! different inode, extra hardlink or foreign bytes is preserved and rejected.
use crate::native_resources::{DeviceRule, DirectoryBinding, ObjectIdentity, PreparedFile};
use crate::{
    fsio, protected_data as data,
    publication_failure::{Stage, TraceFn},
};
use data::{Blob, Directory};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(crate) struct Fixed {
    root: Directory,
    pub path: PathBuf,
    stage: PathBuf,
    write: PathBuf,
}
/// One observed immutable record across the existing link protocol. The held
/// descriptor prevents inode reuse. Link-count and ctime can change as the
/// five legal publication frontiers advance; the inode and bytes stay exact.
pub(crate) struct Pinned {
    fixed: Fixed,
    file: fs::File,
    identity: data::Identity,
    pub bytes: Vec<u8>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinnedBinding {
    pub file: PreparedFile,
    byte_len: u64,
    mtime: (i64, i64),
    digest: String,
}
impl PinnedBinding {
    /// This signed record binding with every device number `devices`
    /// requires now.
    pub(crate) fn under(&self, devices: DeviceRule) -> Self {
        let mut value = self.clone();
        value.file.directory = devices.directory(&self.file.directory);
        value.file.identity = devices.identity(&self.file.identity);
        value
    }
    pub(crate) fn verify_at(&self, path: &Path, bytes: &[u8]) -> io::Result<Blob> {
        self.validate(&self.file.path, bytes)?;
        let identity = self.file.identity_at(path, &[1])?;
        let blob = Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if identity != blob.identity
            || identity.size != self.byte_len
            || identity.mtime != self.mtime
            || blob.bytes != bytes
            || !self.file.directory.unchanged(true)
            || !blob.unchanged()
        {
            return Err(data::invalid(
                "native_recovery_record_moved_identity_changed",
            ));
        }
        Ok(blob)
    }
    pub fn validate(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        PreparedFile::from_value(
            &serde_json::to_value(&self.file).map_err(io::Error::other)?,
            path,
        )?;
        if self.file.directory.path
            != path
                .parent()
                .ok_or_else(|| data::invalid("native_recovery_record_parent_missing"))?
            || !self.file.directory.valid(true)
            || self.byte_len != bytes.len() as u64
            || self.byte_len > fsio::MAX_RECEIPT_BYTES as u64
            || self.digest != fsio::sha256_label(bytes)
        {
            return Err(data::invalid("native_recovery_record_binding_invalid"));
        }
        data::unique_json(bytes)?;
        Ok(())
    }
}
impl Pinned {
    pub fn binding(&self) -> io::Result<PinnedBinding> {
        self.check()?;
        let m = self.file.metadata()?;
        let birth = m
            .created()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| data::invalid("native_recovery_record_creation_invalid"))?;
        let value = PinnedBinding {
            file: PreparedFile {
                directory: DirectoryBinding::observe(&self.fixed.root.path, true)?,
                path: self.fixed.path.clone(),
                identity: ObjectIdentity {
                    device: m.dev(),
                    inode: m.ino(),
                    uid: m.uid(),
                    mode: m.mode() & 0o7777,
                },
                created_unix_ns: u64::try_from(birth.as_nanos())
                    .map_err(|_| data::invalid("native_recovery_record_creation_overflow"))?,
            },
            byte_len: m.len(),
            mtime: (m.mtime(), m.mtime_nsec()),
            digest: fsio::sha256_label(&self.bytes),
        };
        value.validate(&self.fixed.path, &self.bytes)?;
        self.check()?;
        Ok(value)
    }
    pub fn reference(&self) -> serde_json::Value {
        serde_json::json!({"path":self.fixed.path,"digest":fsio::sha256_label(&self.bytes)})
    }
    pub fn unchanged(&self) -> bool {
        self.check().is_ok()
    }
    fn check(&self) -> io::Result<()> {
        let (mask, bytes) = self.fixed.topology()?;
        if bytes.as_ref() != Some(&self.bytes) || mask == 0 {
            return Err(data::invalid("native_recovery_pinned_publication_changed"));
        }
        let count = mask.count_ones() as u64;
        let same = |metadata: fs::Metadata| {
            let current = data::Identity::from(&metadata);
            metadata.is_file()
                && current.device == self.identity.device
                && current.inode == self.identity.inode
                && current.mode == self.identity.mode
                && current.uid == self.identity.uid
                && current.size == self.identity.size
                && current.mtime == self.identity.mtime
                && current.nlink == count
        };
        if !same(self.file.metadata()?) {
            return Err(data::invalid("native_recovery_pinned_inode_changed"));
        }
        for path in self.fixed.slots() {
            if fsio::lexists(path) && !same(fs::symlink_metadata(path)?) {
                return Err(data::invalid("native_recovery_pinned_inode_changed"));
            }
        }
        Ok(())
    }
    pub fn publish(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<Blob> {
        self.fixed.publish(&self.bytes, &mut || {
            fence()?;
            self.check()
        })
    }
}

impl Fixed {
    pub fn new(root: &Path, name: &str) -> io::Result<Self> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        {
            return Err(data::invalid("native_recovery_artifact_name_invalid"));
        }
        Ok(Self {
            root: Directory::private(root)?,
            path: root.join(name),
            stage: root.join(format!(".{name}.stage")),
            write: root.join(format!(".{name}.write")),
        })
    }
    /// The existing owner publication has these exact sibling names. This is
    /// the same no-replace protocol, not a second publication implementation.
    pub fn owner(root: &Path, stem: &str) -> io::Result<Self> {
        if !matches!(
            stem,
            "result"
                | "publication"
                | "terminal"
                | "native-same-posix-session-diagnostic"
                | "prebuilt-xtask-materialization"
                | "snapshot-publication-intent"
                | "publication-decision"
        ) {
            return Err(data::invalid("native_recovery_owner_slot_invalid"));
        }
        Ok(Self {
            root: Directory::private(root)?,
            path: root.join(format!("{stem}.json")),
            stage: root.join(format!(".{stem}.stage.json")),
            write: root.join(format!(".{stem}.write.json")),
        })
    }
    pub(crate) fn slots(&self) -> [&Path; 3] {
        [&self.write, &self.stage, &self.path]
    }
    pub(crate) fn topology(&self) -> io::Result<(u8, Option<Vec<u8>>)> {
        if !self.root.unchanged() {
            return Err(data::invalid("native_recovery_directory_changed"));
        }
        let paths = [&self.write, &self.stage, &self.path];
        let mut mask = 0u8;
        for (index, path) in paths.iter().enumerate() {
            if fsio::lexists(path) {
                mask |= 1 << index;
            }
        }
        if !matches!(mask, 0 | 1 | 3 | 2 | 6 | 4) {
            return Err(data::invalid(
                "native_recovery_publication_topology_invalid",
            ));
        }
        let count = mask.count_ones() as u64;
        let mut common = None;
        let mut payload = None;
        for (index, path) in paths.iter().enumerate() {
            if mask & (1 << index) == 0 {
                continue;
            }
            let before = fs::symlink_metadata(path)?;
            let bytes = fsio::stable_read(path, fsio::MAX_RECEIPT_BYTES, &[count], Some(0o600))?;
            let identity = (
                before.dev(),
                before.ino(),
                before.len(),
                before.uid(),
                before.mode(),
                before.mtime(),
                before.mtime_nsec(),
            );
            if common.as_ref().is_some_and(|old| old != &identity)
                || payload.as_ref().is_some_and(|old| old != &bytes)
            {
                return Err(data::invalid("native_recovery_publication_binding_invalid"));
            }
            if fsio::device_inode(path)? != (before.dev(), before.ino()) {
                return Err(data::invalid("native_recovery_publication_changed"));
            }
            common = Some(identity);
            payload = Some(bytes);
        }
        if !self.root.unchanged() {
            return Err(data::invalid("native_recovery_directory_changed"));
        }
        Ok((mask, payload))
    }
    pub fn pin(self) -> io::Result<Pinned> {
        let path = self
            .slots()
            .into_iter()
            .find(|path| fsio::lexists(path))
            .ok_or_else(|| data::invalid("native_recovery_publication_missing"))?
            .to_path_buf();
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file()
            || !matches!(metadata.nlink(), 1 | 2)
            || metadata.mode() & 0o7777 != 0o600
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.len() == 0
            || metadata.len() > fsio::MAX_RECEIPT_BYTES as u64
        {
            return Err(data::invalid(
                "native_recovery_pinned_not_bounded_regular_file",
            ));
        }
        let identity = data::Identity::from(&metadata);
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)?;
        if data::Identity::from(&file.metadata()?) != identity {
            return Err(data::invalid("native_recovery_pinned_inode_changed"));
        }
        let (_, payload) = self.topology()?;
        let bytes = payload.ok_or_else(|| data::invalid("native_recovery_publication_missing"))?;
        data::unique_json(&bytes)?;
        if !identity.unchanged(&path) || data::Identity::from(&file.metadata()?) != identity {
            return Err(data::invalid("native_recovery_pinned_inode_changed"));
        }
        let pinned = Pinned {
            fixed: self,
            file,
            identity,
            bytes,
        };
        pinned.check()?;
        Ok(pinned)
    }
    pub fn candidate(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.topology()?.1)
    }
    pub fn publish(
        &self,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Blob> {
        self.publish_with(bytes, fence, &mut |_| Ok(()))
    }
    /// `publish` with a stage observer (`publication_failure::Stage`), called
    /// before each step; the protocol is the same.
    pub(crate) fn publish_traced(
        &self,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        trace: TraceFn<'_>,
    ) -> io::Result<Blob> {
        self.publish_stepped(bytes, fence, &mut |_| Ok(()), trace)
    }
    fn publish_with(
        &self,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<Blob> {
        self.publish_stepped(bytes, fence, edge, &|_| Ok(()))
    }
    fn publish_stepped(
        &self,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
        trace: TraceFn<'_>,
    ) -> io::Result<Blob> {
        // Original result/publication records use their existing serializers.
        // Preserve those exact bytes; individual contracts enforce canonical
        // encoding where required. Duplicate keys are never accepted.
        trace(Stage::FixedInput)?;
        if bytes.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(data::invalid("native_recovery_publication_size_limit"));
        }
        data::unique_json(bytes)?;
        // Whether a directory sync that made the destination name durable
        // succeeded in this call. A destination found already in place (a
        // rename whose directory sync failed, or a crash between the two)
        // is not reported published until this call's own barrier succeeds.
        let mut destination_durable = false;
        loop {
            fence()?;
            trace(Stage::FixedTopology)?;
            let (mask, existing) = self.topology()?;
            trace(Stage::FixedForeign)?;
            if existing.as_ref().is_some_and(|value| value != bytes) {
                return Err(data::invalid("native_recovery_foreign_publication"));
            }
            match mask {
                0 => {
                    trace(Stage::FixedWriteCreate)?;
                    let mut file = fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                        .open(&self.write)?;
                    trace(Stage::FixedWriteBytes)?;
                    file.write_all(bytes)?;
                    trace(Stage::FixedWriteSync)?;
                    crate::fsio::sync_file(&file)?;
                    // #239 P8c-2: no directory sync here. Until the rename
                    // below is durable, a crash leaves nothing (mask 0) or
                    // the complete write (mask 1); both resume.
                    edge("write_durable")?;
                }
                1 => {
                    // Publish by one exclusive rename of the synced write and
                    // one directory sync: the only states a crash can leave
                    // are the write alone (1) or the destination alone (4),
                    // which every reader already accepts. The stage chain
                    // below stays for states that an earlier writer (or
                    // `fsio::publish_fixed`) left.
                    trace(Stage::FixedRename)?;
                    crate::devcycle::snapshot::rename_exclusive(&self.write, &self.path)?;
                    trace(Stage::FixedRenameSync)?;
                    fsio::fsync_dir(&self.root.path)?;
                    destination_durable = true;
                    edge("destination_renamed")?;
                }
                3 => {
                    trace(Stage::FixedWriteRetire)?;
                    fs::remove_file(&self.write)?;
                    trace(Stage::FixedWriteRetireSync)?;
                    fsio::fsync_dir(&self.root.path)?;
                    edge("write_retired")?;
                }
                2 => {
                    trace(Stage::FixedStageLink)?;
                    fs::hard_link(&self.stage, &self.path)?;
                    trace(Stage::FixedStageLinkSync)?;
                    fsio::fsync_dir(&self.root.path)?;
                    destination_durable = true;
                    edge("destination_linked")?;
                }
                6 => {
                    trace(Stage::FixedStageRetire)?;
                    fs::remove_file(&self.stage)?;
                    trace(Stage::FixedStageRetireSync)?;
                    fsio::fsync_dir(&self.root.path)?;
                    destination_durable = true;
                    edge("stage_retired")?;
                }
                4 if !destination_durable => {
                    trace(Stage::FixedDestinationSync)?;
                    fsio::fsync_dir(&self.root.path)?;
                    destination_durable = true;
                    edge("destination_synced")?;
                }
                4 => {
                    trace(Stage::FixedFinalRead)?;
                    let blob = Blob::read(&self.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
                    fence()?;
                    trace(Stage::FixedFinalCompare)?;
                    if blob.bytes != bytes || !blob.unchanged() || !self.root.unchanged() {
                        return Err(data::invalid("native_recovery_publication_changed"));
                    }
                    return Ok(blob);
                }
                _ => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn each_interrupted_link_frontier_resumes_the_identical_bytes() {
        for at in ["write_durable", "destination_renamed"] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let fixed = Fixed::new(&root, "record.json").unwrap();
            let bytes = data::encode(&json!({"fixed":true,"acceptance_eligible":false}));
            let stopped = fixed.publish_with(&bytes, &mut || Ok(()), &mut |edge| {
                if edge == at {
                    Err(io::Error::other("interrupted"))
                } else {
                    Ok(())
                }
            });
            assert!(stopped.is_err());
            assert_eq!(fixed.candidate().unwrap().unwrap(), bytes);
            assert_eq!(fixed.publish(&bytes, &mut || Ok(())).unwrap().bytes, bytes);
            assert_eq!(fixed.publish(&bytes, &mut || Ok(())).unwrap().bytes, bytes);
        }
    }
    #[test]
    fn publication_takes_two_steps_and_resumes_every_earlier_link_state() {
        // #239 P8c-2: a fresh publication is write+sync, then one exclusive
        // rename and one directory sync. States an earlier writer left
        // (write+stage, stage alone, stage+destination) still resume to the
        // identical bytes in a single inode.
        let bytes = data::encode(&json!({"fixed":true,"acceptance_eligible":false}));
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixed = Fixed::new(&root, "record.json").unwrap();
        let mut edges = Vec::new();
        let blob = fixed
            .publish_with(&bytes, &mut || Ok(()), &mut |edge| {
                edges.push(edge.to_string());
                Ok(())
            })
            .unwrap();
        assert_eq!(blob.bytes, bytes);
        assert_eq!(edges, ["write_durable", "destination_renamed"]);
        assert!(!fixed.write.exists() && !fixed.stage.exists());
        assert_eq!(fs::symlink_metadata(&fixed.path).unwrap().nlink(), 1);
        for left in ["write_and_stage", "stage", "stage_and_destination"] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let fixed = Fixed::new(&root, "record.json").unwrap();
            assert!(
                fixed
                    .publish_with(&bytes, &mut || Ok(()), &mut |_| Err(io::Error::other(
                        "stop"
                    )))
                    .is_err()
            );
            fs::hard_link(&fixed.write, &fixed.stage).unwrap();
            if left != "write_and_stage" {
                fs::remove_file(&fixed.write).unwrap();
            }
            if left == "stage_and_destination" {
                fs::hard_link(&fixed.stage, &fixed.path).unwrap();
            }
            let mut edges = Vec::new();
            let blob = fixed
                .publish_with(&bytes, &mut || Ok(()), &mut |edge| {
                    edges.push(edge.to_string());
                    Ok(())
                })
                .unwrap();
            assert_eq!(blob.bytes, bytes, "{left}");
            assert!(!fixed.write.exists() && !fixed.stage.exists(), "{left}");
            assert_eq!(
                fs::symlink_metadata(&fixed.path).unwrap().nlink(),
                1,
                "{left}"
            );
            assert!(
                !edges.contains(&"destination_renamed".to_string()),
                "{left}"
            );
        }
    }
    #[test]
    fn a_destination_whose_directory_sync_failed_is_published_only_after_its_barrier() {
        // #239 #257 review: the rename succeeded and the directory sync after
        // it failed. The destination is in place (mask 4) but its name was
        // never made durable, so a retry must sync before it reports success,
        // and must not report success when that sync fails too.
        let bytes = data::encode(&json!({"fixed":true,"acceptance_eligible":false}));
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixed = Fixed::new(&root, "record.json").unwrap();
        let before = fsio::sync_fault::calls();
        assert_eq!(fixed.publish(&bytes, &mut || Ok(())).unwrap().bytes, bytes);
        assert_eq!(
            fsio::sync_fault::calls() - before,
            2,
            "file sync and one directory sync"
        );

        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixed = Fixed::new(&root, "record.json").unwrap();
        fsio::sync_fault::fail_nth(2);
        let failed = fixed.publish(&bytes, &mut || Ok(()));
        fsio::sync_fault::clear();
        assert_eq!(failed.unwrap_err().raw_os_error(), Some(libc::EIO));
        assert!(fixed.path.exists() && !fixed.write.exists() && !fixed.stage.exists());
        // The retry's own barrier fails: still not published.
        fsio::sync_fault::fail_nth(1);
        let failed = fixed.publish(&bytes, &mut || Ok(()));
        fsio::sync_fault::clear();
        assert_eq!(failed.unwrap_err().raw_os_error(), Some(libc::EIO));
        // The retry's barrier succeeds: published, with that one sync.
        let mut edges = Vec::new();
        let before = fsio::sync_fault::calls();
        let blob = fixed
            .publish_with(&bytes, &mut || Ok(()), &mut |edge| {
                edges.push(edge.to_string());
                Ok(())
            })
            .unwrap();
        assert_eq!(blob.bytes, bytes);
        assert_eq!(edges, ["destination_synced"]);
        assert_eq!(fsio::sync_fault::calls() - before, 1);
        // A fence that refuses after the barrier still refuses publication.
        let refused = fixed.publish(&bytes, &mut || Err(io::Error::other("fenced")));
        assert!(refused.is_err());
    }
    #[test]
    fn foreign_bytes_and_same_bytes_in_a_foreign_inode_are_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixed = Fixed::new(&root, "record.json").unwrap();
        let bytes = data::encode(&json!({"fixed":true}));
        assert!(
            fixed
                .publish_with(&bytes, &mut || Ok(()), &mut |_| Err(io::Error::other(
                    "stop"
                )))
                .is_err()
        );
        let other = data::encode(&json!({"foreign":true}));
        assert!(fixed.publish(&other, &mut || Ok(())).is_err());
        assert_eq!(fs::read(&fixed.write).unwrap(), bytes);
        fsio::atomic_write(&fixed.stage, &bytes, ".fixture-foreign-").unwrap();
        assert!(fixed.publish(&bytes, &mut || Ok(())).is_err());
        assert!(fixed.write.exists() && fixed.stage.exists() && !fixed.path.exists());
    }
    #[test]
    fn pin_refuses_special_empty_and_unprotected_files_without_publication() {
        use std::os::unix::{
            ffi::OsStrExt,
            fs::{PermissionsExt, symlink},
        };
        for case in 0..5 {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let fixed = Fixed::new(&root, "plan.json").unwrap();
            match case {
                0 => {
                    fs::create_dir(&fixed.write).unwrap();
                }
                1 => {
                    symlink("unresolved", &fixed.write).unwrap();
                }
                2 => {
                    let name = std::ffi::CString::new(fixed.write.as_os_str().as_bytes()).unwrap();
                    // SAFETY: NUL-terminated path belongs to this private fixture.
                    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
                }
                3 | 4 => {
                    fs::write(
                        &fixed.write,
                        if case == 3 {
                            b"".as_slice()
                        } else {
                            b"{}".as_slice()
                        },
                    )
                    .unwrap();
                    fs::set_permissions(
                        &fixed.write,
                        fs::Permissions::from_mode(if case == 3 { 0o600 } else { 0o644 }),
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            }
            let path = fixed.write.clone();
            let before = fs::symlink_metadata(&path).unwrap();
            assert!(matches!(fixed.pin(),Err(error) if error.kind()==io::ErrorKind::InvalidData));
            let after = fs::symlink_metadata(path).unwrap();
            assert_eq!(
                (before.dev(), before.ino(), before.mode()),
                (after.dev(), after.ino(), after.mode())
            );
            assert!(!root.join("plan.json").exists());
        }
    }
}
