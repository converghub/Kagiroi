//! The interactive desktop profile of `xtask --arch aarch64 run --desktop`.
//!
//! DisplayOS drives one virtio-gpu function: a PCI device behind virtio-iommu,
//! bound by OrchestratorOS. A run without that topology boots, but its screen
//! stays inactive. This profile adds the topology and picks who draws:
//! VirGL when this checkout holds the pinned Mac provider, the CPU with
//! virtio-gpu 2D otherwise. The guest reports the renderer it actually uses
//! (`shell fps`, the Frame panel, `DawnRendererSelected`).
//!
//! The profile also attaches the checkout's disk, so a saved shell
//! composition survives a restart. It is a modern `virtio-blk-pci` behind the
//! same virtio-iommu, which OrchestratorOS qualifies together with the inputs
//! and the GPU and binds to StorageOS.
use anyhow::{Context, Result, bail, ensure};
use libos_common::display_size::DisplaySize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum DesktopRenderer {
    /// GPU when the provider is installed and a window is shown, else CPU.
    #[default]
    Auto,
    /// Require the GPU path; fail with the reason when it is unavailable.
    Gpu,
    /// CPU drawing with virtio-gpu 2D on the standard QEMU.
    Cpu,
}

/// Same function and properties as the fixed graphics profiles, without a size.
const DEVICE_BASE: &str = "id=video0,addr=0x5,iommu_platform=on,disable-legacy=on,edid=off";

fn size_properties(display: libos_common::display_size::DisplaySize) -> String {
    format!("xres={},yres={}", display.width, display.height)
}

/// The device properties for a display of the given size.
fn device_properties(display: libos_common::display_size::DisplaySize) -> String {
    format!("{DEVICE_BASE},{}", size_properties(display))
}

/// One `-device` value for the display at PCI function 5: the model and a
/// size, with the properties every graphics profile shares.
pub(crate) fn display_device(
    model: &str,
    display: libos_common::display_size::DisplaySize,
) -> String {
    format!("{model},{}", device_properties(display))
}
const GPU_FEATURE: &str = "dawn-virgl";

/// A new disk retains the original StorageOS prefix and contains a formatted home extent.
pub(crate) const DISK_BYTES: u64 = crate::storage::desktop_home::IMAGE_BYTES;
/// Where the checkout keeps its disk, under `out/`. Not a regenerable output:
/// the storage lifecycle neither drops nor compresses this directory.
const DEFAULT_DISK: &str = "desktop/disk.img";
/// `--desktop-disk none` starts the desktop without a disk.
const NO_DISK: &str = "none";
/// The disk sits at a fixed slot, like the IOMMU (2), the inputs (3, 4) and
/// the GPU (5). The virt board routes slot + pin over four INTx lines, and
/// OrchestratorOS grants each member of the cohort its own line: slot 6 gets
/// line 2. QEMU's first free slot would be 1 when the default NIC is off (the
/// GPU profile), which shares line 1 with the GPU, and StorageOS's creation
/// then stops at its BootInfo binding.
const DISK_DEVICE: &str =
    "virtio-blk-pci,drive=desktop-disk,addr=0x6,iommu_platform=on,disable-legacy=on";

