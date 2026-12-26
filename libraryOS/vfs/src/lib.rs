//! The filesystem interface shared by every personality. A personality (Linux,
//! and later Windows or macOS compatibility) translates its own paths, error
//! numbers and open-file rules; a backend stores nodes and declares what it can
//! do. Nothing here knows a path separator, an errno or a syscall number.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod backend;
pub mod caps;
pub mod error;
pub mod mount;
pub mod name;
pub mod node;
pub mod volume;

pub use backend::Backend;
pub use caps::{BackendCaps, BackendInfo};
pub use error::{Error, Result};
pub use name::{CaseRule, Match, Name, NamePolicy, Normalization};
pub use node::{
    Acl, AclKind, AttributeChange, Attributes, Create, DeviceNumber, DirEntry, LinkKind, NodeId,
    NodeKind, PageGrant, Posix, Replace, Security, Stream, Times, Timestamp,
};
