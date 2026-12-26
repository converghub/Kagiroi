#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
libos_common::resident_entry!(secondary, displayos::resident_turn);

#[cfg(not(target_os = "none"))]
fn main() {}
