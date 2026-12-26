//! Image preparation settings shared by build-all and ordinary run.
//! QEMU argv interpretation and strict collaboration authority stay with run.

use crate::env::arch::TargetArch;
use std::ffi::OsString;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ImageBuildEnvironment {
    pub kernel_features: Option<String>,
    pub kernel_features_alias: Option<String>,
    pub orchestratoros_features: Option<String>,
    pub run_orchestrator: Option<String>,
    pub run_displayos: Option<String>,
    pub gic_version: Option<String>,
    pub qemu_accel: Option<String>,
    pub virtual_timer: Option<String>,
    pub skip_timer: Option<String>,
    pub framebuffer_width: Option<String>,
    pub framebuffer_height: Option<String>,
}

impl ImageBuildEnvironment {
    pub(crate) fn capture() -> Self {
        let read = |key| std::env::var(key).ok();
        Self {
            kernel_features: read("KAGIROI_KERNEL_FEATURES"),
            kernel_features_alias: read("KAGIROI_FEATURES"),
            orchestratoros_features: read("ORCHESTRATOROS_FEATURES"),
            run_orchestrator: read("KAGIROI_AARCH64_RUN_ORCHESTRATOR"),
            run_displayos: read("KAGIROI_AARCH64_RUN_DISPLAYOS"),
            gic_version: read("KAGIROI_GIC_VERSION"),
            qemu_accel: read("KAGIROI_QEMU_ACCEL"),
            virtual_timer: read("KAGIROI_AARCH64_USE_VIRTUAL_TIMER"),
            skip_timer: read("KAGIROI_AARCH64_SKIP_TIMER"),
            framebuffer_width: read("KAGIROI_FB_MIN_W"),
            framebuffer_height: read("KAGIROI_FB_MIN_H"),
        }
    }
}

/// These are hints already interpreted by run, not a QEMU argument parser.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct AccelerationHints {
    pub explicit: bool,
    pub hvf: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ImageBuildRequest {
    pub arch: TargetArch,
    pub host_is_macos: bool,
    pub acceleration_hints: AccelerationHints,
    pub no_build: bool,
    pub orchestrator_embeddable: bool,
    pub resolution: Option<(u32, u32)>,
}

