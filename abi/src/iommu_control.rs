//! Capability-only IOMMU resource control. Numeric endpoint/domain metadata
//! is descriptive and never accepted as attach or mapping authority.
use crate::capability::CapToken;

pub const VERSION: u16 = 2;
pub const RIGHTS: u32 = 3; // R | W; generic transfer/drop/map is forbidden.
pub const ACQUIRE_ROOT: u32 = 1;
pub const QUERY_ENDPOINT: u32 = 2;
pub const OPEN_ENDPOINT: u32 = 3;
pub const CREATE_DOMAIN: u32 = 4;
pub const ATTACH: u32 = 5;
pub const DETACH: u32 = 6;
pub const RELEASE: u32 = 7;
/// Map one owned page at its capability-derived physical IOVA under a binding.
pub const MAP_PAGE: u32 = 8;
pub const UNMAP_PAGE: u32 = 9;
/// Explicit aligned DWORD read of one owned endpoint; device reads may have effects.
pub const READ_PCI_CONFIG: u32 = 10;
pub const KIND_ROOT: u32 = 1;
pub const KIND_ENDPOINT: u32 = 2;
pub const KIND_DOMAIN: u32 = 3;
pub const KIND_BINDING: u32 = 4;
pub const KIND_MAPPING: u32 = 5;

pub const DELEGATE_BINDING_V2: u32 = 1;
pub const REVOKE_BINDING_DELEGATION_V2: u32 = 2;
/// Root-authorized holder publication. The target is selected exclusively by
/// its ENV_ROOT token, never by a scalar PID. No device/domain control grant.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct BindingDelegationRequestV2 {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub flags: u32,
    pub reserved0: u32,
    pub root: CapToken,
    pub binding: CapToken,
    pub target_root: CapToken,
}
impl BindingDelegationRequestV2 {
    pub fn new(operation: u32, root: CapToken, binding: CapToken, target_root: CapToken) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation,
            root,
            binding,
            target_root,
            ..Self::default()
        }
    }
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && matches!(
                self.operation,
                DELEGATE_BINDING_V2 | REVOKE_BINDING_DELEGATION_V2
            )
            && self.flags == 0
            && self.reserved0 == 0
            && dma_binding_selector_v2_canonical(self.root)
            && dma_binding_selector_v2_canonical(self.binding)
            && self.root != self.binding
            && self.target_root.res_id >> 28 == u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_root.res_id & 0x0fff_ffff)
            && self.target_root.rights & crate::capability::Rights::M.bits() != 0
            && self.target_root.mac != 0
    }
}
const _: () = assert!(core::mem::size_of::<BindingDelegationRequestV2>() == 64);

/// Canonical SYS_EXO_REGISTER_DMA_V2 input. The binding token is a selector,
/// never an activation receipt; the Kernel authenticates its actual holder,
/// resource incarnation and attached Runtime object with all owned RAM inputs.
pub const MAX_DMA_REGISTRATION_PAGES_V2: usize = 32_768;
pub fn dma_binding_selector_v2_canonical(binding: CapToken) -> bool {
    binding.res_id >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
        && binding.res_id & 0x0fff_ffff != 0
        && binding.rights == RIGHTS
        && binding.mac != 0
}
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct DmaRegistrationRequestV2 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub binding: CapToken,
    pub page_caps_ptr: u64,
    pub page_cap_count: u32,
    pub reserved0: u32,
}
impl DmaRegistrationRequestV2 {
    pub fn new(binding: CapToken, page_caps_ptr: u64, page_cap_count: u32) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            binding,
            page_caps_ptr,
            page_cap_count,
            ..Self::default()
        }
    }

    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.reserved0 == 0
            && dma_binding_selector_v2_canonical(self.binding)
            && self.page_cap_count != 0
            && self.page_cap_count as usize <= MAX_DMA_REGISTRATION_PAGES_V2
            && self.page_caps_ptr != 0
            && self.page_caps_ptr.is_multiple_of(8)
            && self
                .page_caps_ptr
                .checked_add(u64::from(self.page_cap_count) * 16)
                .is_some()
    }
}
const _: () = assert!(core::mem::size_of::<DmaRegistrationRequestV2>() == 40);

