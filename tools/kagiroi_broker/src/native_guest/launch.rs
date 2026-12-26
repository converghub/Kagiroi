//! The main guest controller/xtask identity while it is still behind its exec
//! gate. This signature is distinct from both generic and auxiliary launches.
use super::{
    prebound::{self, Frozen},
    resources::{Inputs, Resources},
};
use crate::{fsio, hostproc, protected_data as data};
use data::Blob;
use kagiroi_pqc::{Keypair, Signer as _, SigningKey};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::PathBuf,
};

const DOMAIN: &[u8] = b"Kagiroi.NativeGuestLaunchV1\0";
pub struct Signer {
    key: Option<SigningKey>,
    verification_key: String,
}
impl Signer {
    pub fn new() -> io::Result<Self> {
        let mut seed = zeroize::Zeroizing::new([0; 32]);
        std::fs::File::open("/dev/urandom")?.read_exact(&mut seed[..])?;
        let key = SigningKey::from_seed((&*seed).into());
        Ok(Self {
            verification_key: hex::encode(key.verifying_key().encode()),
            key: Some(key),
        })
    }
    pub fn verification_key(&self) -> &str {
        &self.verification_key
    }
    fn seal(&mut self, value: &mut Value) -> io::Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| data::invalid("native_guest_signer_consumed"))?;
        value["signature_algorithm"] = json!(kagiroi_pqc::ALGORITHM);
        let mut message = DOMAIN.to_vec();
        message.extend_from_slice(&data::encode(value));
        value["signature"] = json!(hex::encode(key.sign(&message).encode()));
        Ok(())
    }
}
fn stages(frozen: &Frozen) -> [PathBuf; 2] {
    let root = frozen.blob().path.parent().unwrap();
    [
        root.join(".launch.stage.json"),
        root.join(".launch.write.json"),
    ]
}
fn unsigned(
    frozen: &Frozen,
    birth: &hostproc::Observation,
    resources: &Resources,
) -> io::Result<Value> {
    let pre = frozen.blob().json()?;
    if birth.pid <= 1
        || birth.parent_pid as i64 != pre["owner_pid"].as_i64().unwrap_or(0)
        || birth.pid == birth.parent_pid
        || birth.session_id != birth.pid
        || birth.process_group_id != birth.pid
        || birth.terminal_state
        || !birth
            .start_token
            .strip_prefix("sha256:")
            .is_some_and(data::hex64)
    {
        return Err(data::invalid("native_guest_launch_birth_invalid"));
    }
    Ok(
        json!({"schema":"kagiroi.build_broker.native_guest_launch.v1", "contract":prebound::MAIN_LAUNCH_CONTRACT,
        "role":"diagnostic_fallback", "execution_class":frozen.workload().execution_class(),
        "action_id":pre["action_id"],"lease_epoch":pre["lease_epoch"],"owner_nonce":pre["owner_nonce"],
        "owner_pid":pre["owner_pid"],"owner_start_token":pre["owner_start_token"],
        "source_generation":pre["source_generation"],"policy_sha256":pre["policy_sha256"],
        "prebound_digest":frozen.blob().digest,"pid":birth.pid,"start_token":birth.start_token,
        "parent_pid":birth.parent_pid,"session_id":birth.session_id,"process_group_id":birth.process_group_id,
        "execution_resources":resources.value(),"recorded_at":hostproc::now_utc(),
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}

/// The caller has already admitted the exact workload projection and holds
/// the still-gated main child. The fence must recheck current Active, source,
/// policy and workload inputs. No exec grant or authority projection occurs
/// here, and a success is not a guest terminal or a stopped-VM witness.
pub fn publish(
    frozen: &Frozen,
    signer: &mut Signer,
    birth: &hostproc::Observation,
    resources: &Resources,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Launch> {
    fence()?;
    let pre = frozen.blob().json()?;
    let owner = hostproc::observe_detail(std::process::id() as i32)
        .map_err(|_| data::invalid("native_guest_owner_unavailable"))?;
    if owner.terminal_state
        || pre["owner_pid"] != owner.pid
        || pre["owner_start_token"] != owner.start_token
        || signer.verification_key() != frozen.main_verification_key()
        || !frozen.unchanged()
        || hostproc::observe_detail(birth.pid).ok().as_ref() != Some(birth)
        || stages(frozen).iter().any(|p| fsio::lexists(p))
        || fsio::lexists(&prebound::launch_path(frozen.owner()))
    {
        return Err(data::invalid("native_guest_launch_fence_changed"));
    }
    resources.verify_empty_publications(frozen)?;
    let inputs = resources.observe_custody_inputs(frozen)?;
    let mut value = unsigned(frozen, birth, resources)?;
    signer.seal(&mut value)?;
    let [stage, write] = stages(frozen);
    fsio::publish_fixed(
        &prebound::launch_path(frozen.owner()),
        &stage,
        &write,
        &data::encode(&value),
    )?;
    let launch = Launch::read(frozen)?;
    fence()?;
    if !launch.unchanged(frozen)
        || !inputs.unchanged(frozen)
        || hostproc::observe_detail(birth.pid).ok().as_ref() != Some(birth)
    {
        return Err(data::invalid("native_guest_changed_before_exec_grant"));
    }
    resources.verify_empty_publications(frozen)?;
    Ok(launch)
}

pub struct Launch {
    blob: Blob,
    held: data::HeldBlob,
    prebound_digest: String,
    birth: hostproc::Observation,
    resources: Resources,
    inputs: Inputs,
}
impl Launch {
    pub fn read(frozen: &Frozen) -> io::Result<Self> {
        let invalid = || data::invalid("native_guest_launch_invalid");
        let blob = Blob::read(
            &prebound::launch_path(frozen.owner()),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let value = blob.json()?;
        let pre = frozen.blob().json()?;
        if !data::keys(
            &value,
            &[
                "schema",
                "contract",
                "role",
                "execution_class",
                "action_id",
                "lease_epoch",
                "owner_nonce",
                "owner_pid",
                "owner_start_token",
                "source_generation",
                "policy_sha256",
                "prebound_digest",
                "pid",
                "start_token",
                "parent_pid",
                "session_id",
                "process_group_id",
                "execution_resources",
                "recorded_at",
                "signature_algorithm",
                "signature",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        ) || blob.bytes != data::encode(&value)
            || value["schema"] != "kagiroi.build_broker.native_guest_launch.v1"
            || value["contract"] != prebound::MAIN_LAUNCH_CONTRACT
            || value["role"] != "diagnostic_fallback"
            || value["execution_class"] != frozen.workload().execution_class()
            || value["prebound_digest"] != frozen.blob().digest
            || value["recorded_at"].as_str().is_none_or(|s| s.is_empty())
            || !data::digest(&value["start_token"])
            || value["acceptance_eligible"] != false
            || value["release_proof"] != false
            || value["direct_merge"] != false
        {
            return Err(invalid());
        }
        for key in [
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "owner_pid",
            "owner_start_token",
            "source_generation",
            "policy_sha256",
        ] {
            if value[key] != pre[key] {
                return Err(invalid());
            }
        }
        let pid = value["pid"]
            .as_i64()
            .filter(|p| *p > 1 && *p <= i64::from(i32::MAX))
            .ok_or_else(invalid)? as i32;
        if value["parent_pid"] != pre["owner_pid"]
            || value["pid"] == pre["owner_pid"]
            || value["session_id"] != pid
            || value["process_group_id"] != pid
        {
            return Err(invalid());
        }
        let signature = value["signature"].as_str().ok_or_else(invalid)?;
        let mut unsigned = value.clone();
        unsigned.as_object_mut().unwrap().remove("signature");
        let mut message = DOMAIN.to_vec();
        message.extend_from_slice(&data::encode(&unsigned));
        prebound::key(frozen.main_verification_key())?
            .verify(
                value["signature_algorithm"].as_str().unwrap_or(""),
                &message,
                signature,
            )
            .map_err(|_| data::invalid("native_guest_launch_signature_mismatch"))?;
        let resources = Resources::from_value(frozen, &value["execution_resources"])?;
        let inputs = resources.observe_custody_inputs(frozen)?;
        let birth = hostproc::Observation {
            pid,
            start_token: value["start_token"].as_str().unwrap().into(),
            parent_pid: pre["owner_pid"].as_i64().unwrap() as i32,
            session_id: pid,
            process_group_id: pid,
            terminal_state: false,
        };
        let held = blob.hold()?;
        let launch = Self {
            blob,
            held,
            prebound_digest: frozen.blob().digest.clone(),
            birth,
            resources,
            inputs,
        };
        if !launch.unchanged(frozen) {
            return Err(invalid());
        }
        Ok(launch)
    }
    pub fn unchanged(&self, frozen: &Frozen) -> bool {
        self.prebound_digest == frozen.blob().digest
            && frozen.unchanged()
            && self.held.unchanged()
            && self.inputs.unchanged(frozen)
            && !stages(frozen).iter().any(|p| fsio::lexists(p))
    }
    pub fn blob(&self) -> &Blob {
        &self.blob
    }
    pub fn birth(&self) -> &hostproc::Observation {
        &self.birth
    }
    pub fn resources(&self) -> &Resources {
        &self.resources
    }
    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }
}

#[cfg(test)]
mod tests {
    use super::super::workload::{Containerization, Qemu, Workload};
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    fn fixture() -> (tempfile::TempDir, Frozen, Signer, Value) {
        fixture_for(Workload::QemuHvf(Qemu::DawnVirglShared))
    }
    fn fixture_for(workload: Workload) -> (tempfile::TempDir, Frozen, Signer, Value) {
        let (temporary, frozen, value) = super::super::resources::fixture_for(workload);
        let resources = Resources::from_value(&frozen, &value).unwrap();
        let birth = hostproc::Observation {
            pid: 43,
            start_token: format!("sha256:{}", "a".repeat(64)),
            parent_pid: 42,
            session_id: 43,
            process_group_id: 43,
            terminal_state: false,
        };
        let key = SigningKey::from_seed((&[1; 32]).into());
        let signer = Signer {
            verification_key: hex::encode(key.verifying_key().encode()),
            key: Some(key),
        };
        let value = unsigned(&frozen, &birth, &resources).unwrap();
        (temporary, frozen, signer, value)
    }
    fn write(frozen: &Frozen, value: &Value) {
        fs::write(prebound::launch_path(frozen.owner()), data::encode(value)).unwrap();
        fs::set_permissions(
            prebound::launch_path(frozen.owner()),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    #[test]
    fn guest_signature_is_distinct_from_the_generic_launch_and_is_one_use() {
        let (_temporary, frozen, mut signer, mut value) = fixture();
        signer.seal(&mut value).unwrap();
        write(&frozen, &value);
        let launch = Launch::read(&frozen).unwrap();
        assert_eq!(launch.birth().pid, 43);
        assert!(launch.unchanged(&frozen));
        assert!(signer.seal(&mut value).is_err());
        for domain in [b"Kagiroi.NativeLaunchV1\0".as_slice(), b"\0".as_slice()] {
            value.as_object_mut().unwrap().remove("signature");
            let mut message = domain.to_vec();
            message.extend_from_slice(&data::encode(&value));
            value["signature"] = json!(hex::encode(
                SigningKey::from_seed((&[1; 32]).into())
                    .sign(&message)
                    .encode()
            ));
            write(&frozen, &value);
            assert!(Launch::read(&frozen).is_err());
        }
    }
    #[test]
    fn changed_process_class_resources_and_proof_flags_are_rejected() {
        let (_temporary, frozen, mut signer, mut value) = fixture();
        signer.seal(&mut value).unwrap();
        for (key, replacement) in [
            ("pid", json!(44)),
            ("parent_pid", json!(41)),
            ("execution_class", json!("authority-free-local-diagnostic")),
            ("direct_merge", json!(true)),
            (
                "execution_resources",
                crate::native_resources::Resources::default().value(),
            ),
        ] {
            let mut changed = value.clone();
            changed[key] = replacement;
            write(&frozen, &changed);
            assert!(Launch::read(&frozen).is_err(), "{key}");
        }
    }

    #[test]
    fn containerization_signed_launch_reads_only_its_own_resource_variant() {
        let (_temporary, frozen, mut signer, mut value) = fixture_for(Workload::Containerization(
            Containerization::BoundaryPolicyCapture,
        ));
        signer.seal(&mut value).unwrap();
        write(&frozen, &value);
        let launch = Launch::read(&frozen).unwrap();
        assert!(launch.unchanged(&frozen));
    }

    #[test]
    fn rewriting_any_bound_record_with_original_bytes_and_mtime_expires_the_chain() {
        for target in 0..3 {
            let (_temporary, frozen, mut signer, mut value) = fixture();
            signer.seal(&mut value).unwrap();
            write(&frozen, &value);
            let launch = Launch::read(&frozen).unwrap();
            let blob = match target {
                0 => frozen.blob(),
                1 => launch.blob(),
                _ => launch.inputs().projection(),
            };
            let before = fs::metadata(&blob.path).unwrap();
            crate::test_files::next_file_time();
            fs::write(&blob.path, &blob.bytes).unwrap();
            let file = fs::OpenOptions::new().write(true).open(&blob.path).unwrap();
            file.set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
                .unwrap();
            assert_eq!(
                fs::metadata(&blob.path).unwrap().modified().unwrap(),
                before.modified().unwrap()
            );
            assert_eq!(fs::read(&blob.path).unwrap(), blob.bytes);
            assert!(!launch.unchanged(&frozen), "record {target}");
        }
    }
}
