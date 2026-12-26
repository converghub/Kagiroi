//! A complete original failed no-auth guest owner. This reader performs no
//! recovery mutation. An absent/partial decision, unknown wait, unknown guest
//! cleanup or an unfamiliar retirement alias remains blocked with its bytes.
use super::{
    failure::Failed,
    launch::Launch,
    observed_result::{self, Custody as ResultCustody},
    prebound::Frozen,
    retirement,
};
use crate::{
    docgen, evidence, fsio, hostproc, protected_data as data,
    scheduler::{Active, Custody},
};
use serde_json::{Value, json};
use std::{cell::Cell, io};
fn invalid() -> io::Error {
    data::invalid("native_guest_owner_failure_chain_invalid_or_changed")
}

pub struct Chain {
    original: Active,
    frozen: Frozen,
    launch: Launch,
    failed: Failed,
    result: data::HeldBlob,
    observed: observed_result::Observed,
    publication: data::HeldBlob,
    terminal: data::HeldBlob,
    linked: Option<retirement::Linked>,
    invalidated: Cell<bool>,
}
impl Chain {
    /// The caller retains its scheduler-authenticated original Active. A
    /// nlink=2 retirement frontier is accepted only through the shared exact
    /// Active/anchor alias witness, never a relaxed link-count check.
    pub fn open(active: &Active, deadline: u64) -> io::Result<Self> {
        Self::read(active, None, deadline)
    }

    pub(crate) fn open_linked_retirement(
        active: &Active,
        roots: &crate::scheduler::StateRoots,
        deadline: u64,
    ) -> io::Result<Self> {
        let linked = retirement::Linked::open(active, roots)?;
        Self::read(active, Some(linked), deadline)
    }

    fn read(
        active: &Active,
        linked: Option<retirement::Linked>,
        deadline: u64,
    ) -> io::Result<Self> {
        if active.custody != Custody::NativeGuest
            || active.nlink != if linked.is_some() { 2 } else { 1 }
            || !matches!(
                active.execution_class.as_str(),
                "qemu-guest-contained" | "descendant-contained"
            )
            || hostproc::monotonic_ms() >= deadline
            || data::unique_json(&active.payload)? != active.value
            || fsio::sha256_label(&active.payload) != active.digest
        {
            return Err(invalid());
        }
        let frozen = Frozen::read(active)?;
        let launch = Launch::read(&frozen)?;
        let failed = Failed::read(&frozen, &launch, deadline)?;
        let read = |name: &str| {
            data::Blob::read(
                &active.owner_evidence_root.join(name),
                fsio::MAX_RECEIPT_BYTES,
                Some(0o600),
            )?
            .hold()
        };
        let result = read("result.json")?;
        let observed = observed_result::Observed::open(
            active,
            &frozen,
            &launch,
            &result.blob.bytes,
            ResultCustody::Failed(&failed),
            deadline,
        )?;
        let chain = Self {
            original: active.clone(),
            frozen,
            launch,
            failed,
            result,
            observed,
            publication: read("publication.json")?,
            terminal: read("terminal.json")?,
            linked,
            invalidated: Cell::new(false),
        };
        chain.check(deadline)?;
        Ok(chain)
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = (|| {
            if let Some(linked) = &self.linked {
                linked.check()?;
            }
            if hostproc::monotonic_ms() >= deadline
                || [&self.result, &self.publication, &self.terminal]
                    .iter()
                    .any(|b| !b.unchanged())
            {
                return Err(invalid());
            }
            self.failed.check(&self.frozen, &self.launch, deadline)?;
            self.launch
                .resources()
                .verify_failed_owner_publications(&self.frozen)?;
            self.observed.check(
                &self.original,
                &self.frozen,
                &self.launch,
                ResultCustody::Failed(&self.failed),
                deadline,
            )?;
            self.publication_contract()?;
            self.terminal_contract()?;
            self.failed.check(&self.frozen, &self.launch, deadline)?;
            self.launch
                .resources()
                .verify_failed_owner_publications(&self.frozen)?;
            if [&self.result, &self.publication, &self.terminal]
                .iter()
                .any(|b| !b.metadata_unchanged())
                || !self.launch.unchanged(&self.frozen)
            {
                return Err(invalid());
            }
            if let Some(linked) = &self.linked {
                linked.check()?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    fn publication_contract(&self) -> io::Result<()> {
        let a = &self.original;
        let expected = evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: &a.action,
            source_generation: &a.generation,
            epoch: a.epoch,
            nonce: &a.nonce,
            result_path: &self.result.blob.path.to_string_lossy(),
            result_digest_hex: self
                .result
                .blob
                .digest
                .strip_prefix("sha256:")
                .ok_or_else(invalid)?,
            terminal_path: &self.terminal.blob.path.to_string_lossy(),
            transition: &docgen::Evidence::default().transition,
        });
        if self.publication.blob.json()? != data::unique_json(&expected)? {
            return Err(invalid());
        }
        Ok(())
    }
    fn terminal_contract(&self) -> io::Result<()> {
        let a = &self.original;
        let expected = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: None,
            capture_references: None,
            action_id: &a.action,
            source_generation: &a.generation,
            epoch: a.epoch,
            nonce: &a.nonce,
            result_path: &self.result.blob.path.to_string_lossy(),
            result_digest: &self.result.blob.digest,
            publication_path: &self.publication.blob.path.to_string_lossy(),
            publication_digest: &self.publication.blob.digest,
            diagnostics: vec![],
            custody_terminal_path: &self.failed.blob().path.to_string_lossy(),
            custody_terminal_digest: &self.failed.blob().digest,
            status: "awaiting_review",
            blocked: true,
            reason: self.failed.reason(),
            exit_code: self.failed.exit_code(),
        });
        if self.terminal.blob.json()? != data::unique_json(&expected)? {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn result(&self) -> &data::Blob {
        &self.result.blob
    }
    pub fn terminal(&self) -> &data::Blob {
        &self.terminal.blob
    }
    pub fn failure(&self) -> &Failed {
        &self.failed
    }
    pub fn projection(&self) -> io::Result<Value> {
        self.launch.inputs().projection().json()
    }
    pub fn adoption_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"BuildFlightBrokerTerminalV2.native-guest-failed-owner-adoption.v1\0");
        let mut add = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        add(&self.original.payload);
        if let Some(linked) = &self.linked {
            add(&linked.comparison());
        }
        for blob in [
            self.frozen.blob(),
            self.launch.inputs().projection(),
            self.launch.blob(),
            self.failed.blob(),
            &self.result.blob,
            &self.publication.blob,
            &self.terminal.blob,
        ] {
            add(&data::encode(
                &json!({"path":blob.path,"identity":blob.identity}),
            ));
            add(&blob.bytes);
        }
        if let Some(child) = self.observed.child() {
            add(&data::encode(
                &json!({"path":child.path,"identity":child.identity}),
            ));
            add(&child.bytes);
        }
        add(&data::encode(&json!(self.failed.stopped().bindings())));
        add(&data::encode(&self.failed.stopped().value()));
        format!("sha256:{}", hex::encode(hash.finalize()))
    }
}

#[cfg(test)]
pub(crate) mod tests;
