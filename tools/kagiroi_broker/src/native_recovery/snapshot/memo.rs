//! Per-phase memo of pure validations (`NativeSnapshotRecoveryMemoV1`).
//!
//! A recovery phase validates the original snapshot completely at its entry
//! and again at every effect fence. Several of those validations are pure
//! functions of exact file bytes and identities: the signed preparation
//! chain, JSON parsing of the intent, manifest semantics and the history
//! candidate. The memo returns the entry result only when every input of the
//! function is checked again at this call: each input file's full bytes and
//! identity (through descriptors held since the entry read), each
//! non-file argument by value, and each directory and absence by a fresh
//! observation. A difference recomputes the function from the files.
//! Inputs inside the snapshot tree are verified by the phase's tree witness
//! within the same fence (identity first, every byte at its end).
use super::super::super::devcycle::snapshot::{Closeout, tree};
use crate::{native_resources::DirectoryBinding, protected_data as data};
use data::{Blob, HeldBlob};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Protected files held open after one complete read, checked together.
pub(super) struct HeldSet {
    held: Vec<HeldBlob>,
    /// Every distinct ancestor of every member, each as first observed.
    ancestors: Vec<data::Directory>,
}
impl HeldSet {
    pub fn new(blobs: &[Blob]) -> io::Result<Self> {
        let held: Vec<HeldBlob> = blobs.iter().map(Blob::hold).collect::<io::Result<_>>()?;
        let mut seen = BTreeSet::new();
        let ancestors = held
            .iter()
            .flat_map(HeldBlob::ancestors)
            .filter(|d| seen.insert(d.path.clone()))
            .cloned()
            .collect();
        Ok(Self { held, ancestors })
    }
    /// The decision of `Blob::unchanged` for every member: shared ancestors
    /// before and after, each object's identity and full bytes.
    pub fn unchanged(&self) -> bool {
        self.ancestors.iter().all(data::Directory::unchanged)
            && tree::for_each_parallel(self.held.iter().collect(), |held: &HeldBlob| {
                if held.object_unchanged() {
                    Ok(())
                } else {
                    Err(data::invalid("native_snapshot_memo_input_changed"))
                }
            })
            .is_ok()
            && self.ancestors.iter().all(data::Directory::unchanged)
    }
    /// The members are exactly these blobs: path, identity and full bytes.
    fn holds_exactly(&self, blobs: &[Blob]) -> bool {
        self.held.len() == blobs.len()
            && self.held.iter().zip(blobs).all(|(held, blob)| {
                held.blob.path == blob.path
                    && held.blob.identity == blob.identity
                    && held.blob.bytes == blob.bytes
            })
    }
    pub fn blobs(&self) -> impl Iterator<Item = &Blob> {
        self.held.iter().map(|h| &h.blob)
    }
}

/// Every name in one directory, for absence checks of publication frontiers.
fn names(directory: &Path) -> io::Result<BTreeSet<OsString>> {
    std::fs::read_dir(directory)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect()
}

