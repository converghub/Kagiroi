//! Workspace identity constants also used by the guest-native build script.

/// A minted, boot-local mount generation in the retained image input.
pub const VIEW_TAG: u64 = 1 << 63;

/// Read the caller's current private mount generation. This grants no other subject's handle.
pub const OWN_GENERATION: u64 = 13;

// The standalone build script has no ABI crate. The ABI owner checks this
// wire number against the public syscall table at compile time.
pub(super) const CHANNEL_SYSCALL_NUMBER: usize = 654;
