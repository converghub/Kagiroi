//! Cargo producer custody for the fixed storage image. Only the synchronous
//! image build enters this scope. Ordinary Cargo invocations are unchanged.
use super::*;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::process::{ExitStatus, Stdio};

pub(super) const DISPLAY_CHILDREN: &[&str] = &[
    "hello_world",
    "proc_ipc_demo",
    "win_hello",
    "wayland_probe_xdg_toplevel",
    "endpoint_mmio_probe",
    "virtio_gpu_probe",
];

pub(crate) const ORCHESTRATOR_CHILDREN: &[&str] = &[
    "displayos",
    "proc_ipc_demo",
    "storageos",
    "networkos",
    "diagnosticsos",
    "hello_world",
    "virtio_gpu_probe",
    "endpoint_mmio_probe",
];

pub(super) const PROGRAMS: &[(&str, &[&str])] = &[
    ("diagnosticsos", &["default"]),
    ("displayos", &["default", "task-permit-runner"]),
    ("endpoint_mmio_probe", &[]),
    ("hello_world", &[]),
    (
        "kagiroi_kernel",
        &[
            "aarch64-run-orchestrator",
            "aarch64-use-virtual-timer",
            "default",
            "include-displayos",
            "include-linux-compat",
            "kernel-build",
        ],
    ),
    ("linux_compat_guest", &["default", "linux-compat-guest"]),
    ("networkos", &["default"]),
    (
        "orchestratoros",
        &["default", "embed-display-kex", "standalone"],
    ),
    ("proc_ipc_demo", &[]),
    ("storageos", &["default"]),
    ("virtio_gpu_probe", &[]),
    ("wayland_probe_xdg_toplevel", &["default"]),
    ("win_hello", &[]),
];

fn package(bin: &str) -> &str {
    if bin == "linux_compat_guest" {
        GUEST_LINUX_COMPAT_PACKAGE
    } else {
        bin
    }
}

fn profile_dir() -> PathBuf {
    out_paths::resolve_cargo_target_dir()
        .join(TargetArch::Aarch64.user_target())
        .join("dev-fast")
}

pub(crate) struct CapturedUnits {
    pub(crate) source_generation: String,
    pub(crate) origin: String,
    key: String,
    prior: BTreeMap<String, String>,
    messages: BTreeMap<String, Value>,
}

thread_local! {
    static CAPTURE: RefCell<Option<CapturedUnits>> = const { RefCell::new(None) };
}

pub(super) fn capturing() -> bool {
    CAPTURE.with(|state| state.borrow().is_some())
}

fn cache_key(source_generation: &str, flight: &BuildBrokerFlightIdentityV1) -> Result<String> {
    let directory = profile_dir();
    let scope = [
        source_generation,
        &flight.source_generation,
        &flight.semantic_env_digest,
        directory
            .to_str()
            .context("non-UTF-8 storage target path")?,
    ]
    .join("\n");
    Ok(format!(
        "storage-guest-units:{}",
        sha256_prefixed(scope.as_bytes())
    ))
}

pub(crate) fn capture(
    source_generation: &str,
    build: impl FnOnce() -> Result<()>,
) -> Result<CapturedUnits> {
    validate_prefixed_sha256("development source generation", source_generation)?;
    let flight = BuildBrokerFlightIdentityV1::from_env()?;
    let key = cache_key(source_generation, &flight)?;
    let mut cache = BuildCache::load(&build_cache_path())?;
    let cold_origin = sha256_prefixed(
        format!(
            "{}:{}",
            flight.action_id, flight.request_started_monotonic_ms
        )
        .as_bytes(),
    );
    let prior = cache
        .entry(&key)
        .filter(|entry| validate_prefixed_sha256("storage origin", &entry.fingerprint).is_ok());
    let origin = prior.map_or(cold_origin, |entry| entry.fingerprint.clone());
    let prior = prior
        .and_then(|entry| entry.output_fingerprints.as_ref())
        .into_iter()
        .flatten()
        .map(|file| (file.path.clone(), file.fingerprint.clone()))
        .collect();
    // A failed/partial attempt must cause a fresh producer on the next run.
    cache.update(key.clone(), "in_progress".into(), vec![], vec![]);
    save_cache(&cache)?;
    ensure!(!capturing(), "GUEST_IMAGE_NESTED_PRODUCER");
    CAPTURE.with(|slot| {
        slot.replace(Some(CapturedUnits {
            source_generation: source_generation.to_owned(),
            origin,
            key,
            prior,
            messages: BTreeMap::new(),
        }))
    });
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.with(|slot| slot.replace(None));
        }
    }
    let _restore = Restore;
    build()?;
    CAPTURE
        .with(|slot| slot.take())
        .context("GUEST_IMAGE_PRODUCER_CAPTURE_MISSING")
}

fn save_cache(cache: &BuildCache) -> Result<()> {
    let destination = build_cache_path();
    let parent = destination.parent().context("build cache path invalid")?;
    fs::create_dir_all(parent)?;
    let temporary = tempfile::NamedTempFile::new_in(parent)?;
    cache.save(temporary.path())?;
    temporary.as_file().sync_all()?;
    temporary.persist(&destination)?;
    Ok(())
}

pub(super) fn cargo_status(command: &mut Command, bin: &str) -> Result<ExitStatus> {
    let origin = CAPTURE.with(|slot| slot.borrow().as_ref().map(|batch| batch.origin.clone()));
    let Some(origin) = origin.filter(|_| PROGRAMS.iter().any(|(name, _)| *name == bin)) else {
        return Ok(command.status()?);
    };
    let mut args = command.get_args();
    ensure!(
        args.next() == Some(OsStr::new("build")),
        "GUEST_IMAGE_CARGO_COMMAND_INVALID"
    );
    let args: Vec<_> = args.collect();
    let mut cargo = Command::new(command.get_program());
    if let Some(dir) = command.get_current_dir() {
        cargo.current_dir(dir);
    }
    for (name, value) in command.get_envs() {
        if let Some(value) = value {
            cargo.env(name, value);
        } else {
            cargo.env_remove(name);
        }
    }
    cargo.arg("rustc").args(&args);
    if !args.contains(&OsStr::new("--bin")) {
        cargo.args(["--bin", bin]);
    }
    // Only the selected binary is recompiled for a new origin. Its complete
    // dependency graph continues to use Cargo's normal cache.
    cargo
        .arg("--message-format=json-render-diagnostics")
        .args(["--", "--cfg"])
        .arg(format!("kagiroi_storage_producer=\"{}\"", &origin[7..]));
    // The ELF can be byte-identical across Cargo units. rustc records each
    // explicit output as a target in that unit's own dep-info, including on
    // filesystems where Cargo copies the executable into the profile root.
    let output = origin_metadata(&profile_dir(), bin, &origin)?;
    cargo.arg(format!("--emit=metadata={}", output.display()));
    let result = cargo.stderr(Stdio::inherit()).output()?;
    if !result.status.success() {
        return Ok(result.status);
    }
    let mut selected = None;
    for line in result
        .stdout
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && message["target"]["kind"] == json!(["bin"])
            && message["target"]["name"] == bin
        {
            ensure!(
                selected.replace(message).is_none(),
                "GUEST_IMAGE_CARGO_BIN_AMBIGUOUS: {bin}"
            );
        }
    }
    let mut message = selected.with_context(|| format!("GUEST_IMAGE_CARGO_BIN_MISSING: {bin}"))?;
    let path = profile_dir().join(bin);
    ensure!(
        message["executable"].as_str().map(Path::new) == Some(path.as_path()),
        "GUEST_IMAGE_CARGO_EXECUTABLE_MISMATCH: {bin}"
    );
    let elf_sha = sha256_file_hex(&path)?;
    message["producer_outputs"] = compiler_outputs(
        bin,
        &elf_sha,
        &binary_unit(&profile_dir(), bin, &elf_sha, Some(&output))?,
    )?;
    CAPTURE.with(|slot| -> Result<()> {
        let mut slot = slot.borrow_mut();
        let batch = slot
            .as_mut()
            .context("GUEST_IMAGE_PRODUCER_CAPTURE_MISSING")?;
        ensure!(
            batch.messages.insert(bin.to_owned(), message).is_none(),
            "GUEST_IMAGE_DUPLICATE_BUILD: {bin}"
        );
        Ok(())
    })?;
    Ok(result.status)
}

