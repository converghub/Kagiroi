//! Static LinuxCompat boot defaults: typed data only.
//!
//! The canonical catalogue is `libraryOS/linux_compat/rootfs_defaults.tsv`.
//! `scripts/kagiroi_linux_boot_defaults.py` produces the Rust snapshot.
//! Consuming it does not grant access, change an archive entry, or choose
//! a filesystem route. The boot loader retains its existing insertion rules.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootfsDefault {
    Directory(&'static str, u32),
    Symlink(&'static str, &'static str),
    File(&'static str, u32, &'static str),
}

#[path = "linux_rootfs_defaults/entries.rs"]
mod entries;
pub use entries::DEFAULTS;
