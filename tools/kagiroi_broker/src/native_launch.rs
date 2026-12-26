//! Durable identity of the still-gated child. This record authorizes neither
//! workload replay nor acceptance; it is the exact native recovery input.
use crate::{fsio, hostproc, protected_data as data, supervise};
use data::{Blob, Directory};
use kagiroi_pqc::{Keypair, Signer as _, SigningKey};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const CONTRACT: &str = "NativeLaunchV1";
const SIGNATURE_DOMAIN: &[u8] = b"Kagiroi.NativeLaunchV1\0";
/// Never serialized or Debug-printed. The workspace dependency zeroizes the
/// SigningKey on drop; the random seed is zeroized independently.
pub struct LaunchSigner {
    key: Option<SigningKey>,
    verification_key: String,
}
impl LaunchSigner {
    pub fn new() -> io::Result<Self> {
        let mut seed = zeroize::Zeroizing::new([0u8; 32]);
        std::fs::File::open("/dev/urandom")?.read_exact(&mut seed[..])?;
        let key = SigningKey::from_seed((&*seed).into());
        Ok(Self {
            verification_key: hex::encode(key.verifying_key().encode()),
            key: Some(key),
        })
    }
    pub fn verification_key(&self) -> &str {
        &self.verification_key
    }
    pub(crate) fn seal(&mut self, domain: &[u8], record: &mut Value) -> io::Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| data::invalid("native_launch_signer_already_consumed"))?;
        record["signature_algorithm"] = json!(kagiroi_pqc::ALGORITHM);
        let mut message = domain.to_vec();
        message.extend_from_slice(&data::encode(record));
        record["signature"] = json!(hex::encode(key.sign(&message).encode()));
        Ok(())
    }
}
fn verification_key(value: &Value) -> io::Result<crate::record_signature::Key> {
    value
        .as_str()
        .ok_or_else(|| data::invalid("native_launch_verification_key_invalid"))
        .and_then(crate::record_signature::Key::parse)
}
pub(crate) fn verify_signature(
    public_key: &Value,
    domain: &[u8],
    record: &Value,
) -> io::Result<()> {
    let key = verification_key(public_key)?;
    let signature = record["signature"]
        .as_str()
        .ok_or_else(|| data::invalid("native_launch_signature_invalid"))?;
    let mut unsigned = record.clone();
    unsigned
        .as_object_mut()
        .ok_or_else(|| data::invalid("native_launch_record_invalid"))?
        .remove("signature");
    let mut message = domain.to_vec();
    message.extend_from_slice(&data::encode(&unsigned));
    key.verify(
        record["signature_algorithm"].as_str().unwrap_or(""),
        &message,
        signature,
    )
    .map_err(|_| data::invalid("native_launch_signature_mismatch"))
}
const PREBOUND_KEYS: &[&str] = &[
    "schema",
    "contract",
    "implementation",
    "role",
    "execution_class",
    "action_id",
    "lease_epoch",
    "owner_nonce",
    "owner_pid",
    "owner_start_token",
    "containment_scope",
    "session_leader",
    "launch_contract",
    "launch_record_path",
    "launch_timeout_ms",
    "launch_verification_key",
    "policy_sha256",
    "terminal_path",
    "created_at",
    "acceptance_eligible",
    "release_proof",
];