fn bounded(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("inspect compiler evidence {}", path.display()))?;
    ensure!(
        meta.is_file() && (1..=16 * 1024 * 1024).contains(&meta.len()),
        "GUEST_IMAGE_UNIT_FILE_INVALID: {}",
        path.display()
    );
    let bytes =
        fs::read(path).with_context(|| format!("read compiler evidence {}", path.display()))?;
    ensure!(
        bytes.len() as u64 == meta.len(),
        "GUEST_IMAGE_UNIT_FILE_CHANGED"
    );
    Ok(bytes)
}

fn make_paths(text: &str, root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut output = BTreeSet::new();
    let mut word = String::new();
    let mut escape = false;
    for ch in text.chars().chain(std::iter::once(' ')) {
        if escape {
            word.push(ch);
            escape = false;
        } else if ch == '\\' {
            escape = true;
        } else if ch == ' ' {
            if !word.is_empty() {
                let path = root.join(&word);
                output.insert(
                    fs::canonicalize(&path)
                        .with_context(|| format!("resolve Cargo input {}", path.display()))?,
                );
                word.clear();
            }
        } else {
            word.push(ch);
        }
    }
    ensure!(
        !escape && word.is_empty() && !output.is_empty(),
        "GUEST_IMAGE_DEP_INFO_EMPTY_OR_TRUNCATED"
    );
    Ok(output)
}

fn rule<'a>(text: &'a str, output: &Path) -> Result<&'a str> {
    let path = output
        .to_str()
        .context("GUEST_IMAGE_TARGET_PATH_UTF8")?
        .replace(' ', "\\ ");
    text.strip_prefix(&path)
        .and_then(|rest| rest.strip_prefix(": "))
        .context("GUEST_IMAGE_DEP_INFO_BINARY_REQUIRED")
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct Unit {
    file: PathBuf,
    fingerprint_dir: String,
    target_base: PathBuf,
}

impl Unit {
    fn info(&self) -> Result<Value> {
        Ok(serde_json::from_slice(&bounded(
            &self.file.with_extension("json"),
        )?)?)
    }
    fn name(&self) -> Result<&str> {
        self.file
            .file_name()
            .and_then(OsStr::to_str)
            .context("GUEST_IMAGE_UNIT_NAME_INVALID")
    }
    fn package(&self) -> Result<&str> {
        Ok(self
            .fingerprint_dir
            .rsplit_once('-')
            .context("GUEST_IMAGE_UNIT_PACKAGE_INVALID")?
            .0)
    }
    fn deps(&self, bin: &str) -> Result<PathBuf> {
        let suffix = self
            .fingerprint_dir
            .rsplit_once('-')
            .context("GUEST_IMAGE_UNIT_HASH_MISSING")?
            .1;
        let mut deps = self.target_base.join("deps");
        if self.package()? == "linux_libos" && self.name()? == "bin-linux_libos" {
            // Cargo builds IOOS's artifact dependency in an isolated unit
            // directory. Its source inputs are still checked by both dep-info
            // formats using that unit's own fingerprint.
            deps = deps
                .join("artifact")
                .join(&self.fingerprint_dir)
                .join("bin");
        }
        Ok(deps.join(format!("{}-{suffix}", bin.replace('-', "_"))))
    }
}

fn origin_metadata(base: &Path, bin: &str, origin: &str) -> Result<PathBuf> {
    validate_prefixed_sha256("storage compiler origin", origin)?;
    Ok(base
        .join("deps")
        .join(format!("storage-{bin}-{}.rmeta", &origin[7..])))
}

fn binary_unit(
    base: &Path,
    bin: &str,
    expected_hash: &str,
    origin_output: Option<&Path>,
) -> Result<Unit> {
    let len = fs::metadata(base.join(bin))?.len();
    let mut matched = None;
    let prefix = format!("{}-", package(bin));
    for directory in fs::read_dir(base.join(".fingerprint"))? {
        let directory = directory?;
        let name = directory.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with(&prefix)) else {
            continue;
        };
        let suffix = &name[prefix.len()..];
        if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file = directory.path().join(format!("bin-{bin}"));
        if !file.is_file() {
            continue;
        }
        let unit = Unit {
            file,
            fingerprint_dir: name.to_owned(),
            target_base: base.to_path_buf(),
        };
        let exe = unit.deps(bin)?;
        if fs::symlink_metadata(&exe).is_ok_and(|m| m.is_file() && m.len() == len)
            && sha256_file_hex(&exe)? == expected_hash
        {
            if let Some(output) = origin_output {
                let dep = bounded(&exe.with_extension("d"))?;
                if !std::str::from_utf8(&dep)?
                    .lines()
                    .any(|line| rule(line, output).is_ok())
                {
                    continue;
                }
            }
            ensure!(
                matched.replace(unit).is_none(),
                "GUEST_IMAGE_BIN_UNIT_AMBIGUOUS: {bin}"
            );
        }
    }
    matched.with_context(|| format!("GUEST_IMAGE_BIN_UNIT_MISSING: {bin}"))
}

