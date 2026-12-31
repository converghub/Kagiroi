//! Durable allocation records for the original, not-yet-published snapshot.
//! Bytes may be incomplete; the allocation record binds the inode before the
//! copy writes to it. Recovery must never infer that inode from a filename.
use super::{Context, CopyPlan, MAX_FILE, data, fsio, relative};
use crate::{
    devcycle::writer::Claim,
    native_recovery::publication::Fixed,
    native_resources::{DirectoryBinding, PreparedFile},
};
use data::Blob;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(crate) const PLAN: &str = "snapshot-preparation.json";
const NODE_PREFIX: &str = "snapshot-preparation-node-";
pub(crate) mod authentication;
mod intent;
pub(crate) use intent::authenticate_intent;
pub(crate) mod record;

pub(crate) fn present(owner: &Path) -> io::Result<bool> {
    if Fixed::new(owner, PLAN)?.topology()?.0 != 0 {
        return Ok(true);
    }
    // A missing plan is not evidence that allocation never started. Reject
    // orphan journal names even when the signed empty root is back in place.
    for (index, entry) in fs::read_dir(owner)?.enumerate() {
        if index >= super::tree::MAX_NODES * 3 + 128 {
            return Err(data::invalid("snapshot_preparation_owner_roster_limit"));
        }
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| data::invalid("snapshot_preparation_owner_name_invalid"))?;
        if name
            .strip_prefix('.')
            .unwrap_or(&name)
            .starts_with("snapshot-preparation")
        {
            return Err(data::invalid(
                "snapshot_preparation_orphan_record_without_plan",
            ));
        }
    }
    Ok(false)
}

pub(crate) fn checked_relative(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || path.to_str().is_none()
        || path.components().count() > super::tree::MAX_DEPTH
        || path
            .components()
            .any(|p| !matches!(p, std::path::Component::Normal(_)))
    {
        return Err(data::invalid("snapshot_preparation_relative_path_invalid"));
    }
    Ok(())
}

