#![cfg_attr(all(not(test), not(target_arch = "wasm32")), no_std)]
#![feature(alloc_error_handler)]

extern crate alloc;

#[cfg(test)]
extern crate std;

#[cfg(not(target_arch = "wasm32"))]
mod arch;
#[cfg(not(target_arch = "wasm32"))]
mod connection;
#[cfg(not(target_arch = "wasm32"))]
mod dns_summary;
#[cfg(not(target_arch = "wasm32"))]
mod inet_observation;
#[cfg(not(target_arch = "wasm32"))]
mod ipc_only;
#[cfg_attr(target_arch = "wasm32", allow(dead_code, unused_imports))]
mod net;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod proto;
#[cfg(any(
    test,
    all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    )
))]
mod resident_control;
#[cfg(not(target_arch = "wasm32"))]
mod runtime;
#[cfg(not(target_arch = "wasm32"))]
pub mod serial;
#[cfg(not(target_arch = "wasm32"))]
mod trace;
#[cfg(not(target_arch = "wasm32"))]
mod virtio;
#[cfg(not(target_arch = "wasm32"))]
pub mod xchan2;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use serial::serial_println;

#[cfg(not(target_arch = "wasm32"))]
pub use arch::entry_main;

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "resident-images"
))]
pub use arch::resident_turn;

#[cfg(target_arch = "wasm32")]
pub mod browser;
