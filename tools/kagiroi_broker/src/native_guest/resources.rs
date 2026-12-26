//! Exclusive guest resources. The projection reference binds bytes only;
//! each workload's verifier must establish their meaning before execution.
//! V4/V5 are decoded exclusively by the unchanged native_resources reader.
use super::{
    prebound::Frozen,
    workload::{Containerization, Qemu, Workload},
};
use crate::{fsio, protected_data as data, reserved_publication};
use data::Blob;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, path::PathBuf};

pub const CONTRACT: &str = "NativeExecutionResourcesV6";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    path: PathBuf,
    digest: String,
}
impl Reference {
    fn valid(&self, path: PathBuf) -> bool {
        self.path.as_os_str() == path.as_os_str()
            && self.digest.strip_prefix("sha256:").is_some_and(data::hex64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case", deny_unknown_fields)]
enum Guest {
    QemuHvf {
        workload: Qemu,
        projection: Reference,
    },
    Containerization {
        workload: Containerization,
        projection: Reference,
    },
}
impl Guest {
    fn workload(&self) -> Workload {
        match self {
            Self::QemuHvf { workload, .. } => Workload::QemuHvf(*workload),
            Self::Containerization { workload, .. } => Workload::Containerization(*workload),
        }
    }
    fn projection(&self) -> &Reference {
        match self {
            Self::QemuHvf { projection, .. } | Self::Containerization { projection, .. } => {
                projection
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    contract: String,
    owner_publications: reserved_publication::Bindings,
    guest: Guest,
}

impl Resources {
    /// The original publication reservations and frozen projection are kept.
    pub(crate) fn qemu(
        frozen: &Frozen,
        publications: &reserved_publication::Owner,
    ) -> io::Result<Self> {
        let Workload::QemuHvf(workload) = frozen.workload() else {
            return Err(data::invalid("native_qemu_resources_workload_invalid"));
        };
        let value = Self {
            contract: CONTRACT.into(),
            owner_publications: publications.bindings(),
            guest: Guest::QemuHvf {
                workload,
                projection: Reference {
                    path: projection_path(frozen),
                    digest: frozen.projection_record_digest().into(),
                },
            },
        };
        Self::from_value(frozen, &value.value())?;
        value.verify_empty_publications(frozen)?;
        Ok(value)
    }

    /// Only the VM command uses this constructor. The
    /// variant carries no authority field; the frozen projection is kept.
    pub(crate) fn containerization(
        frozen: &Frozen,
        publications: &reserved_publication::Owner,
    ) -> io::Result<Self> {
        let Workload::Containerization(workload) = frozen.workload() else {
            return Err(data::invalid(
                "native_containerization_resources_workload_invalid",
            ));
        };
        if workload != crate::containerization_projection::MODE {
            return Err(data::invalid(
                "native_containerization_resources_mode_retired",
            ));
        }
        let value = Self {
            contract: CONTRACT.into(),
            owner_publications: publications.bindings(),
            guest: Guest::Containerization {
                workload,
                projection: Reference {
                    path: projection_path(frozen),
                    digest: frozen.projection_record_digest().into(),
                },
            },
        };
        Self::from_value(frozen, &value.value())?;
        value.verify_empty_publications(frozen)?;
        Ok(value)
    }

    pub fn from_value(frozen: &Frozen, value: &Value) -> io::Result<Self> {
        let invalid = || data::invalid("native_guest_resources_invalid");
        let record: Self = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        let projection = record.guest.projection();
        if record.contract != CONTRACT
            || serde_json::to_value(&record).map_err(|_| invalid())? != *value
            || record.guest.workload() != frozen.workload()
            || !projection.valid(projection_path(frozen))
            || projection.digest != frozen.projection_record_digest()
            || !frozen.unchanged()
        {
            return Err(invalid());
        }
        record.owner_publications.validate(frozen.owner())?;
        Ok(record)
    }
    /// The original signed owner publication reservations.
    pub(crate) fn owner_publication_bindings(&self) -> &reserved_publication::Bindings {
        &self.owner_publications
    }
    pub fn value(&self) -> Value {
        serde_json::to_value(self).expect("finite guest resources")
    }
    /// The signed original owner reservations (read-only).
    pub(crate) fn owner_publications(&self) -> &reserved_publication::Bindings {
        &self.owner_publications
    }

    /// Re-read retained public inputs. This is custody, not validation of
    /// boot/build/VM or QEMU workload semantics and not a guest-stopped proof.
    pub fn observe_custody_inputs(&self, frozen: &Frozen) -> io::Result<Inputs> {
        Self::from_value(frozen, &self.value())?;
        let projection = Blob::read(
            &projection_path(frozen),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let value = projection.json()?;
        if !value.is_object()
            || projection.bytes != data::encode(&value)
            || projection.digest != self.guest.projection().digest
            || [".projection.stage.json", ".projection.write.json"]
                .iter()
                .any(|name| fsio::lexists(&projection.path.with_file_name(name)))
        {
            return Err(data::invalid("native_guest_projection_record_changed"));
        }
        let projection_held = projection.hold()?;
        let inputs = Inputs {
            projection,
            projection_held,
        };
        if !inputs.unchanged(frozen) {
            return Err(data::invalid("native_guest_inputs_changed"));
        }
        Ok(inputs)
    }
    pub fn verify_empty_publications(&self, frozen: &Frozen) -> io::Result<()> {
        Self::from_value(frozen, &self.value())?;
        self.owner_publications.verify_empty(frozen.owner(), None)
    }

    pub(crate) fn verify_successful_owner_publications(&self, frozen: &Frozen) -> io::Result<()> {
        Self::from_value(frozen, &self.value())?;
        self.owner_publications
            .check_namespace(frozen.owner(), None)?;
        self.owner_publications.verify_closed(frozen.owner(), true)
    }

    /// A failed guest owner keeps the signed diagnostic reservation empty.
    /// Result, publication and terminal must be the original completed slots.
    pub(crate) fn verify_failed_owner_publications(&self, frozen: &Frozen) -> io::Result<()> {
        Self::from_value(frozen, &self.value())?;
        self.owner_publications
            .check_namespace(frozen.owner(), None)?;
        self.owner_publications.verify_closed(frozen.owner(), false)
    }

    /// The successful host diagnostic uses its original signed reservation.
    /// Its nested guest verdict is checked separately by the guest reader.
    pub(crate) fn verify_published_diagnostic(
        &self,
        frozen: &Frozen,
        bytes: &[u8],
    ) -> io::Result<()> {
        Self::from_value(frozen, &self.value())?;
        let owner = frozen.owner();
        self.owner_publications.check_namespace(owner, None)?;
        let stem = "native-same-posix-session-diagnostic";
        let file = self
            .owner_publications
            .files
            .get(stem)
            .ok_or_else(|| data::invalid("native_guest_diagnostic_reservation_missing"))?;
        let (mask, observed) = reserved_publication::inspect(
            file,
            &reserved_publication::owner_slots(owner, stem)?,
            &[8],
        )?;
        if mask != 8 || observed != bytes {
            return Err(data::invalid("native_guest_diagnostic_reservation_changed"));
        }
        Ok(())
    }
}

pub fn projection_path(frozen: &Frozen) -> PathBuf {
    frozen.blob().path.with_file_name("projection.json")
}

pub struct Inputs {
    projection: Blob,
    projection_held: data::HeldBlob,
}
impl Inputs {
    pub fn projection(&self) -> &Blob {
        &self.projection
    }
    pub fn unchanged(&self, frozen: &Frozen) -> bool {
        frozen.unchanged()
            && self.projection_held.unchanged()
            && self.projection.digest == frozen.projection_record_digest()
            && [".projection.stage.json", ".projection.write.json"]
                .iter()
                .all(|name| !fsio::lexists(&self.projection.path.with_file_name(name)))
    }
}

#[cfg(test)]
pub(super) fn fixture_for(workload: Workload) -> (tempfile::TempDir, Frozen, Value) {
    tests::fixture_for(workload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_guest::prebound;
    use serde_json::json;
    use std::{fs, os::unix::fs::PermissionsExt};

    pub(super) fn fixture() -> (tempfile::TempDir, Frozen, Value) {
        fixture_for(Workload::QemuHvf(Qemu::DawnVirglShared))
    }
    pub(super) fn fixture_for(workload: Workload) -> (tempfile::TempDir, Frozen, Value) {
        let (temporary, mut active, mut pre) = prebound::fixture();
        pre["workload"] = json!(workload);
        pre["execution_class"] = json!(workload.execution_class());
        active.execution_class = workload.execution_class().into();
        let payload = data::encode(&json!({"schema":"synthetic.custody_input.v1"}));
        let digest = fsio::sha256_label(&payload);
        let projection = prebound::directory(&active.owner_evidence_root).join("projection.json");
        fs::write(&projection, payload).unwrap();
        fs::set_permissions(&projection, fs::Permissions::from_mode(0o600)).unwrap();
        pre["projection_digest"] = json!(digest);
        let pre_bytes = data::encode(&pre);
        fs::write(prebound::path(&active.owner_evidence_root), &pre_bytes).unwrap();
        active.value["process_custody"]["prebound_digest"] = json!(fsio::sha256_label(&pre_bytes));
        let frozen = Frozen::read(&active).unwrap();
        let owner = reserved_publication::Owner::prepare(frozen.owner()).unwrap();
        let mut guest = serde_json::to_value(workload).unwrap();
        guest["projection"] = json!({"path":projection,"digest":digest});
        let value = json!({"contract":CONTRACT,"owner_publications":owner.bindings(),
            "guest":guest});
        (temporary, frozen, value)
    }

    #[test]
    fn exclusive_v6_does_not_extend_v4_or_mint_workload_acceptance() {
        let (_temporary, frozen, value) = fixture();
        let record = Resources::from_value(&frozen, &value).unwrap();
        record.verify_empty_publications(&frozen).unwrap();
        let input = record.observe_custody_inputs(&frozen).unwrap();
        assert!(input.unchanged(&frozen));
        // The synthetic body is only a bound byte record. No workload
        // semantics are asserted by this layer or these tests.
        assert_eq!(
            input.projection.json().unwrap()["schema"],
            "synthetic.custody_input.v1"
        );
        assert!(crate::native_resources::Resources::from_value(&value, frozen.owner()).is_err());
        assert!(
            Resources::from_value(
                &frozen,
                &crate::native_resources::Resources::default().value()
            )
            .is_err()
        );
    }
    #[test]
    fn wrong_variant_unknown_field_and_owner_reservations_are_rejected() {
        let (_temporary, frozen, value) = fixture();
        for mutation in 0..6 {
            let mut changed = value.clone();
            match mutation {
                0 => changed["guest"]["backend"] = json!("containerization"),
                1 => changed["guest"]["workload"] = json!("input_vm_capture"),
                2 => {
                    changed["guest"]["auth_auxiliary"] = json!({"path":frozen.owner().join("launch.json"),"digest":format!("sha256:{}","1".repeat(64))})
                }
                3 => changed["owner_publications"] = Value::Null,
                4 => {
                    changed["guest"]["projection"]["path"] =
                        json!(frozen.owner().join("foreign.json"))
                }
                5 => {
                    changed["guest"]["projection"]["digest"] =
                        json!(format!("sha256:{}", "f".repeat(64)))
                }
                _ => unreachable!(),
            }
            assert!(
                Resources::from_value(&frozen, &changed).is_err(),
                "mutation {mutation}"
            );
        }
    }
    #[test]
    fn same_byte_projection_replacement_and_partial_stage_expire_held_inputs() {
        let (_temporary, frozen, value) = fixture();
        let record = Resources::from_value(&frozen, &value).unwrap();
        let input = record.observe_custody_inputs(&frozen).unwrap();
        let replacement = projection_path(&frozen).with_file_name("replacement.json");
        fs::write(&replacement, &input.projection.bytes).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&replacement, projection_path(&frozen)).unwrap();
        assert!(!input.unchanged(&frozen));
        let input = record.observe_custody_inputs(&frozen).unwrap();
        fs::write(
            projection_path(&frozen).with_file_name(".projection.stage.json"),
            b"partial",
        )
        .unwrap();
        assert!(!input.unchanged(&frozen));
        assert!(record.observe_custody_inputs(&frozen).is_err());
    }

    #[test]
    fn containerization_has_no_authority_fields_and_preserves_exact_class() {
        let (_temporary, frozen, value) = fixture_for(Workload::Containerization(
            Containerization::BoundaryPolicyCapture,
        ));
        let resources = Resources::from_value(&frozen, &value).unwrap();
        let input = resources.observe_custody_inputs(&frozen).unwrap();
        assert!(input.unchanged(&frozen));
        let mut changed = value.clone();
        changed["guest"]["auth_auxiliary"] = Value::Null;
        assert!(Resources::from_value(&frozen, &changed).is_err());
        changed = value.clone();
        changed["guest"]["workload"] = json!("dawn_virgl_shared");
        assert!(Resources::from_value(&frozen, &changed).is_err());
    }
}
