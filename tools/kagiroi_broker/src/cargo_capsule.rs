//! One native Cargo executable custody contract shared by exact producers.
//! A partial preparation retains the owner until a terminal has been sealed.

use crate::{
    cargo_tool::{self, CargoTool},
    fsio, supervise,
};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub directory: PathBuf,
    pub executable: PathBuf,
    pub terminal: PathBuf,
}
impl Paths {
    pub fn new(owner: &Path, flight: &Path, epoch: u64, nonce: &str) -> Self {
        Self {
            directory: owner.join("native-cargo-capsule"),
            executable: owner.join("native-cargo-capsule/cargo"),
            terminal: flight.join(format!(
                "native-cargo-capsule.{epoch}.{nonce}.terminal.json"
            )),
        }
    }
    pub fn active(&self, tool_digest: &str) -> Value {
        active_reference(
            &self.directory,
            &self.executable,
            &self.terminal,
            tool_digest,
        )
    }
}
pub fn active_reference(
    directory: &Path,
    executable: &Path,
    terminal: &Path,
    tool_digest: &str,
) -> Value {
    json!({"contract":"KagiroiBrokerCargoCapsuleV1","required":true,"directory_path":directory,"path":executable,"terminal_path":terminal,"tool_identity_digest":tool_digest})
}

struct FileIdentity {
    entry: Value,
    digest: String,
    device: u64,
    inode: u64,
    len: u64,
}
impl FileIdentity {
    fn read(path: &Path) -> io::Result<Self> {
        let entry = cargo_tool::entry_identity(path)?;
        let payload = fsio::stable_read(path, 256 << 20, &[1], Some(0o500))?;
        let metadata = fs::symlink_metadata(path)?;
        if entry != cargo_tool::entry_identity(path)? || metadata.nlink() != 1 {
            return Err(invalid("Cargo capsule identity changed"));
        }
        Ok(Self {
            entry,
            digest: format!("sha256:{}", cargo_tool::executable_digest(&payload)?),
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
        })
    }
    fn matches(&self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|other| other.entry == self.entry && other.digest == self.digest)
    }
}

