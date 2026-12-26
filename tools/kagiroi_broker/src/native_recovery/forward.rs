//! Resume an ordinary owner's already observed result. The original wait
//! status, singleflight receipt and native terminal must all agree. Cleanup
//! alone cannot enter this path, and no command is executed by recovery.
use super::{Binding, Cleanup, DEADLINE_MS, publication::Fixed};
use crate::{evidence, fsio, hostproc, protected_data as data, scheduler::Active};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

const PLAN: &str = "recovery-forward-plan.json";
const DIAGNOSTIC: &str = "native-same-posix-session-diagnostic";

pub fn has_frontier(active: &Active) -> bool {
    [
        "result.json",
        ".result.stage.json",
        ".result.write.json",
        "publication.json",
        ".publication.stage.json",
        ".publication.write.json",
        "terminal.json",
        ".terminal.stage.json",
        ".terminal.write.json",
        PLAN,
        ".recovery-forward-plan.json.stage",
        ".recovery-forward-plan.json.write",
    ]
    .iter()
    .any(|name| fsio::lexists(&active.owner_evidence_root.join(name)))
}
fn payload(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
fn decoded(value: &Value, path: &Path) -> io::Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(value["payload_b64"].as_str().unwrap_or(""))
        .map_err(|_| data::invalid("native_recovery_forward_payload_invalid"))?;
    if bytes.len() > fsio::MAX_RECEIPT_BYTES || value != &payload(path, &bytes) {
        return Err(data::invalid(
            "native_recovery_forward_payload_binding_invalid",
        ));
    }
    Ok(bytes)
}

