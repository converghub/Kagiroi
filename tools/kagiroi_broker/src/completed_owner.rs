//! Completed original native owners. No current actor, launch or mutation.
use crate::{fsio, native_launch, native_supervision, policy, protected_data as data, scheduler};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const CLASS: &str = "authority-free-local-diagnostic";

fn invalid() -> io::Error {
    data::invalid("native_historical_owner_unverified")
}

fn retirement_path(directory: &Path, epoch: u64, nonce: &str) -> io::Result<PathBuf> {
    let prefix = format!("{epoch}.{nonce}.");
    let mut selected = None;
    for (index, entry) in fs::read_dir(directory)?.enumerate() {
        if index >= 4096 {
            return Err(invalid());
        }
        let name = entry?.file_name();
        let name = name.to_str().ok_or_else(invalid)?;
        if let Some(suffix) = name.strip_prefix(&prefix) {
            if !suffix.strip_suffix(".json").is_some_and(data::hex64) || selected.is_some() {
                return Err(invalid());
            }
            selected = Some(directory.join(name));
        }
    }
    selected.ok_or_else(invalid)
}

/// Retained identities of a completed target, independent of query authority.
/// A caller authenticates `repo`/`roots` independently and applies its own
/// success, feedback and same-run predicates afterwards. This value grants
/// no actor, launch or mutation authority.
pub struct CompletedOwner {
    repo: PathBuf,
    pub original: scheduler::Active,
    pub successful: bool,
    pub terminal: Blob,
    pub prebound: Blob,
    pub launch: native_launch::Launch,
    pub result: Blob,
    pub publication: Blob,
    pub retirement: Blob,
    custody: Blob,
    diagnostic: Blob,
    directories: Vec<Directory>,
}