/// Capture bytes immediately after the actual successful compiler invocation,
/// before later services, embeds or the outer assembly can replace any paths.
fn compiler_outputs(bin: &str, elf_sha: &str, unit: &Unit) -> Result<Value> {
    let exe = profile_dir().join(bin);
    Ok(json!({
        "elf_sha256":elf_sha, "unit_fingerprint":unit.fingerprint_dir,
        "fingerprint_sha256":sha256_file_hex(&unit.file.with_extension("json"))?,
        "dep_info_sha256":sha256_file_hex(&unit.deps(bin)?.with_extension("d"))?,
        "cargo_encoded_dep_info_sha256":sha256_file_hex(&unit.file.with_file_name(format!("dep-{}",unit.name()?)))?,
        "aggregate_dep_info_sha256":sha256_prefixed(&bounded(&exe.with_extension("d"))?),
    }))
}

pub(super) fn kernel_embed_root(kernel_sha: &str, origin: &str) -> Result<PathBuf> {
    let bin = "kagiroi_kernel";
    let base = profile_dir();
    let unit = binary_unit(
        &base,
        bin,
        kernel_sha,
        Some(&origin_metadata(&base, bin, origin)?),
    )?;
    let dep = unit.deps(bin)?.with_extension("d");
    let bytes = bounded(&dep)?;
    embed_root_from_rule(&bytes, &dep)
}

pub(super) fn embed_root_from_rule(bytes: &[u8], target: &Path) -> Result<PathBuf> {
    let rule_text = std::str::from_utf8(bytes)?
        .lines()
        .next()
        .context("GUEST_IMAGE_DEP_INFO_EMPTY")?;
    let files = make_paths(rule(rule_text, target)?, &workspace_root())?;
    let mut paths = files
        .iter()
        .filter(|path| path.file_name() == Some(OsStr::new("orchestratoros.elf")));
    let parent = paths
        .next()
        .and_then(|p| p.parent())
        .context("GUEST_IMAGE_KERNEL_EMBED_INPUT_MISSING")?;
    ensure!(
        paths.next().is_none()
            && parent.starts_with(fs::canonicalize(profile_dir().join("build"))?)
            && parent.ends_with("out/embed"),
        "GUEST_IMAGE_KERNEL_EMBED_ROOT"
    );
    Ok(parent.to_path_buf())
}

struct UnitIndex {
    by_hash: BTreeMap<String, Vec<Unit>>,
    packages: BTreeMap<String, Value>,
}

struct UnitDependencies {
    packages: BTreeSet<String>,
    files: BTreeSet<PathBuf>,
    closure_sha256: String,
    display_embed_output: Option<PathBuf>,
    wayland_probe_output: Option<PathBuf>,
    linux_libos_embed: Option<PathBuf>,
}

impl UnitIndex {
    fn read() -> Result<Self> {
        let metadata = Command::new("cargo")
            .args([
                "metadata",
                "--format-version",
                "1",
                "--locked",
                "--offline",
                "--no-deps",
            ])
            .current_dir(workspace_root())
            .output()
            .context("read workspace Cargo metadata for the storage image")?;
        ensure!(metadata.status.success(), "GUEST_IMAGE_METADATA_FAILED");
        let metadata: Value = serde_json::from_slice(&metadata.stdout)?;
        let mut packages = BTreeMap::new();
        for pkg in metadata["packages"]
            .as_array()
            .context("GUEST_IMAGE_PACKAGES_MISSING")?
        {
            let name = pkg["name"]
                .as_str()
                .context("GUEST_IMAGE_PACKAGE_NAME_MISSING")?;
            ensure!(
                packages.insert(name.to_owned(), pkg.clone()).is_none(),
                "GUEST_IMAGE_PACKAGE_AMBIGUOUS"
            );
        }
        let mut by_hash = BTreeMap::<String, Vec<Unit>>::new();
        for base in [
            profile_dir(),
            out_paths::resolve_cargo_target_dir().join("dev-fast"),
        ] {
            let fingerprints = base.join(".fingerprint");
            for directory in fs::read_dir(&fingerprints).with_context(|| {
                format!("enumerate compiler fingerprints {}", fingerprints.display())
            })? {
                let directory = directory?;
                if !directory.file_type()?.is_dir() {
                    continue;
                }
                let name = directory
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("GUEST_IMAGE_UNIT_NAME_INVALID"))?;
                for entry in fs::read_dir(directory.path())? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.extension() != Some(OsStr::new("json")) {
                        continue;
                    }
                    let file = path.with_extension("");
                    if !file.is_file() {
                        continue;
                    }
                    let hash = String::from_utf8(bounded(&file)?)?;
                    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                        continue;
                    }
                    by_hash.entry(hash).or_default().push(Unit {
                        file,
                        fingerprint_dir: name.clone(),
                        target_base: base.clone(),
                    });
                }
            }
        }
        Ok(Self { by_hash, packages })
    }
    fn dependency(&self, consumer: &Unit, hash: &str) -> Result<&Unit> {
        const BUILD_OUTPUT: &str = "run-build-script-build-script-build";
        let units = self
            .by_hash
            .get(hash)
            .map(Vec::as_slice)
            .unwrap_or_default();
        // Cargo runs a package's build script per compilation target. A registry
        // package can have identical run fingerprints in the host and guest
        // directory even though its two OUT_DIRs belong to different consumers.
        match units {
            [unit]
                if unit.name()? != BUILD_OUTPUT
                    || unit.package()? != consumer.package()?
                    || unit.target_base == consumer.target_base =>
            {
                return Ok(unit);
            }
            [first, second]
                if first.name()? == BUILD_OUTPUT
                    && second.name()? == BUILD_OUTPUT
                    && first.package()? == consumer.package()?
                    && second.package()? == consumer.package()?
                    && first.target_base != second.target_base
                    && first.info()? == second.info()? =>
            {
                if let Some(unit) = units
                    .iter()
                    .find(|unit| unit.target_base == consumer.target_base)
                {
                    return Ok(unit);
                }
            }
            _ => {}
        }
        anyhow::bail!("GUEST_IMAGE_DEPENDENCY_UNRESOLVED: {hash}")
    }

    fn dependencies(&self, start: &Unit) -> Result<UnitDependencies> {
        let mut display_embed_output = None;
        let mut wayland_probe_output = None;
        let mut ioos_image = None;
        let mut linux_libos_artifact = None;
        let mut packages = BTreeSet::new();
        let mut files = BTreeSet::new();
        let mut units = BTreeMap::new();
        let mut pending = vec![start.clone()];
        while let Some(unit) = pending.pop() {
            if units.contains_key(&unit) {
                continue;
            }
            let info = unit.info()?;
            // Cargo binds this run-build-script unit to the linked library
            // through its fingerprint. Its output is the actual include_bytes!
            // input of orchestratoros_display_kex, rather than the source KEX.
            if unit.package()? == "orchestratoros_display_kex"
                && unit.name()? == "run-build-script-build-script-build"
                && unit.target_base == start.target_base
            {
                let staged = fs::canonicalize(&unit.target_base)?
                    .join("build")
                    .join(&unit.fingerprint_dir)
                    .join("out/displayos.kex");
                ensure!(
                    display_embed_output.replace(staged).is_none(),
                    "GUEST_IMAGE_DISPLAY_EMBED_UNIT_AMBIGUOUS"
                );
            }
            if unit.target_base == start.target_base {
                match (unit.package()?, unit.name()?) {
                    ("displayos", "run-build-script-build-script-build") => {
                        let staged = fs::canonicalize(&unit.target_base)?
                            .join("build")
                            .join(&unit.fingerprint_dir)
                            .join("out")
                            .join(kex::WAYLAND_PROBE_ELF);
                        ensure!(
                            wayland_probe_output.replace(staged).is_none(),
                            "GUEST_IMAGE_WAYLAND_PROBE_BUILD_UNIT_AMBIGUOUS"
                        );
                    }
                    ("ioos", "run-build-script-build-script-build") => {
                        let staged = fs::canonicalize(&unit.target_base)?
                            .join("build")
                            .join(&unit.fingerprint_dir)
                            .join("out/linux_libos.bin");
                        ensure!(
                            ioos_image.replace(staged).is_none(),
                            "GUEST_IMAGE_IOOS_BUILD_UNIT_AMBIGUOUS"
                        );
                    }
                    ("linux_libos", "bin-linux_libos") => {
                        ensure!(
                            linux_libos_artifact
                                .replace(unit.deps("linux_libos")?)
                                .is_none(),
                            "GUEST_IMAGE_LINUX_LIBOS_ARTIFACT_AMBIGUOUS"
                        );
                    }
                    _ => {}
                }
            }
            let mut deps = Vec::new();
            for dep in info["deps"]
                .as_array()
                .context("GUEST_IMAGE_UNIT_DEPENDENCIES_MISSING")?
            {
                let value = dep
                    .as_array()
                    .and_then(|d| d.last())
                    .and_then(Value::as_u64)
                    .context("GUEST_IMAGE_DEPENDENCY_HASH_INVALID")?;
                let hash = hex::encode(value.to_le_bytes());
                let resolved = self.dependency(&unit, &hash)?;
                pending.push(resolved.clone());
                deps.push(hash);
            }
            let mut depinfo_sha = None;
            if let Some(pkg) = self.packages.get(unit.package()?) {
                packages.insert(unit.package()?.to_owned());
                if let Some((kind, target)) = unit.name()?.split_once('-')
                    && ["lib", "bin"].contains(&kind)
                {
                    let deps = unit.deps(target)?.with_extension("d");
                    let data = bounded(&deps)?;
                    let d = std::str::from_utf8(&data)?;
                    ensure!(d.ends_with('\n'), "GUEST_IMAGE_DEP_INFO_TRUNCATED");
                    let first = d.lines().next().context("GUEST_IMAGE_DEP_INFO_EMPTY")?;
                    let inputs = make_paths(rule(first, &deps)?, &workspace_root())?;
                    let root = Path::new(
                        pkg["manifest_path"]
                            .as_str()
                            .context("GUEST_IMAGE_MANIFEST_MISSING")?,
                    )
                    .parent()
                    .unwrap();
                    let canonical = encoded_files(&unit, root)?;
                    ensure!(
                        inputs == canonical,
                        "GUEST_IMAGE_DEP_INFO_INPUT_MISMATCH: {}",
                        deps.display()
                    );
                    files.extend(inputs);
                    depinfo_sha = Some(sha256_prefixed(&data));
                }
            }
            units.insert(
                unit.clone(),
                json!([
                    unit.fingerprint_dir,
                    unit.name()?,
                    sha256_prefixed(&serde_json::to_vec(&info)?),
                    deps,
                    depinfo_sha
                ]),
            );
        }
        let identity = sha256_prefixed(&serde_json::to_vec(
            &units.into_values().collect::<Vec<_>>(),
        )?);
        let linux_libos_embed = linux_libos_artifact
            .map(|artifact| {
                let staged = ioos_image.context("GUEST_IMAGE_IOOS_BUILD_UNIT_MISSING")?;
                verified_embed_output(&staged, &artifact, "linux_libos.bin")
            })
            .transpose()?;
        Ok(UnitDependencies {
            packages,
            files,
            closure_sha256: identity,
            display_embed_output,
            wayland_probe_output,
            linux_libos_embed,
        })
    }
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = bytes
        .split_at_checked(n)
        .context("GUEST_IMAGE_CARGO_DEP_INFO_TRUNCATED")?;
    *bytes = tail;
    Ok(head)
}
fn count(bytes: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(take(bytes, 4)?.try_into()?) as usize)
}
fn field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = count(bytes)?;
    take(bytes, n)
}

