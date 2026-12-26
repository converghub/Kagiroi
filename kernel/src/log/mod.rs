pub mod arch;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod console_input;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod diagnostic_budget;
pub mod sink;

pub use sink::*;

#[cfg(kagiroi_linux_personality_active)]
/// Shared build-time switch for Linux syscall diagnostics, including
/// architecture traces emitted after releasing an address-space pin.
#[cfg(any(target_arch = "aarch64", kagiroi_linux_personality_active))]
#[inline]
pub(crate) fn linux_syscall_trace_enabled() -> bool {
    option_env!("KAGIROI_LINUX_SYSCALL_TRACE") == Some("1")
}
