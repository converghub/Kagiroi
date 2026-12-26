//! The development pair shares one build of DisplayOS. The normal and
//! browser entries retain their original targets and feature selection.
#![no_std]
#![cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
#![feature(alloc_error_handler)]
#![allow(
    unused_mut,
    unused_variables,
    unused_assignments,
    unused_unsafe,
    dead_code,
    static_mut_refs
)]
extern crate alloc;
#[path = "mod.rs"]
mod root;
pub(crate) use root::*;

/// # Safety
/// Arguments are the two live reborrows in the shell driver's turn.
/// Both links use this one library. No reference survives the call.
pub unsafe fn resident_turn(ctx: *mut (), call: *mut ()) {
    unsafe {
        runtime::r#loop::resident::run(ctx, call);
    }
}
