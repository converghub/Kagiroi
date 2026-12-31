use super::*;

use std::io::Write as _;

#[cfg(unix)]
use std::{
    ffi::{CString, OsStr},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Component,
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(unix)]
static TARGET_DELETE_QUARANTINE_NONCE: AtomicU64 = AtomicU64::new(1);

pub(super) fn classify_persistent_target_failure(error: &str) -> &'static str {
    if error.contains("TARGET_RESOURCE_PREEXISTING_REFUSED") {
        "TARGET_RESOURCE_PREEXISTING_REFUSED"
    } else if error.contains("TARGET_RESOURCE_IDENTITY_CHANGED")
        || error.contains("TARGET_VMSTATE_IDENTITY_CHANGED")
        || error.contains("TARGET_HOST_RAM_IDENTITY_CHANGED")
        || error.contains("TARGET_LOG_IDENTITY_CHANGED")
    {
        "TARGET_RESOURCE_IDENTITY_CHANGED"
    } else if error.contains("No such file or directory") && error.contains("qemu-system") {
        "QEMU_BINARY_MISSING"
    } else if error.contains("qemu-img") {
        "QEMU_IMG_MISSING"
    } else if error.contains("QMP") || error.contains("connect") {
        "QMP_CONNECT_FAILED"
    } else if error.contains("KERNEL_IMAGE_MISSING") {
        "QEMU_BOOT_IMAGE_MISSING"
    } else {
        "PERSISTENT_TARGET_START_FAILED"
    }
}

pub(super) fn prepare_target_vmstate_image(
    artifact_dir: &Path,
    mut record_created: impl FnMut(&Path, &Value),
) -> Result<(PathBuf, Value)> {
    let path = crate::paths::target_resource_paths::TargetResourceFile::VmstateSnapshot
        .admit_for_creation(artifact_dir)?;
    let (reservation, reserved_identity) =
        create_target_owned_file_exclusive(&path, "vmstate_snapshot")?;
    record_created(&path, &reserved_identity);
    if !target_owned_open_file_matches(&reservation, &reserved_identity)
        || !target_owned_file_identity_matches(&path, &reserved_identity)
    {
        bail!(
            "TARGET_VMSTATE_IDENTITY_CHANGED_BEFORE_QEMU_IMG:{}",
            path.display()
        );
    }
    #[cfg(unix)]
    let (mut qemu_img, qemu_img_path) = command_with_inherited_target_fd("qemu-img", &reservation);
    #[cfg(not(unix))]
    let (mut qemu_img, qemu_img_path) = (Command::new("qemu-img"), path.clone());
    let output = match qemu_img
        .arg("create")
        .arg("-f")
        .arg("qcow2")
        .arg(&qemu_img_path)
        .arg("4G")
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            let cleanup =
                remove_target_owned_file_exact(&path, &reserved_identity).unwrap_or(false);
            return Err(err).with_context(|| {
                format!(
                    "qemu-img create for persistent target vmstate snapshot; exact_cleanup={cleanup}"
                )
            });
        }
    };
    let open_identity_preserved = target_owned_open_file_matches(&reservation, &reserved_identity);
    let path_identity_preserved = target_owned_file_identity_matches(&path, &reserved_identity);
    let identity_preserved = open_identity_preserved && path_identity_preserved;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let receipt = json!({
        "tool": "qemu-img",
        "format": "qcow2",
        "virtual_size": "4G",
        "path": path_str(&path),
        "status_code": output.status.code(),
        "success": output.status.success(),
        "creation_policy": "create_new_o_nofollow_then_inherited_fd_qemu_img",
        "qemu_img_io_path_role": "inherited_exact_open_fd",
        "reserved_identity": reserved_identity,
        "open_identity_preserved": open_identity_preserved,
        "path_identity_preserved": path_identity_preserved,
        "identity_preserved": identity_preserved,
        "stdout": stdout,
        "stderr": stderr,
        "blocking_reason": if output.status.success() && identity_preserved { "not_applicable" } else if !identity_preserved { "TARGET_VMSTATE_IDENTITY_CHANGED" } else { "QEMU_IMG_CREATE_FAILED" },
    });
    if !output.status.success() || !identity_preserved {
        let cleanup = remove_target_owned_file_exact(&path, &reserved_identity).unwrap_or(false);
        bail!(
            "qemu-img create for persistent target failed: {}; identity_preserved={identity_preserved}; exact_cleanup={cleanup}",
            receipt
                .get("stderr")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        );
    }
    Ok((path, receipt))
}

pub(super) fn create_target_owned_file_exclusive(
    path: &Path,
    kind: &str,
) -> Result<(fs::File, Value)> {
    #[cfg(unix)]
    {
        let (parent, name) = open_target_parent_directory(path, true)?;
        let raw_fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if raw_fd < 0 {
            let err = std::io::Error::last_os_error();
            let entry_kind = target_entry_kind_at(&parent, &name)
                .ok()
                .flatten()
                .unwrap_or("unknown");
            if err.kind() == std::io::ErrorKind::AlreadyExists
                || err.raw_os_error() == Some(libc::ELOOP)
            {
                bail!(
                    "TARGET_RESOURCE_PREEXISTING_REFUSED:{kind}:{}:{entry_kind}",
                    path.display()
                );
            }
            return Err(err).with_context(|| {
                format!("openat exclusive target resource {kind} {}", path.display())
            });
        }
        let file = unsafe { fs::File::from_raw_fd(raw_fd) };
        let identity = target_owned_open_file_identity(path, &parent, &file)?;
        return Ok((file, identity));
    }
    #[cfg(not(unix))]
    {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create {} parent", path.display()))?;
        }
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| {
                format!("exclusive create target resource {kind} {}", path.display())
            })?;
        let identity = target_owned_open_file_identity(path, &file)?;
        Ok((file, identity))
    }
}

