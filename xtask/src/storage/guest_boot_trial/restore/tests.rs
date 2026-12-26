//! Synthetic Task in a private, disposable store. No guest execution or admission.
use super::*;
use kagiroi_task_runtime::{
    CreateTaskRequestV1, SourceIdentityV1, TaskBudgetV1, TaskWorkV1,
    guest_build::{CREATE_SCHEMA, GuestBuildAttempt, GuestBuildInputV1},
};

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn build_request() -> (GuestBuildInputV1, CreateTaskRequestV1) {
    let input = GuestBuildInputV1 {
        workload: GuestBuildWorkload::KernelImage,
        owner_episode_digest: format!("sha256:{}", "1".repeat(64)),
        source_generation: format!("sha256:{}", "2".repeat(64)),
        boot_artifacts_digest: format!("sha256:{}", "3".repeat(64)),
        kernel_sha256: "4".repeat(64),
        qemu_sha256: format!("sha256:{}", "5".repeat(64)),
        workload_image_digest: format!("sha256:{}", "6".repeat(64)),
    };
    let request = CreateTaskRequestV1 {
        schema: CREATE_SCHEMA.into(),
        request_id: input.request_id(),
        intent: "synthetic restoration fixture".into(),
        service: input.workload.service().into(),
        source: SourceIdentityV1 {
            repository: "/source".into(),
            commit: "a".repeat(40),
        },
        work: TaskWorkV1::GuestBuild {
            input: input.clone(),
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            max_steps: 1,
            max_attempts: 1,
        },
    };
    (input, request)
}

