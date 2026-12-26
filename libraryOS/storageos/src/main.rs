#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
include!("entry.rs");

#[cfg(all(target_os = "none", feature = "resident-images"))]
libos_common::resident_entry!(primary, storageos::resident::turn);

#[cfg(not(any(target_os = "none", target_arch = "wasm32")))]
fn main() {}

#[cfg(target_arch = "wasm32")]
mod browser;