#[cfg(unix)]
fn command_with_inherited_target_fd(program: &str, file: &fs::File) -> (Command, PathBuf) {
    let fd = file.as_raw_fd();
    let mut command = Command::new(program);
    // SAFETY: this runs in the forked child immediately before exec. It only clears
    // FD_CLOEXEC on the already-open exact-owned descriptor used by qemu-img.
    unsafe {
        command.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    (command, PathBuf::from(format!("/dev/fd/{fd}")))
}

include!("identity.rs");

pub(super) fn prepare_target_log_file(
    path: &Path,
    kind: &str,
    mut record_created: impl FnMut(&Path, &Value),
) -> Result<(fs::File, Value)> {
    let (file, identity) = create_target_owned_file_exclusive(path, kind)?;
    record_created(path, &identity);
    if !target_owned_file_identity_matches(path, &identity) {
        drop(file);
        let _ = remove_target_owned_file_exact(path, &identity);
        bail!(
            "TARGET_LOG_IDENTITY_CHANGED_AFTER_CREATE:{kind}:{}",
            path.display()
        );
    }
    Ok((
        file,
        json!({
            "kind": kind,
            "path": path_str(path),
            "creation_policy": "create_new_o_nofollow",
            "identity": identity,
            "release_proof": false,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable",
        }),
    ))
}

/// Read only the file created by this target. The serial drain may still
/// hold the same file description, so never move its write position.
#[cfg(unix)]
pub(super) fn target_serial_tail(
    file: &fs::File,
    path: &Path,
    identity: &Value,
) -> Option<(u64, String)> {
    use std::os::unix::fs::FileExt as _;
    const LIMIT: usize = 8192;
    let current = fs::symlink_metadata(path).ok()?;
    if !current.is_file()
        || current.nlink() != 1
        || Some(current.dev()) != identity["device"].as_u64()
        || Some(current.ino()) != identity["inode"].as_u64()
        || !target_owned_parent_identity_matches(path, identity)
        || !target_owned_open_file_matches(file, identity)
    {
        return None;
    }
    let len = file.metadata().ok()?.len();
    let offset = len.saturating_sub(LIMIT as u64);
    let mut bytes = vec![0; (len - offset) as usize];
    file.read_exact_at(&mut bytes, offset).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A replacement character can take more space than the original byte.
    let start = text.ceil_char_boundary(text.len().saturating_sub(LIMIT));
    Some((len, text[start..].to_owned()))
}

pub(super) fn qemu_binary_for_profile(profile: AutogenesisProfile) -> String {
    match profile {
        AutogenesisProfile::QemuAarch64Virt | AutogenesisProfile::QemuAarch64Storage => {
            std::env::var("KAGIROI_QEMU_SYSTEM_AARCH64")
                .unwrap_or_else(|_| "qemu-system-aarch64".to_string())
        }
    }
}

/// The persistent target Kernel image and the records that bind it.
pub(super) struct PreparedAutogenesisKernelImage {
    pub(super) path: PathBuf,
    pub(super) hello_inputs: Value,
    /// `kagiroi.build.aarch64_raw_kernel_image_step.v1` of the target's own
    /// raw projection (tool, argv, exit status); `null` when none ran.
    pub(super) raw_kernel_image_step: Value,
}

const DYLD_FALLBACK_LIBRARY_PATH: &str = "DYLD_FALLBACK_LIBRARY_PATH";

/// Whether `value` is the dyld fallback path `cargo run` gives the program it
/// starts: every entry is this checkout's build output, the toolchain's
/// libraries, or one of dyld's own defaults (`~/lib`, `/usr/local/lib`,
/// `/usr/lib`). An entry anywhere else, a relative one or one that climbs out
/// with `..` makes it a path somebody else chose.
pub(super) fn cargo_dyld_fallback_path(
    value: &std::ffi::OsStr,
    checkout: &Path,
    sysroot: &Path,
    home: Option<&Path>,
) -> bool {
    let mut entries = std::env::split_paths(value).peekable();
    entries.peek().is_some()
        && entries.all(|dir| {
            dir.is_absolute()
                && !dir
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
                && (dir.starts_with(checkout)
                    || dir.starts_with(sysroot)
                    || dir == Path::new("/usr/local/lib")
                    || dir == Path::new("/usr/lib")
                    || home.is_some_and(|home| dir == home.join("lib")))
        })
}

fn rust_sysroot(checkout: &Path) -> Option<PathBuf> {
    let output = Command::new("rustc")
        .args(["--print", "sysroot"])
        .current_dir(checkout)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let sysroot = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    (output.status.success() && sysroot.is_absolute()).then_some(sysroot)
}

/// [`cargo_dyld_fallback_path`] for this process: its checkout, the
/// toolchain `rustc` resolves there, and its home.
pub(super) fn cargo_gave_this_dyld_fallback_path(value: &std::ffi::OsStr) -> bool {
    let Ok(checkout) = crate::env::env_utils::try_workspace_root() else {
        return false;
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    rust_sysroot(&checkout).is_some_and(|sysroot| {
        cargo_dyld_fallback_path(value, &checkout, &sysroot, home.as_deref())
    })
}

/// Removes the dyld fallback path `cargo run` gave this process, and returns
/// it to be put back. Any other value stays where the capture check sees it.
fn set_aside_cargo_dyld_fallback() -> Option<std::ffi::OsString> {
    let value = std::env::var_os(DYLD_FALLBACK_LIBRARY_PATH)?;
    cargo_gave_this_dyld_fallback_path(&value).then(|| {
        crate::env::mutation::remove_var(DYLD_FALLBACK_LIBRARY_PATH);
        value
    })
}

/// The process environment while a storage image is built and run, put back
/// as it was when the scope ends.
struct StorageImageEnvironment {
    profile: Option<crate::env::image_build_profile::ImageBuildEnvRestore>,
    cargo_dyld_fallback: Option<std::ffi::OsString>,
}

impl Drop for StorageImageEnvironment {
    fn drop(&mut self) {
        drop(self.profile.take());
        if let Some(value) = self.cargo_dyld_fallback.take() {
            crate::env::mutation::set_var(DYLD_FALLBACK_LIBRARY_PATH, value);
        }
    }
}

/// Apply the same authority-free build profile used by the storage capture.
pub(super) fn scoped_storage_image_environment() -> Result<impl Drop> {
    anyhow::ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "INITIAL_EXPORT_CAPTURE_NATIVE_AARCH64_HOST_REQUIRED"
    );
    // The development cycle starts xtask with `cargo run`, which gives it a
    // dyld fallback path of its own. That path is no setting of the caller,
    // and the capture passes no loader path on: it is set aside for the
    // scope. A path with any other entry stays and is refused below.
    let mut scope = StorageImageEnvironment {
        profile: None,
        cargo_dyld_fallback: set_aside_cargo_dyld_fallback(),
    };
    // Validate the caller before installing missing fixed settings. A foreign
    // profile, execution class or authority must still be rejected.
    crate::cmd::run::validate_initial_export_capture_environment(std::env::vars_os())?;
    let overrides = crate::cmd::run::capture_profile_required_environment()
        .into_iter()
        .chain([("KAGIROI_FAST_BUILD", "1")])
        .map(|(key, value)| (key, value.to_owned()))
        .collect::<Vec<_>>();
    scope.profile = Some(crate::env::image_build_profile::ImageBuildEnvRestore::apply(&overrides));
    Ok(scope)
}

/// Build the persistent target image. With DisplayOS in the profile, the
/// pinned hello hotload candidate is prepared first: DisplayOS and
/// OrchestratorOS embed its reference ELF, and the later user build restores
/// the baseline hello_world. The returned record binds the build features,
/// capsule, manifest, candidate and baseline used by this image.
pub(super) fn prepare_autogenesis_kernel_image_with_hello_inputs(
    profile: AutogenesisProfile,
) -> Result<PreparedAutogenesisKernelImage> {
    if profile == AutogenesisProfile::QemuAarch64Storage {
        let _profile = scoped_storage_image_environment()?;
        let generation =
            current_source_generation().context("GUEST_IMAGE_SOURCE_GENERATION_MISSING")?;
        let units = crate::cmd::build::storage_units::capture(&generation, || {
            crate::cmd::build::build_all_for_run(profile.arch(), false)
        })
        .context("build standard image and run-state stamps for storage capture")?;
        let (path, raw_kernel_image_step) = autogenesis_kernel_image_for_profile(profile)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let raw_kernel_image_step = {
            let mut step = raw_kernel_image_step;
            let mut placements =
                crate::cmd::build::storage_placements::record(&step, &units.origin)
                    .context("observe placements in the standard storage image")?;
            units
                .finish(&mut placements)
                .context("bind the standard storage image to its compiler units")?;
            step["guest_image_placements"] = placements;
            step
        };
        return Ok(PreparedAutogenesisKernelImage {
            path,
            raw_kernel_image_step,
            hello_inputs: json!({
                "schema": PERSISTENT_TARGET_HELLO_INPUTS_SCHEMA,
                "available": false,
                "acceptance_eligible": false,
                "release_proof": false,
                "blocking_reason": "STORAGE_PROFILE_WITHOUT_HELLO_HOTLOAD",
            }),
        });
    }
    let _feature_guards = scoped_autogenesis_build_env_for_profile(profile);
    let plan = autogenesis_build_env_plan_for_profile(profile);
    let candidate = if plan.displayos_features.is_some() {
        // The caller may already be driving a Tokio runtime (the xtask entry
        // point is async), so the async candidate build runs on its own thread
        // with its own runtime instead of nesting `block_on`.
        let prepared = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .context("PERSISTENT_TARGET_HELLO_CANDIDATE_RUNTIME_FAILED")?;
                    runtime.block_on(crate::cmd::hello_hotload_workload::prepare_candidate())
                })
                .join()
                .map_err(|_| anyhow::anyhow!("PERSISTENT_TARGET_HELLO_CANDIDATE_BUILD_PANICKED"))?
        });
        Some(prepared.context("PERSISTENT_TARGET_HELLO_CANDIDATE_BUILD_FAILED")?)
    } else {
        None
    };
    crate::cmd::build::build_user_programs(profile.arch(), false).with_context(|| {
        format!(
            "build user programs for autogenesis profile {}",
            profile.as_str()
        )
    })?;
    crate::cmd::build::build_kernel(profile.arch(), false)
        .with_context(|| format!("build kernel for autogenesis profile {}", profile.as_str()))?;
    crate::cmd::build::build_boot_image(profile.arch(), false).with_context(|| {
        format!(
            "build boot image for autogenesis profile {}",
            profile.as_str()
        )
    })?;
    let hello_inputs = match candidate.as_ref() {
        Some(candidate) => persistent_target_hello_inputs_value(&plan, candidate)?,
        None => json!({
            "schema": PERSISTENT_TARGET_HELLO_INPUTS_SCHEMA,
            "available": false,
            "acceptance_eligible": false,
            "release_proof": false,
            "blocking_reason": "PERSISTENT_TARGET_PROFILE_WITHOUT_DISPLAYOS",
        }),
    };
    let (path, raw_kernel_image_step) = autogenesis_kernel_image_for_profile(profile)?;
    Ok(PreparedAutogenesisKernelImage {
        path,
        hello_inputs,
        raw_kernel_image_step,
    })
}

