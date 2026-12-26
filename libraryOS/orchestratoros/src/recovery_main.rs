#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(target_os = "none")]
use orchestratoros::recovery_entry_main as enter_orchestrator;
#[cfg(target_os = "none")]
mod native_entry;

#[cfg(not(target_os = "none"))]
fn main() {}
