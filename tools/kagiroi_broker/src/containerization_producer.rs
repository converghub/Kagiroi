//! Publication of the two producers of the VM command: the Swift runner and
//! the boundary policy workload. This module does not admit a VM or change an
//! execution class. Each producer has its own signed reservation.
mod active;
mod asset;
pub(crate) mod failure;
mod namespace;
mod owner;
pub(crate) mod plan_auth;
mod preimage;
pub(crate) mod publication;
mod reader;
mod seal;
mod workload;

pub use reader::{Verified, verify_completed};

use crate::{native_resources::PreparedFile, protected_data as data};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

const CONTRACT: &str = "NativeContainerizationProducerReservationV1";
const DIRECTORY: &str = "native-containerization-producer-reservation";
const FILE: &str = "receipt.bin";
const PLAN_DIRECTORY: &str = "native-containerization-producer-plan-reservation";
const PLAN_FILE: &str = "plan.bin";
const SWIFT_BINARY: &str = "out/swiftpm/containerization-controller-v1/out/Products/Debug/kagiroi-containerization-execution-binding-diagnostic";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    SwiftRunner,
    BoundaryPolicyWorkload,
}

impl Kind {
    pub(crate) fn command(self) -> Vec<&'static str> {
        match self {
            Self::BoundaryPolicyWorkload => vec![
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "boundary-policy-prepare",
            ],
            Self::SwiftRunner => vec![
                "/usr/bin/swift",
                "build",
                "--package-path",
                "tools/mac_vz_execution_domain/containerization_controller",
                "--scratch-path",
                "out/swiftpm/containerization-controller-v1",
                "--build-tests",
                "--disable-automatic-resolution",
                "--build-system",
                "swiftbuild",
            ],
        }
    }

    pub(crate) fn detect(command: &[Vec<u8>]) -> Option<Self> {
        [Self::SwiftRunner, Self::BoundaryPolicyWorkload]
            .into_iter()
            .find(|kind| {
                let exact = kind.command();
                exact.len() == command.len()
                    && exact.iter().zip(command).all(|(a, b)| a.as_bytes() == b)
            })
    }

    pub(crate) fn destination(self, workspace: &Path, source: &str) -> io::Result<PathBuf> {
        if !data::hex64(source)
            || data::normalized(workspace)? != workspace
            || !workspace.is_absolute()
        {
            return Err(data::invalid("containerization_producer_scope_invalid"));
        }
        Ok(workspace.join(match self {
            Self::SwiftRunner => format!("{SWIFT_BINARY}.kagiroi-build-receipt.json"),
            Self::BoundaryPolicyWorkload => {
                format!("out/run/boundary_policy-workload-input-v1-{source}/producer.json")
            }
        }))
    }

    pub(crate) fn mode(self) -> u32 {
        if self == Self::SwiftRunner {
            0o600
        } else {
            0o400
        }
    }
}

/// Signed in NativeLaunchV1 before the producer's child starts. The initial
/// inode is always 0600; only this contract permits a completed fixed
/// workload receipt to be sealed to 0400. Other resource kinds stay unchanged.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    contract: String,
    kind: Kind,
    workspace: PathBuf,
    source_generation: String,
    action_id: String,
    lease_epoch: u64,
    owner_nonce: String,
    command: Vec<String>,
    destination: PathBuf,
    reservation: PreparedFile,
    publication_plan: PreparedFile,
    plan_verification_key: String,
    previous: Option<preimage::Preimage>,
}