pub(super) const PERSISTENT_TARGET_HELLO_INPUTS_SCHEMA: &str =
    "kagiroi.autogenesis.persistent_target_hello_hotload_inputs.v1";

fn persistent_target_hello_inputs_value(
    plan: &AutogenesisBuildEnvPlan,
    candidate: &crate::cmd::hello_hotload_workload::PreparedCandidate,
) -> Result<Value> {
    let arch = TargetArch::Aarch64;
    let baseline_path = crate::cmd::kex::kex_dir_for_build(arch, false).join("hello_world.kex");
    let baseline_bytes =
        fs::read(&baseline_path).with_context(|| format!("read {}", baseline_path.display()))?;
    let baseline_image = crate::cmd::kex::verified_build_image_digest(&baseline_bytes, arch)?;
    let displayos_elf = crate::paths::out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join("dev-fast/displayos");
    let mut record = candidate.input_record()?;
    record["schema"] = json!(PERSISTENT_TARGET_HELLO_INPUTS_SCHEMA);
    record["available"] = json!(true);
    record["build_features"] = json!({
        "DISPLAYOS_FEATURES": plan.displayos_features,
        "ORCHESTRATOROS_FEATURES": plan.orchestratoros_features,
        "HELLO_WORLD_FEATURES": "",
    });
    record["baseline_kex"] = json!({
        "path": path_str(&baseline_path),
        "sha256": format!("sha256:{}", hex::encode(Sha256::digest(&baseline_bytes))),
        "verified_image_digest": hex::encode(baseline_image.0),
    });
    let (_, display_digest) = crate::util::bulk_input::inspect(&displayos_elf, |_| Ok(()))?;
    record["displayos_elf"] = json!({
        "path": path_str(&displayos_elf),
        "sha256": format!("sha256:{}", hex::encode(display_digest)),
    });
    record["blocking_reason"] = json!("not_applicable");
    Ok(record)
}

