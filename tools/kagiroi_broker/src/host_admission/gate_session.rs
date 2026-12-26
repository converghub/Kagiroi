//! Bind a direct development gate's POSIX session to its existing ledger
//! reservation while the child is still blocked in pre_exec. The controller
//! and the gate lead different sessions.
use super::*;
use crate::native_launch::{LaunchSigner, verify_signature};

pub(super) fn recovery_scope(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::DevelopmentCycle => Some("original_development_gate_session"),
        Phase::HostGate => Some("original_host_gate_session"),
        _ => None,
    }
}

pub(super) const NONCE_PREFIX: &str = "gate-session-v2-";
const LEGACY_PREFIX: &str = "gate-session-v1-";

pub(super) fn key_id(nonce: &str) -> Option<&str> {
    nonce
        .strip_prefix(NONCE_PREFIX)
        .or_else(|| nonce.strip_prefix(LEGACY_PREFIX))
        .filter(|id| data::hex64(id))
}
const DOMAIN: &[u8] = b"Kagiroi.DevelopmentGateSessionV1\0";

fn name(grant: &Reference) -> String {
    format!("host-admission-child-{}-launch.json", grant.owner.nonce)
}

fn launch_record(
    binding: &Binding,
    grant: &Reference,
    handoff: &data::Blob,
    pid: i32,
    birth: &str,
) -> Value {
    json!({"schema":"kagiroi.host_ram.development_gate_session.v1",
        "active_digest":binding.active_digest,"grant":grant,
        "handoff":{"path":handoff.path,"digest":handoff.digest,"identity":handoff.identity},
        "pid":pid,"start_token":birth,"session_id":pid,"process_group_id":pid,
        "parent_pid":grant.owner.pid,"acceptance_eligible":false,"release_proof":false})
}

pub(super) fn publish(
    binding: &Binding,
    grant: &Reference,
    handoff: &Handoff,
    birth: &hostproc::Observation,
    signer: &mut LaunchSigner,
) -> io::Result<()> {
    if grant.owner.nonce.strip_prefix(NONCE_PREFIX)
        != Some(crate::fsio::sha256_hex(signer.verification_key().as_bytes()).as_str())
        || birth.pid <= 1
        || birth.pid != birth.session_id
        || birth.pid != birth.process_group_id
        || birth.parent_pid != grant.owner.pid as i32
        || birth.terminal_state
        || !handoff.unchanged()
    {
        return Err(invalid("host_admission_gate_session_launch_unbound"));
    }
    let mut value = launch_record(binding, grant, &handoff.blob, birth.pid, &birth.start_token);
    value["verification_key"] = json!(signer.verification_key());
    signer.seal(DOMAIN, &mut value)?;
    persist(&binding.owner_root, &name(grant), &value)
}

/// Return the ledger-bound gate session only after checking its original
/// handoff and the one-time launch signature. An old grant has no such key.
pub(super) fn read(
    binding: &Binding,
    grant: &Reference,
    key: &str,
) -> io::Result<(Vec<data::Blob>, i32, String)> {
    let handoff = data::Blob::read(
        &binding
            .owner_root
            .join("host-admission-handoffs")
            .join(format!("{}.json", grant.grant_id)),
        MAX_HANDOFF,
        Some(0o600),
    )?;
    let expected_handoff = json!({"schema":HANDOFF_SCHEMA,"binding":binding,"grant":grant});
    let launch = data::Blob::read(&binding.owner_root.join(name(grant)), 1 << 20, Some(0o600))?;
    let value = launch.json()?;
    let pid = value["pid"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n > 1)
        .ok_or_else(|| invalid("host_admission_gate_session_pid_invalid"))?;
    let birth = value["start_token"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| data::hex64(s))
        .ok_or_else(|| invalid("host_admission_gate_session_birth_invalid"))?;
    let mut expected = launch_record(binding, grant, &handoff, pid, &format!("sha256:{birth}"));
    let verification_key = if grant.owner.nonce.starts_with(NONCE_PREFIX) {
        let public = value["verification_key"]
            .as_str()
            .filter(|v| v.len() == kagiroi_pqc::PUBLIC_KEY_BYTES * 2)
            .ok_or_else(|| invalid("host_admission_gate_session_key_invalid"))?;
        if crate::fsio::sha256_hex(public.as_bytes()) != key {
            return Err(invalid("host_admission_gate_session_key_unbound"));
        }
        expected["verification_key"] = json!(public);
        expected["signature_algorithm"] = json!(kagiroi_pqc::ALGORITHM);
        public
    } else {
        expected["signature_algorithm"] = json!("ed25519");
        key
    };
    expected["signature"] = value["signature"].clone();
    if key_id(&grant.owner.nonce) != Some(key)
        || handoff.json()? != expected_handoff
        || expected != value
    {
        return Err(invalid("host_admission_gate_session_record_changed"));
    }
    verify_signature(&json!(verification_key), DOMAIN, &value)?;
    Ok((vec![handoff, launch], pid, birth.to_owned()))
}
