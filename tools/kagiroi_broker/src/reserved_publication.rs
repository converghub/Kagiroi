//! The original owner reserves publication inodes before exec. Bytes are
//! written only to the private reservation; public link slots appear only
//! after the complete expected JSON is durable. Recovery needs a signed
//! binding and a separately verified decision before completing any bytes.
use crate::{
    fsio,
    native_recovery::publication::Fixed,
    native_resources::PreparedFile,
    protected_data as data,
    publication_failure::{Stage, TraceFn as Trace},
};
use data::Directory;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(crate) const DIRECTORY: &str = "native-publication-reservations";
pub(crate) const OWNER_STEMS: [&str; 4] = [
    "result",
    "publication",
    "native-same-posix-session-diagnostic",
    "terminal",
];
pub(crate) const CONTROL: &str = "capture-control";
/// The feedback-only broker observation (plan §6.16 deviation (a)).
pub(crate) const FEEDBACK: &str = "feedback-only-broker-observation";
pub(crate) fn reservation(owner: &Path, stem: &str) -> PathBuf {
    owner.join(DIRECTORY).join(format!("{stem}.bin"))
}
fn known(stem: &str) -> bool {
    OWNER_STEMS.contains(&stem) || stem == CONTROL || stem == FEEDBACK
}
/// The stem of a lane reservation beside the owner stems, from its path.
pub(crate) fn extra_stem(owner: &Path, file: &PreparedFile) -> io::Result<&'static str> {
    [CONTROL, FEEDBACK]
        .into_iter()
        .find(|stem| file.path == reservation(owner, stem))
        .ok_or_else(|| data::invalid("native_publication_extra_binding_invalid"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bindings {
    pub files: BTreeMap<String, PreparedFile>,
}
impl Bindings {
    pub fn validate(&self, owner: &Path) -> io::Result<()> {
        if self.files.len() != OWNER_STEMS.len() {
            return Err(data::invalid("native_publication_binding_count_invalid"));
        }
        let mut identities = std::collections::BTreeSet::new();
        let mut directory = None;
        for stem in OWNER_STEMS {
            let file = self
                .files
                .get(stem)
                .ok_or_else(|| data::invalid("native_publication_binding_missing"))?;
            validate_binding(file, owner, stem)?;
            if !identities.insert((file.identity.device, file.identity.inode))
                || directory
                    .as_ref()
                    .is_some_and(|parent| *parent != file.directory)
            {
                return Err(data::invalid("native_publication_binding_alias_invalid"));
            }
            directory = Some(file.directory.clone());
        }
        Ok(())
    }
    pub fn check_namespace(&self, owner: &Path, control: Option<&PreparedFile>) -> io::Result<()> {
        self.validate(owner)?;
        let directory = &self.files["result"].directory;
        if !directory.unchanged(true) {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        if let Some(control) = control {
            validate_binding(control, owner, extra_stem(owner, control)?)?;
            if control.directory != *directory
                || self
                    .files
                    .values()
                    .any(|file| file.identity == control.identity)
            {
                return Err(data::invalid(
                    "native_publication_control_binding_alias_invalid",
                ));
            }
        }
        for entry in fs::read_dir(&directory.path)? {
            let entry = entry?;
            let file = self
                .files
                .values()
                .chain(control)
                .find(|file| file.path == entry.path())
                .ok_or_else(|| data::invalid("native_publication_unknown_reservation_entry"))?;
            file.identity_at(&entry.path(), &[1, 2, 3])?;
        }
        if !directory.unchanged(true) {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        Ok(())
    }
    pub fn verify_empty(&self, owner: &Path, control: Option<&PreparedFile>) -> io::Result<()> {
        self.validate(owner)?;
        self.check_namespace(owner, control)?;
        for stem in OWNER_STEMS {
            let file = &self.files[stem];
            let (mask, bytes) = inspect(file, &owner_slots(owner, stem)?, &[1])?;
            if mask != 1 || !bytes.is_empty() {
                return Err(data::invalid("native_publication_reservation_not_empty"));
            }
        }
        Ok(())
    }
    pub fn verify_closed(&self, owner: &Path, success: bool) -> io::Result<()> {
        self.validate(owner)?;
        for stem in OWNER_STEMS {
            let unused = stem == "native-same-posix-session-diagnostic" && !success;
            let (mask, bytes) = inspect(
                &self.files[stem],
                &owner_slots(owner, stem)?,
                if unused { &[1] } else { &[8] },
            )?;
            if unused {
                if mask != 1 || !bytes.is_empty() {
                    return Err(data::invalid(
                        "native_publication_unused_reservation_changed",
                    ));
                }
            } else {
                data::unique_json(&bytes)?;
            }
        }
        Ok(())
    }
}
pub(crate) fn validate_binding(file: &PreparedFile, owner: &Path, stem: &str) -> io::Result<()> {
    if !known(stem)
        || file.path != reservation(owner, stem)
        || file.directory.path != owner.join(DIRECTORY)
        || file.directory.identity.mode != 0o700
    {
        return Err(data::invalid("native_publication_binding_path_invalid"));
    }
    PreparedFile::from_value(
        &serde_json::to_value(file).map_err(io::Error::other)?,
        &reservation(owner, stem),
    )?;
    Ok(())
}
pub(crate) fn owner_slots(owner: &Path, stem: &str) -> io::Result<Vec<PathBuf>> {
    if !OWNER_STEMS.contains(&stem) {
        return Err(data::invalid("native_publication_owner_stem_invalid"));
    }
    let fixed = Fixed::owner(owner, stem)?;
    Ok(std::iter::once(reservation(owner, stem))
        .chain(fixed.slots().iter().map(|p| p.to_path_buf()))
        .collect())
}
pub(crate) fn control_slots(owner: &Path, stage: &Path) -> Vec<PathBuf> {
    vec![reservation(owner, CONTROL), stage.into()]
}
/// The observation reservation and its one public name in the owner root.
pub(crate) fn feedback_slots(owner: &Path) -> Vec<PathBuf> {
    vec![
        reservation(owner, FEEDBACK),
        owner.join("feedback-only-broker-observation.json"),
    ]
}
pub(crate) const OWNER_MASKS: &[u8] = &[1, 3, 2, 6, 4, 12, 8];
pub(crate) const CONTROL_MASKS: &[u8] = &[1, 3, 2];

/// Opaque bytes may be empty. No JSON, wait status, or success is inferred.
pub(crate) fn inspect(
    binding: &PreparedFile,
    paths: &[PathBuf],
    allowed: &[u8],
) -> io::Result<(u8, Vec<u8>)> {
    let view = View::read(binding, paths, allowed)?;
    Ok((view.mask, view.bytes))
}

/// Retain the complete observation across every caller fence. Checking only
/// the signed inode would miss a concurrent write through that same inode.
struct View {
    mask: u8,
    bytes: Vec<u8>,
    identity: data::Identity,
    parents: Vec<Directory>,
}
impl View {
    fn read(binding: &PreparedFile, paths: &[PathBuf], allowed: &[u8]) -> io::Result<Self> {
        if paths.is_empty() || paths.len() > 8 || paths[0] != binding.path {
            return Err(data::invalid("native_publication_slot_set_invalid"));
        }
        if !binding.directory.unchanged(true) {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        let parents = paths
            .iter()
            .map(|path| {
                Directory::private(
                    path.parent()
                        .ok_or_else(|| data::invalid("native_publication_parent_missing"))?,
                )
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut mask = 0u8;
        for (i, p) in paths.iter().enumerate() {
            if fsio::lexists(p) {
                mask |= 1 << i;
            }
        }
        if !allowed.contains(&mask) || mask == 0 {
            return Err(data::invalid("native_publication_topology_invalid"));
        }
        let count = mask.count_ones() as u64;
        let mut payload = None;
        let mut identity = None;
        let mut descriptors = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            if mask & (1 << i) == 0 {
                continue;
            }
            let before = binding.identity_at(path, &[count])?;
            if before.size > fsio::MAX_RECEIPT_BYTES as u64 {
                return Err(data::invalid("native_publication_size_limit"));
            }
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)?;
            if data::Identity::from(&file.metadata()?) != before {
                return Err(data::invalid("native_publication_file_changed"));
            }
            let mut bytes = Vec::new();
            Read::by_ref(&mut file)
                .take(fsio::MAX_RECEIPT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 != before.size
                || data::Identity::from(&file.metadata()?) != before
                || !before.unchanged(path)
                || payload.as_ref().is_some_and(|old| *old != bytes)
                || identity.as_ref().is_some_and(|old| *old != before)
            {
                return Err(data::invalid("native_publication_file_changed"));
            }
            payload = Some(bytes);
            identity = Some(before);
            descriptors.push(file);
        }
        let identity = identity.unwrap();
        if !binding.directory.unchanged(true) || parents.iter().any(|p| !p.unchanged()) {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        for (i, path) in paths.iter().enumerate() {
            if (mask & (1 << i) != 0) != fsio::lexists(path)
                || (mask & (1 << i) != 0 && !identity.unchanged(path))
            {
                return Err(data::invalid("native_publication_file_changed"));
            }
        }
        for file in descriptors {
            if data::Identity::from(&file.metadata()?) != identity {
                return Err(data::invalid("native_publication_file_changed"));
            }
        }
        Ok(Self {
            mask,
            bytes: payload.unwrap(),
            identity,
            parents,
        })
    }
    fn unchanged(
        &self,
        binding: &PreparedFile,
        paths: &[PathBuf],
        allowed: &[u8],
    ) -> io::Result<()> {
        if self.parents.iter().any(|p| !p.unchanged()) {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        let current = Self::read(binding, paths, allowed)?;
        if current.mask != self.mask
            || current.bytes != self.bytes
            || current.identity != self.identity
        {
            return Err(data::invalid("native_publication_observation_changed"));
        }
        Ok(())
    }
}

pub(crate) struct Reserved {
    pub binding: PreparedFile,
    descriptor: File,
}
impl Reserved {
    pub fn prepare(owner: &Path, stem: &str) -> io::Result<Self> {
        if !known(stem) {
            return Err(data::invalid("native_publication_stem_invalid"));
        }
        let owner_identity = Directory::private(owner)?;
        let directory = owner.join(DIRECTORY);
        if !fsio::lexists(&directory) {
            fs::DirBuilder::new().mode(0o700).create(&directory)?;
            fsio::fsync_dir(owner)?;
        }
        let directory_identity = Directory::private(&directory)?;
        let path = reservation(owner, stem);
        let descriptor = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)?;
        crate::fsio::sync_file(&descriptor)?;
        fsio::fsync_dir(&directory)?;
        let binding = PreparedFile::observe(&path, &descriptor)?;
        if !owner_identity.unchanged() || !directory_identity.unchanged() {
            return Err(data::invalid("native_publication_directory_changed"));
        }
        Ok(Self {
            binding,
            descriptor,
        })
    }
    pub fn open(binding: &PreparedFile, paths: &[PathBuf], allowed: &[u8]) -> io::Result<Self> {
        let (mask, _) = inspect(binding, paths, allowed)?;
        let path = &paths[mask.trailing_zeros() as usize];
        let before = binding.identity_at(path, &[mask.count_ones() as u64])?;
        let descriptor = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        if data::Identity::from(&descriptor.metadata()?) != before || !before.unchanged(path) {
            return Err(data::invalid("native_publication_open_changed"));
        }
        Ok(Self {
            binding: binding.clone(),
            descriptor,
        })
    }
    pub fn verify_empty(&self) -> io::Result<()> {
        if PreparedFile::observe(&self.binding.path, &self.descriptor)? != self.binding {
            return Err(data::invalid("native_publication_descriptor_changed"));
        }
        Ok(())
    }
    fn descriptor_matches(&self, paths: &[PathBuf], mask: u8) -> io::Result<()> {
        let actual = data::Identity::from(&self.descriptor.metadata()?);
        let expected = self.binding.identity_at(
            &paths[mask.trailing_zeros() as usize],
            &[mask.count_ones() as u64],
        )?;
        if actual != expected {
            return Err(data::invalid("native_publication_descriptor_changed"));
        }
        Ok(())
    }
    /// Only the reservation may contain a prefix. Public slots are immutable
    /// complete JSON. Expected bytes come from the original normal writer or
    /// a separately validated immutable recovery decision.
    fn stage(
        &self,
        paths: &[PathBuf],
        allowed: &[u8],
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        self.stage_traced(paths, allowed, bytes, fence, edge, &|_| Ok(()))
    }
    /// `stage` with a stage observer called before each step
    /// (`publication_failure::Stage`); the protocol is the same.
    fn stage_traced(
        &self,
        paths: &[PathBuf],
        allowed: &[u8],
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
        trace: Trace<'_>,
    ) -> io::Result<()> {
        trace(Stage::ReservedInput)?;
        if bytes.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(data::invalid("native_publication_size_limit"));
        }
        data::unique_json(bytes)?;
        loop {
            fence()?;
            trace(Stage::ReservedView)?;
            let mut view = View::read(&self.binding, paths, allowed)?;
            let mask = view.mask;
            trace(Stage::ReservedDescriptor)?;
            self.descriptor_matches(paths, mask)?;
            if mask == 1 {
                trace(Stage::ReservedPrefix)?;
                if !bytes.starts_with(&view.bytes) {
                    return Err(data::invalid("native_publication_foreign_prefix"));
                }
                let mut descriptor = &self.descriptor;
                let mut offset = view.bytes.len();
                trace(Stage::ReservedSeek)?;
                descriptor.seek(SeekFrom::Start(offset as u64))?;
                while offset < bytes.len() {
                    fence()?;
                    trace(Stage::ReservedChunkView)?;
                    view.unchanged(&self.binding, paths, allowed)?;
                    self.descriptor_matches(paths, 1)?;
                    trace(Stage::ReservedChunkWrite)?;
                    let written =
                        descriptor.write(&bytes[offset..bytes.len().min(offset + 65536)])?;
                    if written == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "native_publication_write_zero",
                        ));
                    }
                    offset += written;
                    trace(Stage::ReservedChunkReread)?;
                    let next = View::read(&self.binding, paths, allowed)?;
                    if next.mask != 1 || next.bytes != bytes[..offset] {
                        return Err(data::invalid("native_publication_reservation_changed"));
                    }
                    view = next;
                    edge("reservation_chunk_written")?;
                }
                trace(Stage::ReservedSync)?;
                crate::fsio::sync_file(descriptor)?;
                fence()?;
                trace(Stage::ReservedLinkView)?;
                view.unchanged(&self.binding, paths, allowed)?;
                self.descriptor_matches(paths, 1)?;
                trace(Stage::ReservedLink)?;
                fs::hard_link(&paths[0], &paths[1])?;
                trace(Stage::ReservedLinkSync)?;
                fsio::fsync_dir(paths[1].parent().unwrap())?;
                edge("reservation_linked")?;
            } else if mask == 3 {
                trace(Stage::ReservedLinkedBytes)?;
                if view.bytes != bytes {
                    return Err(data::invalid("native_publication_foreign_linked_bytes"));
                }
                fence()?;
                trace(Stage::ReservedRetireView)?;
                view.unchanged(&self.binding, paths, allowed)?;
                self.descriptor_matches(paths, mask)?;
                trace(Stage::ReservedRetire)?;
                fs::remove_file(&paths[0])?;
                trace(Stage::ReservedRetireSync)?;
                fsio::fsync_dir(paths[0].parent().unwrap())?;
                edge("reservation_retired")?;
            } else {
                trace(Stage::ReservedPublishedBytes)?;
                if view.bytes != bytes {
                    return Err(data::invalid("native_publication_foreign_published_bytes"));
                }
                return Ok(());
            }
        }
    }
    pub fn publish_owner(
        &self,
        owner: &Path,
        stem: &str,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<String> {
        self.publish_owner_traced(owner, stem, bytes, fence, &|_| Ok(()))
    }
    /// `publish_owner` with a stage observer (the owner's diagnostic
    /// `execution.publication_failure_v1`); the protocol is the same.
    pub fn publish_owner_traced(
        &self,
        owner: &Path,
        stem: &str,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        trace: Trace<'_>,
    ) -> io::Result<String> {
        trace(Stage::ReservedBinding)?;
        validate_binding(&self.binding, owner, stem)?;
        trace(Stage::ReservedSlots)?;
        let paths = owner_slots(owner, stem)?;
        self.stage_traced(&paths, OWNER_MASKS, bytes, fence, &mut |_| Ok(()), trace)?;
        trace(Stage::FixedOwner)?;
        let fixed = Fixed::owner(owner, stem)?;
        let blob = fixed.publish_traced(
            bytes,
            &mut || {
                fence()?;
                trace(Stage::ReservedFixedInspect)?;
                let (mask, actual) = inspect(&self.binding, &paths, OWNER_MASKS)?;
                trace(Stage::ReservedFixedDescriptor)?;
                self.descriptor_matches(&paths, mask)?;
                trace(Stage::ReservedFixedBytes)?;
                if actual != bytes {
                    return Err(data::invalid("native_publication_bytes_changed"));
                }
                Ok(())
            },
            trace,
        )?;
        Ok(blob.digest)
    }
    pub fn publish_control(
        &self,
        owner: &Path,
        stage: &Path,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<String> {
        validate_binding(&self.binding, owner, CONTROL)?;
        let paths = control_slots(owner, stage);
        self.stage(&paths, CONTROL_MASKS, bytes, fence, &mut |_| Ok(()))?;
        fence()?;
        Ok(fsio::sha256_label(bytes))
    }
}

#[cfg(test)]
mod tests;

pub(crate) mod archive;

pub(crate) struct Owner {
    files: BTreeMap<String, Reserved>,
}
impl Owner {
    pub fn prepare(owner: &Path) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        for stem in OWNER_STEMS {
            files.insert(stem.into(), Reserved::prepare(owner, stem)?);
        }
        Ok(Self { files })
    }
    pub fn bindings(&self) -> Bindings {
        Bindings {
            files: self
                .files
                .iter()
                .map(|(stem, file)| (stem.clone(), file.binding.clone()))
                .collect(),
        }
    }
    pub fn verify_empty(&self) -> io::Result<()> {
        for file in self.files.values() {
            file.verify_empty()?;
        }
        Ok(())
    }
    /// `publish_traced` without an observer (test fixtures).
    #[cfg(test)]
    pub fn publish(
        &self,
        owner: &Path,
        stem: &str,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<String> {
        self.publish_traced(owner, stem, bytes, fence, &|_| Ok(()))
    }
    /// Publishes one owner stem; `trace` observes each step.
    pub fn publish_traced(
        &self,
        owner: &Path,
        stem: &str,
        bytes: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
        trace: Trace<'_>,
    ) -> io::Result<String> {
        self.files
            .get(stem)
            .ok_or_else(|| data::invalid("native_publication_owner_stem_invalid"))?
            .publish_owner_traced(owner, stem, bytes, fence, trace)
    }
}
