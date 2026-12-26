//! Durable prebuilt publication. The original owner fixes the executable,
//! stamp preimage, terminal bytes and new stamp inode before TerminalV2.
//! Recovery may finish only those bytes after the same terminal is durable.
use super::*;
use crate::{
    native_recovery::publication::{Fixed, Pinned},
    native_resources::PreparedFile,
    protected_data as data,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};

pub const PLAN: &str = "prebuilt-publication-plan.json";
const CONTRACT: &str = "PrebuiltPublicationPlanV1";

fn content(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
fn decode(value: &Value, path: &Path) -> io::Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(value["payload_b64"].as_str().unwrap_or(""))
        .map_err(|_| invalid("prebuilt_publication_payload_invalid"))?;
    if bytes.len() > fsio::MAX_RECEIPT_BYTES || content(path, &bytes) != *value {
        return Err(invalid("prebuilt_publication_payload_binding_invalid"));
    }
    data::unique_json(&bytes)?;
    Ok(bytes)
}
fn old_stamp(path: &Path) -> io::Result<Value> {
    if !fsio::lexists(path) {
        return Ok(Value::Null);
    }
    let (binding, bytes) = read_file(path, 64 << 10)?;
    if binding["identity"]["mode"].as_u64().unwrap_or(0) & 0o7777 != 0o600 {
        return Err(invalid("prebuilt_publication_old_stamp_mode_invalid"));
    }
    data::unique_json(&bytes)?;
    Ok(json!({"binding":binding,"content":content(path,&bytes)}))
}

/// A verified descriptor keeps the hashed executable identity alive. Every
/// edge checks both this descriptor and its current name, including ctime;
/// the final materialization verifier independently hashes the binary again.
struct Binary {
    path: PathBuf,
    file: File,
    binding: Value,
    parents: Vec<Directory>,
}
impl Binary {
    fn open(root: &Path, path: &Path, expected: &Value, deadline: u64) -> io::Result<Self> {
        let (binding, _, file) = read_open_file_until(path, 512 << 20, deadline)?;
        if binding != *expected {
            return Err(invalid("prebuilt_publication_binary_changed"));
        }
        let parents = path
            .ancestors()
            .skip(1)
            .filter(|parent| parent.starts_with(root))
            .map(Directory::protected)
            .collect::<io::Result<Vec<_>>>()?;
        let result = Self {
            path: path.into(),
            file,
            binding,
            parents,
        };
        result.check()?;
        Ok(result)
    }
    fn check(&self) -> io::Result<()> {
        if self.parents.iter().any(|parent| !parent.unchanged()) {
            return Err(invalid("prebuilt_publication_binary_parent_changed"));
        }
        for metadata in [self.file.metadata()?, fs::symlink_metadata(&self.path)?] {
            if !metadata.is_file()
                || metadata.nlink() != 1
                || identity(&metadata) != self.binding["identity"]
            {
                return Err(invalid("prebuilt_publication_binary_changed"));
            }
        }
        Ok(())
    }
}

