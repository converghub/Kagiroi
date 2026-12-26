//! Reader for the native broker's diagnostic session-supervision record.
//! This is an exact producer contract, not a Python-custodian compatibility
//! record. Even a clean record returns only SamePosixSession (never acceptance).

use std::path::Path;

use serde_json::{Value, json};

use crate::{fsio, protected_data as data};
use data::Blob;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainmentScope {
    SamePosixSession,
}

/// Which broker policy a native supervision record is checked against.
/// Every caller names its rule; no caller retries one rule after the other
/// fails, and neither rule is a fallback of the other.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyRule<'a> {
    /// New execution, a live owner closing itself and the reuse of a result
    /// now: the checkout's current `broker-policy.v1.json`.
    Current,
    /// Recovery and retirement of a stopped owner, and earlier records: the
    /// policy that the owner's own prebound recorded. `prebound_digest` is the
    /// digest frozen outside the owner's supervision directory (its ActiveV2
    /// or retirement anchor, or a digest-bound record), never one read from
    /// the supervision terminal being checked.
    Recorded { prebound_digest: &'a str },
}
impl<'a> PolicyRule<'a> {
    /// The recorded rule of the stopped owner that `active` admitted: the
    /// prebound digest its ActiveV2 froze at admission.
    pub fn recorded_for(active: &'a crate::scheduler::Active) -> std::io::Result<Self> {
        Ok(Self::Recorded {
            prebound_digest: frozen_prebound(active)?,
        })
    }

    /// The broker policy digest this rule expects for records of the owner
    /// `(action, epoch, nonce)` below `owner_root`: the current file, or the
    /// `policy_sha256` of the exact frozen prebound.
    pub fn policy_digest(
        &self,
        workspace: &Path,
        owner_root: &Path,
        action: &str,
        epoch: u64,
        nonce: &str,
    ) -> std::io::Result<String> {
        match self {
            Self::Current => Ok(fsio::sha256_label(&fsio::stable_read(
                &workspace.join(crate::policy::POLICY_RELATIVE_PATH),
                4 << 20,
                &[1],
                None,
            )?)),
            Self::Recorded { prebound_digest } => {
                let prebound =
                    crate::native_launch::read_prebound(owner_root, action, epoch, nonce)?;
                if prebound.digest != *prebound_digest {
                    return Err(data::invalid("native_recorded_policy_prebound_mismatch"));
                }
                prebound.json()?["policy_sha256"]
                    .as_str()
                    .filter(|value| value.strip_prefix("sha256:").is_some_and(data::hex64))
                    .map(str::to_owned)
                    .ok_or_else(|| data::invalid("native_recorded_policy_digest_invalid"))
            }
        }
    }
}

/// The prebound digest that `active` froze when it admitted its owner.
pub fn frozen_prebound(active: &crate::scheduler::Active) -> std::io::Result<&str> {
    active.value["process_custody"]["prebound_digest"]
        .as_str()
        .filter(|value| value.strip_prefix("sha256:").is_some_and(data::hex64))
        .ok_or_else(|| data::invalid("native_recorded_policy_prebound_invalid"))
}

pub fn validate(
    workspace: &Path,
    owner_root: &Path,
    terminal_digest: &str,
    action: &str,
    epoch: u64,
    nonce: &str,
) -> Result<ContainmentScope, String> {
    validate_under(
        workspace,
        owner_root,
        terminal_digest,
        action,
        epoch,
        nonce,
        PolicyRule::Current,
    )
}

/// Recovery may retain an observed exit under the exact original prebound.
/// This is an explicit historical check, never a current-policy fallback.
pub(crate) fn validate_historical(
    workspace: &Path,
    owner_root: &Path,
    terminal_digest: &str,
    action: &str,
    epoch: u64,
    nonce: &str,
    frozen_prebound_digest: &str,
) -> Result<ContainmentScope, String> {
    validate_under(
        workspace,
        owner_root,
        terminal_digest,
        action,
        epoch,
        nonce,
        PolicyRule::Recorded {
            prebound_digest: frozen_prebound_digest,
        },
    )
}

