//! The fixed guest check `dawn-virgl-shared`: build the image, seal its inputs
//! and run it once. The checks a change must pass run it when the change
//! touches how the GPU shares pages; it takes no choice of display, provider or
//! feature from its caller.
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use libos_common::display_size::DisplaySize;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub(crate) const CONTRACT: &str = "DawnVirglSharedPagesV1";
/// The command, the DisplayOS feature and the display mode have this one name.
const SELECTOR: &str = "dawn-virgl-shared";
const QEMU_SHA: &str = "b113630eb2b80b7534cfeddeb8292962255d18beab1358fe52058528d8bb034a";
const QEMU_PATH: &str = "out/toolchains/qemu-virgl-metal-native-v19/prefix/bin/qemu-system-aarch64";
const PREFIX: &str = "out/toolchains/qemu-virgl-metal-native-v19/prefix";
const LIBRARY_PINS: [(&str, &str); 4] = [
    (
        "virglrenderer",
        "2f27505e897128ea12296f20fa1113e02f2bbe9b7dc0a7d806f75a882a75bc94",
    ),
    (
        "epoxy",
        "fd3138decc94b6e2572b5ae1db0e4aa36198650c42b7e14e5f3a6e9b18eba9c9",
    ),
    (
        "angle_egl",
        "b93c5bd448f2fda21b36420f3169c349d3e87c87ab2357ee5d461fc015b08241",
    ),
    (
        "angle_gles",
        "c59a2c7dfbd607e9b3f53627a24140a0df6bfa3d5f4f94e75c19888c9fd9b67b",
    ),
];

/// The five pinned files of the Dawn provider.
pub(crate) fn dawn_provider_files(root: &Path) -> Vec<(PathBuf, &'static str)> {
    let prefix = root.join(PREFIX);
    let library = |name: &str| match name {
        "virglrenderer" => prefix.join("lib/libvirglrenderer.1.dylib"),
        "epoxy" => prefix.join("lib/libepoxy.0.dylib"),
        "angle_egl" => prefix.join("ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib"),
        _ => prefix.join("ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib"),
    };
    core::iter::once((root.join(QEMU_PATH), QEMU_SHA))
        .chain(
            LIBRARY_PINS
                .into_iter()
                .map(|(name, pin)| (library(name), pin)),
        )
        .collect()
}

/// The provider's QEMU and the library search path its GL stack needs.
pub(crate) fn dawn_provider_launch(root: &Path) -> (PathBuf, String) {
    let prefix = root.join(PREFIX);
    (
        root.join(QEMU_PATH),
        format!(
            "{}:{}",
            prefix.join("lib").display(),
            prefix
                .join("ANGLE.xcarchive/Products/usr/local/lib")
                .display()
        ),
    )
}

fn qemu_pin_matches(root: &Path, path: &Path, digest: &str) -> bool {
    path == root.join(QEMU_PATH) && digest == format!("sha256:{QEMU_SHA}")
}
const BUILD_INPUTS: [(&str, &str); 12] = [
    ("KAGIROI_FAST_BUILD", "1"),
    ("ORCHESTRATOROS_FEATURES", "embed-display-kex"),
    ("DIAGNOSTICSOS_FEATURES", ""),
    ("DISPLAYOS_FEATURES", SELECTOR),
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
    ("KAGIROI_QEMU_ACCEL", "hvf"),
    ("KAGIROI_FB_MIN_W", "1280"),
    ("KAGIROI_FB_MIN_H", "720"),
];
fn compile_trace_absent(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none()
}
#[path = "mac_graphics_workload/manifest.rs"]
mod manifest;
pub(crate) const INPUT_DEVICES: [&str; 3] = [
    "virtio-iommu-pci,id=input-iommu,addr=02.0,granule=4k",
    "virtio-keyboard-pci,id=input-kbd,addr=03.0,iommu_platform=on,disable-legacy=on",
    "virtio-tablet-pci,id=input-pointer,addr=04.0,iommu_platform=on,disable-legacy=on",
];
/// The size this check builds for, starts its display with and compares pixels
/// at. The provider and readback references were captured at this size, so any
/// other one is refused. `GPU_DEVICE` and the framebuffer rows of `BUILD_INPUTS`
/// spell it out.
pub(crate) const REFERENCE_DISPLAY: DisplaySize = match DisplaySize::new(1280, 720) {
    Some(size) => size,
    None => panic!("the reference display size is invalid"),
};