// Cargo's EncodedDepInfo v1 is independent of the text .d beside the binary.
// Unknown versions and unsupported checksum modes stay closed.
fn encoded_files(unit: &Unit, package_root: &Path) -> Result<BTreeSet<PathBuf>> {
    let content = bounded(&unit.file.with_file_name(format!("dep-{}", unit.name()?)))?;
    let mut bytes = content.as_slice();
    ensure!(
        take(&mut bytes, 6)? == [1, 0, 0, 0, 255, 1],
        "GUEST_IMAGE_CARGO_DEP_INFO_VERSION"
    );
    let mut paths = BTreeSet::new();
    for _ in 0..count(&mut bytes)? {
        let kind = take(&mut bytes, 1)?[0];
        let relative = std::str::from_utf8(field(&mut bytes)?)?;
        let path = match kind {
            0 => package_root.join(relative),
            1 => out_paths::resolve_cargo_target_dir().join(relative),
            _ => anyhow::bail!("GUEST_IMAGE_CARGO_DEP_INFO_PATH_TYPE"),
        };
        ensure!(
            take(&mut bytes, 1)? == [0],
            "GUEST_IMAGE_CARGO_DEP_INFO_MODE"
        );
        paths.insert(
            fs::canonicalize(&path)
                .with_context(|| format!("resolve encoded Cargo input {}", path.display()))?,
        );
    }
    for _ in 0..count(&mut bytes)? {
        field(&mut bytes)?;
        match take(&mut bytes, 1)?[0] {
            0 => (),
            1 => {
                field(&mut bytes)?;
            }
            _ => anyhow::bail!("GUEST_IMAGE_CARGO_DEP_INFO_ENV"),
        }
    }
    ensure!(
        bytes.is_empty() && !paths.is_empty(),
        "GUEST_IMAGE_CARGO_DEP_INFO_INCOMPLETE"
    );
    Ok(paths)
}

fn verified_embed_output(output: &Path, published: &Path, name: &str) -> Result<PathBuf> {
    let canonical = output
        .canonicalize()
        .with_context(|| format!("resolve compiler embed output {}", output.display()))?;
    ensure!(
        output.file_name() == Some(OsStr::new(name))
            && canonical == output
            && output.symlink_metadata()?.is_file()
            && published.canonicalize()? == published
            && published.symlink_metadata()?.is_file()
            && output.metadata()?.len() == published.metadata()?.len()
            && sha256_file_hex(&output)? == sha256_file_hex(published)?,
        "GUEST_IMAGE_EMBED_INPUT_MISMATCH: {name}"
    );
    Ok(output.to_owned())
}

