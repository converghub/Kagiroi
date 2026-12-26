#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
use orchestratoros::entry_main as enter_orchestrator;
#[cfg(target_os = "none")]
mod native_entry;

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
libos_common::resident_entry!(primary, orchestratoros::resident_turn);

#[cfg(not(any(target_os = "none", target_arch = "wasm32")))]
fn main() {}

#[cfg(target_arch = "wasm32")]
mod browser;
