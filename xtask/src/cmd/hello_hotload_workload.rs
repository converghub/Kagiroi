//! The hello service candidate that the live change check applies, and the
//! inputs of its probe. Preparation is never live acceptance.
use anyhow::{Context, Result, ensure};
use object::{Object, ObjectSection, ObjectSymbol};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) struct PreparedCandidate {
    guards: Vec<CompileInputGuard>,
}

/// Hold each actual compile input open across the full build. A content digest
/// alone cannot detect a change followed by restoration while rustc was reading.
struct CompileInputGuard {
    path: std::path::PathBuf,
    file: std::fs::File,
    metadata: std::fs::Metadata,
    digest: [u8; 32],
}
#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (
        a.dev(),
        a.ino(),
        a.len(),
        a.uid(),
        a.mode(),
        a.nlink(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
    ) == (
        b.dev(),
        b.ino(),
        b.len(),
        b.uid(),
        b.mode(),
        b.nlink(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
    )
}
#[cfg(not(unix))]
fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    false
}

impl CompileInputGuard {
    fn new(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        let bytes = read_regular(path, 1024 * 1024)?;
        let guard = Self {
            path: path.into(),
            file,
            metadata,
            digest: Sha256::digest(bytes).into(),
        };
        guard.revalidate()?;
        Ok(guard)
    }
    fn revalidate(&self) -> Result<()> {
        ensure!(
            same_file(&self.metadata, &self.file.metadata()?)
                && same_file(&self.metadata, &std::fs::symlink_metadata(&self.path)?),
            "HELLO_HOTLOAD_COMPILE_INPUT_IDENTITY_CHANGED"
        );
        let bytes = read_regular(&self.path, 1024 * 1024)?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(bytes)) == self.digest
                && same_file(&self.metadata, &self.file.metadata()?)
                && same_file(&self.metadata, &std::fs::symlink_metadata(&self.path)?),
            "HELLO_HOTLOAD_COMPILE_INPUT_CHANGED"
        );
        Ok(())
    }
}

pub(crate) async fn prepare_candidate() -> Result<PreparedCandidate> {
    use crate::cmd::dev_hotload::{
        DevHotloadService, build_dev_hotload_capsule_with_service_builder_async,
    };
    let arch = crate::env::arch::TargetArch::Aarch64;
    let config = build_dev_hotload_capsule_with_service_builder_async(
        arch,
        false,
        DevHotloadService::HelloWorld,
        |_program, arch, _release| crate::cmd::build::build_hello_hotload_candidate_async(arch),
    )
    .await?;
    let capsule = read_regular(
        &config.capsule_path,
        libos_common::hello_hotload::CAPSULE_MAX_BYTES,
    )?;
    let parsed = abi::dev_hotload::parse_dev_hotload_capsule(
        &capsule,
        abi::dev_hotload::DEV_HOTLOAD_ARCH_AARCH64,
        abi::dev_hotload::DEV_HOTLOAD_SERVICE_HELLO_WORLD,
        None,
    )
    .map_err(|e| anyhow::anyhow!("HELLO_HOTLOAD_BUILT_CAPSULE_INVALID: {e:?}"))?;
    let reference =
        crate::cmd::kex::kex_dir_for_build(arch, false).join("hello_world.hello_hotload.elf");
    std::fs::create_dir_all(
        reference
            .parent()
            .context("HELLO_HOTLOAD_REFERENCE_PARENT_MISSING")?,
    )?;
    // This is a generated compile input, replaced before any guest build starts.
    // The prior capsule remains in the previous run's immutable evidence root.
    crate::util::fs_utils::write_if_changed(&reference, parsed.elf)?;
    let guards = [&config.capsule_path, &config.manifest_path, &reference]
        .into_iter()
        .map(|path| CompileInputGuard::new(path))
        .collect::<Result<Vec<_>>>()?;
    Ok(PreparedCandidate { guards })
}

