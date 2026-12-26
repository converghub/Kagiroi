//! A terminal-bound decision precedes removal of the exact original writer.
//! Empty/absent is a resumable state only under that durable decision.
use super::{Claim, data};
use crate::{
    fsio, native_launch,
    native_recovery::publication::Fixed,
    scheduler::{Active, Custody},
};
use data::Blob;
use serde_json::{Value, json};
use std::{fs, io, path::Path};

const PLAN: &str = "development-writer-retirement-plan.json";
const TERMINAL: &str = "development-writer-retirement-terminal.json";
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Metadata,
    Empty,
    Absent,
}
fn state(claim: &Claim) -> io::Result<State> {
    claim.validate()?;
    if !claim.base.unchanged(true) {
        return Err(data::invalid("development_writer_retirement_base_changed"));
    }
    if !fsio::lexists(&claim.directory.path) {
        return Ok(State::Absent);
    }
    if !claim.directory.unchanged(true) {
        return Err(data::invalid(
            "development_writer_retirement_directory_changed",
        ));
    }
    let entries = fs::read_dir(&claim.directory.path)?
        .take(2)
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    match entries.as_slice() {
        [] => Ok(State::Empty),
        [name] if name == "meta.json" => {
            claim.verify_current()?;
            Ok(State::Metadata)
        }
        _ => Err(data::invalid("development_writer_retirement_unknown_entry")),
    }
}

pub(crate) struct Retired {
    plan: Blob,
    pub terminal: Blob,
    claim: Claim,
}
impl Retired {
    pub(crate) fn validate_context(&self, context: &crate::devcycle::Context) -> io::Result<()> {
        self.claim.validate_context(context)?;
        self.require_current_closed()
    }
    pub fn reference(&self) -> Value {
        json!({"path":self.terminal.path,"digest":self.terminal.digest})
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.plan.unchanged()
            || !self.terminal.unchanged()
            || state(&self.claim)? != State::Absent
        {
            return Err(data::invalid("development_writer_retirement_not_closed"));
        }
        Ok(())
    }
}