pub struct Forward {
    root: Directory,
    plan: Value,
    result: Vec<u8>,
    publication: Vec<u8>,
    diagnostic: Option<Vec<u8>>,
    terminal: Vec<u8>,
    inputs: Vec<Blob>,
    capture: Option<super::capture_commit::Capture>,
    prebuilt: Option<crate::prebuilt::publication::Publication>,
    containerization: Option<super::containerization::Closed>,
    deadline: u64,
    publications: crate::reserved_publication::Bindings,
}
impl Forward {
    pub fn load(
        active_path: &Path,
        active: &Active,
        cleanup: &Cleanup,
        interrupt: &AtomicI32,
    ) -> io::Result<Self> {
        let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
        let capture = if super::capture_resources::eligible(active) {
            Some(super::capture_commit::Capture::load(
                active_path,
                active,
                cleanup,
                interrupt,
                deadline,
            )?)
        } else {
            None
        };
        // Only an existing original plan carries producer authority. Without
        // one a prebuilt owner forwards an observed failure like an ordinary
        // command and never completes a success (checked below).
        let unplanned_prebuilt =
            super::prebuilt::eligible(active) && !super::prebuilt::planned(active);
        let unplanned_containerization =
            super::containerization::eligible(active) && !super::containerization::planned(active);
        let prebuilt = if super::prebuilt::eligible(active) && !unplanned_prebuilt {
            Some(super::prebuilt::load(
                active_path,
                active,
                cleanup,
                interrupt,
                deadline,
            )?)
        } else {
            None
        };
        if (!super::owner::ordinary(active)
            && !unplanned_prebuilt
            && !unplanned_containerization
            && capture.is_none()
            && prebuilt.is_none())
            || cleanup.active_digest != active.digest
            || !cleanup.unchanged()
        {
            return Err(data::invalid("native_recovery_forward_scope_invalid"));
        }
        let root = Directory::private(&active.owner_evidence_root)?;
        let binding = Binding::load(active)?;
        let publications = binding
            .launch
            .resources
            .owner_publications
            .clone()
            .ok_or_else(|| data::invalid("native_recovery_forward_publications_missing"))?;
        let original_record = |stem: &str| -> io::Result<Option<Vec<u8>>> {
            let (mask, bytes) = crate::reserved_publication::inspect(
                &publications.files[stem],
                &crate::reserved_publication::owner_slots(&root.path, stem)?,
                crate::reserved_publication::OWNER_MASKS,
            )?;
            Ok((mask != 1).then_some(bytes))
        };
        let saved = Fixed::new(&root.path, PLAN)?.candidate()?;
        let saved_value = saved.as_deref().map(data::unique_json).transpose()?;
        let result = match &saved_value {
            Some(plan) => decoded(&plan["result"], &active.result_path)?,
            None => original_record("result")?
                .ok_or_else(|| data::invalid("native_recovery_forward_result_missing"))?,
        };
        // The stopped owner's original result is checked under the policy its
        // ActiveV2-frozen prebound recorded.
        let rule = crate::native_supervision::PolicyRule::recorded_for(active)?;
        let value = data::unique_json(&result)?;
        let (custody, child) =
            if super::owner::ordinary(active) && value["blocking_reason"] == "broker_interrupted" {
                (
                    super::observed_result::validate_ordinary_signal(active, &value, rule)?,
                    None,
                )
            } else {
                let observed = {
                    super::observed_result::validate(
                        active,
                        &result,
                        capture.as_ref().map(|capture| capture.inputs()),
                        rule,
                    )?
                };
                (observed.custody, Some(observed.child))
            };
        let status = value["status"].as_str().unwrap();
        let blocked = value["blocked"].as_bool().unwrap();
        let exit = value["execution"]["exit_code"].as_i64().unwrap() as i32;
        let source = value["source_generation"]["after"].as_str().unwrap();
        let reason = value["blocking_reason"].as_str().unwrap();
        let success = status == "done" && !blocked && exit == 0;
        if unplanned_prebuilt && success {
            return Err(data::invalid("native_prebuilt_recovery_plan_missing"));
        }
        if unplanned_containerization && success {
            return Err(data::invalid(
                "native_containerization_recovery_plan_missing",
            ));
        }
        let containerization = if unplanned_containerization {
            Some(super::containerization::recover_unplanned(
                active_path,
                active,
                cleanup,
                interrupt,
            )?)
        } else {
            None
        };
        if let Some(capture) = &capture {
            capture.validate_result(&value)?;
        }
        let result_digest = fsio::sha256_label(&result);
        let expected_publication = evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: &active.action,
            source_generation: source,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
            terminal_path: &active.terminal_path.to_string_lossy(),
            transition: &value["authorized_source_transition"],
        });
        let publication = match &saved_value {
            Some(plan) => decoded(&plan["publication"], &active.publication_path)?,
            None => original_record("publication")?.unwrap_or_else(|| expected_publication.clone()),
        };
        if data::unique_json(&publication)? != data::unique_json(&expected_publication)? {
            return Err(data::invalid("native_recovery_forward_publication_invalid"));
        }
        let diagnostic = success.then(|| {
            evidence::native_diagnostic(&evidence::NativeDiagnostic {
                platform: active.value["native_execution_diagnostic"]["platform"]
                    .as_str()
                    .unwrap_or(""),
                replacement_contract:
                    active.value["native_execution_diagnostic"]["replacement_contract"]
                        .as_str()
                        .unwrap_or(""),
                execution_class: &active.execution_class,
                action_id: &active.action,
                epoch: active.epoch,
                nonce: &active.nonce,
                custody_terminal_path: &custody.path.to_string_lossy(),
                custody_terminal_digest: &custody.digest,
            })
        });
        let diagnostic_path = root.path.join(format!("{DIAGNOSTIC}.json"));
        let diagnostics = diagnostic
            .as_ref()
            .map(|bytes| {
                vec![(
                    diagnostic_path.to_string_lossy().into_owned(),
                    fsio::sha256_label(bytes),
                )]
            })
            .unwrap_or_default();
        let capture_refs = capture
            .as_ref()
            .map(super::capture_commit::Capture::references);
        let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: None,
            capture_references: capture_refs.as_ref().map(|(a, b)| (a, b)),
            action_id: &active.action,
            source_generation: source,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest: &result_digest,
            publication_path: &active.publication_path.to_string_lossy(),
            publication_digest: &fsio::sha256_label(&publication),
            diagnostics,
            custody_terminal_path: &custody.path.to_string_lossy(),
            custody_terminal_digest: &custody.digest,
            status,
            blocked,
            reason,
            exit_code: exit,
        });
        let mut plan = json!({"schema":"kagiroi.build_broker.native_recovery_forward_plan.v1","contract":"NativeRecoveryForwardPublicationV1",
            "active_digest":active.digest,"process_cleanup":cleanup.reference(),"original_custody":{"path":custody.path,"digest":custody.digest},
            "result":payload(&active.result_path,&result),"publication":payload(&active.publication_path,&publication),
            "diagnostic":diagnostic.as_ref().map(|bytes| payload(&diagnostic_path,bytes)),"terminal":payload(&active.terminal_path,&terminal),
            "effect_class":"resume_observed_owner_publication","authorization_mode":"validated_stale_owner_custody",
            "rollback_posture":"preserve_existing_frontiers","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        if let Some(capture) = &capture {
            plan["capture_commit"] = capture.plan_binding();
            plan["effect_class"] = json!("resume_decided_capture_publication");
            plan["rollback_posture"] = json!("commit_forward_only_preserve_unknown_frontiers");
        }
        if let Some(publication) = &prebuilt {
            if !success || !publication.matches_terminal(&terminal) {
                return Err(data::invalid("native_prebuilt_recovery_terminal_mismatch"));
            }
            plan["prebuilt_publication"] = publication.reference();
            plan["effect_class"] = json!("resume_decided_prebuilt_publication");
            plan["rollback_posture"] = json!("commit_forward_only_preserve_unknown_frontiers");
        }
        if let Some(closed) = &containerization {
            plan["containerization_unplanned_resources"] = closed.reference();
        }
        if saved
            .as_ref()
            .is_some_and(|bytes| *bytes != data::encode(&plan))
        {
            return Err(data::invalid("native_recovery_forward_plan_invalid"));
        }
        let forward = Self {
            root,
            plan,
            result,
            publication,
            diagnostic,
            terminal,
            inputs: std::iter::once(custody).chain(child).collect(),
            capture,
            prebuilt,
            containerization,
            deadline,
            publications,
        };
        forward.check_frontiers()?;
        if !forward.unchanged() {
            return Err(data::invalid("native_recovery_forward_inputs_changed"));
        }
        Ok(forward)
    }
    fn unchanged(&self) -> bool {
        self.root.unchanged()
            && self.inputs.iter().all(Blob::unchanged)
            && self
                .capture
                .as_ref()
                .is_none_or(super::capture_commit::Capture::unchanged)
            && self
                .prebuilt
                .as_ref()
                .is_none_or(|p| p.inputs_unchanged().is_ok())
            && self
                .containerization
                .as_ref()
                .is_none_or(super::containerization::Closed::unchanged)
    }
    pub fn require_current_closed(&self, interrupt: &AtomicI32) -> io::Result<()> {
        if !self.unchanged() {
            return Err(data::invalid("native_recovery_forward_inputs_changed"));
        }
        if let Some(capture) = &self.capture {
            capture.require_current_closed(interrupt, self.deadline)?;
        }
        if let Some(prebuilt) = &self.prebuilt {
            prebuilt.require_current_closed()?;
        }
        Ok(())
    }
    fn check_frontiers(&self) -> io::Result<()> {
        for (stem, expected) in [
            ("result", Some(&self.result)),
            ("publication", Some(&self.publication)),
            (DIAGNOSTIC, self.diagnostic.as_ref()),
            ("terminal", Some(&self.terminal)),
        ] {
            let paths = crate::reserved_publication::owner_slots(&self.root.path, stem)?;
            let (mask, bytes) = crate::reserved_publication::inspect(
                &self.publications.files[stem],
                &paths,
                crate::reserved_publication::OWNER_MASKS,
            )?;
            let valid = match expected {
                Some(expected) if mask == 1 => expected.starts_with(&bytes),
                Some(expected) => expected.as_slice() == bytes.as_slice(),
                None => mask == 1 && bytes.is_empty(),
            };
            if !valid {
                return Err(data::invalid("native_recovery_forward_foreign_frontier"));
            }
        }
        Ok(())
    }
    pub fn publish(
        &self,
        active_path: &Path,
        active: &Active,
        cleanup: &Cleanup,
        interrupt: &AtomicI32,
    ) -> io::Result<()> {
        let binding = Binding::load(active)?;
        let deadline = self.deadline;
        let mut fence = || {
            binding.fence(active_path, active, interrupt, deadline)?;
            if !self.unchanged() || !cleanup.unchanged() || cleanup.active_digest != active.digest {
                return Err(data::invalid("native_recovery_forward_inputs_changed"));
            }
            cleanup.require_empty_session()
        };
        fence()?;
        self.check_frontiers()?;
        if let Some(prebuilt) = &self.prebuilt {
            prebuilt.seal_plan(&mut fence)?;
        }
        let plan =
            Fixed::new(&self.root.path, PLAN)?.publish(&data::encode(&self.plan), &mut fence)?;
        let mut publication_fence = || {
            fence()?;
            if !plan.unchanged() {
                return Err(data::invalid("native_recovery_forward_plan_changed"));
            }
            Ok(())
        };
        if let Some(capture) = &self.capture {
            capture.finish(&mut publication_fence, interrupt, deadline)?;
        }
        for (stem, bytes) in [
            ("result", Some(&self.result)),
            ("publication", Some(&self.publication)),
            (DIAGNOSTIC, self.diagnostic.as_ref()),
            ("terminal", Some(&self.terminal)),
        ] {
            if let Some(bytes) = bytes {
                let paths = crate::reserved_publication::owner_slots(&self.root.path, stem)?;
                let original = crate::reserved_publication::Reserved::open(
                    &self.publications.files[stem],
                    &paths,
                    crate::reserved_publication::OWNER_MASKS,
                )?;
                original.publish_owner(&self.root.path, stem, bytes, &mut publication_fence)?;
            }
        }
        if let Some(prebuilt) = &self.prebuilt {
            prebuilt.finish(&mut publication_fence)?;
        }
        publication_fence()?;
        self.check_frontiers()
    }
}