pub fn read_prebound(owner: &Path, action: &str, epoch: u64, nonce: &str) -> io::Result<Blob> {
    let root = path(owner).parent().unwrap().to_path_buf();
    let directory = Directory::private(&root)?;
    let blob = Blob::read(
        &root.join("supervision-prebound.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let value = blob.json()?;
    if !data::keys(&value, PREBOUND_KEYS)
        || blob.bytes != data::encode(&value)
        || value["schema"] != "kagiroi.build_broker.native_process_supervision_prebound.v1"
        || value["contract"] != "KagiroiBrokerNativeProcessSupervisionV1"
        || value["implementation"] != "kagiroi-broker"
        || value["role"] != "diagnostic_fallback"
        || value["execution_class"] != "authority-free-local-diagnostic"
        || value["action_id"] != action
        || !data::hex64(action)
        || value["lease_epoch"] != epoch
        || epoch == 0
        || value["owner_nonce"] != nonce
        || !data::hex64(nonce)
        || !positive_pid(&value["owner_pid"])
        || !digest(&value["owner_start_token"])
        || value["containment_scope"] != "same_posix_session"
        || value["session_leader"] != "wrapped_command"
        || value["launch_contract"] != CONTRACT
        || value["launch_record_path"] != path(owner).to_string_lossy().as_ref()
        || value["launch_timeout_ms"] != supervise::LAUNCH_TIMEOUT_MS
        || !digest(&value["policy_sha256"])
        || value["terminal_path"]
            != root
                .join("supervision-terminal.json")
                .to_string_lossy()
                .as_ref()
        || !value["created_at"].as_str().is_some_and(|s| !s.is_empty())
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || [
            ".supervision-prebound.stage.json",
            ".supervision-prebound.write.json",
        ]
        .iter()
        .any(|name| fsio::lexists(&root.join(name)))
        || !directory.unchanged()
        || !blob.unchanged()
    {
        return Err(data::invalid("native_prebound_binding_invalid"));
    }
    verification_key(&value["launch_verification_key"])?;
    Ok(blob)
}

fn positive_pid(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|pid| pid > 1 && pid <= i32::MAX as u64)
}
fn digest(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.strip_prefix("sha256:").is_some_and(data::hex64))
}
pub fn path(owner: &Path) -> PathBuf {
    owner.join("native-process-supervision-v1/supervision-launch.json")
}
fn stages(owner: &Path) -> [PathBuf; 2] {
    let root = path(owner).parent().unwrap().to_path_buf();
    [
        root.join(".supervision-launch.stage.json"),
        root.join(".supervision-launch.write.json"),
    ]
}
pub fn reference(owner: &Path, required: bool) -> io::Result<Value> {
    if stages(owner).iter().any(|p| fsio::lexists(p)) {
        return Err(data::invalid("native_launch_publication_incomplete"));
    }
    let file = path(owner);
    if !fsio::lexists(&file) && !required {
        return Ok(json!({"required":false,"path":"","digest":""}));
    }
    let blob = Blob::read(&file, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    Ok(json!({"required":true,"path":file,"digest":blob.digest}))
}

pub fn publish(
    owner: &Path,
    birth: &hostproc::Observation,
    expected_prebound_digest: &str,
    resources: &crate::native_resources::Resources,
    signer: &mut LaunchSigner,
) -> io::Result<()> {
    let root = path(owner).parent().unwrap().to_path_buf();
    let directory = Directory::private(&root)?;
    let prebound = Blob::read(
        &root.join("supervision-prebound.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let pre = prebound.json()?;
    if prebound.digest != expected_prebound_digest
        || pre["launch_verification_key"] != signer.verification_key()
        || pre["launch_contract"] != CONTRACT
        || pre["launch_record_path"] != path(owner).to_string_lossy().as_ref()
        || pre["launch_timeout_ms"] != supervise::LAUNCH_TIMEOUT_MS
        || pre["owner_pid"] != std::process::id()
        || pre["owner_start_token"]
            != hostproc::observe(std::process::id() as i32)
                .ok_or_else(|| data::invalid("native_launch_owner_unavailable"))?
                .start_token
        || birth.parent_pid != std::process::id() as i32
        || birth.pid <= 1
        || birth.session_id != birth.pid
        || birth.process_group_id != birth.pid
        || birth.terminal_state
        || hostproc::observe(birth.pid).as_ref() != Some(birth)
    {
        return Err(data::invalid("native_launch_binding_invalid"));
    }
    let resources = crate::native_resources::Resources::from_value(&resources.value(), owner)?;
    resources
        .owner_publications
        .as_ref()
        .ok_or_else(|| data::invalid("native_launch_publication_bindings_missing"))?
        .verify_empty(owner, resources.extra_reservation())?;
    let mut value = json!({
        "schema":"kagiroi.build_broker.native_launch.v1","contract":CONTRACT,
        "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic",
        "action_id":pre["action_id"],"lease_epoch":pre["lease_epoch"],"owner_nonce":pre["owner_nonce"],
        "owner_pid":pre["owner_pid"],"owner_start_token":pre["owner_start_token"],
        "prebound_digest":prebound.digest,"policy_sha256":pre["policy_sha256"],
        "pid":birth.pid,"start_token":birth.start_token,"parent_pid":birth.parent_pid,
        "session_id":birth.session_id,"process_group_id":birth.process_group_id,
        "execution_resources":resources.value(),
        "recorded_at":hostproc::now_utc(),"acceptance_eligible":false,"release_proof":false,
    });
    signer.seal(SIGNATURE_DOMAIN, &mut value)?;
    let [stage, write] = stages(owner);
    fsio::publish_fixed(&path(owner), &stage, &write, &data::encode(&value))?;
    let written = Blob::read(&path(owner), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if written.bytes != data::encode(&value)
        || !written.unchanged()
        || !prebound.unchanged()
        || !directory.unchanged()
    {
        return Err(data::invalid("native_launch_changed_before_grant"));
    }
    Ok(())
}

pub struct Launch {
    pub blob: Blob,
    pub birth: hostproc::Observation,
    pub resources: crate::native_resources::Resources,
}

pub fn read_launch(owner: &Path, prebound: &Blob) -> io::Result<Launch> {
    let pre = prebound.json()?;
    self::reference(owner, true)?;
    if pre["launch_contract"] != CONTRACT
        || pre["launch_record_path"] != path(owner).to_string_lossy().as_ref()
        || pre["launch_timeout_ms"] != supervise::LAUNCH_TIMEOUT_MS
    {
        return Err(data::invalid("native_launch_reference_invalid"));
    }
    let blob = Blob::read(&path(owner), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = blob.json()?;
    if !data::keys(
        &value,
        &[
            "schema",
            "contract",
            "role",
            "execution_class",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "owner_pid",
            "owner_start_token",
            "prebound_digest",
            "policy_sha256",
            "pid",
            "start_token",
            "parent_pid",
            "session_id",
            "process_group_id",
            "execution_resources",
            "recorded_at",
            "signature_algorithm",
            "signature",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || blob.bytes != data::encode(&value)
        || value["schema"] != "kagiroi.build_broker.native_launch.v1"
        || value["contract"] != CONTRACT
        || value["prebound_digest"] != prebound.digest
        || !positive_pid(&value["pid"])
        || !digest(&value["start_token"])
        || value["session_id"] != value["pid"]
        || value["process_group_id"] != value["pid"]
        || value["parent_pid"] != pre["owner_pid"]
        || !value["recorded_at"].as_str().is_some_and(|s| !s.is_empty())
    {
        return Err(data::invalid("native_launch_record_invalid"));
    }
    verify_signature(&pre["launch_verification_key"], SIGNATURE_DOMAIN, &value)?;
    for key in [
        "role",
        "execution_class",
        "action_id",
        "lease_epoch",
        "owner_nonce",
        "owner_pid",
        "owner_start_token",
        "policy_sha256",
        "acceptance_eligible",
        "release_proof",
    ] {
        if value[key] != pre[key] {
            return Err(data::invalid("native_launch_owner_binding_invalid"));
        }
    }
    let birth = hostproc::Observation {
        pid: value["pid"].as_i64().unwrap() as i32,
        start_token: value["start_token"].as_str().unwrap().into(),
        session_id: value["session_id"].as_i64().unwrap() as i32,
        process_group_id: value["process_group_id"].as_i64().unwrap() as i32,
        parent_pid: value["parent_pid"]
            .as_i64()
            .ok_or_else(|| data::invalid("native_launch_parent_invalid"))?
            as i32,
        terminal_state: false,
    };
    if !blob.unchanged() || !prebound.unchanged() {
        return Err(data::invalid("native_launch_changed_during_read"));
    }
    let resources =
        crate::native_resources::Resources::from_value(&value["execution_resources"], owner)?;
    Ok(Launch {
        blob,
        birth,
        resources,
    })
}

pub fn validate(owner: &Path, prebound: &Value, terminal: &Value) -> io::Result<Blob> {
    let pre = read_prebound(
        owner,
        prebound["action_id"].as_str().unwrap_or(""),
        prebound["lease_epoch"].as_u64().unwrap_or(0),
        prebound["owner_nonce"].as_str().unwrap_or(""),
    )?;
    if pre.json()? != *prebound {
        return Err(data::invalid("native_prebound_changed"));
    }
    let launch = read_launch(owner, &pre)?;
    let reference = &terminal["launch_record"];
    if !data::keys(reference, &["required", "path", "digest"])
        || reference != &self::reference(owner, true)?
        || terminal["prebound_digest"] != pre.digest
        || terminal["leader_pid"] != launch.birth.pid
        || terminal["leader_start_token"] != launch.birth.start_token
        || terminal["session_id"] != launch.birth.session_id
        || terminal["process_group_id"] != launch.birth.process_group_id
    {
        return Err(data::invalid("native_launch_terminal_binding_invalid"));
    }
    Ok(launch.blob)
}

/// Validate a completed original owner's publication against the pre-exec
/// signature. Recovery-created failure publications use their separate plan.
pub fn validate_owner_publications(owner: &Path, terminal: &Value) -> io::Result<()> {
    let prebound = read_prebound(
        owner,
        terminal["action_id"].as_str().unwrap_or(""),
        terminal["lease_epoch"].as_u64().unwrap_or(0),
        terminal["owner_nonce"].as_str().unwrap_or(""),
    )?;
    let launch = read_launch(owner, &prebound)?;
    let resources = &launch.resources;
    let publications = resources
        .owner_publications
        .as_ref()
        .ok_or_else(|| data::invalid("native_owner_publications_missing"))?;
    let success = terminal["verdict"]["status"] == "done"
        && terminal["verdict"]["blocked"] == false
        && terminal["verdict"]["exit_code"] == 0;
    resources.check_publication_namespace(owner)?;
    publications.verify_closed(owner, success)?;
    let actual = Blob::read(
        &owner.join("terminal.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if actual.json()? != *terminal {
        return Err(data::invalid("native_owner_terminal_changed"));
    }
    if let Some(control) = &resources.capture_control {
        if success {
            let target = terminal["captured_stdout_control_terminal"]["path"]
                .as_str()
                .ok_or_else(|| data::invalid("native_owner_capture_control_missing"))?;
            let (mask, bytes) = crate::reserved_publication::inspect(
                control,
                &crate::reserved_publication::control_slots(owner, Path::new(target)),
                &[2],
            )?;
            if mask != 2
                || fsio::sha256_label(&bytes)
                    != terminal["captured_stdout_control_terminal"]["digest"]
            {
                return Err(data::invalid("native_owner_capture_control_changed"));
            }
            resources
                .immutable_payload
                .as_ref()
                .ok_or_else(|| data::invalid("native_owner_capture_payload_missing"))?
                .identity_at(&owner.join("captured-stdout.bin"), &[1])?;
        } else {
            let (_, bytes) = crate::reserved_publication::inspect(
                control,
                std::slice::from_ref(&control.path),
                &[1],
            )?;
            if !bytes.is_empty() {
                return Err(data::invalid("native_owner_unused_control_changed"));
            }
        }
    }
    resources.check_publication_namespace(owner)?;
    if !actual.unchanged() || !prebound.unchanged() || !launch.blob.unchanged() {
        return Err(data::invalid("native_owner_publication_inputs_changed"));
    }
    Ok(())
}
