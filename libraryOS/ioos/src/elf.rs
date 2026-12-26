#[path = "elf/header.rs"]
mod header;
#[path = "elf/linux_libos_image.rs"]
mod linux_libos_image;
/// Whether this build maps the Linux libOS image into Linux executions
/// (`linux-libos`, FD-table migration stage 0b). The creator then gives each
/// Linux image a native scope of its own-process calls so the image can
/// register the SVC redirect.
pub const LINUX_LIBOS_IMAGE_V1: bool = cfg!(all(feature = "linux-libos", target_arch = "aarch64"));
#[path = "elf/monotonic_vdso.rs"]
mod monotonic_vdso;
pub(crate) use crate::image_digest as image_sha256;
#[path = "elf/stack_layout.rs"]
mod stack_layout;
pub use stack_layout::LinuxStackLayout;

include!("elf/prelude_parser.rs");
include!("elf/image_target.rs");
include!("elf/segment_loader.rs");
include!("elf/rootfs_resolver.rs");
include!("elf/linux_loader.rs");
#[path = "elf/spawn_snapshot.rs"]
mod spawn_snapshot;
pub use spawn_snapshot::{SpawnElfInput, SpawnElfSnapshot};
#[path = "elf/windowed.rs"]
pub(crate) mod windowed;
include!("elf/tests.rs");
#[cfg(test)]
#[path = "elf/core_parity_tests.rs"]
mod core_parity_tests;
