//! Native captured stdout: exact metadata grammar, verified Cargo capsule,
//! immutable owner payload, and the durable CapturedStdoutTransactionV2.
//! The canonical destination is a mutable convenience copy, never reader input.
//! Incomplete publication retains its journal/preimage and cannot be adopted.
pub(crate) mod commit;
pub(crate) mod journal;
pub(crate) mod rollback;

use crate::{
    cargo_capsule::{self, read_record},
    cargo_tool::{self, CargoTool},
    evidence::{self, CaptureJson},
    fsio, supervise,
};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn json_bytes(value: &Value) -> Vec<u8> {
    format!("{}\n", fsio::canonical_json(value)).into_bytes()
}

pub fn authorized_command(command: &[Vec<u8>]) -> bool {
    let main = [
        "cargo",
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
    ];
    command
        .iter()
        .map(Vec::as_slice)
        .eq(main.iter().map(|s| s.as_bytes()))
}

/// No absolute, normalized-away, control-character or symlink output path.
/// Missing ancestors may be created only after the broker owns a lease.
pub fn validate_path(root: &Path, relative: &str, create: bool) -> io::Result<PathBuf> {
    let parts: Vec<&str> = relative.split('/').collect();
    if parts.len() < 3
        || parts[..2] != ["out", "review"]
        || parts.iter().any(|s| matches!(*s, "" | "." | ".."))
        || relative.bytes().any(|b| b < 0x20 || b == 0x7f)
        || Path::new(relative)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid("captured stdout path is not canonical out/review"));
    }
    let mut path = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let last = index == parts.len() - 1;
        match fs::symlink_metadata(&path) {
            Ok(m)
                if m.file_type().is_symlink()
                    || (!last && !m.is_dir())
                    || (last && !m.is_file()) =>
            {
                return Err(invalid("captured stdout path type invalid"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if create && !last {
                    fs::DirBuilder::new().mode(0o700).create(&path)?;
                    fsio::fsync_dir(path.parent().unwrap())?;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    digest: String,
}
impl Snapshot {
    fn read(path: &Path, links: &[u64]) -> io::Result<Self> {
        Self::read_with(path, links, &mut || Ok(()))
    }
    pub(crate) fn read_with(
        path: &Path,
        links: &[u64],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        fence()?;
        let a = fs::symlink_metadata(path)?;
        // SAFETY: geteuid has no preconditions.
        if !a.is_file()
            || a.file_type().is_symlink()
            || a.uid() != unsafe { libc::geteuid() }
            || a.mode() & 0o022 != 0
            || !links.contains(&a.nlink())
        {
            return Err(invalid("capture file is not protected"));
        }
        let identity = crate::protected_data::Identity::from(&a);
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        if crate::protected_data::Identity::from(&file.metadata()?) != identity {
            return Err(invalid("capture descriptor changed"));
        }
        let mut hash = Sha256::new();
        let mut remaining = a.len();
        let mut chunk = [0u8; 64 * 1024];
        while remaining > 0 {
            fence()?;
            let limit = remaining.min(chunk.len() as u64) as usize;
            let n = file.read(&mut chunk[..limit])?;
            if n == 0 {
                return Err(invalid("capture file truncated while reading"));
            }
            hash.update(&chunk[..n]);
            remaining -= n as u64;
        }
        fence()?;
        if file.read(&mut chunk[..1])? != 0
            || crate::protected_data::Identity::from(&file.metadata()?) != identity
        {
            return Err(invalid("capture file changed while reading"));
        }
        let digest = format!("sha256:{}", hex::encode(hash.finalize()));
        let b = fs::symlink_metadata(path)?;
        if cargo_tool::entry_identity(path)?
            != json!({"device":a.dev(),"inode":a.ino(),"mode":a.mode()&0o7777,"size":a.size(),"mtime_ns":i128::from(a.mtime())*1_000_000_000+i128::from(a.mtime_nsec()),"ctime_ns":i128::from(a.ctime())*1_000_000_000+i128::from(a.ctime_nsec()),"uid":a.uid()})
            || b.nlink() != a.nlink()
        {
            return Err(invalid("capture file changed during observation"));
        }
        Ok(Self {
            dev: a.dev(),
            ino: a.ino(),
            len: a.len(),
            mode: a.mode() & 0o7777,
            digest,
        })
    }
    pub(crate) fn from_old(value: &Value) -> io::Result<Option<Self>> {
        if !journal::valid_old(value) {
            return Err(invalid("capture old state invalid"));
        }
        if value["kind"] == "absent" {
            return Ok(None);
        }
        Ok(Some(Self {
            dev: value["device"].as_u64().unwrap(),
            ino: value["inode"].as_u64().unwrap(),
            len: value["byte_len"].as_u64().unwrap(),
            mode: u32::from_str_radix(value["mode"].as_str().unwrap(), 8).unwrap(),
            digest: value["digest"].as_str().unwrap().into(),
        }))
    }
    pub(crate) fn from_bound(
        resource: &crate::native_resources::PreparedFile,
        len: u64,
        digest: &str,
    ) -> io::Result<Self> {
        if !crate::protected_data::digest(&json!(digest)) {
            return Err(invalid("capture staged digest invalid"));
        }
        Ok(Self {
            dev: resource.identity.device,
            ino: resource.identity.inode,
            len,
            mode: resource.identity.mode,
            digest: digest.into(),
        })
    }
    fn matches(&self, path: &Path, links: &[u64]) -> bool {
        Self::read(path, links).is_ok_and(|s| {
            s.dev == self.dev
                && s.ino == self.ino
                && s.len == self.len
                && s.mode == self.mode
                && s.digest == self.digest
        })
    }
    pub(crate) fn old_state(&self) -> Value {
        json!({"kind":"present","device":self.dev,"inode":self.ino,"byte_len":self.len,"mode":format!("{:04o}",self.mode),"digest":self.digest})
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
    pub owner: PathBuf,
    pub flight: PathBuf,
    pub canonical_rel: String,
    pub canonical: PathBuf,
    pub stage: PathBuf,
    pub stage_rel: String,
    pub anchor: PathBuf,
    pub anchor_rel: String,
    pub quarantine: PathBuf,
    pub quarantine_rel: String,
    pub payload: PathBuf,
    pub journal: PathBuf,
    pub control: PathBuf,
    pub control_stage: PathBuf,
    pub capsule_dir: PathBuf,
    pub capsule: PathBuf,
    pub capsule_terminal: PathBuf,
}
impl Paths {
    pub fn new(
        root: &Path,
        owner: &Path,
        flight: &Path,
        action: &str,
        epoch: u64,
        nonce: &str,
        relative: &str,
    ) -> io::Result<Self> {
        let canonical = validate_path(root, relative, false)?;
        if !hex64(action) || !hex64(nonce) || epoch == 0 {
            return Err(invalid("capture owner identity invalid"));
        }
        let parent = Path::new(relative)
            .parent()
            .ok_or_else(|| invalid("capture parent missing"))?;
        let leaf = |prefix: &str| {
            parent
                .join(format!(
                    ".{prefix}.{}.{}.{}",
                    &action[..16],
                    epoch,
                    &nonce[..16]
                ))
                .to_string_lossy()
                .into_owned()
        };
        let stage_rel = leaf("captured-stdout-stage");
        let anchor_rel = leaf("captured-stdout-retired");
        let quarantine_rel = leaf("captured-stdout-invalid");
        let suffix = format!("{epoch}.{nonce}");
        let capsule = cargo_capsule::Paths::new(owner, flight, epoch, nonce);
        Ok(Self {
            root: root.into(),
            owner: owner.into(),
            flight: flight.into(),
            canonical_rel: relative.into(),
            canonical,
            stage: root.join(&stage_rel),
            stage_rel,
            anchor: root.join(&anchor_rel),
            anchor_rel,
            quarantine: root.join(&quarantine_rel),
            quarantine_rel,
            payload: owner.join("captured-stdout.bin"),
            journal: flight.join(format!("captured-stdout-transaction.{suffix}.journal.json")),
            control: flight.join(format!(
                "captured-stdout-transaction.{suffix}.terminal.json"
            )),
            control_stage: flight.join(format!(
                "captured-stdout-transaction.{suffix}.terminal-stage.json"
            )),
            capsule_dir: capsule.directory,
            capsule: capsule.executable,
            capsule_terminal: capsule.terminal,
        })
    }
    pub fn active_capture(&self) -> Value {
        json!({"required":true,"canonical_path":self.canonical_rel,"stage_path":self.stage_rel,"quarantine_path":self.quarantine_rel,"journal_path":self.journal,"terminal_commit_path":self.control,"immutable_payload_path":self.payload})
    }
    pub fn active_capsule(&self, tool_digest: &str) -> Value {
        cargo_capsule::active_reference(
            &self.capsule_dir,
            &self.capsule,
            &self.capsule_terminal,
            tool_digest,
        )
    }
}

pub fn not_started(relative: &str) -> CaptureJson {
    let mut value: Value = serde_json::from_str(evidence::CAPTURED_STDOUT_NOT_REQUIRED).unwrap();
    value["required"] = json!(true);
    value["path"] = json!(relative);
    let mut transaction: Value =
        serde_json::from_str(evidence::CAPTURED_TRANSACTION_NOT_REQUIRED).unwrap();
    transaction["required"] = json!(true);
    transaction["state"] = json!("not_started");
    transaction["canonical_path"] = json!(relative);
    CaptureJson {
        stdout: fsio::canonical_json(&value),
        transaction: fsio::canonical_json(&transaction),
        ..CaptureJson::default()
    }
}

pub struct Session {
    pub paths: Paths,
    pub tool: CargoTool,
    pub capture: CaptureJson,
    action: String,
    epoch: u64,
    nonce: String,
    source: String,
    owner_pid_identity: String,
    git_common: PathBuf,
    worktree_identity: String,
    git_common_identity: String,
    cargo_capsule: cargo_capsule::Capsule,
    stage_identity: Option<(u64, u64)>,
    stage_resource: Option<crate::native_resources::PreparedFile>,
    payload_file: Option<File>,
    payload_resource: Option<crate::native_resources::PreparedFile>,
    control_reservation: Option<crate::reserved_publication::Reserved>,
    staged: Option<Snapshot>,
    old: Option<Snapshot>,
    journal: Option<Value>,
    pub committed: bool,
    commit_decided: bool,
    pub control_digest: String,
}
impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        paths: Paths,
        tool: CargoTool,
        action: &str,
        epoch: u64,
        nonce: &str,
        source: &str,
        policy: &str,
        owner_pid_identity: &str,
        git_common: &Path,
        worktree_identity: &str,
        git_common_identity: &str,
    ) -> Self {
        let mut capture = not_started(&paths.canonical_rel);
        capture.producer = fsio::canonical_json(
            &json!({"schema":"kagiroi.build_broker.native_captured_stdout_producer.v1","contract":"KagiroiBrokerCapturedStdoutProducerV1","required":true,"cargo_tool_identity":tool.value,"cargo_tool_identity_digest":tool.digest,"capsule_terminal_path":paths.capsule_terminal,"capsule_terminal_digest":"","absolute_exec":true,"pre_execution_verified":false,"post_execution_verified":false,"complete":false,"acceptance_eligible":false,"release_proof":false}),
        );
        let cargo_capsule = cargo_capsule::Capsule::new(
            &paths.owner,
            &paths.flight,
            action,
            epoch,
            nonce,
            source,
            policy,
        );
        Self {
            capture,
            paths,
            tool,
            action: action.into(),
            epoch,
            nonce: nonce.into(),
            source: source.into(),
            owner_pid_identity: owner_pid_identity.into(),
            git_common: git_common.into(),
            worktree_identity: worktree_identity.into(),
            git_common_identity: git_common_identity.into(),
            cargo_capsule,
            stage_identity: None,
            stage_resource: None,
            payload_file: None,
            payload_resource: None,
            control_reservation: None,
            staged: None,
            old: None,
            journal: None,
            committed: false,
            commit_decided: false,
            control_digest: String::new(),
        }
    }
    pub fn prepare_execution(&mut self) -> io::Result<File> {
        validate_path(&self.paths.root, &self.paths.canonical_rel, true)?;
        self.cargo_capsule.prepare(&self.tool)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.paths.stage)?;
        let opened = file.metadata()?;
        self.stage_identity = Some((opened.dev(), opened.ino()));
        self.stage_resource = Some(crate::native_resources::PreparedFile::observe(
            &self.paths.stage,
            &file,
        )?);
        fsio::fsync_dir(self.paths.stage.parent().unwrap())?;
        let payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.paths.payload)?;
        self.payload_resource = Some(crate::native_resources::PreparedFile::observe(
            &self.paths.payload,
            &payload,
        )?);
        crate::fsio::sync_file(&payload)?;
        fsio::fsync_dir(&self.paths.owner)?;
        self.payload_file = Some(payload);
        self.control_reservation = Some(crate::reserved_publication::Reserved::prepare(
            &self.paths.owner,
            crate::reserved_publication::CONTROL,
        )?);
        Ok(file)
    }
    pub(crate) fn payload_descriptor(&self) -> Option<&File> {
        self.payload_file.as_ref()
    }
    pub(crate) fn control_binding(&self) -> Option<&crate::native_resources::PreparedFile> {
        self.control_reservation.as_ref().map(|file| &file.binding)
    }
    pub(crate) fn verify_unused_control(&self) -> io::Result<()> {
        if !self.committed
            && let Some(control) = &self.control_reservation
        {
            control.verify_empty()?;
            if fsio::lexists(&self.paths.control_stage) || fsio::lexists(&self.paths.control) {
                return Err(invalid("capture unused control has public alias"));
            }
        }
        Ok(())
    }
    pub(crate) fn launch_resources(
        &self,
        descriptor: &File,
    ) -> io::Result<crate::native_resources::Resources> {
        let capsule = self.cargo_capsule.launch_resource()?;
        let output = crate::native_resources::PreparedFile::observe(&self.paths.stage, descriptor)?;
        if self.stage_identity != Some((output.identity.device, output.identity.inode)) {
            return Err(invalid("capture stdout descriptor changed before launch"));
        }
        if self.stage_resource.as_ref() != Some(&output) {
            return Err(invalid("capture prepared stdout resource changed"));
        }
        let payload = crate::native_resources::PreparedFile::observe(
            &self.paths.payload,
            self.payload_file
                .as_ref()
                .ok_or_else(|| invalid("capture payload descriptor missing"))?,
        )?;
        if self.payload_resource.as_ref() != Some(&payload) {
            return Err(invalid("capture prepared payload resource changed"));
        }
        Ok(crate::native_resources::Resources::captured(
            capsule,
            output,
            payload,
            {
                let control = self
                    .control_reservation
                    .as_ref()
                    .ok_or_else(|| invalid("capture control reservation missing"))?;
                control.verify_empty()?;
                control.binding.clone()
            },
        ))
    }
    /// A partial copy or an unsealed cleanup must retain the exact ActiveV2
    /// owner. A failed child with a sealed capsule terminal is different: its
    /// executable custody has closed even though no output can be committed.
    pub fn execution_custody_incomplete(&self) -> bool {
        self.cargo_capsule.incomplete()
    }
    /// Run has already reaped/drained its session. Capsule cleanup is exact and
    /// cannot remove a replaced executable or authorize an unsuccessful child.
    pub fn finish_execution(&mut self, run: &supervise::Supervised) -> io::Result<()> {
        let staged = Snapshot::read(&self.paths.stage, &[1])?;
        if Some((staged.dev, staged.ino)) != self.stage_identity || staged.mode != 0o600 {
            return Err(invalid("capture output identity changed"));
        }
        fsio::sync_file(
            &OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&self.paths.stage)?,
        )?;
        self.cargo_capsule.finish(&self.tool, run)?;
        let good =
            run.spawned && run.exit_code == 0 && !run.timed_out && run.interrupted_by.is_none();
        self.capture.stdout = fsio::canonical_json(
            &json!({"schema":"kagiroi.build_singleflight.captured_stdout.v1","contract":"BuildSingleflightCapturedStdoutV1","required":true,"path":self.paths.stage_rel,"digest":if good {staged.digest.as_str()} else {""},"byte_len":if good {staged.len} else {0},"complete":good,"release_proof":false}),
        );
        self.capture.producer = fsio::canonical_json(
            &json!({"schema":"kagiroi.build_broker.native_captured_stdout_producer.v1","contract":"KagiroiBrokerCapturedStdoutProducerV1","required":true,"cargo_tool_identity":self.tool.value,"cargo_tool_identity_digest":self.tool.digest,"capsule_terminal_path":self.paths.capsule_terminal,"capsule_terminal_digest":self.cargo_capsule.digest,"absolute_exec":true,"pre_execution_verified":true,"post_execution_verified":true,"complete":good,"acceptance_eligible":false,"release_proof":false}),
        );
        self.staged = Some(staged);
        Ok(())
    }
    fn journal_write(&mut self, next: Value) -> io::Result<()> {
        journal::write(&self.paths.journal, self.journal.as_ref(), &next)?;
        self.journal = Some(next);
        Ok(())
    }
    fn advance(&mut self, state: &str) -> io::Result<()> {
        let mut j = self
            .journal
            .clone()
            .ok_or_else(|| invalid("journal missing"))?;
        j["state"] = json!(state);
        self.journal_write(j)
    }
    fn rollback_evidence(&self, state: &str, complete: bool) -> Value {
        json!({"contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceV1","state":state,"process_custody_root":self.paths.owner.join("native-process-supervision-v1"),"terminal_path":self.paths.owner.join("native-process-supervision-v1/supervision-terminal.json"),"terminal_digest":"","non_custody_cleanup_complete":complete,"complete":complete,"acceptance_eligible":false,"release_proof":false})
    }
    pub fn prepare_publication(&mut self) -> io::Result<()> {
        self.prepare_publication_with(&mut |_| Ok(()))
    }
    fn prepare_publication_with(
        &mut self,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.cargo_capsule.digest.is_empty()
            || serde_json::from_str::<Value>(&self.capture.producer)
                .map_err(|_| invalid("capture producer malformed"))?["complete"]
                != true
        {
            return Err(invalid("capture producer has not completed"));
        }
        let staged = self
            .staged
            .clone()
            .ok_or_else(|| invalid("capture bytes missing"))?;
        if !staged.matches(&self.paths.stage, &[1]) || !self.tool.still_matches() {
            return Err(invalid("capture producer changed before publication"));
        }
        for p in [
            &self.paths.anchor,
            &self.paths.quarantine,
            &self.paths.journal,
            &self.paths.control,
            &self.paths.control_stage,
        ] {
            if fsio::lexists(p) {
                return Err(invalid("capture reserved path exists"));
            }
        }
        crate::native_resources::PreparedFile::observe(
            &self.paths.payload,
            self.payload_file
                .as_ref()
                .ok_or_else(|| invalid("capture payload descriptor missing"))?,
        )?;
        self.old = if fsio::lexists(&self.paths.canonical) {
            Some(Snapshot::read(&self.paths.canonical, &[1])?)
        } else {
            None
        };
        let old = self
            .old
            .as_ref()
            .map(Snapshot::old_state)
            .unwrap_or_else(|| json!({"kind":"absent"}));
        let context = journal::Context {
            paths: &self.paths,
            action: &self.action,
            epoch: self.epoch,
            nonce: &self.nonce,
            pid: i64::from(std::process::id()),
            birth: &self.owner_pid_identity,
            common: &self.git_common,
            worktree_identity: &self.worktree_identity,
            common_identity: &self.git_common_identity,
        };
        let core = context.build(&old, &staged.digest, staged.len)?;
        let identity = fsio::sha256_label(fsio::canonical_json(&core).as_bytes());
        let mut journal = core;
        for (k, v) in [
            (
                "schema",
                json!("kagiroi.build_flight_broker.captured_stdout_journal.v2"),
            ),
            (
                "contract",
                json!("BuildFlightBrokerV1.CapturedStdoutJournalV2"),
            ),
            ("state", json!("preparing")),
            ("transaction_identity", json!(identity)),
            ("terminal_commit_digest", json!("")),
            ("rollback_complete", json!(false)),
            (
                "rollback_owner_evidence",
                self.rollback_evidence("pending", false),
            ),
            ("complete", json!(false)),
            ("acceptance_eligible", json!(false)),
            ("release_proof", json!(false)),
        ] {
            journal[k] = v;
        }
        self.journal_write(journal)?;
        edge("journal_preparing")?;
        // Keep failure receipts attached to the prepared journal even if a
        // later copy/link/rename fails before the success-only commit frontier.
        let mut early: Value = serde_json::from_str(&self.capture.transaction)
            .map_err(|_| invalid("capture transaction malformed"))?;
        for (key, value) in [
            ("state", json!("preparing")),
            ("stage_path", json!(self.paths.stage_rel)),
            (
                "old_state",
                self.old
                    .as_ref()
                    .map(Snapshot::old_state)
                    .unwrap_or_else(|| json!({"kind":"absent"})),
            ),
            ("rollback_anchor_path", json!(self.paths.anchor_rel)),
            ("quarantine_path", json!(self.paths.quarantine_rel)),
            ("journal_path", json!(self.paths.journal)),
            ("terminal_commit_path", json!(self.paths.control)),
            ("transaction_identity", json!(identity)),
            ("staged_digest", json!(staged.digest)),
            ("staged_byte_len", json!(staged.len)),
            ("rollback_complete", json!(false)),
            (
                "rollback_owner_evidence",
                self.rollback_evidence("pending", false),
            ),
        ] {
            early[key] = value;
        }
        self.capture.transaction = fsio::canonical_json(&early);
        let mut source = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.paths.stage)?;
        let opened = source.metadata()?;
        if (opened.dev(), opened.ino()) != (staged.dev, staged.ino) {
            return Err(invalid("capture stage replaced during open"));
        }
        let mut immutable = self
            .payload_file
            .as_ref()
            .ok_or_else(|| invalid("capture payload descriptor missing"))?
            .try_clone()?;
        let reserved =
            crate::native_resources::PreparedFile::observe(&self.paths.payload, &immutable)?;
        io::copy(&mut source, &mut immutable)?;
        crate::fsio::sync_file(&immutable)?;
        fsio::fsync_dir(&self.paths.owner)?;
        let payload = Snapshot::read(&self.paths.payload, &[1])?;
        if payload.digest != staged.digest
            || payload.len != staged.len
            || (payload.dev, payload.ino) == (staged.dev, staged.ino)
            || (payload.dev, payload.ino) != (reserved.identity.device, reserved.identity.inode)
            || !staged.matches(&self.paths.stage, &[1])
        {
            return Err(invalid("immutable capture copy mismatch"));
        }
        edge("payload_copied")?;
        if let Some(old) = &self.old {
            fs::hard_link(&self.paths.canonical, &self.paths.anchor)?;
            if !old.matches(&self.paths.anchor, &[2]) || !old.matches(&self.paths.canonical, &[2]) {
                return Err(invalid("capture preimage changed"));
            }
        }
        fsio::fsync_dir(self.paths.canonical.parent().unwrap())?;
        self.advance("prepared")?;
        edge("anchor_prepared")?;
        self.verify_preimage()?;
        if !staged.matches(&self.paths.stage, &[1]) {
            return Err(invalid("capture stage changed"));
        }
        fs::rename(&self.paths.stage, &self.paths.canonical)?;
        fsio::fsync_dir(self.paths.canonical.parent().unwrap())?;
        if !staged.matches(&self.paths.canonical, &[1]) {
            return Err(invalid("capture publication changed"));
        }
        self.advance("published")?;
        edge("canonical_published")?;
        let mut stdout: Value = serde_json::from_str(&self.capture.stdout)
            .map_err(|_| invalid("capture JSON invalid"))?;
        stdout["path"] = json!(self.paths.payload);
        self.capture.stdout = fsio::canonical_json(&stdout);
        let core = journal::core(self.journal.as_ref().unwrap())?;
        self.capture.transaction =
            fsio::canonical_json(&transaction_contract(&self.paths, &core, &json!(identity)));
        Ok(())
    }
    fn verify_preimage(&self) -> io::Result<()> {
        match &self.old {
            Some(old)
                if old.matches(&self.paths.canonical, &[2])
                    && old.matches(&self.paths.anchor, &[2]) =>
            {
                Ok(())
            }
            None if !fsio::lexists(&self.paths.canonical) && !fsio::lexists(&self.paths.anchor) => {
                Ok(())
            }
            _ => Err(invalid("capture preimage no longer matches")),
        }
    }
    pub fn commit(
        &mut self,
        result_digest: &str,
        publication_digest: &str,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.commit_with(result_digest, publication_digest, fence, &mut |_| Ok(()))
    }
    fn commit_with(
        &mut self,
        result_digest: &str,
        publication_digest: &str,
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        fence()?;
        let staged = self
            .staged
            .as_ref()
            .ok_or_else(|| invalid("staged identity missing"))?
            .clone();
        let payload = Snapshot::read(&self.paths.payload, &[1])?;
        if payload.digest != staged.digest || payload.len != staged.len {
            return Err(invalid("immutable payload changed"));
        }
        let result = self.paths.owner.join("result.json");
        let publication = self.paths.owner.join("publication.json");
        if format!("sha256:{}", fsio::hash_file(&result)?) != result_digest
            || format!("sha256:{}", fsio::hash_file(&publication)?) != publication_digest
        {
            return Err(invalid("capture provisional binding changed"));
        }
        let r: Value =
            serde_json::from_slice(&fsio::stable_read(&result, 16 << 20, &[1], Some(0o600))?)
                .map_err(|_| invalid("capture result malformed"))?;
        let p: Value = serde_json::from_slice(&fsio::stable_read(
            &publication,
            16 << 20,
            &[1],
            Some(0o600),
        )?)
        .map_err(|_| invalid("capture publication malformed"))?;
        if r["schema"] != "kagiroi.build_flight_broker.v1"
            || r["status"] != "done"
            || r["blocked"] != false
            || r["publication_complete"] != false
            || r["acceptance_eligible"] != false
            || r["release_proof"] != false
            || r["action_identity"]["digest"] != self.action
            || r["source_generation"]["before"] != self.source
            || r["source_generation"]["after"] != self.source
            || r["captured_stdout_v1"]
                != serde_json::from_str::<Value>(&self.capture.stdout)
                    .map_err(|_| invalid("capture JSON malformed"))?
            || r["captured_stdout_producer_v1"]
                != serde_json::from_str::<Value>(&self.capture.producer)
                    .map_err(|_| invalid("producer JSON malformed"))?
            || r["captured_stdout_transaction_v2"]
                != serde_json::from_str::<Value>(&self.capture.transaction)
                    .map_err(|_| invalid("transaction JSON malformed"))?
            || p["schema"] != "kagiroi.build_flight_broker.publication.v2"
            || p["role"] != "provisional"
            || p["complete"] != false
            || p["acceptance_eligible"] != false
            || p["release_proof"] != false
            || p["action_id"] != self.action
            || p["lease_epoch"] != self.epoch
            || p["owner_nonce"] != self.nonce
            || p["source_generation"] != self.source
            || p["result_path"] != result.to_string_lossy().as_ref()
            || p["result_digest"] != result_digest
        {
            return Err(invalid(
                "capture provisional artifact set is not a successful bound owner",
            ));
        }
        fsio::fsync_dir(&self.paths.owner)?;
        let transaction_digest = fsio::sha256_label(self.capture.transaction.as_bytes());
        let terminal = json!({"schema":"kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2","contract":"BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2","state":"committed","transaction_identity":self.transaction_identity(),"transaction_digest":transaction_digest,
            "result_path":result,"result_digest":result_digest,"publication_path":publication,"publication_digest":publication_digest,"immutable_payload_path":self.paths.payload,"immutable_payload_digest":staged.digest,"immutable_payload_byte_len":staged.len,"journal_path":self.paths.journal,"complete":true,"acceptance_eligible":false,"release_proof":false});
        fence()?;
        self.control_digest = self
            .control_reservation
            .as_ref()
            .ok_or_else(|| invalid("capture control reservation missing"))?
            .publish_control(
                &self.paths.owner,
                &self.paths.control_stage,
                &json_bytes(&terminal),
                fence,
            )?;
        let mut j = self
            .journal
            .clone()
            .ok_or_else(|| invalid("capture journal missing"))?;
        j["state"] = json!("commit_ready");
        j["terminal_commit_digest"] = json!(self.control_digest);
        j["transaction_digest"] = json!(transaction_digest);
        j["result_digest"] = json!(result_digest);
        j["publication_digest"] = json!(publication_digest);
        let control_file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.paths.control_stage)?;
        j["terminal_commit_file"] =
            serde_json::to_value(crate::native_resources::PreparedFile::observe_existing(
                &self.paths.control_stage,
                &control_file,
            )?)
            .map_err(io::Error::other)?;
        journal::write_guarded(&self.paths.journal, self.journal.as_ref(), &j, fence)?;
        self.journal = Some(j);
        // This is the irreversible commit decision. Later failures preserve it
        // and the active owner for recovery; they must never restore a preimage.
        self.commit_decided = true;
        edge("decision_durable")?;
        self.journal = Some(commit::finish_with(
            &self.paths,
            self.journal.as_ref().unwrap(),
            &staged,
            self.stage_resource
                .as_ref()
                .ok_or_else(|| invalid("capture stage resource missing"))?,
            self.payload_resource
                .as_ref()
                .ok_or_else(|| invalid("capture payload resource missing"))?,
            fence,
            &mut || Ok(()),
            edge,
        )?);
        self.committed = true;
        Ok(())
    }
    pub fn transaction_identity(&self) -> &str {
        self.journal
            .as_ref()
            .and_then(|j| j["transaction_identity"].as_str())
            .unwrap_or("")
    }
    pub fn control_reference(&self) -> Value {
        if self.committed {
            json!({"required":true,"path":self.paths.control,"digest":self.control_digest,"transaction_identity":self.transaction_identity()})
        } else {
            json!({"required":false,"path":"","digest":"","transaction_identity":""})
        }
    }
    pub fn capsule_reference(&self) -> Value {
        self.cargo_capsule.reference()
    }
    /// Only the current owner may call rollback while holding its exact fence.
    /// A foreign canonical file is preserved, as is the original anchor.
    pub fn rollback(&mut self, custody_digest: &str) -> io::Result<()> {
        if self.committed
            || self.commit_decided
            || fsio::lexists(&self.paths.control)
            || journal::pending_commit(&self.paths.journal)?
        {
            return Err(invalid("committed capture cannot roll back"));
        }
        if self.journal.is_none() {
            // A failed first publication can leave a partial durable write
            // before the in-memory journal is assigned. It still owns a
            // recovery frontier and must not authorize owner retirement.
            if journal::present(&self.paths.journal)? {
                return Err(invalid("capture initial journal publication incomplete"));
            }
            return Ok(());
        }
        let expected_core = journal::core(self.journal.as_ref().unwrap())?;
        if let Some(resumed) = journal::resume(&self.paths.journal, &expected_core, &mut || Ok(()))?
        {
            self.journal = Some(resumed);
        }
        let disk: Value = serde_json::from_slice(&fsio::stable_read(
            &self.paths.journal,
            1 << 20,
            &[1],
            Some(0o600),
        )?)
        .map_err(|_| invalid("rollback journal malformed"))?;
        if matches!(disk["state"].as_str(), Some("commit_ready" | "terminal"))
            || self.journal.as_ref() != Some(&disk)
        {
            return Err(invalid("rollback journal is decided or changed"));
        }
        let staged = self
            .staged
            .as_ref()
            .ok_or_else(|| invalid("rollback stage identity missing"))?;
        let resource = self
            .stage_resource
            .as_ref()
            .ok_or_else(|| invalid("capture stage resource missing"))?;
        let core = journal::core(&disk)?;
        let original = Snapshot::from_old(&core["old_state"])?;
        let declared = Snapshot::from_bound(
            resource,
            core["staged_byte_len"].as_u64().unwrap(),
            core["staged_digest"].as_str().unwrap(),
        )?;
        if original != self.old || declared != *staged {
            return Err(invalid(
                "capture rollback journal and live snapshots disagree",
            ));
        }
        rollback::apply(&self.paths, &self.old, staged, resource, &mut || Ok(()))?;
        let mut j = self.journal.clone().unwrap();
        j["state"] = json!("rolled_back");
        j["rollback_complete"] = json!(true);
        j["complete"] = json!(true);
        let mut evidence = self.rollback_evidence("complete", true);
        evidence["terminal_digest"] = json!(custody_digest);
        j["rollback_owner_evidence"] = evidence.clone();
        self.journal_write(j)?;
        let mut t: Value = serde_json::from_str(&self.capture.transaction)
            .map_err(|_| invalid("transaction JSON invalid"))?;
        t["state"] = json!("rolled_back");
        t["published"] = json!(false);
        t["rollback_complete"] = json!(true);
        t["rollback_anchor_cleanup_complete"] = json!(true);
        t["rollback_owner_evidence"] = evidence;
        t["complete"] = json!(false);
        self.capture.transaction = fsio::canonical_json(&t);
        let mut output: Value = serde_json::from_str(&self.capture.stdout)
            .map_err(|_| invalid("rollback output malformed"))?;
        output["path"] = json!(self.paths.canonical_rel);
        output["complete"] = json!(false);
        output["digest"] = json!("");
        output["byte_len"] = json!(0);
        self.capture.stdout = fsio::canonical_json(&output);
        Ok(())
    }
}