/// A bounded, disjoint class for directory accounting only. The shape
/// of the name is never evidence of authenticity or successful publication.
pub fn is_preparation_node_name(name: &str) -> bool {
    name.strip_prefix(NODE_PREFIX)
        .and_then(|tail| tail.strip_suffix(".json"))
        .is_some_and(|id| {
            id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

pub(crate) fn node_name(path: &Path) -> io::Result<String> {
    checked_relative(path)?;
    Ok(format!(
        "{NODE_PREFIX}{}.json",
        fsio::sha256_hex(path.to_str().unwrap().as_bytes())
    ))
}

pub(crate) fn node_value(
    plan_path: &Path,
    plan_digest: &str,
    relative: &Path,
    kind: &str,
    binding: &Value,
    maximum: u64,
) -> Value {
    json!({"schema":"kagiroi.build_broker.snapshot_preparation_node.v1",
        "contract":"NativeSnapshotAllocationV1","preparation":{"path":plan_path,"digest":plan_digest},
        "relative":relative,"kind":kind,"binding":binding,"maximum_bytes":maximum,
        "contents":"mutable_until_snapshot_intent","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

pub(crate) struct Preparation {
    pub blob: Blob,
    /// The plan held open: every node effect compares its full bytes again
    /// without re-resolving the path or re-hashing (`HeldBlob`).
    held: data::HeldBlob,
    owner: DirectoryBinding,
    root: DirectoryBinding,
    temporary: PathBuf,
    nodes: BTreeMap<PathBuf, Option<u64>>,
}
impl Preparation {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create(
        context: &Context,
        generation: &str,
        cycle_id: &str,
        candidate: &Blob,
        active: &Blob,
        writer: &Claim,
        root: &DirectoryBinding,
        copy: &CopyPlan,
        signer: &authentication::CopySigner,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        // The producer additionally creates the root and manifest. The reader
        // inventories those actual nodes, so it must not reserve them twice.
        copy.check_complete_capacity()?;
        super::tree::verify_empty(&context.owner_root, root)?;
        let owner = DirectoryBinding::observe(&context.owner_root, true)?;
        let cycles = DirectoryBinding::observe(&super::cycles_root(&context.artifact), false)?;
        let temporary = cycles
            .path
            .join(format!(".{cycle_id}.{}.tmp", std::process::id()));
        let files = copy.files.iter().map(|(path, image)| {
            json!({"relative":path,"source":image.source,"source_identity":image.identity})
        }).collect::<Vec<_>>();
        let directories = copy.directories.iter().map(|(path, (directory, identity))| {
            json!({"relative":path,"source":directory.path,"source_identity":identity})
        }).collect::<Vec<_>>();
        let mut nodes = BTreeMap::new();
        for path in copy.directories.keys() {
            nodes.insert(path.clone(), None);
        }
        for (path, image) in &copy.files {
            if nodes
                .insert(path.clone(), Some(image.identity.size))
                .is_some()
            {
                return Err(data::invalid("snapshot_preparation_node_collision"));
            }
        }
        if nodes
            .insert(
                "cycle-manifest.json".into(),
                Some(fsio::MAX_RECEIPT_BYTES as u64),
            )
            .is_some()
        {
            return Err(data::invalid("snapshot_preparation_manifest_collision"));
        }
        for path in copy.files.keys().chain(copy.directories.keys()) {
            checked_relative(path)?;
            if Fixed::new(&context.owner_root, &node_name(path)?)?
                .topology()?
                .0
                != 0
            {
                return Err(data::invalid(
                    "snapshot_preparation_allocation_already_exists",
                ));
            }
        }
        if Fixed::new(
            &context.owner_root,
            &node_name(Path::new("cycle-manifest.json"))?,
        )?
        .topology()?
        .0 != 0
        {
            return Err(data::invalid(
                "snapshot_preparation_manifest_allocation_exists",
            ));
        }
        let mut value = json!({
            "schema":"kagiroi.build_broker.snapshot_preparation.v1",
            "contract":"NativeSnapshotPreparationV1","state":"original_copy_planned",
            "active":{"path":active.path,"digest":active.digest},
            "action_id":context.action,"lease_epoch":context.epoch,"owner_nonce":context.nonce,
            "owner_pid":std::process::id(),"source_generation":generation,
            "admission_generation":context.admission_generation,"cycle_id":cycle_id,
            "workspace":context.workspace,"artifact_root":context.artifact,"owner":owner,
            "original_root":root,"original_writer":writer,"cycles":cycles,
            "temporary":temporary,"canonical":cycles.path.join(cycle_id),
            "invalidated":cycles.path.join(format!(".invalidated-publication-{}-{}-{}",context.action,context.epoch,context.nonce)),
            "candidate":{"path":candidate.path,"digest":candidate.digest},
            "files":files,"directories":directories,"manifest":"cycle-manifest.json",
            "limits":{"max_file_bytes":MAX_FILE,"max_total_bytes":copy.limit,
                "max_nodes":copy.node_limit,"max_depth":super::tree::MAX_DEPTH},
            "planned_total_bytes":copy.total,"copy_contents":"mutable_until_snapshot_intent",
            "effect_class":"local_snapshot_preparation","role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        });
        signer.sign(&mut value)?;
        let bytes = data::encode(&value);
        let description = record::Record::parse(&value)?;
        let expected = record::Expected {
            workspace: &context.workspace,
            artifact: &context.artifact,
            owner_root: &context.owner_root,
            action: &context.action,
            epoch: context.epoch,
            nonce: &context.nonce,
            admission_generation: &context.admission_generation,
            active_path: &active.path,
            active_digest: &active.digest,
            owner_pid: std::process::id(),
            writer,
            root,
            owner: &owner,
            devices: crate::native_resources::DeviceRule::Signed,
            copy_key: signer.verification_key(),
        };
        if description.validate(&expected)?.nodes != nodes {
            return Err(data::invalid(
                "snapshot_preparation_producer_roster_changed",
            ));
        }
        if bytes.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(data::invalid("snapshot_preparation_record_size_limit"));
        }
        let slot = Fixed::new(&context.owner_root, PLAN)?;
        if slot.topology()?.0 != 0 {
            return Err(data::invalid("snapshot_preparation_already_started"));
        }
        let blob = slot.publish(&bytes, fence)?;
        let result = Self {
            held: blob.hold()?,
            blob,
            owner,
            root: root.clone(),
            temporary,
            nodes,
        };
        result.check(false)?;
        fence()?;
        Ok(result)
    }
    pub fn check(&self, moved: bool) -> io::Result<()> {
        if !self.held.unchanged() || !self.owner.unchanged(true) {
            return Err(data::invalid("snapshot_preparation_record_changed"));
        }
        if moved {
            super::tree::verify_root_at(&self.root, &self.temporary)?;
            if fsio::lexists(&self.root.path) {
                return Err(data::invalid(
                    "snapshot_preparation_original_root_reappeared",
                ));
            }
        } else {
            super::tree::verify_empty(&self.owner.path, &self.root)?;
        }
        Ok(())
    }
    fn publish_node(
        &self,
        path: &Path,
        kind: &str,
        binding: Value,
        maximum: u64,
        signer: &authentication::CopySigner,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Blob> {
        let name = node_name(path)?;
        let mut value = node_value(
            &self.blob.path,
            &self.blob.digest,
            path,
            kind,
            &binding,
            maximum,
        );
        signer.sign(&mut value)?;
        Fixed::new(&self.owner.path, &name)?.publish(&data::encode(&value), &mut || {
            fence()?;
            self.check(true)
        })
    }
    pub fn create_directory(
        &self,
        path: &Path,
        signer: &authentication::CopySigner,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Blob> {
        checked_relative(path)?;
        fence()?;
        self.check(true)?;
        if self.nodes.get(path) != Some(&None)
            || Fixed::new(&self.owner.path, &node_name(path)?)?
                .topology()?
                .0
                != 0
        {
            return Err(data::invalid("snapshot_preparation_directory_not_planned"));
        }
        let destination = self.temporary.join(path);
        relative(&self.temporary, &destination)?;
        fs::DirBuilder::new().mode(0o700).create(&destination)?;
        fsio::fsync_dir(destination.parent().unwrap())?;
        let binding = DirectoryBinding::observe(&destination, true)?;
        let record = self.publish_node(path, "directory", json!(binding), 0, signer, fence)?;
        fence()?;
        if !binding.unchanged(true) || !record.unchanged() {
            return Err(data::invalid("snapshot_preparation_directory_changed"));
        }
        Ok(record)
    }
    pub(super) fn create_file(
        &self,
        path: &Path,
        signer: &authentication::CopySigner,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        checked_relative(path)?;
        fence()?;
        self.check(true)?;
        let maximum = self
            .nodes
            .get(path)
            .copied()
            .flatten()
            .ok_or_else(|| data::invalid("snapshot_preparation_file_not_planned"))?;
        if Fixed::new(&self.owner.path, &node_name(path)?)?
            .topology()?
            .0
            != 0
        {
            return Err(data::invalid("snapshot_preparation_file_already_allocated"));
        }
        let destination = self.temporary.join(path);
        let file = OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&destination)?;
        crate::fsio::sync_file(&file)?;
        fsio::fsync_dir(destination.parent().unwrap())?;
        let binding = PreparedFile::observe(&destination, &file)?;
        let record = self.publish_node(path, "file", json!(binding), maximum, signer, fence)?;
        let output = Output {
            file,
            binding,
            record,
            maximum,
        };
        output.check()?;
        fence()?;
        Ok(output)
    }
    pub(super) fn check_complete_allocations(&self, records: &[Blob]) -> io::Result<()> {
        self.check(true)?;
        let mut seen = BTreeSet::new();
        for record in records {
            let value = record.json()?;
            let path = PathBuf::from(
                value["relative"]
                    .as_str()
                    .ok_or_else(|| data::invalid("snapshot_preparation_node_path_missing"))?,
            );
            let kind = self
                .nodes
                .get(&path)
                .ok_or_else(|| data::invalid("snapshot_preparation_unplanned_node"))?;
            if !seen.insert(path.clone())
                || !record.unchanged()
                || record.path != self.owner.path.join(node_name(&path)?)
                || value["preparation"] != json!({"path":self.blob.path,"digest":self.blob.digest})
            {
                return Err(data::invalid("snapshot_preparation_node_record_changed"));
            }
            let destination = self.temporary.join(&path);
            match kind {
                None => {
                    let binding: DirectoryBinding =
                        serde_json::from_value(value["binding"].clone()).map_err(|_| {
                            data::invalid("snapshot_preparation_directory_record_invalid")
                        })?;
                    if value["kind"] != "directory"
                        || value["maximum_bytes"] != 0
                        || binding.path != destination
                        || !binding.valid(true)
                        || !binding.unchanged(true)
                    {
                        return Err(data::invalid(
                            "snapshot_preparation_original_directory_changed",
                        ));
                    }
                }
                Some(maximum) => {
                    let binding = PreparedFile::from_value(&value["binding"], &destination)?;
                    let current = binding.identity_at(&destination, &[1])?;
                    if value["kind"] != "file"
                        || value["maximum_bytes"] != *maximum
                        || current.size > *maximum
                        || !binding.directory.unchanged(true)
                        || (path != Path::new("cycle-manifest.json") && current.size != *maximum)
                    {
                        return Err(data::invalid("snapshot_preparation_original_file_changed"));
                    }
                }
            }
        }
        if seen != self.nodes.keys().cloned().collect() {
            return Err(data::invalid(
                "snapshot_preparation_allocation_roster_incomplete",
            ));
        }
        self.check(true)
    }
}

pub(super) struct Output {
    pub file: File,
    binding: PreparedFile,
    pub(super) record: Blob,
    maximum: u64,
}
impl Output {
    pub fn check(&self) -> io::Result<()> {
        let identity = self.binding.identity_at(&self.binding.path, &[1])?;
        if identity != data::Identity::from(&self.file.metadata()?)
            || identity.size > self.maximum
            || !self.binding.directory.unchanged(true)
            || !self.record.unchanged()
        {
            return Err(data::invalid("snapshot_preparation_allocated_file_changed"));
        }
        Ok(())
    }
}
