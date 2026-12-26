//! The original tree is bound before any rename. A matching manifest alone
//! cannot authorize moving a replacement inode or an unlisted empty directory.
pub(crate) use super::{MAX_DEPTH, MULTI_LIVE_NODES as MAX_NODES};
use super::{MAX_FILE, MULTI_LIVE_BYTES, data, fsio, hash, rename_exclusive};
use crate::native_resources::{
    DeviceRule, DirectoryBinding, IdentityMismatch, ObjectIdentity, difference,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const CONTRACT: &str = "NativeSnapshotTreeV1";
#[derive(Clone, Copy)]
enum FencePhase {
    Read,
    Effect,
}
pub(crate) const RESERVATION: &str = "native-development-snapshot";

pub(crate) fn validate_reservation(owner: &Path, root: &DirectoryBinding) -> io::Result<()> {
    if !root.valid(true) || root.path != owner.join(RESERVATION) {
        return Err(data::invalid("snapshot_tree_reservation_binding_invalid"));
    }
    Ok(())
}
pub(crate) fn verify_empty(owner: &Path, root: &DirectoryBinding) -> io::Result<()> {
    validate_reservation(owner, root)?;
    if !root.unchanged(true) || fs::read_dir(&root.path)?.next().is_some() || !root.unchanged(true)
    {
        return Err(data::invalid(
            "snapshot_tree_reservation_not_empty_original",
        ));
    }
    Ok(())
}
pub(crate) fn reserve(owner: &Path) -> io::Result<DirectoryBinding> {
    let parent = data::Directory::private(owner)?;
    let path = owner.join(RESERVATION);
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    fsio::fsync_dir(owner)?;
    let root = DirectoryBinding::observe(&path, true)?;
    verify_empty(owner, &root)?;
    if !parent.unchanged() {
        return Err(data::invalid(
            "snapshot_tree_owner_changed_during_reservation",
        ));
    }
    Ok(root)
}
/// The signed root, moved to `current`, is still the same directory with every
/// signed field (the device number included).
pub(crate) fn verify_root_at(root: &DirectoryBinding, current: &Path) -> io::Result<()> {
    verify_root_under(root, current, DeviceRule::Signed)
}
/// `verify_root_at` with the device rule of the caller: only a bundle that an
/// earlier flight published uses `DeviceRule::Workspace`.
pub(crate) fn verify_root_under(
    root: &DirectoryBinding,
    current: &Path,
    devices: DeviceRule,
) -> io::Result<()> {
    const REASON: &str = "snapshot_tree_signed_root_changed";
    let mut relocated = root.clone();
    relocated.path = current.into();
    let expected = devices.directory(&relocated);
    match DirectoryBinding::observe(current, true) {
        Ok(observed) if root.valid(true) && observed == expected => Ok(()),
        Ok(observed) => {
            let mut differences = relocated.differences(&observed, devices);
            if !root.valid(true) {
                differences.insert(
                    0,
                    json!({"field":"signed_binding","signed":"invalid","observed":null}),
                );
            }
            Err(IdentityMismatch::error(
                REASON,
                current,
                devices,
                differences,
            ))
        }
        Err(error) => Err(IdentityMismatch::unobserved(
            REASON, current, devices, &error,
        )),
    }
}
pub(super) fn move_empty(
    owner: &Path,
    root: &DirectoryBinding,
    to: &Path,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let source_parent = data::Directory::private(owner)?;
    let parent = data::Directory::protected(
        to.parent()
            .ok_or_else(|| data::invalid("snapshot_tree_parent_missing"))?,
    )?;
    fence()?;
    verify_empty(owner, root)?;
    if !source_parent.unchanged() || !parent.unchanged() || fsio::lexists(to) {
        return Err(data::invalid(
            "snapshot_tree_reservation_move_frontier_invalid",
        ));
    }
    rename_exclusive(&root.path, to)?;
    fsio::fsync_dir(owner)?;
    fsio::fsync_dir(&parent.path)?;
    fence()?;
    verify_root_at(root, to)?;
    if !source_parent.unchanged() || !parent.unchanged() || fs::read_dir(to)?.next().is_some() {
        return Err(data::invalid("snapshot_tree_reservation_move_changed"));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum Node {
    Directory {
        identity: ObjectIdentity,
        created_unix_ns: u64,
    },
    File {
        identity: ObjectIdentity,
        created_unix_ns: u64,
        byte_len: u64,
        digest: String,
        mtime: (i64, i64),
        ctime: (i64, i64),
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    contract: String,
    parent: DirectoryBinding,
    // The empty relative path denotes the root directory, not its parent.
    nodes: BTreeMap<PathBuf, Node>,
    total_bytes: u64,
}

/// Created only by a complete payload read. Never deserialized: every reader
/// must verify the current bytes before using identity-only effect fences.
pub(crate) struct Verified {
    binding: Binding,
}
enum Contents<'a> {
    Hash,
    Recheck(&'a Binding),
    /// Hash every byte against the binding, keep the bytes that were read and
    /// the descriptor of every node (opened `O_NOFOLLOW | O_CLOEXEC`).
    Retain(BTreeMap<PathBuf, Vec<u8>>, BTreeMap<PathBuf, File>),
    /// Record each file's path and identity; `verify_concurrent_at` hashes
    /// them after the walk, one file per worker, and walks the tree again.
    Deferred(Vec<(PathBuf, PathBuf, data::Identity)>),
}

/// Upper bound of one retained tree: the largest live payload limit plus the
/// independently bounded manifest. Checked before any byte is retained.
pub(crate) const WITNESS_MAX_BYTES: u64 = MULTI_LIVE_BYTES + fsio::MAX_RECEIPT_BYTES as u64;

/// How much of a verified tree an effect fence compares.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Grade {
    /// Exclusive slot, complete roster and every node identity (no payload).
    /// Only an intermediate check inside one validation may use this grade.
    Identity,
    /// Additionally every current byte against the retained verified bytes.
    Content,
}

/// The bytes of every file of one original tree, read completely once in this
/// process while each SHA-256 was checked against the signed binding
/// (`NativeSnapshotTreeWitnessV1`). It is never cloned, serialized or
/// deserialized, and only `Binding::witness_at` creates it. Later effect fences
/// re-read every current byte and compare it with these bytes instead of
/// hashing again: equal bytes have the verified digest, so the content check
/// is unchanged while its cost becomes a read and a memcmp.
pub(crate) struct Witness {
    binding: Binding,
    /// Every file's verified bytes, in roster order.
    files: Vec<HeldFile>,
    /// Every node's descriptor from the complete read, in roster order;
    /// dropped with the witness. Later checks resolve names from the held
    /// parents.
    handles: Vec<File>,
    layout: held::Layout,
}
struct HeldFile {
    relative: PathBuf,
    handle: usize,
    bytes: Vec<u8>,
}
impl Witness {
    pub(crate) fn binding(&self) -> &Binding {
        &self.binding
    }
    /// `Grade::Content` reads and compares every byte; `Grade::Identity`
    /// rechecks the roster and identities of this verified read only.
    pub(crate) fn check_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
        grade: Grade,
    ) -> io::Result<()> {
        self.held_pass(
            root,
            fence,
            match grade {
                Grade::Identity => held::Pass::Identity,
                Grade::Content => held::Pass::Compare,
            },
        )
    }
    /// The same exclusive three-slot frontier as `Binding::locate`.
    pub(crate) fn locate(
        &self,
        slots: &[&Path; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
        grade: Grade,
    ) -> io::Result<PathBuf> {
        fence()?;
        let present = exclusive_slot(&self.binding.parent, slots)?;
        self.check_at(&present, fence, grade)?;
        still_exclusive(slots)?;
        Ok(present)
    }
    /// Hex SHA-256 and length of one verified file for manifest validation.
    /// The current object must still be the verified inode; its bytes are
    /// compared by the caller's `Grade::Content` check before any effect.
    pub(crate) fn verified_file(
        &self,
        relative: &Path,
        current: &data::Identity,
    ) -> io::Result<(String, u64)> {
        match self.binding.nodes.get(relative) {
            Some(Node::File {
                identity,
                byte_len,
                digest,
                mtime,
                ctime,
                ..
            }) if self
                .files
                .binary_search_by(|file| file.relative.as_path().cmp(relative))
                .ok()
                .map(|found| self.files[found].bytes.len() as u64)
                == Some(*byte_len)
                && identity.device == current.device
                && identity.inode == current.inode
                && identity.uid == current.uid
                && identity.mode == current.mode & 0o7777
                && *byte_len == current.size
                && *mtime == current.mtime
                && *ctime == current.ctime =>
            {
                let hex = digest
                    .strip_prefix("sha256:")
                    .ok_or_else(|| data::invalid("snapshot_tree_witness_digest_invalid"))?;
                Ok((hex.to_owned(), *byte_len))
            }
            _ => Err(data::invalid("snapshot_tree_witness_file_mismatch")),
        }
    }
}

mod held;
pub(crate) use held::{for_each_parallel, require_descriptor_budget};

fn exclusive_slot(parent: &DirectoryBinding, slots: &[&Path; 3]) -> io::Result<PathBuf> {
    if slots
        .iter()
        .any(|p| p.parent() != Some(parent.path.as_path()))
        || slots[0] == slots[1]
        || slots[0] == slots[2]
        || slots[1] == slots[2]
    {
        return Err(data::invalid("snapshot_tree_slot_set_invalid"));
    }
    let present: Vec<_> = slots.iter().filter(|p| fsio::lexists(p)).collect();
    if present.len() != 1 {
        return Err(data::invalid("snapshot_tree_frontier_not_exclusive"));
    }
    Ok(present[0].to_path_buf())
}
fn still_exclusive(slots: &[&Path; 3]) -> io::Result<()> {
    if slots.iter().filter(|p| fsio::lexists(p)).count() != 1 {
        return Err(data::invalid("snapshot_tree_frontier_changed"));
    }
    Ok(())
}

/// Workers for witness hashing and comparison; scoped and joined before return.
fn workers(units: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4)
        .min(units.max(1))
}

/// SHA-256 of every recorded file read from its path: the opened object must
/// be the walked identity before and after the read, at its exact length.
fn sha256_paths(
    pending: &[(PathBuf, PathBuf, data::Identity)],
) -> io::Result<Vec<(PathBuf, String)>> {
    let hash = |path: &Path, expected: &data::Identity| -> io::Result<String> {
        let mut file = open(path, false)?;
        if data::Identity::from(&file.metadata()?) != *expected {
            return Err(data::invalid("snapshot_tree_node_rebound_before_open"));
        }
        let mut digest = hash::Hasher::new()?;
        let mut observed = 0u64;
        let mut buffer = vec![0; 1 << 20];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            observed = observed
                .checked_add(n as u64)
                .filter(|n| *n <= expected.size)
                .ok_or_else(|| data::invalid("snapshot_tree_file_grew"))?;
            digest.update(&buffer[..n])?;
        }
        if observed != expected.size
            || data::Identity::from(&file.metadata()?) != *expected
            || !expected.unchanged(path)
        {
            return Err(data::invalid("snapshot_tree_changed_during_read"));
        }
        Ok(format!("sha256:{}", hex::encode(digest.finalize()?)))
    };
    let mut groups: Vec<Vec<&(PathBuf, PathBuf, data::Identity)>> =
        vec![Vec::new(); workers(pending.len())];
    let mut loads = vec![0u64; groups.len()];
    let mut items: Vec<_> = pending.iter().collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.2.size));
    for item in items {
        let lightest = (0..loads.len()).min_by_key(|i| loads[*i]).unwrap();
        loads[lightest] += item.2.size;
        groups[lightest].push(item);
    }
    std::thread::scope(|scope| {
        let handles = groups
            .into_iter()
            .map(|group| {
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    group
                        .into_iter()
                        .map(|(relative, path, identity)| {
                            Ok((relative.clone(), hash(path, identity)?))
                        })
                        .collect::<io::Result<Vec<_>>>()
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut digests = Vec::new();
        for handle in handles {
            digests.extend(
                handle
                    .join()
                    .map_err(|_| data::invalid("snapshot_tree_witness_worker_failed"))??,
            );
        }
        Ok(digests)
    })
}

/// SHA-256 of every retained file, files spread over at most four workers.
fn sha256_files(bytes: &BTreeMap<PathBuf, Vec<u8>>) -> io::Result<Vec<(PathBuf, String)>> {
    let mut groups: Vec<Vec<(&PathBuf, &Vec<u8>)>> = vec![Vec::new(); workers(bytes.len())];
    let mut loads = vec![0usize; groups.len()];
    let mut items: Vec<_> = bytes.iter().collect();
    items.sort_by_key(|(_, b)| std::cmp::Reverse(b.len()));
    for item in items {
        let lightest = (0..loads.len()).min_by_key(|i| loads[*i]).unwrap();
        loads[lightest] += item.1.len();
        groups[lightest].push(item);
    }
    std::thread::scope(|scope| {
        let handles = groups
            .into_iter()
            .map(|group| {
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    group
                        .into_iter()
                        .map(|(path, b)| {
                            Ok((
                                path.clone(),
                                format!("sha256:{}", hex::encode(hash::digest(b)?)),
                            ))
                        })
                        .collect::<io::Result<Vec<_>>>()
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut digests = Vec::new();
        for handle in handles {
            digests.extend(
                handle
                    .join()
                    .map_err(|_| data::invalid("snapshot_tree_witness_worker_failed"))??,
            );
        }
        Ok(digests)
    })
}

/// Read every current byte of one open file at its offsets and compare it
/// with the verified bytes; large files are split over at most four workers.
/// A short read or one extra byte past the verified length is a change.
fn compare_file(file: &File, kept: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    const SPLIT: usize = 16 << 20;
    let compare = |start: usize, end: usize| -> io::Result<()> {
        let mut buffer = vec![0; (end - start).min(1 << 20)];
        let mut offset = start;
        while offset < end {
            let want = (end - offset).min(buffer.len());
            let n = file.read_at(&mut buffer[..want], offset as u64)?;
            if n == 0 || buffer[..n] != kept[offset..offset + n] {
                return Err(data::invalid("snapshot_tree_witness_bytes_changed"));
            }
            offset += n;
        }
        Ok(())
    };
    let count = workers(kept.len().div_ceil(SPLIT));
    if count <= 1 {
        compare(0, kept.len())?;
    } else {
        std::thread::scope(|scope| {
            let handles = (0..count)
                .map(|i| {
                    let (start, end) = (kept.len() * i / count, kept.len() * (i + 1) / count);
                    std::thread::Builder::new().spawn_scoped(scope, move || compare(start, end))
                })
                .collect::<io::Result<Vec<_>>>()?;
            for handle in handles {
                handle
                    .join()
                    .map_err(|_| data::invalid("snapshot_tree_witness_worker_failed"))??;
            }
            Ok::<_, io::Error>(())
        })?;
    }
    if file.read_at(&mut [0u8; 1], kept.len() as u64)? != 0 {
        return Err(data::invalid("snapshot_tree_file_grew"));
    }
    Ok(())
}
impl Verified {
    pub(crate) fn binding(&self) -> &Binding {
        &self.binding
    }
    pub(crate) fn recheck_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if root.parent() != Some(self.binding.parent.path.as_path())
            || Binding::capture_with(root, fence, &mut Contents::Recheck(&self.binding))?
                != self.binding
        {
            return Err(data::invalid("snapshot_tree_verified_identity_changed"));
        }
        Ok(())
    }
}

fn kind(node: &Node) -> &'static str {
    match node {
        Node::Directory { .. } => "directory",
        Node::File { .. } => "file",
    }
}
fn identity(m: &fs::Metadata) -> ObjectIdentity {
    ObjectIdentity {
        device: m.dev(),
        inode: m.ino(),
        uid: m.uid(),
        mode: m.mode() & 0o7777,
    }
}
fn birth(m: &fs::Metadata) -> io::Result<u64> {
    let time = m
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| data::invalid("snapshot_tree_creation_time_invalid"))?;
    u64::try_from(time.as_nanos())
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| data::invalid("snapshot_tree_creation_time_invalid"))
}
fn open(path: &Path, directory: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(
            libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC
                | if directory { libc::O_DIRECTORY } else { 0 },
        )
        .open(path)
}