fn declared_image_inputs(
    bin: &str,
    files: &BTreeSet<PathBuf>,
    linux_hash: &str,
    display_embed_output: Option<&Path>,
    wayland_probe_output: Option<&Path>,
    linux_libos_embed: Option<&Path>,
    detached_boot_store: bool,
) -> Result<BTreeSet<PathBuf>> {
    let mut images = BTreeSet::new();
    for file in files {
        let mut bytes = [0; 6];
        let mut input = fs::File::open(file)
            .with_context(|| format!("read compiler image input {}", file.display()))?;
        let mut count = 0;
        while count < bytes.len() {
            let size = input.read(&mut bytes[count..])?;
            if size == 0 {
                break;
            }
            count += size;
        }
        if bytes.starts_with(b"\x7fELF")
            || bytes.starts_with(b"\0asm")
            || bytes.starts_with(&abi::spawn::KEX_MAGIC.to_le_bytes())
            || matches!(&bytes, b"070701" | b"070702")
        {
            images.insert(file.clone());
        }
    }
    let dir = kex::kex_dir_for_build(TargetArch::Aarch64, false);
    let expected = match bin {
        "displayos" => DISPLAY_CHILDREN,
        "orchestratoros" => ORCHESTRATOR_CHILDREN,
        "kagiroi_kernel" => {
            let known_root = fs::canonicalize(profile_dir().join("build"))?;
            let roots = images
                .iter()
                .filter(|p| p.file_name() == Some(OsStr::new("orchestratoros.elf")))
                .collect::<Vec<_>>();
            let [orchestrator] = roots.as_slice() else {
                anyhow::bail!("GUEST_IMAGE_KERNEL_EMBED_INPUT_MISSING")
            };
            let embed = orchestrator
                .parent()
                .context("GUEST_IMAGE_KERNEL_EMBED_ROOT")?;
            ensure!(
                embed.starts_with(&known_root) && embed.ends_with("out/embed"),
                "GUEST_IMAGE_KERNEL_EMBED_ROOT"
            );
            let mut expected = BTreeSet::from([
                embed.join("hello_world.elf"),
                embed.join("displayos.elf"),
                embed.join("orchestratoros.elf"),
                embed.join(format!("linux_compat_guest.{linux_hash}.elf")),
            ]);
            // The detached archive is verified against the loaded raw image,
            // and Cargo no longer links the CPIO bytes into this ELF.
            if !detached_boot_store {
                expected.insert(
                    fs::canonicalize(workspace_root().join(COMPAT_ROOTFS_CPIO))
                        .context("resolve the storage image rootfs compile input")?,
                );
            }
            ensure!(
                images == expected,
                "GUEST_IMAGE_KERNEL_UNDECLARED_COMPILE_INPUT"
            );
            return Ok(std::mem::take(&mut expected));
        }
        _ => &[],
    };
    let mut expected = expected
        .iter()
        .map(|name| -> Result<_> {
            let published = fs::canonicalize(dir.join(format!("{name}.kex")))?;
            if bin == "orchestratoros" && *name == "displayos" {
                verified_embed_output(
                    display_embed_output.context("GUEST_IMAGE_DISPLAY_EMBED_UNIT_MISSING")?,
                    &published,
                    "displayos.kex",
                )
            } else {
                Ok(published)
            }
        })
        .collect::<Result<BTreeSet<_>>>()?;
    if bin == "displayos" {
        let name = kex::WAYLAND_PROBE_ELF;
        let published = fs::canonicalize(dir.join(name))?;
        let staged =
            wayland_probe_output.context("GUEST_IMAGE_WAYLAND_PROBE_BUILD_UNIT_MISSING")?;
        let actual = verified_embed_output(staged, &published, name)?;
        let producer = profile_dir().join("wayland_probe_xdg_toplevel");
        super::storage_placements::same_load_image(&fs::read(&producer)?, &fs::read(&actual)?)
            .context("validate Wayland probe ELF against its compiler output")?;
        expected.insert(actual);
    }
    expected.extend(linux_libos_embed.map(Path::to_path_buf));
    ensure!(
        images == expected,
        "GUEST_IMAGE_UNDECLARED_COMPILE_INPUT: {bin}"
    );
    Ok(images)
}

impl UnitIndex {
    fn observe(
        &self,
        bin: &str,
        expected_features: &[&str],
        elf_sha: &str,
        linux_hash: &str,
        origin: &str,
        detached_boot_store: bool,
    ) -> Result<Value> {
        let path = profile_dir().join(bin);
        ensure!(
            sha256_file_hex(&path)? == elf_sha,
            "GUEST_IMAGE_EXECUTABLE_CHANGED: {bin}"
        );
        let pkg = self
            .packages
            .get(package(bin))
            .context("GUEST_IMAGE_PACKAGE_MISSING")?;
        let manifest = pkg["manifest_path"]
            .as_str()
            .context("GUEST_IMAGE_MANIFEST_MISSING")?;
        let mut targets = pkg["targets"]
            .as_array()
            .context("GUEST_IMAGE_BIN_TARGETS_MISSING")?
            .iter()
            .filter(|t| t["kind"] == json!(["bin"]) && t["name"] == bin);
        let target = targets.next().context("GUEST_IMAGE_BIN_TARGET_MISSING")?;
        ensure!(targets.next().is_none(), "GUEST_IMAGE_BIN_TARGET_AMBIGUOUS");
        let base = profile_dir();
        // linux_compat_guest is built by its separately verified producer.
        let output = (bin != "linux_compat_guest")
            .then(|| origin_metadata(&base, bin, origin))
            .transpose()?;
        let unit = binary_unit(&base, bin, elf_sha, output.as_deref())?;
        let features = serde_json::from_str::<Vec<String>>(
            unit.info()?["features"]
                .as_str()
                .context("GUEST_IMAGE_FEATURES_MISSING")?,
        )?;
        ensure!(
            features == expected_features,
            "GUEST_IMAGE_FEATURES_DIFFER: {bin}: {features:?}"
        );
        let UnitDependencies {
            mut packages,
            files,
            closure_sha256,
            display_embed_output,
            wayland_probe_output,
            linux_libos_embed,
        } = self.dependencies(&unit)?;
        // A binary can include a file of another package by path without a
        // Cargo dependency edge. Such an actual reader is also a consumer.
        let linux = self
            .packages
            .get("linux_compat")
            .context("GUEST_IMAGE_PACKAGE_MISSING")?;
        let dir = Path::new(
            linux["manifest_path"]
                .as_str()
                .context("GUEST_IMAGE_MANIFEST_MISSING")?,
        )
        .parent()
        .context("GUEST_IMAGE_MANIFEST_PARENT")?;
        if files.iter().any(|file| file.starts_with(dir)) {
            packages.insert("linux_compat".to_owned());
        }
        let image_inputs = declared_image_inputs(
            bin,
            &files,
            linux_hash,
            display_embed_output.as_deref(),
            wayland_probe_output.as_deref(),
            linux_libos_embed.as_deref(),
            detached_boot_store,
        )?;
        let top = bounded(&path.with_extension("d"))?;
        let text = std::str::from_utf8(&top)?;
        ensure!(
            text.ends_with('\n') && text.lines().count() == 1,
            "GUEST_IMAGE_AGGREGATE_DEP_INFO_INVALID: {bin}"
        );
        let workspace = fs::canonicalize(workspace_root())?;
        let aggregate = make_paths(rule(text.trim_end_matches('\n'), &path)?, &workspace)?;
        let src = fs::canonicalize(
            target["src_path"]
                .as_str()
                .context("GUEST_IMAGE_BIN_SOURCE_MISSING")?,
        )?;
        ensure!(
            files.contains(&src)
                && files
                    .iter()
                    .filter(|p| p.starts_with(&workspace))
                    .all(|p| aggregate.contains(p)),
            "GUEST_IMAGE_AGGREGATE_DEP_INFO_INCOMPLETE: {bin}"
        );
        let outputs = compiler_outputs(bin, elf_sha, &unit)?;
        Ok(json!({
            "package":package(bin),"package_id":pkg["id"],"manifest_path":manifest,
            "target":{"kind":"bin","name":bin,"source":src},"triple":TargetArch::Aarch64.user_target(),
            "profile":"dev-fast","features":features,"elf_path":path,"elf_sha256":elf_sha,
            "producer_outputs":outputs,"dependency_graph_sha256":closure_sha256,
            "workspace_packages":packages,"image_inputs":image_inputs,
        }))
    }
}