impl CompletedOwner {
    pub fn open(
        repo: &Path,
        roots: &scheduler::StateRoots,
        owner: &Path,
        terminal_digest: &str,
    ) -> io::Result<Self> {
        let relative = owner
            .strip_prefix(&roots.owner_artifacts)
            .map_err(|_| invalid())?;
        let parts: Vec<_> = relative
            .components()
            .map(|v| v.as_os_str().to_str())
            .collect();
        if parts.len() != 2
            || !parts[0].is_some_and(data::hex64)
            || !parts[1].is_some_and(|v| {
                v.split_once('.').is_some_and(|(epoch, nonce)| {
                    !epoch.starts_with('0')
                        && epoch.parse::<u64>().is_ok_and(|v| v > 0)
                        && data::hex64(nonce)
                })
            })
        {
            return Err(invalid());
        }
        let mut directories = vec![
            Directory::private(owner)?,
            Directory::private(&owner.join("native-process-supervision-v1"))?,
        ];
        if fsio::lexists(&owner.join("process-custody-v1")) {
            return Err(invalid());
        }
        let terminal = Blob::read(
            &owner.join("terminal.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let t = terminal.json()?;
        let action = t["action_id"].as_str().ok_or_else(invalid)?;
        let epoch = t["lease_epoch"].as_u64().ok_or_else(invalid)?;
        let nonce = t["owner_nonce"].as_str().ok_or_else(invalid)?;
        let success = t["verdict"]["status"] == "done"
            && t["verdict"]["blocked"] == false
            && t["verdict"]["exit_code"] == 0;
        let failed = t["verdict"]["status"] == "awaiting_review"
            && t["verdict"]["blocked"] == true
            && t["verdict"]["exit_code"]
                .as_i64()
                .is_some_and(|v| (1..=255).contains(&v));
        let custody_path = owner.join("native-process-supervision-v1/supervision-terminal.json");
        if !data::hex64(action)
            || !data::hex64(nonce)
            || epoch == 0
            || owner
                != roots
                    .owner_artifacts
                    .join(action)
                    .join(format!("{epoch}.{nonce}"))
            || terminal.digest != terminal_digest
            || t["role"] != "owner"
            || t["complete"] != true
            || t["schema"] != "kagiroi.build_flight_broker.terminal.v2"
            || t["contract"] != "BuildFlightBrokerTerminalV2"
            || !(success || failed)
            || t["verdict"]["acceptance_eligible"] != false
            || t["acceptance_eligible"] != false
            || t["release_proof"] != false
            || t["process_custody"]["required"] != true
            || t["process_custody"]["terminal_path"] != custody_path.to_string_lossy().as_ref()
            || t["adopted_owner_terminal"]["required"] != false
        {
            return Err(invalid());
        }
        let loaded = policy::load_from(repo).map_err(|_| invalid())?;
        let platform = std::env::consts::OS;
        let context = scheduler::ActiveContext {
            roots,
            native_platform: platform,
            replacement_contract: loaded
                .policy
                .flight
                .native_replacement_contracts
                .get(platform)
                .ok_or_else(invalid)?,
            class_ids: &loaded.policy.execution_classes.ids,
        };
        directories.push(Directory::private(&roots.active_retirements.join(action))?);
        let retirement_path =
            retirement_path(&roots.active_retirements.join(action), epoch, nonce)?;
        let scheduler::ActiveRead::Valid(original) = scheduler::read_active(
            &context,
            &retirement_path,
            scheduler::ActiveKind::Retirement,
        ) else {
            return Err(invalid());
        };
        let retirement = Blob::read(&retirement_path, 1 << 20, Some(0o600))?;
        if retirement.bytes != original.payload
            || original.nlink != 1
            || original.action != action
            || original.epoch != epoch
            || original.nonce != nonce
            || original.owner_evidence_root != owner
            || original.custody != scheduler::Custody::Native
            || original.execution_class != CLASS
            || t["source_generation"] != original.generation
        {
            return Err(invalid());
        }
        let prebound = native_launch::read_prebound(owner, action, epoch, nonce)?;
        let original_prebound = original.value["process_custody"]["prebound_digest"]
            .as_str()
            .ok_or_else(invalid)?;
        if prebound.digest != original_prebound {
            return Err(invalid());
        }
        let custody = Blob::read(&custody_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if t["process_custody"]["terminal_digest"] != custody.digest {
            return Err(invalid());
        }
        native_supervision::validate_historical(
            repo,
            owner,
            &custody.digest,
            action,
            epoch,
            nonce,
            original_prebound,
        )
        .map_err(|_| invalid())?;
        let launch = native_launch::read_launch(owner, &prebound)?;
        launch.resources.validate_active(&original)?;
        native_launch::validate_owner_publications(owner, &t)?;
        let result = Blob::read(
            &owner.join("result.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let publication = Blob::read(
            &owner.join("publication.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if t["owner_artifacts"]["required"] != true
            || t["owner_artifacts"]["result_digest"] != result.digest
            || t["owner_artifacts"]["publication_digest"] != publication.digest
            || t["owner_artifacts"]["result_path"] != result.path.to_string_lossy().as_ref()
            || t["owner_artifacts"]["publication_path"]
                != publication.path.to_string_lossy().as_ref()
        {
            return Err(invalid());
        }
        let rv = result.json()?;
        let pv = publication.json()?;
        if rv["acceptance_eligible"] != false
            || rv["release_proof"] != false
            || rv["action_identity"]["execution_class"] != CLASS
            || rv["request_metadata"]["execution_class"] != CLASS
            || rv["status"] != t["verdict"]["status"]
            || rv["blocked"] != t["verdict"]["blocked"]
            || rv["schema"] != "kagiroi.build_flight_broker.v1"
            || rv["contract"] != "BuildFlightBrokerV1"
            || rv["action_identity"]["digest"] != action
            || rv["lease"]["epoch"] != epoch
            || rv["lease"]["owner_nonce"] != nonce
            || rv["command"] != original.value["result_seed"]["command"]
            || rv["source_generation"]["before"] != original.generation
            || rv["source_generation"]["after"] != original.generation
            || pv["schema"] != "kagiroi.build_flight_broker.publication.v2"
            || pv["action_id"] != action
            || pv["lease_epoch"] != epoch
            || pv["owner_nonce"] != nonce
            || pv["source_generation"] != original.generation
            || pv["result_digest"] != result.digest
            || pv["result_path"] != result.path.to_string_lossy().as_ref()
            || pv["terminal_path"] != terminal.path.to_string_lossy().as_ref()
        {
            return Err(invalid());
        }
        let edges = t["diagnostics"].as_array().ok_or_else(invalid)?;
        let diagnostic_path = if success {
            owner.join("native-same-posix-session-diagnostic.json")
        } else {
            // A failed original owner retains this authenticated empty slot;
            // it must not invent a successful-session diagnostic.
            crate::reserved_publication::reservation(owner, "native-same-posix-session-diagnostic")
        };
        directories.push(Directory::private(
            diagnostic_path.parent().ok_or_else(invalid)?,
        )?);
        let diagnostic = Blob::read(&diagnostic_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if success {
            if edges.len() != 1
                || edges[0]["path"] != diagnostic.path.to_string_lossy().as_ref()
                || edges[0]["digest"] != diagnostic.digest
                || edges[0]["acceptance_eligible"] != false
                || edges[0]["release_proof"] != false
            {
                return Err(invalid());
            }
        } else if !edges.is_empty() || !diagnostic.bytes.is_empty() {
            return Err(invalid());
        }
        let verified = Self {
            repo: repo.into(),
            original: *original,
            successful: success,
            terminal,
            prebound,
            launch,
            result,
            publication,
            retirement,
            custody,
            diagnostic,
            directories,
        };
        verified.check()?;
        Ok(verified)
    }
    pub fn check(&self) -> io::Result<()> {
        self.check_bound_records()?;
        let owner = &self.original.owner_evidence_root;
        // A newly appearing stage is not a mutation of one of the eight
        // retained records. Repeat the canonical frontier and signed
        // reservation checks against the same original Active and digests.
        native_supervision::validate_historical(
            &self.repo,
            owner,
            &self.custody.digest,
            &self.original.action,
            self.original.epoch,
            &self.original.nonce,
            &self.prebound.digest,
        )
        .map_err(|_| invalid())?;
        let prebound = native_launch::read_prebound(
            owner,
            &self.original.action,
            self.original.epoch,
            &self.original.nonce,
        )?;
        let launch = native_launch::read_launch(owner, &prebound)?;
        if prebound.digest != self.prebound.digest || launch.blob.digest != self.launch.blob.digest
        {
            return Err(invalid());
        }
        launch.resources.validate_active(&self.original)?;
        native_launch::validate_owner_publications(owner, &self.terminal.json()?)?;
        self.check_bound_records()
    }
    fn check_bound_records(&self) -> io::Result<()> {
        if self.directories.iter().any(|v| !v.unchanged())
            || self.blobs().iter().any(|v| !v.unchanged())
            || fsio::lexists(&self.original.owner_evidence_root.join("process-custody-v1"))
            || retirement_path(
                self.retirement.path.parent().ok_or_else(invalid)?,
                self.original.epoch,
                &self.original.nonce,
            )? != self.retirement.path
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn blobs(&self) -> [&Blob; 8] {
        [
            &self.terminal,
            &self.prebound,
            &self.launch.blob,
            &self.result,
            &self.publication,
            &self.retirement,
            &self.custody,
            &self.diagnostic,
        ]
    }
    pub fn references(&self) -> Value {
        Value::Array(
            self.blobs()
                .into_iter()
                .map(|v| json!({"path":v.path,"digest":v.digest,"identity":v.identity}))
                .collect(),
        )
    }
}
