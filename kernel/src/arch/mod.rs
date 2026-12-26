#[cfg(not(target_arch = "wasm32"))]
pub trait KernelEntry {
    fn kernel_main() -> !;
}

mod core_geometry;

#[cfg(target_arch = "x86_64")]
pub mod x86_64;
#[cfg(target_arch = "x86_64")]
pub use x86_64::ArchImpl as ActiveArch;

#[cfg(target_arch = "aarch64")]
pub mod aarch64;
#[cfg(target_arch = "aarch64")]
pub use aarch64::ArchImpl as ActiveArch;

#[cfg(target_arch = "wasm32")]
pub mod wasm32;
