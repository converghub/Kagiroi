#[cfg(target_arch = "aarch64")]
pub(crate) mod aarch64;
#[cfg(target_arch = "x86_64")]
pub(crate) mod x86_64;

#[cfg(target_arch = "aarch64")]
pub(crate) use aarch64::{STORAGE_QUEUE_ALIAS_BASE, storage_queue_alias_flags_ok};
#[cfg(target_arch = "x86_64")]
pub(crate) use x86_64::{STORAGE_QUEUE_ALIAS_BASE, storage_queue_alias_flags_ok};
