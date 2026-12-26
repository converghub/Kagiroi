//! Read and retain only the original copy allocation chain. A saved recovery
//! description fixes partial bytes before any rename; it is never recaptured
//! after a recovery effect or treated as a successful snapshot.
use crate::{
    devcycle::{
        self,
        snapshot::{preparation, tree},
    },
    fsio,
    native_recovery::publication::{Fixed, Pinned, PinnedBinding},
    native_resources::{DirectoryBinding, PreparedFile, Resources},
    protected_data as data,
    scheduler::Active,
};
use data::Blob;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

enum Journal {
    Final {
        blob: Blob,
        binding: PinnedBinding,
    },
    Pending {
        pinned: Pinned,
        binding: PinnedBinding,
        mask: u8,
    },
}
impl Journal {
    fn load(slot: Fixed) -> io::Result<Option<Self>> {
        let mask = slot.topology()?.0;
        if mask == 0 {
            return Ok(None);
        }
        let path = slot.path.clone();
        let pinned = slot.pin()?;
        let binding = pinned.binding()?;
        if mask == 4 {
            let blob = binding.verify_at(&path, &pinned.bytes)?;
            if !pinned.unchanged() {
                return Err(data::invalid("interrupted_snapshot_journal_changed"));
            }
            Ok(Some(Self::Final { blob, binding }))
        } else {
            Ok(Some(Self::Pending {
                pinned,
                binding,
                mask,
            }))
        }
    }
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Final { blob, .. } => &blob.bytes,
            Self::Pending { pinned, .. } => &pinned.bytes,
        }
    }
    fn mask(&self) -> u8 {
        match self {
            Self::Final { .. } => 4,
            Self::Pending { mask, .. } => *mask,
        }
    }
    fn reference(&self) -> Value {
        match self {
            Self::Final { blob, .. } => json!({"path":blob.path,"digest":blob.digest}),
            Self::Pending { pinned, .. } => pinned.reference(),
        }
    }
    fn saved(&self) -> Value {
        let binding = match self {
            Self::Final { binding, .. } | Self::Pending { binding, .. } => binding,
        };
        json!({"reference":self.reference(),"binding":binding})
    }
    fn unchanged(&self) -> bool {
        match self {
            Self::Final { blob, binding } => {
                blob.unchanged() && binding.verify_at(&blob.path, &blob.bytes).is_ok()
            }
            Self::Pending { pinned, .. } => pinned.unchanged(),
        }
    }
    fn seal(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        if !self.unchanged() {
            return Err(data::invalid("interrupted_snapshot_journal_changed"));
        }
        if let Self::Pending { pinned, .. } = self {
            pinned.publish(fence)?;
        }
        if !self.unchanged() {
            return Err(data::invalid("interrupted_snapshot_journal_changed"));
        }
        fence()
    }
}

enum Allocation {
    Directory(DirectoryBinding),
    File(PreparedFile, u64),
}
struct Node {
    relative: PathBuf,
    journal: Journal,
    allocation: Allocation,
}

pub(super) struct Original {
    description: preparation::record::Record,
    plan: Journal,
    nodes: Vec<Node>,
    declared: BTreeMap<PathBuf, Option<u64>>,
    original_root: DirectoryBinding,
    initial_reserved: bool,
    tree: Option<tree::Verified>,
    recovery_planned: bool,
}

fn command(active: &Active) -> io::Result<Vec<Vec<u8>>> {
    active.value["result_seed"]["command"]
        .as_array()
        .and_then(|values| {
            values
                .iter()
                .map(|value| value.as_str().map(|s| s.as_bytes().to_vec()))
                .collect()
        })
        .ok_or_else(|| data::invalid("interrupted_snapshot_command_invalid"))
}

