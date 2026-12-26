#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
libos_common::resident_entry!(secondary, storageos::resident::turn);

#[cfg(target_os = "none")]
include!("entry.rs");

#[cfg(not(target_os = "none"))]
fn main() {}
