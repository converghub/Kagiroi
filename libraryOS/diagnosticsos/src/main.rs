#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
use diagnosticsos::entry_main;

#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
libos_common::resident_entry!(primary, diagnosticsos::resident_turn);

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    entry_main()
}

#[cfg(target_arch = "wasm32")]
mod browser;

#[cfg(not(target_os = "none"))]
fn main() {}
