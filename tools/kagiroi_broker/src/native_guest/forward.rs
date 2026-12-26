//! Forward of a complete original guest decision (plan §12.30; bash
//! `owner_pair_ready`). A stopped owner whose custody terminal verified with
//! its own reader and whose complete original result verified against that
//! custody (`observed_result`) is finished: the remaining publication,
//! diagnostic (success only) and TerminalV2 are rendered by the same
//! deterministic renderers the owner uses and published through the original
//! signed reservations, which accept only the exact expected bytes or their
//! legal frontiers. Nothing is recomputed from a wait, no verdict is chosen
//! and a partial or foreign result is preserved and rejected.
use super::{
    diagnostic,
    failure::Failed,
    launch::Launch,
    observed_result::{Custody as ResultCustody, Observed},
    prebound::{self, Frozen},
    recovery,
    terminal::Successful,
};
use crate::{
    docgen, evidence, fsio, hostproc, protected_data as data, reserved_publication,
    scheduler::{Active, Custody},
};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
};

const DEADLINE_MS: u64 = 10_000;

fn invalid() -> io::Error {
    data::invalid("native_guest_forward_invalid_or_changed")
}

enum Closed {
    Success(Successful),
    Failure(Failed),
}
impl Closed {
    fn custody(&self) -> ResultCustody<'_> {
        match self {
            Self::Success(v) => ResultCustody::Successful(v),
            Self::Failure(v) => ResultCustody::Failed(v),
        }
    }
    fn blob(&self) -> &data::Blob {
        match self {
            Self::Success(v) => v.blob(),
            Self::Failure(v) => v.blob(),
        }
    }
    fn verdict(&self) -> (&'static str, bool, &'static str, i32) {
        match self {
            Self::Success(_) => ("done", false, "not_applicable", 0),
            Self::Failure(v) => ("awaiting_review", true, v.reason(), v.exit_code()),
        }
    }
}

/// The original result bytes in their signed slot, when they are a complete
/// JSON value; `None` for an empty reservation.
fn original_result(owner: &Path, launch: &Launch) -> io::Result<Option<Vec<u8>>> {
    let file = launch
        .resources()
        .owner_publications()
        .files
        .get("result")
        .ok_or_else(invalid)?;
    let (_, bytes) = reserved_publication::inspect(
        file,
        &reserved_publication::owner_slots(owner, "result")?,
        reserved_publication::OWNER_MASKS,
    )?;
    if bytes.is_empty() {
        return Ok(None);
    }
    data::unique_json(&bytes)?;
    Ok(Some(bytes))
}

/// Whether this Active is in the forward family: a verified custody terminal
/// and a non-empty result slot. The forward itself still verifies the bytes.
pub fn eligible(active: &Active) -> bool {
    (|| -> io::Result<bool> {
        if active.custody != Custody::NativeGuest
            || active.nlink != 1
            || recovery::present(active)
            || !fsio::lexists(&prebound::terminal_path(&active.owner_evidence_root))
        {
            return Ok(false);
        }
        let frozen = Frozen::read(active)?;
        let launch = Launch::read(&frozen)?;
        let owner = &active.owner_evidence_root;
        let slots = reserved_publication::owner_slots(owner, "result")?;
        let file = launch
            .resources()
            .owner_publications()
            .files
            .get("result")
            .ok_or_else(invalid)?;
        let (_, bytes) =
            reserved_publication::inspect(file, &slots, reserved_publication::OWNER_MASKS)?;
        Ok(!bytes.is_empty())
    })()
    .unwrap_or(false)
}

/// Caller holds the scheduler lock, authenticated `active` at `active_path`
/// and observed its owner stale. Re-entry renders the same bytes again.
pub fn complete(active_path: &Path, active: &Active, interrupt: &AtomicI32) -> io::Result<()> {
    complete_with(active_path, active, interrupt, &|active| {
        hostproc::identity_status(active.pid as i32, &active.identity) == hostproc::IDENTITY_STALE
    })
}

