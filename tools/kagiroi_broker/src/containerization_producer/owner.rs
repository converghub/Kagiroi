//! The exact owner records fixed before any producer result is public.
//! All result facts come from the original native wait, signed launch and
//! child receipt; a success is never filled in from a partial producer plan.
use super::{Binding, active::Observation};
use crate::{evidence, fsio, native_recovery, protected_data as data, scheduler::Active};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

pub(super) struct Pending {
    pub records: BTreeMap<String, Vec<u8>>,
    pub result: Value,
    pub publications: crate::reserved_publication::Bindings,
    active: Observation,
    logical_active_path: PathBuf,
    owner: data::Directory,
    inputs: Vec<data::Blob>,
}

impl Pending {
    pub(super) fn new(
        active_path: &Path,
        active: &Active,
        producer: &Binding,
        result_bytes: &[u8],
    ) -> io::Result<Self> {
        producer.validate_active(active)?;
        let observed = native_recovery::containerization_result(active, producer, result_bytes)?;
        let frozen = Observation::current(active_path, active)?;
        Self::from_observed(active_path, active, observed, frozen, result_bytes)
    }

    pub(super) fn historical(
        context: &crate::scheduler::ActiveContext<'_>,
        anchor_path: &Path,
        producer: &Binding,
        result_bytes: &[u8],
    ) -> io::Result<Self> {
        let (active, anchor, observed) = native_recovery::containerization_retired_result(
            context,
            anchor_path,
            producer,
            result_bytes,
        )?;
        Self::from_observed(
            &context.roots.active,
            &active,
            observed,
            Observation::historical(&anchor)?,
            result_bytes,
        )
    }

    fn from_observed(
        logical_active_path: &Path,
        active: &Active,
        observed: native_recovery::ContainerizationResult,
        frozen: Observation,
        result_bytes: &[u8],
    ) -> io::Result<Self> {
        let owner = data::Directory::private(&active.owner_evidence_root)?;
        let result_digest = fsio::sha256_label(result_bytes);
        let publication = evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: &active.action,
            source_generation: &active.generation,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
            terminal_path: &active.terminal_path.to_string_lossy(),
            transition: &observed.value["authorized_source_transition"],
        });
        let diagnostic = evidence::native_diagnostic(&evidence::NativeDiagnostic {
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
            custody_terminal_path: &observed.custody.path.to_string_lossy(),
            custody_terminal_digest: &observed.custody.digest,
        });
        let diagnostic_path = owner.path.join("native-same-posix-session-diagnostic.json");
        let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: None,
            capture_references: None,
            action_id: &active.action,
            source_generation: &active.generation,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest: &result_digest,
            publication_path: &active.publication_path.to_string_lossy(),
            publication_digest: &fsio::sha256_label(&publication),
            diagnostics: vec![(
                diagnostic_path.to_string_lossy().into_owned(),
                fsio::sha256_label(&diagnostic),
            )],
            custody_terminal_path: &observed.custody.path.to_string_lossy(),
            custody_terminal_digest: &observed.custody.digest,
            status: "done",
            blocked: false,
            reason: "not_applicable",
            exit_code: 0,
        });
        let records = [
            ("result", result_bytes.to_vec()),
            ("publication", publication),
            ("native-same-posix-session-diagnostic", diagnostic),
            ("terminal", terminal),
        ]
        .into_iter()
        .map(|(name, bytes)| (name.to_owned(), bytes))
        .collect();
        let pending = Self {
            records,
            result: observed.value,
            publications: observed.publications,
            active: frozen,
            logical_active_path: logical_active_path.into(),
            owner,
            inputs: vec![
                observed.custody,
                observed.child,
                observed.prebound,
                observed.launch,
            ],
        };
        pending.verify()?;
        Ok(pending)
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        if !self.owner.unchanged()
            || !self.active.unchanged()
            || self.inputs.iter().any(|input| !input.unchanged())
        {
            return Err(data::invalid(
                "containerization_producer_owner_inputs_changed",
            ));
        }
        Ok(())
    }

    pub(super) fn input_references(&self) -> Value {
        json!({"active":{"path":self.logical_active_path,"digest":self.active.digest},
            "native_inputs":self.inputs.iter().map(|input|json!({"path":input.path,"digest":input.digest})).collect::<Vec<_>>()})
    }
}