/// One contiguous owned RAM run, independently bounded from control inputs.
/// Its result is a KIND_MAPPING control cap, never a DMA capability or activation.
pub const MAX_MAP_RUN_PAGES_V2: usize = 32_768;
/// Guest virtual address and byte extent. Physical addresses are never inputs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SharedDmaReadRequest {
    pub binding: CapToken,
    pub address: u64,
    pub bytes: u64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SharedDmaReadReply {
    pub lease: CapToken,
    pub mapping_generation: u64,
    pub iova: u64,
    pub bytes: u64,
}
const _: () = assert!(core::mem::size_of::<SharedDmaReadRequest>() == 32);
const _: () = assert!(core::mem::size_of::<SharedDmaReadReply>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct MapRunRequestV2 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub root: CapToken,
    pub binding: CapToken,
    pub page_caps_ptr: u64,
    pub page_count: u32,
    pub reserved0: u32,
}
impl MapRunRequestV2 {
    pub fn canonical(&self) -> bool {
        let control_shape = |cap: CapToken| {
            cap.res_id >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
                && cap.res_id & 0x0fff_ffff != 0
                && cap.rights == RIGHTS
                && cap.mac != 0
        };
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.reserved0 == 0
            && control_shape(self.root)
            && control_shape(self.binding)
            && self.root != self.binding
            && self.page_count != 0
            && self.page_count as usize <= MAX_MAP_RUN_PAGES_V2
            && self.page_caps_ptr != 0
            && self.page_caps_ptr.is_multiple_of(8)
            && self
                .page_caps_ptr
                .checked_add(u64::from(self.page_count) * 16)
                .is_some()
    }
}
const _: () = assert!(core::mem::size_of::<MapRunRequestV2>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Request {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub flags: u32,
    pub index: u32,
    pub root: CapToken,
    pub first: CapToken,
    pub second: CapToken,
}
impl Request {
    pub fn new(operation: u32) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation,
            ..Self::default()
        }
    }
    pub fn canonical(&self) -> bool {
        let zero = CapToken::default();
        if self.version != VERSION
            || self.size as usize != core::mem::size_of::<Self>()
            || self.flags != 0
        {
            return false;
        }
        match self.operation {
            ACQUIRE_ROOT => {
                self.index == 0 && self.root == zero && self.first == zero && self.second == zero
            }
            QUERY_ENDPOINT | OPEN_ENDPOINT => {
                self.root != zero && self.first == zero && self.second == zero
            }
            CREATE_DOMAIN => {
                self.index == 0 && self.root != zero && self.first == zero && self.second == zero
            }
            ATTACH | MAP_PAGE => {
                self.index == 0 && self.root != zero && self.first != zero && self.second != zero
            }
            DETACH | RELEASE | UNMAP_PAGE => {
                self.index == 0 && self.root != zero && self.first != zero && self.second == zero
            }
            READ_PCI_CONFIG => {
                self.index <= 252
                    && self.index % 4 == 0
                    && self.root != zero
                    && self.first != zero
                    && self.second == zero
            }
            _ => false,
        }
    }
}

/// Result of one explicitly selected config DWORD. It grants no authority.
/// Config reads can reach device registers; this is not a side-effect-free snapshot.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PciConfigReadV2 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub offset: u32,
    pub value: u32,
}
impl PciConfigReadV2 {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.endpoint_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource & 0x0fff_ffff != 0
            && self.endpoint_generation != 0
            && self.offset <= 252
            && self.offset % 4 == 0
    }
}
const _: () = assert!(core::mem::size_of::<PciConfigReadV2>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Reply {
    pub version: u16,
    pub size: u16,
    pub kind: u32,
    pub endpoint: u32,
    pub hardware_domain: u32,
    pub capability: CapToken,
    pub endpoint_generation: u64,
    pub domain_generation: u64,
    pub binding_generation: u64,
    pub vendor_id: u16,
    pub device_id: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub reserved0: u8,
    pub flags: u32,
    pub endpoint_count: u32,
    pub backend_incarnation: u64,
}
impl Reply {
    pub fn empty() -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            ..Self::default()
        }
    }
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.reserved0 == 0
            && self.flags == 0
    }
}
const _: () = assert!(core::mem::size_of::<Request>() == 64);
const _: () = assert!(core::mem::size_of::<Reply>() == 80);

/// Descriptive exact run metadata plus its existing mapping control capability.
/// The numeric fields confer no DMA/enforcement or queue-publication authority.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct MapRunReplyV2 {
    pub control: Reply,
    pub iova: u64,
    pub page_count: u32,
    pub reserved0: u32,
    pub mapping_generation: u64,
}
impl MapRunReplyV2 {
    pub fn canonical(&self) -> bool {
        self.control.canonical()
            && self.control.kind == KIND_MAPPING
            && self.control.capability.res_id >> 28
                == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.control.capability.res_id & 0x0fff_ffff != 0
            && self.control.capability.rights == RIGHTS
            && self.control.capability.mac != 0
            && self.control.endpoint_generation != 0
            && self.control.hardware_domain != 0
            && self.control.domain_generation != 0
            && self.control.binding_generation != 0
            && self.control.backend_incarnation != 0
            && self.page_count != 0
            && self.page_count as usize <= MAX_MAP_RUN_PAGES_V2
            && self.reserved0 == 0
            && self.mapping_generation != 0
            && self.iova.is_multiple_of(4096)
            && self
                .iova
                .checked_add(u64::from(self.page_count) * 4096)
                .is_some()
    }
}
const _: () = assert!(core::mem::size_of::<MapRunReplyV2>() == 104);

