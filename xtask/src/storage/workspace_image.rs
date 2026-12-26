//! Reconstruct a sealed candidate only after the original VMM is fenced.
//! Logical holes and truncated page tails are zero, as they were in the guest.
use crate::util::host_sha256::HostSha256;
use abi::storage::{
    build_volume::{BuildVolume, SECTOR},
    workspace_image as img, workspace_pages as w,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

fn read_at(file: &mut File, lba: u64, out: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(lba * SECTOR as u64))?;
    file.read_exact(out)?;
    Ok(())
}
fn copy_map_block(
    file: &mut File,
    map: &[u8; w::PAGE],
    bytes: usize,
    input_bytes: u64,
    buffer: &mut [u8],
    destination: &mut impl Write,
    hash: &mut HostSha256,
) -> Result<()> {
    let count = bytes.div_ceil(w::PAGE);
    ensure!(count <= img::MAP_ENTRIES, "BUILD_FILE_PAGE_INVALID");
    ensure!(
        map[count * 8..].iter().all(|&b| b == 0),
        "BUILD_FILE_TRAILING_MAP_DATA"
    );
    let mut entries = &map[..count * 8];
    let mut remaining = bytes;
    while remaining != 0 {
        let run =
            img::first_page_run_for_input(entries, remaining, buffer.len() / w::PAGE, input_bytes)
                .context("BUILD_FILE_PAGE_INVALID")?;
        if let Some(lba) = run.first_lba() {
            read_at(file, lba, &mut buffer[..run.pages * w::PAGE])?;
        }
        let logical = &mut buffer[..run.logical_bytes];
        logical[run.valid_bytes..].fill(0);
        hash.update(logical)?;
        destination.write_all(logical)?;
        remaining -= logical.len();
        entries = &entries[run.pages * 8..];
    }
    Ok(())
}

