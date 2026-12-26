#![cfg_attr(not(test), no_std)]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod serial;

pub mod pager;
pub mod reclaim;
pub mod swap;
