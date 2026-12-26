#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]
#![allow(
    unused_mut,
    unused_variables,
    unused_assignments,
    unused_unsafe,
    dead_code,
    static_mut_refs
)]

#[cfg(any(target_os = "none", target_arch = "wasm32"))]
extern crate alloc;
#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "resident-images"
))]
libos_common::resident_entry!(primary, displayos::resident_turn);

#[cfg(all(
    target_os = "none",
    not(all(feature = "resident-images", target_arch = "aarch64"))
))]
#[path = "mod.rs"]
mod root;
// quick terminal overlay

#[cfg(all(
    target_os = "none",
    not(all(feature = "resident-images", target_arch = "aarch64"))
))]
pub(crate) use root::*;

#[cfg(not(any(target_os = "none", target_arch = "wasm32")))]
fn main() {}

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
pub use browser::{ui, vector};

#[cfg(target_arch = "wasm32")]
mod browser_wayland;
#[cfg(target_arch = "wasm32")]
#[path = "runtime/tasks/wayland_runtime/display_session_adapter.rs"]
mod display_session_adapter;
#[cfg(target_arch = "wasm32")]
mod session;