pub struct Capsule {
    pub paths: Paths,
    owner: PathBuf,
    action: String,
    epoch: u64,
    nonce: String,
    source: String,
    policy: String,
    preparation_started: bool,
    identity: Option<FileIdentity>,
    pub digest: String,
}
impl Capsule {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        owner: &Path,
        flight: &Path,
        action: &str,
        epoch: u64,
        nonce: &str,
        source: &str,
        policy: &str,
    ) -> Self {
        Self {
            paths: Paths::new(owner, flight, epoch, nonce),
            owner: owner.into(),
            action: action.into(),
            epoch,
            nonce: nonce.into(),
            source: source.into(),
            policy: policy.into(),
            preparation_started: false,
            identity: None,
            digest: String::new(),
        }
    }
    pub fn prepare(&mut self, tool: &CargoTool) -> io::Result<()> {
        let payload = tool.checked_executable()?;
        if !fsio::protected_dir(&self.owner) {
            return Err(invalid("Cargo producer or owner changed"));
        }
        self.preparation_started = true;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&self.paths.directory)?;
        fsio::fsync_dir(&self.owner)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o500)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.paths.executable)?;
        file.write_all(&payload)?;
        crate::fsio::sync_file(&file)?;
        fsio::fsync_dir(&self.paths.directory)?;
        let copied = FileIdentity::read(&self.paths.executable)?;
        if tool.value["toolchain_cargo_size"] != copied.len
            || copied.digest.strip_prefix("sha256:")
                != tool.value["toolchain_cargo_sha256"].as_str()
        {
            return Err(invalid("Cargo capsule differs from producer"));
        }
        self.identity = Some(copied);
        Ok(())
    }
    pub fn incomplete(&self) -> bool {
        self.preparation_started && self.digest.is_empty()
    }
    pub(crate) fn launch_resource(&self) -> io::Result<crate::native_resources::CargoCapsule> {
        let expected = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("Cargo capsule not prepared for launch"))?;
        let record = crate::native_resources::CargoCapsule::from_prepared(
            &self.owner,
            &expected.entry,
            &expected.digest,
        )?;
        if record.path != self.paths.executable
            || record.directory.path != self.paths.directory
            || record.identity.device != expected.device
            || record.identity.inode != expected.inode
            || record.byte_len != expected.len
            || record.digest != expected.digest
            || cargo_tool::entry_identity(&self.paths.executable)? != expected.entry
        {
            return Err(invalid("Cargo capsule changed before launch"));
        }
        Ok(record)
    }
    pub fn finish(&mut self, tool: &CargoTool, run: &supervise::Supervised) -> io::Result<()> {
        let identity = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("Cargo capsule not prepared"))?;
        if !identity.matches(&self.paths.executable)
            || !tool.still_matches()
            || !run.cleanup_complete()
        {
            return Err(invalid("Cargo capsule or supervised cleanup changed"));
        }
        fs::remove_file(&self.paths.executable)?;
        fsio::fsync_dir(&self.paths.directory)?;
        fs::remove_dir(&self.paths.directory)?;
        fsio::fsync_dir(&self.owner)?;
        let terminal = json!({"schema":"kagiroi.build_broker.native_cargo_capsule_terminal.v1","contract":"KagiroiBrokerCargoCapsuleV1",
            "action_id":self.action,"lease_epoch":self.epoch,"owner_nonce":self.nonce,"source_generation":self.source,"policy_sha256":self.policy,
            "execution_class":"authority-free-local-diagnostic","tool_identity":tool.value,"tool_identity_digest":tool.digest,
            "capsule_path":self.paths.executable,"capsule_directory":self.paths.directory,"capsule_sha256":identity.digest,"capsule_byte_len":identity.len,
            "capsule_device":identity.device,"capsule_inode":identity.inode,"pre_execution_verified":true,"post_execution_verified":true,
            "state":"removed","direct_exec_disabled":true,"cleanup_complete":true,"complete":true,"same_euid_isolation_claimed":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
        self.digest = fsio::publish_fixed(
            &self.paths.terminal,
            &self.paths.terminal.with_extension("stage.json"),
            &self.paths.terminal.with_extension("write.json"),
            format!("{}\n", fsio::canonical_json(&terminal)).as_bytes(),
        )?;
        Ok(())
    }
    pub fn reference(&self) -> Value {
        if self.digest.is_empty() {
            json!({"required":false,"terminal_path":"","terminal_digest":""})
        } else {
            json!({"required":true,"terminal_path":self.paths.terminal,"terminal_digest":self.digest})
        }
    }
}

fn keys(value: &Value, expected: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|v| v.len() == expected.len() && expected.iter().all(|k| v.contains_key(*k)))
}
fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|v| v.strip_prefix("sha256:"))
        .is_some_and(hex64)
}
pub(crate) fn read_record(path: &Path) -> io::Result<(Vec<u8>, Value)> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid("producer record path is not exact"));
    }
    for a in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(a)?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(invalid("producer ancestor is not a directory"));
        }
    }
    if !fsio::private_dir(path.parent().unwrap()) {
        return Err(invalid("producer record parent is not private"));
    }
    let bytes = fsio::stable_read(path, 16 << 20, &[1], Some(0o600))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| invalid("producer record JSON invalid"))?;
    if format!("{}\n", fsio::canonical_json(&value)).into_bytes() != bytes {
        return Err(invalid("producer record JSON not canonical"));
    }
    Ok((bytes, value))
}