/// The disk `--desktop-disk` names: the checkout's own image when omitted,
/// none for `none`, otherwise that path (relative to the checkout).
pub(crate) fn disk_path(arg: Option<&Path>, root: &Path, out_dir: &Path) -> Option<PathBuf> {
    match arg {
        None => Some(root.join(out_dir).join(DEFAULT_DISK)),
        Some(path) if path == Path::new(NO_DISK) => None,
        Some(path) => Some(root.join(path)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiskState {
    Created,
    HomeAdded,
    Reused,
}

fn validate_disk_path(path: &Path) -> Result<()> {
    ensure!(
        path.to_str()
            .is_some_and(|text| !text.contains([',', '\n', '\r'])),
        "DESKTOP_DISK_PATH_INVALID: QEMU's -drive cannot name {}",
        path.display()
    );
    Ok(())
}

/// Publish a complete image on first use. A legacy 8 MiB image gains its home
/// extent at EOF. Existing user data and disks with other layouts are preserved.
pub(crate) fn prepare_disk(path: &Path) -> Result<DiskState> {
    validate_disk_path(path)?;
    if !path.try_exists()? && crate::storage::desktop_home::create(path)? {
        return Ok(DiskState::Created);
    }
    let meta = std::fs::metadata(path)
        .with_context(|| format!("DESKTOP_DISK_UNREADABLE: {}", path.display()))?;
    ensure!(
        meta.is_file(),
        "DESKTOP_DISK_NOT_A_FILE: {}",
        path.display()
    );
    let prefix = crate::storage::desktop_home::PREFIX_BYTES;
    ensure!(
        meta.len() >= prefix,
        "DESKTOP_DISK_TOO_SMALL: {} has {} bytes; the storage layout needs {prefix}",
        path.display(),
        meta.len()
    );
    if crate::storage::desktop_home::extend_legacy(path)? {
        Ok(DiskState::HomeAdded)
    } else {
        Ok(DiskState::Reused)
    }
}

/// Attach only the selected disk. Building its arguments must not create
/// an image or extend a legacy image as prepare_disk does for the desktop.
pub(crate) fn disk_qemu_args(path: Option<&Path>) -> Result<Vec<String>> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    validate_disk_path(path)?;
    Ok(vec![
        "-drive".to_owned(),
        format!("if=none,id=desktop-disk,format=raw,file={}", path.display()),
        "-device".to_owned(),
        DISK_DEVICE.to_owned(),
    ])
}

pub(crate) fn disk_summary(disk: Option<(&Path, DiskState)>) -> String {
    match disk {
        Some((path, DiskState::Created)) => format!(
            "💾 desktop: disk={} (new: {} MiB, with a persistent home volume)",
            path.display(),
            DISK_BYTES >> 20
        ),
        Some((path, DiskState::HomeAdded)) => format!(
            "💾 desktop: disk={} (persistent home appended; existing StorageOS data kept)",
            path.display()
        ),
        Some((path, DiskState::Reused)) => {
            format!(
                "💾 desktop: disk={} (kept from earlier runs)",
                path.display()
            )
        }
        None => "💾 desktop: no disk (--desktop-disk none): `shell save` lasts for this run only"
            .to_owned(),
    }
}

/// A restart the person asked for starts the machine again in the same QEMU,
/// with the same disk and display. Every other run keeps `-no-reboot`, where a
/// reset ends QEMU; the later `-action` wins. A shutdown ends QEMU everywhere.
/// The wall clock stays right: its base is the boot epoch of this QEMU, and a
/// reset does not set the physical counter back.
const RESTART_IN_PLACE: [&str; 2] = ["-action", "reboot=reset"];

/// Human-operated desktops use UHD. The fixed capture profiles and ordinary
/// image builds retain DisplaySize::DEFAULT.
pub(crate) const DEFAULT_DISPLAY: DisplaySize = DisplaySize {
    width: 3840,
    height: 2160,
};

/// The largest framebuffer the desktop is started with: 3840x2160. DisplayOS
/// reserves its window pixels for at most this many, and the GPU renderer's
/// one DMA region (three framebuffers and its textures) has to fit a single
/// 128 MiB allocation.
const FRAMEBUFFER_MAX_BYTES: u64 = 3840 * 2160 * 4;
const _: () = assert!(DEFAULT_DISPLAY.bgra_bytes() <= FRAMEBUFFER_MAX_BYTES);

/// Resolve the pair once, then pass it to both the image build and the device.
/// An explicit --res wins over a complete framebuffer environment pair.
pub(crate) fn display_size(
    requested: Option<&str>,
    environment: &crate::env::image_build_profile::ImageBuildEnvironment,
) -> Result<DisplaySize> {
    let size = if let Some(text) = requested {
        let (width, height) = crate::env::env_utils::parse_res_string(text)
            .with_context(|| format!("DESKTOP_SIZE_INVALID: {text} (expected <width>x<height>)"))?;
        DisplaySize { width, height }
    } else if let (Some(width), Some(height)) = (
        environment.framebuffer_width.as_deref(),
        environment.framebuffer_height.as_deref(),
    ) {
        DisplaySize {
            width: width.parse().context("invalid KAGIROI_FB_MIN_W")?,
            height: height.parse().context("invalid KAGIROI_FB_MIN_H")?,
        }
    } else {
        DEFAULT_DISPLAY
    };
    check_size(size.width, size.height)?;
    Ok(size)
}

/// Every desktop has the large image profile. At UHD the framebuffer uses
/// 8,100 pages and the full VirGL arena another 26,826, before the service
/// images, the window pool and the shell's private copies. At any size a
/// person opens programs, and the pages of each count in the same table:
/// 65,536 rows were full at the tenth window, with memory to spare.
///
/// `live`: the Kernel can take newer code while it runs (`cmd::live_core`).
pub(crate) fn desktop_kernel_features(
    live: bool,
    environment: &crate::env::image_build_profile::ImageBuildEnvironment,
) -> Option<String> {
    let mut features = None;
    for (wanted, feature) in [
        (true, "aarch64-large-user-images"),
        (live, "aarch64-live-kernel"),
    ] {
        if wanted {
            features = crate::env::image_build_profile::append_kernel_feature(
                features
                    .as_deref()
                    .or(environment.kernel_features.as_deref()),
                environment.kernel_features_alias.as_deref(),
                feature,
            )
            .or(features);
        }
    }
    features
}

/// The smallest size a resizable display starts at or follows; DisplayOS
/// ignores smaller requests (`DISPLAY_MODE_MIN`).
const RESIZE_MIN: (u32, u32) = (640, 400);

/// Refuse a size the guest cannot hold here, with the reason, instead of
/// booting a guest that stops before its first frame.
pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
    let bytes = u128::from(width) * u128::from(height) * 4;
    if width == 0 || height == 0 || bytes > u128::from(FRAMEBUFFER_MAX_BYTES) {
        bail!(
            "DESKTOP_SIZE_UNSUPPORTED: {width}x{height} needs {bytes} bytes of framebuffer; the desktop holds at most {FRAMEBUFFER_MAX_BYTES} (3840x2160)"
        );
    }
    Ok(())
}

/// Resolve the layout against the visible display, never the reservation.
/// The 4K class uses two physical pixels per unit even in GPU mode. A user
/// can still request a 1:1 desktop for the same display.
pub(crate) fn desktop_scale(
    requested: Option<&str>,
    initial: (u32, u32),
) -> Result<libos_common::display_scale::DisplayScale> {
    let large = initial.0 >= 3200 && initial.1 >= 1800;
    let scale = parse_scale(requested.unwrap_or(if large { "2" } else { "1" }))?;
    check_scale(scale, initial)?;
    Ok(scale)
}

pub(crate) fn gpu_scale(scale: libos_common::display_scale::DisplayScale) -> bool {
    matches!(scale.quarters(), 4 | 8)
}

/// The scale `--scale` names: 1, 1.25, 1.5, 1.75, 2, 3 or 4.
pub(crate) fn parse_scale(text: &str) -> Result<libos_common::display_scale::DisplayScale> {
    libos_common::display_scale::DisplayScale::parse(text).with_context(|| {
        format!("DESKTOP_SCALE_INVALID: {text} (expected 1, 1.25, 1.5, 1.75, 2, 3 or 4)")
    })
}

/// Refuse a scale the display cannot hold: the desktop is laid out in units
/// of `scale` pixels and needs 640x400 of them. `smallest` is the smallest
/// size the display takes in this run: the size itself, or where a resizable
/// display starts.
pub(crate) fn check_scale(
    scale: libos_common::display_scale::DisplayScale,
    smallest: (u32, u32),
) -> Result<()> {
    let (width, height) = smallest;
    if !scale.fits(width, height) {
        let (min_w, min_h) = scale.min_display();
        let (units_w, units_h) = libos_common::display_scale::MIN_UNITS;
        bail!(
            "DESKTOP_SCALE_TOO_LARGE_FOR_DISPLAY: {width}x{height} at scale {scale} leaves {}x{} units; the desktop needs {units_w}x{units_h} (scale {scale} needs at least {min_w}x{min_h})",
            scale.units_in(width),
            scale.units_in(height)
        );
    }
    Ok(())
}

/// What the image build hears about the scale: nothing at 1x, so the default
/// build is the one every other run makes.
pub(crate) fn scale_build_value(
    scale: libos_common::display_scale::DisplayScale,
) -> Option<String> {
    (!scale.is_one()).then(|| scale.quarters().to_string())
}

/// What the host can offer, observed once by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Verified,
    NotInstalled,
    Mismatch,
    UnsupportedHost,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DesktopProfile {
    pub gpu: bool,
    /// Why the CPU was chosen; empty for the GPU.
    pub reason: &'static str,
    pub device: String,
    /// The provider ships no option ROMs, so QEMU's default NIC cannot load there.
    pub without_default_nic: bool,
    pub qemu_binary: Option<String>,
    pub display_backend: Option<String>,
    pub library_search_path: Option<String>,
}

impl DesktopProfile {
    /// Give the display the size the image is built for. The guest takes its
    /// framebuffer from the same pair, so the scanout and the device agree.
    pub(crate) fn sized(mut self, width: u32, height: u32) -> Self {
        self.device = self.device.replace(
            &size_properties(DEFAULT_DISPLAY),
            &format!("xres={width},yres={height}"),
        );
        self
    }
    /// A display whose size changes while the guest runs. The image reserves
    /// `reserved` (what `sized` was given); the device starts at `start` and
    /// offers EDID, which is how DisplayOS knows to follow the size its window
    /// or a remote viewer asks for. Call after `sized`.
    pub(crate) fn resizable(
        mut self,
        start: (u32, u32),
        reserved: (u32, u32),
        own_window: bool,
    ) -> Result<Self> {
        ensure!(
            start.0 >= RESIZE_MIN.0
                && start.1 >= RESIZE_MIN.1
                && start.0 <= reserved.0
                && start.1 <= reserved.1,
            "DESKTOP_START_SIZE_OUTSIDE_RESERVATION: {}x{} must be at least {}x{} and inside the reserved {}x{} (--res)",
            start.0,
            start.1,
            RESIZE_MIN.0,
            RESIZE_MIN.1,
            reserved.0,
            reserved.1
        );
        let fixed = format!("edid=off,xres={},yres={}", reserved.0, reserved.1);
        ensure!(
            self.device.contains(&fixed),
            "DESKTOP_RESIZE_PROFILE_MISMATCH: {}",
            self.device
        );
        self.device = self.device.replace(
            &fixed,
            &format!("edid=on,xres={},yres={}", start.0, start.1),
        );
        // A window the person can drag to another size: QEMU then asks the
        // guest for that size instead of only scaling the picture. The GPU
        // renderer's window keeps its GL context.
        if cfg!(target_os = "macos") && own_window {
            let window = self.display_backend.as_deref().unwrap_or("cocoa");
            self.display_backend = Some(format!("{window},zoom-to-fit=on"));
        }
        Ok(self)
    }
    /// The guest records full-resolution brushes at either integer scale.
    pub(crate) fn scaled(self, scale: libos_common::display_scale::DisplayScale) -> Result<Self> {
        ensure!(
            gpu_scale(scale) || !self.gpu,
            "DESKTOP_SCALE_NEEDS_CPU_RENDERER: the GPU renderer supports 1x and 2x; use --desktop-renderer cpu for other scales"
        );
        Ok(self)
    }
    /// The offline Windows profile must also exclude QEMU's implicit NIC
    /// when a fractional scale or missing provider selects the CPU renderer.
    pub(crate) fn windows_guest(mut self, with_net: bool) -> Self {
        self.without_default_nic = !with_net;
        self
    }
    pub(crate) fn qemu_args(&self) -> Vec<String> {
        let mut args = vec!["-device".to_owned(), self.device.clone()];
        args.extend(RESTART_IN_PLACE.map(str::to_owned));
        if self.without_default_nic {
            args.extend(["-nic".to_owned(), "none".to_owned()]);
        }
        args
    }
    pub(crate) fn summary(&self) -> String {
        if self.gpu {
            "🖥  desktop: renderer=gpu (virtio-gpu VirGL, pinned Mac provider)".to_owned()
        } else {
            format!(
                "🖥  desktop: renderer=cpu (virtio-gpu 2D) reason={}",
                self.reason
            )
        }
    }
}

/// Decide the profile from observed facts. No I/O, so every branch is tested.
pub(crate) fn resolve(
    requested: DesktopRenderer,
    provider: Provider,
    headless: bool,
    with_net: bool,
    root: &Path,
) -> Result<DesktopProfile> {
    // DisplayOS already demultiplexes the GPU and keyboard on one INTx.
    // This releases a dedicated line for NetworkOS alongside StorageOS.
    let properties = device_properties(DEFAULT_DISPLAY);
    let properties = if with_net {
        properties.replace("addr=0x5,", "addr=0x7,")
    } else {
        properties
    };
    let unavailable = match provider {
        _ if requested == DesktopRenderer::Cpu => Some("requested"),
        Provider::UnsupportedHost => Some("host_is_not_mac_arm64"),
        Provider::NotInstalled => Some("provider_not_installed"),
        Provider::Mismatch => Some("provider_pin_mismatch"),
        // The GL scanout needs the window's context.
        Provider::Verified if headless => Some("headless"),
        Provider::Verified => None,
    };
    if let Some(reason) = unavailable {
        if requested == DesktopRenderer::Gpu {
            bail!(
                "DESKTOP_GPU_UNAVAILABLE: {reason} (install the provider with `python3 scripts/kagiroi_dawn_provider.py`, or use --desktop-renderer cpu)"
            );
        }
        return Ok(DesktopProfile {
            gpu: false,
            reason,
            device: format!("virtio-gpu-pci,{properties}"),
            without_default_nic: false,
            qemu_binary: None,
            display_backend: None,
            library_search_path: None,
        });
    }
    let (qemu, library_search_path) = crate::cmd::mac_graphics_workload::dawn_provider_launch(root);
    Ok(DesktopProfile {
        gpu: true,
        reason: "",
        device: format!("virtio-gpu-gl-pci,{properties}"),
        without_default_nic: !with_net,
        qemu_binary: Some(qemu.display().to_string()),
        display_backend: Some("cocoa,gl=es".to_owned()),
        library_search_path: Some(library_search_path),
    })
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..n]);
    }
}

