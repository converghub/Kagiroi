#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
use orchestratoros::entry_main as enter_orchestrator;
#[cfg(target_os = "none")]
mod native_entry;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
libos_common::resident_entry!(secondary, orchestratoros::resident_turn);

#[cfg(not(target_os = "none"))]
fn main() {}