impl PreparedCandidate {
    /// Re-check every held compile input (capsule, manifest, reference ELF).
    pub(crate) fn revalidate(&self) -> Result<()> {
        for guard in &self.guards {
            guard.revalidate()?;
        }
        Ok(())
    }

    /// Digest-bound record of the prepared candidate for a persistent target.
    /// It carries no acceptance authority.
    pub(crate) fn input_record(&self) -> Result<serde_json::Value> {
        self.revalidate()?;
        let entry = |guard: &CompileInputGuard| {
            serde_json::json!({
                "path": guard.path.display().to_string(),
                "sha256": format!("sha256:{}", hex::encode(guard.digest)),
            })
        };
        let [capsule, manifest, reference] = self.guards.as_slice() else {
            anyhow::bail!("HELLO_HOTLOAD_CANDIDATE_INPUTS_INCOMPLETE");
        };
        Ok(serde_json::json!({
            "capsule": entry(capsule),
            "manifest": entry(manifest),
            "candidate_reference_elf": entry(reference),
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }
}

pub(crate) fn validate_profile(arch: crate::env::arch::TargetArch, release: bool) -> Result<()> {
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
            && arch == crate::env::arch::TargetArch::Aarch64
            && !release,
        "HELLO_HOTLOAD_FIXED_PLATFORM_REQUIRED"
    );
    for (key, value) in [
        ("KAGIROI_FAST_BUILD", "1"),
        ("KAGIROI_QEMU_ACCEL", "hvf"),
        ("DISPLAYOS_FEATURES", "hello-hotload"),
        ("ORCHESTRATOROS_FEATURES", "embed-display-kex,hello-hotload"),
        (
            "KAGIROI_KERNEL_FEATURES",
            "aarch64-run-orchestrator,aarch64-use-virtual-timer",
        ),
        (
            "KAGIROI_FEATURES",
            "aarch64-run-orchestrator,aarch64-use-virtual-timer",
        ),
        ("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1"),
        ("KAGIROI_AARCH64_RUN_DISPLAYOS", "1"),
        ("KAGIROI_AARCH64_USE_VIRTUAL_TIMER", "1"),
    ] {
        ensure!(
            std::env::var(key).ok().as_deref() == Some(value),
            "HELLO_HOTLOAD_FIXED_PROFILE_MISMATCH: {key}"
        );
    }
    ensure!(
        std::env::var("HELLO_WORLD_FEATURES")
            .unwrap_or_default()
            .is_empty(),
        "HELLO_HOTLOAD_BASELINE_MUST_NOT_BE_CANDIDATE"
    );
    Ok(())
}

fn read_regular(path: &Path, max: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options.open(path)?;
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.len() > 0 && before.len() <= max as u64,
        "HELLO_HOTLOAD_INPUT_FILE_SHAPE_INVALID"
    );
    #[cfg(unix)]
    ensure!(
        before.nlink() == 1
            && before.uid() == unsafe { libc::geteuid() }
            && before.mode() & 0o022 == 0,
        "HELLO_HOTLOAD_INPUT_FILE_OWNER_INVALID"
    );
    let mut bytes = Vec::new();
    file.by_ref().take(max as u64 + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    ensure!(
        bytes.len() as u64 == before.len() && after.len() == before.len(),
        "HELLO_HOTLOAD_INPUT_FILE_CHANGED"
    );
    #[cfg(unix)]
    ensure!(
        (
            before.dev(),
            before.ino(),
            before.mtime(),
            before.mtime_nsec(),
            before.ctime(),
            before.ctime_nsec(),
            before.mode(),
            before.nlink()
        ) == (
            after.dev(),
            after.ino(),
            after.mtime(),
            after.mtime_nsec(),
            after.ctime(),
            after.ctime_nsec(),
            after.mode(),
            after.nlink()
        ),
        "HELLO_HOTLOAD_INPUT_FILE_IDENTITY_CHANGED"
    );
    Ok(bytes)
}

pub(crate) fn validate_environment() -> Result<()> {
    // Only this explicit workload has these three feature inputs. All shared
    // secret/auth/policy checks remain the original capture validator.
    let mut common = Vec::new();
    for (key, value) in std::env::vars_os() {
        let expected = match key.to_str() {
            Some("DISPLAYOS_FEATURES") => Some("hello-hotload"),
            Some("ORCHESTRATOROS_FEATURES") => Some("embed-display-kex,hello-hotload"),
            Some("HELLO_WORLD_FEATURES") => Some(""),
            _ => None,
        };
        if let Some(expected) = expected {
            ensure!(
                value == std::ffi::OsStr::new(expected),
                "HELLO_HOTLOAD_FIXED_FEATURE_INPUT_MISMATCH"
            );
        } else {
            common.push((key, value));
        }
    }
    crate::cmd::run::validate_initial_export_capture_environment(common)
}

// The live updater needs the full DWARF in DisplayOS. Charge only the ELF
// tables, symbol names and mailbox bytes to the parser's read budget.
fn mailbox_address(file: &std::fs::File) -> Result<u64> {
    use crate::util::bounded_elf::BoundedElfRead;
    use object::read::{ReadCache, ReadRef};

    let cache = ReadCache::new(file.try_clone()?);
    let remaining = std::cell::Cell::new(128 * 1024 * 1024);
    let reader = BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    };
    let elf = object::File::parse(reader)?;
    ensure!(
        elf.format() == object::BinaryFormat::Elf
            && elf.architecture() == object::Architecture::Aarch64
            && elf.is_little_endian(),
        "HELLO_HOTLOAD_DISPLAY_ELF_INVALID"
    );
    let mut mailbox = None;
    for symbol in elf.symbols() {
        if symbol.name_bytes()? == b"KAGIROI_HELLO_HOTLOAD_MAILBOX_V1" {
            ensure!(
                mailbox.is_none() && symbol.is_definition() && symbol.size() == 8,
                "HELLO_HOTLOAD_INDEPENDENT_MAILBOX_SYMBOL_INVALID"
            );
            mailbox = Some(symbol);
        }
    }
    let symbol = mailbox.context("HELLO_HOTLOAD_INDEPENDENT_MAILBOX_SYMBOL_MISSING")?;
    let section = elf.section_by_index(
        symbol
            .section_index()
            .context("HELLO_HOTLOAD_MAILBOX_CONFIG_SECTION_MISSING")?,
    )?;
    let (start, size) = section
        .file_range()
        .context("HELLO_HOTLOAD_MAILBOX_CONFIG_SECTION_MISSING")?;
    let offset = symbol
        .address()
        .checked_sub(section.address())
        .filter(|delta| delta.checked_add(8).is_some_and(|end| end <= size))
        .and_then(|delta| start.checked_add(delta))
        .context("HELLO_HOTLOAD_MAILBOX_CONFIG_BYTES_MISSING")?;
    let file_len = file.metadata()?.len();
    ensure!(
        start.checked_add(size).is_some_and(|end| end <= file_len),
        "HELLO_HOTLOAD_MAILBOX_CONFIG_SECTION_INVALID"
    );
    let bytes = reader
        .read_bytes_at(offset, 8)
        .map_err(|()| anyhow::anyhow!("HELLO_HOTLOAD_MAILBOX_CONFIG_BYTES_MISSING"))?;
    Ok(u64::from_le_bytes(bytes.try_into()?))
}

pub(crate) fn native_inputs(
    capsule_path: &Path,
    source: &str,
    owner: &str,
) -> Result<kagiroi_artifact_stream_host::hello_hotload::Inputs> {
    Ok(native_inputs_with_display(capsule_path, source, owner)?.0)
}

pub(crate) fn native_inputs_with_display(
    capsule_path: &Path,
    source: &str,
    owner: &str,
) -> Result<(
    kagiroi_artifact_stream_host::hello_hotload::Inputs,
    [u8; 32],
)> {
    use libos_common::hello_hotload as wire;
    let root = crate::env::env_utils::workspace_root();
    let capsule_path = std::fs::canonicalize(capsule_path)?;
    ensure!(
        capsule_path.starts_with(root.join("out")),
        "HELLO_HOTLOAD_INPUT_OUTSIDE_WORKSPACE_OUTPUT"
    );
    let capsule = read_regular(&capsule_path, wire::CAPSULE_MAX_BYTES)?;
    let manifest = read_regular(
        &capsule_path.with_file_name("services.manifest.json"),
        wire::MANIFEST_MAX_BYTES,
    )?;
    let arch = crate::env::arch::TargetArch::Aarch64;
    let baseline = read_regular(
        &crate::cmd::kex::kex_dir_for_build(arch, false).join("hello_world.kex"),
        16 * 1024 * 1024,
    )?;
    let baseline_image = crate::cmd::kex::verified_build_image_digest(&baseline, arch)?.0;
    let candidate = abi::dev_hotload::parse_dev_hotload_capsule(
        &capsule,
        abi::dev_hotload::DEV_HOTLOAD_ARCH_AARCH64,
        abi::dev_hotload::DEV_HOTLOAD_SERVICE_HELLO_WORLD,
        None,
    )
    .map_err(|error| anyhow::anyhow!("HELLO_HOTLOAD_CAPSULE_INVALID: {error:?}"))?;
    let candidate_image: [u8; 32] = Sha256::digest(candidate.elf).into();
    let reference = read_regular(
        &crate::cmd::kex::kex_dir_for_build(arch, false).join("hello_world.hello_hotload.elf"),
        wire::CAPSULE_MAX_BYTES,
    )?;
    ensure!(
        reference == candidate.elf,
        "HELLO_HOTLOAD_COMPILED_REFERENCE_INPUT_MISMATCH"
    );
    let (mailbox_virtual_address, display_digest) = crate::util::bulk_input::inspect(
        &crate::paths::out_paths::resolve_cargo_target_dir()
            .join(arch.user_target())
            .join("dev-fast/displayos"),
        mailbox_address,
    )?;
    let digest = |text: &str| -> Result<[u8; 32]> {
        hex::decode(
            text.strip_prefix("sha256:")
                .context("HELLO_HOTLOAD_CONTEXT_DIGEST_PREFIX")?,
        )?
        .try_into()
        .map_err(|_| anyhow::anyhow!("HELLO_HOTLOAD_CONTEXT_DIGEST_SIZE"))
    };
    let request = wire::Request {
        capsule_len: capsule.len() as u64,
        manifest_len: manifest.len() as u64,
        source: digest(source)?,
        run: Sha256::digest(format!("hello-hotload-{owner}").as_bytes()).into(),
        nonce: digest(owner)?,
        capsule: Sha256::digest(&capsule).into(),
        manifest: Sha256::digest(&manifest).into(),
        candidate_image,
        baseline_image,
    };
    let inputs = kagiroi_artifact_stream_host::hello_hotload::Inputs {
        request,
        capsule,
        manifest,
        mailbox_virtual_address,
    };
    inputs.validate()?;
    Ok((inputs, display_digest))
}

#[cfg(all(test, unix))]
mod mailbox_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn compile_input_guard_rejects_replacement_and_changed_then_restored_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("candidate.elf");
        std::fs::write(&path, b"original").unwrap();
        let guard = CompileInputGuard::new(&path).unwrap();
        guard.revalidate().unwrap();
        crate::util::test_files::next_file_time();
        std::fs::write(&path, b"modified").unwrap();
        std::fs::write(&path, b"original").unwrap();
        assert!(guard.revalidate().is_err());
        let guard = CompileInputGuard::new(&path).unwrap();
        let replacement = dir.path().join("replacement");
        std::fs::write(&replacement, b"original").unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        assert!(guard.revalidate().is_err());
    }
}
