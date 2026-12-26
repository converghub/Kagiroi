//! Protected channel and notification resources used by native services and
//! the Linux personality. File descriptor ownership and syscall policy
//! belong to the caller's adapter.

pub(crate) mod bell;
pub(crate) mod channel;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) mod channel_io;
pub(crate) mod channel_queue;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) mod network_transport;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) mod socket_lending;

#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod resident_channel;