fn unit_images(image: &Value) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    result.insert(
        "kagiroi_kernel".into(),
        image["kernel_elf_sha256"]
            .as_str()
            .context("GUEST_IMAGE_KERNEL_HASH_REQUIRED")?
            .into(),
    );
    for row in image["placements"]
        .as_array()
        .context("GUEST_IMAGE_PLACEMENTS_REQUIRED")?
    {
        let bin = row["program"]
            .as_str()
            .context("GUEST_IMAGE_PROGRAM_MISSING")?;
        let hash = row["elf_sha256"]
            .as_str()
            .context("GUEST_IMAGE_PROGRAM_ELF_MISSING")?;
        ensure!(
            result
                .insert(bin.to_owned(), hash.to_owned())
                .is_none_or(|old| old == hash),
            "GUEST_IMAGE_DUPLICATE_SOURCE"
        );
    }
    ensure!(
        result.len() == PROGRAMS.len() && PROGRAMS.iter().all(|(bin, _)| result.contains_key(*bin)),
        "GUEST_IMAGE_UNIT_SET_MISMATCH"
    );
    Ok(result)
}

fn observe_all(image: &Value, origin: &str) -> Result<BTreeMap<String, Value>> {
    let images = unit_images(image)?;
    let index = UnitIndex::read()?;
    let detached_boot_store = image["rootfs"]["parent"] == "uefi-aarch64.bin";
    PROGRAMS
        .iter()
        .map(|(bin, features)| {
            Ok((
                bin.to_string(),
                index
                    .observe(
                        bin,
                        features,
                        &images[*bin],
                        &images["linux_compat_guest"],
                        origin,
                        detached_boot_store,
                    )
                    .with_context(|| format!("observe compiler provenance for {bin}"))?,
            ))
        })
        .collect()
}

fn bind_linux_producer(
    unit: &mut Value,
    producer: &LinuxCompatGuestProducerHandleV1,
) -> Result<()> {
    ensure!(
        producer.artifact_sha256
            == format!("sha256:{}", unit["elf_sha256"].as_str().unwrap_or_default()),
        "GUEST_IMAGE_LINUX_COMPAT_RECEIPT_MISMATCH"
    );
    unit["producer_receipt_sha256"] = json!(producer.receipt_sha256);
    Ok(())
}

fn reopen_linux_producer(
    image: &Value,
    current: &BuildBrokerFlightIdentityV1,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    let origin = &image["linux_compat_guest_producer_flight"];
    let action = origin["action_id"]
        .as_str()
        .context("GUEST_IMAGE_LINUX_COMPAT_ORIGIN_MISSING")?;
    validate_prefixed_sha256("producer action", action)?;
    let start = origin["request_started_monotonic_ms"]
        .as_str()
        .context("GUEST_IMAGE_LINUX_COMPAT_ORIGIN_MISSING")?;
    ensure!(
        start
            .parse::<u128>()
            .is_ok_and(|n| n > 0 && n.to_string() == start),
        "GUEST_IMAGE_LINUX_COMPAT_ORIGIN_INVALID"
    );
    let expected = image["linux_compat_guest_producer_receipt_sha256"]
        .as_str()
        .context("GUEST_IMAGE_LINUX_COMPAT_RECEIPT_MISSING")?;
    validate_prefixed_sha256("producer receipt", expected)?;
    // A caller can inspect an existing target in another flight. Its original
    // producer must still use the caller's source and semantic environment.
    let flight = BuildBrokerFlightIdentityV1 {
        action_id: action.to_owned(),
        request_started_monotonic_ms: start.to_owned(),
        ..current.clone()
    };
    let arch = TargetArch::Aarch64;
    let path = linux_compat_guest_producer_receipt_path(&flight, arch, false);
    let handle = validate_linux_compat_guest_producer_receipt_at(&path, &flight, arch, false)?;
    ensure!(
        handle.receipt_sha256 == expected,
        "GUEST_IMAGE_LINUX_COMPAT_RECEIPT_MISMATCH"
    );
    Ok(handle)
}