/// The provider counts only when all five pinned files are present and match.
pub(crate) fn observe_provider(root: &Path) -> Provider {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Provider::UnsupportedHost;
    }
    let files: Vec<(PathBuf, &str)> = crate::cmd::mac_graphics_workload::dawn_provider_files(root);
    if files.iter().any(|(path, _)| !path.is_file()) {
        return Provider::NotInstalled;
    }
    if files
        .iter()
        .all(|(path, pin)| sha256_file(path).is_ok_and(|actual| actual == *pin))
    {
        Provider::Verified
    } else {
        Provider::Mismatch
    }
}

/// Options of `run` that the profile owns or that would contradict it.
pub(crate) struct CallerOptions<'a> {
    pub aarch64: bool,
    pub virtio_input: bool,
    pub iommu: bool,
    pub qemu_binary: Option<&'a str>,
    pub display_backend: Option<&'a str>,
    pub qemu_extra: &'a [String],
    pub capture: bool,
    /// `--virtio-blk` or `--virtio-blk-extra` was given.
    pub virtio_blk: bool,
}

pub(crate) fn validate(options: &CallerOptions<'_>, profile: &DesktopProfile) -> Result<()> {
    ensure!(options.aarch64, "DESKTOP_REQUIRES_AARCH64");
    ensure!(
        options.iommu && !options.virtio_input,
        "DESKTOP_OWNS_INPUT_AND_IOMMU"
    );
    ensure!(!options.capture, "DESKTOP_IS_NOT_A_CAPTURE_PROFILE");
    ensure!(
        !options.qemu_extra.iter().any(|arg| {
            [
                "virtio-gpu",
                "virtio-vga",
                "virtio-keyboard",
                "virtio-mouse",
                "virtio-tablet",
                "virtio-iommu",
            ]
            .iter()
            .any(|model| arg.contains(model))
        }),
        "DESKTOP_OWNS_DISPLAY_AND_INPUT_DEVICES"
    );
    // The cohort OrchestratorOS qualifies takes one block device.
    ensure!(
        !options.virtio_blk
            && !options
                .qemu_extra
                .iter()
                .any(|arg| arg.contains("virtio-blk")),
        "DESKTOP_OWNS_THE_DISK: choose it with --desktop-disk <path|none>"
    );
    if profile.gpu {
        ensure!(
            options.qemu_binary.is_none() && options.display_backend.is_none(),
            "DESKTOP_GPU_OWNS_QEMU_AND_DISPLAY"
        );
    }
    Ok(())
}

