pub const VERSION_V1: u16 = 1;
pub const NAMESPACE_ROOT: u32 = 0;
/// Unbound namespace sentinel (fail-closed default).
///
/// `0` is reserved for the global/root namespace, so unbound uses a distinct value.
pub const NAMESPACE_UNBOUND: u32 = 0xFFFF_FFFF;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NamespaceId(pub u32);

impl NamespaceId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }

    pub const fn root() -> Self {
        Self(Self::ROOT_VALUE)
    }

    pub const fn unbound() -> Self {
        Self(Self::UNBOUND_VALUE)
    }

    pub const fn is_unbound(self) -> bool {
        self.0 == Self::UNBOUND_VALUE
    }

    const ROOT_VALUE: u32 = NAMESPACE_ROOT;
    const UNBOUND_VALUE: u32 = NAMESPACE_UNBOUND;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NamespaceConfig {
    pub version: u16,
    /// V1 accepts zero only. This word is not an extension or policy channel.
    pub reserved0: u16,
    pub fs: NamespaceId,
    pub net: NamespaceId,
    pub pid: NamespaceId,
}

impl NamespaceConfig {
    pub const fn new(fs: NamespaceId, net: NamespaceId, pid: NamespaceId) -> Self {
        Self {
            version: VERSION_V1,
            reserved0: 0,
            fs,
            net,
            pid,
        }
    }

    pub const fn root() -> Self {
        Self::new(
            NamespaceId::root(),
            NamespaceId::root(),
            NamespaceId::root(),
        )
    }

    pub const fn unbound() -> Self {
        Self::new(
            NamespaceId::unbound(),
            NamespaceId::unbound(),
            NamespaceId::unbound(),
        )
    }

    /// V1 has no namespace flags. Reserved initial-image selection is a
    /// separate libOS policy decision and must never be smuggled through this
    /// persistent membership descriptor.
    pub const fn has_valid_reserved(self) -> bool {
        self.reserved0 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_v1_rejects_nonzero_reserved_word() {
        let root = NamespaceConfig::root();
        assert!(root.has_valid_reserved());
        let mut unknown = root;
        unknown.reserved0 = 1;
        assert!(!unknown.has_valid_reserved());
    }
}
