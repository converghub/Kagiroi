#[cfg(target_arch = "aarch64")]
mod diagnostics_map;
pub(crate) mod diagnostics_ring;
pub(crate) mod guest_command_output;
pub(crate) mod log_mesh;
pub(crate) mod logs;
pub(crate) mod logsink;
pub(crate) mod output_capture;
pub(crate) mod serial;
pub(crate) mod stdout_ring;