/// The provisional result keeps this transaction unchanged after commit.
/// The terminal control record provides the final durable decision binding.
pub(crate) fn transaction_contract(paths: &Paths, core: &Value, identity: &Value) -> Value {
    json!({"schema":"kagiroi.build_flight_broker.captured_stdout_transaction.v2","contract":"BuildFlightBrokerV1.CapturedStdoutTransactionV2","required":true,"state":"commit_ready","canonical_path":paths.canonical_rel,"immutable_payload_path":paths.payload,"immutable_payload_digest":core["staged_digest"],"stage_path":paths.stage_rel,"old_state":core["old_state"],"rollback_anchor_path":paths.anchor_rel,"quarantine_path":paths.quarantine_rel,"journal_path":paths.journal,"terminal_commit_path":paths.control,"transaction_identity":identity,"terminal_commit_digest":"","staged_digest":core["staged_digest"],"staged_byte_len":core["staged_byte_len"],"published":true,"rollback_complete":false,"rollback_anchor_retained_until_terminal_commit":true,"rollback_anchor_cleanup_complete":false,"rollback_owner_evidence":journal::rollback_evidence(core,false,""),"complete":false,"acceptance_eligible":false,"release_proof":false})
}

/// A verified diagnostic payload. This type carries no acceptance authority.
#[derive(Debug)]
pub struct Verified {
    pub payload_path: PathBuf,
    pub payload_digest: String,
    pub payload_byte_len: u64,
    pub components: Vec<Vec<u8>>,
}

