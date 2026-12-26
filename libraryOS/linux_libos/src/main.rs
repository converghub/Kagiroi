//! The libOS image entered before the dynamic linker (see `lib.rs`).
#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(all(target_os = "none", target_arch = "aarch64"))]
mod image;

#[cfg(not(target_os = "none"))]
fn main() {}
