//! Read-only closure of an original successful no-auth guest owner. The
//! caller supplies the Active already authenticated by the scheduler (or its
//! unique retirement anchor). This reader grants no actor or recovery rights.
use super::{
    diagnostic,
    launch::Launch,
    observed_result::{self, Custody as ResultCustody},
    prebound::Frozen,
    retirement,
    terminal::Successful,
};
use crate::{
    docgen, evidence, fsio, hostproc, protected_data as data,
    scheduler::{Active, Custody},
};
use serde_json::{Value, json};
use std::io;

fn invalid() -> io::Error {
    data::invalid("native_guest_owner_success_chain_invalid_or_changed")
}

pub struct Chain {
    original: Active,
    frozen: Frozen,
    launch: Launch,
    successful: Successful,
    diagnostic: diagnostic::Observed,
    result: data::HeldBlob,
    observed: observed_result::Observed,
    publication: data::HeldBlob,
    terminal: data::HeldBlob,
    linked: Option<retirement::Linked>,
}

impl Chain {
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
        let successful = Successful::read(&frozen, &launch, deadline)?;
        let diagnostic = diagnostic::Observed::open(&frozen, &launch, &successful, deadline)?;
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
            ResultCustody::Successful(&successful),
            deadline,
        )?;
        let chain = Self {
            original: active.clone(),
            frozen,
            launch,
            successful,
            diagnostic,
            result,
            observed,
            publication: read("publication.json")?,
            terminal: read("terminal.json")?,
            linked,
        };
        chain.check(deadline)?;
        Ok(chain)
    }

    pub fn check(&self, deadline: u64) -> io::Result<()> {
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
        self.diagnostic
            .check(&self.frozen, &self.launch, &self.successful, deadline)?;
        self.launch
            .resources()
            .verify_successful_owner_publications(&self.frozen)?;
        self.observed.check(
            &self.original,
            &self.frozen,
            &self.launch,
            ResultCustody::Successful(&self.successful),
            deadline,
        )?;
        self.publication_contract()?;
        self.terminal_contract()?;
        self.successful
            .check(&self.frozen, &self.launch, deadline)?;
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
    }

    fn publication_contract(&self) -> io::Result<()> {
        let active = &self.original;
        let expected = evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: &active.action,
            source_generation: &active.generation,
            epoch: active.epoch,
            nonce: &active.nonce,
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
        let active = &self.original;
        let expected = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: None,
            capture_references: None,
            action_id: &active.action,
            source_generation: &active.generation,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &self.result.blob.path.to_string_lossy(),
            result_digest: &self.result.blob.digest,
            publication_path: &self.publication.blob.path.to_string_lossy(),
            publication_digest: &self.publication.blob.digest,
            diagnostics: vec![(
                self.diagnostic.blob().path.to_string_lossy().into_owned(),
                self.diagnostic.blob().digest.clone(),
            )],
            custody_terminal_path: &self.successful.blob().path.to_string_lossy(),
            custody_terminal_digest: &self.successful.blob().digest,
            status: "done",
            blocked: false,
            reason: "not_applicable",
            exit_code: 0,
        });
        if self.terminal.blob.json()? != data::unique_json(&expected)? {
            return Err(invalid());
        }
        Ok(())
    }

    /// The original Active (or retirement anchor) bytes this chain closes.
    pub fn original_payload(&self) -> &[u8] {
        &self.original.payload
    }
    pub fn result(&self) -> &data::Blob {
        &self.result.blob
    }
    pub fn terminal(&self) -> &data::Blob {
        &self.terminal.blob
    }
    pub fn runtime(&self) -> &Value {
        self.successful.runtime().value()
    }

    /// A comparison key for two independently validated reads. It does not
    /// grant adoption: the caller still holds its original scheduler anchor.
    pub fn adoption_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"BuildFlightBrokerTerminalV2.native-guest-owner-adoption.v1\0");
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
            self.successful.blob(),
            self.diagnostic.blob(),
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
        add(&data::encode(&json!(self.successful.runtime().bindings())));
        format!("sha256:{}", hex::encode(hash.finalize()))
    }
}
