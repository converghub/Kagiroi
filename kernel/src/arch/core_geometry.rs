//! Compile-time CPU-lane geometry shared by architecture adapters and host
//! mechanism tests. Policy does not live here; this is only the bounded
//! resource-multiplexing capacity of each production architecture.

#[cfg(target_arch = "aarch64")]
pub const MAX_CORE: usize = 4;

#[cfg(target_arch = "x86_64")]
pub const MAX_CORE: usize = 32;

// One kernel owner handles each browser execution domain.
#[cfg(target_arch = "wasm32")]
pub const MAX_CORE: usize = 1;

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "wasm32"
)))]
compile_error!("Kagiroi core geometry is undefined for this architecture");
