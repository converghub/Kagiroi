//! Visibility-last guest preparation. No Active, process or authority is
//! created here. A failure preserves every partial record for diagnosis.
use super::{CONTRACT, Directory, Frozen, MAIN_LAUNCH_CONTRACT, Record, Workload, data, fsio};
use crate::{
    containerization_projection,
    gitio::Git,
    hostproc,
    native_guest::{launch, qemu_projection},
    reserved_publication,
    scheduler::Active,
    supervise,
};
use serde_json::Value;
use std::{fs, io, os::unix::fs::DirBuilderExt, path::Path};

/// Original owner fields, supplied under the existing scheduler lock.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub owner_root: &'a Path,
    pub action: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub birth: &'a hostproc::Observation,
    pub source: &'a str,
    pub invocation: &'a str,
    pub semantic: &'a str,
    pub policy_digest: &'a str,
}

pub struct Prepared {
    records: Records,
    publications: reserved_publication::Owner,
    signer: launch::Signer,
}

struct Records {
    owner: Directory,
    directory: Directory,
    prebound: data::HeldBlob,
    projection: data::HeldBlob,
}

impl Records {
    fn check(&self) -> io::Result<()> {
        if !self.owner.unchanged()
            || !self.directory.unchanged()
            || !self.projection.unchanged()
            || !self.prebound.unchanged()
            || !self.projection.metadata_unchanged()
            || !self.prebound.metadata_unchanged()
            || !super::namespace_clean(&self.owner.path)
            || [".projection.stage.json", ".projection.write.json"]
                .iter()
                .any(|name| fsio::lexists(&self.directory.path.join(name)))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn invalid() -> io::Error {
    data::invalid("native_guest_preparation_changed_or_invalid")
}

fn owner_live(context: &Context<'_>) -> io::Result<()> {
    if context.birth.pid != std::process::id() as i32
        || context.birth.terminal_state
        || hostproc::observe_detail(context.birth.pid).ok().as_ref() != Some(context.birth)
    {
        return Err(invalid());
    }
    Ok(())
}

impl Prepared {
    pub fn qemu(
        context: &Context<'_>,
        projection: &qemu_projection::Session,
        git: &Git,
        deadline: u64,
        mut owner_fence: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        let value = projection.value().ok_or_else(invalid)?;
        if projection.source_generation() != context.source {
            return Err(invalid());
        }
        // Read every original input once for this owner preparation. Later
        // no-replace publication frontiers keep that observation's held FDs
        // and close with its metadata/source fence; they never adopt a new
        // observation or restart the caller's absolute deadline.
        projection.unchanged(git, deadline)?;
        let mut fence = || {
            if hostproc::monotonic_ms() >= deadline {
                return Err(invalid());
            }
            owner_fence()?;
            owner_live(context)?;
            projection.effect_fence(git, deadline)
        };
        Self::publish(
            context,
            Workload::QemuHvf(projection.selection().workload()),
            value,
            &mut fence,
        )
    }

    /// The VM command. The caller retains the session, and it is rechecked at
    /// each step.
    pub fn containerization(
        context: &Context<'_>,
        projection: &containerization_projection::Session,
        git: &Git,
        deadline: u64,
        mut owner_fence: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        let value = projection.value().ok_or_else(invalid)?;
        if projection.source_generation() != context.source {
            return Err(invalid());
        }
        projection.unchanged(git, deadline)?;
        let mut fence = || {
            if hostproc::monotonic_ms() >= deadline {
                return Err(invalid());
            }
            owner_fence()?;
            owner_live(context)?;
            projection.effect_fence(git, deadline)
        };
        Self::publish(
            context,
            Workload::Containerization(containerization_projection::MODE),
            value,
            &mut fence,
        )
    }

    // The only production caller above requires a validated, retained Session.
    // Synthetic unit fixtures exercise byte custody, not workload admission.
    fn publish(
        context: &Context<'_>,
        workload: Workload,
        projection: &Value,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        owner_live(context)?;
        let native = match workload {
            Workload::QemuHvf(_) => true,
            Workload::Containerization(mode) => mode == containerization_projection::MODE,
        };
        if !native || !projection.is_object() || !super::namespace_clean(context.owner_root) {
            return Err(invalid());
        }
        let owner = Directory::private(context.owner_root)?;
        let signer = launch::Signer::new()?;
        let projection_bytes = data::encode(projection);
        if projection_bytes.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(invalid());
        }
        let value = Record {
            schema: "kagiroi.build_broker.native_guest_prebound.v1".into(),
            contract: CONTRACT.into(),
            implementation: "kagiroi-broker".into(),
            role: "diagnostic_fallback".into(),
            execution_class: workload.execution_class().into(),
            workload,
            action_id: context.action.into(),
            lease_epoch: context.epoch,
            owner_nonce: context.nonce.into(),
            owner_pid: context.birth.pid,
            owner_start_token: context.birth.start_token.clone(),
            source_generation: context.source.into(),
            invocation_digest: context.invocation.into(),
            semantic_env_digest: context.semantic.into(),
            policy_sha256: context.policy_digest.into(),
            projection_digest: fsio::sha256_label(&projection_bytes),
            launch_contract: MAIN_LAUNCH_CONTRACT.into(),
            launch_record_path: super::launch_path(context.owner_root),
            launch_timeout_ms: supervise::LAUNCH_TIMEOUT_MS,
            launch_verification_key: signer.verification_key().into(),
            terminal_path: super::terminal_path(context.owner_root),
            created_at: hostproc::now_utc(),
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        };
        let value = serde_json::to_value(value).map_err(|_| invalid())?;
        super::record(&value, context.owner_root)?;
        let directory_path = super::directory(context.owner_root);
        if fsio::lexists(&directory_path) {
            return Err(invalid());
        }
        fence()?;
        if !owner.unchanged() {
            return Err(invalid());
        }
        // Guest preparation owns the exact publication inodes which the
        // main V6 launch will sign. Generic owner reservations are separate.
        let publications = reserved_publication::Owner::prepare(context.owner_root)?;
        fs::DirBuilder::new().mode(0o700).create(&directory_path)?;
        fsio::fsync_dir(context.owner_root)?;
        let directory = Directory::private(&directory_path)?;
        let projection_path = directory_path.join("projection.json");
        fsio::publish_fixed(
            &projection_path,
            &directory_path.join(".projection.stage.json"),
            &directory_path.join(".projection.write.json"),
            &projection_bytes,
        )?;
        let projection = data::Blob::read(&projection_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if projection.bytes != projection_bytes {
            return Err(invalid());
        }
        let projection = projection.hold()?;
        fence()?;
        if !owner.unchanged() || !directory.unchanged() || !projection.unchanged() {
            return Err(invalid());
        }
        let prebound_bytes = data::encode(&value);
        fsio::publish_fixed(
            &super::path(context.owner_root),
            &directory_path.join(".prebound.stage.json"),
            &directory_path.join(".prebound.write.json"),
            &prebound_bytes,
        )?;
        let prebound = data::Blob::read(
            &super::path(context.owner_root),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if prebound.bytes != prebound_bytes {
            return Err(invalid());
        }
        let prebound = prebound.hold()?;
        let prepared = Self {
            records: Records {
                owner,
                directory,
                prebound,
                projection,
            },
            publications,
            signer,
        };
        fence()?;
        prepared.check()?;
        Ok(prepared)
    }

    pub fn check(&self) -> io::Result<()> {
        self.records.check()
    }

    pub fn prebound_digest(&self) -> &str {
        &self.records.prebound.blob.digest
    }

    pub(crate) fn publications(&self) -> &reserved_publication::Owner {
        &self.publications
    }

    pub fn resources(
        &self,
        frozen: &Frozen,
    ) -> io::Result<crate::native_guest::resources::Resources> {
        self.check()?;
        if frozen.blob().digest != self.prebound_digest()
            || frozen.owner() != self.records.owner.path
        {
            return Err(invalid());
        }
        let resources = match frozen.workload() {
            Workload::QemuHvf(_) => {
                crate::native_guest::resources::Resources::qemu(frozen, self.publications())?
            }
            Workload::Containerization(_) => {
                crate::native_guest::resources::Resources::containerization(
                    frozen,
                    self.publications(),
                )?
            }
        };
        self.check()?;
        Ok(resources)
    }

    /// The caller has now durably published its exact Active. Never adopt a
    /// new inode/baseline when a byte-identical prebound was replaced.
    pub fn bind(&self, active: &Active) -> io::Result<Frozen> {
        self.check()?;
        if active.owner_evidence_root != self.records.owner.path {
            return Err(invalid());
        }
        let frozen = Frozen::read(active)?;
        if frozen.blob().digest != self.records.prebound.blob.digest
            || frozen.blob().bytes != self.records.prebound.blob.bytes
        {
            return Err(invalid());
        }
        self.check()?;
        Ok(frozen)
    }

    pub fn launch(
        &mut self,
        frozen: &Frozen,
        birth: &hostproc::Observation,
        resources: &crate::native_guest::resources::Resources,
        mut fence: impl FnMut() -> io::Result<()>,
    ) -> io::Result<launch::Launch> {
        self.check()?;
        if frozen.blob().digest != self.prebound_digest()
            || frozen.owner() != self.records.owner.path
        {
            return Err(invalid());
        }
        // Every caller fence can run expensive work. Retain the original
        // records across it; the lower launch reader must not establish a new
        // byte-identical baseline after such work and before signing.
        let records = &self.records;
        let mut original_fence = || {
            fence()?;
            records.check()
        };
        original_fence()?;
        let launch = launch::publish(
            frozen,
            &mut self.signer,
            birth,
            resources,
            &mut original_fence,
        )?;
        self.check()?;
        Ok(launch)
    }
}

/// Synthetic runtime plus a real gated host child, for family-dispatch tests.
/// This helper is absent from production builds and never starts QEMU.
#[cfg(test)]
pub(crate) fn with_synthetic_closed_owner<T>(read: impl FnOnce(&Active) -> T) -> T {
    tests::with_closed_owner(read)
}

/// A synthetic successful owner that stopped after its complete original
/// result and before the rest of its publication (forward fixture).
#[cfg(test)]
pub(crate) fn with_synthetic_result_only_owner<T>(read: impl FnOnce(&Active) -> T) -> T {
    tests::with_result_only_owner(read)
}

#[cfg(test)]
mod tests;
