use super::*;

pub const VERSION: &str = "v3";
pub use autogenesis_core::constants::DIAGNOSTIC_ROLE;
pub(super) const QMP_VMSTATE_NODE: &str = "autogenesis_vmstate";
pub(super) const QMP_VMSTATE_DRIVE_ID: &str = "autogenesis_vmstate_drive";
pub(super) const DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_ID: &str = "kagiroi_autogenesis_hotload_ram";
pub(super) const DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_SIZE_MIB: u64 = 2048;
pub(super) const QEMU_AARCH64_GUEST_RAM_BASE: u64 = 0x4000_0000;

pub(super) const DEV_LOOP_LIVE_VERIFICATION_SCHEMA: &str =
    "kagiroi.autogenesis.dev_loop_live_verification.v1";
/// Live path names `dev-loop-live-verification.json` records.
pub(super) const DEV_LOOP_LIVE_PATH_HELLO_WORLD: &str = "hello_world_hotload";
pub(super) const DEV_LOOP_LIVE_PATH_DISPLAYOS: &str = "displayos_boot_presentable_surface";

pub(super) const DEV_LOOP_ARTIFACTS: &[&str] = &[
    "dev-loop-target-health.json",
    "dev-loop-baseline-report.json",
    "autogenesis-impact-report.json",
    "dev-loop-baseline-restore-receipt.json",
    "dev-loop-live-selection.json",
    "dev-loop-live-verification.json",
    "dev-loop-ensured-target-stop.json",
    "dev-loop-closeout.json",
];

pub(super) const IMPACT_ENGINE_ARTIFACTS: &[&str] = &[
    "autogenesis-impact-report.json",
    "minimal-verification-plan.json",
    "scenario-selection-report.json",
    "baseline-invalidation-from-impact.json",
];