#[test]
fn restore_is_bounded_non_replacing_and_loadable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&root)?;
    let store = FileTaskStore::open(state.path())?;
    let (input, request) = build_request();

    // Place the synthetic load segment after the capsule's required 64 KiB prefix.
    let arch = TargetArch::Aarch64;
    let (mut elf, raw) =
        crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
    let (hello, _) =
        crate::cmd::kex::signed_kex_projection(Path::new("hello_world"), &elf, arch, 64)?;
    let driver = elf.clone();
    for (field, offset) in [
        (0x40 + 8, 0u64),
        (0x200 + 64 + 24, 0),
        (0x200 + 128 + 24, 16),
    ] {
        elf[field..field + 8].copy_from_slice(&(65536 + offset).to_le_bytes());
    }
    elf.resize(65536, 0);
    elf.extend(&raw);
    elf.push(0); // Nonempty auxiliary region.
    let (mut steps, mut observed) = guest_boot_image::tests::image_journal(1, false);
    let name = hex::encode(&Sha256::digest(input.owner_episode_digest.as_bytes())[..16]);
    let stdout = format!("guest-build:{}\n", name.chars().rev().collect::<String>());
    observed["guest_update_proposal"] = json!({"build_name":name,"operation":"request_trial",
        "profile":"aarch64-self-host-v1","parent_kernel_sha256":input.kernel_sha256});
    steps[2]["sha256"] = json!(hash(stdout.as_bytes()));
    steps[2]["stdout"] = json!(stdout);
    assert_eq!(steps[7]["output"], "hello_world.kex");
    steps[7]["kex_hex"] = json!(hex::encode(&hello));
    steps[7]["sha256"] = json!(hash(&hello));
    steps[7]["probe_elf_hex"] = json!(hex::encode(&driver));
    steps[7]["input_elf_sha256"] = json!(hash(&driver));
    steps[6]["artifacts"][0]["sha256"] = json!(hash(&driver));
    let mut group = Sha256::new();
    for artifact in steps[6]["artifacts"].as_array().unwrap() {
        group.update(hex::decode(artifact["sha256"].as_str().unwrap())?);
    }
    steps[6]["sha256"] = json!(hex::encode(group.finalize()));
    let mut wrong = steps[7].clone();
    wrong.as_object_mut().unwrap().remove("probe_elf_hex");
    assert!(super::super::hello_identity(&wrong, &observed).is_err());
    assert!(super::super::hello_identity(&wrong, &json!({})).is_ok());
    let mut changed = driver.clone();
    changed[0x100] ^= 1;
    wrong["probe_elf_hex"] = json!(hex::encode(&changed));
    assert!(super::super::hello_identity(&wrong, &observed).is_err());
    wrong["input_elf_sha256"] = json!(hash(&changed));
    assert_eq!(
        super::super::hello_identity(&wrong, &observed)
            .unwrap_err()
            .to_string(),
        "GUEST_BOOT_HELLO_PROJECTION"
    );
    let journal = serde_json::to_vec(&steps)?;
    let mut data = raw.clone();
    data.extend(&elf[..65536]);
    data.push(0);
    data.extend(&journal);
    data.extend(b"K237BOOT");
    for n in [raw.len(), 65536, 1, journal.len()] {
        data.extend((n as u64).to_le_bytes());
    }
    for b in [&raw, &elf, &journal] {
        data.extend(Sha256::digest(b));
    }
    let evidence = root.join("synthetic");
    fs::create_dir(&evidence)?;
    let capsule = evidence.join("guest-build.capsule");
    fs::write(&capsule, &data)?;
    observed.as_object_mut().unwrap().extend(
        json!({"image_built":true,"retained_scope_subjects":1,
        "image_bytes":raw.len(),"image_sha256":hash(&raw),"boot_elf_sha256":hash(&elf),
        "journal_sha256":hash(&journal),"capsule_sha256":hash(&data)})
        .as_object()
        .unwrap()
        .clone(),
    );
    let record = json!({"expected_context":{"source_generation":input.source_generation},
        "cleanup":{"embedded_receipt":{"complete":true,"qemu_child_terminal_observed":true}},
        "capture":{"milestones":{"self_host_s3_result":{"exit_status":0,"spawned_pid":4103,"decoded":observed}}},
        "workspace_disk_readback":{"file":"guest-build.capsule","root_pid":4103,
            "input_bytes":4,"input_sha256":hash(&raw[raw.len()-4..]),"bytes":data.len(),"sha256":hash(&data),
            "boot":{"raw":"boot/uefi-aarch64.bin","elf":"boot/kagiroi_kernel.elf","journal":"boot/build-steps.json",
                "sha256":hash(&raw),"elf_sha256":hash(&elf),"journal_sha256":hash(&journal),
                "bytes":raw.len(),"build_steps":steps.len()}}});
    let capture = serde_json::to_vec(&record)?;
    let attempt = GuestBuildAttempt::start(store.clone(), request.clone(), &evidence)?;
    let snapshot = attempt.finish(
        GuestBuildOutcomeV1::VerifiedImage {
            image_sha256: hash(&raw),
        },
        &capture,
    )?;
    let task = store.task_dir(&snapshot.task_id)?;
    let dest = root.join("restored");
    let expected = (raw.len() + elf.len() + journal.len() + capture.len()) as u64;
    let restore = |src: &Path, limit| run(&task, src, &dest, limit, arch);
    assert!(GuestKernel::load(&task, &root).is_err());
    assert_eq!(
        restore(&capsule, expected - 1).unwrap_err().to_string(),
        "GUEST_RESTORE_OUTPUT_LIMIT"
    );
    let link = root.join("indirect");
    std::os::unix::fs::symlink(&capsule, &link)?;
    assert!(restore(&link, expected).is_err());
    let bad = root.join("corrupt");
    data[0] ^= 1;
    fs::write(&bad, &data)?;
    assert_eq!(
        restore(&bad, expected).unwrap_err().to_string(),
        "GUEST_RESTORE_CAPSULE_DIGEST"
    );
    let mut file = fs::File::open(&capsule)?;
    let changed = guest_boot_image::extract(&mut file, data.len() as u64 - 1, &root, &observed);
    assert_eq!(changed.unwrap_err().to_string(), "GUEST_BOOT_SIZE_CHANGED");

    // A wrong rootfs reference is caught only after the valid boot files
    // have been reconstructed. Even then no partial build may escape.
    let other = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&root)?;
    let other_store = FileTaskStore::open(other.path())?;
    let mut conflict = record.clone();
    conflict["workspace_disk_readback"]["input_sha256"] = json!("0".repeat(64));
    let other_attempt = GuestBuildAttempt::start(other_store.clone(), request, &evidence)?;
    let other_snapshot = other_attempt.finish(
        GuestBuildOutcomeV1::VerifiedImage {
            image_sha256: hash(&raw),
        },
        &serde_json::to_vec(&conflict)?,
    )?;
    let wrong_task = other_store.task_dir(&other_snapshot.task_id)?;
    let error = run(&wrong_task, &capsule, &dest, expected, arch).unwrap_err();
    assert_eq!(error.to_string(), "GUEST_RESTORE_INPUT_DIGEST");
    assert!(!dest.try_exists()?);
    let result = restore(&capsule, expected)?;
    eprintln!("synthetic restore elapsed_us={}", result["elapsed_us"]);
    assert_eq!(result["output_bytes"], expected);
    assert_eq!(result["release_proof"], false);
    assert_eq!(fs::read(dest.join("boot/uefi-aarch64.bin"))?, raw);
    assert_eq!(fs::read(dest.join("boot/kagiroi_kernel.elf"))?, elf);
    assert_eq!(fs::read(dest.join("boot/build-steps.json"))?, journal);
    assert_eq!(fs::read(dest.join("initial-export-capture.json"))?, capture);
    assert_eq!(
        restore(&capsule, expected).unwrap_err().to_string(),
        "GUEST_RESTORE_DESTINATION_OCCUPIED"
    );
    let restored = GuestKernel::load(&task, &dest)?;
    assert_eq!(restored.raw_sha256, hash(&raw));
    assert_eq!(hex::encode(restored.hello.0), hash(&driver));
    assert_eq!(store.load(&snapshot.task_id)?.sequence, snapshot.sequence);
    assert_eq!(
        hash(&fs::read(&capsule)?),
        record["workspace_disk_readback"]["sha256"]
    );
    assert!(!fs::read_dir(&root)?.flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with(".guest-restore-")
    }));
    eprintln!(
        "synthetic restore capsule={} raw={} elf={} journal={} capture={} output={expected}",
        data.len(),
        raw.len(),
        elf.len(),
        journal.len(),
        capture.len()
    );
    Ok(())
}