/// Validates the record under the rule its caller names.
pub fn validate_under(
    workspace: &Path,
    owner_root: &Path,
    terminal_digest: &str,
    action: &str,
    epoch: u64,
    nonce: &str,
    rule: PolicyRule,
) -> Result<ContainmentScope, String> {
    let frozen = match rule {
        PolicyRule::Current => None,
        PolicyRule::Recorded { prebound_digest } => {
            digest(prebound_digest, "historical native prebound digest")?;
            Some(prebound_digest)
        }
    };
    validate_inner(
        workspace,
        owner_root,
        terminal_digest,
        action,
        epoch,
        nonce,
        frozen,
    )
}

fn validate_inner(
    workspace: &Path,
    owner_root: &Path,
    terminal_digest: &str,
    action: &str,
    epoch: u64,
    nonce: &str,
    frozen_prebound_digest: Option<&str>,
) -> Result<ContainmentScope, String> {
    let root = owner_root.join("native-process-supervision-v1");
    let root_identity = data::Directory::private(&root).map_err(|error| error.to_string())?;
    let terminal_path = root.join("supervision-terminal.json");
    let prebound_path = root.join("supervision-prebound.json");
    let terminal_bytes = read(&terminal_path, Some(0o600))?;
    if format!("sha256:{}", fsio::sha256_hex(&terminal_bytes)) != terminal_digest {
        return Err("native supervision terminal digest mismatch".into());
    }
    let terminal = canonical(&terminal_bytes, "native terminal")?;
    let prebound_bytes = read(&prebound_path, Some(0o600))?;
    if terminal["prebound_digest"] != format!("sha256:{}", fsio::sha256_hex(&prebound_bytes)) {
        return Err("native supervision prebound digest mismatch".into());
    }
    if frozen_prebound_digest.is_some_and(|expected| terminal["prebound_digest"] != expected) {
        return Err("historical native prebound identity mismatch".into());
    }
    let prebound = canonical(&prebound_bytes, "native prebound")?;
    if !data::keys(
        &terminal,
        &[
            "schema",
            "contract",
            "implementation",
            "role",
            "execution_class",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "prebound_digest",
            "launch_record",
            "launch_error",
            "observation_error",
            "leader_pid",
            "leader_start_token",
            "session_id",
            "process_group_id",
            "containment_scope",
            "escape_detected",
            "status",
            "cleanup_complete",
            "member_count",
            "members_terminated",
            "timed_out",
            "interrupted",
            "reason",
            "policy_sha256",
            "lanes",
            "terminal_at",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || !data::keys(
        &prebound,
        &[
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
        ],
    ) {
        return Err("native supervision keyset is invalid".into());
    }
    for record in [&prebound, &terminal] {
        for (key, expected) in [
            ("contract", json!("KagiroiBrokerNativeProcessSupervisionV1")),
            ("implementation", json!("kagiroi-broker")),
            ("role", json!("diagnostic_fallback")),
            ("execution_class", json!("authority-free-local-diagnostic")),
            ("action_id", json!(action)),
            ("lease_epoch", json!(epoch)),
            ("owner_nonce", json!(nonce)),
            ("containment_scope", json!("same_posix_session")),
            ("acceptance_eligible", json!(false)),
            ("release_proof", json!(false)),
        ] {
            if record[key] != expected {
                return Err(format!("native supervision {key} binding is invalid"));
            }
        }
    }
    if epoch == 0
        || prebound["schema"] != "kagiroi.build_broker.native_process_supervision_prebound.v1"
        || terminal["schema"] != "kagiroi.build_broker.native_process_supervision_terminal.v1"
        || prebound["session_leader"] != "wrapped_command"
        || prebound["terminal_path"] != terminal_path.to_string_lossy().as_ref()
        || prebound["policy_sha256"] != terminal["policy_sha256"]
        || terminal["status"] != "terminal_clean"
        || terminal["cleanup_complete"] != true
        || !terminal["launch_error"].is_null()
        || !terminal["observation_error"].is_null()
        || terminal["escape_detected"] != false
        || terminal["member_count"] != 0
        || terminal["members_terminated"].as_u64().is_none()
        || terminal["timed_out"].as_bool().is_none()
        || terminal["interrupted"].as_bool().is_none()
        || !positive_pid(&prebound["owner_pid"])
        || !positive_pid(&terminal["leader_pid"])
        || terminal["session_id"] != terminal["leader_pid"]
        || terminal["process_group_id"] != terminal["leader_pid"]
    {
        return Err("native supervision is not an exact clean session record".into());
    }
    for (record, field) in [
        (&prebound, "/owner_start_token"),
        (&terminal, "/leader_start_token"),
    ] {
        digest(
            record
                .pointer(field)
                .and_then(Value::as_str)
                .ok_or("native process token missing")?,
            "native process birth token",
        )?;
    }
    for (record, field) in [(&prebound, "created_at"), (&terminal, "terminal_at")] {
        if !record[field]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        {
            return Err("native supervision timestamp is missing".into());
        }
    }
    if !terminal["reason"].as_str().is_some_and(|reason| {
        !reason.is_empty()
            && reason.len() <= 128
            && reason.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'.' | b'_' | b':' | b'-')
            })
    }) {
        return Err("native supervision reason is invalid".into());
    }
    let policy_digest = prebound["policy_sha256"]
        .as_str()
        .ok_or("native policy digest missing")?;
    digest(policy_digest, "native policy digest")?;
    if frozen_prebound_digest.is_none() {
        let policy_bytes = read(&workspace.join("xtask/support/broker-policy.v1.json"), None)?;
        if format!("sha256:{}", fsio::sha256_hex(&policy_bytes)) != policy_digest {
            return Err("native supervision policy identity mismatch".into());
        }
    }
    let lanes = terminal["lanes"]
        .as_array()
        .filter(|lanes| lanes.len() == 1)
        .ok_or("native supervision must bind exactly one executed lane")?;
    let lane = &lanes[0];
    if !data::keys(
        lane,
        &[
            "lane",
            "pid",
            "start_token",
            "process_group_id",
            "session_id",
            "exit_code",
        ],
    ) || lane["lane"] != "wrapped_command"
        || lane["pid"] != terminal["leader_pid"]
        || lane["start_token"] != terminal["leader_start_token"]
        || lane["session_id"] != terminal["session_id"]
        || lane["process_group_id"] != terminal["process_group_id"]
        || !lane["exit_code"].as_u64().is_some_and(|code| code <= 255)
    {
        return Err("native supervision wrapped-command binding is invalid".into());
    }
    let launch = crate::native_launch::validate(owner_root, &prebound, &terminal)
        .map_err(|error| error.to_string())?;
    for stage in [
        ".supervision-prebound.stage.json",
        ".supervision-prebound.write.json",
        ".supervision-terminal.stage.json",
        ".supervision-terminal.write.json",
    ] {
        missing(&root.join(stage))?;
    }
    if data::Directory::private(&root).map_err(|error| error.to_string())? != root_identity
        || read(&terminal_path, Some(0o600))? != terminal_bytes
        || read(&prebound_path, Some(0o600))? != prebound_bytes
        || !launch.unchanged()
    {
        return Err("native supervision changed during validation".into());
    }
    Ok(ContainmentScope::SamePosixSession)
}

