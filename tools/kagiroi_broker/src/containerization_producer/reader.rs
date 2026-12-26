//! Consumers enter only through a closed native producer plan and the exact
//! retired owner. A generic done TerminalV2 or a matching JSON schema alone
//! is never sufficient, including when the old Bash producer used it.
use super::{Binding, Kind, publication};
use crate::{fsio, protected_data as data, scheduler::ActiveContext};
use serde_json::Value;
use std::{io, path::Path};

/// Checked read-only view. Mutation and recovery APIs remain crate-private.
pub struct Verified {
    publication: publication::Publication,
    receipt: Value,
}

impl Verified {
    pub fn receipt(&self) -> &Value {
        &self.receipt
    }

    pub fn plan_reference(&self) -> Value {
        self.publication.reference()
    }

    /// Consumers recheck this immediately before using any bound asset.
    pub fn require_current(&self) -> io::Result<()> {
        self.publication.require_closed()
    }
}

/// `context` is the consumer's canonical native scheduler context. The
/// requested source, kind and terminal are independent expectations, not
/// values inferred from an untrusted producer receipt.
pub fn verify_completed(
    context: &ActiveContext<'_>,
    kind: Kind,
    source: &str,
    terminal: &Path,
) -> io::Result<Verified> {
    if !data::hex64(source)
        || !terminal.is_absolute()
        || data::normalized(terminal)? != terminal
        || terminal.file_name().and_then(|v| v.to_str()) != Some("terminal.json")
    {
        return Err(data::invalid("containerization_consumer_scope_invalid"));
    }
    let owner = terminal
        .parent()
        .ok_or_else(|| data::invalid("containerization_consumer_owner_missing"))?;
    let directory = data::Directory::private(owner)?;
    let plan = data::Blob::read(
        &owner.join(publication::PLAN),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let value = plan.json()?;
    let binding: Binding = serde_json::from_value(value["binding"].clone())
        .map_err(|_| data::invalid("containerization_consumer_binding_invalid"))?;
    binding.validate(owner)?;
    if binding.kind != kind
        || binding.source_generation != source
        || binding.workspace != context.roots.repo_root
        || context.roots.owner_artifacts
            != binding
                .workspace
                .join("out/run/build-broker/owner-artifacts-v2")
        || owner.join("terminal.json") != terminal
    {
        return Err(data::invalid("containerization_consumer_binding_mismatch"));
    }
    let publication = publication::Publication::load_completed(context, &binding)?;
    if !directory.unchanged()
        || !plan.unchanged()
        || publication.reference()["digest"] != plan.digest
    {
        return Err(data::invalid("containerization_consumer_plan_changed"));
    }
    let receipt = publication.receipt_value()?;
    Ok(Verified {
        publication,
        receipt,
    })
}