/// The size a display device argument asks QEMU for.
fn device_display(device: &str) -> Option<DisplaySize> {
    let field = |name: &str| {
        let mut found = device
            .split(',')
            .filter_map(|part| part.strip_prefix(name)?.strip_prefix('='));
        let value = found.next()?;
        (found.next().is_none() && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<u32>().ok())
            .flatten()
    };
    DisplaySize::new(field("xres")?, field("yres")?)
}

/// Refuse, with the reason, a sealed profile whose device names another size.
fn require_reference_display(device: &str) -> Result<()> {
    let display = device_display(device).context("MAC_GRAPHICS_DISPLAY_SIZE_MISSING")?;
    ensure!(
        display == REFERENCE_DISPLAY,
        "MAC_GRAPHICS_DISPLAY_SIZE_FIXED: {CONTRACT} is compared with references captured at {REFERENCE_DISPLAY}; {display} was requested"
    );
    Ok(())
}

/// Refuse, with the reason, a sealed build that is asked for a display scale.
/// The references were captured at scale 1, which is the build that hears no
/// scale at all (`requested` is the build's `KAGIROI_UI_SCALE_QUARTERS`).
fn require_reference_scale(requested: Option<&std::ffi::OsStr>) -> Result<()> {
    ensure!(
        requested.is_none(),
        "MAC_GRAPHICS_DISPLAY_SCALE_FIXED: {CONTRACT} is compared with references captured at scale 1; {}={} was requested",
        libos_common::display_scale::BUILD_ENV,
        requested.unwrap_or_default().to_string_lossy()
    );
    Ok(())
}

const GPU_DEVICE: &str = "virtio-gpu-gl-pci,id=video0,addr=05.0,iommu_platform=on,disable-legacy=on,edid=off,xres=1280,yres=720";
// A device literal that names another size than the profile does not compile.
const _: () = assert!(REFERENCE_DISPLAY.is_named_by(GPU_DEVICE));