fn complete_with(
    active_path: &Path,
    active: &Active,
    interrupt: &AtomicI32,
    owner_stale: &dyn Fn(&Active) -> bool,
) -> io::Result<()> {
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    if active.custody != Custody::NativeGuest
        || active.nlink != 1
        || active.execution_class != "qemu-guest-contained"
        || recovery::present(active)
        || !owner_stale(active)
    {
        return Err(invalid());
    }
    let owner = active.owner_evidence_root.clone();
    let frozen = Frozen::read(active)?;
    let launch = Launch::read(&frozen)?;
    let custody = recovery::verified_custody(&frozen, &launch, deadline)?;
    let closed = match custody.blob.json()?["schema"].as_str() {
        Some(super::terminal::SCHEMA) => {
            Closed::Success(Successful::read(&frozen, &launch, deadline)?)
        }
        Some(super::failure::SCHEMA) => Closed::Failure(Failed::read(&frozen, &launch, deadline)?),
        _ => return Err(invalid()),
    };
    if closed.blob().digest != custody.blob.digest {
        return Err(invalid());
    }
    let result = original_result(&owner, &launch)?.ok_or_else(invalid)?;
    let observed = Observed::open(
        active,
        &frozen,
        &launch,
        &result,
        closed.custody(),
        deadline,
    )?;
    let (status, blocked, reason, exit_code) = closed.verdict();
    let fence = || -> io::Result<()> {
        if interrupt.load(Ordering::SeqCst) != 0 || hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        let current = data::Blob::read(active_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if current.bytes != active.payload
            || current.digest != active.digest
            || !current.unchanged()
            || !custody.unchanged()
            || !frozen.unchanged()
            || !launch.unchanged(&frozen)
            || recovery::present(active)
            || !owner_stale(active)
        {
            return Err(invalid());
        }
        observed.check(active, &frozen, &launch, closed.custody(), deadline)
    };
    let result_path = owner.join("result.json");
    let publication_path = owner.join("publication.json");
    let terminal_path = owner.join("terminal.json");
    let result_digest = fsio::sha256_label(&result);
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &active.action,
        source_generation: &active.generation,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &result_path.to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").ok_or_else(invalid)?,
        terminal_path: &terminal_path.to_string_lossy(),
        transition: &docgen::Evidence::default().transition,
    });
    let mut stems: Vec<(&str, Vec<u8>)> = vec![("result", result.clone())];
    stems.push(("publication", publication.clone()));
    let mut diagnostics = Vec::new();
    if let Closed::Success(successful) = &closed {
        let bytes = diagnostic::render(&frozen, &launch, successful, deadline)?;
        let path = owner.join("native-same-posix-session-diagnostic.json");
        diagnostics.push((
            path.to_string_lossy().into_owned(),
            fsio::sha256_label(&bytes),
        ));
        stems.push(("native-same-posix-session-diagnostic", bytes));
    }
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &active.action,
        source_generation: &active.generation,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &result_path.to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &publication_path.to_string_lossy(),
        publication_digest: &fsio::sha256_label(&publication),
        diagnostics,
        custody_terminal_path: &closed.blob().path.to_string_lossy(),
        custody_terminal_digest: &closed.blob().digest,
        status,
        blocked,
        reason,
        exit_code,
    });
    stems.push(("terminal", terminal));
    fence()?;
    let bindings = launch.resources().owner_publications();
    for (stem, bytes) in &stems {
        let file = bindings.files.get(*stem).ok_or_else(invalid)?;
        let slots = reserved_publication::owner_slots(&owner, stem)?;
        reserved_publication::Reserved::open(file, &slots, reserved_publication::OWNER_MASKS)?
            .publish_owner(&owner, stem, bytes, &mut || fence())?;
    }
    fence()
}

#[cfg(test)]
mod tests;
