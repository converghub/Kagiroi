#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub use aarch64::*;
#[cfg(target_arch = "x86_64")]
pub use x86_64::*;

#[cfg(target_arch = "aarch64")]
pub const MAX_CORE: usize = crate::arch::aarch64::cpu::MAX_CORE;
#[cfg(target_arch = "x86_64")]
pub const MAX_CORE: usize = crate::arch::x86_64::cpu::MAX_CORE;
