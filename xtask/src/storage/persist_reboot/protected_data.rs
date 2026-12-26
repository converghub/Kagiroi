//! Acknowledged data for the private A/B experiment. Only a shadow is attached.
use super::*;
use crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProtectedData {
    pub(crate) source_run: String,
    pub(crate) disk_sha256: String,
    name_digest: String,
    payload_digest: String,
    save_receipt: String,
}
impl ProtectedData {
    pub(crate) fn valid(&self) -> bool {
        let hash = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        self.source_run.starts_with("storage-persist-")
            && self.source_run.len() < 160
            && [
                &self.disk_sha256,
                &self.name_digest,
                &self.payload_digest,
                &self.save_receipt,
            ]
            .iter()
            .all(|s| hash(s))
    }
    pub(crate) fn from_live(report: &Value) -> Result<Self> {
        ensure!(
            report["schema"] == STORAGE_PERSIST_REPORT_SCHEMA
                && report["verdict"]["status"] == "pass"
                && report["scenario"] == "readback",
            "BOOT_DATA_SAVE_UNVERIFIED"
        );
        let [created, save, phase] = report["phases"]
            .as_array()
            .context("BOOT_DATA_READBACK")?
            .as_slice()
        else {
            bail!("BOOT_DATA_READBACK")
        };
        let original = &save["guest_capture"]["boot_identity"];
        let reopened = &phase["guest_capture"]["boot_identity"];
        ensure!(
            created["label"] == "created"
                && save["label"] == "boot1"
                && phase["label"] == "boot2"
                && original.is_string()
                && reopened.is_string()
                && original != reopened
                && save["image_sha256"].is_string()
                && phase["image_before_sha256"] == save["image_sha256"],
            "BOOT_DATA_REBOOT_BINDING"
        );
        let source_run = report["run_id"].as_str().context("BOOT_DATA_RUN")?;
        let probe = StorageFileProbe::new(
            source_run,
            StorageOperation::Read,
            StorageFileVersion::Original,
        );
        let entry = enrollment_record(phase, &probe)?;
        ensure!(
            entry == enrollment_record(save, &probe)?,
            "BOOT_DATA_RECORD_CHANGED"
        );
        let records = phase["file_records"]
            .as_array()
            .context("BOOT_DATA_RECORDS")?;
        let media = report["on_image_readback"]
            .as_array()
            .context("BOOT_DATA_MEDIA")?;
        ensure!(
            media.len() == records.len()
                && media.iter().zip(records).all(|(read, file)| {
                    read["payload_digest_matches"] == true
                        && read["name_digest"] == file["name_digest"]
                        && read["byte_len"] == file["byte_len"]
                }),
            "BOOT_DATA_MEDIA"
        );
        let text = |item: &Value| -> Result<String> {
            Ok(item
                .as_str()
                .context("BOOT_DATA_IDENTITY_MISSING")?
                .to_owned())
        };
        let data = Self {
            source_run: source_run.to_owned(),
            disk_sha256: text(&phase["image_sha256"])?
                .strip_prefix("sha256:")
                .context("BOOT_DATA_DIGEST")?
                .into(),
            name_digest: text(&entry["name_digest"])?,
            payload_digest: text(&entry["payload_digest"])?,
            save_receipt: text(&entry["save_receipt_digest_from_disk"])?,
        };
        ensure!(data.valid(), "BOOT_DATA_IDENTITY");
        Ok(data)
    }
}

/// Normal persistence also keeps shell history on the same disk. Bind the
/// protected record to this run's expected name and payload, never to order.
/// Both records, where present, still require complete media verification.
fn enrollment_record<'a>(phase: &'a Value, probe: &StorageFileProbe) -> Result<&'a Value> {
    let files = phase["file_records"]
        .as_array()
        .context("BOOT_DATA_RECORDS")?;
    let expected = hex(&probe.name_digest());
    let history = hex(&shell_history_digest());
    ensure!(
        phase["run_ok"] == true
            && phase["snapshot_present"] == true
            && phase["snapshot_error"].is_null()
            && matches!(files.len(), 1 | 2)
            && files.iter().all(|file| {
                file["namespace_id"] == abi::storage_channel::STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1
                    && (file["name_digest"] == expected || file["name_digest"] == history)
                    && file["byte_len"].as_u64().is_some_and(|bytes| bytes > 0)
            }),
        "BOOT_DATA_UNEXPECTED_RECORD"
    );
    let mut matching = files.iter().filter(|file| file["name_digest"] == expected);
    let row = matching.next().context("BOOT_DATA_PROBE_MISSING")?;
    ensure!(
        matching.next().is_none()
            && row["byte_len"] == probe.payload().len()
            && row["payload_digest"] == hex(&file_payload_digest(probe.payload())),
        "BOOT_DATA_PROBE_MISMATCH"
    );
    Ok(row)
}

