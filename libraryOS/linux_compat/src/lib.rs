#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(not(test), no_std)]

#[cfg(test)]
extern crate std;

extern crate alloc;

// Linux personality の libOS 側互換実装。
macro_rules! serial_println {
    ($($arg:tt)*) => {{
        $crate::serial_println_fmt(format_args!($($arg)*));
    }};
}

mod arch;
// A4.2 ThreadClone policy and endpoint codec. Their single production origin
// is the lifecycle endpoint's ThreadClone serve path, which serves the
// ThreadClone offers the Kernel publishes for syscalls 220/435.
mod clone_offer;
mod clone_plan;
mod fd_registry;
pub mod foreign_boundary;
pub mod net;
/// The network Delegate's invocation rule (exec, LinuxCompat's judgment).
pub mod network_service;
pub mod posix;
// B2.3A-1 foundation is intentionally unreachable from raw syscall/proc-stat
// surfaces until the verified A4 producer transport is connected.
#[allow(dead_code)]
mod process_lifecycle;
pub mod process_registry;
pub mod storage;
pub mod terminal_exit;
pub mod workspace_client;

mod api;
pub mod linux_forward;
pub mod mmap_track;
pub mod personality;
mod proc_control;
mod raw_linux_syscall;
#[cfg(feature = "linux-compat-server")]
pub mod server;
mod syscall;

pub use api::*;
/// The VFS the mounts are built on, for the backends a composing binary
/// installs (`workspace_client::install_store_mount`).
pub use kagiroi_vfs;
pub use libos_common::{Error, Result};
pub use mmap_track::{clear as mmap_clear, find_region as mmap_find_region, trim_to_range};
pub use personality::{
    KernelPrimitiveV1, LINUX_PERSONALITY_BURNDOWN_V1, LinuxPersonalityBurnDownError,
    LinuxPersonalitySemanticRecordV1, LinuxSemanticOwnerV1, LinuxSemanticV1, kernel_primitives_for,
    semantic_record, validate_personality_burndown,
};
pub use syscall::*;

pub fn ipc_init() {
    api::ipc_init();
}