pub struct Publication {
    root: PathBuf,
    owner: Directory,
    plan: Pinned,
    value: Value,
    stage: PreparedFile,
    terminal: Vec<u8>,
    stamp: Vec<u8>,
    profile: Profile,
    binary: Binary,
    result: Blob,
    deadline: u64,
}
impl Publication {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        producer: &Producer,
        root: &Path,
        source: &str,
        action: &str,
        owner: &Path,
        active_digest: &str,
        terminal: &[u8],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        producer.validate(root, source, action, false)?;
        let directory = Directory::private(owner)?;
        if !active_digest
            .strip_prefix("sha256:")
            .is_some_and(data::hex64)
            || fsio::lexists(&owner.join("terminal.json"))
        {
            return Err(invalid("prebuilt_publication_preparation_frontier_invalid"));
        }
        let terminal_value = data::unique_json(terminal)?;
        let result = owner_result(owner, &terminal_value, source, action)?;
        let epoch = terminal_value["lease_epoch"]
            .as_u64()
            .filter(|x| *x > 0)
            .ok_or_else(|| invalid("prebuilt_publication_epoch_invalid"))?;
        let nonce = terminal_value["owner_nonce"]
            .as_str()
            .filter(|s| data::hex64(s))
            .ok_or_else(|| invalid("prebuilt_publication_nonce_invalid"))?;
        if owner
            != root
                .join("out/run/build-broker/owner-artifacts-v2")
                .join(action)
                .join(format!("{epoch}.{nonce}"))
            || result["command"] != json!(producer.profile.command())
        {
            return Err(invalid("prebuilt_publication_owner_scope_invalid"));
        }
        for path in [
            root.join("out"),
            root.join("out/cargo"),
            root.join(producer.profile.binary())
                .parent()
                .unwrap()
                .to_owned(),
        ] {
            if !fsio::protected_dir(&path) {
                return Err(invalid("prebuilt_producer_directory_invalid"));
            }
        }
        let binary_path = root.join(producer.profile.binary());
        crate::cargo_artifact::detach_from_build(&binary_path)?;
        let (binary, _) = read_file(&binary_path, 512 << 20)?;
        if binary["identity"]["mode"].as_u64().unwrap_or(0) & 0o100 == 0 {
            return Err(invalid("prebuilt_producer_binary_not_executable"));
        }
        let stamp_path = root.join(producer.profile.stamp());
        let before = old_stamp(&stamp_path)?;
        let terminal_path = owner.join("terminal.json");
        let receipt = json!({"schema":producer.profile.stamp_schema(),"contract":producer.profile.stamp_contract(),"source_generation":format!("sha256:{source}"),"binary_path":producer.profile.binary(),"binary_sha256":binary["sha256"],"binary_size":binary["identity"]["size"],"build_action_id":action,"owner_episode_digest":fsio::sha256_label(format!("{action}\0{epoch}\0{nonce}\0").as_bytes()),"child_receipt_digest":format!("sha256:{}",result["child_receipt"]["digest"].as_str().unwrap_or("")),"broker_terminal_path":terminal_path.strip_prefix(root).map_err(|_|invalid("prebuilt_owner_root_mismatch"))?,"broker_terminal_digest":fsio::sha256_label(terminal),"complete":true,"acceptance_eligible":false,"release_proof":false});
        if !data::hex64(action)
            || !data::hex64(source)
            || !data::digest(&receipt["child_receipt_digest"])
        {
            return Err(invalid("prebuilt_producer_identity_invalid"));
        }
        let stamp = bytes(&receipt);
        if stamp.len() > 64 << 10 {
            return Err(invalid("prebuilt_producer_stamp_oversized"));
        }
        let stage_path = root.join(format!("{}.write.{nonce}", producer.profile.stamp()));
        for path in [
            &stage_path,
            &owner.join(PLAN),
            &owner.join(RECORD),
            &owner.join(STAGE),
            &owner.join(LINK_STAGE),
        ] {
            if fsio::lexists(path) {
                return Err(invalid("prebuilt_publication_existing_frontier"));
            }
        }
        fence()?;
        write_new(&stage_path, &stamp)?;
        fsio::fsync_dir(stage_path.parent().unwrap())?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&stage_path)?;
        let stage = PreparedFile::observe_existing(&stage_path, &file)?;
        let value = json!({"schema":"kagiroi.build_broker.prebuilt_publication_plan.v1","contract":CONTRACT,
            "active_digest":active_digest,"source_generation":source,"action_id":action,"lease_epoch":epoch,"owner_nonce":nonce,
            "binary_path":producer.profile.binary(),"binary_binding":binary,"materialization_intent":producer.intent,
            "old_stamp":before,"new_stamp":content(&stamp_path,&stamp),"new_stamp_file":stage,
            "terminal":content(&terminal_path,terminal),"role":"diagnostic_fallback",
            "effect_class":"finish_prebuilt_materialization","authorization_mode":"bound_owner_publication",
            "rollback_posture":"forward_only_after_owner_terminal_preserve_unknown_files",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let mut prepared_fence = || {
            fence()?;
            if !directory.unchanged()
                || read_file(&binary_path, 512 << 20)?.0 != binary
                || old_stamp(&stamp_path)? != before
                || stage.identity_at(&stage_path, &[1])?.size != stamp.len() as u64
                || fsio::stable_read(&stage_path, 64 << 10, &[1], Some(0o600))? != stamp
            {
                return Err(invalid("prebuilt_publication_preparation_changed"));
            }
            Ok(())
        };
        Fixed::new(owner, PLAN)?.publish(&data::encode(&value), &mut prepared_fence)?;
        prepared_fence()?;
        Self::load_until(root, source, action, owner, active_digest, u64::MAX)
    }

    pub fn load(
        root: &Path,
        source: &str,
        action: &str,
        owner: &Path,
        active_digest: &str,
    ) -> io::Result<Self> {
        Self::load_until(root, source, action, owner, active_digest, u64::MAX)
    }
    pub fn load_until(
        root: &Path,
        source: &str,
        action: &str,
        owner: &Path,
        active_digest: &str,
        deadline: u64,
    ) -> io::Result<Self> {
        check_deadline(deadline)?;
        let directory = Directory::private(owner)?;
        let plan = Fixed::new(owner, PLAN)?.pin()?;
        let value = data::unique_json(&plan.bytes)?;
        let profile = Profile::from_binary(&value["binary_path"])?;
        let nonce = value["owner_nonce"]
            .as_str()
            .filter(|s| data::hex64(s))
            .ok_or_else(|| invalid("prebuilt_publication_nonce_invalid"))?;
        let epoch = value["lease_epoch"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("prebuilt_publication_epoch_invalid"))?;
        let stage_path = root.join(format!("{}.write.{nonce}", profile.stamp()));
        let stage = PreparedFile::from_value(&value["new_stamp_file"], &stage_path)?;
        let stamp = decode(&value["new_stamp"], &root.join(profile.stamp()))?;
        let terminal = decode(&value["terminal"], &owner.join("terminal.json"))?;
        let plan_keys = [
            "schema",
            "contract",
            "active_digest",
            "source_generation",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "binary_path",
            "binary_binding",
            "materialization_intent",
            "old_stamp",
            "new_stamp",
            "new_stamp_file",
            "terminal",
            "role",
            "effect_class",
            "authorization_mode",
            "rollback_posture",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ];
        if !data::keys(&value, &plan_keys)
            || value["schema"] != "kagiroi.build_broker.prebuilt_publication_plan.v1"
            || value["contract"] != CONTRACT
            || value["active_digest"] != active_digest
            || value["source_generation"] != source
            || value["action_id"] != action
            || owner
                != root
                    .join("out/run/build-broker/owner-artifacts-v2")
                    .join(action)
                    .join(format!("{epoch}.{nonce}"))
            || value["role"] != "diagnostic_fallback"
            || value["effect_class"] != "finish_prebuilt_materialization"
            || value["authorization_mode"] != "bound_owner_publication"
            || value["rollback_posture"]
                != "forward_only_after_owner_terminal_preserve_unknown_files"
            || value["acceptance_eligible"] != false
            || value["release_proof"] != false
            || value["direct_merge"] != false
            || plan.bytes != data::encode(&value)
        {
            return Err(invalid("prebuilt_publication_plan_invalid"));
        }
        Graph::new(root, false).intent(
            source,
            action,
            profile,
            &value["materialization_intent"],
        )?;
        let terminal_value = data::unique_json(&terminal)?;
        let result = owner_result(owner, &terminal_value, source, action)?;
        let receipt = data::unique_json(&stamp)?;
        if receipt["binary_path"] != profile.binary()
            || receipt["binary_sha256"] != value["binary_binding"]["sha256"]
            || receipt["binary_size"] != value["binary_binding"]["identity"]["size"]
            || receipt["broker_terminal_digest"] != fsio::sha256_label(&terminal)
            || receipt["broker_terminal_path"]
                != owner
                    .join("terminal.json")
                    .strip_prefix(root)
                    .map_err(|_| invalid("prebuilt_owner_root_mismatch"))?
                    .to_string_lossy()
                    .as_ref()
            || receipt["build_action_id"] != action
            || receipt["source_generation"] != format!("sha256:{source}")
            || receipt["owner_episode_digest"]
                != fsio::sha256_label(format!("{action}\0{epoch}\0{nonce}\0").as_bytes())
            || receipt["child_receipt_digest"]
                != format!(
                    "sha256:{}",
                    result["child_receipt"]["digest"].as_str().unwrap_or("")
                )
            || receipt["schema"] != profile.stamp_schema()
            || receipt["contract"] != profile.stamp_contract()
            || !keys(&receipt, PRODUCER_KEYS)
            || receipt["complete"] != true
            || receipt["acceptance_eligible"] != false
            || receipt["release_proof"] != false
            || bytes(&receipt) != stamp
            || terminal_value["lease_epoch"] != epoch
            || terminal_value["owner_nonce"] != nonce
        {
            return Err(invalid("prebuilt_publication_receipt_invalid"));
        }
        if !value["old_stamp"].is_null() {
            let old = &value["old_stamp"];
            let old_bytes = decode(&old["content"], &root.join(profile.stamp()))?;
            if !data::keys(old, &["binding", "content"])
                || !valid_binding(
                    &old["binding"],
                    &root.join(profile.stamp()),
                    &json!(fsio::sha256_label(&old_bytes)),
                    old_bytes.len() as u64,
                )
            {
                return Err(invalid("prebuilt_publication_old_stamp_invalid"));
            }
        }
        let binary = Binary::open(
            root,
            &root.join(profile.binary()),
            &value["binary_binding"],
            deadline,
        )?;
        let observed_result = Blob::read(
            &owner.join("result.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if observed_result.digest != terminal_value["owner_artifacts"]["result_digest"] {
            return Err(invalid("prebuilt_publication_result_changed"));
        }
        let result = Self {
            root: root.into(),
            owner: directory,
            plan,
            value,
            stage,
            terminal,
            stamp,
            profile,
            binary,
            result: observed_result,
            deadline,
        };
        result.inputs_unchanged()?;
        Ok(result)
    }
    pub(crate) fn inputs_unchanged(&self) -> io::Result<()> {
        check_deadline(self.deadline)?;
        self.binary.check()?;
        if !self.owner.unchanged() || !self.plan.unchanged() || !self.result.unchanged() {
            return Err(invalid("prebuilt_publication_inputs_changed"));
        }
        Ok(())
    }
    pub(crate) fn stamp_frontier(&self) -> io::Result<bool> {
        self.inputs_unchanged()?;
        let target = self.root.join(self.profile.stamp());
        if fsio::lexists(&self.stage.path) {
            if [RECORD, STAGE, LINK_STAGE]
                .iter()
                .any(|name| fsio::lexists(&self.owner.path.join(name)))
            {
                return Err(invalid("prebuilt_materialization_before_stamp_publication"));
            }
            self.stage.identity_at(&self.stage.path, &[1])?;
            if !self.stage.directory.unchanged(false)
                || fsio::stable_read(&self.stage.path, 64 << 10, &[1], Some(0o600))? != self.stamp
                || old_stamp(&target)? != self.value["old_stamp"]
            {
                return Err(invalid("prebuilt_publication_stamp_frontier_changed"));
            }
            Ok(false)
        } else {
            self.stage.identity_at(&target, &[1])?;
            if !self.stage.directory.unchanged(false)
                || fsio::stable_read(&target, 64 << 10, &[1], Some(0o600))? != self.stamp
            {
                return Err(invalid("prebuilt_publication_published_stamp_changed"));
            }
            Ok(true)
        }
    }
    pub(crate) fn seal_plan(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.inputs_unchanged()?;
        self.plan.publish(&mut || {
            fence()?;
            self.inputs_unchanged()
        })?;
        self.inputs_unchanged()
    }
    pub(crate) fn reference(&self) -> Value {
        self.plan.reference()
    }
    pub(crate) fn matches_terminal(&self, terminal: &[u8]) -> bool {
        self.terminal == terminal
    }
    pub(crate) fn require_current_closed(&self) -> io::Result<()> {
        self.inputs_unchanged()?;
        if !self.stamp_frontier()? {
            return Err(invalid("prebuilt_publication_stamp_incomplete"));
        }
        let terminal = Blob::read(
            &self.owner.path.join("terminal.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if terminal.bytes != self.terminal {
            return Err(invalid("prebuilt_publication_terminal_changed"));
        }
        snapshot(&self.root, &terminal.path, self.profile)?;
        self.inputs_unchanged()
    }
    pub fn finish(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.finish_with(fence, &mut |_| Ok(()))
    }
    pub(super) fn finish_with(
        &self,
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        self.seal_plan(fence)?;
        let terminal_path = self.owner.path.join("terminal.json");
        let terminal = Blob::read(&terminal_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if terminal.bytes != self.terminal {
            return Err(invalid("prebuilt_publication_terminal_changed"));
        }
        let mut checked = || {
            fence()?;
            self.inputs_unchanged()?;
            if !terminal.unchanged() {
                return Err(invalid("prebuilt_publication_terminal_changed"));
            }
            Ok(())
        };
        checked()?;
        if !self.stamp_frontier()? {
            fs::rename(&self.stage.path, self.root.join(self.profile.stamp()))?;
            fsio::fsync_dir(self.stage.path.parent().unwrap())?;
            edge("stamp_published")?;
        }
        checked()?;
        if !self.stamp_frontier()? {
            return Err(invalid("prebuilt_publication_stamp_incomplete"));
        }
        let (stamp_binding, _) = read_file(&self.root.join(self.profile.stamp()), 64 << 10)?;
        let intent = &self.value["materialization_intent"];
        let materialization = json!({"schema":"kagiroi.build_flight_broker.prebuilt_xtask_materialization.v1","contract":"BuildFlightBrokerV1.PrebuiltXtaskMaterializationV1","generation":intent["generation"],"predecessor":intent["predecessor"],"replacement":intent["replacement"],"producer_receipt":data::unique_json(&self.stamp)?,"binary_binding":self.value["binary_binding"],"stamp_binding":stamp_binding,"complete":true,"acceptance_eligible":false,"release_proof":false});
        let payload = bytes(&materialization);
        if payload.len() > 128 << 10 {
            return Err(invalid("prebuilt_materialization_oversized"));
        }
        Fixed::owner(&self.owner.path, "prebuilt-xtask-materialization")?
            .publish(&payload, &mut checked)?;
        edge("materialization_published")?;
        checked()?;
        snapshot(&self.root, &terminal_path, self.profile)?;
        Ok(())
    }
}