impl CapturedUnits {
    pub(crate) fn finish(self, image: &mut Value) -> Result<()> {
        let mut units =
            observe_all(image, &self.origin).context("reobserve storage compiler units")?;
        let flight = BuildBrokerFlightIdentityV1::from_env()?;
        let producer =
            require_current_linux_compat_guest_producer_receipt(TargetArch::Aarch64, false)
                .context("reopen the same-flight LinuxCompat producer report")?;
        bind_linux_producer(
            units
                .get_mut("linux_compat_guest")
                .context("GUEST_IMAGE_LINUX_COMPAT_UNIT_MISSING")?,
            &producer,
        )?;
        image["linux_compat_guest_producer_flight"] = json!({
            "action_id": flight.action_id,
            "request_started_monotonic_ms": flight.request_started_monotonic_ms,
        });
        image["linux_compat_guest_producer_receipt_sha256"] = json!(producer.receipt_sha256);
        ensure!(
            self.messages.len() + 1 == units.len(),
            "GUEST_IMAGE_COMPILER_OUTPUTS_INCOMPLETE"
        );
        let mut fingerprints = Vec::new();
        let mut cache_hits = Vec::new();
        for (bin, unit) in &units {
            let path = unit["elf_path"]
                .as_str()
                .context("GUEST_IMAGE_PATH_MISSING")?
                .to_owned();
            let fingerprint = sha256_prefixed(&serde_json::to_vec(unit)?);
            if bin != "linux_compat_guest" {
                let observed = self
                    .messages
                    .get(bin)
                    .context("GUEST_IMAGE_COMPILER_OUTPUT_MISSING")?;
                ensure!(
                    observed["producer_outputs"] == unit["producer_outputs"]
                        && observed["package_id"] == unit["package_id"]
                        && observed["manifest_path"] == unit["manifest_path"]
                        && observed["target"]["src_path"] == unit["target"]["source"]
                        && observed["features"] == unit["features"]
                        && observed["executable"] == unit["elf_path"],
                    "GUEST_IMAGE_COMPILER_UNIT_MISMATCH: {bin}"
                );
                if observed["fresh"]
                    .as_bool()
                    .context("GUEST_IMAGE_COMPILER_ORIGIN_MISSING")?
                {
                    ensure!(
                        self.prior.get(&path) == Some(&fingerprint),
                        "GUEST_IMAGE_CACHE_PRODUCER_UNVERIFIED: {bin}"
                    );
                    cache_hits.push(bin);
                }
            }
            fingerprints.push(OutputFingerprint { path, fingerprint });
        }
        let mut cache = BuildCache::load(&build_cache_path())?;
        cache.update(
            self.key,
            self.origin.clone(),
            fingerprints.iter().map(|f| f.path.clone()).collect(),
            fingerprints,
        );
        save_cache(&cache)?;
        image["units"] = json!(units);
        image["origin"] = json!(self.origin);
        image["cache_hits"] = json!(cache_hits);
        image["development_source_generation"] = json!(self.source_generation);
        image["consumer_set_complete"] = json!(true);
        image["blocking_reason"] = json!("not_applicable");
        Ok(())
    }
}