pub(super) enum Product<'a> {
    Binary,
    Boot(&'a Value),
    ServiceEdit(&'a Value),
    DiagnosticsService,
}

fn committed_input(
    original: &File,
    input: BuildVolume,
    pid: u32,
    digest: &str,
) -> Result<(File, img::Commit, Value)> {
    let mut file = original.try_clone()?;
    let mut sector = [0; SECTOR];
    read_at(&mut file, img::INPUT_HEADER_LBA, &mut sector)?;
    ensure!(
        sector == input.encode()
            && super::build_volume::range_digest(&mut file, img::INPUT_LBA, input.bytes)?
                == input.digest,
        "BUILD_FILE_INPUT_CHANGED"
    );
    read_at(&mut file, img::COMMIT_LBA, &mut sector)?;
    let commit = img::Commit::decode(&sector, input).context("BUILD_FILE_NO_VALID_COMMIT")?;
    ensure!(
        commit.workspace.root_pid == pid && hex::encode(commit.artifact_sha256) == digest,
        "BUILD_FILE_GUEST_BINDING_MISMATCH"
    );
    let result = json!({"bytes":commit.bytes,"sha256":digest,"map_sha256":hex::encode(commit.map_sha256),
        "root_pid":pid,"workspace_generation":commit.workspace.generation,"input_sha256":hex::encode(input.digest),"input_bytes":input.bytes,
        "acceptance_eligible":false,"release_proof":false});
    Ok((file, commit, result))
}

/// Hold the original disk through all reads, including the parent selector.
/// Recovery must not depend on the presence of previously exported files.
#[cfg(unix)]
pub(super) fn read_service_bundle(
    original: &File,
    input: BuildVolume,
    pid: u32,
    digest: &str,
    observation: &Value,
) -> Result<(Vec<u8>, Value)> {
    use super::guest_service_edit;
    let (mut file, commit, result) = committed_input(original, input, pid, digest)?;
    let mut sector = [0; SECTOR];
    read_at(&mut file, img::PARENT_LBA, &mut sector)?;
    let parent = img::BootParent::decode(&sector, input).context("GUEST_EDIT_PARENT")?;
    ensure!(
        parent.source == img::BuildSource::EditService
            && observation["parent_kernel_sha256"] == hex::encode(parent.kernel_elf_sha256)
            && observation["build_name"]
                .as_str()
                .is_some_and(|s| s.as_bytes() == input.name)
            && observation["bundle_bytes"] == commit.bytes
            && commit.bytes <= guest_service_edit::MAX_BYTES,
        "GUEST_EDIT_BINDING"
    );
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(commit.bytes as usize)?;
    copy_committed(&mut file, &commit, &mut bytes)?;
    Ok((bytes, result))
}

pub(super) fn extract(
    original: &File,
    root: &Path,
    input: BuildVolume,
    pid: u32,
    digest: &str,
    product: Product<'_>,
) -> Result<Value> {
    let name = match product {
        Product::Binary => "guest-built.bin",
        Product::Boot(_) => "guest-build.capsule",
        Product::DiagnosticsService => "diagnosticsos.elf",
        Product::ServiceEdit(observation) => {
            #[cfg(unix)]
            {
                use super::guest_service_edit;
                let (bytes, mut result) =
                    read_service_bundle(original, input, pid, digest, observation)?;
                let service = guest_service_edit::verify(&bytes, observation)?;
                service.publish(root)?;
                result["service"] = service.report;
                return Ok(result);
            }
            #[cfg(not(unix))]
            anyhow::bail!("GUEST_EDIT_HOST_UNSUPPORTED");
        }
    };
    let (mut file, commit, mut result) = committed_input(original, input, pid, digest)?;
    result["file"] = json!(name);
    if matches!(product, Product::DiagnosticsService) {
        // The acknowledged service stream already published this ELF. Rebuild
        // it independently from the sealed disk, then compare every byte or
        // restore a missing file without ever replacing conflicting evidence.
        let limit = abi::klog2::SELF_HOST_SERVICE_OUTPUT_MAX - size_of::<u32>();
        ensure!(
            (64..=limit as u64).contains(&commit.bytes),
            "SERVICE_ELF_SIZE"
        );
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(commit.bytes as usize)?;
        copy_committed(&mut file, &commit, &mut bytes)?;
        let dir = kagiroi_artifact_stream_host::rooted_io::RootedDir::open(root)?;
        result["service_reused"] =
            json!(dir.persist_immutable_bytes(&root.join(name), &bytes, "workspace-service")?);
        return Ok(result);
    }
    let mut destination = tempfile::NamedTempFile::new_in(root)?;
    copy_committed(&mut file, &commit, &mut destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        destination
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o400))?;
    }
    destination.as_file().sync_all()?;
    let path = root.join(name);
    let mut held = destination.persist_noclobber(&path)?;
    File::open(root)?.sync_all()?;
    ensure!(
        held.metadata()?.len() == commit.bytes,
        "BUILD_FILE_PUBLICATION_INVALID"
    );
    if let Product::Boot(observation) = product {
        #[cfg(unix)]
        {
            result["boot"] =
                super::guest_boot_image::extract(&mut held, commit.bytes, root, observation)?;
        }
        #[cfg(not(unix))]
        anyhow::bail!("GUEST_BOOT_HOST_UNSUPPORTED");
    }
    Ok(result)
}