pub(crate) fn preserve(source: &Path, pins: &Path, data: &ProtectedData) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    ensure!(
        data.valid() && sha256_file(source)? == format!("sha256:{}", data.disk_sha256),
        "BOOT_DATA_SOURCE_CHANGED"
    );
    fs::create_dir_all(pins)?;
    let dest = pins.join(&data.disk_sha256);
    if !dest.try_exists()? {
        let mut temp = tempfile::NamedTempFile::new_in(pins)?;
        let mut input = fs::File::open(source)?;
        ensure!(
            std::io::copy(&mut input, &mut temp)? == STORAGE_PERSIST_DISK_BYTES,
            "BOOT_DATA_SIZE"
        );
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o400))?;
        temp.as_file().sync_all()?;
        ensure!(
            sha256_file(temp.path())? == format!("sha256:{}", data.disk_sha256),
            "BOOT_DATA_COPY_CHANGED"
        );
        temp.persist_noclobber(&dest)?;
        fs::File::open(pins)?.sync_all()?;
    }
    ensure!(
        fs::symlink_metadata(&dest)?.is_file()
            && sha256_file(&dest)? == format!("sha256:{}", data.disk_sha256),
        "BOOT_DATA_PIN_CHANGED"
    );
    Ok(())
}

pub(crate) fn verify_pin(pins: &Path, data: &ProtectedData) -> Result<()> {
    ensure!(data.valid(), "BOOT_DATA_INVALID");
    let golden = pins.join(&data.disk_sha256);
    let meta = fs::symlink_metadata(&golden)?;
    ensure!(
        meta.is_file()
            && meta.len() == STORAGE_PERSIST_DISK_BYTES
            && sha256_file(&golden)? == format!("sha256:{}", data.disk_sha256),
        "BOOT_DATA_PIN_MISMATCH"
    );
    Ok(())
}