fn keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|o| {
        o.len() == expected.len() && expected.iter().all(|key| o.contains_key(*key))
    })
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
        .and_then(|s| s.strip_prefix("sha256:"))
        .is_some_and(hex64)
}
/// Shared by native owner adoption and the existing xtask Cargo metadata
/// reader. It validates immutable bytes and producer/transaction bindings;
/// no mutable canonical output or stdout text becomes a metadata input.
/// These readers reuse a result now, so the capsule is checked under the
/// checkout's current broker policy.
pub fn validate_bundle(
    root: &Path,
    owner: &Path,
    flight: &Path,
    terminal: &Value,
    result: &Value,
) -> io::Result<Verified> {
    validate_bundle_under(
        root,
        owner,
        flight,
        terminal,
        result,
        crate::native_supervision::PolicyRule::Current,
    )
}

/// [`validate_bundle`] under the policy rule its caller names: a stopped
/// owner's recovery and earlier records check the capsule against the policy
/// the owner's frozen prebound recorded.
pub fn validate_bundle_under(
    root: &Path,
    owner: &Path,
    flight: &Path,
    terminal: &Value,
    result: &Value,
    rule: crate::native_supervision::PolicyRule,
) -> io::Result<Verified> {
    let action = terminal["action_id"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("capture action missing"))?;
    let nonce = terminal["owner_nonce"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("capture nonce missing"))?;
    let epoch = terminal["lease_epoch"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("capture epoch missing"))?;
    let transaction = &result["captured_stdout_transaction_v2"];
    let relative = transaction["canonical_path"]
        .as_str()
        .ok_or_else(|| invalid("capture canonical path missing"))?;
    let paths = Paths::new(root, owner, flight, action, epoch, nonce, relative)?;
    let capture_ref = &terminal["captured_stdout_control_terminal"];
    let capsule_ref = &terminal["wrapper_capsule_custody"];
    if !keys(
        capture_ref,
        &["required", "path", "digest", "transaction_identity"],
    ) || capture_ref["required"] != true
        || capture_ref["path"] != paths.control.to_string_lossy().as_ref()
        || !digest(&capture_ref["digest"])
        || !digest(&capture_ref["transaction_identity"])
        || !keys(
            capsule_ref,
            &["required", "terminal_path", "terminal_digest"],
        )
        || capsule_ref["required"] != true
        || capsule_ref["terminal_path"] != paths.capsule_terminal.to_string_lossy().as_ref()
        || !digest(&capsule_ref["terminal_digest"])
    {
        return Err(invalid("native capture references invalid"));
    }
    let (control_bytes, control) = read_record(&paths.control)?;
    let (capsule_bytes, capsule) = cargo_capsule::validate(
        root,
        owner,
        flight,
        action,
        epoch,
        nonce,
        terminal["source_generation"]
            .as_str()
            .ok_or_else(|| invalid("capture source missing"))?,
        capsule_ref,
        rule,
    )?;
    let (journal_bytes, journal) = read_record(&paths.journal)?;
    journal::require_settled(&paths.journal)?;
    if fsio::sha256_label(&control_bytes) != capture_ref["digest"]
        || fsio::sha256_label(&capsule_bytes) != capsule_ref["terminal_digest"]
    {
        return Err(invalid("capture reference digest mismatch"));
    }
    let tool = &capsule["tool_identity"];
    let producer = &result["captured_stdout_producer_v1"];
    let expected_producer = json!({"schema":"kagiroi.build_broker.native_captured_stdout_producer.v1","contract":"KagiroiBrokerCapturedStdoutProducerV1","required":true,"cargo_tool_identity":tool,"cargo_tool_identity_digest":capsule["tool_identity_digest"],"capsule_terminal_path":paths.capsule_terminal,"capsule_terminal_digest":capsule_ref["terminal_digest"],"absolute_exec":true,"pre_execution_verified":true,"post_execution_verified":true,"complete":true,"acceptance_eligible":false,"release_proof":false});
    if *producer != expected_producer {
        return Err(invalid("native capture producer binding mismatch"));
    }
    let payload = Snapshot::read(&paths.payload, &[1])?;
    if payload.len == 0 || payload.mode != 0o600 {
        return Err(invalid("captured payload is empty or unprotected"));
    }
    if result["captured_stdout_v1"]
        != json!({"schema":"kagiroi.build_singleflight.captured_stdout.v1","contract":"BuildSingleflightCapturedStdoutV1","required":true,"path":paths.payload,"digest":payload.digest,"byte_len":payload.len,"complete":true,"release_proof":false})
    {
        return Err(invalid("native capture immutable payload binding mismatch"));
    }
    let result_path = owner.join("result.json");
    let publication_path = owner.join("publication.json");
    let result_bytes = fsio::stable_read(&result_path, 16 << 20, &[1], Some(0o600))?;
    let publication_bytes = fsio::stable_read(&publication_path, 16 << 20, &[1], Some(0o600))?;
    let actual_result: Value =
        serde_json::from_slice(&result_bytes).map_err(|_| invalid("capture result malformed"))?;
    let result_digest = fsio::sha256_label(&result_bytes);
    let publication_digest = fsio::sha256_label(&publication_bytes);
    if actual_result != *result
        || terminal["owner_artifacts"]["result_digest"] != result_digest
        || terminal["owner_artifacts"]["publication_digest"] != publication_digest
    {
        return Err(invalid("capture result changed or is not terminal bound"));
    }
    if control
        != json!({"schema":"kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2","contract":"BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2","state":"committed","transaction_identity":capture_ref["transaction_identity"],"transaction_digest":fsio::sha256_label(fsio::canonical_json(transaction).as_bytes()),"result_path":result_path,"result_digest":result_digest,"publication_path":publication_path,"publication_digest":publication_digest,"immutable_payload_path":paths.payload,"immutable_payload_digest":payload.digest,"immutable_payload_byte_len":payload.len,"journal_path":paths.journal,"complete":true,"acceptance_eligible":false,"release_proof":false})
    {
        return Err(invalid("native capture commit binding mismatch"));
    }
    let old = &transaction["old_state"];
    if !journal::valid_old(old) {
        return Err(invalid("capture old state invalid"));
    }
    let pending_rollback = json!({"contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceV1","state":"pending","process_custody_root":owner.join("native-process-supervision-v1"),"terminal_path":owner.join("native-process-supervision-v1/supervision-terminal.json"),"terminal_digest":"","non_custody_cleanup_complete":false,"complete":false,"acceptance_eligible":false,"release_proof":false});
    let core =
        journal::core(&journal).map_err(|_| invalid("native capture terminal journal invalid"))?;
    if *transaction != transaction_contract(&paths, &core, &capture_ref["transaction_identity"]) {
        return Err(invalid("native capture transaction contract mismatch"));
    }
    journal::commit_file(&journal)?.identity_at(&paths.control, &[1])?;
    if fsio::sha256_label(fsio::canonical_json(&core).as_bytes())
        != capture_ref["transaction_identity"]
        || journal["schema"] != "kagiroi.build_flight_broker.captured_stdout_journal.v2"
        || journal["contract"] != "BuildFlightBrokerV1.CapturedStdoutJournalV2"
        || journal["transaction_identity"] != capture_ref["transaction_identity"]
        || journal["state"] != "terminal"
        || journal["complete"] != true
        || journal["rollback_complete"] != false
        || journal["acceptance_eligible"] != false
        || journal["release_proof"] != false
        || journal["terminal_commit_digest"] != capture_ref["digest"]
        || journal["rollback_owner_evidence"] != pending_rollback
        || journal["transaction_digest"] != control["transaction_digest"]
        || journal["result_digest"] != control["result_digest"]
        || journal["publication_digest"] != control["publication_digest"]
        || core["action_id"] != action
        || core["lease_epoch"] != epoch
        || core["owner_nonce"] != nonce
        || core["canonical_path"] != relative
        || core["immutable_payload_path"] != paths.payload.to_string_lossy().as_ref()
        || core["journal_path"] != paths.journal.to_string_lossy().as_ref()
        || core["terminal_commit_path"] != paths.control.to_string_lossy().as_ref()
        || core["owner_evidence_root"] != owner.to_string_lossy().as_ref()
        || core["repo_root"] != root.to_string_lossy().as_ref()
        || core["flight_control_root"] != flight.to_string_lossy().as_ref()
        || core["old_state"] != *old
        || core["staged_digest"] != payload.digest
        || core["staged_byte_len"] != payload.len
    {
        return Err(invalid("native capture terminal journal invalid"));
    }
    let common = journal::common_root(root)?;
    let (_, prebound) =
        read_record(&owner.join("native-process-supervision-v1/supervision-prebound.json"))?;
    let birth = prebound["owner_start_token"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("capture owner birth identity missing"))?;
    let worktree_identity = crate::identity::worktree_identity(root);
    let common_identity = crate::identity::git_common_identity(&common);
    let context = journal::Context {
        paths: &paths,
        action,
        epoch,
        nonce,
        pid: result["lease"]["owner_pid"]
            .as_i64()
            .ok_or_else(|| invalid("capture owner PID missing"))?,
        birth,
        common: &common,
        worktree_identity: &worktree_identity,
        common_identity: &common_identity,
    };
    context
        .validate(&journal)
        .map_err(|_| invalid("capture journal derivation or owner identity mismatch"))?;
    if core["owner_pid"] != prebound["owner_pid"]
        || !core["owner_pid"].as_u64().is_some_and(|p| p > 1)
        || result["lease"]["epoch"] != epoch
        || result["lease"]["owner_nonce"] != nonce
        || result["action_identity"]["digest"] != action
        || result["source_generation"]["before"] != terminal["source_generation"]
        || result["source_generation"]["after"] != terminal["source_generation"]
    {
        return Err(invalid(
            "capture journal derivation or owner identity mismatch",
        ));
    }
    for absent in [
        &paths.stage,
        &paths.anchor,
        &paths.quarantine,
        &paths.control_stage,
        &paths.capsule,
        &paths.capsule_dir,
    ] {
        if fsio::lexists(absent) {
            return Err(invalid("native capture cleanup incomplete"));
        }
    }
    // Close same-buffer edges again before returning an immutable payload.
    for (path, bytes) in [
        (&paths.control, &control_bytes),
        (&paths.capsule_terminal, &capsule_bytes),
        (&paths.journal, &journal_bytes),
        (&result_path, &result_bytes),
        (&publication_path, &publication_bytes),
    ] {
        if fsio::stable_read(path, 16 << 20, &[1], Some(0o600))? != *bytes {
            return Err(invalid("native capture changed during validation"));
        }
    }
    Ok(Verified {
        payload_path: paths.payload,
        payload_digest: payload.digest,
        payload_byte_len: payload.len,
        components: vec![control_bytes, capsule_bytes, journal_bytes],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envscan::Env;
    use std::os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    };
    use std::sync::{OnceLock, atomic::AtomicI32};

    use std::io::Write;
    fn put_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .mode(mode)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fsio::fsync_dir(path.parent().ok_or_else(|| invalid("missing parent"))?)
    }

    fn environment() -> Env {
        let home = cargo_tool::account_home().unwrap();
        vec![
            (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
            (
                b"PATH".to_vec(),
                format!("{}:/usr/bin:/bin", home.join(".cargo/bin").display()).into_bytes(),
            ),
            (b"LC_ALL".to_vec(), b"C".to_vec()),
        ]
    }
    fn tool(root: &Path) -> CargoTool {
        static TOOL: OnceLock<CargoTool> = OnceLock::new();
        TOOL.get_or_init(|| {
            CargoTool::discover(root, &environment(), &AtomicI32::new(0))
                .expect("real account Cargo identity")
        })
        .clone()
    }
    fn fixture(preimage: bool) -> (tempfile::TempDir, Session) {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname=\"capture-transaction\"\nversion=\"0.1.0\"\nedition=\"2024\"\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"capture-transaction\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let action = "a".repeat(64);
        let nonce = "b".repeat(64);
        let source = "c".repeat(64);
        let owner = root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(&action)
            .join(format!("1.{nonce}"));
        let flight = root.join(".git/kagiroi/build-broker/flights").join(&action);
        fsio::create_private_dirs(&owner).unwrap();
        fsio::create_private_dirs(&flight).unwrap();
        let paths = Paths::new(
            &root,
            &owner,
            &flight,
            &action,
            1,
            &nonce,
            "out/review/capture/result.json",
        )
        .unwrap();
        validate_path(&root, &paths.canonical_rel, true).unwrap();
        if preimage {
            put_new(&paths.canonical, b"original bytes\n", 0o640).unwrap();
            fs::set_permissions(&paths.canonical, fs::Permissions::from_mode(0o640)).unwrap();
        }
        let mut session = Session::new(
            paths,
            tool(&root),
            &action,
            1,
            &nonce,
            &source,
            &format!("sha256:{}", "d".repeat(64)),
            &"e".repeat(64),
            &root.join(".git"),
            &crate::identity::worktree_identity(&root),
            &crate::identity::git_common_identity(&root.join(".git")),
        );
        let output = session.prepare_execution().unwrap();
        crate::test_files::wait_until_executable(&session.paths.capsule);
        let run = {
            let spawn = supervise::Spawn {
                argv: vec![
                    session.paths.capsule.as_os_str().as_bytes().to_vec(),
                    b"metadata".to_vec(),
                    b"--locked".to_vec(),
                    b"--offline".to_vec(),
                    b"--format-version".to_vec(),
                    b"1".to_vec(),
                ],
                env: environment(),
                cwd: root,
                timeout_secs: Some(30),
                stdout: Some(output),
            };
            supervise::run(&spawn, &AtomicI32::new(0), |_| Ok(()))
        };
        assert_eq!(run.exit_code, 0);
        assert!(!run.timed_out && run.cleanup_complete());
        session.finish_execution(&run).unwrap();
        (temporary, session)
    }
    #[test]
    fn exact_metadata_grammar_and_output_paths_are_required() {
        let argv = |s: &[&str]| s.iter().map(|s| s.as_bytes().to_vec()).collect::<Vec<_>>();
        assert!(authorized_command(&argv(&[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1"
        ])));
        for command in [
            vec![
                "cargo",
                "metadata",
                "--manifest-path",
                "other/Cargo.toml",
                "--locked",
                "--offline",
                "--format-version",
                "1",
            ],
            vec![
                "cargo",
                "metadata",
                "--offline",
                "--locked",
                "--format-version",
                "1",
            ],
            vec!["cargo", "metadata", "--offline", "--format-version", "1"],
            vec![
                "cargo",
                "metadata",
                "--locked",
                "--offline",
                "--format-version",
                "1",
                "--no-deps",
            ],
            vec![
                "/tmp/cargo",
                "metadata",
                "--locked",
                "--offline",
                "--format-version",
                "1",
            ],
        ] {
            assert!(!authorized_command(&argv(&command)));
        }
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for path in [
            "/tmp/a",
            "out/a",
            "out/review/../a",
            "out//review/a",
            "out/review/a\n",
            "out/review/./a",
        ] {
            assert!(validate_path(&root, path, false).is_err());
        }
        fs::create_dir(root.join("out")).unwrap();
        symlink("/tmp", root.join("out/review")).unwrap();
        assert!(validate_path(&root, "out/review/escape", true).is_err());
    }

    #[test]
    fn the_output_leaf_must_be_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("out/review/capture")).unwrap();
        let target = root.join("elsewhere.json");
        fs::write(&target, b"{}\n").unwrap();
        symlink(&target, root.join("out/review/capture/link.json")).unwrap();
        symlink(
            root.join("missing.json"),
            root.join("out/review/capture/dangling.json"),
        )
        .unwrap();
        fs::create_dir(root.join("out/review/capture/dir.json")).unwrap();
        for leaf in ["link.json", "dangling.json", "dir.json"] {
            let relative = format!("out/review/capture/{leaf}");
            assert!(validate_path(&root, &relative, false).is_err(), "{leaf}");
            assert!(validate_path(&root, &relative, true).is_err(), "{leaf}");
        }
        assert_eq!(fs::read(&target).unwrap(), b"{}\n");
        fs::write(root.join("out/review/capture/data.json"), b"old").unwrap();
        assert_eq!(
            validate_path(&root, "out/review/capture/data.json", false).unwrap(),
            root.join("out/review/capture/data.json")
        );
        assert_eq!(
            validate_path(&root, "out/review/new/data.json", true).unwrap(),
            root.join("out/review/new/data.json")
        );
        assert!(root.join("out/review/new").is_dir());
        assert!(!root.join("out/review/new/data.json").exists());
    }

    #[test]
    fn every_precommit_capture_frontier_restores_the_exact_preimage() {
        for preimage in [false, true] {
            for stop in [
                "journal_preparing",
                "payload_copied",
                "anchor_prepared",
                "canonical_published",
            ] {
                let (_temporary, mut session) = fixture(preimage);
                let original =
                    preimage.then(|| Snapshot::read(&session.paths.canonical, &[1]).unwrap());
                let stage_bytes = fs::read(&session.paths.stage).unwrap();
                let payload = session.paths.payload.clone();
                let fail = session.prepare_publication_with(&mut |edge| {
                    if edge != stop {
                        return Ok(());
                    }
                    if edge == "journal_preparing" {
                        fs::write(&payload, &stage_bytes[..stage_bytes.len() / 2]).unwrap();
                    }
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture publication interruption",
                    ))
                });
                assert_eq!(fail.unwrap_err().kind(), io::ErrorKind::Interrupted);
                let partial = fs::read(&payload).unwrap();
                session
                    .rollback(&format!("sha256:{}", "e".repeat(64)))
                    .unwrap();
                if let Some(old) = original {
                    assert!(old.matches(&session.paths.canonical, &[1]), "{stop}");
                } else {
                    assert!(!fsio::lexists(&session.paths.canonical), "{stop}");
                }
                assert_eq!(
                    fs::read(&payload).unwrap(),
                    partial,
                    "partial payload is retained"
                );
                let output = if session.paths.stage.exists() {
                    &session.paths.stage
                } else {
                    &session.paths.quarantine
                };
                assert_eq!(fs::read(output).unwrap(), stage_bytes, "{stop}");
                assert_eq!(session.journal.as_ref().unwrap()["state"], "rolled_back");
            }
        }
    }

    #[test]
    fn interrupted_rollback_reenters_each_link_and_rename_edge() {
        for preimage in [false, true] {
            for stop in [
                "captured_quarantined",
                "canonical_restored",
                "restoration_verified",
            ] {
                let (_temporary, mut session) = fixture(preimage);
                let original =
                    preimage.then(|| Snapshot::read(&session.paths.canonical, &[1]).unwrap());
                session.prepare_publication().unwrap();
                let interrupted = rollback::apply_with(
                    &session.paths,
                    &session.old,
                    session.staged.as_ref().unwrap(),
                    session.stage_resource.as_ref().unwrap(),
                    &mut || Ok(()),
                    &mut |edge| {
                        if edge == stop {
                            Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "fixture rollback interruption",
                            ))
                        } else {
                            Ok(())
                        }
                    },
                );
                assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
                session
                    .rollback(&format!("sha256:{}", "e".repeat(64)))
                    .unwrap();
                if let Some(old) = original {
                    assert!(old.matches(&session.paths.canonical, &[1]));
                } else {
                    assert!(!session.paths.canonical.exists());
                }
                assert!(
                    session
                        .staged
                        .as_ref()
                        .unwrap()
                        .matches(&session.paths.quarantine, &[1])
                );
            }
        }
        let (_temporary, mut session) = fixture(true);
        session
            .prepare_publication_with(&mut |edge| {
                if edge == "anchor_prepared" {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture preparing interruption",
                    ))
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        rollback::apply_with(
            &session.paths,
            &session.old,
            session.staged.as_ref().unwrap(),
            session.stage_resource.as_ref().unwrap(),
            &mut || Ok(()),
            &mut |edge| {
                if edge == "unused_anchor_retired" {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture anchor interruption",
                    ))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        session
            .rollback(&format!("sha256:{}", "e".repeat(64)))
            .unwrap();
        assert!(
            session
                .old
                .as_ref()
                .unwrap()
                .matches(&session.paths.canonical, &[1])
        );
    }
    #[test]
    fn rollback_restores_original_bytes_mode_and_inode_and_handles_absent_preimage() {
        for present in [true, false] {
            let (_temporary, mut s) = fixture(present);
            let before = present.then(|| Snapshot::read(&s.paths.canonical, &[1]).unwrap());
            s.prepare_publication().unwrap();
            let captured = fs::read(&s.paths.canonical).unwrap();
            assert!(serde_json::from_slice::<Value>(&captured).is_ok());
            assert_ne!(
                fsio::device_inode(&s.paths.canonical).unwrap(),
                fsio::device_inode(&s.paths.payload).unwrap()
            );
            s.rollback(&format!("sha256:{}", "f".repeat(64))).unwrap();
            if let Some(before) = before {
                assert!(before.matches(&s.paths.canonical, &[1]));
                assert_eq!(fs::read(&s.paths.canonical).unwrap(), b"original bytes\n");
            } else {
                assert!(!fsio::lexists(&s.paths.canonical));
            }
            assert_eq!(fs::read(&s.paths.quarantine).unwrap(), captured);
            assert_eq!(s.journal.as_ref().unwrap()["state"], "rolled_back");
            assert_eq!(
                serde_json::from_str::<Value>(&s.capture.stdout).unwrap()["complete"],
                false
            );
            assert!(!fsio::lexists(&s.paths.anchor));
        }
    }
    #[test]
    fn rollback_preserves_foreign_output_and_original_anchor() {
        let (_temporary, mut s) = fixture(true);
        s.prepare_publication().unwrap();
        fs::remove_file(&s.paths.canonical).unwrap();
        put_new(&s.paths.canonical, b"foreign writer\n", 0o600).unwrap();
        assert!(s.rollback(&format!("sha256:{}", "f".repeat(64))).is_err());
        assert_eq!(fs::read(&s.paths.canonical).unwrap(), b"foreign writer\n");
        assert_eq!(fs::read(&s.paths.anchor).unwrap(), b"original bytes\n");
        assert_eq!(s.journal.as_ref().unwrap()["state"], "published");
    }
    #[test]
    fn an_unfinished_first_journal_is_not_an_absent_transaction() {
        for frontier in ["write", "stage", "destination"] {
            let (temporary, mut s) = fixture(true);
            let original = Snapshot::read(&s.paths.canonical, &[1]).unwrap();
            let file = match frontier {
                "destination" => s.paths.journal.clone(),
                suffix => s.paths.journal.with_file_name(format!(
                    ".{}.{suffix}",
                    s.paths.journal.file_name().unwrap().to_str().unwrap()
                )),
            };
            let partial = b"{\"incomplete_initial_write\":";
            put_new(&file, partial, 0o600).unwrap();
            assert!(s.prepare_publication().is_err());
            assert!(s.journal.is_none());
            let outcome = s.rollback(&format!("sha256:{}", "f".repeat(64)));
            if outcome.is_ok() {
                let path = temporary.keep();
                panic!(
                    "unfinished {frontier} was treated as no transaction; retained fixture={}",
                    path.display()
                );
            }
            assert_eq!(fs::read(&file).unwrap(), partial);
            assert_eq!(Snapshot::read(&s.paths.canonical, &[1]).unwrap(), original);
            assert!(fs::read(&s.paths.payload).unwrap().is_empty());
        }
    }
    #[test]
    fn durable_commit_ready_forbids_rollback_even_after_lost_in_memory_state() {
        let (_temporary, mut s) = fixture(true);
        s.prepare_publication().unwrap();
        let mut decided = s.journal.clone().unwrap();
        decided["state"] = json!("commit_ready");
        // Model a crash after durable decision but before updating the owner
        // process's in-memory flag. No foreign file or old owner is adopted.
        fs::write(&s.paths.journal, json_bytes(&decided)).unwrap();
        File::open(&s.paths.journal).unwrap().sync_all().unwrap();
        fsio::fsync_dir(&s.paths.flight).unwrap();
        let canonical = fs::read(&s.paths.canonical).unwrap();
        assert!(!s.commit_decided && !s.committed);
        assert!(s.rollback(&format!("sha256:{}", "f".repeat(64))).is_err());
        assert_eq!(fs::read(&s.paths.canonical).unwrap(), canonical);
        assert_eq!(fs::read(&s.paths.anchor).unwrap(), b"original bytes\n");
    }
    fn provisional(session: &mut Session) -> (String, String) {
        session.prepare_publication().unwrap();
        let result = json!({"schema":"kagiroi.build_flight_broker.v1","status":"done","blocked":false,"publication_complete":false,"acceptance_eligible":false,"release_proof":false,"action_identity":{"digest":session.action},"source_generation":{"before":session.source,"after":session.source},"captured_stdout_v1":serde_json::from_str::<Value>(&session.capture.stdout).unwrap(),"captured_stdout_producer_v1":serde_json::from_str::<Value>(&session.capture.producer).unwrap(),"captured_stdout_transaction_v2":serde_json::from_str::<Value>(&session.capture.transaction).unwrap()});
        let bytes = json_bytes(&result);
        let result_digest = fsio::sha256_label(&bytes);
        put_new(&session.paths.owner.join("result.json"), &bytes, 0o600).unwrap();
        let publication = json!({"schema":"kagiroi.build_flight_broker.publication.v2","role":"provisional","complete":false,"acceptance_eligible":false,"release_proof":false,"action_id":session.action,"lease_epoch":session.epoch,"owner_nonce":session.nonce,"source_generation":session.source,"result_path":session.paths.owner.join("result.json"),"result_digest":result_digest});
        let bytes = json_bytes(&publication);
        let publication_digest = fsio::sha256_label(&bytes);
        put_new(&session.paths.owner.join("publication.json"), &bytes, 0o600).unwrap();
        (result_digest, publication_digest)
    }

    #[test]
    fn interrupted_commit_resumes_each_edge_and_never_restores_the_preimage() {
        for present in [false, true] {
            let mut stops = vec![
                "decision_durable",
                "control_linked",
                "control_stage_retired",
                "journal_terminal",
            ];
            if present {
                stops.push("preimage_anchor_retired");
            }
            for stop in stops {
                let (_temporary, mut session) = fixture(present);
                let (result, publication) = provisional(&mut session);
                let canonical = Snapshot::read(&session.paths.canonical, &[1]).unwrap();
                let failed =
                    session.commit_with(&result, &publication, &mut || Ok(()), &mut |edge| {
                        if edge == stop {
                            Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "fixture commit interruption",
                            ))
                        } else {
                            Ok(())
                        }
                    });
                assert_eq!(
                    failed.unwrap_err().kind(),
                    io::ErrorKind::Interrupted,
                    "{present}/{stop}"
                );
                assert!(
                    session
                        .rollback(&format!("sha256:{}", "e".repeat(64)))
                        .is_err()
                );
                let expected = journal::frontier(&session.paths.journal).unwrap();
                let terminal = commit::finish(
                    &session.paths,
                    &expected,
                    &canonical,
                    session.stage_resource.as_ref().unwrap(),
                    session.payload_resource.as_ref().unwrap(),
                    &mut || Ok(()),
                    &mut || Ok(()),
                )
                .unwrap();
                assert_eq!(terminal["state"], "terminal");
                assert!(canonical.matches(&session.paths.canonical, &[1]));
                assert!(!session.paths.anchor.exists());
                assert!(!session.paths.control_stage.exists());
                assert_eq!(
                    fsio::sha256_label(
                        &fs::read(&session.paths.owner.join("result.json")).unwrap()
                    ),
                    result
                );
                assert_eq!(
                    fsio::sha256_label(
                        &fs::read(&session.paths.owner.join("publication.json")).unwrap()
                    ),
                    publication
                );
            }
        }
    }

    #[test]
    fn changed_stage_or_invalid_provisional_records_never_commit() {
        let (_temporary, mut s) = fixture(true);
        fs::write(&s.paths.stage, b"changed child output").unwrap();
        assert!(s.prepare_publication().is_err());
        assert_eq!(fs::read(&s.paths.canonical).unwrap(), b"original bytes\n");
        let (_temporary, mut s) = fixture(true);
        s.prepare_publication().unwrap();
        let bytes = b"{}\n";
        put_new(&s.paths.owner.join("result.json"), bytes, 0o600).unwrap();
        put_new(&s.paths.owner.join("publication.json"), bytes, 0o600).unwrap();
        let d = fsio::sha256_label(bytes);
        assert!(s.commit(&d, &d, &mut || Ok(())).is_err());
        assert!(!s.commit_decided && !s.committed && !fsio::lexists(&s.paths.control));
        s.rollback(&format!("sha256:{}", "f".repeat(64))).unwrap();
        assert_eq!(fs::read(&s.paths.canonical).unwrap(), b"original bytes\n");
        assert_eq!(
            fs::metadata(&s.paths.canonical)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }
}