impl Binding {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        kind: Kind,
        workspace: &Path,
        source_generation: &str,
        action_id: &str,
        lease_epoch: u64,
        owner_nonce: &str,
        owner: &Path,
        plan_verification_key: &str,
        validate_previous: &mut impl FnMut(&serde_json::Value) -> io::Result<()>,
    ) -> io::Result<Self> {
        let destination = kind.destination(workspace, source_generation)?;
        let expected_owner = workspace
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(action_id)
            .join(format!("{lease_epoch}.{owner_nonce}"));
        if lease_epoch == 0
            || !data::hex64(action_id)
            || !data::hex64(owner_nonce)
            || owner != expected_owner
        {
            return Err(data::invalid("containerization_producer_owner_invalid"));
        }
        let original = data::Directory::private(owner)?;
        let previous = if kind == Kind::SwiftRunner {
            preimage::Preimage::observe(owner, &destination, validate_previous)?
        } else {
            if crate::fsio::lexists(&destination) {
                return Err(data::invalid(
                    "containerization_producer_destination_exists",
                ));
            }
            None
        };
        let value = Self {
            contract: CONTRACT.into(),
            kind,
            workspace: workspace.into(),
            source_generation: source_generation.into(),
            action_id: action_id.into(),
            lease_epoch,
            owner_nonce: owner_nonce.into(),
            command: kind.command().into_iter().map(String::from).collect(),
            destination,
            reservation: seal::reserve(owner)?,
            publication_plan: seal::reserve_plan(owner)?,
            plan_verification_key: plan_verification_key.into(),
            previous,
        };
        value.verify_empty(owner)?;
        if !original.unchanged() {
            return Err(data::invalid("containerization_producer_owner_changed"));
        }
        Ok(value)
    }

    pub(crate) fn validate(&self, owner: &Path) -> io::Result<()> {
        plan_auth::validate_key(&self.plan_verification_key)?;
        let expected_owner = self
            .workspace
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(&self.action_id)
            .join(format!("{}.{}", self.lease_epoch, self.owner_nonce));
        if self.contract != CONTRACT
            || self.lease_epoch == 0
            || !data::hex64(&self.action_id)
            || !data::hex64(&self.owner_nonce)
            || owner != expected_owner
            || self.command != self.kind.command()
            || self.destination
                != self
                    .kind
                    .destination(&self.workspace, &self.source_generation)?
            || self.reservation.path != owner.join(DIRECTORY).join(FILE)
            || self.reservation.directory.path != owner.join(DIRECTORY)
            || self.reservation.directory.identity.mode != 0o700
            || self.publication_plan.path != owner.join(PLAN_DIRECTORY).join(PLAN_FILE)
            || self.publication_plan.directory.path != owner.join(PLAN_DIRECTORY)
            || self.publication_plan.directory.identity.mode != 0o700
            || (self.publication_plan.identity.device == self.reservation.identity.device
                && self.publication_plan.identity.inode == self.reservation.identity.inode)
            || self.previous.is_some() && self.kind != Kind::SwiftRunner
        {
            return Err(data::invalid("containerization_producer_binding_invalid"));
        }
        PreparedFile::from_value(
            &serde_json::to_value(&self.reservation).map_err(io::Error::other)?,
            &self.reservation.path,
        )?;
        PreparedFile::from_value(
            &serde_json::to_value(&self.publication_plan).map_err(io::Error::other)?,
            &self.publication_plan.path,
        )?;
        if let Some(previous) = &self.previous {
            previous.validate(owner, &self.destination)?;
        }
        Ok(())
    }

    /// Historical validation is separate from this live pre-exec check.
    pub(crate) fn verify_empty(&self, owner: &Path) -> io::Result<()> {
        self.validate(owner)?;
        seal::verify_empty(&self.reservation)?;
        seal::verify_empty(&self.publication_plan)?;
        if let Some(previous) = &self.previous {
            previous.verify_before_exec()?;
        } else if crate::fsio::lexists(&self.destination) {
            return Err(data::invalid(
                "containerization_producer_destination_exists",
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_active(&self, active: &crate::scheduler::Active) -> io::Result<()> {
        self.validate(&active.owner_evidence_root)?;
        let seed = &active.value["result_seed"];
        if active.custody != crate::scheduler::Custody::Native
            || active.execution_class != "authority-free-local-diagnostic"
            || self.action_id != active.action
            || self.source_generation != active.generation
            || self.lease_epoch != active.epoch
            || self.owner_nonce != active.nonce
            || active.value["owner_repo_root"] != serde_json::json!(self.workspace)
            || seed["command"] != serde_json::json!(self.command)
            || active.value["capture"]["required"] != false
            || active.value["wrapper_capsule"]["required"] != false
            || seed["development_cycle_parent_observation"]["required"] != false
            || seed["artifact_writer"]["required"] != false
            || seed["feedback_only_broker_observation"]["required"] != false
        {
            return Err(data::invalid("containerization_producer_active_mismatch"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_existing_exact_producer_commands_are_recognized() {
        for kind in [Kind::SwiftRunner, Kind::BoundaryPolicyWorkload] {
            let exact: Vec<Vec<u8>> = kind
                .command()
                .iter()
                .map(|v| v.as_bytes().to_vec())
                .collect();
            assert_eq!(Kind::detect(&exact), Some(kind));
            let mut extra = exact.clone();
            extra.push(b"--other".to_vec());
            assert_eq!(Kind::detect(&extra), None);
            for i in 0..exact.len() {
                let mut missing = exact.clone();
                missing.remove(i);
                assert_eq!(Kind::detect(&missing), None);
                let mut changed = exact.clone();
                changed[i].push(b'x');
                assert_eq!(Kind::detect(&changed), None);
            }
        }
    }

    #[test]
    fn destination_and_seal_mode_belong_to_the_exact_kind_and_source() {
        let source = "a".repeat(64);
        let root = Path::new("/fixture");
        assert_eq!(
            Kind::SwiftRunner.destination(root, &source).unwrap(),
            root.join(format!("{SWIFT_BINARY}.kagiroi-build-receipt.json"))
        );
        assert_eq!(Kind::SwiftRunner.mode(), 0o600);
        let kind = Kind::BoundaryPolicyWorkload;
        assert_eq!(
            kind.destination(root, &source).unwrap(),
            root.join(format!(
                "out/run/boundary_policy-workload-input-v1-{source}/producer.json"
            ))
        );
        assert_eq!(kind.mode(), 0o400);
        assert!(kind.destination(root, "sha256:invalid").is_err());
        assert!(kind.destination(Path::new("relative"), &source).is_err());
    }
}
