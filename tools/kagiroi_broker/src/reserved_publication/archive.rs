//! Failure-only preservation of the original signed publication inode.
//! Empty and partial bytes remain opaque; this record cannot supply a verdict.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Archive {
    pub stem: String,
    pub original_mask: u8,
    pub file: PreparedFile,
    digest: String,
    payload_b64: String,
}
impl Archive {
    pub fn capture(
        owner: &Path,
        stem: &str,
        file: &PreparedFile,
        control_stage: Option<&Path>,
    ) -> io::Result<Self> {
        validate_binding(file, owner, stem)?;
        let (paths, allowed) = source_paths(owner, stem, control_stage)?;
        if fsio::lexists(&retained_path(owner, stem)) {
            return Err(data::invalid("native_publication_unplanned_archive"));
        }
        let (mask, bytes) = inspect(file, &paths, allowed)?;
        Ok(Self {
            stem: stem.into(),
            original_mask: mask,
            file: file.clone(),
            digest: fsio::sha256_label(&bytes),
            payload_b64: STANDARD.encode(&bytes),
        })
    }
    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        // Reject oversized encoded inputs before allocation as well as decoded bytes.
        if self.payload_b64.len() > (fsio::MAX_RECEIPT_BYTES + 2) / 3 * 4 {
            return Err(data::invalid("native_publication_archive_size_limit"));
        }
        let bytes = STANDARD
            .decode(&self.payload_b64)
            .map_err(|_| data::invalid("native_publication_archive_encoding_invalid"))?;
        if bytes.len() > fsio::MAX_RECEIPT_BYTES
            || fsio::sha256_label(&bytes) != self.digest
            || STANDARD.encode(&bytes) != self.payload_b64
        {
            return Err(data::invalid("native_publication_archive_digest_invalid"));
        }
        Ok(bytes)
    }
    pub fn validate(
        &self,
        owner: &Path,
        expected: &PreparedFile,
        control_stage: Option<&Path>,
    ) -> io::Result<()> {
        validate_binding(expected, owner, &self.stem)?;
        let (_, allowed) = source_paths(owner, &self.stem, control_stage)?;
        if &self.file != expected || !allowed.contains(&self.original_mask) {
            return Err(data::invalid("native_publication_archive_binding_invalid"));
        }
        self.bytes()?;
        Ok(())
    }
    fn paths(
        &self,
        owner: &Path,
        control_stage: Option<&Path>,
        closed: bool,
    ) -> io::Result<Vec<PathBuf>> {
        let (mut paths, _) = source_paths(owner, &self.stem, control_stage)?;
        if closed {
            paths.truncate(1);
        }
        paths.push(retained_path(owner, &self.stem));
        Ok(paths)
    }
    fn allowed(&self, slots: usize) -> Vec<u8> {
        let retained = 1u8 << (slots - 1);
        let mut current = self.original_mask | retained;
        let mut masks = vec![self.original_mask, current];
        for index in 0..slots - 1 {
            if current & (1 << index) != 0 {
                current &= !(1 << index);
                masks.push(current);
            }
        }
        masks
    }
    pub fn check(
        &self,
        owner: &Path,
        control_stage: Option<&Path>,
        closed: bool,
    ) -> io::Result<()> {
        self.validate(owner, &self.file, control_stage)?;
        let paths = self.paths(owner, control_stage, closed)?;
        let allowed = if closed {
            vec![2]
        } else {
            self.allowed(paths.len())
        };
        let (_, bytes) = inspect(&self.file, &paths, &allowed)?;
        if bytes != self.bytes()? {
            return Err(data::invalid("native_publication_archive_changed"));
        }
        Ok(())
    }
    pub fn preserve(
        &self,
        owner: &Path,
        control_stage: Option<&Path>,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.preserve_with(owner, control_stage, fence, &mut |_| Ok(()))
    }
    fn preserve_with(
        &self,
        owner: &Path,
        control_stage: Option<&Path>,
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        self.validate(owner, &self.file, control_stage)?;
        let paths = self.paths(owner, control_stage, false)?;
        let allowed = self.allowed(paths.len());
        let retained = 1u8 << (paths.len() - 1);
        let bytes = self.bytes()?;
        loop {
            fence()?;
            let view = View::read(&self.file, &paths, &allowed)?;
            if view.bytes != bytes {
                return Err(data::invalid("native_publication_archive_changed"));
            }
            if view.mask == retained {
                return Ok(());
            }
            fence()?;
            view.unchanged(&self.file, &paths, &allowed)?;
            if view.mask & retained == 0 {
                let source = view.mask.trailing_zeros() as usize;
                fs::hard_link(&paths[source], paths.last().unwrap())?;
                fsio::fsync_dir(owner)?;
                edge("archive_linked")?;
            } else {
                let source = (view.mask & !retained).trailing_zeros() as usize;
                fs::remove_file(&paths[source])?;
                fsio::fsync_dir(paths[source].parent().unwrap())?;
                edge("original_alias_retired")?;
            }
        }
    }
    pub fn retained(&self, owner: &Path, control_stage: Option<&Path>) -> io::Result<Retained> {
        self.check(owner, control_stage, true)?;
        let paths = self.paths(owner, control_stage, true)?;
        let view = View::read(&self.file, &paths, &[2])?;
        let descriptor = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&paths[1])?;
        if data::Identity::from(&descriptor.metadata()?) != view.identity {
            return Err(data::invalid("native_publication_archive_changed"));
        }
        view.unchanged(&self.file, &paths, &[2])?;
        Ok(Retained {
            file: self.file.clone(),
            paths,
            view,
            descriptor,
        })
    }
}
fn source_paths(
    owner: &Path,
    stem: &str,
    control_stage: Option<&Path>,
) -> io::Result<(Vec<PathBuf>, &'static [u8])> {
    if stem == CONTROL {
        let stage = control_stage
            .ok_or_else(|| data::invalid("native_publication_control_path_missing"))?;
        if !stage.is_absolute() || data::normalized(stage)? != stage {
            return Err(data::invalid("native_publication_control_path_invalid"));
        }
        Ok((control_slots(owner, stage), CONTROL_MASKS))
    } else if stem == FEEDBACK {
        Ok((feedback_slots(owner), CONTROL_MASKS))
    } else {
        Ok((owner_slots(owner, stem)?, OWNER_MASKS))
    }
}
pub(crate) fn retained_path(owner: &Path, stem: &str) -> PathBuf {
    owner.join(format!("native-original-{stem}.bin"))
}