struct Authenticated {
    owner: PathBuf,
    trust: Vec<Vec<u8>>,
    resources: Value,
    intent: Vec<u8>,
    owner_binding: DirectoryBinding,
    records: HeldSet,
    /// The stage and write names of `records`, which must stay absent.
    frontiers: Vec<OsString>,
    result: Vec<Blob>,
}
struct Parsed {
    bytes: Vec<u8>,
    value: Arc<Value>,
    canonical: bool,
}
struct Manifest {
    key: Value,
    artifact: data::Directory,
    result: (Blob, Value, PathBuf, Closeout),
}
struct History {
    key: Value,
    result: Vec<Blob>,
}
struct JournalEntry {
    root: PathBuf,
    stem: String,
    saved: Option<Value>,
    journal: Arc<super::Journal>,
}
struct Decoded {
    record: Value,
    bytes: Arc<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Memo {
    authenticated: Mutex<Option<Authenticated>>,
    parsed: Mutex<Vec<Parsed>>,
    manifest: Mutex<Option<Manifest>>,
    history: Mutex<Option<History>>,
    journals: Mutex<Vec<JournalEntry>>,
    decoded: Mutex<Vec<Decoded>>,
    blobs: Mutex<Vec<HeldBlob>>,
}
impl Memo {
    /// `preparation::authenticate_intent`. Inputs: the owner directory
    /// (path and observed binding); the trust root, i.e. the exact prebound
    /// and launch bytes that bind the signed resources to this Active, and
    /// those resources (the copy key that roots the chain, the writer and the
    /// reserved root); the intent bytes; the preparation plan and every node
    /// record (full bytes and identity); the absence of each record's
    /// stage/write name.
    pub fn authenticate(
        &self,
        owner: &Path,
        trust: &[&[u8]],
        resources_value: Value,
        intent_bytes: &[u8],
        compute: impl FnOnce() -> io::Result<Vec<Blob>>,
    ) -> io::Result<Vec<Blob>> {
        let mut slot = self.authenticated.lock().unwrap();
        if let Some(entry) = slot.as_ref()
            && entry.owner == owner
            && entry.trust.len() == trust.len()
            && entry
                .trust
                .iter()
                .zip(trust)
                .all(|(a, b)| a.as_slice() == *b)
            && entry.resources == resources_value
            && entry.intent == intent_bytes
            && DirectoryBinding::observe(owner, true)? == entry.owner_binding
            && frontiers_absent(owner, &entry.frontiers)?
            && entry.records.unchanged()
        {
            return Ok(entry.result.clone());
        }
        let owner_binding = DirectoryBinding::observe(owner, true)?;
        let result = compute()?;
        let records = HeldSet::new(&result)?;
        let frontiers = frontier_names(owner, records.blobs())?;
        if DirectoryBinding::observe(owner, true)? != owner_binding
            || !frontiers_absent(owner, &frontiers)?
        {
            return Err(data::invalid("native_snapshot_memo_input_changed"));
        }
        *slot = Some(Authenticated {
            owner: owner.into(),
            trust: trust.iter().map(|b| b.to_vec()).collect(),
            resources: resources_value,
            intent: intent_bytes.to_vec(),
            owner_binding,
            records,
            frontiers,
            result: result.clone(),
        });
        Ok(result)
    }
    /// Whether `records` (a load's authenticated records) are unchanged,
    /// decided through the held records when the memo holds exactly those
    /// objects and bytes. `None` when it holds nothing; a memo that has since
    /// authenticated other records answers `false` for these.
    pub fn records_unchanged_for(&self, records: &[Blob]) -> Option<bool> {
        let slot = self.authenticated.lock().unwrap();
        slot.as_ref()
            .map(|entry| entry.records.holds_exactly(records) && entry.records.unchanged())
    }
    /// `unique_json(bytes)` and `encode(value) == bytes`. Input: the exact
    /// bytes, compared in full.
    pub fn json(&self, bytes: &[u8]) -> io::Result<(Arc<Value>, bool)> {
        let mut parsed = self.parsed.lock().unwrap();
        if let Some(entry) = parsed.iter().find(|p| p.bytes == bytes) {
            return Ok((entry.value.clone(), entry.canonical));
        }
        let value = Arc::new(data::unique_json(bytes)?);
        let canonical = data::encode(&value) == bytes;
        if parsed.len() >= 8 {
            parsed.remove(0);
        }
        parsed.push(Parsed {
            bytes: bytes.to_vec(),
            value: value.clone(),
            canonical,
        });
        Ok((value, canonical))
    }
    /// `snapshot::validate_manifest_at` with the witness payload. Inputs
    /// outside the tree: the workspace, the reference and generation, the
    /// manifest path and the artifact directory (identity, observed again).
    /// Inputs inside the tree (manifest, listed files, roster, closeout
    /// files) are the witness's nodes, checked by the same fence.
    pub fn manifest(
        &self,
        workspace: &Path,
        reference: &Value,
        generation: &str,
        manifest_path: &Path,
        compute: impl FnOnce() -> io::Result<(Blob, Value, PathBuf, Closeout)>,
    ) -> io::Result<(Blob, Value, PathBuf, Closeout)> {
        let key = serde_json::json!({"workspace":workspace,"reference":reference,
            "generation":generation,"manifest_path":manifest_path});
        let mut slot = self.manifest.lock().unwrap();
        if let Some(entry) = slot.as_ref()
            && entry.key == key
            && entry.artifact.unchanged()
        {
            return Ok(entry.result.clone());
        }
        let result = compute()?;
        let artifact = data::Directory::protected(&result.2)?;
        *slot = Some(Manifest {
            key,
            artifact,
            result: result.clone(),
        });
        Ok(result)
    }
    /// `history::validate_snapshot_candidate`. Inputs outside the tree: the
    /// workspace, owner, artifact, tree path, the candidate result value and
    /// the owner identity (action, epoch, nonce); the closeout comes from the
    /// manifest memo. The generation preparation it reads is a tree node.
    #[allow(clippy::too_many_arguments)]
    pub fn history(
        &self,
        workspace: &Path,
        owner: &Path,
        artifact: &Path,
        tree_path: &Path,
        result: &Value,
        action: &str,
        epoch: u64,
        nonce: &str,
        compute: impl FnOnce() -> io::Result<Vec<Blob>>,
    ) -> io::Result<Vec<Blob>> {
        let key = serde_json::json!({"workspace":workspace,"owner":owner,"artifact":artifact,
            "tree":tree_path,"result":result,"action":action,"epoch":epoch,"nonce":nonce});
        let mut slot = self.history.lock().unwrap();
        if let Some(entry) = slot.as_ref()
            && entry.key == key
        {
            return Ok(entry.result.clone());
        }
        let computed = compute()?;
        *slot = Some(History {
            key,
            result: computed.clone(),
        });
        Ok(computed)
    }
}

impl Memo {
    /// `Journal::load`. Inputs: the owner directory, the stem, the saved
    /// record from a durable plan (by value) and the live slots: the cached
    /// journal is reused only while `Journal::unchanged` holds (directory,
    /// slot topology, and for a present journal its inode and full bytes).
    pub fn journal(
        &self,
        root: &Path,
        stem: &str,
        saved: Option<&Value>,
        compute: impl FnOnce() -> io::Result<Option<super::Journal>>,
    ) -> io::Result<Option<Arc<super::Journal>>> {
        let mut entries = self.journals.lock().unwrap();
        let position = entries
            .iter()
            .position(|e| e.root == root && e.stem == stem && e.saved.as_ref() == saved);
        if let Some(index) = position {
            if entries[index].journal.unchanged() {
                return Ok(Some(entries[index].journal.clone()));
            }
            entries.remove(index);
        }
        let Some(journal) = compute()? else {
            return Ok(None);
        };
        let journal = Arc::new(journal);
        entries.push(JournalEntry {
            root: root.into(),
            stem: stem.into(),
            saved: saved.cloned(),
            journal: journal.clone(),
        });
        Ok(Some(journal))
    }
    /// `snapshot::decoded`. Input: the payload record by value.
    pub fn decoded(&self, record: &Value) -> io::Result<Arc<Vec<u8>>> {
        let mut entries = self.decoded.lock().unwrap();
        if let Some(entry) = entries.iter().find(|e| e.record == *record) {
            return Ok(entry.bytes.clone());
        }
        let bytes = Arc::new(super::decoded(record)?);
        if entries.len() >= 8 {
            entries.remove(0);
        }
        entries.push(Decoded {
            record: record.clone(),
            bytes: bytes.clone(),
        });
        Ok(bytes)
    }
    /// `Blob::read`. Inputs: the path, its real ancestors, the inode's
    /// identity and full bytes (through the held descriptor), and the bounds.
    pub fn blob(&self, path: &Path, maximum: usize, mode: Option<u32>) -> io::Result<Blob> {
        let mut entries = self.blobs.lock().unwrap();
        if let Some(index) = entries.iter().position(|h| h.blob.path == path) {
            let held = &entries[index];
            if held.blob.bytes.len() <= maximum
                && mode.is_none_or(|m| held.blob.identity.mode & 0o7777 == m)
                && held.unchanged()
            {
                return Ok(held.blob.clone());
            }
            entries.remove(index);
        }
        let blob = Blob::read(path, maximum, mode)?;
        entries.push(blob.hold()?);
        Ok(blob)
    }
}

/// The stage and write names of every record directly in `owner`.
fn frontier_names<'a>(
    owner: &Path,
    records: impl Iterator<Item = &'a Blob>,
) -> io::Result<Vec<OsString>> {
    let mut frontiers = Vec::new();
    for blob in records {
        if blob.path.parent() == Some(owner) {
            let name = blob
                .path
                .file_name()
                .ok_or_else(|| data::invalid("native_snapshot_memo_record_name_invalid"))?
                .to_string_lossy()
                .into_owned();
            frontiers.push(OsString::from(format!(".{name}.stage")));
            frontiers.push(OsString::from(format!(".{name}.write")));
        }
    }
    Ok(frontiers)
}
/// No record of the chain has a stage or write name beside it.
fn frontiers_absent(owner: &Path, frontiers: &[OsString]) -> io::Result<bool> {
    let present = names(owner)?;
    Ok(frontiers.iter().all(|name| !present.contains(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt};

    fn private_dir(path: &Path) {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn private_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    struct Fixture {
        _temp: tempfile::TempDir,
        owner: PathBuf,
        records: Vec<PathBuf>,
    }
    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temp.path()).unwrap().join("owner");
        private_dir(&owner);
        let records = (0..3)
            .map(|i| {
                let path = owner.join(format!("snapshot-preparation-node-{i}.json"));
                private_file(&path, format!("{{\"record\":{i}}}").as_bytes());
                path
            })
            .collect();
        Fixture {
            _temp: temp,
            owner,
            records,
        }
    }
    fn read_all(records: &[PathBuf]) -> io::Result<Vec<Blob>> {
        records
            .iter()
            .map(|p| Blob::read(p, 1 << 20, Some(0o600)))
            .collect()
    }

    /// Every input of the memoized chain verification forces a recomputation
    /// when it differs: record bytes and inodes, frontier names, the owner
    /// directory, the trust root bytes (prebound / launch), the signed
    /// resources (the copy key), and the intent bytes.
    #[test]
    fn authentication_is_reused_only_for_identical_inputs() {
        type Change = fn(&Fixture, &mut Vec<Vec<u8>>, &mut Value, &mut Vec<u8>);
        let cases: &[(&str, Change)] = &[
            ("record-bytes", |f, _, _, _| {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .open(&f.records[1])
                    .unwrap();
                std::io::Write::write_all(&mut file, b"{\"record\":9}").unwrap();
            }),
            ("record-same-bytes-new-inode", |f, _, _, _| {
                let bytes = fs::read(&f.records[0]).unwrap();
                fs::remove_file(&f.records[0]).unwrap();
                private_file(&f.records[0], &bytes);
            }),
            ("record-stage-name", |f, _, _, _| {
                private_file(
                    &f.owner.join(".snapshot-preparation-node-2.json.stage"),
                    b"{}",
                );
            }),
            ("owner-directory-mode", |f, _, _, _| {
                fs::set_permissions(&f.owner, fs::Permissions::from_mode(0o755)).unwrap();
            }),
            ("trust-root-launch-bytes", |_, trust, _, _| {
                trust[1].push(b' ')
            }),
            ("trust-root-prebound-bytes", |_, trust, _, _| {
                trust[0][0] ^= 1
            }),
            ("resources-copy-key", |_, _, resources, _| {
                resources["development_copy_key"] = Value::from("0".repeat(64));
            }),
            ("intent-bytes", |_, _, _, intent| intent.push(b'\n')),
        ];
        for (name, change) in cases {
            let f = fixture();
            let memo = Memo::default();
            let computed = Cell::new(0);
            let mut trust = vec![b"prebound".to_vec(), b"launch".to_vec()];
            let mut resources = serde_json::json!({"development_copy_key": "a".repeat(64)});
            let mut intent = b"{\"intent\":true}".to_vec();
            let call = |trust: &Vec<Vec<u8>>, resources: &Value, intent: &[u8]| {
                let refs: Vec<&[u8]> = trust.iter().map(Vec::as_slice).collect();
                memo.authenticate(&f.owner, &refs, resources.clone(), intent, || {
                    computed.set(computed.get() + 1);
                    read_all(&f.records)
                })
            };
            call(&trust, &resources, &intent).unwrap();
            call(&trust, &resources, &intent).unwrap();
            assert_eq!(computed.get(), 1, "{name}: identical inputs are reused");
            change(&f, &mut trust, &mut resources, &mut intent);
            // A changed input is never answered from the memo: it either
            // recomputes or fails closed (a non-private owner directory).
            let changed = call(&trust, &resources, &intent);
            assert!(
                changed.is_err() || computed.get() == 2,
                "{name}: a changed input reused the memo"
            );
            assert!(computed.get() <= 2, "{name}");
            fs::set_permissions(&f.owner, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    /// A load's authenticated records are answered through the held set only
    /// while the memo holds exactly those objects: after the memo
    /// authenticated replacement records (same bytes, new inode), the earlier
    /// load's records are changed, not unchanged.
    #[test]
    fn held_records_answer_only_for_the_exact_objects_they_hold() {
        let f = fixture();
        let memo = Memo::default();
        assert_eq!(memo.records_unchanged_for(&[]), None);
        let trust: Vec<&[u8]> = vec![b"prebound", b"launch"];
        let resources = serde_json::json!({"development_copy_key": "a".repeat(64)});
        let first = memo
            .authenticate(&f.owner, &trust, resources.clone(), b"intent", || {
                read_all(&f.records)
            })
            .unwrap();
        assert_eq!(memo.records_unchanged_for(&first), Some(true));
        assert_eq!(memo.records_unchanged_for(&first[1..]), Some(false));
        let bytes = fs::read(&f.records[0]).unwrap();
        fs::rename(&f.records[0], f.owner.join("aside")).unwrap();
        private_file(&f.records[0], &bytes);
        assert_eq!(memo.records_unchanged_for(&first), Some(false));
        let second = memo
            .authenticate(&f.owner, &trust, resources, b"intent", || {
                read_all(&f.records)
            })
            .unwrap();
        assert_eq!(memo.records_unchanged_for(&second), Some(true));
        assert_eq!(memo.records_unchanged_for(&first), Some(false));
    }

    #[test]
    fn parsed_json_and_held_blobs_follow_their_exact_bytes() {
        let f = fixture();
        let memo = Memo::default();
        let (first, canonical) = memo.json(b"{\"a\":1}\n").unwrap();
        assert!(canonical);
        let (again, _) = memo.json(b"{\"a\":1}\n").unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        // Different bytes with the same value: parsed again, not canonical.
        let (other, canonical) = memo.json(b"{\"a\": 1}\n").unwrap();
        assert!(!Arc::ptr_eq(&first, &other) && !canonical);
        let blob = memo.blob(&f.records[0], 1 << 20, Some(0o600)).unwrap();
        assert_eq!(
            memo.blob(&f.records[0], 1 << 20, Some(0o600))
                .unwrap()
                .bytes,
            blob.bytes
        );
        // An in-place rewrite with the original length is read again.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(&f.records[0])
            .unwrap();
        std::io::Write::write_all(&mut file, b"{\"record\":7}").unwrap();
        assert_eq!(
            memo.blob(&f.records[0], 1 << 20, Some(0o600))
                .unwrap()
                .bytes,
            b"{\"record\":7}"
        );
    }

    #[test]
    fn manifest_and_history_are_keyed_by_every_outside_input() {
        let f = fixture();
        let memo = Memo::default();
        let workspace = f.owner.parent().unwrap().to_path_buf();
        let artifact = workspace.join("artifact");
        private_dir(&artifact);
        let reference = serde_json::json!({"path":"artifact/cycle-manifest.json"});
        let computed = Cell::new(0);
        let compute = || {
            computed.set(computed.get() + 1);
            Ok((
                Blob::read(&f.records[0], 1 << 20, None)?,
                Value::Null,
                artifact.clone(),
                crate::devcycle::snapshot::Closeout::empty_for_tests(),
            ))
        };
        let manifest = f.owner.join("m");
        memo.manifest(&workspace, &reference, "g", &manifest, compute)
            .unwrap();
        memo.manifest(&workspace, &reference, "g", &manifest, compute)
            .unwrap();
        assert_eq!(computed.get(), 1);
        memo.manifest(&workspace, &reference, "h", &manifest, compute)
            .unwrap();
        assert_eq!(computed.get(), 2, "generation");
        fs::set_permissions(&artifact, fs::Permissions::from_mode(0o750)).unwrap();
        let _ = memo.manifest(&workspace, &reference, "h", &manifest, compute);
        assert_eq!(computed.get(), 3, "artifact directory identity");
        let history = Cell::new(0);
        let run = |result: &Value, epoch| {
            memo.history(
                &workspace,
                &f.owner,
                &artifact,
                &manifest,
                result,
                "a",
                epoch,
                "n",
                || {
                    history.set(history.get() + 1);
                    Ok(Vec::new())
                },
            )
            .unwrap()
        };
        run(&Value::Null, 1);
        run(&Value::Null, 1);
        run(&Value::Bool(true), 1);
        run(&Value::Bool(true), 2);
        assert_eq!(history.get(), 3);
    }
}