/// The image the target boots and the record of its raw projection. The
/// projection is the build's own step: the selected toolchain's objcopy,
/// exact-projection verification and atomic publish.
fn autogenesis_kernel_image_for_profile(profile: AutogenesisProfile) -> Result<(PathBuf, Value)> {
    match profile {
        AutogenesisProfile::QemuAarch64Virt | AutogenesisProfile::QemuAarch64Storage => {
            let img = out_paths::out_uefi_path(profile.arch());
            let bin = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
            if img.is_file() {
                crate::cmd::build::run_aarch64_raw_kernel_image_step(&img, &bin)
            } else if bin.is_file() {
                Ok((bin, Value::Null))
            } else {
                Ok((img, Value::Null))
            }
        }
    }
}

struct ScopedAutogenesisEnv {
    key: &'static str,
    previous: Option<String>,
}

/// The build features the target needs, added to those already in the
/// environment. `None` leaves the variable as it is.
#[derive(Debug, PartialEq)]
pub(super) struct AutogenesisBuildEnvPlan {
    pub(super) build_cache_default: Option<&'static str>,
    pub(super) kernel_features: Option<String>,
    pub(super) orchestratoros_features: Option<String>,
    pub(super) displayos_features: Option<String>,
    pub(super) diagnosticsos_features: Option<String>,
}

impl ScopedAutogenesisEnv {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var(key).ok();
        crate::env::mutation::set_var(key, value);
        Self { key, previous }
    }

    fn set_default(key: &'static str, value: &str) -> Option<Self> {
        if std::env::var_os(key).is_some() {
            None
        } else {
            Some(Self::set(key, value))
        }
    }
}

impl Drop for ScopedAutogenesisEnv {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => crate::env::mutation::set_var(self.key, value),
            None => crate::env::mutation::remove_var(self.key),
        }
    }
}

fn scoped_autogenesis_build_env_for_profile(
    profile: AutogenesisProfile,
) -> Vec<ScopedAutogenesisEnv> {
    let mut guards = Vec::new();
    if matches!(profile, AutogenesisProfile::QemuAarch64Virt) {
        let plan = autogenesis_build_env_plan_for_profile(profile);
        if let Some(default) = plan.build_cache_default {
            if let Some(guard) = ScopedAutogenesisEnv::set_default("KAGIROI_BUILD_CACHE", default) {
                guards.push(guard);
            }
        }
        if let Some(desired) = plan.kernel_features {
            guards.push(ScopedAutogenesisEnv::set(
                "KAGIROI_KERNEL_FEATURES",
                &desired,
            ));
            guards.push(ScopedAutogenesisEnv::set("KAGIROI_FEATURES", &desired));
        }
        if let Some(desired) = plan.orchestratoros_features {
            guards.push(ScopedAutogenesisEnv::set(
                "ORCHESTRATOROS_FEATURES",
                &desired,
            ));
        }
        if let Some(desired) = plan.displayos_features {
            guards.push(ScopedAutogenesisEnv::set("DISPLAYOS_FEATURES", &desired));
            // The embedded baseline must be the plain hello_world, never the candidate.
            guards.push(ScopedAutogenesisEnv::set("HELLO_WORLD_FEATURES", ""));
        }
        if let Some(desired) = plan.diagnosticsos_features {
            guards.push(ScopedAutogenesisEnv::set(
                "DIAGNOSTICSOS_FEATURES",
                &desired,
            ));
        }
    }
    guards
}

pub(super) fn autogenesis_build_env_plan_for_profile(
    profile: AutogenesisProfile,
) -> AutogenesisBuildEnvPlan {
    match profile {
        AutogenesisProfile::QemuAarch64Storage => AutogenesisBuildEnvPlan {
            build_cache_default: None,
            kernel_features: Some(crate::cmd::run::CAPTURE_KERNEL_FEATURES.to_owned()),
            orchestratoros_features: Some(
                crate::cmd::run::CAPTURE_ORCHESTRATOROS_FEATURES.to_owned(),
            ),
            displayos_features: None,
            diagnosticsos_features: None,
        },
        AutogenesisProfile::QemuAarch64Virt => {
            let mut kernel_features = Vec::new();
            if autogenesis_target_runs_orchestrator() {
                kernel_features.push("aarch64-run-orchestrator");
            }
            if autogenesis_target_uses_hvf_timer_guard() {
                kernel_features.push("aarch64-use-virtual-timer");
            }
            // The persistent target carries the pinned hello hotload trip:
            // DisplayOS runs the mailbox protocol, OrchestratorOS admits the
            // pinned candidate's stdout sink.
            let displayos_in_profile =
                autogenesis_target_runs_orchestrator() && autogenesis_target_runs_displayos();
            AutogenesisBuildEnvPlan {
                build_cache_default: Some("1"),
                kernel_features: (!kernel_features.is_empty())
                    .then(|| autogenesis_kernel_features_with(&kernel_features)),
                orchestratoros_features: displayos_in_profile.then(|| {
                    autogenesis_csv_env_with(
                        "ORCHESTRATOROS_FEATURES",
                        &["embed-display-kex", "hello-hotload"],
                    )
                }),
                displayos_features: displayos_in_profile
                    .then(|| autogenesis_csv_env_with("DISPLAYOS_FEATURES", &["hello-hotload"])),
                diagnosticsos_features: Some(autogenesis_csv_env_with(
                    "DIAGNOSTICSOS_FEATURES",
                    &["logfs-replay"],
                )),
            }
        }
    }
}

fn autogenesis_target_runs_orchestrator() -> bool {
    autogenesis_env_flag_default("KAGIROI_AARCH64_RUN_ORCHESTRATOR", true)
}

fn autogenesis_target_runs_displayos() -> bool {
    autogenesis_env_flag_default("KAGIROI_AARCH64_RUN_DISPLAYOS", true)
}

pub(super) fn autogenesis_env_flag_default(key: &str, default: bool) -> bool {
    match std::env::var(key)
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("0") | Some("false") | Some("off") | Some("no") => false,
        Some("1") | Some("true") | Some("on") | Some("yes") => true,
        Some(_) | None => default,
    }
}

fn autogenesis_csv_env_with(key: &str, required: &[&str]) -> String {
    let raw = std::env::var(key).unwrap_or_default();
    autogenesis_features_with(raw.as_str(), required)
}

fn autogenesis_kernel_features_with(required: &[&str]) -> String {
    let raw = std::env::var("KAGIROI_KERNEL_FEATURES")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("KAGIROI_FEATURES")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_default();
    autogenesis_features_with(raw.as_str(), required)
}

fn autogenesis_features_with(raw: &str, required: &[&str]) -> String {
    let mut features = raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    for feature in required {
        if !features.iter().any(|item| item == feature) {
            features.push((*feature).to_string());
        }
    }
    features.sort();
    features.dedup();
    features.join(",")
}

