//! What a backend can do. A personality reads these before it promises a
//! behavior to its own programs; it never probes by trying an operation.
use crate::name::NamePolicy;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackendCaps(u32);

impl BackendCaps {
    pub const NONE: Self = Self(0);
    /// Every change is refused.
    pub const READ_ONLY: Self = Self(1 << 0);
    /// Contents outlive the mount.
    pub const PERSISTENT: Self = Self(1 << 1);
    /// A successful sync survives loss of power.
    pub const DURABLE_SYNC: Self = Self(1 << 2);
    pub const HARD_LINKS: Self = Self(1 << 3);
    pub const LINKS: Self = Self(1 << 4);
    /// A rename replaces its target in one step.
    pub const ATOMIC_RENAME: Self = Self(1 << 5);
    pub const POSIX_SECURITY: Self = Self(1 << 6);
    pub const ACL: Self = Self(1 << 7);
    /// Small named values on a node (extended attributes).
    pub const ATTRIBUTES: Self = Self(1 << 8);
    /// Further byte streams on a node (alternate data streams, resource forks).
    pub const NAMED_STREAMS: Self = Self(1 << 9);
    pub const SPARSE: Self = Self(1 << 10);
    /// Pages of a file can be shared with a process and written back.
    pub const MAP_SHARED: Self = Self(1 << 11);
    /// Contents can change without passing through this interface (a host share).
    pub const EXTERNAL_CHANGES: Self = Self(1 << 12);
    /// The backend keeps locks itself; the caller must ask it, not a local table.
    pub const OWN_LOCKS: Self = Self(1 << 13);
    /// The backend reports changes it did not receive through this interface.
    pub const CHANGE_EVENTS: Self = Self(1 << 14);
    /// Backend-defined control requests on a node (running an mcpfs tool).
    pub const CONTROL: Self = Self(1 << 15);
    /// Node numbers stay the same across mounts.
    pub const STABLE_NODES: Self = Self(1 << 16);
    /// Fifo and socket nodes can be stored.
    pub const SPECIAL_NODES: Self = Self(1 << 17);
    pub const DEVICE_NODES: Self = Self(1 << 18);
    /// A node's current contents can be fixed as a separate, unchanging node.
    pub const SNAPSHOTS: Self = Self(1 << 19);
    /// A lookup may ask to ignore case.
    pub const IGNORE_CASE_LOOKUP: Self = Self(1 << 20);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackendInfo {
    pub caps: BackendCaps,
    pub names: NamePolicy,
    /// Stored times are multiples of this many nanoseconds.
    pub time_granularity_ns: u32,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_combine_and_are_tested_as_a_set() {
        let caps = BackendCaps::READ_ONLY
            .union(BackendCaps::ATTRIBUTES)
            .union(BackendCaps::CONTROL);
        assert!(caps.contains(BackendCaps::READ_ONLY));
        assert!(caps.contains(BackendCaps::ATTRIBUTES.union(BackendCaps::CONTROL)));
        assert!(!caps.contains(BackendCaps::READ_ONLY.union(BackendCaps::PERSISTENT)));
        assert!(caps.contains(BackendCaps::NONE));
        assert_eq!(BackendCaps::NONE.bits(), 0);
    }
}