fn copy_committed(
    file: &mut File,
    commit: &img::Commit,
    destination: &mut impl Write,
) -> Result<()> {
    let mut data_hash = HostSha256::new("BUILD_FILE")?;
    let mut map_hash = HostSha256::new("BUILD_FILE_MAP")?;
    let mut remaining = commit.bytes;
    let mut map = [0; w::PAGE];
    let mut buffer = vec![0; 1024 * 1024];
    let mut block = 0;
    while remaining != 0 {
        read_at(file, img::MAP_LBA + block * 8, &mut map)?;
        map_hash.update(&map)?;
        let bytes = remaining.min((img::MAP_ENTRIES * w::PAGE) as u64) as usize;
        copy_map_block(
            file,
            &map,
            bytes,
            commit.input.bytes,
            &mut buffer,
            destination,
            &mut data_hash,
        )?;
        remaining -= bytes as u64;
        block += 1;
    }
    ensure!(
        map_hash.finalize()? == commit.map_sha256
            && data_hash.finalize()? == commit.artifact_sha256,
        "BUILD_FILE_DIGEST_MISMATCH"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A sparse file with one map block. Like the real volume, the last
    // page may be short. No VM, process launch or preallocation is required.
    fn sealed_disk(payload: &[u8]) -> (File, BuildVolume, String) {
        use sha2::{Digest, Sha256};
        let mut disk = tempfile::tempfile().unwrap();
        let mut put = |lba, bytes: &[u8]| {
            disk.seek(SeekFrom::Start(lba * SECTOR as u64)).unwrap();
            disk.write_all(bytes).unwrap();
        };
        let input = BuildVolume {
            name: [b'a'; 32],
            bytes: 4,
            digest: Sha256::digest(b"seed").into(),
        };
        put(img::INPUT_HEADER_LBA, &input.encode());
        put(img::INPUT_LBA, b"seed");
        let mut map = [0; w::PAGE];
        for (slot, data) in payload.chunks(w::PAGE).enumerate() {
            let mut page = [0; w::PAGE];
            page[..data.len()].copy_from_slice(data);
            put(w::DATA_LBA + slot as u64 * 8, &page);
            let entry = img::Entry {
                slot: slot as u32,
                valid: data.len() as u16,
            };
            map[8 * slot..8 * slot + 8].copy_from_slice(&entry.encode());
        }
        put(img::MAP_LBA, &map);
        let commit = img::Commit {
            input,
            workspace: abi::linux_workspace::WorkspaceIdentity {
                root_pid: 4102,
                fs_namespace: 1,
                generation: 7,
            },
            bytes: payload.len() as u64,
            artifact_sha256: Sha256::digest(payload).into(),
            map_sha256: Sha256::digest(map).into(),
        };
        put(img::COMMIT_LBA, &commit.encode());
        (disk, input, hex::encode(commit.artifact_sha256))
    }

    #[cfg(unix)]
    #[test]
    fn service_edit_checks_parent_journal_signature_and_exact_projection_before_publication()
    -> Result<()> {
        use crate::storage::guest_boot_image::{self, tests::edit_journal};
        use crate::{TargetArch, cmd::kex::signed_kex_projection};
        use sha2::{Digest, Sha256};
        let hash = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let root = tempfile::tempdir()?;
        let path = root.path().join("service");
        let trial = |fault: &str| -> Result<Value> {
            let stack = if fault == "projection" { 64 } else { 128 };
            let (mut signed, _) = signed_kex_projection(
                Path::new("diagnosticsos"),
                &elf,
                TargetArch::Aarch64,
                stack,
            )?;
            if fault == "signature" {
                *signed.last_mut().unwrap() ^= 1;
            }
            let (mut steps, _) = edit_journal();
            steps.truncate(24);
            steps[22]["diagnostics_source"]["selection"] = json!("edit_service");
            steps[22]["sha256"] = json!(hash(&elf));
            steps[23]["input_elf_sha256"] = json!(hash(&elf));
            steps[23]["sha256"] = json!(hash(&signed));
            if fault == "retained" {
                steps[22]["retained_products"][4][2] = Value::Null;
            }
            let journal = serde_json::to_vec(&steps)?;
            let mut bundle = b"K501SVC1".to_vec();
            for len in [elf.len(), signed.len(), journal.len()] {
                bundle.extend((len as u32).to_le_bytes());
            }
            bundle.extend(&elf);
            bundle.extend(&signed);
            bundle.extend(&journal);
            if fault == "trailing" {
                bundle.push(0);
            }
            let (mut disk, input, digest) = sealed_disk(&bundle);
            let parent = img::BootParent {
                kernel_elf_sha256: [3; 32],
                build_name: input.name,
                source: if fault == "parent" {
                    img::BuildSource::EditOneProcess
                } else {
                    img::BuildSource::EditService
                },
            };
            disk.seek(SeekFrom::Start(img::PARENT_LBA * SECTOR as u64))?;
            disk.write_all(&parent.encode(input))?;
            let observed = json!({
                "service_only":true, "image_built":false, "build_steps":24,
                "parent_kernel_sha256":"03".repeat(32), "build_name":"a".repeat(32),
                "bundle_bytes":bundle.len(), "bundle_sha256":digest,
                "elf_sha256":hash(&elf), "kex_sha256":hash(&signed), "journal_sha256":hash(&journal),
                "cargo_pid":901, "packer_pid":if fault == "child" { 901 } else { 902 }
            });
            assert!(guest_boot_image::validate_steps(&steps, &observed).is_err());
            extract(
                &disk,
                root.path(),
                input,
                4102,
                &digest,
                Product::ServiceEdit(&observed),
            )
        };
        for fault in [
            "parent",
            "trailing",
            "child",
            "retained",
            "signature",
            "projection",
        ] {
            assert!(trial(fault).is_err(), "{fault}");
            assert_eq!(root.path().read_dir()?.count(), 0);
        }
        let actual = trial("")?;
        assert!(actual.get("boot").is_none());
        assert_eq!(actual["service"]["build_steps"], 24);
        assert_eq!(std::fs::read(path.join("diagnosticsos.elf"))?, elf);
        assert!(trial("").is_err());
        assert_eq!(path.read_dir()?.count(), 3);
        Ok(())
    }

    #[test]
    fn service_reuses_or_restores_only_the_sealed_bytes() -> Result<()> {
        let payload = vec![0x53; w::PAGE + 27];
        let (mut disk, input, digest) = sealed_disk(&payload);
        let root = tempfile::tempdir()?;
        let path = root.path().join("diagnosticsos.elf");
        let read = |file: &File| {
            extract(
                file,
                root.path(),
                input,
                4102,
                &digest,
                Product::DiagnosticsService,
            )
        };
        assert_eq!(read(&disk)?["service_reused"], false);
        assert_eq!(std::fs::read(&path)?, payload);
        let again = read(&disk)?;
        assert_eq!(again["file"], "diagnosticsos.elf");
        assert_eq!(again["service_reused"], true);
        assert_eq!(again["bytes"], payload.len());
        assert!(!root.path().join("guest-built.bin").exists());
        let record = json!({
            "capture":{"milestones":{"self_host_s2b_build_result":{
                "verified_service_files":["diagnosticsos.elf"],
                "spawned_pid":4102, "decoded":{"elf_sha256":digest}
            }}},
            "expected_context":{"private_workspace_disk_bytes":img::DISK_BYTES},
            "workspace_disk_error":null, "workspace_disk_readback":again
        });
        assert!(crate::cmd::build::service_trial::service_readback_matches(
            &record
        ));

        let conflict = vec![0x42; payload.len()];
        std::fs::remove_file(&path)?;
        std::fs::write(&path, &conflict)?;
        assert!(read(&disk).is_err());
        assert_eq!(std::fs::read(&path)?, conflict);
        std::fs::remove_file(&path)?;
        disk.seek(SeekFrom::Start(w::DATA_LBA * SECTOR as u64))?;
        disk.write_all(&[0xff])?;
        assert!(read(&disk).is_err());
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn service_size_bound_does_not_apply_to_other_binaries() -> Result<()> {
        let (disk, input, digest) = sealed_disk(b"short");
        let root = tempfile::tempdir()?;
        let read = |product| extract(&disk, root.path(), input, 4102, &digest, product);
        assert!(read(Product::DiagnosticsService).is_err());
        assert!(!root.path().join("diagnosticsos.elf").exists());
        assert_eq!(read(Product::Binary)?["file"], "guest-built.bin");
        assert_eq!(
            std::fs::read(root.path().join("guest-built.bin"))?,
            b"short"
        );
        assert!(read(Product::Binary).is_err());
        Ok(())
    }

    #[test]
    fn extraction_reads_input_references_from_the_checked_input_extent() {
        let mut disk = tempfile::tempfile().unwrap();
        let payload = vec![0x37; w::PAGE];
        disk.seek(SeekFrom::Start(img::INPUT_LBA * SECTOR as u64))
            .unwrap();
        disk.write_all(&payload).unwrap();
        let mut map = [0; w::PAGE];
        map[..8].copy_from_slice(
            &img::Entry {
                slot: img::INPUT_PAGE,
                valid: 37,
            }
            .encode(),
        );
        let mut output = Vec::new();
        let mut hash = HostSha256::new("TEST").unwrap();
        copy_map_block(
            &mut disk,
            &map,
            73,
            37,
            &mut [0xff; w::PAGE],
            &mut output,
            &mut hash,
        )
        .unwrap();
        assert_eq!(&output[..37], &payload[..37]);
        assert_eq!(&output[37..], &[0; 36]);
        assert!(
            copy_map_block(
                &mut disk,
                &map,
                73,
                36,
                &mut [0; w::PAGE],
                &mut output,
                &mut hash
            )
            .is_err()
        );
    }

    #[test]
    fn readback_respects_short_pages_holes_and_partial_eof() {
        let mut file = tempfile::tempfile().unwrap();
        file.seek(SeekFrom::Start(w::DATA_LBA * SECTOR as u64))
            .unwrap();
        for byte in [0x11, 0x22, 0xee, 0x33] {
            file.write_all(&[byte; w::PAGE]).unwrap();
        }
        let mut map = [0; w::PAGE];
        for (raw, (slot, valid)) in
            map.chunks_exact_mut(8)
                .zip([(0, 4096), (1, 4096), (2, 9), (img::HOLE, 0), (3, 4096)])
        {
            raw.copy_from_slice(&img::Entry { slot, valid }.encode());
        }
        let bytes = 4 * w::PAGE + 31;
        let mut expected = vec![0; bytes];
        expected[..w::PAGE].fill(0x11);
        expected[w::PAGE..2 * w::PAGE].fill(0x22);
        expected[2 * w::PAGE..2 * w::PAGE + 9].fill(0xee);
        expected[4 * w::PAGE..].fill(0x33);
        for pages in [1, 2, 256] {
            let mut hash = HostSha256::new("TEST").unwrap();
            let mut output = Vec::new();
            copy_map_block(
                &mut file,
                &map,
                bytes,
                0,
                &mut vec![0xa5; pages * w::PAGE],
                &mut output,
                &mut hash,
            )
            .unwrap();
            assert_eq!(output, expected);
            let mut oracle = HostSha256::new("TEST").unwrap();
            oracle.update(&expected).unwrap();
            assert_eq!(hash.finalize().unwrap(), oracle.finalize().unwrap());
        }
        for (at, value) in [(7, 1), (40, 1)] {
            let mut bad = map;
            bad[at] = value;
            assert!(
                copy_map_block(
                    &mut file,
                    &bad,
                    bytes,
                    0,
                    &mut [0; w::PAGE],
                    &mut Vec::new(),
                    &mut HostSha256::new("TEST").unwrap()
                )
                .is_err()
            );
        }
        file.set_len(w::DATA_LBA * SECTOR as u64 + 3 * w::PAGE as u64 + 31)
            .unwrap();
        assert!(
            copy_map_block(
                &mut file,
                &map,
                bytes,
                0,
                &mut [0; w::PAGE],
                &mut Vec::new(),
                &mut HostSha256::new("TEST").unwrap()
            )
            .is_err()
        );
    }
}