fn autogenesis_target_uses_hvf_timer_guard() -> bool {
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
    #[cfg(target_os = "macos")]
    {
        match std::env::var("KAGIROI_AARCH64_USE_VIRTUAL_TIMER")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("0") | Some("false") | Some("off") | Some("no") => false,
            Some("1") | Some("true") | Some("on") | Some("yes") => true,
            Some(_) | None => true,
        }
    }
}

pub(super) fn persistent_target_qemu_args(
    profile: AutogenesisProfile,
    kernel_path: &Path,
    vmstate_path: &Path,
    host_ram_backend_path: Option<&Path>,
) -> Vec<String> {
    let mut args = vec![
        "-machine".to_string(),
        "virt,gic-version=3".to_string(),
        "-smp".to_string(),
        "4".to_string(),
        "-m".to_string(),
        "2048".to_string(),
        "-kernel".to_string(),
        path_str(kernel_path),
        "-no-reboot".to_string(),
        "-no-shutdown".to_string(),
        "-monitor".to_string(),
        "none".to_string(),
        // The primary serial is added by the target owner as the exact
        // socketpair endpoint, so the same run can send bounded input.
        "-display".to_string(),
        "none".to_string(),
        "-global".to_string(),
        "virtio-mmio.force-legacy=off".to_string(),
        "-device".to_string(),
        "virtio-gpu-device,id=video0,bus=virtio-mmio-bus.2,edid=off,xres=1280,yres=720".to_string(),
    ];
    #[cfg(target_os = "macos")]
    {
        args.extend([
            "-accel".to_string(),
            "hvf".to_string(),
            "-cpu".to_string(),
            "host".to_string(),
        ]);
    }
    #[cfg(not(target_os = "macos"))]
    {
        args.extend(["-cpu".to_string(), "cortex-a72".to_string()]);
    }
    args.extend(profile.qemu_extra_args(vmstate_path));
    if let Some(path) = host_ram_backend_path {
        args.extend(autogenesis_host_ram_qemu_extra(path));
    }
    // Nothing in this target needs the outside: without `restrict` the guest
    // reaches the internet and every service on this computer's 127.0.0.1.
    args.extend([
        "-netdev".to_string(),
        "user,id=net0,restrict=on".to_string(),
        "-device".to_string(),
        "virtio-net-device,netdev=net0,bus=virtio-mmio-bus.1".to_string(),
    ]);
    args
}

pub(super) fn autogenesis_host_ram_backend_size_bytes() -> u64 {
    DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_SIZE_MIB * 1024 * 1024
}

pub(super) fn prepare_autogenesis_host_ram_backend(
    artifact_dir: &Path,
    mut record_created: impl FnMut(&Path, &Value),
) -> Result<PathBuf> {
    let path = crate::paths::target_resource_paths::TargetResourceFile::HostMappableRam
        .admit_for_creation(&artifact_dir.join("hotload"))?;
    let (file, identity) = create_target_owned_file_exclusive(&path, "host_mappable_ram")?;
    record_created(&path, &identity);
    if !target_owned_file_identity_matches(&path, &identity) {
        drop(file);
        let _ = remove_target_owned_file_exact(&path, &identity);
        bail!(
            "TARGET_HOST_RAM_IDENTITY_CHANGED_BEFORE_SIZE:{}",
            path.display()
        );
    }
    if let Err(err) = file.set_len(autogenesis_host_ram_backend_size_bytes()) {
        let cleanup = remove_target_owned_file_exact(&path, &identity).unwrap_or(false);
        return Err(err).with_context(|| {
            format!(
                "size exact-owned host RAM backend {}; cleanup={cleanup}",
                path.display()
            )
        });
    }
    if !target_owned_file_identity_matches(&path, &identity) {
        let cleanup = remove_target_owned_file_exact(&path, &identity).unwrap_or(false);
        bail!(
            "TARGET_HOST_RAM_IDENTITY_CHANGED:{}; exact_cleanup={cleanup}",
            path.display()
        );
    }
    Ok(path)
}

fn autogenesis_host_ram_qemu_extra(backend_path: &Path) -> Vec<String> {
    vec![
        "-object".to_string(),
        format!(
            "memory-backend-file,id={},mem-path={},size={}M,share=on",
            DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_ID,
            backend_path.display(),
            DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_SIZE_MIB
        ),
        "-numa".to_string(),
        format!("node,memdev={DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_ID}"),
    ]
}

/// The private socket a session names, `PATH` or `unix:PATH`.
/// A TCP port is refused: QMP can start programs on this computer, and every
/// local user reaches a port.
pub(super) fn qmp_endpoint_from_descriptor(
    endpoint: &str,
    transport: Option<&str>,
) -> Result<QmpEndpoint> {
    let endpoint = endpoint.trim();
    let path = endpoint.strip_prefix("unix:").unwrap_or(endpoint);
    if transport.is_some_and(|transport| transport != "unix") || !path.starts_with('/') {
        bail!(
            "QMP_ENDPOINT_NOT_A_UNIX_SOCKET: {endpoint}; stop a target an older xtask started by its pid"
        );
    }
    Ok(QmpEndpoint::recorded(PathBuf::from(path)))
}

pub(super) fn target_qmp_endpoint(target: &Value) -> Result<QmpEndpoint> {
    let endpoint = target
        .pointer("/qmp/endpoint")
        .and_then(Value::as_str)
        .or_else(|| target.get("qmp_endpoint").and_then(Value::as_str))
        .context("target session missing qmp endpoint")?;
    let transport = target
        .pointer("/qmp/transport")
        .and_then(Value::as_str)
        .or_else(|| target.get("qmp_transport").and_then(Value::as_str));
    qmp_endpoint_from_descriptor(endpoint, transport)
}

pub(super) fn connect_target_qmp(target: &Value) -> Result<QmpConnection> {
    if let Some(pid) = target.get("pid").and_then(Value::as_u64) {
        let pid = u32::try_from(pid).context("persistent target pid exceeds u32")?;
        let expected_start_identity = target
            .get("process_start_identity")
            .and_then(Value::as_str)
            .context("persistent target missing OS process start identity")?;
        if !process_start_identity_matches(pid, expected_start_identity) {
            bail!("PERSISTENT_TARGET_PROCESS_IDENTITY_MISMATCH:{pid}");
        }
        if !process_is_live(pid) {
            bail!("PERSISTENT_TARGET_PROCESS_NOT_LIVE:{pid}");
        }
    }
    let endpoint = target_qmp_endpoint(target)?;
    QmpConnection::establish(&endpoint, Duration::from_secs(6))
        .with_context(|| format!("connect persistent target QMP {}", endpoint.describe()))
}