impl Binding {
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }
    pub(super) fn require_file(&self, path: &Path, digest: &str, length: u64) -> io::Result<()> {
        if !matches!(self.nodes.get(path), Some(Node::File { byte_len, digest: actual, .. })
            if *byte_len == length && actual == digest)
        {
            return Err(data::invalid("snapshot_tree_manifest_file_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn require_roster(
        &self,
        files: &BTreeSet<PathBuf>,
        directories: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let actual_files: BTreeSet<_> = self
            .nodes
            .iter()
            .filter_map(|(p, n)| matches!(n, Node::File { .. }).then_some(p.clone()))
            .collect();
        let actual_directories: BTreeSet<_> = self
            .nodes
            .iter()
            .filter_map(|(p, n)| matches!(n, Node::Directory { .. }).then_some(p.clone()))
            .collect();
        if actual_files != *files || actual_directories != *directories {
            return Err(data::invalid("snapshot_tree_original_roster_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn capture(
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::capture_with(root, fence, &mut Contents::Hash)
    }
    /// The only constructor of a `Witness`: the declared size is bounded
    /// before the read, and every byte read is hashed against this binding.
    pub(crate) fn witness_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Witness> {
        if self.contract != CONTRACT
            || self.nodes.len() > MAX_NODES
            || self.total_bytes > WITNESS_MAX_BYTES
        {
            return Err(data::invalid("snapshot_tree_witness_size_limit_exceeded"));
        }
        if root.parent() != Some(self.parent.path.as_path()) {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        // One descriptor per node is held for the phase; refuse before opening.
        require_descriptor_budget(self.nodes.len() + 16)?;
        let mut contents = Contents::Retain(BTreeMap::new(), BTreeMap::new());
        let mut captured = Self::capture_with(root, fence, &mut contents)?;
        let Contents::Retain(bytes, handles) = contents else {
            unreachable!("retained read")
        };
        // Hash exactly the bytes that were read, one file per worker.
        fence()?;
        for (relative, digest) in sha256_files(&bytes)? {
            match captured.nodes.get_mut(&relative) {
                Some(Node::File { digest: slot, .. }) => *slot = digest,
                _ => return Err(data::invalid("snapshot_tree_witness_node_not_file")),
            }
        }
        fence()?;
        if captured != *self {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        if handles.len() != self.nodes.len() || !handles.keys().eq(self.nodes.keys()) {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        let index = held::indices(self);
        let files = bytes
            .into_iter()
            .map(|(relative, bytes)| {
                let handle = *index
                    .get(relative.as_path())
                    .ok_or_else(|| data::invalid("snapshot_tree_witness_node_not_file"))?;
                Ok(HeldFile {
                    relative,
                    handle,
                    bytes,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Witness {
            layout: held::layout(self)?,
            binding: self.clone(),
            files,
            handles: handles.into_values().collect(),
        })
    }
    /// `locate` whose single complete read also creates the witness.
    pub(crate) fn locate_witness(
        &self,
        slots: &[&Path; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<(PathBuf, Witness)> {
        fence()?;
        let present = exclusive_slot(&self.parent, slots)?;
        let witness = self.witness_at(&present, fence)?;
        still_exclusive(slots)?;
        Ok((present, witness))
    }
    pub(crate) fn capture_verified(
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Verified> {
        Ok(Verified {
            binding: Self::capture(root, fence)?,
        })
    }
    pub(crate) fn verified_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Verified> {
        self.verified_under(root, fence, DeviceRule::Signed)
    }
    /// `verified_at` under the caller's device rule. The verified binding is
    /// the one required now (equal to the complete capture), so a later
    /// `recheck_at` compares the same current identities.
    pub(crate) fn verified_under(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
        devices: DeviceRule,
    ) -> io::Result<Verified> {
        const REASON: &str = "snapshot_tree_original_binding_mismatch";
        if self.contract != CONTRACT || root.parent() != Some(self.parent.path.as_path()) {
            return Err(data::invalid(REASON));
        }
        let expected = self.on_devices(devices);
        let captured = Self::capture(root, fence)?;
        if captured != expected {
            return Err(IdentityMismatch::error(
                REASON,
                root,
                devices,
                self.differences(&captured, devices),
            ));
        }
        Ok(Verified { binding: expected })
    }
    /// This signed binding with every device number the rule requires now.
    fn on_devices(&self, devices: DeviceRule) -> Self {
        let mut value = self.clone();
        value.parent = devices.directory(&self.parent);
        for node in value.nodes.values_mut() {
            let (Node::Directory { identity, .. } | Node::File { identity, .. }) = node;
            *identity = devices.identity(identity);
        }
        value
    }
    /// Signed fields that `observed` does not carry under `devices`, for a
    /// rejection record only.
    fn differences(&self, observed: &Self, devices: DeviceRule) -> Vec<Value> {
        let mut out = Vec::new();
        difference(
            &mut out,
            "contract".into(),
            json!(self.contract),
            json!(observed.contract),
        );
        for mut item in self.parent.differences(&observed.parent, devices) {
            item["field"] = json!(format!("parent.{}", item["field"].as_str().unwrap_or("")));
            out.push(item);
        }
        let paths: BTreeSet<&PathBuf> = self.nodes.keys().chain(observed.nodes.keys()).collect();
        for path in paths {
            let prefix = format!("nodes/{}/", path.display());
            let (signed, seen) = match (self.nodes.get(path), observed.nodes.get(path)) {
                (Some(signed), Some(seen)) => (signed, seen),
                (signed, seen) => {
                    out.push(json!({"field":format!("{prefix}present"),
                        "signed":signed.is_some(),"observed":seen.is_some()}));
                    continue;
                }
            };
            match (signed, seen) {
                (
                    Node::Directory {
                        identity: a,
                        created_unix_ns: ca,
                    },
                    Node::Directory {
                        identity: b,
                        created_unix_ns: cb,
                    },
                ) => {
                    a.differences_into(b, devices, &prefix, &mut out);
                    difference(
                        &mut out,
                        format!("{prefix}created_unix_ns"),
                        json!(ca),
                        json!(cb),
                    );
                }
                (
                    Node::File {
                        identity: a,
                        created_unix_ns: ca,
                        byte_len: la,
                        digest: da,
                        mtime: ma,
                        ctime: ta,
                    },
                    Node::File {
                        identity: b,
                        created_unix_ns: cb,
                        byte_len: lb,
                        digest: db,
                        mtime: mb,
                        ctime: tb,
                    },
                ) => {
                    a.differences_into(b, devices, &prefix, &mut out);
                    for (name, signed, seen) in [
                        ("created_unix_ns", json!(ca), json!(cb)),
                        ("byte_len", json!(la), json!(lb)),
                        ("digest", json!(da), json!(db)),
                        ("mtime", json!(ma), json!(mb)),
                        ("ctime", json!(ta), json!(tb)),
                    ] {
                        difference(&mut out, format!("{prefix}{name}"), signed, seen);
                    }
                }
                _ => out.push(json!({"field":format!("{prefix}kind"),
                    "signed":kind(signed),"observed":kind(seen)})),
            }
        }
        difference(
            &mut out,
            "total_bytes".into(),
            json!(self.total_bytes),
            json!(observed.total_bytes),
        );
        out
    }
    fn capture_with(
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
        contents: &mut Contents<'_>,
    ) -> io::Result<Self> {
        fence()?;
        data::Directory::private(root)?;
        let parent = DirectoryBinding::observe(
            root.parent()
                .ok_or_else(|| data::invalid("snapshot_tree_parent_missing"))?,
            false,
        )?;
        let mut binding = Self {
            contract: CONTRACT.into(),
            parent,
            nodes: BTreeMap::new(),
            total_bytes: 0,
        };
        let mut observed = Vec::new();
        binding.scan(root, Path::new(""), 0, fence, &mut observed, contents)?;
        fence()?;
        if !binding.parent.unchanged(false)
            || observed
                .iter()
                .any(|(p, i): &(PathBuf, data::Identity)| !i.unchanged(p))
            || data::encode(&serde_json::to_value(&binding).map_err(io::Error::other)?).len()
                > fsio::MAX_RECEIPT_BYTES
        {
            return Err(data::invalid("snapshot_tree_parent_or_binding_invalid"));
        }
        Ok(binding)
    }

    fn scan(
        &mut self,
        root: &Path,
        relative: &Path,
        depth: usize,
        fence: &mut impl FnMut() -> io::Result<()>,
        observed: &mut Vec<(PathBuf, data::Identity)>,
        contents: &mut Contents<'_>,
    ) -> io::Result<()> {
        fence()?;
        if depth > MAX_DEPTH || self.nodes.len() >= MAX_NODES {
            return Err(data::invalid("snapshot_tree_roster_limit_exceeded"));
        }
        let path = root.join(relative);
        let before = fs::symlink_metadata(&path)?;
        if before.file_type().is_symlink()
            || before.uid() != unsafe { libc::geteuid() }
            || fs::canonicalize(&path)? != path
            || !(before.is_file() || before.is_dir())
        {
            return Err(data::invalid("snapshot_tree_node_invalid"));
        }
        let original = data::Identity::from(&before);
        let created_unix_ns = birth(&before)?;
        let mut file = open(&path, before.is_dir())?;
        if data::Identity::from(&file.metadata()?) != original
            || birth(&file.metadata()?)? != created_unix_ns
        {
            return Err(data::invalid("snapshot_tree_node_rebound_before_open"));
        }
        let node = if before.is_dir() {
            if before.mode() & 0o7777 != 0o700 {
                return Err(data::invalid("snapshot_tree_directory_not_private"));
            }
            Node::Directory {
                identity: identity(&before),
                created_unix_ns,
            }
        } else {
            let maximum = if relative == Path::new("cycle-manifest.json") {
                fsio::MAX_RECEIPT_BYTES as u64
            } else {
                MAX_FILE
            };
            if before.mode() & 0o7777 != 0o600 || before.nlink() != 1 || before.len() > maximum {
                return Err(data::invalid("snapshot_tree_file_not_bounded_private_data"));
            }
            self.total_bytes = self
                .total_bytes
                .checked_add(before.len())
                .filter(|n| *n <= MULTI_LIVE_BYTES + fsio::MAX_RECEIPT_BYTES as u64)
                .ok_or_else(|| data::invalid("snapshot_tree_byte_limit_exceeded"))?;
            let (digest, observed) = match contents {
                Contents::Hash => {
                    let mut digest = hash::Hasher::new()?;
                    let mut observed = 0u64;
                    let mut buffer = vec![0; 1 << 20];
                    loop {
                        fence()?;
                        let n = file.read(&mut buffer)?;
                        if n == 0 {
                            break;
                        }
                        observed = observed
                            .checked_add(n as u64)
                            .filter(|n| *n <= before.len())
                            .ok_or_else(|| data::invalid("snapshot_tree_file_grew"))?;
                        digest.update(&buffer[..n])?;
                    }
                    if observed != before.len() {
                        return Err(data::invalid("snapshot_tree_file_shrank"));
                    }
                    (
                        format!("sha256:{}", hex::encode(digest.finalize()?)),
                        observed,
                    )
                }
                Contents::Retain(retained, _) => {
                    // The running total above already bounds every retained
                    // byte. `Binding::witness_at` hashes these exact bytes
                    // after the walk and before the binding comparison.
                    let mut kept = Vec::with_capacity(before.len() as usize);
                    let mut buffer = vec![0; 1 << 20];
                    loop {
                        fence()?;
                        let n = file.read(&mut buffer)?;
                        if n == 0 {
                            break;
                        }
                        if kept.len() as u64 + n as u64 > before.len() {
                            return Err(data::invalid("snapshot_tree_file_grew"));
                        }
                        kept.extend_from_slice(&buffer[..n]);
                    }
                    if kept.len() as u64 != before.len() {
                        return Err(data::invalid("snapshot_tree_file_shrank"));
                    }
                    retained.insert(relative.into(), kept);
                    (String::new(), before.len())
                }
                Contents::Recheck(binding) => match binding.nodes.get(relative) {
                    Some(Node::File { digest, .. }) => (digest.clone(), before.len()),
                    _ => return Err(data::invalid("snapshot_tree_verified_node_not_file")),
                },
                Contents::Deferred(pending) => {
                    pending.push((relative.into(), path.clone(), original.clone()));
                    (String::new(), before.len())
                }
            };
            Node::File {
                identity: identity(&before),
                created_unix_ns,
                byte_len: observed,
                digest,
                mtime: (before.mtime(), before.mtime_nsec()),
                ctime: (before.ctime(), before.ctime_nsec()),
            }
        };
        if self.nodes.insert(relative.into(), node).is_some() {
            return Err(data::invalid("snapshot_tree_duplicate_node"));
        }
        if before.is_dir() {
            let mut children = fs::read_dir(&path)?
                .take(MAX_NODES + 1)
                .map(|entry| entry.map(|e| e.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            if children.len() > MAX_NODES - self.nodes.len() {
                return Err(data::invalid("snapshot_tree_roster_limit_exceeded"));
            }
            children.sort();
            for name in children {
                self.scan(
                    root,
                    &relative.join(name),
                    depth + 1,
                    fence,
                    observed,
                    &mut *contents,
                )?;
            }
        }
        fence()?;
        if data::Identity::from(&file.metadata()?) != original
            || !original.unchanged(&path)
            || birth(&fs::symlink_metadata(&path)?)? != created_unix_ns
        {
            return Err(data::invalid("snapshot_tree_changed_during_read"));
        }
        observed.push((path, original));
        if let Contents::Retain(_, handles) = contents {
            handles.insert(relative.into(), file);
        }
        Ok(())
    }

    /// `verify_at` with the same SHA-256 of every byte, files hashed by
    /// concurrent workers after the walk. A second walk then requires the
    /// same roster and identities, so nothing changed while hashing.
    pub(crate) fn verify_concurrent_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if self.contract != CONTRACT || root.parent() != Some(self.parent.path.as_path()) {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        let mut contents = Contents::Deferred(Vec::new());
        let mut captured = Self::capture_with(root, fence, &mut contents)?;
        let Contents::Deferred(pending) = contents else {
            unreachable!("deferred read")
        };
        fence()?;
        for (relative, digest) in sha256_paths(&pending)? {
            match captured.nodes.get_mut(&relative) {
                Some(Node::File { digest: slot, .. }) => *slot = digest,
                _ => return Err(data::invalid("snapshot_tree_verified_node_not_file")),
            }
        }
        if captured != *self
            || Self::capture_with(root, fence, &mut Contents::Recheck(&captured))? != captured
        {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn verify_at(
        &self,
        root: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if self.contract != CONTRACT
            || root.parent() != Some(self.parent.path.as_path())
            || Self::capture(root, fence)? != *self
        {
            return Err(data::invalid("snapshot_tree_original_binding_mismatch"));
        }
        Ok(())
    }

    /// A caller supplies the exact contract's temporary/canonical/invalidated
    /// slots. Unknown or duplicate trees are never selected heuristically.
    pub(crate) fn locate(
        &self,
        slots: &[&Path; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        fence()?;
        let present = exclusive_slot(&self.parent, slots)?;
        self.verify_at(&present, fence)?;
        still_exclusive(slots)?;
        Ok(present)
    }

    #[cfg(test)]
    pub(crate) fn move_to(
        &self,
        from: &Path,
        to: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.move_with(from, to, &mut |_| fence())
    }
    /// Hash chunks check a cheap budget fence; the actual rename additionally
    /// checks the complete owner/custody fence immediately before and after it.
    pub(crate) fn move_to_guarded(
        &self,
        from: &Path,
        to: &Path,
        read_fence: &mut impl FnMut() -> io::Result<()>,
        effect_fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.move_with(from, to, &mut |phase| match phase {
            FencePhase::Read => read_fence(),
            FencePhase::Effect => effect_fence(),
        })
    }
    fn move_with(
        &self,
        from: &Path,
        to: &Path,
        fence: &mut impl FnMut(FencePhase) -> io::Result<()>,
    ) -> io::Result<()> {
        if from == to || to.parent() != Some(self.parent.path.as_path()) || fsio::lexists(to) {
            return Err(data::invalid("snapshot_tree_destination_invalid"));
        }
        self.verify_concurrent_at(from, &mut || fence(FencePhase::Read))?;
        fence(FencePhase::Effect)?;
        if !self.parent.unchanged(false) {
            return Err(data::invalid("snapshot_tree_parent_changed_before_rename"));
        }
        // EXCL also protects a destination created after the observation.
        rename_exclusive(from, to)?;
        fsio::fsync_dir(&self.parent.path)?;
        fence(FencePhase::Effect)?;
        self.verify_concurrent_at(to, &mut || fence(FencePhase::Read))?;
        fence(FencePhase::Effect)
    }
}

#[cfg(test)]
mod tests;