#[cfg(test)]
mod tests {
    fn binding_delegation_fixture() -> BindingDelegationRequestV2 {
        BindingDelegationRequestV2::new(
            DELEGATE_BINDING_V2,
            CapToken {
                res_id: 0xf000_0011,
                rights: RIGHTS,
                mac: 11,
            },
            CapToken {
                res_id: 0xf000_0012,
                rights: RIGHTS,
                mac: 12,
            },
            CapToken {
                res_id: u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE) << 28 | 2,
                rights: crate::capability::Rights::M.bits(),
                mac: 13,
            },
        )
    }

    #[test]
    fn binding_delegation_requires_mapping_authority_not_execution_rights() {
        let mut request = binding_delegation_fixture();
        assert!(
            request.canonical(),
            "M-only Root is a valid mutation selector"
        );
        request.target_root.rights = crate::capability::Rights::X.bits();
        assert!(!request.canonical(), "X alone cannot delegate a binding");
        request.target_root.rights = crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
        assert!(request.canonical());
        request.target_root.rights &= !crate::capability::Rights::M.bits();
        assert!(!request.canonical());
    }

    #[test]
    fn binding_delegation_requires_one_full_generation_target() {
        let mut request = binding_delegation_fixture();
        let ty = u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE) << 28;
        for pid in [2, (1 << crate::proc::PID_INDEX_BITS_V1) | 17] {
            request.target_root.res_id = ty | pid;
            assert!(request.canonical());
        }
        for pid in [0, 17, (1 << crate::proc::PID_INDEX_BITS_V1) | 2] {
            request.target_root.res_id = ty | pid;
            assert!(!request.canonical(), "noncanonical target PID {pid}");
        }
    }

    #[test]
    fn binding_delegation_wire_rejects_ambiguous_or_reserved_fields() {
        let request = binding_delegation_fixture();
        assert_eq!(core::mem::size_of::<BindingDelegationRequestV2>(), 64);
        assert_eq!(
            core::mem::offset_of!(BindingDelegationRequestV2, operation),
            4
        );
        assert_eq!(core::mem::offset_of!(BindingDelegationRequestV2, root), 16);
        assert_eq!(
            core::mem::offset_of!(BindingDelegationRequestV2, binding),
            32
        );
        assert_eq!(
            core::mem::offset_of!(BindingDelegationRequestV2, target_root),
            48
        );
        let mut revoked = request;
        revoked.operation = REVOKE_BINDING_DELEGATION_V2;
        assert!(revoked.canonical());
        for invalid in [
            BindingDelegationRequestV2 {
                version: 1,
                ..request
            },
            BindingDelegationRequestV2 {
                size: 63,
                ..request
            },
            BindingDelegationRequestV2 {
                operation: 0,
                ..request
            },
            BindingDelegationRequestV2 {
                operation: 3,
                ..request
            },
            BindingDelegationRequestV2 {
                flags: 1,
                ..request
            },
            BindingDelegationRequestV2 {
                reserved0: 1,
                ..request
            },
            BindingDelegationRequestV2 {
                root: request.binding,
                ..request
            },
        ] {
            assert!(!invalid.canonical());
        }
        for index in 0..3 {
            let mut wrong = request;
            let cap = match index {
                0 => &mut wrong.root,
                1 => &mut wrong.binding,
                _ => &mut wrong.target_root,
            };
            cap.mac = 0;
            assert!(!wrong.canonical());
        }
        assert!(!BindingDelegationRequestV2::default().canonical());
    }

    #[test]
    fn dma_registration_requires_an_explicit_binding_and_one_canonical_shape() {
        use super::*;
        let binding = CapToken {
            res_id: 0xf0000001,
            rights: RIGHTS,
            mac: 1,
        };
        let mut request = DmaRegistrationRequestV2::new(binding, 0x1000, 1);
        assert_eq!(crate::syscall::SYS_EXO_REGISTER_DMA_V2, 641);
        assert_ne!(
            crate::version::EXO_ABI_FEATURES_COMMON_V1
                & crate::version::EXO_ABI_FEATURE_BOUND_DMA_REGISTRATION_V2,
            0
        );
        assert!(request.canonical());
        assert_eq!(core::mem::size_of::<DmaRegistrationRequestV2>(), 40);
        assert_eq!(core::mem::offset_of!(DmaRegistrationRequestV2, binding), 8);
        assert_eq!(
            core::mem::offset_of!(DmaRegistrationRequestV2, page_caps_ptr),
            24
        );
        assert_eq!(
            core::mem::offset_of!(DmaRegistrationRequestV2, reserved0),
            36
        );
        for count in [0, MAX_DMA_REGISTRATION_PAGES_V2 as u32 + 1] {
            request.page_cap_count = count;
            assert!(!request.canonical());
        }
        request.page_cap_count = 1;
        for address in [0, 0x1001, u64::MAX - 7] {
            request.page_caps_ptr = address;
            assert!(!request.canonical());
        }
        request.page_caps_ptr = 0x1000;
        request.binding = CapToken::default();
        assert!(!request.canonical());
        request.binding = binding;
        request.binding.rights |= 8;
        assert!(!request.canonical());
        request.binding = binding;
        request.binding.mac = 0;
        assert!(!request.canonical());
        request.binding = binding;
        request.flags = 1;
        assert!(!request.canonical());
        request.flags = 0;
        request.reserved0 = 1;
        assert!(!request.canonical());
        request.reserved0 = 0;
        request.version = 1;
        assert!(!request.canonical());
        assert!(!DmaRegistrationRequestV2::default().canonical());
    }
    #[test]
    fn owned_run_wire_is_bounded_and_does_not_advertise_dma_activation() {
        assert_eq!(crate::syscall::SYS_EXO_IOMMU_MAP_RUN_V2, 639);
        let feature = crate::version::EXO_ABI_FEATURE_IOMMU_MAP_RUN_V2;
        assert_ne!(crate::version::EXO_ABI_FEATURES_AARCH64_V1 & feature, 0);
        assert_eq!(crate::version::EXO_ABI_FEATURES_X86_64_V1 & feature, 0);
        assert_eq!(core::mem::size_of::<MapRunRequestV2>(), 56);
        assert_eq!(core::mem::offset_of!(MapRunRequestV2, root), 8);
        assert_eq!(core::mem::offset_of!(MapRunRequestV2, page_caps_ptr), 40);
        assert_eq!(core::mem::offset_of!(MapRunRequestV2, reserved0), 52);
        assert_eq!(core::mem::size_of::<MapRunReplyV2>(), 104);
        assert_eq!(core::mem::offset_of!(MapRunReplyV2, mapping_generation), 96);
        assert!(!MapRunReplyV2::default().canonical());
        let mut request = MapRunRequestV2 {
            version: VERSION,
            size: 56,
            flags: 0,
            root: CapToken {
                res_id: 0xf0000001,
                rights: RIGHTS,
                mac: 1,
            },
            binding: CapToken {
                res_id: 0xf0000002,
                rights: RIGHTS,
                mac: 2,
            },
            page_caps_ptr: 0x1000,
            page_count: 2,
            reserved0: 0,
        };
        for count in [2, 900, MAX_MAP_RUN_PAGES_V2 as u32] {
            request.page_count = count;
            assert!(request.canonical());
        }
        for count in [0, MAX_MAP_RUN_PAGES_V2 as u32 + 1] {
            request.page_count = count;
            assert!(!request.canonical());
        }
        request.page_count = 2;
        for pointer in [0, 0x1001, u64::MAX - 7] {
            request.page_caps_ptr = pointer;
            assert!(!request.canonical());
        }
        request.page_caps_ptr = 0x1000;
        request.flags = 1;
        assert!(!request.canonical());
        request.flags = 0;
        request.reserved0 = 1;
        assert!(!request.canonical());
        request.reserved0 = 0;
        request.binding = request.root;
        assert!(!request.canonical());
    }
    use super::*;
    #[test]
    fn request_is_capability_only_and_rejects_unused_inputs() {
        let mut request = Request::new(ACQUIRE_ROOT);
        assert!(request.canonical());
        request.index = 1;
        assert!(!request.canonical());
        request.index = 0;
        request.flags = 1;
        assert!(!request.canonical());
        request.flags = 0;
        request.operation = ATTACH;
        assert!(!request.canonical());
        let cap = CapToken {
            res_id: 0xf0000001,
            rights: RIGHTS,
            mac: 1,
        };
        request.root = cap;
        request.first = cap;
        request.second = cap;
        assert!(request.canonical());
        request.operation = DETACH;
        assert!(!request.canonical());
        request.second = CapToken::default();
        assert!(request.canonical());
    }

    #[test]
    fn wire_has_no_implicit_padding_and_reply_does_not_carry_proof_authority() {
        assert_eq!(core::mem::offset_of!(Request, root), 16);
        assert_eq!(core::mem::offset_of!(Reply, capability), 16);
        assert_eq!(core::mem::offset_of!(Reply, backend_incarnation), 72);
        let mut reply = Reply::empty();
        assert!(reply.canonical());
        reply.reserved0 = 1;
        assert!(!reply.canonical());
    }
}