pub(crate) fn retire(
    active_path: &Path,
    active: &Active,
    terminal: &Blob,
    claim: &Claim,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Retired> {
    if active.custody != Custody::Native
        || active.execution_class != "authority-free-local-diagnostic"
    {
        return Err(data::invalid("development_writer_retirement_class_invalid"));
    }
    claim.validate_active(active)?;
    claim.validate_scheduler_root(active_path)?;
    let owner = &active.owner_evidence_root;
    let prebound =
        native_launch::read_prebound(owner, &active.action, active.epoch, &active.nonce)?;
    if active.value["process_custody"]["prebound_digest"] != prebound.digest {
        return Err(data::invalid(
            "development_writer_retirement_prebound_mismatch",
        ));
    }
    let launch = native_launch::read_launch(owner, &prebound)?;
    launch.resources.validate_active(active)?;
    if launch.resources.development_writer.as_ref() != Some(claim) {
        return Err(data::invalid(
            "development_writer_retirement_unsigned_claim",
        ));
    }
    let value = terminal.json()?;
    if terminal.path != owner.join("terminal.json")
        || value["schema"] != "kagiroi.build_flight_broker.terminal.v2"
        || value["contract"] != "BuildFlightBrokerTerminalV2"
        || value["role"] != "owner"
        || value["action_id"] != active.action
        || value["lease_epoch"] != active.epoch
        || value["owner_nonce"] != active.nonce
        || value["complete"] != true
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
    {
        return Err(data::invalid(
            "development_writer_retirement_terminal_invalid",
        ));
    }
    retire_from_claim(owner, &active.digest, terminal, claim, &mut || {
        fence()?;
        if !terminal.unchanged() || !prebound.unchanged() || !launch.blob.unchanged() {
            return Err(data::invalid(
                "development_writer_retirement_inputs_changed",
            ));
        }
        Ok(())
    })
}
fn plan_value(
    active_digest: &str,
    terminal_path: &Path,
    terminal_digest: &str,
    claim: &Claim,
) -> Value {
    json!({"schema":"kagiroi.build_broker.development_writer_retirement_plan.v1","contract":"DevelopmentWriterRetirementPlanV1",
        "active_digest":active_digest,"owner_terminal":{"path":terminal_path,"digest":terminal_digest},"writer_claim":claim,
        "intent":"retire_exact_original_writer","effect_class":"local_writer_retirement","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}
fn terminal_value(owner: &Path, active_digest: &str, plan: &Value) -> Value {
    json!({"schema":"kagiroi.build_broker.development_writer_retirement_terminal.v1","contract":"DevelopmentWriterRetirementV1",
        "active_digest":active_digest,"plan":{"path":owner.join(PLAN),"digest":fsio::sha256_label(&data::encode(plan))},"owner_terminal":plan["owner_terminal"],
        "state":"original_writer_retired","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}
/// A current effect may traverse empty/absent only after the exact terminal-
/// bound retirement plan exists. Historical readers use their frozen records.
pub(crate) fn verify_current_or_retiring(
    owner: &Path,
    active_digest: &str,
    claim: &Claim,
) -> io::Result<()> {
    if Fixed::new(owner, PLAN)?.candidate()?.is_none() {
        return claim.verify_current();
    }
    let terminal = Blob::read(
        &owner.join("terminal.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    verify_frontier(owner, active_digest, &terminal.digest, claim)
}
/// Verify the current writer or its exact durable retirement frontier without
/// releasing it. Empty/absent never authorizes a new, unplanned retirement.
pub(crate) fn verify_frontier(
    owner: &Path,
    active_digest: &str,
    terminal_digest: &str,
    claim: &Claim,
) -> io::Result<()> {
    let plan = plan_value(
        active_digest,
        &owner.join("terminal.json"),
        terminal_digest,
        claim,
    );
    let saved = Fixed::new(owner, PLAN)?.candidate()?;
    if saved
        .as_ref()
        .is_some_and(|bytes| *bytes != data::encode(&plan))
    {
        return Err(data::invalid("development_writer_retirement_plan_changed"));
    }
    if saved.is_none() {
        claim.verify_current()?;
    }
    let closed = Fixed::new(owner, TERMINAL)?.candidate()?;
    if closed
        .as_ref()
        .is_some_and(|bytes| *bytes != data::encode(&terminal_value(owner, active_digest, &plan)))
        || (closed.is_some() && saved.is_none())
    {
        return Err(data::invalid(
            "development_writer_retirement_terminal_changed",
        ));
    }
    let current = state(claim)?;
    if closed.is_some() && current != State::Absent {
        return Err(data::invalid("development_writer_retirement_resurrected"));
    }
    Ok(())
}
fn retire_from_claim(
    owner: &Path,
    active_digest: &str,
    terminal: &Blob,
    claim: &Claim,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Retired> {
    fence()?;
    let plan_slot = Fixed::new(owner, PLAN)?;
    verify_frontier(owner, active_digest, &terminal.digest, claim)?;
    let value = plan_value(active_digest, &terminal.path, &terminal.digest, claim);
    let bytes = data::encode(&value);
    let final_slot = Fixed::new(owner, TERMINAL)?;
    let final_bytes = data::encode(&terminal_value(owner, active_digest, &value));
    let plan = plan_slot.publish(&bytes, fence)?;
    let mut guarded = || {
        fence()?;
        if !plan.unchanged() || !terminal.unchanged() || !claim.base.unchanged(true) {
            return Err(data::invalid("development_writer_retirement_fence_changed"));
        }
        Ok(())
    };
    for _ in 0..3 {
        guarded()?;
        match state(claim)? {
            State::Metadata => {
                guarded()?;
                claim.verify_current()?;
                fs::remove_file(&claim.metadata.path)?;
                fsio::fsync_dir(&claim.directory.path)?;
            }
            State::Empty => {
                guarded()?;
                if state(claim)? != State::Empty {
                    return Err(data::invalid("development_writer_retirement_empty_changed"));
                }
                fs::remove_dir(&claim.directory.path)?;
                fsio::fsync_dir(&claim.base.path)?;
            }
            State::Absent => {
                let terminal = final_slot.publish(&final_bytes, &mut guarded)?;
                guarded()?;
                let retired = Retired {
                    plan,
                    terminal,
                    claim: claim.clone(),
                };
                retired.require_current_closed()?;
                return Ok(retired);
            }
        }
    }
    Err(data::invalid("development_writer_retirement_incomplete"))
}

#[cfg(test)]
mod tests {
    use super::super::{Context, Writer};
    use super::*;
    fn fixture() -> (tempfile::TempDir, Claim, Blob) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let owner = root.join("owner");
        let writers = root.join("writers");
        fsio::create_private_dirs(&owner).unwrap();
        fsio::create_private_dirs(&writers).unwrap();
        let context = Context {
            workspace: root.clone(),
            artifact: root.join("current"),
            owner_root: owner.clone(),
            action: "a".repeat(64),
            epoch: 1,
            nonce: "b".repeat(64),
            admission_generation: "c".repeat(64),
            owner_episode_digest: format!("sha256:{}", "d".repeat(64)),
            semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
        };
        let identity = crate::hostproc::pid_identity(std::process::id() as i32).unwrap();
        let writer = Writer::acquire(&writers, &context, &"f".repeat(64), &identity).unwrap();
        let claim = writer.claim().unwrap();
        data::write_json(
            &owner.join("terminal.json"),
            &json!({"fixture":"validated-terminal"}),
        )
        .unwrap();
        let terminal = Blob::read(
            &owner.join("terminal.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )
        .unwrap();
        (temp, claim, terminal)
    }
    #[test]
    fn retirement_reenters_after_each_effect_and_preserves_unknown_entries() {
        for stop in [State::Metadata, State::Empty, State::Absent] {
            let (_temp, claim, terminal) = fixture();
            let owner = terminal.path.parent().unwrap();
            let result = retire_from_claim(owner, "active", &terminal, &claim, &mut || {
                if fsio::lexists(&owner.join(PLAN)) && state(&claim)? == stop {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "stop"));
                }
                Ok(())
            });
            assert!(result.is_err());
            let closed =
                retire_from_claim(owner, "active", &terminal, &claim, &mut || Ok(())).unwrap();
            closed.require_current_closed().unwrap();
            let again =
                retire_from_claim(owner, "active", &terminal, &claim, &mut || Ok(())).unwrap();
            assert_eq!(again.terminal.bytes, closed.terminal.bytes);
        }
        let (_temp, claim, terminal) = fixture();
        let owner = terminal.path.parent().unwrap();
        fs::write(claim.directory.path.join("unknown"), b"retain").unwrap();
        assert!(retire_from_claim(owner, "active", &terminal, &claim, &mut || Ok(())).is_err());
        assert_eq!(
            fs::read(claim.directory.path.join("unknown")).unwrap(),
            b"retain"
        );
        assert!(!owner.join(PLAN).exists());
    }
    #[test]
    fn absent_without_plan_and_foreign_replacement_are_not_retirement_success() {
        let (_temp, claim, terminal) = fixture();
        let owner = terminal.path.parent().unwrap();
        fs::rename(
            &claim.directory.path,
            claim.base.path.join("retained-original"),
        )
        .unwrap();
        assert!(retire_from_claim(owner, "active", &terminal, &claim, &mut || Ok(())).is_err());
        fsio::create_private_dirs(&claim.directory.path).unwrap();
        assert!(retire_from_claim(owner, "active", &terminal, &claim, &mut || Ok(())).is_err());
        assert!(claim.directory.path.exists());
        assert!(!owner.join(PLAN).exists());
    }
}