/// The source generation this process builds and verifies: the cycle's own
/// generation when the cycle or its gate executor set it, otherwise the
/// workspace generation the canonical broker reports.
pub(super) fn current_source_generation() -> Option<String> {
    // Read exactly as the dev-loop closeout and preflight read it, so a gate
    // child that receives only KAGIROI_SOURCE_GENERATION binds every record of
    // one run to the same generation; a malformed value is unbound, not
    // replaced by the workspace generation.
    match std::env::var("KAGIROI_SOURCE_GENERATION") {
        Ok(value) => value
            .strip_prefix("sha256:")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then_some(value),
        Err(_) => super::development_cycle::workspace_generation().ok(),
    }
}

pub(super) fn process_is_live(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // A target this process spawned is observed through its retained
        // `Child`: an exited, unreaped child would otherwise look live.
        // An owned child that has exited is reaped here; its PID then falls
        // through to the OS check, so a process that reused it counts as live
        // (the conservative answer for destructive callers).
        if super::target_owned_process::owned_target_exit(pid)
            == Some(super::target_owned_process::OwnedTargetExit::Running)
        {
            return true;
        }
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        // Signal 0 only checks existence and permission; EPERM still means live.
        let signalled = unsafe { libc::kill(pid, 0) } == 0;
        signalled || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

pub(super) fn process_start_identity_matches(pid: u32, expected: &str) -> bool {
    process_start_identity(pid)
        .ok()
        .is_some_and(|observed| observed == expected)
}

pub(super) fn execute_target_snapshot(
    conn: &mut QmpConnection,
    target: &Value,
    tag: &str,
) -> Result<Value> {
    let backend = target
        .get("snapshot_backend")
        .and_then(Value::as_str)
        .map(SnapshotBackend::parse)
        .transpose()?
        .unwrap_or(SnapshotBackend::QmpSnapshotJob);
    let job_id = format!("target-save-{}", sanitize_qmp_job_id(tag));
    let (command, response, completion, preexisting_job_cleanup, job_cleanup) = match backend {
        SnapshotBackend::QmpSavevmInternal => {
            let command = format!("savevm {tag}");
            let response = conn.hmp_command(&command)?;
            (command, response, Value::Null, Value::Null, Value::Null)
        }
        SnapshotBackend::QmpSnapshotJob => {
            let command = "snapshot-save".to_string();
            let preexisting_job_cleanup =
                dismiss_qmp_job_if_concluded(conn, &job_id, "snapshot-save", "preexisting");
            let response = conn.send_execute_with_response_allow_error(
                "snapshot-save",
                Some(json!({
                    "job-id": job_id,
                    "tag": tag,
                    "vmstate": QMP_VMSTATE_NODE,
                    "devices": [QMP_VMSTATE_NODE]
                })),
                "target-snapshot-save",
                Duration::from_secs(3),
            )?;
            let completion = wait_for_qmp_job_conclusion(conn, &job_id, "snapshot-save");
            let job_cleanup =
                dismiss_qmp_job_if_concluded(conn, &job_id, "snapshot-save", "post_completion");
            (
                command,
                response,
                completion,
                preexisting_job_cleanup,
                job_cleanup,
            )
        }
    };
    let command_success = qmp_response_success(&command, &response);
    let job_success = if backend == SnapshotBackend::QmpSnapshotJob {
        qmp_job_completion_success(&completion)
    } else {
        true
    };
    let cleanup_success = if backend == SnapshotBackend::QmpSnapshotJob {
        qmp_job_cleanup_success(&preexisting_job_cleanup) && qmp_job_cleanup_success(&job_cleanup)
    } else {
        true
    };
    let accepted = command_success && job_success && cleanup_success;
    let failure_reason = if accepted {
        "not_applicable".to_string()
    } else {
        qmp_job_completion_failure_reason(&completion)
            .or_else(|| qmp_job_cleanup_failure_reason(&preexisting_job_cleanup))
            .or_else(|| qmp_job_cleanup_failure_reason(&job_cleanup))
            .or_else(|| qmp_response_failure_reason(&command, &response))
            .unwrap_or_else(|| "QMP_SNAPSHOT_JOB_RECEIPT_MISSING".to_string())
    };
    Ok(json!({
        "schema": "kagiroi.autogenesis.target_snapshot_receipt.v1",
        "kind": format!("snapshot:{tag}"),
        "target": target,
        "backend": backend.as_str(),
        "job_id": job_id,
        "tag": tag,
        "command": command,
        "response": response,
        "completion": completion,
        "preexisting_job_cleanup": preexisting_job_cleanup,
        "job_cleanup": job_cleanup,
        "same_session_binding": accepted,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": failure_reason,
    }))
}

pub(super) fn execute_target_restore(
    conn: &mut QmpConnection,
    target: &Value,
    tag: &str,
) -> Result<Value> {
    execute_target_restore_with_resume(conn, target, tag, true)
}

/// `resume=false` leaves the restored VM stopped, so the owner can verify the
/// restored state before the guest runs (persistent-target attempts).
pub(super) fn execute_target_restore_with_resume(
    conn: &mut QmpConnection,
    target: &Value,
    tag: &str,
    resume_after: bool,
) -> Result<Value> {
    let git = git_provenance_from_sources(&[target]);
    let backend = target
        .get("snapshot_backend")
        .and_then(Value::as_str)
        .map(SnapshotBackend::parse)
        .transpose()?
        .unwrap_or(SnapshotBackend::QmpSnapshotJob);
    let job_id = format!("target-load-{}", sanitize_qmp_job_id(tag));
    // A snapshot load resumes a VM that was running before the load. When the
    // owner defers the resume, the VM is stopped first so it stays at the
    // restored point until the owner has re-verified it.
    let pre_load_stop = if resume_after {
        Value::Null
    } else {
        stop_running_vm_before_deferred_restore(conn)
    };
    let pre_load_stop_success = resume_after
        || pre_load_stop
            .get("stopped_or_not_running")
            .and_then(Value::as_bool)
            == Some(true);
    if !pre_load_stop_success {
        return Ok(json!({
            "schema": "kagiroi.autogenesis.target_restore_receipt.v1",
            "kind": format!("restore:{tag}"),
            "git": git,
            "target": target,
            "backend": backend.as_str(),
            "job_id": job_id,
            "tag": tag,
            "pre_load_stop": pre_load_stop,
            "same_session_binding": false,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "QMP_RESTORE_PRE_LOAD_STOP_FAILED",
        }));
    }
    let (command, response, completion, preexisting_job_cleanup, job_cleanup) = match backend {
        SnapshotBackend::QmpSavevmInternal => {
            let command = format!("loadvm {tag}");
            let response = conn.hmp_command(&command)?;
            (command, response, Value::Null, Value::Null, Value::Null)
        }
        SnapshotBackend::QmpSnapshotJob => {
            let command = "snapshot-load".to_string();
            let preexisting_job_cleanup =
                dismiss_qmp_job_if_concluded(conn, &job_id, "snapshot-load", "preexisting");
            let response = conn.send_execute_with_response_allow_error(
                "snapshot-load",
                Some(json!({
                    "job-id": job_id,
                    "tag": tag,
                    "vmstate": QMP_VMSTATE_NODE,
                    "devices": [QMP_VMSTATE_NODE]
                })),
                "target-snapshot-load",
                Duration::from_secs(3),
            )?;
            let completion = wait_for_qmp_job_conclusion(conn, &job_id, "snapshot-load");
            let job_cleanup =
                dismiss_qmp_job_if_concluded(conn, &job_id, "snapshot-load", "post_completion");
            (
                command,
                response,
                completion,
                preexisting_job_cleanup,
                job_cleanup,
            )
        }
    };
    let resume = if resume_after {
        resume_after_restore(conn).ok()
    } else {
        Some(json!({"return": {"resume_deferred_to_owner": true}}))
    };
    let command_success = qmp_response_success(&command, &response);
    let job_success = if backend == SnapshotBackend::QmpSnapshotJob {
        qmp_job_completion_success(&completion)
    } else {
        true
    };
    let resume_success = !resume_after
        || resume.as_ref().is_some_and(|value| {
            value
                .pointer("/return/query_status_after/return/status")
                .and_then(Value::as_str)
                == Some("running")
                || value.pointer("/return/reason").and_then(Value::as_str)
                    == Some("already_running")
        });
    let cleanup_success = if backend == SnapshotBackend::QmpSnapshotJob {
        qmp_job_cleanup_success(&preexisting_job_cleanup) && qmp_job_cleanup_success(&job_cleanup)
    } else {
        true
    };
    let accepted = command_success && job_success && cleanup_success && resume_success;
    let failure_reason = if accepted {
        "not_applicable".to_string()
    } else {
        qmp_job_completion_failure_reason(&completion)
            .or_else(|| qmp_job_cleanup_failure_reason(&preexisting_job_cleanup))
            .or_else(|| qmp_job_cleanup_failure_reason(&job_cleanup))
            .or_else(|| qmp_response_failure_reason(&command, &response))
            .or_else(|| {
                if !resume_success {
                    Some("QMP_RESTORE_RESUME_RECEIPT_MISSING".to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "QMP_RESTORE_JOB_RECEIPT_MISSING".to_string())
    };
    Ok(json!({
        "schema": "kagiroi.autogenesis.target_restore_receipt.v1",
        "kind": format!("restore:{tag}"),
        "git": git,
        "target": target,
        "backend": backend.as_str(),
        "job_id": job_id,
        "tag": tag,
        "command": command,
        "response": response,
        "completion": completion,
        "preexisting_job_cleanup": preexisting_job_cleanup,
        "job_cleanup": job_cleanup,
        "pre_load_stop": pre_load_stop,
        "resume": resume,
        "same_session_binding": accepted,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": failure_reason,
    }))
}

fn stop_running_vm_before_deferred_restore(conn: &mut QmpConnection) -> Value {
    let before = conn
        .query_status()
        .unwrap_or_else(|err| json!({"error": err.to_string()}));
    let running = before.pointer("/return/running").and_then(Value::as_bool);
    let stop = match running {
        Some(true) => Some(
            conn.send_execute_with_response_allow_error(
                "stop",
                None,
                "target-pre-load-stop",
                Duration::from_secs(3),
            )
            .unwrap_or_else(|err| json!({"error": err.to_string()})),
        ),
        _ => None,
    };
    let after = conn
        .query_status()
        .unwrap_or_else(|err| json!({"error": err.to_string()}));
    let not_running_after =
        after.pointer("/return/running").and_then(Value::as_bool) == Some(false);
    json!({
        "query_status_before": before,
        "stop_response": stop,
        "query_status_after": after,
        "stopped_or_not_running": not_running_after,
    })
}

fn sanitize_qmp_job_id(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        "baseline".to_string()
    } else {
        sanitized
    }
}

pub(super) fn read_target_session(path: &Path) -> Value {
    read_json(path).unwrap_or_else(|err| {
        json!({
            "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
            "path": path_str(path),
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": format!("TARGET_SESSION_READ_FAILED:{err}"),
        })
    })
}

pub(super) fn target_root_from_session_path(path: &Path) -> PathBuf {
    path.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod target_ownership_tests {
    use super::*;

    #[test]
    fn target_ownership_exclusive_log_create_and_exact_cleanup_succeeds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target-qemu-stdout.log");

        let (file, receipt) =
            prepare_target_log_file(&path, "qemu_stdout", |_, _| {}).expect("exclusive log create");
        let identity = receipt.get("identity").expect("identity").clone();
        assert!(target_owned_file_identity_matches(&path, &identity));
        drop(file);
        assert!(remove_target_owned_file_exact(&path, &identity).expect("exact cleanup"));
        assert!(!path.exists());
    }

    #[test]
    fn target_ownership_preexisting_regular_file_is_preserved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target-qemu-stdout.log");
        fs::write(&path, b"foreign").expect("foreign file");

        let error = prepare_target_log_file(&path, "qemu_stdout", |_, _| {})
            .expect_err("preexisting file must be refused");

        assert!(
            error
                .to_string()
                .contains("TARGET_RESOURCE_PREEXISTING_REFUSED")
        );
        assert_eq!(fs::read(&path).expect("foreign file preserved"), b"foreign");
    }

    #[test]
    fn target_ownership_nonregular_path_is_preserved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target-qemu-stdout.log");
        fs::create_dir(&path).expect("foreign directory");

        let error = prepare_target_log_file(&path, "qemu_stdout", |_, _| {})
            .expect_err("nonregular path must be refused");

        assert!(error.to_string().contains("non_regular"));
        assert!(path.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn target_ownership_symlink_is_refused_without_touching_target() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let foreign = dir.path().join("foreign.log");
        let path = dir.path().join("target-qemu-stdout.log");
        fs::write(&foreign, b"foreign").expect("foreign file");
        symlink(&foreign, &path).expect("symlink");

        let error = prepare_target_log_file(&path, "qemu_stdout", |_, _| {})
            .expect_err("symlink must be refused");

        assert!(error.to_string().contains("symlink"));
        assert_eq!(
            fs::read(&foreign).expect("foreign target preserved"),
            b"foreign"
        );
        assert!(
            fs::symlink_metadata(&path)
                .expect("symlink remains")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn target_ownership_exact_cleanup_refuses_replacement_inode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target-qemu-stdout.log");
        let (file, receipt) =
            prepare_target_log_file(&path, "qemu_stdout", |_, _| {}).expect("exclusive log create");
        let identity = receipt.get("identity").expect("identity").clone();
        fs::remove_file(&path).expect("remove original");
        fs::write(&path, b"replacement").expect("replacement file");
        // While it was open, its inode number could not be used again.
        drop(file);

        assert!(!remove_target_owned_file_exact(&path, &identity).expect("refuse replacement"));
        assert_eq!(
            fs::read(&path).expect("replacement preserved"),
            b"replacement"
        );
    }

    #[cfg(unix)]
    #[test]
    fn target_ownership_rejects_symlink_parent_component() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let real_parent = dir.path().join("real-parent");
        let symlink_parent = dir.path().join("symlink-parent");
        fs::create_dir(&real_parent).expect("real parent");
        symlink(&real_parent, &symlink_parent).expect("parent symlink");
        let path = symlink_parent.join("target-qemu-stdout.log");

        let error = prepare_target_log_file(&path, "qemu_stdout", |_, _| {})
            .expect_err("symlink parent must be refused");

        assert!(
            error
                .to_string()
                .contains("TARGET_PARENT_COMPONENT_REJECTED")
        );
        assert!(!real_parent.join("target-qemu-stdout.log").exists());
    }

    #[test]
    fn target_ownership_parent_replacement_refuses_foreign_cleanup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path().join("owned-parent");
        let displaced_parent = dir.path().join("displaced-parent");
        fs::create_dir(&parent).expect("owned parent");
        let path = parent.join("target-qemu-stdout.log");
        let (file, receipt) =
            prepare_target_log_file(&path, "qemu_stdout", |_, _| {}).expect("owned log");
        let identity = receipt.get("identity").expect("identity").clone();
        drop(file);

        fs::rename(&parent, &displaced_parent).expect("displace owned parent");
        fs::create_dir(&parent).expect("replacement parent");
        fs::write(&path, b"foreign replacement").expect("foreign replacement");

        assert!(
            !remove_target_owned_file_exact(&path, &identity)
                .expect("parent identity mismatch must refuse cleanup")
        );
        assert_eq!(
            fs::read(&path).expect("foreign replacement preserved"),
            b"foreign replacement"
        );
        assert!(displaced_parent.join("target-qemu-stdout.log").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn target_ownership_quarantine_preserves_same_basename_replacement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target-qemu-stdout.log");
        let (file, receipt) =
            prepare_target_log_file(&path, "qemu_stdout", |_, _| {}).expect("owned log");
        let identity = receipt.get("identity").expect("identity").clone();
        drop(file);

        let removed = remove_target_owned_file_exact_unix(&path, &identity, || {
            fs::remove_file(&path).expect("concurrently remove owned name");
            fs::write(&path, b"foreign replacement").expect("concurrent replacement");
        })
        .expect("quarantine cleanup result");

        assert!(!removed, "foreign replacement must never count as removed");
        assert_eq!(
            fs::read(&path).expect("foreign replacement preserved"),
            b"foreign replacement"
        );
        assert!(
            fs::read_dir(dir.path())
                .expect("read quarantine directory")
                .all(|entry| !entry
                    .expect("directory entry")
                    .file_name()
                    .to_string_lossy()
                    .contains(".kagiroi-delete-")),
            "foreign entry should be restored when the original name is free"
        );
    }

    #[test]
    fn target_ownership_missing_file_requires_original_parent_identity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path().join("hotload");
        let displaced_parent = dir.path().join("hotload-displaced");
        fs::create_dir(&parent).expect("owned parent");
        let path = parent.join("host-mappable-ram.mem");
        let (file, identity) =
            create_target_owned_file_exclusive(&path, "host_mappable_ram").expect("owned RAM");
        drop(file);
        fs::remove_file(&path).expect("resource already removed");
        assert!(
            remove_target_owned_file_exact(&path, &identity).expect("same parent missing cleanup"),
            "missing file is accepted only while its exact parent remains"
        );

        fs::rename(&parent, &displaced_parent).expect("displace owned parent");
        fs::create_dir(&parent).expect("replacement parent");
        assert!(
            !remove_target_owned_file_exact(&path, &identity)
                .expect("replacement parent must fail closed"),
            "a missing basename under a replacement parent is not ownership proof"
        );
    }

    #[cfg(unix)]
    #[test]
    fn target_vmstate_fd_path_does_not_follow_replaced_parent_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path().join("target");
        let displaced_parent = dir.path().join("target-displaced");
        fs::create_dir(&parent).expect("target parent");
        let path = parent.join("target-vmstate.qcow2");
        let (file, _) =
            create_target_owned_file_exclusive(&path, "vmstate_snapshot").expect("vmstate");
        let fd_path = PathBuf::from(format!("/dev/fd/{}", file.as_raw_fd()));

        fs::rename(&parent, &displaced_parent).expect("displace target parent");
        fs::create_dir(&parent).expect("replacement target parent");
        fs::write(&path, b"foreign").expect("foreign replacement path");
        fs::write(&fd_path, b"owned-via-fd").expect("write through exact open fd");

        assert_eq!(
            fs::read(displaced_parent.join("target-vmstate.qcow2"))
                .expect("owned inode through displaced parent"),
            b"owned-via-fd"
        );
        assert_eq!(
            fs::read(&path).expect("foreign pathname preserved"),
            b"foreign"
        );
    }

    #[test]
    fn target_process_start_identity_is_stable_and_pid_bound() {
        let pid = std::process::id();
        let identity = process_start_identity(pid).expect("current process identity");

        assert!(process_start_identity_matches(pid, &identity));
        assert!(!process_start_identity_matches(
            pid,
            "unix_ps_lstart:foreign"
        ));
    }
}