impl ImageBuildRequest {
    pub(crate) fn preparation(arch: TargetArch, host_is_macos: bool) -> Self {
        Self {
            arch,
            host_is_macos,
            acceleration_hints: AccelerationHints::default(),
            no_build: false,
            orchestrator_embeddable: false,
            resolution: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FramebufferProfile {
    pub width: String,
    pub height: String,
}

pub(crate) fn resolve_framebuffer_profile(
    width: Option<&str>,
    height: Option<&str>,
    resolution: Option<(u32, u32)>,
) -> FramebufferProfile {
    let (width, height) = if let Some((width, height)) = resolution {
        (width.to_string(), height.to_string())
    } else if let (Some(width), Some(height)) = (width, height) {
        (width.to_string(), height.to_string())
    } else {
        // Preserve run's existing pair fallback when either env value is missing.
        let default = libos_common::display_size::DisplaySize::DEFAULT;
        (default.width.to_string(), default.height.to_string())
    };
    FramebufferProfile { width, height }
}

pub(crate) fn normalize_csv_features(raw: &str) -> String {
    let mut parts: Vec<_> = raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    parts.sort();
    parts.dedup();
    parts.join(",")
}

pub(crate) fn ensure_csv_feature(raw: Option<&str>, required: &str) -> Option<String> {
    let mut parts = normalize_csv_features(raw.unwrap_or_default())
        .split(',')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let required = required.trim().to_ascii_lowercase();
    if !required.is_empty() && !parts.contains(&required) {
        parts.push(required);
    }
    parts.sort();
    parts.dedup();
    (!parts.is_empty()).then(|| parts.join(","))
}

/// Preserve the ordinary run helper's primary/alias precedence and token case.
pub(crate) fn append_kernel_feature(
    primary: Option<&str>,
    alias: Option<&str>,
    required: &str,
) -> Option<String> {
    let mut features = primary
        .or(alias)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if features.iter().any(|feature| feature == required) {
        return None;
    }
    features.push(required.to_string());
    Some(features.join(","))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageBootService {
    Orchestrator,
    Display,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ImageBuildProfile {
    pub framebuffer: FramebufferProfile,
    pub boot_service: Option<ImageBootService>,
    pub overrides: Vec<(&'static str, String)>,
}

pub(crate) fn resolve_image_build_profile(
    request: ImageBuildRequest,
    environment: &ImageBuildEnvironment,
) -> ImageBuildProfile {
    let framebuffer = resolve_framebuffer_profile(
        environment.framebuffer_width.as_deref(),
        environment.framebuffer_height.as_deref(),
        request.resolution,
    );
    let mut desired = environment.clone();
    desired.framebuffer_width = Some(framebuffer.width.clone());
    desired.framebuffer_height = Some(framebuffer.height.clone());
    let mut boot_service = None;
    if request.arch == TargetArch::Aarch64 {
        let mut kernel_requirements = Vec::new();
        if environment.gic_version.as_deref().unwrap_or("3").trim() == "2" {
            kernel_requirements.push("aarch64-gicv2");
        }
        // Existing auto-enable flags disable only on the exact value "0".
        let auto_orchestrator = environment.run_orchestrator.as_deref() != Some("0");
        let auto_display = environment.run_displayos.as_deref() != Some("0");
        if auto_orchestrator && auto_display {
            let merged = ensure_csv_feature(
                environment.orchestratoros_features.as_deref(),
                "embed-display-kex",
            );
            if merged.as_deref()
                != Some(
                    normalize_csv_features(
                        environment
                            .orchestratoros_features
                            .as_deref()
                            .unwrap_or_default(),
                    )
                    .as_str(),
                )
            {
                desired.orchestratoros_features = merged;
            }
        }
        if auto_orchestrator && (request.orchestrator_embeddable || !request.no_build) {
            kernel_requirements.push("aarch64-run-orchestrator");
            boot_service = Some(ImageBootService::Orchestrator);
        } else if auto_display {
            kernel_requirements.push("aarch64-run-displayos");
            boot_service = Some(ImageBootService::Display);
        }
        let accel_env = environment
            .qemu_accel
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let explicit = request.acceleration_hints.explicit || !accel_env.is_empty();
        let use_hvf = accel_env.contains("hvf")
            || request.acceleration_hints.hvf
            || (!explicit && request.host_is_macos);
        if use_hvf {
            let virtual_timer = environment
                .virtual_timer
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase());
            if !matches!(virtual_timer.as_deref(), Some("0" | "false" | "off" | "no")) {
                kernel_requirements.push("aarch64-use-virtual-timer");
            }
            let skip_timer = environment
                .skip_timer
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase());
            if matches!(skip_timer.as_deref(), Some("1" | "true" | "on" | "yes")) {
                kernel_requirements.push("aarch64-skip-timer");
            }
        }
        for feature in kernel_requirements {
            if let Some(merged) = append_kernel_feature(
                desired.kernel_features.as_deref(),
                desired.kernel_features_alias.as_deref(),
                feature,
            ) {
                desired.kernel_features = Some(merged.clone());
                desired.kernel_features_alias = Some(merged);
            }
        }
    }
    let mut overrides = Vec::new();
    for (key, before, after) in [
        (
            "KAGIROI_KERNEL_FEATURES",
            &environment.kernel_features,
            &desired.kernel_features,
        ),
        (
            "KAGIROI_FEATURES",
            &environment.kernel_features_alias,
            &desired.kernel_features_alias,
        ),
        (
            "ORCHESTRATOROS_FEATURES",
            &environment.orchestratoros_features,
            &desired.orchestratoros_features,
        ),
        (
            "KAGIROI_FB_MIN_W",
            &environment.framebuffer_width,
            &desired.framebuffer_width,
        ),
        (
            "KAGIROI_FB_MIN_H",
            &environment.framebuffer_height,
            &desired.framebuffer_height,
        ),
    ] {
        if before != after {
            if let Some(value) = after {
                overrides.push((key, value.clone()));
            }
        }
    }
    ImageBuildProfile {
        framebuffer,
        boot_service,
        overrides,
    }
}

/// Restore exact prior bytes, including distinct aliases and non-UTF8 values.
pub(crate) struct ImageBuildEnvRestore(Vec<(&'static str, Option<OsString>)>);

impl ImageBuildEnvRestore {
    pub(crate) fn apply(overrides: &[(&'static str, String)]) -> Self {
        let saved = overrides
            .iter()
            .map(|(key, _)| (*key, std::env::var_os(key)))
            .collect();
        let guard = Self(saved);
        for (key, value) in overrides {
            crate::env::mutation::set_var(key, value);
        }
        guard
    }
}

impl Drop for ImageBuildEnvRestore {
    fn drop(&mut self) {
        for (key, value) in self.0.iter().rev() {
            match value {
                Some(value) => crate::env::mutation::set_var(key, value),
                None => crate::env::mutation::remove_var(key),
            }
        }
    }
}

pub(crate) fn preparation_profile(arch: TargetArch) -> Option<ImageBuildProfile> {
    (arch == TargetArch::Aarch64).then(|| {
        resolve_image_build_profile(
            ImageBuildRequest::preparation(arch, cfg!(target_os = "macos")),
            &ImageBuildEnvironment::capture(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `libos_common::display_size::DisplaySize::DEFAULT` is the one
    /// definition of the default display. Sources that cannot depend on that
    /// crate spell the pair out; each copy is listed here and must equal it.
    #[test]
    fn default_display_size_mirrors() {
        let default = libos_common::display_size::DisplaySize::DEFAULT;
        let (w, h) = (default.width, default.height);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let copies: [(&str, Vec<String>); 8] = [
            (
                "boot/Cargo.toml",
                vec![
                    format!("minimum-framebuffer-width = {w}\n"),
                    format!("minimum-framebuffer-height = {h}\n"),
                ],
            ),
            (
                "kernel/Cargo.toml",
                vec![
                    format!("minimum-framebuffer-width = {w}\n"),
                    format!("minimum-framebuffer-height = {h}\n"),
                ],
            ),
            (
                "kernel/src/arch/aarch64/entry.rs",
                vec![
                    format!("parse_env_u32(option_env!(\"KAGIROI_FB_MIN_W\"), {w});"),
                    format!("parse_env_u32(option_env!(\"KAGIROI_FB_MIN_H\"), {h});"),
                ],
            ),
            (
                "tools/kagiroi_broker/src/native_guest/qemu_profile.rs",
                vec![format!(
                    "pub const DISPLAY: Display = Display {{\n    width: {w},\n    height: {h},\n}};"
                )],
            ),
            (
                "scripts/kagiroi_dawn_record.py",
                vec![format!("\nWIDTH, HEIGHT = {w}, {h}\n")],
            ),
            (
                "scripts/kagiroi_dawn_security_key.py",
                vec![format!("\nDEFAULT_SIZE = ({w}, {h})\n")],
            ),
            (
                "scripts/kagiroi_input_render_verifier.py",
                vec![format!("\nPROFILE_DISPLAY = ({w}, {h})\n")],
            ),
            (
                "scripts/kagiroi_dev_cycle.py",
                vec![format!("\nSEALED_GRAPHICS_DISPLAY = ({w}, {h})\n")],
            ),
        ];
        for (path, expected) in copies {
            let text = std::fs::read_to_string(root.join(path)).expect(path);
            for needle in expected {
                assert!(text.contains(&needle), "{path} does not hold {needle:?}");
            }
        }
        // `boot/build.rs` (x86 only) still falls back to 1024x768 when it is
        // built without `KAGIROI_FB_MIN_W/H`. xtask always passes the pair, and
        // `boot/` has no rule in the impact manifest, so it is left as it is.
        // Everything xtask itself falls back to is that same value.
        let profile = resolve_framebuffer_profile(None, None, None);
        assert_eq!(
            (profile.width.clone(), profile.height.clone()),
            (w.to_string(), h.to_string())
        );
        assert_eq!(
            resolve_framebuffer_profile(Some("1920"), None, None),
            profile
        );
        assert_eq!(
            crate::cmd::mac_graphics_workload::REFERENCE_DISPLAY,
            default
        );
    }

    fn request() -> ImageBuildRequest {
        ImageBuildRequest::preparation(TargetArch::Aarch64, true)
    }

    fn value<'a>(profile: &'a ImageBuildProfile, key: &str) -> Option<&'a str> {
        profile
            .overrides
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn image_build_profile_default_preparation_matches_run_build_with_or_without_existing_orch() {
        let environment = ImageBuildEnvironment::default();
        let prepared = resolve_image_build_profile(request(), &environment);
        for orchestrator_embeddable in [false, true] {
            let run = ImageBuildRequest {
                no_build: false,
                orchestrator_embeddable,
                ..request()
            };
            assert_eq!(prepared, resolve_image_build_profile(run, &environment));
        }
        assert_eq!(prepared.boot_service, Some(ImageBootService::Orchestrator));
        assert_eq!(
            value(&prepared, "ORCHESTRATOROS_FEATURES"),
            Some("embed-display-kex")
        );
        assert_eq!(
            value(&prepared, "KAGIROI_KERNEL_FEATURES"),
            Some("aarch64-run-orchestrator,aarch64-use-virtual-timer")
        );
        assert_eq!(value(&prepared, "KAGIROI_FB_MIN_W"), Some("1280"));
        assert_eq!(value(&prepared, "KAGIROI_FB_MIN_H"), Some("720"));
    }

    #[test]
    fn image_build_profile_explicit_primary_features_merge_and_alias_fallback_is_preserved() {
        let environment = ImageBuildEnvironment {
            kernel_features: Some("manual,aarch64-run-orchestrator".into()),
            kernel_features_alias: Some("alternate".into()),
            orchestratoros_features: Some("custom,custom".into()),
            ..Default::default()
        };
        let profile = resolve_image_build_profile(request(), &environment);
        assert_eq!(
            value(&profile, "KAGIROI_KERNEL_FEATURES"),
            Some("manual,aarch64-run-orchestrator,aarch64-use-virtual-timer")
        );
        assert_eq!(
            value(&profile, "KAGIROI_FEATURES"),
            value(&profile, "KAGIROI_KERNEL_FEATURES")
        );
        assert_eq!(
            value(&profile, "ORCHESTRATOROS_FEATURES"),
            Some("custom,embed-display-kex")
        );
        let alias = ImageBuildEnvironment {
            kernel_features: None,
            ..environment
        };
        assert_eq!(
            value(
                &resolve_image_build_profile(request(), &alias),
                "KAGIROI_KERNEL_FEATURES"
            ),
            Some("alternate,aarch64-run-orchestrator,aarch64-use-virtual-timer")
        );
        assert_eq!(
            append_kernel_feature(Some(""), Some("alternate"), "needed"),
            Some("needed".into())
        );
    }

    #[test]
    fn image_build_profile_existing_explicit_features_and_strict_profile_are_not_rewritten() {
        let environment = ImageBuildEnvironment {
            kernel_features: Some("aarch64-run-orchestrator,aarch64-use-virtual-timer".into()),
            kernel_features_alias: Some(
                "aarch64-run-orchestrator,aarch64-use-virtual-timer".into(),
            ),
            orchestratoros_features: Some("embed-display-kex".into()),
            run_orchestrator: Some("1".into()),
            run_displayos: Some("1".into()),
            virtual_timer: Some("1".into()),
            qemu_accel: Some("hvf".into()),
            framebuffer_width: Some("1280".into()),
            framebuffer_height: Some("720".into()),
            ..Default::default()
        };
        assert!(
            resolve_image_build_profile(request(), &environment)
                .overrides
                .is_empty()
        );
    }

    #[test]
    fn image_build_profile_auto_disable_does_not_remove_explicit_features() {
        for (orch, display, expected) in [
            ("1", "0", Some(ImageBootService::Orchestrator)),
            ("0", "1", Some(ImageBootService::Display)),
            ("0", "0", None),
        ] {
            let environment = ImageBuildEnvironment {
                run_orchestrator: Some(orch.into()),
                run_displayos: Some(display.into()),
                virtual_timer: Some("0".into()),
                ..Default::default()
            };
            let profile = resolve_image_build_profile(request(), &environment);
            assert_eq!(profile.boot_service, expected);
            assert_eq!(value(&profile, "ORCHESTRATOROS_FEATURES"), None);
            if expected.is_none() {
                assert_eq!(value(&profile, "KAGIROI_KERNEL_FEATURES"), None);
            }
        }
        let environment = ImageBuildEnvironment {
            run_orchestrator: Some("0".into()),
            run_displayos: Some("0".into()),
            qemu_accel: Some("tcg".into()),
            kernel_features: Some("aarch64-run-orchestrator,aarch64-use-virtual-timer".into()),
            orchestratoros_features: Some("embed-display-kex".into()),
            ..Default::default()
        };
        let profile = resolve_image_build_profile(request(), &environment);
        assert_eq!(value(&profile, "KAGIROI_KERNEL_FEATURES"), None);
        assert_eq!(value(&profile, "ORCHESTRATOROS_FEATURES"), None);
    }

    #[test]
    fn image_build_profile_no_build_preserves_artifact_dependent_service_selection() {
        let no_build = ImageBuildRequest {
            no_build: true,
            ..request()
        };
        assert_eq!(
            resolve_image_build_profile(no_build, &ImageBuildEnvironment::default()).boot_service,
            Some(ImageBootService::Display)
        );
        assert_eq!(
            resolve_image_build_profile(
                ImageBuildRequest {
                    orchestrator_embeddable: true,
                    ..no_build
                },
                &ImageBuildEnvironment::default()
            )
            .boot_service,
            Some(ImageBootService::Orchestrator)
        );
        let disabled_display = ImageBuildEnvironment {
            run_displayos: Some("0".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_image_build_profile(no_build, &disabled_display).boot_service,
            None
        );
    }

    #[test]
    fn image_build_profile_gic_two_adds_feature_and_three_preserves_manual_features() {
        let two = ImageBuildEnvironment {
            gic_version: Some(" 2 ".into()),
            ..Default::default()
        };
        assert_eq!(
            value(
                &resolve_image_build_profile(request(), &two),
                "KAGIROI_KERNEL_FEATURES"
            ),
            Some("aarch64-gicv2,aarch64-run-orchestrator,aarch64-use-virtual-timer")
        );
        let three = ImageBuildEnvironment {
            gic_version: Some("3".into()),
            kernel_features: Some("aarch64-gicv2".into()),
            ..Default::default()
        };
        assert_eq!(
            value(
                &resolve_image_build_profile(request(), &three),
                "KAGIROI_KERNEL_FEATURES"
            ),
            Some("aarch64-gicv2,aarch64-run-orchestrator,aarch64-use-virtual-timer")
        );
    }

    #[test]
    fn image_build_profile_hvf_tcg_and_host_defaults_are_explicit_inputs() {
        let environment = ImageBuildEnvironment::default();
        let non_mac = ImageBuildRequest {
            host_is_macos: false,
            ..request()
        };
        assert_eq!(
            value(
                &resolve_image_build_profile(non_mac, &environment),
                "KAGIROI_KERNEL_FEATURES"
            ),
            Some("aarch64-run-orchestrator")
        );
        let tcg = ImageBuildEnvironment {
            qemu_accel: Some("tcg".into()),
            ..Default::default()
        };
        let run_tcg = ImageBuildRequest {
            acceleration_hints: AccelerationHints {
                explicit: true,
                hvf: false,
            },
            ..request()
        };
        assert_eq!(
            resolve_image_build_profile(request(), &tcg),
            resolve_image_build_profile(run_tcg, &environment)
        );
        assert_ne!(
            resolve_image_build_profile(request(), &environment),
            resolve_image_build_profile(run_tcg, &environment)
        );
        let hvf = ImageBuildEnvironment {
            qemu_accel: Some("HVF".into()),
            ..Default::default()
        };
        let run_hvf = ImageBuildRequest {
            acceleration_hints: AccelerationHints {
                explicit: true,
                hvf: true,
            },
            ..non_mac
        };
        assert_eq!(
            resolve_image_build_profile(non_mac, &hvf),
            resolve_image_build_profile(run_hvf, &environment)
        );
    }

    #[test]
    fn image_build_profile_virtual_and_skip_timer_flags_preserve_existing_truth_tables() {
        for disabled in ["0", "false", "OFF", " no "] {
            let environment = ImageBuildEnvironment {
                virtual_timer: Some(disabled.into()),
                skip_timer: Some("YES".into()),
                ..Default::default()
            };
            assert_eq!(
                value(
                    &resolve_image_build_profile(request(), &environment),
                    "KAGIROI_KERNEL_FEATURES"
                ),
                Some("aarch64-run-orchestrator,aarch64-skip-timer")
            );
        }
        for enabled in ["1", "true", "ON", " yes ", "unknown"] {
            let environment = ImageBuildEnvironment {
                virtual_timer: Some(enabled.into()),
                ..Default::default()
            };
            assert_eq!(
                value(
                    &resolve_image_build_profile(request(), &environment),
                    "KAGIROI_KERNEL_FEATURES"
                ),
                Some("aarch64-run-orchestrator,aarch64-use-virtual-timer")
            );
        }
        let tcg = ImageBuildEnvironment {
            qemu_accel: Some("tcg".into()),
            virtual_timer: Some("1".into()),
            skip_timer: Some("1".into()),
            ..Default::default()
        };
        assert_eq!(
            value(
                &resolve_image_build_profile(request(), &tcg),
                "KAGIROI_KERNEL_FEATURES"
            ),
            Some("aarch64-run-orchestrator")
        );
    }

    #[test]
    fn image_build_profile_framebuffer_defaults_explicit_pair_and_resolution_are_shared() {
        let defaults = FramebufferProfile {
            width: "1280".into(),
            height: "720".into(),
        };
        assert_eq!(resolve_framebuffer_profile(None, None, None), defaults);
        assert_eq!(
            resolve_framebuffer_profile(Some("1600"), None, None),
            defaults
        );
        assert_eq!(
            resolve_framebuffer_profile(None, Some("900"), None),
            defaults
        );
        assert_eq!(
            resolve_framebuffer_profile(Some("1600"), Some("900"), None),
            FramebufferProfile {
                width: "1600".into(),
                height: "900".into()
            }
        );
        assert_eq!(
            resolve_framebuffer_profile(Some("1600"), Some("900"), Some((1920, 1080))),
            FramebufferProfile {
                width: "1920".into(),
                height: "1080".into()
            }
        );
    }

    #[test]
    fn image_build_profile_x86_preparation_is_noop_and_run_keeps_framebuffer_defaults() {
        assert!(preparation_profile(TargetArch::X86_64).is_none());
        let profile = resolve_image_build_profile(
            ImageBuildRequest {
                arch: TargetArch::X86_64,
                ..request()
            },
            &ImageBuildEnvironment::default(),
        );
        assert_eq!(profile.boot_service, None);
        assert_eq!(profile.overrides.len(), 2);
        assert_eq!(value(&profile, "KAGIROI_FB_MIN_W"), Some("1280"));
        assert_eq!(value(&profile, "KAGIROI_FB_MIN_H"), Some("720"));
    }

    #[test]
    fn image_build_profile_guard_restores_absent_and_distinct_alias_values() {
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let _outer = ImageBuildEnvRestore::apply(&[
            ("KAGIROI_KERNEL_FEATURES", "primary".into()),
            ("KAGIROI_FEATURES", "alias".into()),
        ]);
        crate::env::mutation::remove_var("KAGIROI_KERNEL_FEATURES");
        {
            let _inner = ImageBuildEnvRestore::apply(&[
                ("KAGIROI_KERNEL_FEATURES", "merged".into()),
                ("KAGIROI_FEATURES", "merged".into()),
            ]);
            assert_eq!(std::env::var("KAGIROI_FEATURES").as_deref(), Ok("merged"));
        }
        assert!(std::env::var_os("KAGIROI_KERNEL_FEATURES").is_none());
        assert_eq!(std::env::var("KAGIROI_FEATURES").as_deref(), Ok("alias"));
    }

    #[cfg(unix)]
    #[test]
    fn image_build_profile_guard_restores_non_utf8_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let _outer =
            ImageBuildEnvRestore::apply(&[("KAGIROI_KERNEL_FEATURES", "temporary".into())]);
        let original = OsString::from_vec(vec![0xff, b'a']);
        crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", &original);
        {
            let _inner =
                ImageBuildEnvRestore::apply(&[("KAGIROI_KERNEL_FEATURES", "merged".into())]);
        }
        assert_eq!(std::env::var_os("KAGIROI_KERNEL_FEATURES"), Some(original));
    }
}