/// This snapshot intentionally permits empty opaque bytes. `Blob` retains its
/// nonempty JSON evidence contract. A held descriptor prevents inode reuse.
pub(crate) struct Retained {
    file: PreparedFile,
    paths: Vec<PathBuf>,
    view: View,
    descriptor: File,
}
impl Retained {
    pub fn unchanged(&self) -> bool {
        self.view.unchanged(&self.file, &self.paths, &[2]).is_ok()
            && self
                .descriptor
                .metadata()
                .is_ok_and(|m| data::Identity::from(&m) == self.view.identity)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.view.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    #[test]
    fn every_partial_and_complete_original_frontier_survives_preservation_interruption() {
        for mask in OWNER_MASKS {
            for size in [0, 5, 21] {
                for stop in 0..=mask.count_ones() {
                    let temp = tempfile::tempdir().unwrap();
                    let owner = fs::canonicalize(temp.path()).unwrap();
                    let reserved = Reserved::prepare(&owner, "result").unwrap();
                    let paths = owner_slots(&owner, "result").unwrap();
                    let bytes = &b"opaque non-JSON bytes!"[..size];
                    fs::write(&paths[0], bytes).unwrap();
                    for i in 1..paths.len() {
                        if mask & (1 << i) != 0 {
                            fs::hard_link(&paths[0], &paths[i]).unwrap();
                        }
                    }
                    if mask & 1 == 0 {
                        fs::remove_file(&paths[0]).unwrap();
                    }
                    let record =
                        Archive::capture(&owner, "result", &reserved.binding, None).unwrap();
                    let encoded = serde_json::to_value(&record).unwrap();
                    let record: Archive = serde_json::from_value(encoded).unwrap();
                    record.validate(&owner, &reserved.binding, None).unwrap();
                    let mut edges = 0;
                    assert!(
                        record
                            .preserve_with(&owner, None, &mut || Ok(()), &mut |_| {
                                let current = edges;
                                edges += 1;
                                if current == stop {
                                    Err(io::Error::other("interrupted"))
                                } else {
                                    Ok(())
                                }
                            })
                            .is_err()
                    );
                    record.check(&owner, None, false).unwrap();
                    record.preserve(&owner, None, &mut || Ok(())).unwrap();
                    record.preserve(&owner, None, &mut || Ok(())).unwrap();
                    record.check(&owner, None, true).unwrap();
                    let retained = record.retained(&owner, None).unwrap();
                    assert!(retained.unchanged());
                    assert_eq!(retained.bytes(), bytes);
                    assert_eq!(
                        fs::metadata(retained_path(&owner, "result")).unwrap().ino(),
                        reserved.binding.identity.inode
                    );
                    assert!(paths.iter().all(|path| !fsio::lexists(path)));
                }
            }
        }
    }
    #[test]
    fn control_archive_retains_empty_and_partial_bytes_without_a_commit_decision() {
        for mask in CONTROL_MASKS {
            let temp = tempfile::tempdir().unwrap();
            let owner = fs::canonicalize(temp.path()).unwrap();
            let reserved = Reserved::prepare(&owner, CONTROL).unwrap();
            let stage = owner.join("control-stage.json");
            let paths = control_slots(&owner, &stage);
            let bytes = b"{\"undecided\":";
            fs::write(&paths[0], bytes).unwrap();
            if mask & 2 != 0 {
                fs::hard_link(&paths[0], &paths[1]).unwrap();
            }
            if mask & 1 == 0 {
                fs::remove_file(&paths[0]).unwrap();
            }
            let record =
                Archive::capture(&owner, CONTROL, &reserved.binding, Some(&stage)).unwrap();
            record
                .preserve(&owner, Some(&stage), &mut || Ok(()))
                .unwrap();
            let retained = record.retained(&owner, Some(&stage)).unwrap();
            assert!(retained.unchanged());
            assert_eq!(retained.bytes(), bytes);
            assert!(!stage.exists());
        }
    }
    #[test]
    fn late_retained_mutation_and_forged_original_binding_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temp.path()).unwrap();
        let reserved = Reserved::prepare(&owner, "result").unwrap();
        let record = Archive::capture(&owner, "result", &reserved.binding, None).unwrap();
        record.preserve(&owner, None, &mut || Ok(())).unwrap();
        let retained = record.retained(&owner, None).unwrap();
        let other = Reserved::prepare(&owner, "terminal").unwrap();
        assert!(record.validate(&owner, &other.binding, None).is_err());
        fs::write(retained_path(&owner, "result"), b"mutated after closure").unwrap();
        assert!(!retained.unchanged());
        assert!(record.check(&owner, None, true).is_err());
    }
    #[test]
    fn mutation_in_preservation_fence_cannot_retire_an_original_alias() {
        let temp = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temp.path()).unwrap();
        let reserved = Reserved::prepare(&owner, "result").unwrap();
        let record = Archive::capture(&owner, "result", &reserved.binding, None).unwrap();
        let mut count = 0;
        assert!(
            record
                .preserve(&owner, None, &mut || {
                    count += 1;
                    if count == 2 {
                        fs::write(&reserved.binding.path, b"foreign")?;
                    }
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(fs::read(&reserved.binding.path).unwrap(), b"foreign");
        assert!(!retained_path(&owner, "result").exists());
    }
}