pub(super) fn revalidate(
    image: &Value,
    source: &str,
    changed_package: &str,
) -> Result<Vec<String>> {
    ensure!(
        image["consumer_set_complete"] == true
            && image["development_source_generation"] == source
            && matches!(
                changed_package,
                "linux_compat" | "orchestratoros" | "ioos" | "linux_libos" | "kagiroi_vfs"
            ),
        "GUEST_IMAGE_PACKAGE_OR_SOURCE_UNSUPPORTED"
    );
    let flight = BuildBrokerFlightIdentityV1::from_env()?;
    let producer = reopen_linux_producer(image, &flight)?;
    let origin = image["origin"]
        .as_str()
        .context("GUEST_IMAGE_COMPLETED_ORIGIN_MISSING")?;
    let mut units = observe_all(image, origin)?;
    bind_linux_producer(
        units
            .get_mut("linux_compat_guest")
            .context("GUEST_IMAGE_LINUX_COMPAT_UNIT_MISSING")?,
        &producer,
    )?;
    ensure!(
        json!(units) == image["units"],
        "GUEST_IMAGE_COMPILER_INPUT_CHANGED"
    );
    let key = cache_key(source, &flight)?;
    let cache = BuildCache::load(&build_cache_path())?;
    let prior = cache
        .entry(&key)
        .context("GUEST_IMAGE_COMPLETED_ORIGIN_MISSING")?;
    ensure!(
        image["origin"] == prior.fingerprint
            && validate_prefixed_sha256("storage origin", &prior.fingerprint).is_ok(),
        "GUEST_IMAGE_COMPLETED_ORIGIN_MISMATCH"
    );
    let expected = units
        .values()
        .map(|u| {
            Ok(OutputFingerprint {
                path: u["elf_path"]
                    .as_str()
                    .context("GUEST_IMAGE_PATH_MISSING")?
                    .to_owned(),
                fingerprint: sha256_prefixed(&serde_json::to_vec(u)?),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        prior.output_fingerprints.as_ref() == Some(&expected),
        "GUEST_IMAGE_COMPLETED_UNITS_MISMATCH"
    );
    Ok(units
        .iter()
        .filter(|(_, unit)| {
            unit["workspace_packages"]
                .as_array()
                .is_some_and(|packages| packages.iter().any(|p| p == changed_package))
        })
        .map(|(name, _)| name.clone())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_unit_selects_the_compiler_output_when_two_units_link_identical_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let bin = "hello_world";
        let elf = b"identical executable";
        let digest = hex::encode(Sha256::digest(elf));
        fs::create_dir(base.join("deps")).unwrap();
        fs::write(base.join(bin), elf).unwrap();
        let output = origin_metadata(base, bin, &format!("sha256:{}", "a".repeat(64))).unwrap();
        let write_unit = |suffix: &str, own_output: bool| {
            let name = format!("{bin}-{suffix}");
            let fingerprint = base.join(".fingerprint").join(&name);
            fs::create_dir_all(&fingerprint).unwrap();
            fs::write(fingerprint.join(format!("bin-{bin}")), b"unit").unwrap();
            let path = base.join("deps").join(&name);
            fs::write(&path, elf).unwrap();
            let mut dep = format!("{}: {}\n", path.display(), output.display());
            if own_output {
                dep.push_str(&format!("{}: main.rs\n", output.display()));
            }
            fs::write(path.with_extension("d"), dep).unwrap();
        };
        write_unit("1111111111111111", false);
        write_unit("2222222222222222", true);
        assert_eq!(
            binary_unit(base, bin, &digest, Some(&output))
                .unwrap()
                .fingerprint_dir,
            "hello_world-2222222222222222"
        );
        assert!(binary_unit(base, bin, &digest, None).is_err());
        write_unit("1111111111111111", true);
        assert!(binary_unit(base, bin, &digest, Some(&output)).is_err());
        write_unit("1111111111111111", false);
        write_unit("2222222222222222", false);
        assert!(binary_unit(base, bin, &digest, Some(&output)).is_err());
    }

    #[test]
    fn storage_unit_binds_matching_host_and_guest_build_outputs_to_their_consumer() {
        let dir = tempfile::tempdir().unwrap();
        let make = |base: &str, package: &str, target: &str| {
            let target_base = dir.path().join(base);
            let fingerprint_dir = format!("{package}-abcdef");
            let file = target_base
                .join(".fingerprint")
                .join(&fingerprint_dir)
                .join(target);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file.with_extension("json"), b"{\"profile\":0}").unwrap();
            Unit {
                file,
                fingerprint_dir,
                target_base,
            }
        };
        let run = "run-build-script-build-script-build";
        let host = make("host", "generic-array", run);
        let guest = make("guest", "generic-array", run);
        let guest_lib = make("guest", "generic-array", "lib-generic_array");
        let host_lib = make("host", "generic-array", "lib-generic_array");
        let mut index = UnitIndex {
            by_hash: BTreeMap::new(),
            packages: BTreeMap::new(),
        };
        let key = "1234567890abcdef";
        index
            .by_hash
            .insert(key.into(), vec![guest.clone(), host.clone()]);
        assert!(index.dependency(&host_lib, key).unwrap() == &host);
        assert!(index.dependency(&guest_lib, key).unwrap() == &guest);
        let foreign = make("guest", "other", "lib-other");
        assert!(index.dependency(&foreign, key).is_err());
        fs::write(guest.file.with_extension("json"), b"{\"profile\":1}").unwrap();
        assert!(index.dependency(&guest_lib, key).is_err());
        index
            .by_hash
            .insert(key.into(), vec![host.clone(), host.clone()]);
        assert!(index.dependency(&host_lib, key).is_err());
        index.by_hash.insert(key.into(), vec![host]);
        assert!(index.dependency(&guest_lib, key).is_err());
        index
            .by_hash
            .insert(key.into(), vec![host_lib.clone(), guest_lib.clone()]);
        assert!(index.dependency(&guest_lib, key).is_err());
    }

    #[test]
    fn storage_unit_set_rejects_missing_duplicate_or_foreign_programs() {
        let mut placements: Vec<_> = PROGRAMS
            .iter()
            .filter(|(name, _)| *name != "kagiroi_kernel")
            .map(|(name, _)| json!({"program":name,"elf_sha256":name}))
            .collect();
        let image =
            |placements: &Vec<Value>| json!({"kernel_elf_sha256":"kernel","placements":placements});
        assert_eq!(
            unit_images(&image(&placements)).unwrap().len(),
            PROGRAMS.len()
        );
        let last = placements.pop().unwrap();
        assert!(unit_images(&image(&placements)).is_err());
        placements.push(json!({"program":"other","elf_sha256":"x"}));
        assert!(unit_images(&image(&placements)).is_err());
        *placements.last_mut().unwrap() = last.clone();
        placements.push(json!({"program":last["program"],"elf_sha256":"swapped"}));
        assert!(unit_images(&image(&placements)).is_err());
    }

    #[test]
    fn storage_display_embed_requires_the_exact_build_script_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let output = root.join("out");
        fs::create_dir(&output).unwrap();
        let staged = output.join("displayos.kex");
        let published = root.join("displayos.kex");
        fs::write(&published, b"original").unwrap();
        fs::write(&staged, b"original").unwrap();
        assert_eq!(
            verified_embed_output(&staged, &published, "displayos.kex").unwrap(),
            fs::canonicalize(&staged).unwrap()
        );
        fs::write(&staged, b"mutated!").unwrap();
        assert!(verified_embed_output(&staged, &published, "displayos.kex").is_err());
        fs::remove_file(&staged).unwrap();
        assert!(verified_embed_output(&staged, &published, "displayos.kex").is_err());
    }

    #[test]
    fn storage_linux_libos_embed_uses_the_artifact_dep_info_and_exact_copy() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let unit = Unit {
            file: root.join(".fingerprint/linux_libos-0123/bin-linux_libos"),
            fingerprint_dir: "linux_libos-0123".into(),
            target_base: root.clone(),
        };
        let artifact = unit.deps("linux_libos").unwrap();
        assert_eq!(
            artifact,
            root.join("deps/artifact/linux_libos-0123/bin/linux_libos-0123")
        );
        let staged = root.join("build/ioos-4567/out/linux_libos.bin");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        fs::write(&artifact, b"\x7fELF first file").unwrap();
        fs::write(&staged, b"\x7fELF first file").unwrap();
        assert_eq!(
            verified_embed_output(&staged, &artifact, "linux_libos.bin").unwrap(),
            staged
        );
        fs::write(&staged, b"\x7fELF wrong file").unwrap();
        assert!(verified_embed_output(&staged, &artifact, "linux_libos.bin").is_err());
    }

    #[test]
    fn storage_unit_dep_info_requires_its_binary_and_complete_encoded_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let dep = dir.join("hello_world-abcd.d");
        assert!(rule("libhello_world.rlib: src/main.rs", &dep).is_err());
        assert!(make_paths("", dir).is_err());
        fs::write(dir.join("src.rs"), b"fn main(){}").unwrap();
        let unit = Unit {
            file: dir.join("bin-hello_world"),
            fingerprint_dir: "hello_world-abcd".into(),
            target_base: dir.to_owned(),
        };
        let path = dir.join("dep-bin-hello_world");
        let mut bytes = vec![1, 0, 0, 0, 255, 1, 1, 0, 0, 0, 0, 6, 0, 0, 0];
        bytes.extend_from_slice(b"src.rs");
        bytes.extend_from_slice(&[0, 0, 0, 0, 0]);
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            encoded_files(&unit, dir).unwrap(),
            BTreeSet::from([fs::canonicalize(dir.join("src.rs")).unwrap()])
        );
        bytes.pop();
        fs::write(&path, bytes).unwrap();
        assert!(encoded_files(&unit, dir).is_err());
    }

    #[test]
    fn storage_unit_rechecks_the_original_linux_compat_receipt_and_trusted_elf() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let identity = BuildBrokerFlightIdentityV1 {
            action_id: digest.clone(),
            request_started_monotonic_ms: "17".to_owned(),
            source_generation: digest.clone(),
            semantic_env_digest: digest.clone(),
        };
        let mut image = json!({"linux_compat_guest_producer_flight": {
            "action_id": digest,
            "request_started_monotonic_ms": "17",
        }});
        assert!(
            reopen_linux_producer(&image, &identity)
                .unwrap_err()
                .to_string()
                .contains("RECEIPT_MISSING")
        );
        image["linux_compat_guest_producer_receipt_sha256"] = json!(digest);
        image["linux_compat_guest_producer_flight"]["request_started_monotonic_ms"] =
            json!("../17");
        assert!(
            reopen_linux_producer(&image, &identity)
                .unwrap_err()
                .to_string()
                .contains("ORIGIN_INVALID")
        );

        let handle = LinuxCompatGuestProducerHandleV1 {
            receipt_path: PathBuf::from("producer.json"),
            receipt_sha256: digest.clone(),
            artifact_sha256: format!("sha256:{}", "b".repeat(64)),
        };
        let mut unit = json!({"elf_sha256": "a".repeat(64)});
        assert!(bind_linux_producer(&mut unit, &handle).is_err());
        unit["elf_sha256"] = json!("b".repeat(64));
        bind_linux_producer(&mut unit, &handle).unwrap();
        assert_eq!(unit["producer_receipt_sha256"], digest);
    }

    #[test]
    fn storage_unit_verifier_rejects_unfinished_or_foreign_origin_before_reading_builds() {
        let image = json!({"consumer_set_complete":false,"development_source_generation":"abc"});
        assert!(revalidate(&image, "abc", "linux_compat").is_err());
        let image = json!({"consumer_set_complete":true,"development_source_generation":"abc"});
        assert!(revalidate(&image, "def", "linux_compat").is_err());
        assert!(revalidate(&image, "abc", "foreign").is_err());
    }
}
