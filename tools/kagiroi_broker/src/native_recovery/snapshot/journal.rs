//! Once the abort plan is durable, it is the single source for consumed
//! journal bytes. Remaining original slots still have to match their frozen
//! inode, birth, content stamp and complete no-replace publication topology.
use super::{decoded, payload};
use crate::{
    fsio,
    native_recovery::publication::{Fixed, Pinned, PinnedBinding},
    native_resources::DeviceRule,
    protected_data as data,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    path: PathBuf,
    digest: String,
    payload_b64: String,
    origin: PinnedBinding,
}
pub(super) struct Journal {
    root: PathBuf,
    stem: String,
    saved: Saved,
    pin: Option<Pinned>,
    devices: DeviceRule,
    pub bytes: Vec<u8>,
}
impl Journal {
    /// None means there is no durable plan yet; Some(null) is an explicit
    /// plan assertion that this journal never existed.
    pub fn load(root: &Path, stem: &str, saved: Option<&Value>) -> io::Result<Option<Self>> {
        Self::load_under(root, stem, saved, DeviceRule::Signed)
    }
    /// `load` with the caller's device rule for the saved owner directory
    /// binding: `DeviceRule::Workspace` only for the retired journals of a
    /// bundle that an earlier flight published.
    pub fn load_under(
        root: &Path,
        stem: &str,
        saved: Option<&Value>,
        devices: DeviceRule,
    ) -> io::Result<Option<Self>> {
        let fixed = Fixed::owner(root, stem)?;
        let present = fixed.slots().iter().any(|p| fsio::lexists(p));
        if saved.is_some_and(Value::is_null) {
            if present {
                return Err(data::invalid("native_snapshot_unplanned_journal"));
            }
            return Ok(None);
        }
        let (saved, bytes, pin) = if let Some(value) = saved {
            let record: Saved = serde_json::from_value(value.clone())
                .map_err(|_| data::invalid("native_snapshot_saved_journal_invalid"))?;
            let bytes = decoded(value)?;
            record.origin.validate(&fixed.path, &bytes)?;
            if record.path != fixed.path
                || serde_json::to_value(&record).map_err(io::Error::other)? != *value
            {
                return Err(data::invalid("native_snapshot_saved_journal_path_invalid"));
            }
            let pin = if present {
                let pin = fixed.pin()?;
                if pin.bytes != bytes || pin.binding()? != record.origin.under(devices) {
                    return Err(data::invalid("native_snapshot_saved_journal_rebound"));
                }
                Some(pin)
            } else {
                None
            };
            (record, bytes, pin)
        } else {
            if !present {
                return Ok(None);
            }
            let pin = fixed.pin()?;
            let mut value = payload(
                Path::new(pin.reference()["path"].as_str().unwrap()),
                &pin.bytes,
            );
            value["origin"] = serde_json::to_value(pin.binding()?).map_err(io::Error::other)?;
            let saved: Saved = serde_json::from_value(value).map_err(io::Error::other)?;
            let bytes = pin.bytes.clone();
            (saved, bytes, Some(pin))
        };
        devices.require_directory(
            &saved.origin.file.directory,
            true,
            "native_snapshot_journal_directory_changed",
        )?;
        Ok(Some(Self {
            root: root.into(),
            stem: stem.into(),
            saved,
            pin,
            devices,
            bytes,
        }))
    }
    pub fn reference(&self) -> Value {
        json!({"path":self.saved.path,"digest":self.saved.digest})
    }
    pub fn saved(&self) -> Value {
        serde_json::to_value(&self.saved).expect("saved journal uses JSON primitives")
    }
    pub fn unchanged(&self) -> bool {
        self.devices
            .directory(&self.saved.origin.file.directory)
            .unchanged(true)
            && match &self.pin {
                Some(pin) => pin.unchanged(),
                None => Fixed::owner(&self.root, &self.stem)
                    .and_then(|f| f.topology())
                    .is_ok_and(|(mask, _)| mask == 0),
            }
    }
    pub fn normalize(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        if !self.unchanged() {
            return Err(data::invalid("native_snapshot_journal_changed"));
        }
        if let Some(pin) = &self.pin {
            pin.publish(fence)?;
        }
        Ok(())
    }
    pub fn retire(
        root: &Path,
        stem: &str,
        saved: &Value,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        for _ in 0..4 {
            fence()?;
            let journal = Self::load(root, stem, Some(saved))?
                .ok_or_else(|| data::invalid("native_snapshot_retirement_record_missing"))?;
            if journal.pin.is_none() {
                return Ok(());
            }
            let fixed = Fixed::owner(root, stem)?;
            let path = fixed
                .slots()
                .into_iter()
                .find(|p| fsio::lexists(p))
                .ok_or_else(|| data::invalid("native_snapshot_retirement_frontier_missing"))?;
            fence()?;
            if !journal.unchanged() {
                return Err(data::invalid("native_snapshot_retirement_record_changed"));
            }
            fs::remove_file(path)?;
            fsio::fsync_dir(root)?;
            fence()?;
        }
        Err(data::invalid("native_snapshot_retirement_incomplete"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn saved_plan_keeps_complete_journal_bytes_but_rejects_a_same_byte_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = root.join("snapshot-publication-intent.json");
        data::write_json(&path, &json!({"complete":true})).unwrap();
        let journal = Journal::load(&root, "snapshot-publication-intent", None)
            .unwrap()
            .unwrap();
        let saved = journal.saved();
        let bytes = journal.bytes.clone();
        fs::rename(&path, root.join("retained.json")).unwrap();
        let absent = Journal::load(&root, "snapshot-publication-intent", Some(&saved))
            .unwrap()
            .unwrap();
        assert_eq!(absent.bytes, bytes);
        assert!(absent.unchanged());
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!absent.unchanged());
        assert!(Journal::load(&root, "snapshot-publication-intent", Some(&saved)).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(Journal::load(&root, "snapshot-publication-intent", Some(&Value::Null)).is_err());
    }
    /// The retired journals of a bundle that an earlier flight published:
    /// only the device number of the saved owner directory may differ after
    /// a host restart, and only under the workspace rule.
    #[test]
    fn a_saved_journal_signed_before_a_restart_differs_only_in_its_device() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join("snapshot-publication-intent.json");
        data::write_json(&path, &json!({"complete":true})).unwrap();
        let mut saved = Journal::load(&root, "snapshot-publication-intent", None)
            .unwrap()
            .unwrap()
            .saved();
        let device = fs::metadata(&root).unwrap().dev();
        for pointer in [
            "/origin/file/directory/identity/device",
            "/origin/file/identity/device",
        ] {
            *saved.pointer_mut(pointer).unwrap() = json!(device + 1);
        }
        let load = |saved: &Value, devices| {
            Journal::load_under(&root, "snapshot-publication-intent", Some(saved), devices)
        };
        // Still published: its pinned binding is compared under the rule.
        load(&saved, DeviceRule::Workspace(device))
            .unwrap()
            .unwrap();
        // Retired (consumed): only the saved owner directory remains bound.
        fs::remove_file(&path).unwrap();
        let retired = load(&saved, DeviceRule::Workspace(device))
            .unwrap()
            .unwrap();
        assert!(retired.unchanged());
        let strict = load(&saved, DeviceRule::Signed).err().unwrap();
        assert_eq!(
            strict.to_string(),
            "native_snapshot_journal_directory_changed"
        );
        assert_eq!(
            crate::native_resources::IdentityMismatch::detail(&strict).unwrap()["differences"][0]["field"],
            "device"
        );
        assert!(load(&saved, DeviceRule::Workspace(device + 7)).is_err());
        let mut moved = saved.clone();
        let inode = moved
            .pointer("/origin/file/directory/identity/inode")
            .unwrap()
            .as_u64()
            .unwrap();
        *moved
            .pointer_mut("/origin/file/directory/identity/inode")
            .unwrap() = json!(inode + 1);
        assert!(load(&moved, DeviceRule::Workspace(device)).is_err());
    }
    #[test]
    fn partial_and_unknown_journals_do_not_fall_back_to_missing_input() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        assert!(
            Journal::load(&root, "publication-decision", None)
                .unwrap()
                .is_none()
        );
        let path = root.join(".publication-decision.write.json");
        fs::write(&path, b"{\"partial\":").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Journal::load(&root, "publication-decision", None).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{\"partial\":");
    }
}