fn positive_pid(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|pid| pid > 1 && pid <= i32::MAX as u64)
}

fn read(path: &Path, mode: Option<u32>) -> Result<Vec<u8>, String> {
    let parent = if mode == Some(0o600) {
        Some(
            data::Directory::private(path.parent().ok_or("native record parent missing")?)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let blob = Blob::read(path, fsio::MAX_RECEIPT_BYTES, mode).map_err(|e| e.to_string())?;
    if parent
        .as_ref()
        .is_some_and(|directory| !directory.unchanged())
    {
        return Err("native record parent changed during read".into());
    }
    Ok(blob.bytes)
}
fn canonical(bytes: &[u8], label: &str) -> Result<Value, String> {
    let value = data::unique_json(bytes).map_err(|e| format!("{label}: {e}"))?;
    if data::encode(&value) != bytes {
        return Err(format!(
            "{label} is not canonical sorted compact JSON with one trailing newline"
        ));
    }
    Ok(value)
}
fn digest(value: &str, label: &str) -> Result<(), String> {
    if value.strip_prefix("sha256:").is_some_and(data::hex64) {
        Ok(())
    } else {
        Err(format!("{label} is not a canonical SHA-256 digest"))
    }
}
fn missing(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(format!(
            "native supervision publication stage must be absent: {}",
            path.display()
        )),
    }
}