impl Original {
    pub(super) fn load(
        active: &Active,
        resources: &Resources,
        saved: Option<&Value>,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        let owner = &active.owner_evidence_root;
        let plan = Journal::load(Fixed::new(owner, preparation::PLAN)?)?
            .ok_or_else(|| data::invalid("interrupted_snapshot_preparation_missing"))?;
        let description = preparation::record::Record::parse(&data::unique_json(plan.bytes())?)?;
        let writer = resources
            .development_writer
            .as_ref()
            .ok_or_else(|| data::invalid("interrupted_snapshot_signed_writer_missing"))?;
        let original_root = resources
            .development_snapshot
            .as_ref()
            .ok_or_else(|| data::invalid("interrupted_snapshot_signed_root_missing"))?;
        let copy_key = resources
            .development_copy_key
            .as_deref()
            .ok_or_else(|| data::invalid("interrupted_snapshot_signed_copy_key_missing"))?;
        // Publication files are reserved in their own child directory. The
        // preparation binds the enclosing owner directory at creation time;
        // compare that exact directory, not the reservation subdirectory.
        let current_owner = DirectoryBinding::observe(owner, true)?;
        let workspace = Path::new(
            active.value["owner_repo_root"]
                .as_str()
                .ok_or_else(|| data::invalid("interrupted_snapshot_workspace_missing"))?,
        );
        let artifact = devcycle::artifact_root(workspace, &command(active)?)?
            .ok_or_else(|| data::invalid("interrupted_snapshot_command_unselected"))?;
        writer.validate_active(active)?;
        writer.validate_scheduler_root(&description.active.path)?;
        if description.active.path.file_name() != Some(std::ffi::OsStr::new("active.json")) {
            return Err(data::invalid("interrupted_snapshot_active_path_invalid"));
        }
        let expected = preparation::record::Expected {
            workspace,
            artifact: &artifact,
            owner_root: owner,
            action: &active.action,
            epoch: active.epoch,
            nonce: &active.nonce,
            admission_generation: &active.generation,
            active_path: &description.active.path,
            active_digest: &active.digest,
            owner_pid: u32::try_from(active.pid)
                .map_err(|_| data::invalid("interrupted_snapshot_pid_invalid"))?,
            writer,
            root: original_root,
            owner: &current_owner,
            devices: crate::native_resources::DeviceRule::Signed,
            copy_key,
        };
        let validated = description.validate(&expected)?;
        let declared = validated.nodes;
        let mut verification_key = validated.next_verification_key;
        let sequence = description
            .directories
            .iter()
            .map(|entry| entry.relative.clone())
            .chain(description.files.iter().map(|entry| entry.relative.clone()))
            .chain(std::iter::once(PathBuf::from("cycle-manifest.json")))
            .collect::<Vec<_>>();
        let mut nodes = Vec::new();
        let mut ended = false;
        for (index, relative) in sequence.into_iter().enumerate() {
            fence()?;
            let Some(journal) =
                Journal::load(Fixed::new(owner, &preparation::node_name(&relative)?)?)?
            else {
                ended = true;
                continue;
            };
            if ended || plan.mask() != 4 {
                return Err(data::invalid(
                    "interrupted_snapshot_allocation_order_invalid",
                ));
            }
            let value = data::unique_json(journal.bytes())?;
            verification_key =
                preparation::authentication::verify(&value, &verification_key, index as u64 + 1)?;
            let maximum = declared[&relative];
            let kind = if maximum.is_some() {
                "file"
            } else {
                "directory"
            };
            let mut payload = value.clone();
            payload
                .as_object_mut()
                .ok_or_else(|| data::invalid("interrupted_snapshot_allocation_not_object"))?
                .remove("authentication");
            if payload
                != preparation::node_value(
                    &owner.join(preparation::PLAN),
                    &fsio::sha256_label(plan.bytes()),
                    &relative,
                    kind,
                    &value["binding"],
                    maximum.unwrap_or(0),
                )
            {
                return Err(data::invalid(
                    "interrupted_snapshot_allocation_contract_invalid",
                ));
            }
            let path = description.temporary.join(&relative);
            let allocation = match maximum {
                Some(maximum) => {
                    Allocation::File(PreparedFile::from_value(&value["binding"], &path)?, maximum)
                }
                None => {
                    let binding: DirectoryBinding =
                        serde_json::from_value(value["binding"].clone()).map_err(|_| {
                            data::invalid("interrupted_snapshot_directory_binding_invalid")
                        })?;
                    if binding.path != path || !binding.valid(true) {
                        return Err(data::invalid(
                            "interrupted_snapshot_directory_binding_invalid",
                        ));
                    }
                    Allocation::Directory(binding)
                }
            };
            ended = journal.mask() != 4;
            nodes.push(Node {
                relative,
                journal,
                allocation,
            });
        }
        let initial_reserved = match saved {
            Some(saved) => match saved["initial_position"].as_str() {
                Some("reserved") => true,
                Some("temporary") => false,
                _ => return Err(data::invalid("interrupted_snapshot_saved_position_invalid")),
            },
            None => fsio::lexists(&original_root.path),
        };
        let saved_tree: Option<tree::Binding> = match saved {
            Some(saved) if !initial_reserved => Some(
                serde_json::from_value(saved["original_tree"].clone())
                    .map_err(|_| data::invalid("interrupted_snapshot_saved_tree_invalid"))?,
            ),
            Some(saved) if !saved["original_tree"].is_null() => {
                return Err(data::invalid("interrupted_snapshot_unplanned_tree"));
            }
            _ => None,
        };
        let mut original = Self {
            description,
            plan,
            nodes,
            declared,
            original_root: original_root.clone(),
            initial_reserved,
            tree: None,
            recovery_planned: saved.is_some(),
        };
        original.check_namespace()?;
        let current = original.current_root()?;
        original.check_allocations(&current, fence)?;
        if !initial_reserved {
            original.tree = Some(match saved_tree {
                Some(binding) => binding.verified_at(&current, fence)?,
                None => tree::Binding::capture_verified(&current, fence)?,
            });
        }
        original.unchanged(fence)?;
        if saved.is_some_and(|value| *value != original.saved()) {
            return Err(data::invalid("interrupted_snapshot_saved_original_changed"));
        }
        Ok(original)
    }
    fn check_namespace(&self) -> io::Result<()> {
        let mut expected = BTreeSet::from([preparation::PLAN.to_string()]);
        for relative in self.declared.keys() {
            expected.insert(preparation::node_name(relative)?);
        }
        for (index, entry) in fs::read_dir(&self.description.owner.path)?.enumerate() {
            if index >= tree::MAX_NODES * 3 + 128 {
                return Err(data::invalid("interrupted_snapshot_owner_roster_limit"));
            }
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| data::invalid("interrupted_snapshot_owner_name_invalid"))?;
            let base = if let Some(value) = name.strip_prefix('.') {
                value
                    .strip_suffix(".stage")
                    .or_else(|| value.strip_suffix(".write"))
                    .unwrap_or(value)
            } else {
                &name
            };
            if base.starts_with("snapshot-preparation") && !expected.contains(base) {
                return Err(data::invalid(
                    "interrupted_snapshot_unknown_preparation_record",
                ));
            }
        }
        Ok(())
    }
    fn current_root(&self) -> io::Result<PathBuf> {
        if !self.description.owner.unchanged(true)
            || !self.description.cycles.unchanged(false)
            || fsio::lexists(&self.description.canonical)
        {
            return Err(data::invalid("interrupted_snapshot_namespace_changed"));
        }
        let paths = [
            &self.original_root.path,
            &self.description.temporary,
            &self.description.invalidated,
        ];
        let present = paths
            .into_iter()
            .filter(|path| fsio::lexists(path))
            .collect::<Vec<_>>();
        if present.len() != 1 {
            return Err(data::invalid("interrupted_snapshot_root_not_exclusive"));
        }
        let current = present[0];
        if self.initial_reserved {
            if current != &self.original_root.path || !self.nodes.is_empty() {
                return Err(data::invalid("interrupted_snapshot_reserved_root_changed"));
            }
            tree::verify_empty(&self.description.owner.path, &self.original_root)?;
        } else {
            if current == &self.original_root.path
                || self.plan.mask() != 4
                || (current == &self.description.invalidated && !self.recovery_planned)
            {
                return Err(data::invalid("interrupted_snapshot_unplanned_root_move"));
            }
            tree::verify_root_at(&self.original_root, current)?;
        }
        Ok(current.clone())
    }
    fn check_allocations(
        &self,
        current: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut parents = BTreeMap::new();
        let mut root = self.original_root.clone();
        root.path = self.description.temporary.clone();
        parents.insert(PathBuf::new(), root);
        for node in &self.nodes {
            if let Allocation::Directory(binding) = &node.allocation {
                parents.insert(node.relative.clone(), binding.clone());
            }
        }
        for (index, node) in self.nodes.iter().enumerate() {
            fence()?;
            if !node.journal.unchanged() {
                return Err(data::invalid(
                    "interrupted_snapshot_allocation_record_changed",
                ));
            }
            let path = current.join(&node.relative);
            match &node.allocation {
                Allocation::Directory(binding) => {
                    let mut relocated = binding.clone();
                    relocated.path = path.clone();
                    if !relocated.unchanged(true)
                        || (node.journal.mask() != 4 && fs::read_dir(&path)?.next().is_some())
                    {
                        return Err(data::invalid(
                            "interrupted_snapshot_original_directory_changed",
                        ));
                    }
                }
                Allocation::File(binding, maximum) => {
                    let mut parent = binding.directory.clone();
                    parent.path = path.parent().unwrap().into();
                    let identity = binding.identity_at(&path, &[1])?;
                    if parents.get(node.relative.parent().unwrap()) != Some(&binding.directory)
                        || !parent.unchanged(true)
                        || identity.size > *maximum
                        || (node.journal.mask() != 4 && identity.size != 0)
                        || (index + 1 < self.nodes.len()
                            && node.relative != Path::new("cycle-manifest.json")
                            && identity.size != *maximum)
                    {
                        return Err(data::invalid("interrupted_snapshot_original_file_changed"));
                    }
                }
            }
        }
        Ok(())
    }
    pub(super) fn saved(&self) -> Value {
        json!({"contract":"NativeInterruptedSnapshotPreparationV1","preparation":self.plan.saved(),
            "allocations":self.nodes.iter().map(|node| node.journal.saved()).collect::<Vec<_>>(),
            "initial_position":if self.initial_reserved {"reserved"} else {"temporary"},"original_tree":self.tree.as_ref().map(tree::Verified::binding)})
    }
    pub(super) fn unchanged(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        self.check_namespace()?;
        if !self.plan.unchanged() {
            return Err(data::invalid("interrupted_snapshot_preparation_changed"));
        }
        let root = self.current_root()?;
        self.check_allocations(&root, fence)?;
        if let Some(tree) = &self.tree {
            let files = self
                .nodes
                .iter()
                .filter_map(|node| {
                    matches!(node.allocation, Allocation::File(..)).then_some(node.relative.clone())
                })
                .collect();
            let directories = self
                .nodes
                .iter()
                .filter_map(|node| {
                    matches!(node.allocation, Allocation::Directory(..))
                        .then_some(node.relative.clone())
                })
                .chain(std::iter::once(PathBuf::new()))
                .collect();
            tree.binding().require_roster(&files, &directories)?;
            tree.recheck_at(&root, fence)?;
        }
        fence()
    }
    pub(super) fn final_directory(&self) -> &Path {
        if self.initial_reserved {
            &self.original_root.path
        } else {
            &self.description.invalidated
        }
    }
    pub(super) fn completed(&self) -> io::Result<()> {
        if self.current_root()? != self.final_directory() {
            return Err(data::invalid(
                "interrupted_snapshot_preservation_incomplete",
            ));
        }
        Ok(())
    }
    pub(super) fn seal_records(
        &self,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.plan.seal(fence)?;
        for node in &self.nodes {
            if node.journal.mask() != 4 {
                node.journal.seal(fence)?;
            }
        }
        Ok(())
    }
    pub(super) fn invalidate(
        &self,
        read_fence: &mut impl FnMut() -> io::Result<()>,
        effect_fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.recovery_planned {
            return Err(data::invalid(
                "interrupted_snapshot_preservation_not_planned",
            ));
        }
        self.unchanged(read_fence)?;
        let current = self.current_root()?;
        if current != self.final_directory() {
            self.tree
                .as_ref()
                .ok_or_else(|| data::invalid("interrupted_snapshot_tree_missing"))?
                .binding()
                .move_to_guarded(&current, self.final_directory(), read_fence, effect_fence)?;
        }
        self.completed()?;
        self.unchanged(read_fence)
    }
    pub(super) fn components(&self) -> Vec<Vec<u8>> {
        std::iter::once(self.plan.bytes().to_vec())
            .chain(self.nodes.iter().map(|node| node.journal.bytes().to_vec()))
            .collect()
    }
    pub(super) fn candidate(&self, active: &Active) -> io::Result<Blob> {
        let path = &self.description.candidate.path;
        let receipts = active
            .owner_evidence_root
            .ancestors()
            .nth(3)
            .ok_or_else(|| data::invalid("interrupted_snapshot_receipt_root_missing"))?
            .join("receipts");
        let action = active
            .action
            .get(..16)
            .ok_or_else(|| data::invalid("interrupted_snapshot_action_invalid"))?;
        let nonce = active
            .nonce
            .get(..16)
            .ok_or_else(|| data::invalid("interrupted_snapshot_nonce_invalid"))?;
        let prefix = format!(
            "BuildFlightBrokerV1-{action}-{}-{}-{nonce}-",
            active.pid, active.epoch
        );
        let valid_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix(&prefix))
            .and_then(|s| s.strip_suffix(".json"))
            .is_some_and(|token| {
                token.len() == 32
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        if path.parent() != Some(receipts.as_path()) || !valid_name {
            return Err(data::invalid(
                "interrupted_snapshot_candidate_namespace_invalid",
            ));
        }
        let source = self
            .description
            .files
            .iter()
            .find(|entry| entry.relative == Path::new("provisional-broker-result.json"))
            .ok_or_else(|| data::invalid("interrupted_snapshot_candidate_description_missing"))?;
        let blob = Blob::read(path, 1 << 20, Some(0o600))?;
        if blob.digest != self.description.candidate.digest
            || blob.identity != source.source_identity
            || !blob.unchanged()
        {
            return Err(data::invalid(
                "interrupted_snapshot_original_candidate_changed",
            ));
        }
        Ok(blob)
    }
}
