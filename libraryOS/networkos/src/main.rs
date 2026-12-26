#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
use networkos::entry_main;

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "resident-images"
))]
libos_common::resident_entry!(primary, networkos::resident_turn);

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    entry_main()
}

#[cfg(not(any(target_os = "none", target_arch = "wasm32")))]
fn main() {}

#[cfg(target_arch = "wasm32")]
#[path = "browser_entry.rs"]
mod browser_entry;