#[derive(Debug, Subcommand)]
pub(crate) enum MacGraphicsWorkloadCommand {
    /// Build the fixed image without starting a guest.
    Build {
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// Seal current build/runtime inputs without starting a guest.
    Seal {
        #[arg(long)]
        build_root: PathBuf,
        #[arg(long)]
        build_terminal: PathBuf,
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// Run the sealed image once, without rebuilding it.
    Capture {
        #[arg(long)]
        workload_root: PathBuf,
        #[arg(long)]
        manifest_sha256: String,
        #[arg(long)]
        evidence_root: PathBuf,
    },
}

/// Everything the guest runs with. The broker holds the same values and refuses
/// a manifest that differs from them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub contract: String,
    pub execution_class: String,
    pub machine: String,
    pub cpu: String,
    pub smp: u32,
    pub memory_mib: u32,
    pub display: String,
    pub gpu: String,
    pub input_devices: [String; 3],
    pub nic: String,
    pub displayos_features: [String; 1],
    pub orchestratoros_features: Vec<String>,
    pub expected_stopped_mode: String,
    pub guest_budget_secs: u32,
    pub outer_budget_secs: u32,
    pub secret_projection: bool,
    pub host_descendant_containment_claim: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub direct_merge: bool,
}
impl Profile {
    pub(crate) fn fixed() -> Self {
        Self {
            contract: CONTRACT.into(),
            execution_class: "qemu-guest-contained".into(),
            machine: "virt,gic-version=3,accel=hvf".into(),
            cpu: "host".into(),
            smp: 4,
            memory_mib: 2048,
            display: "cocoa,gl=es".into(),
            gpu: GPU_DEVICE.into(),
            input_devices: INPUT_DEVICES.map(String::from),
            nic: "none".into(),
            displayos_features: [SELECTOR.into()],
            orchestratoros_features: vec!["embed-display-kex".into()],
            expected_stopped_mode: SELECTOR.into(),
            guest_budget_secs: 180,
            outer_budget_secs: 900,
            secret_projection: false,
            host_descendant_containment_claim: false,
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        }
    }
    pub(crate) fn validate(&self) -> Result<()> {
        require_reference_display(&self.gpu)?;
        ensure!(self == &Self::fixed(), "MAC_GRAPHICS_PROFILE_NOT_EXACT");
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}
impl Identity {
    pub(super) fn of(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            size: m.len(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_nsec: m.ctime_nsec(),
        }
    }
}
pub(super) struct BoundParent {
    pub(super) directory: fs::File,
    pub(super) leaf: CString,
    ancestors: Vec<(fs::File, CString, Identity)>,
}
pub(super) fn open_at(
    parent: &fs::File,
    name: &CString,
    flags: i32,
    mode: u32,
) -> Result<fs::File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}
impl BoundParent {
    pub(super) fn open(root: &Path, path: &Path) -> Result<Self> {
        ensure!(
            root.is_absolute() && root.canonicalize()? == root && path.is_absolute(),
            "MAC_GRAPHICS_CANONICAL_ROOT_REQUIRED"
        );
        let relative = path
            .strip_prefix(root)
            .context("MAC_GRAPHICS_FOREIGN_PATH")?;
        let parts = relative.components().collect::<Vec<_>>();
        ensure!(
            !parts.is_empty()
                && parts.len() <= 32
                && parts.iter().all(|p| matches!(p, Component::Normal(_))),
            "MAC_GRAPHICS_PATH_TRAVERSAL_OR_DEPTH"
        );
        let mut directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root)?;
        let mut ancestors = Vec::new();
        for component in &parts[..parts.len() - 1] {
            let name = CString::new(component.as_os_str().as_bytes())?;
            let child = open_at(&directory, &name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
            let id = Identity::of(&child.metadata()?);
            ensure!(
                id.uid == unsafe { libc::geteuid() } && id.mode & 0o022 == 0,
                "MAC_GRAPHICS_DIRECTORY_OWNER_OR_MODE_INVALID"
            );
            ancestors.push((directory, name, id));
            directory = child;
        }
        Ok(Self {
            directory,
            leaf: CString::new(parts.last().unwrap().as_os_str().as_bytes())?,
            ancestors,
        })
    }
    pub(super) fn verify(&self) -> Result<()> {
        for (parent, name, before) in &self.ancestors {
            let now = Identity::of(
                &open_at(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?.metadata()?,
            );
            ensure!(
                (now.dev, now.ino, now.mode, now.uid, now.gid)
                    == (before.dev, before.ino, before.mode, before.uid, before.gid),
                "MAC_GRAPHICS_ANCESTOR_REBOUND"
            );
        }
        Ok(())
    }
}
pub(super) fn copy_build_output(
    root: &Path,
    source: &Path,
    directory: &fs::File,
    name: &str,
    cache: &Path,
) -> Result<()> {
    let bound = BoundParent::open(root, source)?;
    let input = open_at(&bound.directory, &bound.leaf, libc::O_RDONLY, 0)?;
    bound.verify()?;
    crate::util::bulk_input::copy_build_output(&input, source, directory, Path::new(name), cache)?;
    bound.verify()
}

pub(super) fn stable_file(root: &Path, path: &Path, max_bytes: u64) -> Result<serde_json::Value> {
    let bound = BoundParent::open(root, path)?;
    let mut f = open_at(&bound.directory, &bound.leaf, libc::O_RDONLY, 0)?;
    let named = f.metadata()?;
    ensure!(
        named.is_file()
            && named.nlink() == 1
            && named.uid() == unsafe { libc::geteuid() }
            && named.mode() & 0o022 == 0,
        "MAC_GRAPHICS_INPUT_TYPE_OWNER_OR_MODE_INVALID"
    );
    ensure!(
        named.len() > 0 && named.len() <= max_bytes,
        "MAC_GRAPHICS_INPUT_BUDGET_EXCEEDED"
    );
    let before = Identity::of(&f.metadata()?);
    ensure!(before == Identity::of(&named), "MAC_GRAPHICS_INPUT_REBOUND");
    bound.verify()?;
    let mut hash = HostSha256::new("MAC_GRAPHICS_INPUT")?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .context("input count overflow")?;
        ensure!(total <= max_bytes, "MAC_GRAPHICS_INPUT_BUDGET_EXCEEDED");
        hash.update(&buf[..n])?;
    }
    ensure!(
        total == before.size
            && before == Identity::of(&f.metadata()?)
            && before
                == Identity::of(
                    &open_at(&bound.directory, &bound.leaf, libc::O_RDONLY, 0)?.metadata()?
                ),
        "MAC_GRAPHICS_INPUT_CHANGED"
    );
    bound.verify()?;
    Ok(
        json!({"path":path,"identity":before,"sha256":format!("sha256:{}",hex::encode(hash.finalize()?))}),
    )
}
fn digest_env(name: &str) -> Result<String> {
    let value = std::env::var(name).with_context(|| format!("{name} missing"))?;
    let raw = value.strip_prefix("sha256:").unwrap_or(&value);
    ensure!(
        raw.len() == 64
            && raw
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "MAC_GRAPHICS_BROKER_IDENTITY_INVALID"
    );
    Ok(format!("sha256:{raw}"))
}
pub(crate) fn run(command: &MacGraphicsWorkloadCommand) -> Result<()> {
    match command {
        MacGraphicsWorkloadCommand::Build { artifact_dir } => prepare_build(artifact_dir),
        MacGraphicsWorkloadCommand::Seal {
            build_root,
            build_terminal,
            artifact_dir,
        } => manifest::seal(build_root, build_terminal, artifact_dir),
        MacGraphicsWorkloadCommand::Capture {
            workload_root,
            manifest_sha256,
            evidence_root,
        } => manifest::capture(workload_root, manifest_sha256, evidence_root),
    }
}

fn prepare_build(output: &Path) -> Result<()> {
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "MAC_GRAPHICS_REQUIRES_MAC_ARM64"
    );
    ensure!(
        std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS")
            .ok()
            .as_deref()
            == Some("authority-free-local-diagnostic"),
        "MAC_GRAPHICS_BUILD_CLASS_REQUIRED"
    );
    let source = digest_env("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?;
    let root = std::env::current_dir()?;
    ensure!(
        !output.exists() && output.starts_with(root.join("out/review")),
        "MAC_GRAPHICS_FRESH_BUILD_ROOT_REQUIRED"
    );
    let parent = BoundParent::open(&root, output)?;
    parent.verify()?;
    ensure!(
        compile_trace_absent(std::env::var_os("KAGIROI_LINUX_APPTRACE").as_deref()),
        "MAC_GRAPHICS_BUILD_TRACE_INPUT_FORBIDDEN"
    );
    require_reference_scale(std::env::var_os(libos_common::display_scale::BUILD_ENV).as_deref())?;
    for (key, expected) in BUILD_INPUTS {
        let actual = std::env::var(key).ok();
        if matches!(key, "KAGIROI_FB_MIN_W" | "KAGIROI_FB_MIN_H") {
            ensure!(
                actual.as_deref() == Some(expected),
                "MAC_GRAPHICS_DISPLAY_SIZE_FIXED: {CONTRACT} is compared with references captured at {REFERENCE_DISPLAY}; {key}={} was requested",
                actual.as_deref().unwrap_or("<unset>")
            );
        }
        ensure!(
            actual.as_deref() == Some(expected),
            "MAC_GRAPHICS_BUILD_PROFILE_INPUT_MISMATCH: {key}"
        );
    }
    let rootfs_path = root.join("dist/compat/rootfs.cpio");
    let rootfs = stable_file(&root, &rootfs_path, 512 * 1024 * 1024)?;
    crate::cmd::build::with_preprovisioned_compat_rootfs(|| {
        crate::cmd::regen::ensure_codegen(
            Path::new("kxps.toml"),
            Path::new("gen"),
            crate::cmd::regen::RegenMode::RegenIfNeeded,
        )?;
        crate::cmd::build::build_all_for_run(crate::env::arch::TargetArch::Aarch64, false)
    })?;
    ensure!(
        stable_file(&root, &rootfs_path, 512 * 1024 * 1024)? == rootfs,
        "MAC_GRAPHICS_BUILD_ROOTFS_CHANGED"
    );
    let elf_path = root.join("out/cargo/aarch64-unknown-none/dev-fast/kagiroi_kernel");
    let raw_path = root.join("out/images/uefi-aarch64.bin");
    let elf_bytes = fs::read(&elf_path)?;
    use object::{Object, ObjectSymbol};
    let elf = object::File::parse(elf_bytes.as_slice())?;
    let end = elf
        .symbols()
        .filter_map(|s| (s.name().ok() == Some("__boot_stack_end")).then_some(s.address()))
        .collect::<Vec<_>>();
    ensure!(end.len() == 1, "MAC_GRAPHICS_BOOT_STACK_INVALID");
    let loader_pa =
        kagiroi_artifact_stream_host::aarch64_boot_image::spec_hash_loader_address(&elf, end[0])?;
    let spec = fs::read_to_string("gen/spec_hash.hex")?.trim().to_owned();
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let loader = crate::qemu::run::vm_capture_fixed_loader_blob(&spec, epoch)?;
    parent.verify()?;
    ensure!(
        unsafe { libc::mkdirat(parent.directory.as_raw_fd(), parent.leaf.as_ptr(), 0o700) } == 0,
        "MAC_GRAPHICS_BUILD_ROOT_CREATE_FAILED"
    );
    let output_fd = open_at(
        &parent.directory,
        &parent.leaf,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    )?;
    let cache = crate::util::bulk_input::cache_root(&root)?;
    for (name, path) in [("kernel.elf", &elf_path), ("kernel.bin", &raw_path)] {
        copy_build_output(&root, path, &output_fd, name, &cache)?;
    }
    let mut f = open_at(
        &output_fd,
        &CString::new("spec-loader.bin")?,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o400,
    )?;
    f.write_all(&loader)?;
    f.sync_all()?;
    let kernel = stable_file(&root, &output.join("kernel.elf"), 1024 * 1024 * 1024)?;
    let raw = stable_file(&root, &output.join("kernel.bin"), 1024 * 1024 * 1024)?;
    let loader = stable_file(&root, &output.join("spec-loader.bin"), 4096)?;
    let shared_probe = crate::cmd::build::storage_placements::dawn_shared_probe(&elf_bytes)?;
    let value = json!({"schema":"kagiroi.mac_graphics.build_producer.v1","source_generation":source,
        "producer_action_id":digest_env("KAGIROI_BUILD_BROKER_ACTION_ID")?,"profile":Profile::fixed(),"build_inputs":BUILD_INPUTS,
        "kernel":kernel,"raw_kernel":raw,"gtk_rootfs":rootfs,"spec_loader":loader,"spec_loader_pa":loader_pa,"spec_hash":spec,
        "unix_epoch_seconds":epoch,"shared_probe":shared_probe,"actual_guest_started":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let mut f = open_at(
        &output_fd,
        &CString::new("build-producer.json")?,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )?;
    f.write_all(&serde_json::to_vec_pretty(&value)?)?;
    f.sync_all()?;
    output_fd.sync_all()?;
    parent.verify()?;
    println!(
        "{}",
        json!({"build_producer":output.join("build-producer.json"),"guest_started":false})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_build_output_keeps_one_payload_with_distinct_run_files() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path().canonicalize()?;
        fs::create_dir(root.join("out"))?;
        let cache = crate::util::bulk_input::cache_root(&root)?;
        let source = root.join("compiler-output");
        let data = vec![0x62; 8 << 20];
        let mut inodes = Vec::new();
        for (index, run) in ["first", "second"].into_iter().enumerate() {
            // Recompile the same bytes into a fresh inode with a later mtime.
            fs::write(&source, &data)?;
            let built_at =
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(60 + index as u64);
            fs::File::open(&source)?.set_modified(built_at)?;
            let cargo_alias = root.join("cargo-deps");
            fs::hard_link(&source, &cargo_alias)?;
            let destination = root.join(run);
            fs::create_dir(&destination)?;
            let directory = fs::File::open(&destination)?;
            copy_build_output(&root, &source, &directory, "kernel.elf", &cache)?;
            let output = destination.join("kernel.elf");
            let metadata = output.metadata()?;
            assert_eq!(metadata.modified()?, source.metadata()?.modified()?);
            assert_eq!(metadata.mode() & 0o777, 0o400);
            assert_eq!(metadata.nlink(), 1);
            assert_eq!(fs::read(&output)?, data);
            assert!(copy_build_output(&root, &source, &directory, "kernel.elf", &cache).is_err());
            inodes.push(metadata.ino());
            fs::remove_file(cargo_alias)?;
            fs::remove_file(&source)?;
        }
        assert_ne!(inodes[0], inodes[1]);
        assert_eq!(fs::read_dir(&cache)?.count(), 1);
        let second = root.join("second/kernel.elf");
        #[cfg(target_os = "macos")]
        {
            // ATTR_CMNEXT_PRIVATESIZE excludes APFS extents shared with the blob.
            let f = fs::File::open(&second)?;
            let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
            ensure!(unsafe { libc::fstatfs(f.as_raw_fd(), volume.as_mut_ptr()) } == 0);
            let volume = unsafe { volume.assume_init() };
            if unsafe { std::ffi::CStr::from_ptr(volume.f_fstypename.as_ptr()) }.to_bytes()
                == b"apfs"
            {
                let mut attrs = libc::attrlist {
                    bitmapcount: 5,
                    reserved: 0,
                    commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
                    volattr: 0,
                    dirattr: 0,
                    fileattr: 0,
                    forkattr: libc::ATTR_CMNEXT_PRIVATESIZE,
                };
                let mut reply = [0u8; 32];
                ensure!(
                    unsafe {
                        libc::fgetattrlist(
                            f.as_raw_fd(),
                            (&mut attrs as *mut libc::attrlist).cast(),
                            reply.as_mut_ptr().cast(),
                            reply.len(),
                            libc::FSOPT_ATTR_CMN_EXTENDED.into(),
                        )
                    } == 0
                );
                assert_eq!(u32::from_ne_bytes(reply[..4].try_into()?), 32);
                assert_ne!(
                    u32::from_ne_bytes(reply[20..24].try_into()?) & libc::ATTR_CMNEXT_PRIVATESIZE,
                    0
                );
                let private = i64::from_ne_bytes(reply[24..32].try_into()?);
                assert_eq!(private, 0);
                println!(
                    "repeat_payload_bytes={} repeat_apfs_private_bytes={private}",
                    data.len()
                );
            }
        }
        fs::set_permissions(
            &second,
            <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
        )?;
        fs::write(second, b"modified")?;
        assert_eq!(fs::read(root.join("first/kernel.elf"))?, data);
        Ok(())
    }

    #[test]
    fn normal_build_rejects_all_ambient_trace_values() {
        assert!(compile_trace_absent(None));
        for value in ["", "0", "1", "unknown"] {
            assert!(!compile_trace_absent(Some(std::ffi::OsStr::new(value))));
        }
    }
    #[test]
    fn only_the_pinned_provider_at_its_own_path_is_admitted() {
        let root = Path::new("/tmp/Kagiroi");
        let current_path = root.join(QEMU_PATH);
        let current_digest = format!("sha256:{QEMU_SHA}");
        // The provider before this one: a real build with a real digest.
        let prior_path =
            root.join("out/toolchains/qemu-virgl-metal-native-v18/prefix/bin/qemu-system-aarch64");
        let prior_digest =
            "sha256:ae0e2ad5a55a56b889b2af96669c818c42862311b09c397ba30e650f9509cdcd";
        assert!(qemu_pin_matches(root, &current_path, &current_digest));
        for (path, digest) in [
            (&prior_path, prior_digest),
            (&prior_path, current_digest.as_str()),
            (&current_path, prior_digest),
            (&current_path, "sha256:unknown"),
        ] {
            assert!(!qemu_pin_matches(root, path, digest));
        }
    }

    #[test]
    fn fixed_profile_cannot_gain_net_secret_fallback_or_acceptance() {
        Profile::fixed().validate().unwrap();
        for mutate in 0..9 {
            let mut p = Profile::fixed();
            match mutate {
                0 => p.nic = "user".into(),
                1 => p.secret_projection = true,
                2 => p.machine = "virt,accel=tcg".into(),
                3 => p.display = "none".into(),
                4 => p.acceptance_eligible = true,
                5 => p.release_proof = true,
                6 => p.guest_budget_secs = 181,
                7 => p.gpu = "virtio-gpu-device".into(),
                _ => {
                    p.input_devices[0] =
                        "virtio-iommu-pci,id=input-iommu,addr=02.0,granule=host".into()
                }
            };
            assert!(p.validate().is_err());
        }
    }
    #[test]
    fn another_display_size_or_scale_is_refused_with_its_reason() {
        assert_eq!(device_display(GPU_DEVICE), Some(REFERENCE_DISPLAY));
        let mut profile = Profile::fixed();
        profile.gpu = profile
            .gpu
            .replace("xres=1280,yres=720", "xres=1920,yres=1080");
        let error = profile.validate().unwrap_err().to_string();
        assert!(
            error.starts_with("MAC_GRAPHICS_DISPLAY_SIZE_FIXED: ")
                && error.contains("captured at 1280x720")
                && error.contains("1920x1080 was requested"),
            "{error}"
        );
        profile.gpu = "virtio-gpu-device".into();
        assert_eq!(
            profile.validate().unwrap_err().to_string(),
            "MAC_GRAPHICS_DISPLAY_SIZE_MISSING"
        );
        // Scale 1 is the build that is given no scale at all.
        require_reference_scale(None).unwrap();
        for requested in ["4", "8", ""] {
            assert_eq!(
                require_reference_scale(Some(std::ffi::OsStr::new(requested)))
                    .unwrap_err()
                    .to_string(),
                format!(
                    "MAC_GRAPHICS_DISPLAY_SCALE_FIXED: {CONTRACT} is compared with references captured at scale 1; KAGIROI_UI_SCALE_QUARTERS={requested} was requested"
                )
            );
        }
        for device in [
            "xres=1280",
            "xres=1280,yres=720,xres=1",
            "xres=,yres=720",
            "xres=0,yres=720",
            "xres=+1,yres=2",
        ] {
            assert_eq!(device_display(device), None, "{device}");
        }
    }
    #[test]
    fn unknown_profile_fields_and_device_reordering_are_rejected() {
        let mut v = serde_json::to_value(Profile::fixed()).unwrap();
        v["custom_qemu_args"] = json!(["-netdev", "user"]);
        assert!(serde_json::from_value::<Profile>(v).is_err());
        let mut p = Profile::fixed();
        p.input_devices.swap(0, 1);
        assert!(p.validate().is_err());
    }
    #[test]
    fn capture_is_blocked_without_exact_broker_identity() {
        let c = MacGraphicsWorkloadCommand::Capture {
            workload_root: "/tmp/fake".into(),
            manifest_sha256: "0".repeat(64),
            evidence_root: "/tmp/fake-new".into(),
        };
        assert!(
            run(&c)
                .unwrap_err()
                .to_string()
                .starts_with("MAC_GRAPHICS_CAPTURE_EXACT_CLASS_REQUIRED")
        );
    }

    #[test]
    fn retained_workspace_path_rejects_traversal_foreign_and_symlink_ancestors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("private");
        fs::write(&secret, b"private").unwrap();
        fs::create_dir(root.join("out")).unwrap();
        fs::write(root.join("out/input"), b"candidate").unwrap();
        assert!(stable_file(&root, &root.join("out/input"), 16).is_ok());
        assert!(stable_file(&root, &root.join("out/../../private"), 16).is_err());
        assert!(stable_file(&root, &secret, 16).is_err());
        std::os::unix::fs::symlink(outside.path(), root.join("out/foreign")).unwrap();
        assert!(stable_file(&root, &root.join("out/foreign/private"), 16).is_err());
        assert!(BoundParent::open(&root, &root.join("out/foreign/new-output")).is_err());
    }

    #[test]
    fn retained_parent_rebound_hardlink_and_budget_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("out/parent")).unwrap();
        let input = root.join("out/parent/input");
        fs::write(&input, b"candidate").unwrap();
        assert!(stable_file(&root, &input, 4).is_err());
        fs::hard_link(&input, root.join("out/alias")).unwrap();
        assert!(stable_file(&root, &input, 16).is_err());
        let retained = BoundParent::open(&root, &root.join("out/parent/new-output")).unwrap();
        fs::rename(root.join("out/parent"), root.join("out/original")).unwrap();
        fs::create_dir(root.join("out/parent")).unwrap();
        assert!(retained.verify().is_err());
    }
}
