//! Activation preparation data. Neither a candidate nor a nonce authorizes DMA.
use crate::{capability::CapToken, iommu_control::dma_binding_selector_v2_canonical};

pub const VERSION: u16 = 2;
pub const PREPARE: u32 = 1;
pub const ABORT: u32 = 2;
pub const OBSERVE_EVIDENCE: u32 = 3;
pub const PREPARED: u32 = 1;
pub const ABORTED: u32 = 2;
pub const MAX_BINDINGS: usize = 8;
pub const MAP: u32 = 1;
pub const UNMAP: u32 = 2;
pub const RETIRE: u32 = 3;
pub const MAX_MAPPING_ATTEMPTS: usize = 16;
pub const DEVICE_PREPARE: u32 = 1;
pub const DEVICE_OBSERVE: u32 = 2;
pub const DEVICE_CANCEL: u32 = 3;
pub const DEVICE_POSITIVE_WINDOW: u32 = 4;
pub const DEVICE_ARM_POSITIVE: u32 = 5;
pub const DEVICE_STOP_POSITIVE: u32 = 6;
pub const DEVICE_DENIED_WINDOW: u32 = 7;
pub const DEVICE_ARM_DENIED: u32 = 8;
pub const DEVICE_STOP_DENIED: u32 = 9;
pub const DEVICE_AUDIT_WINDOW: u32 = 10;
pub const DEVICE_PREPARING: u32 = 1;
pub const DEVICE_FENCED: u32 = 2;
pub const DEVICE_CANCELLED: u32 = 3;
pub const DEVICE_UNKNOWN: u32 = 4;
pub const DEVICE_CANCELLING: u32 = 5;
pub const DEVICE_WINDOW_PREPARING: u32 = 6;
pub const DEVICE_WINDOW_READY: u32 = 7;
pub const DEVICE_ARMING: u32 = 8;
pub const DEVICE_ARMED: u32 = 9;
pub const DEVICE_STOPPING: u32 = 10;
pub const DEVICE_STOPPED: u32 = 11;

/// Normal candidate custody only. Positive ARM needs its independent actual window/fence owner.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct DeviceRequest {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub root: CapToken,
    pub nonce: u64,
    pub binding: CapToken,
    pub endpoint: CapToken,
    pub mapping: CapToken,
    pub guard: CapToken,
    pub target_root: CapToken,
}
impl DeviceRequest {
    pub fn canonical(&self) -> bool {
        let caps = [self.root, self.binding, self.endpoint, self.mapping];
        let ram = (crate::capability::Rights::R
            | crate::capability::Rights::W
            | crate::capability::Rights::M
            | crate::capability::Rights::D)
            .bits();
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && matches!(
                self.operation,
                DEVICE_PREPARE
                    | DEVICE_OBSERVE
                    | DEVICE_CANCEL
                    | DEVICE_POSITIVE_WINDOW
                    | DEVICE_ARM_POSITIVE
                    | DEVICE_STOP_POSITIVE
                    | DEVICE_DENIED_WINDOW
                    | DEVICE_ARM_DENIED
                    | DEVICE_STOP_DENIED
                    | DEVICE_AUDIT_WINDOW
            )
            && self.nonce != 0
            && caps.iter().enumerate().all(|(i, c)| {
                dma_binding_selector_v2_canonical(*c)
                    && caps[..i].iter().all(|old| old.res_id != c.res_id)
            })
            && self.guard.res_id != 0
            && self.guard.res_id >> 28 == 0
            && self.guard.mac != 0
            && self.guard.rights & ram == ram
            && self.target_root.res_id >> 28 == u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_root.res_id & 0x0fff_ffff)
            && self.target_root.mac != 0
            && self.target_root.rights & crate::capability::Rights::M.bits() != 0
    }
    pub fn same_scope(self, other: Self) -> bool {
        Self {
            operation: DEVICE_PREPARE,
            ..self
        } == Self {
            operation: DEVICE_PREPARE,
            ..other
        }
    }
}
const _: () = assert!(core::mem::size_of::<DeviceRequest>() == 112);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceObservation {
    pub phase: u32,
    pub nonce: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub mapping_generation: u64,
    pub guard_resource: u32,
    pub target_pid: u32,
    pub target_address_incarnation: u64,
    pub frame_count: u32,
    pub backend_incarnation: u64,
}
impl DeviceObservation {
    pub const WIRE_BYTES: usize = 72;
    pub fn encode(self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&self.phase.to_le_bytes());
        b[8..16].copy_from_slice(&self.nonce.to_le_bytes());
        b[16..20].copy_from_slice(&self.endpoint.to_le_bytes());
        b[20..24].copy_from_slice(&self.endpoint_resource.to_le_bytes());
        b[24..32].copy_from_slice(&self.endpoint_generation.to_le_bytes());
        b[32..40].copy_from_slice(&self.mapping_generation.to_le_bytes());
        b[40..44].copy_from_slice(&self.guard_resource.to_le_bytes());
        b[44..48].copy_from_slice(&self.target_pid.to_le_bytes());
        b[48..56].copy_from_slice(&self.target_address_incarnation.to_le_bytes());
        b[56..60].copy_from_slice(&self.frame_count.to_le_bytes());
        b[64..72].copy_from_slice(&self.backend_incarnation.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8; Self::WIRE_BYTES]) -> Option<Self> {
        if u16::from_le_bytes(b[..2].try_into().ok()?) != VERSION
            || u16::from_le_bytes(b[2..4].try_into().ok()?) as usize != Self::WIRE_BYTES
            || b[60..64] != [0; 4]
        {
            return None;
        }
        let v = Self {
            phase: u32::from_le_bytes(b[4..8].try_into().ok()?),
            nonce: u64::from_le_bytes(b[8..16].try_into().ok()?),
            endpoint: u32::from_le_bytes(b[16..20].try_into().ok()?),
            endpoint_resource: u32::from_le_bytes(b[20..24].try_into().ok()?),
            endpoint_generation: u64::from_le_bytes(b[24..32].try_into().ok()?),
            mapping_generation: u64::from_le_bytes(b[32..40].try_into().ok()?),
            guard_resource: u32::from_le_bytes(b[40..44].try_into().ok()?),
            target_pid: u32::from_le_bytes(b[44..48].try_into().ok()?),
            target_address_incarnation: u64::from_le_bytes(b[48..56].try_into().ok()?),
            frame_count: u32::from_le_bytes(b[56..60].try_into().ok()?),
            backend_incarnation: u64::from_le_bytes(b[64..72].try_into().ok()?),
        };
        (matches!(
            v.phase,
            DEVICE_PREPARING
                | DEVICE_FENCED
                | DEVICE_CANCELLED
                | DEVICE_UNKNOWN
                | DEVICE_CANCELLING
                | DEVICE_WINDOW_PREPARING
                | DEVICE_WINDOW_READY
                | DEVICE_ARMING
                | DEVICE_ARMED
                | DEVICE_STOPPING
                | DEVICE_STOPPED
        ) && v.nonce != 0
            && v.endpoint_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && v.endpoint_generation != 0
            && v.mapping_generation != 0
            && v.guard_resource != 0
            && v.guard_resource >> 28 == 0
            && crate::proc::exact_pid_identity_is_valid_v1(v.target_pid)
            && v.target_address_incarnation != 0
            && v.frame_count > 1
            && v.frame_count <= crate::iommu_control::MAX_MAP_RUN_PAGES_V2 as u32 + 1
            && v.backend_incarnation != 0)
            .then_some(v)
    }
}