/// Features DisplayOS is built with for this profile.
pub(crate) fn displayos_features(current: Option<&str>, gpu: bool) -> Option<String> {
    let mut features: Vec<&str> = current
        .unwrap_or_default()
        .split([',', ' '])
        .filter(|f| !f.is_empty())
        .collect();
    let had = features.iter().any(|f| f.starts_with(GPU_FEATURE));
    if gpu && !had {
        features.push(GPU_FEATURE);
    } else if !gpu && had {
        // One renderer per build: the CPU profile is the default build.
        features.retain(|f| !f.starts_with(GPU_FEATURE));
    } else {
        return current.map(str::to_owned);
    }
    Some(features.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static Path {
        Path::new("/checkout")
    }

    #[test]
    fn auto_takes_the_gpu_only_with_a_verified_provider_and_a_window() {
        let gpu = resolve(
            DesktopRenderer::Auto,
            Provider::Verified,
            false,
            false,
            root(),
        )
        .unwrap();
        assert!(gpu.gpu);
        assert_eq!(
            gpu.device,
            "virtio-gpu-gl-pci,id=video0,addr=0x5,iommu_platform=on,disable-legacy=on,edid=off,xres=3840,yres=2160"
        );
        assert_eq!(
            display_device(
                "virtio-gpu-pci",
                libos_common::display_size::DisplaySize::new(1920, 1080).unwrap()
            ),
            "virtio-gpu-pci,id=video0,addr=0x5,iommu_platform=on,disable-legacy=on,edid=off,xres=1920,yres=1080"
        );
        assert_eq!(gpu.display_backend.as_deref(), Some("cocoa,gl=es"));
        assert_eq!(
            gpu.qemu_args()[2..],
            ["-action", "reboot=reset", "-nic", "none"]
        );
        let with_net = resolve(
            DesktopRenderer::Auto,
            Provider::Verified,
            false,
            true,
            root(),
        )
        .unwrap();
        assert_eq!(with_net.qemu_args()[2..], RESTART_IN_PLACE);
        assert!(
            gpu.qemu_binary
                .as_deref()
                .unwrap()
                .starts_with("/checkout/out/toolchains/")
        );
        assert!(
            gpu.library_search_path
                .as_deref()
                .unwrap()
                .contains("ANGLE.xcarchive")
        );
        for (provider, headless, reason) in [
            (Provider::Verified, true, "headless"),
            (Provider::NotInstalled, false, "provider_not_installed"),
            (Provider::Mismatch, false, "provider_pin_mismatch"),
            (Provider::UnsupportedHost, false, "host_is_not_mac_arm64"),
        ] {
            let cpu = resolve(DesktopRenderer::Auto, provider, headless, false, root()).unwrap();
            assert_eq!(
                (cpu.gpu, cpu.reason, cpu.device.as_str()),
                (
                    false,
                    reason,
                    "virtio-gpu-pci,id=video0,addr=0x5,iommu_platform=on,disable-legacy=on,edid=off,xres=3840,yres=2160"
                )
            );
            assert!(cpu.qemu_binary.is_none() && cpu.display_backend.is_none());
            assert_eq!(
                cpu.qemu_args(),
                ["-device", cpu.device.as_str(), "-action", "reboot=reset"]
            );
            assert!(cpu.library_search_path.is_none());
        }
    }

    #[test]
    fn windows_network_choice_survives_renderer_selection() {
        for renderer in [DesktopRenderer::Cpu, DesktopRenderer::Gpu] {
            for with_net in [false, true] {
                let profile = resolve(renderer, Provider::Verified, false, with_net, root())
                    .unwrap()
                    .windows_guest(with_net);
                let args = profile.qemu_args();
                assert_eq!(args.ends_with(&["-nic".into(), "none".into()]), !with_net);
            }
        }
    }

    #[test]
    fn an_explicit_renderer_is_never_replaced_silently() {
        let cpu = resolve(
            DesktopRenderer::Cpu,
            Provider::Verified,
            false,
            false,
            root(),
        )
        .unwrap();
        assert_eq!((cpu.gpu, cpu.reason), (false, "requested"));
        for (provider, headless) in [
            (Provider::NotInstalled, false),
            (Provider::Mismatch, false),
            (Provider::UnsupportedHost, false),
            (Provider::Verified, true),
        ] {
            let error =
                resolve(DesktopRenderer::Gpu, provider, headless, false, root()).unwrap_err();
            assert!(error.to_string().starts_with("DESKTOP_GPU_UNAVAILABLE"));
        }
        assert!(
            resolve(
                DesktopRenderer::Gpu,
                Provider::Verified,
                false,
                false,
                root()
            )
            .unwrap()
            .gpu
        );
    }

    #[test]
    fn the_profile_owns_its_devices_and_rejects_a_second_owner() {
        let gpu = resolve(
            DesktopRenderer::Auto,
            Provider::Verified,
            false,
            false,
            root(),
        )
        .unwrap();
        let cpu = resolve(
            DesktopRenderer::Cpu,
            Provider::Verified,
            false,
            false,
            root(),
        )
        .unwrap();
        let base = |extra: &'static [String]| CallerOptions {
            aarch64: true,
            virtio_input: false,
            iommu: true,
            qemu_binary: None,
            display_backend: None,
            qemu_extra: extra,
            capture: false,
            virtio_blk: false,
        };
        assert!(validate(&base(&[]), &gpu).is_ok());
        assert!(validate(&base(&[]), &cpu).is_ok());
        assert!(
            validate(
                &CallerOptions {
                    aarch64: false,
                    ..base(&[])
                },
                &cpu
            )
            .is_err()
        );
        assert!(
            validate(
                &CallerOptions {
                    virtio_input: true,
                    ..base(&[])
                },
                &cpu
            )
            .is_err()
        );
        assert!(
            validate(
                &CallerOptions {
                    iommu: false,
                    ..base(&[])
                },
                &cpu
            )
            .is_err()
        );
        assert!(
            validate(
                &CallerOptions {
                    capture: true,
                    ..base(&[])
                },
                &cpu
            )
            .is_err()
        );
        let extra: &'static [String] =
            Box::leak(Box::new(["virtio-gpu-device,id=video0".to_owned()]));
        assert!(validate(&base(extra), &cpu).is_err());
        // A person may pick another standard QEMU or display for the CPU profile only.
        let own = CallerOptions {
            qemu_binary: Some("/opt/qemu"),
            display_backend: Some("cocoa"),
            ..base(&[])
        };
        assert!(validate(&own, &cpu).is_ok());
        assert!(validate(&own, &gpu).is_err());
        // The disk is the profile's: a second one or a hand-made one is refused.
        let disk = CallerOptions {
            virtio_blk: true,
            ..base(&[])
        };
        assert!(
            validate(&disk, &cpu)
                .unwrap_err()
                .to_string()
                .starts_with("DESKTOP_OWNS_THE_DISK")
        );
        let extra: &'static [String] = Box::leak(Box::new(["virtio-blk-pci,drive=d1".to_owned()]));
        assert!(validate(&base(extra), &gpu).is_err());
    }

    #[test]
    fn the_disk_is_the_checkouts_own_unless_named_or_declined() {
        let out = Path::new("out");
        assert_eq!(
            disk_path(None, root(), out),
            Some(PathBuf::from("/checkout/out/desktop/disk.img"))
        );
        assert_eq!(
            disk_path(None, root(), Path::new("/elsewhere/out")),
            Some(PathBuf::from("/elsewhere/out/desktop/disk.img"))
        );
        assert_eq!(disk_path(Some(Path::new("none")), root(), out), None);
        assert_eq!(
            disk_path(Some(Path::new("my.img")), root(), out),
            Some(PathBuf::from("/checkout/my.img"))
        );
        assert_eq!(
            disk_path(Some(Path::new("/tmp/a.img")), root(), out),
            Some(PathBuf::from("/tmp/a.img"))
        );
    }

    #[test]
    fn a_new_disk_has_a_zeroed_storage_prefix_and_keeps_guest_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out/desktop/disk.img");
        assert_eq!(prepare_disk(&path).unwrap(), DiskState::Created);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, DISK_BYTES);
        let prefix = crate::storage::desktop_home::PREFIX_BYTES as usize;
        assert!(bytes[..prefix].iter().all(|b| *b == 0));
        assert_eq!(
            &bytes[prefix..prefix + 8],
            abi::storage::persistent_pages::MAGIC
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // What the guest wrote stays: the next run reuses the file as it is.
        let mut written = bytes;
        written[4096] = 0x5a;
        std::fs::write(&path, &written).unwrap();
        assert_eq!(prepare_disk(&path).unwrap(), DiskState::Reused);
        assert_eq!(std::fs::read(&path).unwrap(), written);
        assert!(disk_summary(Some((&path, DiskState::Reused))).contains("kept"));
        assert_eq!(
            disk_qemu_args(Some(Path::new("/checkout/out/desktop/disk.img"))).unwrap(),
            [
                "-drive",
                "if=none,id=desktop-disk,format=raw,file=/checkout/out/desktop/disk.img",
                "-device",
                "virtio-blk-pci,drive=desktop-disk,addr=0x6,iommu_platform=on,disable-legacy=on",
            ]
        );
        assert!(disk_summary(None).contains("this run only"));
    }

    #[test]
    fn disk_arguments_validate_the_name_without_preparing_an_image() {
        assert!(disk_qemu_args(None).unwrap().is_empty());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample disk.img");
        let args = disk_qemu_args(Some(&path)).unwrap();
        assert!(args[1].ends_with(&format!(",file={}", path.display())));
        assert!(!path.exists());
        std::fs::write(&path, b"preserved").unwrap();
        assert_eq!(disk_qemu_args(Some(&path)).unwrap(), args);
        assert_eq!(std::fs::read(path).unwrap(), b"preserved");
        for name in ["a,b.img", "a\nb.img", "a\rb.img"] {
            let error = disk_qemu_args(Some(&dir.path().join(name))).unwrap_err();
            assert!(error.to_string().starts_with("DESKTOP_DISK_PATH_INVALID"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"disk\xff.img");
            assert!(disk_qemu_args(Some(&dir.path().join(name))).is_err());
        }
    }

    #[test]
    fn a_disk_qemu_cannot_name_or_the_layout_cannot_fit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.img");
        std::fs::write(&small, [0u8; 512]).unwrap();
        for (path, code) in [
            (small.clone(), "DESKTOP_DISK_TOO_SMALL"),
            (dir.path().to_path_buf(), "DESKTOP_DISK_NOT_A_FILE"),
            (dir.path().join("a,b.img"), "DESKTOP_DISK_PATH_INVALID"),
        ] {
            let error = prepare_disk(&path).unwrap_err().to_string();
            assert!(error.starts_with(code), "{error}");
        }
        assert_eq!(std::fs::metadata(&small).unwrap().len(), 512);
        assert!(!dir.path().join("a,b.img").exists());
    }

    #[test]
    fn interactive_desktop_and_recordings_default_to_uhd_without_changing_fixed_captures() {
        use crate::env::image_build_profile::{ImageBuildEnvironment, resolve_framebuffer_profile};
        let mut env = ImageBuildEnvironment::default();
        let normal = display_size(None, &env).unwrap();
        assert_eq!(normal.to_string(), "3840x2160");
        assert_eq!(DisplaySize::DEFAULT.to_string(), "1280x720");
        assert!(
            include_str!("../../../scripts/kagiroi_dawn_record.py")
                .contains(&format!("\nRECORD_DISPLAY = \"{normal}\"\n"))
        );
        env.framebuffer_width = Some("1600".to_string());
        assert_eq!(display_size(None, &env).unwrap(), normal);
        env.framebuffer_height = Some("900".to_string());
        assert_eq!(display_size(None, &env).unwrap().to_string(), "1600x900");
        assert_eq!(
            display_size(Some("1280x720"), &env).unwrap(),
            DisplaySize::DEFAULT
        );
        for bad in ["", "oops", "0x0", "3840x2161"] {
            assert!(display_size(Some(bad), &env).is_err(), "{bad}");
        }

        for size in [
            normal,
            DisplaySize::DEFAULT,
            display_size(None, &env).unwrap(),
        ] {
            let image = resolve_framebuffer_profile(
                env.framebuffer_width.as_deref(),
                env.framebuffer_height.as_deref(),
                crate::env::env_utils::parse_res_string(&size.to_string()),
            );
            assert_eq!(
                format!("{}x{}", image.width, image.height),
                size.to_string()
            );
            for renderer in [DesktopRenderer::Cpu, DesktopRenderer::Gpu] {
                let profile = resolve(renderer, Provider::Verified, false, false, root())
                    .unwrap()
                    .sized(size.width, size.height);
                assert!(size.is_named_by(&profile.qemu_args()[1]));
            }
        }
    }

    #[test]
    fn the_display_takes_the_size_the_image_is_built_for() {
        for with_net in [false, true] {
            let default = resolve(
                DesktopRenderer::Cpu,
                Provider::NotInstalled,
                true,
                with_net,
                root(),
            )
            .unwrap();
            assert!(default.device.ends_with(",edid=off,xres=3840,yres=2160"));
            let wide = resolve(
                DesktopRenderer::Cpu,
                Provider::NotInstalled,
                true,
                with_net,
                root(),
            )
            .unwrap()
            .sized(1920, 1080);
            assert_eq!(
                wide.device,
                default
                    .device
                    .replace("xres=3840,yres=2160", "xres=1920,yres=1080")
            );
            assert_eq!(wide.qemu_args()[1], wide.device);
        }
        let gpu = resolve(
            DesktopRenderer::Gpu,
            Provider::Verified,
            false,
            false,
            root(),
        )
        .unwrap()
        .sized(1600, 900);
        assert!(gpu.device.starts_with("virtio-gpu-gl-pci,"));
        assert!(gpu.device.ends_with(",xres=1600,yres=900"));
        for (width, height) in [
            (1280, 720),
            (1920, 1080),
            (1928, 1080),
            (2560, 1080),
            (2560, 1440),
            (3840, 2160),
        ] {
            check_size(width, height).unwrap();
        }
        for (width, height) in [
            (0, 1080),
            (1920, 0),
            (3840, 2161),
            (5120, 2880),
            (u32::MAX, u32::MAX),
        ] {
            let error = check_size(width, height).unwrap_err().to_string();
            assert!(error.starts_with("DESKTOP_SIZE_UNSUPPORTED"), "{error}");
        }
    }

    #[test]
    fn a_resizable_display_starts_inside_its_reservation_and_offers_edid() {
        let cpu = |headless| {
            resolve(
                DesktopRenderer::Cpu,
                Provider::NotInstalled,
                headless,
                true,
                root(),
            )
            .unwrap()
            .sized(2560, 1440)
        };
        let fixed = cpu(true);
        assert!(fixed.device.contains("edid=off,xres=2560,yres=1440"));
        // Headless or with a display the caller chose: only the device changes.
        let headless = cpu(true)
            .resizable((1280, 720), (2560, 1440), false)
            .unwrap();
        assert_eq!(
            headless.device,
            fixed
                .device
                .replace("edid=off,xres=2560,yres=1440", "edid=on,xres=1280,yres=720")
        );
        assert_eq!(headless.display_backend, None);
        // Its own window can be dragged to another size.
        let window = cpu(false)
            .resizable((2560, 1440), (2560, 1440), true)
            .unwrap();
        assert!(window.device.contains("edid=on,xres=2560,yres=1440"));
        assert_eq!(
            window.display_backend.as_deref(),
            cfg!(target_os = "macos").then_some("cocoa,zoom-to-fit=on")
        );
        for start in [(2561, 1440), (2560, 1441), (639, 480), (640, 399)] {
            let error = cpu(true)
                .resizable(start, (2560, 1440), false)
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with("DESKTOP_START_SIZE_OUTSIDE_RESERVATION"),
                "{error}"
            );
        }
        let gpu = resolve(
            DesktopRenderer::Gpu,
            Provider::Verified,
            false,
            true,
            root(),
        )
        .unwrap()
        .sized(2560, 1440);
        // The GPU renderer follows its window too, with its GL context.
        let fixed = gpu.device.clone();
        let gpu = gpu.resizable((1280, 720), (2560, 1440), true).unwrap();
        assert!(gpu.gpu);
        assert_eq!(
            gpu.device,
            fixed.replace("edid=off,xres=2560,yres=1440", "edid=on,xres=1280,yres=720")
        );
        assert_eq!(
            gpu.display_backend.as_deref(),
            Some(if cfg!(target_os = "macos") {
                "cocoa,gl=es,zoom-to-fit=on"
            } else {
                "cocoa,gl=es"
            })
        );
    }

    #[test]
    fn a_scale_is_a_quarter_step_the_display_can_hold() {
        use libos_common::display_scale::DisplayScale;
        for (text, quarters) in [
            ("1", 4),
            ("1.25", 5),
            ("1.5", 6),
            ("1.75", 7),
            ("2", 8),
            ("3", 12),
            ("4", 16),
        ] {
            assert_eq!(parse_scale(text).unwrap().quarters(), quarters);
        }
        for text in [
            "", "0.5", "1.1", "1.3", "2.25", "3.25", "5", "150%", "auto", "1,5",
        ] {
            let error = parse_scale(text).unwrap_err().to_string();
            assert!(
                error.starts_with(&format!("DESKTOP_SCALE_INVALID: {text} ")),
                "{error}"
            );
        }
        let at = |q| DisplayScale::from_quarters(q).unwrap();
        for (quarters, size) in [
            (4, (640, 400)),
            (5, (1280, 720)),
            (6, (1280, 720)),
            (7, (1280, 720)),
            (8, (1280, 800)),
            (6, (1920, 1080)),
            (8, (1920, 1080)),
            (8, (3840, 2160)),
            (12, (3840, 2160)),
            (16, (3840, 2160)),
        ] {
            check_scale(at(quarters), size).unwrap();
        }
        let error = check_scale(at(8), (1280, 720)).unwrap_err().to_string();
        assert_eq!(
            error,
            "DESKTOP_SCALE_TOO_LARGE_FOR_DISPLAY: 1280x720 at scale 2 leaves 640x360 units; the desktop needs 640x400 (scale 2 needs at least 1280x800)"
        );
        for (quarters, size) in [
            (5, (799, 600)),
            (6, (1024, 599)),
            (7, (1119, 700)),
            (12, (1920, 1080)),
            (16, (2560, 1440)),
        ] {
            let error = check_scale(at(quarters), size).unwrap_err().to_string();
            assert!(
                error.starts_with("DESKTOP_SCALE_TOO_LARGE_FOR_DISPLAY"),
                "{error}"
            );
        }
        // The default build hears nothing; every other scale names its quarters.
        assert_eq!(scale_build_value(DisplayScale::ONE), None);
        assert_eq!(scale_build_value(at(6)).as_deref(), Some("6"));
        assert_eq!(scale_build_value(at(12)).as_deref(), Some("12"));
        assert_eq!(scale_build_value(at(16)).as_deref(), Some("16"));
        assert_eq!(
            libos_common::display_scale::BUILD_ENV,
            "KAGIROI_UI_SCALE_QUARTERS"
        );
        for (size, q) in [
            ((3840, 2160), 8),
            ((3200, 1800), 8),
            ((3200, 1799), 4),
            ((3199, 1800), 4),
            ((2560, 1440), 4),
            ((1280, 720), 4),
        ] {
            assert_eq!(desktop_scale(None, size).unwrap(), at(q));
        }
        assert_eq!(
            desktop_scale(Some("1"), (3840, 2160)).unwrap(),
            DisplayScale::ONE
        );
        assert_eq!(desktop_scale(Some("1.5"), (3840, 2160)).unwrap(), at(6));
        assert!(desktop_scale(Some("2"), (1280, 720)).is_err());
        // Explicit GPU and automatic GPU selection agree on the integer scales.
        let gpu = || {
            resolve(
                DesktopRenderer::Gpu,
                Provider::Verified,
                false,
                true,
                root(),
            )
            .unwrap()
        };
        assert!(gpu().scaled(DisplayScale::ONE).unwrap().gpu);
        assert!(gpu().scaled(at(8)).unwrap().gpu);
        assert_eq!(desktop_scale(None, (3840, 2160)).unwrap().cell(), (18, 32));
        for q in [5, 6, 7, 12, 16] {
            assert!(!gpu_scale(at(q)));
        }
        let error = gpu().scaled(at(6)).unwrap_err().to_string();
        assert!(
            error.starts_with("DESKTOP_SCALE_NEEDS_CPU_RENDERER"),
            "{error}"
        );
        let cpu = resolve(
            DesktopRenderer::Cpu,
            Provider::NotInstalled,
            true,
            true,
            root(),
        )
        .unwrap();
        let device = cpu.device.clone();
        assert_eq!(cpu.scaled(at(8)).unwrap().device, device);
    }

    #[test]
    fn every_desktop_carries_room_for_the_compositor_and_many_programs() {
        use crate::env::image_build_profile::ImageBuildEnvironment;
        let mut env = ImageBuildEnvironment::default();
        let required = "aarch64-large-user-images";
        assert_eq!(
            desktop_kernel_features(false, &env).as_deref(),
            Some(required)
        );
        assert_eq!(
            desktop_kernel_features(true, &env).as_deref(),
            Some("aarch64-large-user-images,aarch64-live-kernel")
        );
        env.kernel_features_alias = Some("alias".into());
        assert_eq!(
            desktop_kernel_features(false, &env),
            Some(format!("alias,{required}"))
        );
        env.kernel_features = Some("manual".into());
        assert_eq!(
            desktop_kernel_features(false, &env),
            Some(format!("manual,{required}"))
        );
        env.kernel_features = Some(format!("manual,{required}"));
        assert_eq!(desktop_kernel_features(false, &env), None);
    }

    #[test]
    fn each_build_carries_one_renderer_feature_set() {
        assert_eq!(
            displayos_features(None, true).as_deref(),
            Some("dawn-virgl")
        );
        assert_eq!(
            displayos_features(Some("shell-wasm-panels"), true).as_deref(),
            Some("shell-wasm-panels,dawn-virgl")
        );
        assert_eq!(
            displayos_features(Some("dawn-virgl"), true).as_deref(),
            Some("dawn-virgl")
        );
        assert_eq!(
            displayos_features(Some("dawn-virgl-shared"), true).as_deref(),
            Some("dawn-virgl-shared")
        );
        assert_eq!(
            displayos_features(Some("dawn-virgl,shell-wasm-panels"), false).as_deref(),
            Some("shell-wasm-panels")
        );
        assert_eq!(
            displayos_features(Some("dawn-virgl"), false).as_deref(),
            Some("")
        );
        assert_eq!(displayos_features(None, false), None);
        assert_eq!(
            displayos_features(Some("shell-wasm-panels"), false).as_deref(),
            Some("shell-wasm-panels")
        );
    }
}
