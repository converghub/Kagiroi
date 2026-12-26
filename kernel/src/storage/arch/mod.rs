#[cfg(target_arch = "aarch64")]
pub mod aarch64;

#[cfg(target_arch = "x86_64")]
pub mod api {
    pub use crate::storage::queue::*;
}

#[cfg(target_arch = "aarch64")]
pub mod api {
    pub use super::aarch64::*;
}
