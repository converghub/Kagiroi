//! Backend-selected same-run evidence for the shared guest terminal records.
//! The workload is always taken from the original frozen prebound; a record
//! can never choose a different backend reader for itself.
use super::{
    containerization_runtime::{self as containerization, Expected},
    prebound::Frozen,
    qemu_profile::Selection,
    qemu_runtime, qemu_stopped,
    workload::Workload,
};
use crate::{
    containerization_projection::{CONTAINMENT_SCOPE, MODE},
    identity,
    protected_assets::Reader,
    protected_data as data,
};
use serde_json::Value;
use std::io;

fn invalid() -> io::Error {
    data::invalid("native_guest_evidence_backend_invalid")
}

/// Original owner facts of a Containerization prebound.
pub(crate) struct Owner {
    pub action: String,
    pub source: String,
    pub semantic: String,
    pub episode: String,
}
impl Owner {
    pub(crate) fn of(frozen: &Frozen) -> io::Result<Self> {
        let pre = frozen.blob().json()?;
        let text = |k: &str| pre[k].as_str().map(str::to_owned).ok_or_else(invalid);
        let action = text("action_id")?;
        let epoch = pre["lease_epoch"].as_u64().ok_or_else(invalid)?;
        let nonce = text("owner_nonce")?;
        Ok(Self {
            episode: identity::owner_episode_digest(&action, epoch, &nonce),
            source: text("source_generation")?,
            semantic: text("semantic_env_digest")?,
            action,
        })
    }
    pub(crate) fn expected<'a>(
        &'a self,
        frozen: &Frozen,
        projection: &'a Value,
    ) -> io::Result<Expected<'a>> {
        if frozen.workload() != Workload::Containerization(MODE) {
            return Err(invalid());
        }
        Ok(Expected {
            projection,
            action: &self.action,
            source: &self.source,
            semantic: &self.semantic,
            episode: &self.episode,
        })
    }
}

pub enum Runtime {
    Qemu(qemu_runtime::Runtime),
    Containerization(containerization::Runtime),
}
impl Runtime {
    /// Reader path: QEMU re-derives its runtime from the projection; the
    /// Containerization runtime re-verifies the recorded value byte-for-byte.
    pub fn read(
        frozen: &Frozen,
        projection: &Value,
        recorded: &Value,
        deadline: u64,
    ) -> io::Result<Self> {
        let owner = Owner::of(frozen)?;
        match frozen.workload() {
            Workload::QemuHvf(workload) => Ok(Self::Qemu(qemu_runtime::Runtime::open(
                Selection::new(workload),
                projection,
                &owner.source,
                &format!("sha256:{}", owner.action),
                &mut Reader::default(),
                deadline,
            )?)),
            Workload::Containerization(_) => {
                Ok(Self::Containerization(containerization::Runtime::reopen(
                    &owner.expected(frozen, projection)?,
                    recorded,
                    deadline,
                )?))
            }
        }
    }
    pub fn workload_matches(&self, frozen: &Frozen) -> bool {
        matches!(
            (self, frozen.workload()),
            (Self::Qemu(_), Workload::QemuHvf(_))
                | (Self::Containerization(_), Workload::Containerization(_))
        )
    }
    pub fn value(&self) -> &Value {
        match self {
            Self::Qemu(v) => v.value(),
            Self::Containerization(v) => v.value(),
        }
    }
    pub fn bindings(&self) -> Vec<Value> {
        match self {
            Self::Qemu(v) => v.bindings(),
            Self::Containerization(v) => v.bindings(),
        }
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.unchanged(deadline),
            Self::Containerization(v) => v.unchanged(deadline),
        }
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.metadata_unchanged(deadline),
            Self::Containerization(v) => v.metadata_unchanged(deadline),
        }
    }
}

pub enum Stopped {
    Qemu(qemu_stopped::Stopped),
    Containerization(containerization::Stopped),
}
impl Stopped {
    pub fn read(frozen: &Frozen, projection: &Value, deadline: u64) -> io::Result<Self> {
        let owner = Owner::of(frozen)?;
        match frozen.workload() {
            Workload::QemuHvf(workload) => Ok(Self::Qemu(qemu_stopped::Stopped::open(
                Selection::new(workload),
                projection,
                &owner.source,
                &format!("sha256:{}", owner.action),
                &mut Reader::default(),
                deadline,
            )?)),
            Workload::Containerization(_) => Ok(Self::Containerization(
                containerization::Stopped::open(&owner.expected(frozen, projection)?, deadline)?,
            )),
        }
    }
    pub fn workload_matches(&self, frozen: &Frozen) -> bool {
        matches!(
            (self, frozen.workload()),
            (Self::Qemu(_), Workload::QemuHvf(_))
                | (Self::Containerization(_), Workload::Containerization(_))
        )
    }
    pub fn value(&self) -> &Value {
        match self {
            Self::Qemu(v) => v.value(),
            Self::Containerization(v) => v.value(),
        }
    }
    pub fn bindings(&self) -> Vec<Value> {
        match self {
            Self::Qemu(v) => v.bindings(),
            Self::Containerization(v) => v.bindings(),
        }
    }
    pub(crate) fn deadline(&self) -> u64 {
        match self {
            Self::Qemu(v) => v.deadline(),
            Self::Containerization(v) => v.deadline(),
        }
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.check(deadline),
            Self::Containerization(v) => v.check(deadline),
        }
    }
    pub fn metadata_check(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.metadata_check(deadline),
            Self::Containerization(v) => v.metadata_check(deadline),
        }
    }
}

/// The containment scope recorded in a terminal. A workload that no longer
/// runs has no terminal.
pub fn containment_scope(workload: Workload) -> io::Result<&'static str> {
    match workload {
        Workload::QemuHvf(_) => Ok("kagiroi_guest_workload_only"),
        Workload::Containerization(MODE) => Ok(CONTAINMENT_SCOPE),
        Workload::Containerization(_) => Err(invalid()),
    }
}
