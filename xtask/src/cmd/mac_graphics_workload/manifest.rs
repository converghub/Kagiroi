//! The sealed manifest of the fixed guest check: what was built, by which run,
//! and that nothing changed before and after the guest ran.
use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileBinding {
    pub(super) path: PathBuf,
    pub(super) identity: Identity,
    pub(super) sha256: String,
}
impl FileBinding {
    fn observe(root: &Path, path: &Path, budget: u64) -> Result<Self> {
        serde_json::from_value(stable_file(root, path, budget)?).map_err(Into::into)
    }
    pub(super) fn verify(&self, root: &Path, budget: u64) -> Result<()> {
        ensure!(
            Self::observe(root, &self.path, budget)? == *self,
            "MAC_GRAPHICS_SEALED_INPUT_CHANGED"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    contract: String,
    source_generation: String,
    profile: Profile,
    build_producer: FileBinding,
    build_terminal: FileBinding,
    build_result: FileBinding,
    files: BTreeMap<String, FileBinding>,
    library_search_path: String,
    actual_guest_started: bool,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}
fn roles(root: &Path, build_root: &Path) -> Vec<(String, PathBuf, u64)> {
    let p = root.join(PREFIX);
    vec![
        ("qemu_cli".into(), root.join(QEMU_PATH), 64 * 1024 * 1024),
        (
            "angle_egl".into(),
            p.join("ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib"),
            16 * 1024 * 1024,
        ),
        (
            "angle_gles".into(),
            p.join("ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib"),
            32 * 1024 * 1024,
        ),
        (
            "epoxy".into(),
            p.join("lib/libepoxy.0.dylib"),
            16 * 1024 * 1024,
        ),
        (
            "virglrenderer".into(),
            p.join("lib/libvirglrenderer.1.dylib"),
            16 * 1024 * 1024,
        ),
        (
            "kernel_elf".into(),
            build_root.join("kernel.elf"),
            1024 * 1024 * 1024,
        ),
        (
            "kernel_image".into(),
            build_root.join("kernel.bin"),
            1024 * 1024 * 1024,
        ),
        (
            "spec_loader".into(),
            build_root.join("spec-loader.bin"),
            4096,
        ),
        (
            "gtk_rootfs".into(),
            root.join("dist/compat/rootfs.cpio"),
            512 * 1024 * 1024,
        ),
    ]
}
fn read_bound_json(root: &Path, path: &Path, budget: u64) -> Result<(FileBinding, Value)> {
    let before = FileBinding::observe(root, path, budget)?;
    let value: Value = serde_json::from_slice(&fs::read(path)?)?;
    before.verify(root, budget)?;
    Ok((before, value))
}
fn build_binding(
    producer: &Value,
    terminal: &Value,
    result: &Value,
    source: &str,
    build_root: &Path,
) -> Result<()> {
    let command = json!([
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "--arch",
        "aarch64",
        SELECTOR,
        "build",
        "--artifact-dir",
        build_root
    ]);
    ensure!(
        producer["schema"] == "kagiroi.mac_graphics.build_producer.v1"
            && producer["source_generation"] == source
            && producer["profile"] == serde_json::to_value(Profile::fixed())?
            && producer["build_inputs"] == serde_json::to_value(BUILD_INPUTS)?
            && producer["actual_guest_started"] == false
            && producer["acceptance_eligible"] == false
            && producer["release_proof"] == false
            && producer["direct_merge"] == false,
        "MAC_GRAPHICS_BUILD_PRODUCER_INVALID"
    );
    let action = producer["producer_action_id"]
        .as_str()
        .context("MAC_GRAPHICS_BUILD_ACTION_MISSING")?;
    ensure!(
        terminal["schema"] == "kagiroi.build_flight_broker.terminal.v2"
            && terminal["contract"] == "BuildFlightBrokerTerminalV2"
            && terminal["role"] == "owner"
            && terminal["source_generation"] == source.trim_start_matches("sha256:")
            && terminal["action_id"] == action.trim_start_matches("sha256:")
            && terminal["verdict"]
                == json!({"status":"done","blocked":false,
            "blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
            && terminal["complete"] == true
            && terminal["acceptance_eligible"] == false
            && terminal["release_proof"] == false,
        "MAC_GRAPHICS_BUILD_TERMINAL_INVALID"
    );
    ensure!(
        result["schema"] == "kagiroi.build_flight_broker.v1"
            && result["contract"] == "BuildFlightBrokerV1"
            && result["action_identity"]["digest"] == action.trim_start_matches("sha256:")
            && result["action_identity"]["execution_class"] == "authority-free-local-diagnostic"
            && result["request_metadata"]["execution_class"] == "authority-free-local-diagnostic"
            && result["source_generation"]["before"] == source.trim_start_matches("sha256:")
            && result["source_generation"]["stable"] == true
            && result["child_receipt"]["verified"] == true
            && result["status"] == "done"
            && result["blocked"] == false
            && result["command"] == command,
        "MAC_GRAPHICS_BUILD_ORIGIN_NOT_EXACT"
    );
    let external = &result["request_metadata"]["semantic_env"]["external_compile_inputs"];
    ensure!(
        external["applicable"] == true
            && external["valid"] == true
            && external["present"] == true
            && external["consumer"] == "xtask_kernel_build"
            && external["contract"] == "BuildFlightBrokerV1.ExternalCompileInputProjectionV1"
            && external["sha256"] == producer["gtk_rootfs"]["sha256"]
            && external["byte_len"] == producer["gtk_rootfs"]["identity"]["size"],
        "MAC_GRAPHICS_ROOTFS_COMPILE_BINDING_INVALID"
    );
    Ok(())
}
fn read_build_result(
    root: &Path,
    terminal_file: &FileBinding,
    terminal: &Value,
) -> Result<(FileBinding, Value)> {
    let path = terminal_file
        .path
        .parent()
        .context("MAC_GRAPHICS_TERMINAL_PARENT_MISSING")?
        .join("result.json");
    ensure!(
        terminal["owner_artifacts"]["result_path"] == serde_json::to_value(&path)?,
        "MAC_GRAPHICS_RESULT_PATH_NOT_EXACT"
    );
    let (file, value) = read_bound_json(root, &path, 16 * 1024 * 1024)?;
    ensure!(
        terminal["owner_artifacts"]["result_digest"] == file.sha256,
        "MAC_GRAPHICS_RESULT_DIGEST_INVALID"
    );
    Ok((file, value))
}
fn fixed_library_search(root: &Path) -> String {
    format!(
        "{}:{}",
        root.join(PREFIX).join("lib").display(),
        root.join(PREFIX)
            .join("ANGLE.xcarchive/Products/usr/local/lib")
            .display()
    )
}
pub(super) fn seal(build_root: &Path, build_terminal: &Path, output: &Path) -> Result<()> {
    ensure!(
        std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS")
            .ok()
            .as_deref()
            == Some("authority-free-local-diagnostic"),
        "MAC_GRAPHICS_SEAL_CLASS_REQUIRED"
    );
    let root = std::env::current_dir()?;
    let source = digest_env("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?;
    ensure!(
        build_root.is_absolute()
            && build_root.starts_with(root.join("out/review"))
            && build_root.canonicalize()? == build_root,
        "MAC_GRAPHICS_BUILD_ROOT_INVALID"
    );
    ensure!(
        build_terminal.is_absolute()
            && build_terminal.starts_with(root.join("out/run/build-broker/owner-artifacts-v2")),
        "MAC_GRAPHICS_BUILD_TERMINAL_PATH_INVALID"
    );
    ensure!(
        output.is_absolute() && output.starts_with(root.join("out/review")) && !output.exists(),
        "MAC_GRAPHICS_FRESH_MANIFEST_ROOT_REQUIRED"
    );
    let (producer_file, producer) =
        read_bound_json(&root, &build_root.join("build-producer.json"), 64 * 1024)?;
    let (terminal_file, terminal) = read_bound_json(&root, build_terminal, 16 * 1024 * 1024)?;
    let (result_file, result) = read_build_result(&root, &terminal_file, &terminal)?;
    build_binding(&producer, &terminal, &result, &source, build_root)?;
    let mut files = BTreeMap::new();
    for (role, path, budget) in roles(&root, build_root) {
        files.insert(role, FileBinding::observe(&root, &path, budget)?);
    }
    ensure!(
        qemu_pin_matches(&root, &files["qemu_cli"].path, &files["qemu_cli"].sha256),
        "MAC_GRAPHICS_QEMU_PIN_MISMATCH"
    );
    for (role, key) in [
        ("kernel_elf", "kernel"),
        ("kernel_image", "raw_kernel"),
        ("spec_loader", "spec_loader"),
    ] {
        ensure!(
            serde_json::to_value(&files[role])? == producer[key],
            "MAC_GRAPHICS_BUILD_BYTES_NOT_CURRENT"
        );
    }
    for (role, digest) in LIBRARY_PINS {
        ensure!(
            files[role].sha256 == format!("sha256:{digest}"),
            "MAC_GRAPHICS_LIBRARY_PIN_MISMATCH"
        );
    }
    ensure!(
        serde_json::to_value(&files["gtk_rootfs"])? == producer["gtk_rootfs"],
        "MAC_GRAPHICS_ROOTFS_NOT_COMPILED_INPUT"
    );
    let manifest = Manifest {
        schema: "kagiroi.mac_graphics.workload_manifest.v1".into(),
        contract: CONTRACT.into(),
        source_generation: source,
        profile: Profile::fixed(),
        build_producer: producer_file,
        build_terminal: terminal_file,
        build_result: result_file,
        files,
        library_search_path: fixed_library_search(&root),
        actual_guest_started: false,
        acceptance_eligible: false,
        release_proof: false,
        direct_merge: false,
    };
    let parent = BoundParent::open(&root, output)?;
    parent.verify()?;
    ensure!(
        unsafe { libc::mkdirat(parent.directory.as_raw_fd(), parent.leaf.as_ptr(), 0o700) } == 0,
        "MAC_GRAPHICS_MANIFEST_ROOT_CREATE_FAILED"
    );
    let directory = open_at(
        &parent.directory,
        &parent.leaf,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    )?;
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    let mut file = open_at(
        &directory,
        &CString::new("workload-manifest.json")?,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    directory.sync_all()?;
    parent.verify()?;
    let mut hash = HostSha256::new("MAC_GRAPHICS_MANIFEST")?;
    hash.update(&bytes)?;
    println!(
        "{}",
        json!({"manifest":output.join("workload-manifest.json"),"manifest_sha256":hex::encode(hash.finalize()?),"guest_started":false})
    );
    Ok(())
}
pub(super) fn capture(workload_root: &Path, manifest_sha: &str, output: &Path) -> Result<()> {
    ensure!(
        std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS")
            .ok()
            .as_deref()
            == Some("qemu-guest-contained"),
        "MAC_GRAPHICS_CAPTURE_EXACT_CLASS_REQUIRED"
    );
    ensure!(
        std::env::var("KAGIROI_BUILD_BROKER_GUEST_WORKLOAD_CONTRACT")
            .ok()
            .as_deref()
            == Some(CONTRACT),
        "MAC_GRAPHICS_CAPTURE_EXACT_CONTRACT_REQUIRED"
    );
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "MAC_GRAPHICS_REQUIRES_MAC_ARM64"
    );
    let root = std::env::current_dir()?;
    let source = digest_env("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?;
    let action = digest_env("KAGIROI_BUILD_BROKER_ACTION_ID")?;
    ensure!(
        manifest_sha.len() == 64
            && manifest_sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "MAC_GRAPHICS_MANIFEST_DIGEST_INVALID"
    );
    ensure!(
        workload_root.is_absolute()
            && workload_root.starts_with(root.join("out/review"))
            && workload_root.canonicalize()? == workload_root,
        "MAC_GRAPHICS_WORKLOAD_ROOT_INVALID"
    );
    let (manifest_file, value) = read_bound_json(
        &root,
        &workload_root.join("workload-manifest.json"),
        64 * 1024,
    )?;
    ensure!(
        manifest_file.sha256 == format!("sha256:{manifest_sha}"),
        "MAC_GRAPHICS_MANIFEST_BYTES_CHANGED"
    );
    let manifest: Manifest = serde_json::from_value(value)?;
    ensure!(
        manifest.schema == "kagiroi.mac_graphics.workload_manifest.v1"
            && manifest.contract == CONTRACT
            && manifest.source_generation == source
            && !manifest.actual_guest_started
            && !manifest.acceptance_eligible
            && !manifest.release_proof
            && !manifest.direct_merge,
        "MAC_GRAPHICS_MANIFEST_CONTRACT_INVALID"
    );
    manifest.profile.validate()?;
    for (role, digest) in LIBRARY_PINS {
        ensure!(
            manifest
                .files
                .get(role)
                .is_some_and(|f| f.sha256 == format!("sha256:{digest}")),
            "MAC_GRAPHICS_LIBRARY_PIN_MISMATCH"
        );
    }
    ensure!(
        manifest.library_search_path == fixed_library_search(&root),
        "MAC_GRAPHICS_LIBRARY_SELECTION_INVALID"
    );
    let build_root = manifest
        .build_producer
        .path
        .parent()
        .context("MAC_GRAPHICS_BUILD_ROOT_MISSING")?;
    let verify_files = || -> Result<()> {
        let expected = roles(&root, build_root);
        ensure!(
            manifest.files.len() == expected.len(),
            "MAC_GRAPHICS_INPUT_ROSTER_INVALID"
        );
        for (role, path, budget) in expected {
            let f = manifest
                .files
                .get(&role)
                .context("MAC_GRAPHICS_INPUT_ROLE_MISSING")?;
            ensure!(f.path == path, "MAC_GRAPHICS_INPUT_PATH_NOT_EXACT");
            f.verify(&root, budget)?;
        }
        manifest_file.verify(&root, 64 * 1024)?;
        manifest.build_producer.verify(&root, 64 * 1024)?;
        manifest.build_terminal.verify(&root, 16 * 1024 * 1024)?;
        manifest.build_result.verify(&root, 16 * 1024 * 1024)?;
        Ok(())
    };
    verify_files()?;
    let (_, producer) = read_bound_json(&root, &manifest.build_producer.path, 64 * 1024)?;
    let (_, terminal) = read_bound_json(&root, &manifest.build_terminal.path, 16 * 1024 * 1024)?;
    let (result_file, result) = read_build_result(&root, &manifest.build_terminal, &terminal)?;
    ensure!(
        result_file == manifest.build_result,
        "MAC_GRAPHICS_BUILD_RESULT_CHANGED"
    );
    build_binding(&producer, &terminal, &result, &source, build_root)?;
    ensure!(
        qemu_pin_matches(
            &root,
            &manifest.files["qemu_cli"].path,
            &manifest.files["qemu_cli"].sha256,
        ),
        "MAC_GRAPHICS_QEMU_PIN_MISMATCH"
    );
    let spec_hash = producer["spec_hash"]
        .as_str()
        .context("MAC_GRAPHICS_SPEC_HASH_MISSING")?
        .to_owned();
    let epoch = producer["unix_epoch_seconds"]
        .as_u64()
        .context("MAC_GRAPHICS_EPOCH_MISSING")?;
    let loader_bytes = fs::read(&manifest.files["spec_loader"].path)?;
    ensure!(
        loader_bytes == crate::qemu::run::vm_capture_fixed_loader_blob(&spec_hash, epoch)?,
        "MAC_GRAPHICS_LOADER_CONTRACT_INVALID"
    );
    let parent = BoundParent::open(&root, output)?;
    parent.verify()?;
    ensure!(
        output.is_absolute() && output.starts_with(root.join("out/review")) && !output.exists(),
        "MAC_GRAPHICS_FRESH_EVIDENCE_ROOT_REQUIRED"
    );
    ensure!(
        unsafe { libc::mkdirat(parent.directory.as_raw_fd(), parent.leaf.as_ptr(), 0o700) } == 0,
        "MAC_GRAPHICS_EVIDENCE_ROOT_CREATE_FAILED"
    );
    let inputs = crate::qemu::run::MacGraphicsCaptureInputsV1 {
        profile: manifest.profile.clone(),
        kernel_elf: manifest.files["kernel_elf"].path.clone(),
        raw_kernel: manifest.files["kernel_image"].path.clone(),
        qemu_cli: manifest.files["qemu_cli"].path.clone(),
        loader_bytes,
        spec_hash,
        unix_epoch_seconds: epoch,
        source_generation: source,
        action_id: action,
        manifest_sha256: format!("sha256:{manifest_sha}"),
        library_search_path: manifest.library_search_path.clone(),
    };
    let run = crate::qemu::run::capture_mac_graphics_guest_v1(&inputs, output);
    let final_fence = verify_files();
    parent.verify()?;
    final_fence?;
    run?;
    println!(
        "{}",
        json!({"guest_terminal":output.join("guest-terminal.json"),"acceptance_eligible":false,"release_proof":false})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_green_build_and_wrong_rootfs_cannot_be_sealed() {
        let source = format!("sha256:{}", "a".repeat(64));
        let action = format!("sha256:{}", "b".repeat(64));
        let build_root = Path::new("/tmp/out/review/current-build");
        let producer = json!({"schema":"kagiroi.mac_graphics.build_producer.v1","source_generation":source,
            "profile":Profile::fixed(),"build_inputs":BUILD_INPUTS,"producer_action_id":action,
            "gtk_rootfs":{"sha256":"sha256:rootfs","identity":{"size":123}},
            "actual_guest_started":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let terminal = json!({"schema":"kagiroi.build_flight_broker.terminal.v2","contract":"BuildFlightBrokerTerminalV2",
            "role":"owner","source_generation":source.trim_start_matches("sha256:"),"action_id":action.trim_start_matches("sha256:"),
            "verdict":{"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false},
            "complete":true,"acceptance_eligible":false,"release_proof":false});
        let mut result = json!({"schema":"kagiroi.build_flight_broker.v1","contract":"BuildFlightBrokerV1",
            "action_identity":{"digest":action.trim_start_matches("sha256:"),"execution_class":"authority-free-local-diagnostic"},
            "request_metadata":{"execution_class":"authority-free-local-diagnostic","semantic_env":{"external_compile_inputs":{
                "applicable":true,"valid":true,"present":true,"consumer":"xtask_kernel_build",
                "contract":"BuildFlightBrokerV1.ExternalCompileInputProjectionV1","sha256":"sha256:rootfs","byte_len":123}}},
            "source_generation":{"before":source.trim_start_matches("sha256:"),"stable":true},"child_receipt":{"verified":true},
            "status":"done","blocked":false,"command":["cargo","test"]});
        let check = |p: &Value, t: &Value, r: &Value| {
            build_binding(p, t, r, &source, build_root).map_err(|error| error.to_string())
        };
        let refused = |result: std::result::Result<(), String>, reason: &str| {
            assert_eq!(result.unwrap_err(), reason);
        };
        refused(
            check(&producer, &terminal, &result),
            "MAC_GRAPHICS_BUILD_ORIGIN_NOT_EXACT",
        );
        result["command"] = json!([
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "--arch",
            "aarch64",
            "dawn-virgl-shared",
            "build",
            "--artifact-dir",
            build_root
        ]);
        check(&producer, &terminal, &result).unwrap();
        // The build of another source, for the producer and for its broker record.
        let mut other = producer.clone();
        other["source_generation"] = json!(format!("sha256:{}", "d".repeat(64)));
        refused(
            check(&other, &terminal, &result),
            "MAC_GRAPHICS_BUILD_PRODUCER_INVALID",
        );
        let mut other = terminal.clone();
        other["source_generation"] = json!("d".repeat(64));
        refused(
            check(&producer, &other, &result),
            "MAC_GRAPHICS_BUILD_TERMINAL_INVALID",
        );
        let mut other = result.clone();
        other["command"][10] = json!("/tmp/out/review/foreign");
        refused(
            check(&producer, &terminal, &other),
            "MAC_GRAPHICS_BUILD_ORIGIN_NOT_EXACT",
        );
        // A missing, changed or additional build input.
        for defect in 0..3 {
            let mut other = producer.clone();
            let inputs = other["build_inputs"].as_array_mut().unwrap();
            match defect {
                0 => drop(inputs.remove(1)),
                1 => inputs[1][1] = json!("embed-display-kex,input-bootstrap-export"),
                _ => inputs.push(json!(["KAGIROI_LINUX_APPTRACE", "0"])),
            }
            refused(
                check(&other, &terminal, &result),
                "MAC_GRAPHICS_BUILD_PRODUCER_INVALID",
            );
        }
        result["request_metadata"]["semantic_env"]["external_compile_inputs"]["sha256"] =
            json!("sha256:stale-rootfs");
        refused(
            check(&producer, &terminal, &result),
            "MAC_GRAPHICS_ROOTFS_COMPILE_BINDING_INVALID",
        );
    }
}