/// Read the one native executable-custody record for an exact owner episode.
/// `rule` names the broker policy the record must carry: the current file,
/// or the policy the owner's frozen prebound recorded.
#[allow(clippy::too_many_arguments)]
pub fn validate(
    root: &Path,
    owner: &Path,
    flight: &Path,
    action: &str,
    epoch: u64,
    nonce: &str,
    source_generation: &str,
    compact: &Value,
    rule: crate::native_supervision::PolicyRule,
) -> io::Result<(Vec<u8>, Value)> {
    let paths = Paths::new(owner, flight, epoch, nonce);
    if !hex64(action)
        || !hex64(nonce)
        || !hex64(source_generation)
        || epoch == 0
        || !keys(compact, &["required", "terminal_path", "terminal_digest"])
        || compact["required"] != true
        || compact["terminal_path"] != paths.terminal.to_string_lossy().as_ref()
        || !digest(&compact["terminal_digest"])
    {
        return Err(invalid("native Cargo capsule reference invalid"));
    }
    let (capsule_bytes, capsule) = read_record(&paths.terminal)?;
    if fsio::sha256_label(&capsule_bytes) != compact["terminal_digest"] {
        return Err(invalid("native Cargo capsule digest mismatch"));
    }
    if !keys(
        &capsule,
        &[
            "schema",
            "contract",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "source_generation",
            "policy_sha256",
            "execution_class",
            "tool_identity",
            "tool_identity_digest",
            "capsule_path",
            "capsule_directory",
            "capsule_sha256",
            "capsule_byte_len",
            "capsule_device",
            "capsule_inode",
            "pre_execution_verified",
            "post_execution_verified",
            "state",
            "direct_exec_disabled",
            "cleanup_complete",
            "complete",
            "same_euid_isolation_claimed",
            "role",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || capsule["schema"] != "kagiroi.build_broker.native_cargo_capsule_terminal.v1"
        || capsule["contract"] != "KagiroiBrokerCargoCapsuleV1"
        || capsule["action_id"] != action
        || capsule["lease_epoch"] != epoch
        || capsule["owner_nonce"] != nonce
        || capsule["source_generation"] != source_generation
        || capsule["execution_class"] != "authority-free-local-diagnostic"
        || capsule["role"] != "diagnostic_fallback"
        || capsule["state"] != "removed"
        || [
            "pre_execution_verified",
            "post_execution_verified",
            "direct_exec_disabled",
            "cleanup_complete",
            "complete",
        ]
        .iter()
        .any(|k| capsule[*k] != true)
        || [
            "same_euid_isolation_claimed",
            "acceptance_eligible",
            "release_proof",
        ]
        .iter()
        .any(|k| capsule[*k] != false)
        || capsule["capsule_path"] != paths.executable.to_string_lossy().as_ref()
        || capsule["capsule_directory"] != paths.directory.to_string_lossy().as_ref()
        || !capsule["capsule_byte_len"].as_u64().is_some_and(|v| v > 0)
        || capsule["capsule_device"].as_u64().is_none()
        || !capsule["capsule_inode"].as_u64().is_some_and(|v| v > 0)
        || !digest(&capsule["capsule_sha256"])
        || !digest(&capsule["tool_identity_digest"])
    {
        return Err(invalid("native Cargo capsule contract invalid"));
    }
    if capsule["policy_sha256"] != rule.policy_digest(root, owner, action, epoch, nonce)? {
        return Err(invalid("native producer policy changed"));
    }
    let tool = &capsule["tool_identity"];
    if !keys(
        tool,
        &[
            "schema",
            "invoked_path",
            "resolved_path",
            "sha256",
            "size",
            "toolchain_cargo_path",
            "toolchain_cargo_sha256",
            "toolchain_cargo_size",
            "invoked_entry_identity",
            "rustup_entry_identity",
            "resolved_entry_identity",
            "toolchain_entry_identity",
            "rustup_proxy_same_file",
            "writable_by_group_or_other",
            "test_only",
        ],
    ) || tool["schema"] != "kagiroi.build_flight_broker.cargo_tool_identity.v1"
        || tool["test_only"] != false
        || tool["rustup_proxy_same_file"] != true
        || tool["writable_by_group_or_other"] != false
        || capsule["tool_identity_digest"]
            != fsio::sha256_label(fsio::canonical_json(tool).as_bytes())
        || capsule["capsule_byte_len"] != tool["toolchain_cargo_size"]
        || capsule["capsule_sha256"]
            != format!(
                "sha256:{}",
                tool["toolchain_cargo_sha256"].as_str().unwrap_or("")
            )
    {
        return Err(invalid("native producer tool identity invalid"));
    }
    let home = cargo_tool::account_home()?;
    let invoked = home.join(".cargo/bin/cargo");
    let executable = PathBuf::from(
        tool["toolchain_cargo_path"]
            .as_str()
            .ok_or_else(|| invalid("Cargo toolchain missing"))?,
    );
    if tool["invoked_path"] != invoked.to_string_lossy().as_ref()
        || tool["resolved_path"] != fs::canonicalize(&invoked)?.to_string_lossy().as_ref()
        || !executable.starts_with(fs::canonicalize(home.join(".rustup/toolchains"))?)
        || fs::canonicalize(&executable)? != executable
        || !(CargoTool {
            value: tool.clone(),
            digest: capsule["tool_identity_digest"].as_str().unwrap().into(),
            executable,
        })
        .still_matches()
    {
        return Err(invalid("native producer current Cargo identity mismatch"));
    }

    for path in [
        &paths.directory,
        &paths.executable,
        &paths.terminal.with_extension("stage.json"),
        &paths.terminal.with_extension("write.json"),
    ] {
        if fsio::lexists(path) {
            return Err(invalid("native Cargo capsule cleanup incomplete"));
        }
    }
    if read_record(&paths.terminal)?.0 != capsule_bytes {
        return Err(invalid("native Cargo capsule changed during validation"));
    }
    Ok((capsule_bytes, capsule))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::AtomicI32;

    const ACTION: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const NONCE: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const SOURCE: &str = "3333333333333333333333333333333333333333333333333333333333333333";

    fn private(path: &Path) {
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }

    fn record(path: &Path, bytes: &[u8], mode: u32) {
        let _ = fs::remove_file(path);
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Pairing row `test_negative_path_identity_and_bounds`: the capsule
    /// terminal record reader takes only an exact absolute path below real,
    /// private directories, a bounded size and one canonical encoding.
    #[test]
    fn the_capsule_record_reader_enforces_exact_paths_and_bounds() {
        let temporary = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temporary.path()).unwrap();
        let flight = base.join("flight");
        private(&flight);
        let path = flight.join("native-cargo-capsule.1.n.terminal.json");
        let canonical = format!("{}\n", fsio::canonical_json(&json!({"a": 1, "b": [true]})));
        record(&path, canonical.as_bytes(), 0o600);
        assert_eq!(read_record(&path).unwrap().0, canonical.as_bytes());

        for spelled in [
            PathBuf::from("flight/native-cargo-capsule.1.n.terminal.json"),
            base.join("flight/../flight/native-cargo-capsule.1.n.terminal.json"),
            PathBuf::from("./flight/native-cargo-capsule.1.n.terminal.json"),
        ] {
            assert!(read_record(&spelled).is_err(), "{spelled:?}");
        }
        // A symlinked ancestor is not a directory of the record.
        let alias = base.join("alias");
        symlink(&flight, &alias).unwrap();
        assert!(read_record(&alias.join("native-cargo-capsule.1.n.terminal.json")).is_err());
        // A parent readable or writable by others is not private.
        fs::set_permissions(&flight, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(read_record(&path).is_err(), "non-private parent");
        fs::set_permissions(&flight, fs::Permissions::from_mode(0o700)).unwrap();
        // Mode, size and encoding bounds.
        record(&path, canonical.as_bytes(), 0o644);
        assert!(read_record(&path).is_err(), "mode 0644");
        let mut oversized = canonical.clone().into_bytes();
        oversized.resize((16 << 20) + 1, b' ');
        record(&path, &oversized, 0o600);
        assert!(read_record(&path).is_err(), "above 16 MiB");
        record(&path, b"{\"b\":[true],\"a\":1}\n", 0o600);
        assert!(read_record(&path).is_err(), "non-canonical order");
        record(&path, canonical.trim_end().as_bytes(), 0o600);
        assert!(read_record(&path).is_err(), "missing trailing newline");
        record(&path, b"", 0o600);
        assert!(read_record(&path).is_err(), "empty");
        // A hard link to the record is not the one record.
        record(&path, canonical.as_bytes(), 0o600);
        fs::hard_link(&path, base.join("second-link")).unwrap();
        assert!(read_record(&path).is_err(), "two links");
        fs::remove_file(base.join("second-link")).unwrap();
        assert_eq!(read_record(&path).unwrap().0, canonical.as_bytes());
        // The validator binds the exact terminal path of this owner episode.
        let owner = base.join("owner");
        private(&owner);
        let compact = |terminal: &Path| {
            json!({"required": true, "terminal_path": terminal,
                "terminal_digest": fsio::sha256_label(canonical.as_bytes())})
        };
        let expected = Paths::new(&owner, &flight, 1, NONCE).terminal;
        for (case, epoch, terminal) in [
            ("other-path", 1, path.clone()),
            ("other-epoch", 2, expected.clone()),
            ("epoch-zero", 0, expected.clone()),
        ] {
            assert!(
                validate(
                    &base,
                    &owner,
                    &flight,
                    ACTION,
                    epoch,
                    NONCE,
                    SOURCE,
                    &compact(&terminal),
                    crate::native_supervision::PolicyRule::Current,
                )
                .is_err(),
                "{case}"
            );
        }
    }

    fn tool() -> Option<CargoTool> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let home = cargo_tool::account_home().ok()?;
        let env: crate::envscan::Env = vec![
            (
                b"PATH".to_vec(),
                format!("{}/.cargo/bin:/usr/bin:/bin", home.display()).into_bytes(),
            ),
            (b"HOME".to_vec(), home.to_string_lossy().as_bytes().to_vec()),
        ];
        CargoTool::discover(root, &env, &AtomicI32::new(0)).ok()
    }

    fn names(path: &Path) -> Vec<String> {
        let mut names = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// Pairing rows `test_journal_link_before_stage_unlink_reentry` /
    /// `test_journal_published_before_mutation_reentry` (native analogue):
    /// the native capsule has no journal. Its creation edges are exclusive
    /// creates, so a re-entered preparation at each interrupted edge (the
    /// directory created, a partial executable written, a completed
    /// executable present) refuses, keeps the frontier exactly as found and
    /// leaves the owner marked incomplete instead of adopting or replacing it.
    #[test]
    fn an_interrupted_capsule_creation_is_never_adopted_or_replaced() {
        let Some(tool) = tool() else {
            eprintln!("skipped: no account Rustup Cargo on this host");
            return;
        };
        let temporary = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temporary.path()).unwrap();
        let flight = base.join("flight");
        private(&flight);
        let capsule = |owner: &Path| Capsule::new(owner, &flight, ACTION, 1, NONCE, SOURCE, "p");
        for edge in ["directory-created", "partial-executable"] {
            let owner = base.join(edge);
            private(&owner);
            let directory = owner.join("native-cargo-capsule");
            private(&directory);
            if edge == "partial-executable" {
                record(&directory.join("cargo"), b"partial", 0o500);
            }
            let before = (
                crate::protected_data::Identity::at(&directory).unwrap(),
                names(&directory),
            );
            let mut reentered = capsule(&owner);
            assert!(reentered.prepare(&tool).is_err(), "{edge}");
            assert!(reentered.incomplete(), "{edge}: custody must stay open");
            assert!(reentered.launch_resource().is_err(), "{edge}");
            assert_eq!(reentered.reference()["required"], false, "{edge}");
            assert_eq!(
                (
                    crate::protected_data::Identity::at(&directory).unwrap(),
                    names(&directory)
                ),
                before,
                "{edge}: the interrupted frontier changed"
            );
            if edge == "partial-executable" {
                assert_eq!(fs::read(directory.join("cargo")).unwrap(), b"partial");
            }
        }
        // A completed preparation is exclusive: a second preparation of the
        // same owner cannot replace it, and the first still launches.
        let owner = base.join("prepared");
        private(&owner);
        let mut first = capsule(&owner);
        let mut changed = tool.clone();
        changed.executable = base.join("other-cargo");
        assert!(first.prepare(&changed).is_err());
        assert!(!first.incomplete());
        assert!(!first.paths.directory.exists());
        first.prepare(&tool).unwrap();
        assert_eq!(
            fsio::sha256_hex(&fs::read(&first.paths.executable).unwrap()),
            tool.value["toolchain_cargo_sha256"]
        );
        let prepared = first.launch_resource().unwrap();
        let mut second = capsule(&owner);
        assert!(second.prepare(&tool).is_err());
        assert!(second.incomplete());
        assert_eq!(first.launch_resource().unwrap(), prepared);
        assert_eq!(names(&owner.join("native-cargo-capsule")), ["cargo"]);
    }
}