pub(crate) async fn read_shadow(
    root: &Path,
    pins: &Path,
    data: &ProtectedData,
    episode: &str,
    image: &StrictNoBuildAarch64ArtifactSnapshot,
) -> Result<Value> {
    use std::os::unix::fs::DirBuilderExt;
    verify_pin(pins, data)?;
    let golden = pins.join(&data.disk_sha256);
    let digest = format!("sha256:{}", data.disk_sha256);
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let mut disk =
        create_sized_run_owned_image(&root.join("shadow.img"), STORAGE_PERSIST_DISK_BYTES)?;
    let mut source = fs::File::open(&golden)?;
    ensure!(
        std::io::copy(&mut source, &mut disk.file)? == STORAGE_PERSIST_DISK_BYTES,
        "BOOT_DATA_SHADOW_SIZE"
    );
    disk.file.sync_all()?;
    disk.verify_path()?;
    ensure!(
        sha256_file(&disk.path)? == digest,
        "BOOT_DATA_SHADOW_DIGEST"
    );
    let probe = StorageFileProbe::new(
        &data.source_run,
        StorageOperation::Read,
        StorageFileVersion::Original,
    );
    let capture = StorageCapture {
        guest_image: Some(image),
        target_image: None,
        disk: &disk,
        run_id: episode,
        image_before_sha256: &digest,
        label: "protected-read",
        write_stop: None,
        scenario: StoragePersistScenario::Readback,
        probe,
    };
    let ctx = RunContext {
        arch: TargetArch::Aarch64,
        qemu_binary: None,
        qemu_gdb_capture: None,
    };
    let mut fresh =
        run_initial_export_storage_capture_owned(ctx, 180, root.join("boot"), &capture).await?;
    ensure!(
        fresh.expected()["operation"] == capture.expected()
            && fresh.expected()["kernel_sha256"] == image.kernel_sha256()
            && fresh.record()["capture"]["binding"]["kernel_sha256"] == image.kernel_sha256()
            && fresh.record()["cleanup"]["embedded_receipt"]["complete"] == true
            && fresh.record()["cleanup"]["embedded_receipt"]["cleanup"]["payload_reclaimed"]
                == true
            && fresh.record()["capture"]["binding"]["qemu_process_start_identity_digest"]
                .as_str()
                .is_some_and(|id| id.len() == 64)
            && fresh.record()["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"]
                == true,
        "BOOT_DATA_READ_BINDING"
    );
    let event = fresh.take_storage_event().context("BOOT_DATA_READ_EVENT")?;
    let result = kagiroi_proof::storage_file::decode_storage_file_completed_event_v1(&event)
        .context("BOOT_DATA_READ_PAYLOAD")?;
    ensure!(
        result.opcode == abi::storage_channel::STORAGE_CHANNEL_OP_FILE_LOAD_V1
            && hex(&result.name_digest) == data.name_digest
            && hex(&result.payload_digest) == data.payload_digest,
        "BOOT_DATA_GUEST_READ_MISMATCH"
    );
    ensure!(
        sha256_file(&golden)? == digest,
        "BOOT_DATA_CANONICAL_CHANGED"
    );
    let proof = json!({"schema":"kagiroi.boot_data.shadow_read.v1","episode":episode,"source":data,"kernel_elf_sha256":image.kernel_sha256(),
        "boot_identity":fresh.record()["capture"]["binding"]["qemu_process_start_identity_digest"],"data_policy":"private_shadow",
        "protected_file_unchanged":true,"guest_returned_payload_sha256":hex(&result.payload_digest),"release_proof":false});
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join("protected-read.json"))?;
    output.write_all(&serde_json::to_vec_pretty(&proof)?)?;
    output.sync_all()?;
    fs::File::open(root)?.sync_all()?;
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage_channel::STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1;

    fn report() -> Value {
        let run = "storage-persist-123-456";
        let probe =
            StorageFileProbe::new(run, StorageOperation::Save, StorageFileVersion::Original);
        let file = |name: [u8; 32], bytes: &[u8], lba: u64| {
            json!({"name_digest":hex(&name),"payload_digest":hex(&file_payload_digest(bytes)),
                "byte_len":bytes.len(),"namespace_id":STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1,
                "revision":1,"data_lba":lba,"save_receipt_digest_from_disk":"ea".repeat(32)})
        };
        let records = [
            file(shell_history_digest(), b"history", 8449),
            file(probe.name_digest(), probe.payload(), 8448),
        ];
        let readback = records.each_ref().map(|entry| {
            json!({"name_digest":entry["name_digest"],"byte_len":entry["byte_len"],
                "payload_digest_matches":true})
        });
        let phase = |label: &str, boot: &str| {
            json!({"label":label, "run_ok":true, "snapshot_present":true, "snapshot_error":null,
                "image_sha256":format!("sha256:{}", "ac".repeat(32)), "file_records":records,
                "guest_capture":{"boot_identity":boot.repeat(32)}})
        };
        let save = phase("boot1", "da");
        let mut read = phase("boot2", "db");
        read["image_before_sha256"] = save["image_sha256"].clone();
        json!({"schema":STORAGE_PERSIST_REPORT_SCHEMA,"scenario":"readback",
            "verdict":{"status":"pass"},"run_id":run,
            "phases":[{"label":"created"},save,read],"on_image_readback":readback})
    }

    #[test]
    fn enrollment_binds_the_saved_probe_even_when_history_is_first() {
        let mut input = report();
        let data = ProtectedData::from_live(&input).unwrap();
        assert_eq!(
            data.name_digest,
            input["phases"][2]["file_records"][1]["name_digest"]
        );
        assert_eq!(
            data.payload_digest,
            input["phases"][2]["file_records"][1]["payload_digest"]
        );
        for i in [1, 2] {
            input["phases"][i]["file_records"]
                .as_array_mut()
                .unwrap()
                .reverse();
        }
        input["on_image_readback"].as_array_mut().unwrap().reverse();
        assert_eq!(ProtectedData::from_live(&input).unwrap(), data);
        for i in [1, 2] {
            input["phases"][i]["file_records"]
                .as_array_mut()
                .unwrap()
                .pop();
        }
        input["on_image_readback"].as_array_mut().unwrap().pop();
        assert_eq!(ProtectedData::from_live(&input).unwrap(), data);
    }

    #[test]
    fn enrollment_rejects_ambiguous_unrelated_or_unverified_data() {
        for change in 0..12 {
            let mut input = report();
            let probe = input["phases"][2]["file_records"][1].clone();
            match change {
                0 => input["phases"][1]["file_records"][0] = probe,
                1 => input["phases"][2]["file_records"][0]["name_digest"] = json!("ff".repeat(32)),
                2 => input["on_image_readback"][0]["payload_digest_matches"] = json!(false),
                3 => input["on_image_readback"][1]["name_digest"] = json!("ff".repeat(32)),
                4 => input["phases"][1]["file_records"][1]["revision"] = json!(2),
                5 => input["run_id"] = json!("storage-persist-different"),
                6 => {
                    input["phases"][2]["guest_capture"] =
                        input["phases"][1]["guest_capture"].clone()
                }
                7 => input["phases"][2]["image_before_sha256"] = json!("sha256:wrong"),
                8 => input["phases"][2]["file_records"][0]["namespace_id"] = json!(1),
                9 => input["phases"][1]["run_ok"] = json!(false),
                10 => input["on_image_readback"].as_array_mut().unwrap().clear(),
                _ => {
                    for i in [1, 2] {
                        input["phases"][i]["file_records"][1]["payload_digest"] =
                            json!("ff".repeat(32));
                    }
                }
            }
            assert!(
                ProtectedData::from_live(&input).is_err(),
                "mutation {change}"
            );
        }
    }
}
