#[cfg(unix)]
#[path = "run_parts/fixed_key_input.rs"]
pub(crate) mod fixed_key_input;
#[cfg(unix)]
#[path = "run_parts/gpu_failure_snapshot.rs"]
pub(crate) mod gpu_failure_snapshot;
#[cfg(unix)]
#[path = "run_parts/gpu_probe_dispatch.rs"]
pub(crate) mod gpu_probe_dispatch;
#[cfg(unix)]
#[path = "run_parts/gpu_scanout_visual.rs"]
pub(crate) mod gpu_scanout_visual;
include!("run_parts/prelude_helpers.rs");
#[cfg(unix)]
include!("run_parts/mac_graphics_capture.rs");
#[cfg(unix)]
#[path = "run_parts/desktop_channels.rs"]
mod desktop_channels;
#[cfg(unix)]
#[path = "run_parts/exact_load_qmp.rs"]
mod exact_load_qmp;
/// Hands QEMU one end of a private serial connection, by descriptor and once.
/// It carries bytes only and does not know what they mean.
#[path = "run_parts/exact_serial_chardev.rs"]
mod exact_serial_chardev;
#[cfg(unix)]
#[path = "run_parts/initial_export_authority.rs"]
mod initial_export_authority;
#[cfg(unix)]
#[path = "run_parts/persistent_target_kernel.rs"]
pub(crate) mod persistent_target_kernel;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "run_parts/persistent_target_serial.rs"]
pub(crate) mod persistent_target_serial;
#[path = "run_parts/qemu_child.rs"]
mod qemu_child;
pub(crate) use exact_serial_chardev::{ExactPrimarySerialRuntimeV1, ExactPrimarySerialStartedV1};
#[path = "run_parts/qemu_mapped_executable.rs"]
mod qemu_mapped_executable;
include!("run_parts/aarch64_runner.rs");
include!("run_parts/run_entry.rs");
include!("run_parts/display_modes_tests.rs");
