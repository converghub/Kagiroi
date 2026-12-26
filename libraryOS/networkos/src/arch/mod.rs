#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod other;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub(crate) use aarch64::*;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) use other::*;
#[cfg(target_arch = "x86_64")]
pub(crate) use x86_64::*;

#[cfg(target_arch = "aarch64")]
pub use aarch64::entry_main;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub use other::entry_main;
#[cfg(target_arch = "x86_64")]
pub use x86_64::entry_main;
mod common;
#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "resident-images"
))]
pub use common::resident_turn;