/// Candidate-scoped bootstrap only. Never a normal DMA registration request.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct MappingRequest {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub root: CapToken,
    pub nonce: u64,
    pub binding: CapToken,
    pub mapping: CapToken,
    pub page_caps_ptr: u64,
    pub page_count: u32,
    pub reserved0: u32,
}
impl MappingRequest {
    pub fn map(
        root: CapToken,
        nonce: u64,
        binding: CapToken,
        page_caps_ptr: u64,
        page_count: u32,
    ) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation: MAP,
            root,
            nonce,
            binding,
            page_caps_ptr,
            page_count,
            ..Self::default()
        }
    }
    pub fn terminal(
        operation: u32,
        root: CapToken,
        nonce: u64,
        binding: CapToken,
        mapping: CapToken,
    ) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation,
            root,
            nonce,
            binding,
            mapping,
            ..Self::default()
        }
    }
    pub fn canonical(&self) -> bool {
        if self.version != VERSION
            || self.size as usize != core::mem::size_of::<Self>()
            || self.nonce == 0
            || self.reserved0 != 0
            || !dma_binding_selector_v2_canonical(self.root)
            || !dma_binding_selector_v2_canonical(self.binding)
            || self.root == self.binding
        {
            return false;
        }
        match self.operation {
            MAP => {
                self.mapping == CapToken::default()
                    && self.page_count != 0
                    && self.page_count as usize <= crate::iommu_control::MAX_MAP_RUN_PAGES_V2
                    && self.page_caps_ptr != 0
                    && self.page_caps_ptr.is_multiple_of(8)
                    && self
                        .page_caps_ptr
                        .checked_add(u64::from(self.page_count) * 16)
                        .is_some()
            }
            UNMAP | RETIRE => {
                self.page_caps_ptr == 0
                    && self.page_count == 0
                    && dma_binding_selector_v2_canonical(self.mapping)
                    && self.mapping != self.root
                    && self.mapping != self.binding
            }
            _ => false,
        }
    }
}
const _: () = assert!(core::mem::size_of::<MappingRequest>() == 80);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingReply {
    pub operation: u32,
    pub nonce: u64,
    pub mapping: CapToken,
    pub iova: u64,
    pub mapping_generation: u64,
    pub page_count: u32,
    pub state: u32,
    pub backend_incarnation: u64,
    pub command_sequence: u64,
    pub command_digest: [u8; 32],
}
impl MappingReply {
    pub const WIRE_BYTES: usize = 104;
    pub fn decode(b: &[u8; Self::WIRE_BYTES]) -> Option<Self> {
        if u16::from_le_bytes(b[..2].try_into().ok()?) != VERSION
            || u16::from_le_bytes(b[2..4].try_into().ok()?) as usize != Self::WIRE_BYTES
        {
            return None;
        }
        let reply = Self {
            operation: u32::from_le_bytes(b[4..8].try_into().ok()?),
            nonce: u64::from_le_bytes(b[8..16].try_into().ok()?),
            mapping: CapToken {
                res_id: u32::from_le_bytes(b[16..20].try_into().ok()?),
                rights: u32::from_le_bytes(b[20..24].try_into().ok()?),
                mac: u64::from_le_bytes(b[24..32].try_into().ok()?),
            },
            iova: u64::from_le_bytes(b[32..40].try_into().ok()?),
            mapping_generation: u64::from_le_bytes(b[40..48].try_into().ok()?),
            page_count: u32::from_le_bytes(b[48..52].try_into().ok()?),
            state: u32::from_le_bytes(b[52..56].try_into().ok()?),
            backend_incarnation: u64::from_le_bytes(b[56..64].try_into().ok()?),
            command_sequence: u64::from_le_bytes(b[64..72].try_into().ok()?),
            command_digest: b[72..104].try_into().ok()?,
        };
        (matches!(reply.operation, MAP | UNMAP | RETIRE)
            && reply.state == reply.operation
            && reply.nonce != 0
            && dma_binding_selector_v2_canonical(reply.mapping)
            && reply.iova != 0
            && reply.iova.is_multiple_of(4096)
            && reply.mapping_generation != 0
            && reply.page_count != 0
            && reply.page_count as usize <= crate::iommu_control::MAX_MAP_RUN_PAGES_V2
            && reply.backend_incarnation != 0
            && reply.command_sequence != 0
            && reply.command_digest != [0; 32])
            .then_some(reply)
    }
    pub fn encode(self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0u8; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&self.operation.to_le_bytes());
        b[8..16].copy_from_slice(&self.nonce.to_le_bytes());
        b[16..20].copy_from_slice(&self.mapping.res_id.to_le_bytes());
        b[20..24].copy_from_slice(&self.mapping.rights.to_le_bytes());
        b[24..32].copy_from_slice(&self.mapping.mac.to_le_bytes());
        b[32..40].copy_from_slice(&self.iova.to_le_bytes());
        b[40..48].copy_from_slice(&self.mapping_generation.to_le_bytes());
        b[48..52].copy_from_slice(&self.page_count.to_le_bytes());
        b[52..56].copy_from_slice(&self.state.to_le_bytes());
        b[56..64].copy_from_slice(&self.backend_incarnation.to_le_bytes());
        b[64..72].copy_from_slice(&self.command_sequence.to_le_bytes());
        b[72..104].copy_from_slice(&self.command_digest);
        b
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Request {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub root: CapToken,
    pub nonce: u64,
    pub binding_count: u32,
    pub flags: u32,
    pub bindings: [CapToken; MAX_BINDINGS],
}
impl Request {
    pub fn prepare(root: CapToken, bindings: &[CapToken]) -> Option<Self> {
        if bindings.is_empty() || bindings.len() > MAX_BINDINGS {
            return None;
        }
        let mut result = Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation: PREPARE,
            root,
            binding_count: bindings.len() as u32,
            ..Self::default()
        };
        result.bindings[..bindings.len()].copy_from_slice(bindings);
        result.canonical().then_some(result)
    }
    pub fn abort(root: CapToken, nonce: u64) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation: ABORT,
            root,
            nonce,
            ..Self::default()
        }
    }
    pub fn canonical(&self) -> bool {
        if self.version != VERSION
            || self.size as usize != core::mem::size_of::<Self>()
            || self.flags != 0
            || !dma_binding_selector_v2_canonical(self.root)
            || self.binding_count as usize > MAX_BINDINGS
        {
            return false;
        }
        let count = self.binding_count as usize;
        if self.bindings[count..]
            .iter()
            .any(|c| *c != CapToken::default())
        {
            return false;
        }
        match self.operation {
            PREPARE => {
                self.nonce == 0
                    && count != 0
                    && self.bindings[..count].iter().enumerate().all(|(i, c)| {
                        dma_binding_selector_v2_canonical(*c)
                            && *c != self.root
                            && !self.bindings[..i].contains(c)
                    })
            }
            ABORT | OBSERVE_EVIDENCE | OBSERVE_REJECTIONS | COMMIT | OBSERVE_NORMAL_DMA
            | RETIRE_COMMITTED => self.nonce != 0 && count == 0,
            _ => false,
        }
    }
}
const _: () = assert!(core::mem::size_of::<Request>() == 168);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub phase: u32,
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub endpoint_count: u32,
    pub binding_count: u32,
    pub inventory_digest: [u8; 32],
    pub expected_binding_digest: [u8; 32],
}
impl Reply {
    pub const WIRE_BYTES: usize = 96;
    /// Decode preparation data only; this constructs no Kernel authority.
    pub fn decode(bytes: &[u8; Self::WIRE_BYTES]) -> Option<Self> {
        if u16::from_le_bytes(bytes[..2].try_into().ok()?) != VERSION
            || u16::from_le_bytes(bytes[2..4].try_into().ok()?) as usize != Self::WIRE_BYTES
        {
            return None;
        }
        let reply = Self {
            phase: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            nonce: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            backend_incarnation: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            endpoint_count: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
            binding_count: u32::from_le_bytes(bytes[28..32].try_into().ok()?),
            inventory_digest: bytes[32..64].try_into().ok()?,
            expected_binding_digest: bytes[64..96].try_into().ok()?,
        };
        (matches!(reply.phase, PREPARED | ABORTED)
            && reply.nonce != 0
            && reply.backend_incarnation != 0
            && reply.binding_count != 0
            && reply.binding_count as usize <= MAX_BINDINGS
            && reply.endpoint_count >= reply.binding_count
            && reply.inventory_digest != [0; 32]
            && reply.expected_binding_digest != [0; 32])
            .then_some(reply)
    }
    pub fn encode(self) -> [u8; Self::WIRE_BYTES] {
        let mut out = [0u8; Self::WIRE_BYTES];
        out[..2].copy_from_slice(&VERSION.to_le_bytes());
        out[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        out[4..8].copy_from_slice(&self.phase.to_le_bytes());
        out[8..16].copy_from_slice(&self.nonce.to_le_bytes());
        out[16..24].copy_from_slice(&self.backend_incarnation.to_le_bytes());
        out[24..28].copy_from_slice(&self.endpoint_count.to_le_bytes());
        out[28..32].copy_from_slice(&self.binding_count.to_le_bytes());
        out[32..64].copy_from_slice(&self.inventory_digest);
        out[64..96].copy_from_slice(&self.expected_binding_digest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_scope_is_exact_and_positive_opcodes_do_not_supply_proof_fields() {
        let good = DeviceRequest {
            version: VERSION,
            size: 112,
            operation: DEVICE_PREPARE,
            root: cap(1),
            nonce: 8,
            binding: cap(2),
            endpoint: cap(3),
            mapping: cap(4),
            guard: CapToken {
                res_id: 100,
                rights: crate::syscall::UnmappedRamModeV1::Shared.rights(),
                mac: 5,
            },
            target_root: CapToken {
                res_id: crate::capability::ResId::make(crate::proc::ENV_ROOT_RESOURCE_TYPE, 2).0,
                rights: crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 6,
            },
        };
        assert!(good.canonical());
        assert!(good.same_scope(DeviceRequest {
            operation: DEVICE_OBSERVE,
            ..good
        }));
        for operation in [
            DEVICE_POSITIVE_WINDOW,
            DEVICE_ARM_POSITIVE,
            DEVICE_STOP_POSITIVE,
            DEVICE_DENIED_WINDOW,
            DEVICE_ARM_DENIED,
            DEVICE_STOP_DENIED,
            DEVICE_AUDIT_WINDOW,
        ] {
            let request = DeviceRequest { operation, ..good };
            assert!(request.canonical());
            assert!(request.same_scope(good));
        }
        for bad in [
            DeviceRequest {
                operation: 11,
                ..good
            },
            DeviceRequest { nonce: 0, ..good },
            DeviceRequest {
                mapping: good.endpoint,
                ..good
            },
            DeviceRequest {
                guard: cap(5),
                ..good
            },
            DeviceRequest {
                target_root: CapToken::default(),
                ..good
            },
        ] {
            assert!(!bad.canonical());
        }
        let value = DeviceObservation {
            phase: DEVICE_FENCED,
            nonce: 8,
            endpoint: 24,
            endpoint_resource: good.endpoint.res_id,
            endpoint_generation: 10,
            mapping_generation: 11,
            guard_resource: 100,
            target_pid: 2,
            target_address_incarnation: 1,
            frame_count: 5,
            backend_incarnation: 7,
        };
        let bytes = value.encode();
        assert_eq!(DeviceObservation::decode(&bytes), Some(value));
        for phase in [
            DEVICE_WINDOW_PREPARING,
            DEVICE_WINDOW_READY,
            DEVICE_ARMING,
            DEVICE_ARMED,
            DEVICE_STOPPING,
            DEVICE_STOPPED,
        ] {
            let observed = DeviceObservation { phase, ..value };
            assert_eq!(
                DeviceObservation::decode(&observed.encode()),
                Some(observed)
            );
        }
        for i in [0, 2, 60] {
            let mut wrong = bytes;
            wrong[i] ^= 1;
            assert!(DeviceObservation::decode(&wrong).is_none());
        }
        let mut wrong = bytes;
        wrong[48..56].fill(0);
        assert!(DeviceObservation::decode(&wrong).is_none());
        assert!(
            DeviceObservation::decode(&DeviceObservation { phase: 12, ..value }.encode()).is_none()
        );
    }
    fn cap(n: u32) -> CapToken {
        CapToken {
            res_id: (u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2) << 28) | n,
            rights: crate::iommu_control::RIGHTS,
            mac: u64::from(n),
        }
    }
    #[test]
    fn exact_bounded_set_rejects_duplicate_tail_unknown_operation_and_false_authority() {
        let root = cap(1);
        let good = Request::prepare(root, &[cap(2), cap(3)]).unwrap();
        assert!(good.canonical());
        for request in [
            Request { nonce: 1, ..good },
            Request { flags: 1, ..good },
            Request {
                operation: 7,
                ..good
            },
            Request {
                binding_count: 9,
                ..good
            },
        ] {
            assert!(!request.canonical());
        }
        let mut tail = good;
        tail.bindings[7] = cap(8);
        assert!(!tail.canonical());
        assert!(Request::prepare(root, &[cap(2), cap(2)]).is_none());
        assert!(Request::prepare(root, &[root]).is_none());
        assert!(Request::prepare(root, &[]).is_none());
        assert!(!Request::abort(root, 0).canonical());
        assert!(Request::abort(root, u64::MAX).canonical());
        assert!(
            !Request {
                nonce: 1,
                operation: ABORT,
                ..good
            }
            .canonical()
        );
    }
    #[test]
    fn candidate_mapping_has_one_bounded_wire_contract_and_no_implicit_selector() {
        let root = cap(1);
        let binding = cap(2);
        let mapping = cap(3);
        let good = MappingRequest::map(root, 7, binding, 0x1000, 2);
        assert!(good.canonical());
        for bad in [
            MappingRequest { nonce: 0, ..good },
            MappingRequest { mapping, ..good },
            MappingRequest {
                page_count: 0,
                ..good
            },
            MappingRequest {
                page_caps_ptr: u64::MAX - 7,
                ..good
            },
            MappingRequest {
                reserved0: 1,
                ..good
            },
            MappingRequest {
                operation: 4,
                ..good
            },
        ] {
            assert!(!bad.canonical());
        }
        for operation in [UNMAP, RETIRE] {
            let terminal = MappingRequest::terminal(operation, root, 7, binding, mapping);
            assert!(terminal.canonical());
            assert!(
                !MappingRequest {
                    page_count: 1,
                    ..terminal
                }
                .canonical()
            );
            assert!(
                !MappingRequest {
                    mapping: binding,
                    ..terminal
                }
                .canonical()
            );
        }
        let reply = MappingReply {
            operation: MAP,
            nonce: 7,
            mapping,
            iova: 0x4000,
            mapping_generation: 9,
            page_count: 2,
            state: MAP,
            backend_incarnation: 1,
            command_sequence: 3,
            command_digest: [0x12; 32],
        };
        let bytes = reply.encode();
        assert_eq!(&bytes[..8], &[2, 0, 104, 0, 1, 0, 0, 0]);
        assert_eq!(&bytes[72..], &[0x12; 32]);
        assert_eq!(bytes.len(), 104);
        assert_eq!(MappingReply::decode(&bytes), Some(reply));
        for index in [0, 2, 8, 40, 48, 56, 64, 72] {
            let mut bad = bytes;
            if index == 72 {
                bad[72..].fill(0);
            } else {
                bad[index] = 0;
            }
            assert!(MappingReply::decode(&bad).is_none());
        }
    }
}

/// Token-free normal denied-window audit. Diagnostic probe owners/tokens are
/// never accepted here; these bytes alone confer no activation authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeniedAudit {
    pub phase: u32,
    pub nonce: u64,
    pub backend: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub guard_iova: u64,
    pub guard_resource: u32,
    pub target_pid: u32,
    pub target_incarnation: u64,
    pub mapping_generation: u64,
    pub last_used: u16,
    pub count: u16,
    pub queue_invalidated: bool,
    pub rejected_used: Option<u16>,
    pub guard_before: [u8; 32],
    pub guard_after: Option<[u8; 32]>,
    pub records: [crate::iommu_probe::FaultAuditRecordV1; 32],
}
impl Default for DeniedAudit {
    fn default() -> Self {
        Self {
            phase: 0,
            nonce: 0,
            backend: 0,
            endpoint: 0,
            endpoint_resource: 0,
            endpoint_generation: 0,
            guard_iova: 0,
            guard_resource: 0,
            target_pid: 0,
            target_incarnation: 0,
            mapping_generation: 0,
            last_used: 0,
            count: 0,
            queue_invalidated: false,
            rejected_used: None,
            guard_before: [0; 32],
            guard_after: None,
            records: [crate::iommu_probe::FaultAuditRecordV1::default(); 32],
        }
    }
}
impl DeniedAudit {
    pub const WIRE_BYTES: usize = 2464;
    pub fn valid(&self) -> bool {
        if !(1..=5).contains(&self.phase)
            || self.nonce == 0
            || self.backend == 0
            || self.endpoint_resource >> 28 != u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            || self.endpoint_generation == 0
            || self.guard_iova == 0
            || self.guard_iova % 4096 != 0
            || self.guard_resource == 0
            || self.guard_resource >> 28 != 0
            || !crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            || self.target_incarnation == 0
            || self.mapping_generation == 0
            || self.count > 32
            || (self.phase != 5
                && (self.last_used != self.count
                    || self.queue_invalidated
                    || self.rejected_used.is_some()))
            || self.guard_before == [0; 32]
        {
            return false;
        }
        if self.phase == 4 && (self.count == 0 || self.guard_after != Some(self.guard_before)) {
            return false;
        }
        for (i, r) in self.records.iter().enumerate() {
            if i < usize::from(self.count) {
                if r.backend != self.backend
                    || usize::from(r.ordinal) != i + 1
                    || r.head >= 32
                    || r.reserved != 0
                    || r.digest == [0; 32]
                {
                    return false;
                }
            } else if *r != crate::iommu_probe::FaultAuditRecordV1::default() {
                return false;
            }
        }
        true
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&2u32.to_le_bytes());
        for (n, v) in [
            (8, self.phase),
            (12, u32::from(self.count)),
            (32, self.endpoint),
            (36, self.endpoint_resource),
            (56, self.guard_resource),
            (60, self.target_pid),
            (
                152,
                u32::from(self.guard_after.is_some())
                    | u32::from(self.queue_invalidated) << 1
                    | u32::from(self.rejected_used.is_some()) << 2,
            ),
            (156, u32::from(self.rejected_used.unwrap_or(0))),
        ] {
            b[n..n + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (n, v) in [
            (16, self.nonce),
            (24, self.backend),
            (40, self.endpoint_generation),
            (48, self.guard_iova),
            (64, self.target_incarnation),
            (72, self.mapping_generation),
        ] {
            b[n..n + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[80..82].copy_from_slice(&0u16.to_le_bytes());
        b[82..84].copy_from_slice(&self.last_used.to_le_bytes());
        b[84..86].copy_from_slice(&32u16.to_le_bytes());
        b[88..120].copy_from_slice(&self.guard_before);
        b[120..152].copy_from_slice(&self.guard_after.unwrap_or([0; 32]));
        for (i, r) in self.records.iter().enumerate() {
            let n = 160 + i * 72;
            b[n..n + 8].copy_from_slice(&r.backend.to_le_bytes());
            b[n + 8..n + 10].copy_from_slice(&r.ordinal.to_le_bytes());
            b[n + 10..n + 12].copy_from_slice(&r.head.to_le_bytes());
            b[n + 12..n + 16].copy_from_slice(&r.reserved.to_le_bytes());
            b[n + 16..n + 40].copy_from_slice(&r.raw);
            b[n + 40..n + 72].copy_from_slice(&r.digest);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES {
            return None;
        }
        let u16at = |n| u16::from_le_bytes(b[n..n + 2].try_into().unwrap());
        let u32at = |n| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        let u64at = |n| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
        if u16at(0) != VERSION
            || usize::from(u16at(2)) != Self::WIRE_BYTES
            || u32at(4) != 2
            || u32at(12) > 32
            || u16at(80) != 0
            || u16at(84) != 32
            || u16at(86) != 0
            || u32at(152) & !7 != 0
            || u32at(156) > u32::from(u16::MAX)
            || (u32at(152) & 4 == 0 && u32at(156) != 0)
            || (u32at(152) & 1 == 0 && b[120..152].iter().any(|v| *v != 0))
        {
            return None;
        }
        let mut out = Self {
            phase: u32at(8),
            count: u32at(12) as u16,
            nonce: u64at(16),
            backend: u64at(24),
            endpoint: u32at(32),
            endpoint_resource: u32at(36),
            endpoint_generation: u64at(40),
            guard_iova: u64at(48),
            guard_resource: u32at(56),
            target_pid: u32at(60),
            target_incarnation: u64at(64),
            mapping_generation: u64at(72),
            last_used: u16at(82),
            guard_before: b[88..120].try_into().ok()?,
            queue_invalidated: u32at(152) & 2 != 0,
            rejected_used: (u32at(152) & 4 != 0).then_some(u32at(156) as u16),
            guard_after: (u32at(152) & 1 != 0).then(|| b[120..152].try_into().unwrap()),
            ..Self::default()
        };
        for (i, r) in out.records.iter_mut().enumerate() {
            let n = 160 + i * 72;
            *r = crate::iommu_probe::FaultAuditRecordV1 {
                backend: u64at(n),
                ordinal: u16at(n + 8),
                head: u16at(n + 10),
                reserved: u32at(n + 12),
                raw: b[n + 16..n + 40].try_into().ok()?,
                digest: b[n + 40..n + 72].try_into().ok()?,
            };
        }
        out.valid().then_some(out)
    }
}

/// Immutable candidate evidence only. No epoch or activation authority is encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub rejection_count: u32,
    pub rejection_mask: u32,
    pub rejection_audit_digest: [u8; 32],
    pub nonce: u64,
    pub backend: u64,
    pub owner_pid: u32,
    pub root_resource: u32,
    pub root_incarnation: u64,
    pub binding_count: u32,
    pub endpoint_count: u32,
    pub mapping_count: u32,
    pub retired_mappings: u32,
    pub device_count: u32,
    pub retired_devices: u32,
    pub inventory_digest: [u8; 32],
    pub expected_binding_digest: [u8; 32],
    pub command_acknowledged_route_model_digest: [u8; 32],
    pub map_terminal_digest: [u8; 32],
    pub device_terminal_digest: [u8; 32],
    pub positive_ram_before_digest: [u8; 32],
    pub positive_ram_after_digest: [u8; 32],
    pub denied_audits_digest: [u8; 32],
    pub positive_count: u32,
    pub denied_count: u32,
    pub first_command: u64,
    pub last_command: u64,
    pub next_command: u64,
}
impl Evidence {
    pub const WIRE_BYTES: usize = 416;
    pub fn valid(&self) -> bool {
        self.rejection_count == 6
            && self.rejection_mask == REJECTION_KINDS
            && self.rejection_audit_digest != [0; 32]
            && self.nonce != 0
            && self.backend != 0
            && crate::proc::exact_pid_identity_is_valid_v1(self.owner_pid)
            && self.root_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.root_incarnation != 0
            && (1..=MAX_BINDINGS as u32).contains(&self.binding_count)
            && self.endpoint_count >= self.binding_count
            && self.endpoint_count <= 128
            && (1..=MAX_MAPPING_ATTEMPTS as u32).contains(&self.mapping_count)
            && self.retired_mappings == self.mapping_count
            && self.device_count > 0
            && self.device_count == self.binding_count
            && self.retired_devices == self.device_count
            && self.positive_count > 0
            && self.denied_count > 0
            && self.positive_count.checked_add(self.denied_count) == Some(self.device_count)
            && self.first_command > 0
            && self.last_command >= self.first_command
            && self.next_command > self.last_command
            && [
                self.inventory_digest,
                self.expected_binding_digest,
                self.command_acknowledged_route_model_digest,
                self.map_terminal_digest,
                self.device_terminal_digest,
                self.positive_ram_before_digest,
                self.positive_ram_after_digest,
                self.denied_audits_digest,
            ]
            .iter()
            .all(|d| *d != [0; 32])
            && self.positive_ram_before_digest != self.positive_ram_after_digest
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&4u32.to_le_bytes());
        for (n, v) in [
            (8, self.nonce),
            (16, self.backend),
            (32, self.root_incarnation),
            (336, self.first_command),
            (344, self.last_command),
            (352, self.next_command),
        ] {
            b[n..n + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (n, v) in [
            (24, self.owner_pid),
            (28, self.root_resource),
            (40, self.binding_count),
            (44, self.endpoint_count),
            (48, self.mapping_count),
            (52, self.retired_mappings),
            (56, self.device_count),
            (60, self.retired_devices),
            (320, self.positive_count),
            (324, self.denied_count),
            (328, self.rejection_count),
            (332, self.rejection_mask),
        ] {
            b[n..n + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, d) in [
            self.inventory_digest,
            self.expected_binding_digest,
            self.command_acknowledged_route_model_digest,
            self.map_terminal_digest,
            self.device_terminal_digest,
            self.positive_ram_before_digest,
            self.positive_ram_after_digest,
            self.denied_audits_digest,
        ]
        .iter()
        .enumerate()
        {
            b[64 + i * 32..96 + i * 32].copy_from_slice(d);
        }
        b[360..392].copy_from_slice(&self.rejection_audit_digest);
        // 392..416 remain zero: no epoch or caller-selected proof flags.
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES {
            return None;
        }
        let u32at = |n| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        let u64at = |n| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
        if b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
            || u32at(4) != 4
            || b[392..416].iter().any(|v| *v != 0)
        {
            return None;
        }
        let d = |n| b[n..n + 32].try_into().unwrap();
        let out = Self {
            nonce: u64at(8),
            backend: u64at(16),
            owner_pid: u32at(24),
            root_resource: u32at(28),
            root_incarnation: u64at(32),
            binding_count: u32at(40),
            endpoint_count: u32at(44),
            mapping_count: u32at(48),
            retired_mappings: u32at(52),
            device_count: u32at(56),
            retired_devices: u32at(60),
            inventory_digest: d(64),
            expected_binding_digest: d(96),
            command_acknowledged_route_model_digest: d(128),
            map_terminal_digest: d(160),
            device_terminal_digest: d(192),
            positive_ram_before_digest: d(224),
            positive_ram_after_digest: d(256),
            denied_audits_digest: d(288),
            positive_count: u32at(320),
            denied_count: u32at(324),
            first_command: u64at(336),
            last_command: u64at(344),
            next_command: u64at(352),
            rejection_count: u32at(328),
            rejection_mask: u32at(332),
            rejection_audit_digest: d(360),
        };
        out.valid().then_some(out)
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;
    fn good() -> Evidence {
        Evidence {
            rejection_count: 6,
            rejection_mask: 63,
            rejection_audit_digest: [9; 32],
            nonce: 17,
            backend: 7,
            owner_pid: 1,
            root_resource: 0xf0000001,
            root_incarnation: 9,
            binding_count: 2,
            endpoint_count: 3,
            mapping_count: 2,
            retired_mappings: 2,
            device_count: 2,
            retired_devices: 2,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
            command_acknowledged_route_model_digest: [3; 32],
            map_terminal_digest: [4; 32],
            device_terminal_digest: [5; 32],
            positive_ram_before_digest: [6; 32],
            positive_ram_after_digest: [7; 32],
            denied_audits_digest: [8; 32],
            positive_count: 1,
            denied_count: 1,
            first_command: 2,
            last_command: 10,
            next_command: 11,
        }
    }
    #[test]
    fn candidate_evidence_wire_has_no_authority_flags_and_requires_all_terminals() {
        let e = good();
        assert!(e.valid());
        let bytes = e.encode();
        assert_eq!(Evidence::decode(&bytes), Some(e));
        for index in [
            0, 2, 4, 8, 16, 24, 28, 32, 40, 44, 48, 52, 56, 60, 320, 324, 328, 332, 336, 344, 352,
        ] {
            let mut changed = bytes;
            changed[index..index + 4].fill(0);
            assert!(Evidence::decode(&changed).is_none(), "field {index}");
        }
        for index in 392..416 {
            let mut changed = bytes;
            changed[index] = 1;
            assert!(Evidence::decode(&changed).is_none());
        }
        for index in (64..320).step_by(32) {
            let mut changed = bytes;
            changed[index..index + 32].fill(0);
            assert!(Evidence::decode(&changed).is_none());
        }
        let mut same = e;
        same.positive_ram_after_digest = same.positive_ram_before_digest;
        assert!(!same.valid());
        let mut wrong = e;
        wrong.retired_devices = 1;
        assert!(!wrong.valid());
        wrong = e;
        wrong.retired_mappings = 1;
        assert!(!wrong.valid());
        let request = Request {
            operation: OBSERVE_EVIDENCE,
            ..Request::abort(
                CapToken {
                    res_id: 0xf0000001,
                    rights: crate::iommu_control::RIGHTS,
                    mac: 1,
                },
                17,
            )
        };
        assert!(request.canonical());
        assert!(
            !Request {
                binding_count: 1,
                ..request
            }
            .canonical()
        );
    }
}

pub const OBSERVE_REJECTIONS: u32 = 4;
pub const COMMIT: u32 = 5;
pub const OBSERVE_NORMAL_DMA: u32 = 6;
/// Retire the exact committed epoch after every ordinary DMA/device/holder has
/// reached its known terminal. This is separate from aborting a candidate.
pub const RETIRE_COMMITTED: u32 = 7;

/// Exact epoch tombstone. Receipt bytes describe a completed retirement and
/// cannot enable mappings, bus mastering or another activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetirementReceipt {
    pub nonce: u64,
    pub backend: u64,
    pub domain_epoch: u64,
    pub owner_pid: u32,
    pub root_resource: u32,
    pub normal_count: u32,
    pub commit_journal_digest: [u8; 32],
    pub normal_audit_digest: [u8; 32],
    pub hardware_fence_digest: [u8; 32],
}
impl RetirementReceipt {
    pub const WIRE_BYTES: usize = 144;
    pub fn valid(&self) -> bool {
        self.nonce != 0
            && self.domain_epoch == self.nonce
            && self.backend != 0
            && crate::proc::exact_pid_identity_is_valid_v1(self.owner_pid)
            && self.root_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.root_resource & 0x0fff_ffff != 0
            && self.normal_count as usize <= NORMAL_DMA_CAPACITY
            && [
                self.commit_journal_digest,
                self.normal_audit_digest,
                self.hardware_fence_digest,
            ]
            .iter()
            .all(|d| *d != [0; 32])
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&RETIRE_COMMITTED.to_le_bytes());
        for (i, n) in [(8, self.nonce), (16, self.backend), (24, self.domain_epoch)] {
            b[i..i + 8].copy_from_slice(&n.to_le_bytes());
        }
        for (i, n) in [
            (32, self.owner_pid),
            (36, self.root_resource),
            (40, self.normal_count),
        ] {
            b[i..i + 4].copy_from_slice(&n.to_le_bytes());
        }
        b[48..80].copy_from_slice(&self.commit_journal_digest);
        b[80..112].copy_from_slice(&self.normal_audit_digest);
        b[112..144].copy_from_slice(&self.hardware_fence_digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES
            || b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
            || b[4..8] != RETIRE_COMMITTED.to_le_bytes()
            || b[44..48] != [0; 4]
        {
            return None;
        }
        let n = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let u = |i| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let r = Self {
            nonce: n(8),
            backend: n(16),
            domain_epoch: n(24),
            owner_pid: u(32),
            root_resource: u(36),
            normal_count: u(40),
            commit_journal_digest: b[48..80].try_into().ok()?,
            normal_audit_digest: b[80..112].try_into().ok()?,
            hardware_fence_digest: b[112..144].try_into().ok()?,
        };
        r.valid().then_some(r)
    }
}
pub const REJECTION_KINDS: u32 = 0x3f;
pub const REJECTION_CAPACITY: usize = 7;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RejectedMapping {
    pub kind: u32,
    pub status: i32,
    pub operation: u32,
    pub ordinal: u32,
    pub request_digest: [u8; 32],
    pub unchanged_state_digest: [u8; 32],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RejectionAudit {
    pub nonce: u64,
    pub backend: u64,
    pub count: u32,
    pub mask: u32,
    pub records: [RejectedMapping; REJECTION_CAPACITY],
}
impl RejectionAudit {
    pub const WIRE_BYTES: usize = 592;
    pub fn valid(&self) -> bool {
        if self.nonce == 0
            || self.backend == 0
            || self.count > REJECTION_CAPACITY as u32
            || self.mask & !REJECTION_KINDS != 0
        {
            return false;
        }
        let mut mask = 0;
        for (i, r) in self.records.iter().enumerate() {
            if i < self.count as usize {
                if r.kind > 6
                    || (r.kind > 0
                        && !matches!(r.status,n if n== -crate::errno::EPERM as i32 || n== -crate::errno::EINVAL as i32))
                    || !matches!(r.operation, MAP | UNMAP | RETIRE)
                    || r.ordinal != i as u32 + 1
                    || r.request_digest == [0; 32]
                    || (r.kind > 0 && r.unchanged_state_digest == [0; 32])
                {
                    return false;
                }
                if r.kind > 0 {
                    mask |= 1 << (r.kind - 1);
                }
            } else if *r != RejectedMapping::default() {
                return false;
            }
        }
        self.mask == mask
    }
    pub fn complete(&self) -> bool {
        self.valid()
            && self.count == 6
            && self.mask == REJECTION_KINDS
            && self.records[..6].iter().all(|r| {
                r.kind > 0
                    && r.status
                        == if r.kind == 6 {
                            (-crate::errno::EINVAL) as i32
                        } else {
                            (-crate::errno::EPERM) as i32
                        }
            })
            && self.records[..6]
                .iter()
                .enumerate()
                .all(|(i, r)| self.records[..i].iter().all(|old| old.kind != r.kind))
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&4u32.to_le_bytes());
        b[8..12].copy_from_slice(&self.count.to_le_bytes());
        b[12..16].copy_from_slice(&self.mask.to_le_bytes());
        b[16..24].copy_from_slice(&self.nonce.to_le_bytes());
        b[24..32].copy_from_slice(&self.backend.to_le_bytes());
        for (i, r) in self.records.iter().enumerate() {
            let n = 32 + i * 80;
            for (offset, value) in [
                (0, r.kind),
                (4, r.status as u32),
                (8, r.operation),
                (12, r.ordinal),
            ] {
                b[n + offset..n + offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            b[n + 16..n + 48].copy_from_slice(&r.request_digest);
            b[n + 48..n + 80].copy_from_slice(&r.unchanged_state_digest);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES
            || b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
        {
            return None;
        }
        let u = |n| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        if u(4) != 4 {
            return None;
        }
        let mut out = Self {
            nonce: u64::from_le_bytes(b[16..24].try_into().ok()?),
            backend: u64::from_le_bytes(b[24..32].try_into().ok()?),
            count: u(8),
            mask: u(12),
            ..Self::default()
        };
        for (i, r) in out.records.iter_mut().enumerate() {
            let n = 32 + i * 80;
            *r = RejectedMapping {
                kind: u(n),
                status: u(n + 4) as i32,
                operation: u(n + 8),
                ordinal: u(n + 12),
                request_digest: b[n + 16..n + 48].try_into().ok()?,
                unchanged_state_digest: b[n + 48..n + 80].try_into().ok()?,
            };
        }
        out.valid().then_some(out)
    }
}

/// Data returned after complete current candidate verification. Decoding this
/// receipt never constructs Kernel authority; the private committed owner does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitReceipt {
    pub nonce: u64,
    pub backend: u64,
    pub domain_epoch: u64,
    pub evidence_digest: [u8; 32],
    pub final_journal_digest: [u8; 32],
}
impl CommitReceipt {
    pub const WIRE_BYTES: usize = 96;
    pub fn valid(&self) -> bool {
        self.nonce != 0
            && self.backend != 0
            && self.domain_epoch == self.nonce
            && self.evidence_digest != [0; 32]
            && self.final_journal_digest != [0; 32]
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&COMMIT.to_le_bytes());
        for (n, v) in [(8, self.nonce), (16, self.backend), (24, self.domain_epoch)] {
            b[n..n + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[32..64].copy_from_slice(&self.evidence_digest);
        b[64..96].copy_from_slice(&self.final_journal_digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES
            || b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
            || b[4..8] != COMMIT.to_le_bytes()
        {
            return None;
        }
        let n = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let r = Self {
            nonce: n(8),
            backend: n(16),
            domain_epoch: n(24),
            evidence_digest: b[32..64].try_into().ok()?,
            final_journal_digest: b[64..96].try_into().ok()?,
        };
        r.valid().then_some(r)
    }
}
#[cfg(test)]
mod commit_receipt_tests {
    use super::*;
    #[test]
    fn one_canonical_epoch_receipt_rejects_partial_scope_and_old_wire() {
        let r = CommitReceipt {
            nonce: 17,
            backend: 7,
            domain_epoch: 17,
            evidence_digest: [1; 32],
            final_journal_digest: [2; 32],
        };
        let raw = r.encode();
        assert_eq!(CommitReceipt::decode(&raw), Some(r));
        for offset in [0, 2, 4, 8, 16, 24, 32, 64] {
            let mut bad = raw;
            let length = if offset >= 32 { 32 } else { 8 };
            bad[offset..offset + length].fill(0);
            assert!(CommitReceipt::decode(&bad).is_none());
        }
        let mut bad = raw;
        bad[24..32].copy_from_slice(&18u64.to_le_bytes());
        assert!(CommitReceipt::decode(&bad).is_none());
        assert!(CommitReceipt::decode(&raw[..95]).is_none());
    }
}

/// Bounded diagnostic facts from the ordinary DMA mechanism, not new authority.
pub const NORMAL_DMA_CAPACITY: usize = 16;
pub const NORMAL_MAP_ACK: u32 = 1;
pub const NORMAL_CAP_PUBLISHED: u32 = 2;
pub const NORMAL_UNMAP_ACK: u32 = 4;
pub const NORMAL_CAP_RETIRED: u32 = 8;
pub const NORMAL_COMPLETE: u32 = 15;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NormalDmaRecord {
    pub binding_resource: u32,
    pub owner_pid: u32,
    pub domain: u32,
    pub page_count: u32,
    pub binding_incarnation: u64,
    pub domain_generation: u64,
    pub mapping_generation: u64,
    pub iova: u64,
    pub pfn: u64,
    pub map_sequence: u64,
    pub unmap_sequence: u64,
    pub dma_resource: u32,
    pub facts: u32,
    pub map_digest: [u8; 32],
    pub unmap_digest: [u8; 32],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NormalDmaAudit {
    pub nonce: u64,
    pub backend: u64,
    pub domain_epoch: u64,
    pub count: u32,
    pub invalid: bool,
    pub owner_pid: u32,
    pub root_resource: u32,
    pub records: [NormalDmaRecord; NORMAL_DMA_CAPACITY],
}
impl NormalDmaAudit {
    pub const WIRE_BYTES: usize = 2352;
    pub fn valid(&self) -> bool {
        if self.nonce == 0
            || self.backend == 0
            || self.domain_epoch != self.nonce
            || self.count > NORMAL_DMA_CAPACITY as u32
            || !crate::proc::exact_pid_identity_is_valid_v1(self.owner_pid)
            || self.root_resource >> 28 != u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
        {
            return false;
        }
        for (i, r) in self.records.iter().enumerate() {
            if i >= self.count as usize {
                if *r != NormalDmaRecord::default() {
                    return false;
                }
                continue;
            }
            if r.binding_resource >> 28 != u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
                || !crate::proc::exact_pid_identity_is_valid_v1(r.owner_pid)
                || r.domain == 0
                || r.page_count == 0
                || r.page_count as usize > crate::iommu_control::MAX_DMA_REGISTRATION_PAGES_V2
                || r.pfn
                    .checked_add(u64::from(r.page_count))
                    .is_none_or(|end| end > crate::iommu::DMA_PFN_EXCLUSIVE_END_V1)
                || r.pfn.checked_mul(4096) != Some(r.iova)
                || r.binding_incarnation == 0
                || r.domain_generation == 0
                || r.mapping_generation == 0
                || r.iova == 0
                || r.iova % 4096 != 0
                || r.pfn == 0
                || r.map_sequence == 0
                || r.map_digest == [0; 32]
                || r.facts & !NORMAL_COMPLETE != 0
            {
                return false;
            }
            if (r.unmap_sequence == 0) != (r.unmap_digest == [0; 32])
                || (r.unmap_sequence != 0 && r.unmap_sequence <= r.map_sequence)
            {
                return false;
            }
            if r.facts & (NORMAL_CAP_PUBLISHED | NORMAL_CAP_RETIRED) == 0 && r.dma_resource != 0 {
                return false;
            }
            if r.facts & NORMAL_CAP_PUBLISHED != 0 && r.facts & NORMAL_MAP_ACK == 0 {
                return false;
            }
            if r.facts & NORMAL_UNMAP_ACK != 0
                && (r.facts & NORMAL_MAP_ACK == 0
                    || r.unmap_sequence <= r.map_sequence
                    || r.unmap_digest == [0; 32])
            {
                return false;
            }
            if r.facts & (NORMAL_CAP_PUBLISHED | NORMAL_CAP_RETIRED) != 0
                && r.dma_resource >> 28 != u32::from(crate::capability::DMA_REGION_RESOURCE_TYPE_V1)
            {
                return false;
            }
            if r.facts & NORMAL_CAP_RETIRED != 0 && r.facts & NORMAL_UNMAP_ACK == 0 {
                return false;
            }
            if self.records[..i].iter().any(|old| {
                old.owner_pid == r.owner_pid && old.mapping_generation == r.mapping_generation
            }) {
                return false;
            }
        }
        true
    }
    pub fn complete(&self) -> bool {
        self.valid()
            && !self.invalid
            && self.count > 0
            && self.records[..self.count as usize]
                .iter()
                .all(|r| r.facts == NORMAL_COMPLETE)
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&OBSERVE_NORMAL_DMA.to_le_bytes());
        for (o, v) in [(8, self.nonce), (16, self.backend), (24, self.domain_epoch)] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (32, self.count),
            (36, u32::from(self.invalid)),
            (40, self.owner_pid),
            (44, self.root_resource),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, r) in self.records.iter().enumerate() {
            let n = 48 + i * 144;
            for (o, v) in [
                (0, r.binding_resource),
                (4, r.owner_pid),
                (8, r.domain),
                (12, r.page_count),
                (72, r.dma_resource),
                (76, r.facts),
            ] {
                b[n + o..n + o + 4].copy_from_slice(&v.to_le_bytes());
            }
            for (o, v) in [
                (16, r.binding_incarnation),
                (24, r.domain_generation),
                (32, r.mapping_generation),
                (40, r.iova),
                (48, r.pfn),
                (56, r.map_sequence),
                (64, r.unmap_sequence),
            ] {
                b[n + o..n + o + 8].copy_from_slice(&v.to_le_bytes());
            }
            b[n + 80..n + 112].copy_from_slice(&r.map_digest);
            b[n + 112..n + 144].copy_from_slice(&r.unmap_digest);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES
            || b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
            || b[4..8] != OBSERVE_NORMAL_DMA.to_le_bytes()
        {
            return None;
        }
        let u = |n| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        let q = |n| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
        if u(36) > 1 {
            return None;
        }
        let mut a = Self {
            nonce: q(8),
            backend: q(16),
            domain_epoch: q(24),
            count: u(32),
            invalid: u(36) != 0,
            owner_pid: u(40),
            root_resource: u(44),
            ..Self::default()
        };
        for (i, r) in a.records.iter_mut().enumerate() {
            let n = 48 + i * 144;
            *r = NormalDmaRecord {
                binding_resource: u(n),
                owner_pid: u(n + 4),
                domain: u(n + 8),
                page_count: u(n + 12),
                binding_incarnation: q(n + 16),
                domain_generation: q(n + 24),
                mapping_generation: q(n + 32),
                iova: q(n + 40),
                pfn: q(n + 48),
                map_sequence: q(n + 56),
                unmap_sequence: q(n + 64),
                dma_resource: u(n + 72),
                facts: u(n + 76),
                map_digest: b[n + 80..n + 112].try_into().ok()?,
                unmap_digest: b[n + 112..n + 144].try_into().ok()?,
            };
        }
        a.valid().then_some(a)
    }
}

#[cfg(test)]
mod normal_dma_tests {
    use super::*;
    #[test]
    fn normal_audit_codec_rejects_malformed_scope_ranges_and_impossible_suffixes() {
        let mut a = NormalDmaAudit {
            nonce: 1,
            backend: 2,
            domain_epoch: 1,
            owner_pid: 1,
            root_resource: 0xf0000001,
            count: 1,
            ..Default::default()
        };
        a.records[0] = NormalDmaRecord {
            binding_resource: 0xf0000002,
            owner_pid: 1,
            domain: 1,
            page_count: 4,
            binding_incarnation: 3,
            domain_generation: 4,
            mapping_generation: 5,
            iova: 0x100000,
            pfn: 0x100,
            map_sequence: 6,
            unmap_sequence: 7,
            dma_resource: 0x40000001,
            facts: NORMAL_COMPLETE,
            map_digest: [1; 32],
            unmap_digest: [2; 32],
        };
        assert!(a.complete());
        assert_eq!(NormalDmaAudit::decode(&a.encode()), Some(a));
        for mode in 0..16 {
            let mut bad = a;
            match mode {
                0 => bad.records[0].domain = 0,
                1 => bad.records[0].page_count = 0,
                2 => bad.records[0].page_count = u32::MAX,
                3 => bad.records[0].pfn = crate::iommu::DMA_PFN_EXCLUSIVE_END_V1,
                4 => bad.records[0].pfn = u64::MAX,
                5 => bad.records[0].iova += 4096,
                6 => bad.records[0].unmap_sequence = 6,
                7 => bad.records[0].unmap_digest = [0; 32],
                8 => bad.records[0].facts = NORMAL_CAP_RETIRED,
                9 => bad.domain_epoch = 2,
                10 => bad.records[0].dma_resource = 0xf0000001,
                11 => bad.records[0].map_digest = [0; 32],
                12 => bad.records[0].facts = 16,
                13 => {
                    bad.count = 2;
                    bad.records[1] = bad.records[0];
                }
                14 => bad.records[1] = bad.records[0],
                _ => bad.root_resource = 1,
            }
            assert!(
                NormalDmaAudit::decode(&bad.encode()).is_none(),
                "mode {mode}"
            );
        }
        a.invalid = true;
        assert!(NormalDmaAudit::decode(&a.encode()).is_some());
        assert!(!a.complete());
        a.records[0].facts = NORMAL_MAP_ACK;
        a.records[0].dma_resource = 0;
        assert!(a.valid());
        assert!(!a.complete());
        assert!(NormalDmaAudit::decode(&a.encode()[..2351]).is_none());
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;

    #[test]
    fn committed_retirement_wire_is_disjoint_and_binds_epoch_and_current_digests() {
        let r = RetirementReceipt {
            nonce: 17,
            backend: 9,
            domain_epoch: 17,
            owner_pid: 1,
            root_resource: 0xf000_0001,
            normal_count: 2,
            commit_journal_digest: [1; 32],
            normal_audit_digest: [2; 32],
            hardware_fence_digest: [3; 32],
        };
        assert_eq!(RetirementReceipt::decode(&r.encode()), Some(r));
        for mode in 0..10 {
            let mut b = r.encode();
            match mode {
                0 => b[4..8].copy_from_slice(&ABORT.to_le_bytes()),
                1 => b[24] = 18,
                2 => b[16..24].fill(0),
                3 => b[32..36].fill(0),
                4 => b[36] = 0,
                5 => b[40..44].copy_from_slice(&17u32.to_le_bytes()),
                6 => b[44] = 1,
                7 => b[48..80].fill(0),
                8 => b[80..112].fill(0),
                _ => b[112..144].fill(0),
            }
            assert!(RetirementReceipt::decode(&b).is_none(), "mode {mode}");
        }
        let req = Request {
            operation: RETIRE_COMMITTED,
            ..Request::abort(
                CapToken {
                    res_id: r.root_resource,
                    rights: crate::iommu_control::RIGHTS,
                    mac: 1,
                },
                r.nonce,
            )
        };
        assert!(req.canonical());
        assert!(RetirementReceipt::decode(&r.encode()[..143]).is_none());
    }
}
