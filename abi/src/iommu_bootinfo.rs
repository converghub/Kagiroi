//! Target-specific binding projection data. Kernel holder publication and
//! actual DMA authorization remain separate; this record issues no authority.
use crate::capability::CapToken;

pub const VERSION: u16 = 2;
pub const MAX_BINDINGS: usize = 16;
pub const PURPOSE_INPUT: u32 = 1;
pub const PURPOSE_DISPLAY: u32 = 2;
/// A block device bound for StorageOS. Like the other purposes, it names
/// the receiving role only and issues no holder or DMA authority.
pub const PURPOSE_STORAGE: u32 = 3;
/// Modern virtio-net queues belonging to NetworkOS.
pub const PURPOSE_NETWORK: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BindingGrantsHeaderV2 {
    pub version: u16,
    pub header_size: u16,
    pub entry_size: u16,
    pub flags: u16,
    pub entry_count: u32,
    pub grantor_pid: u32,
    pub target_pid: u32,
    pub target_namespace: u32,
}

impl BindingGrantsHeaderV2 {
    pub fn new(
        grantor_pid: u32,
        target_pid: u32,
        target_namespace: u32,
        count: usize,
    ) -> Option<Self> {
        let value = Self {
            version: VERSION,
            header_size: core::mem::size_of::<Self>() as u16,
            entry_size: core::mem::size_of::<BindingGrantEntryV2>() as u16,
            flags: 0,
            entry_count: u32::try_from(count).ok()?,
            grantor_pid,
            target_pid,
            target_namespace,
        };
        value.canonical().then_some(value)
    }
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.header_size as usize == core::mem::size_of::<Self>()
            && self.entry_size as usize == core::mem::size_of::<BindingGrantEntryV2>()
            && self.flags == 0
            && self.entry_count != 0
            && self.entry_count as usize <= MAX_BINDINGS
            && crate::proc::exact_pid_identity_is_valid_v1(self.grantor_pid)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.grantor_pid != self.target_pid
            && self.target_namespace != crate::namespace::NAMESPACE_UNBOUND
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BindingGrantEntryV2 {
    pub binding: CapToken,
    pub endpoint: u32,
    pub hardware_domain: u32,
    pub binding_generation: u64,
    pub purpose: u32,
    pub reserved0: u32,
}
impl BindingGrantEntryV2 {
    pub fn canonical(&self) -> bool {
        crate::iommu_control::dma_binding_selector_v2_canonical(self.binding)
            && self.hardware_domain != 0
            && self.binding_generation != 0
            && matches!(
                self.purpose,
                PURPOSE_INPUT | PURPOSE_DISPLAY | PURPOSE_STORAGE | PURPOSE_NETWORK
            )
            && self.reserved0 == 0
    }
}

const _: () = assert!(core::mem::size_of::<BindingGrantsHeaderV2>() == 24);
const _: () = assert!(core::mem::size_of::<BindingGrantEntryV2>() == 40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingRecordErrorV2 {
    Header,
    Length,
    Entry,
    Duplicate,
}

pub struct BindingGrantsViewV2<'a> {
    pub header: BindingGrantsHeaderV2,
    entries: &'a [u8],
}
impl<'a> BindingGrantsViewV2<'a> {
    pub fn parse(payload: &'a [u8]) -> Result<Self, BindingRecordErrorV2> {
        let size = core::mem::size_of::<BindingGrantsHeaderV2>();
        if payload.len() < size {
            return Err(BindingRecordErrorV2::Header);
        }
        // Length precedes every unaligned read; no Rust reference is formed.
        let header =
            unsafe { core::ptr::read_unaligned(payload.as_ptr().cast::<BindingGrantsHeaderV2>()) };
        if !header.canonical() {
            return Err(BindingRecordErrorV2::Header);
        }
        let entry_size = core::mem::size_of::<BindingGrantEntryV2>();
        if payload.len() != size + header.entry_count as usize * entry_size {
            return Err(BindingRecordErrorV2::Length);
        }
        let view = Self {
            header,
            entries: &payload[size..],
        };
        for (index, entry) in view.iter().enumerate() {
            if !entry.canonical() {
                return Err(BindingRecordErrorV2::Entry);
            }
            if view.iter().take(index).any(|earlier| {
                earlier.binding.res_id == entry.binding.res_id || earlier.endpoint == entry.endpoint
            }) {
                return Err(BindingRecordErrorV2::Duplicate);
            }
        }
        Ok(view)
    }
    pub fn iter(&self) -> impl Iterator<Item = BindingGrantEntryV2> + '_ {
        self.entries
            .chunks_exact(core::mem::size_of::<BindingGrantEntryV2>())
            .map(|entry| unsafe {
                core::ptr::read_unaligned(entry.as_ptr().cast::<BindingGrantEntryV2>())
            })
    }

    /// Descriptive selection only; numeric endpoint/domain metadata never
    /// authenticates the Kernel holder or selects authority by itself.
    pub fn for_endpoint(&self, endpoint: u32, purpose: u32) -> Option<BindingGrantEntryV2> {
        self.iter()
            .find(|entry| entry.endpoint == endpoint && entry.purpose == purpose)
    }
}

/// Target-specific modern PCI input data. CapToken bytes and window selectors
/// do not authenticate holders or prove an actual CPU projection.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputTransportsHeaderV2 {
    pub version: u16,
    pub header_size: u16,
    pub entry_size: u16,
    pub flags: u16,
    pub entry_count: u32,
    pub grantor_pid: u32,
    pub target_pid: u32,
    pub target_namespace: u32,
}
impl InputTransportsHeaderV2 {
    pub fn new(grantor_pid: u32, target_pid: u32, namespace: u32, count: usize) -> Option<Self> {
        let h = BindingGrantsHeaderV2::new(grantor_pid, target_pid, namespace, count)?;
        Some(Self {
            version: h.version,
            header_size: core::mem::size_of::<Self>() as u16,
            entry_size: core::mem::size_of::<InputTransportEntryV2>() as u16,
            flags: 0,
            entry_count: h.entry_count,
            grantor_pid,
            target_pid,
            target_namespace: namespace,
        })
    }
    pub fn canonical(&self) -> bool {
        self.header_size as usize == core::mem::size_of::<Self>()
            && self.entry_size as usize == core::mem::size_of::<InputTransportEntryV2>()
            && BindingGrantsHeaderV2 {
                version: self.version,
                header_size: 24,
                entry_size: 40,
                flags: self.flags,
                entry_count: self.entry_count,
                grantor_pid: self.grantor_pid,
                target_pid: self.target_pid,
                target_namespace: self.target_namespace,
            }
            .canonical()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputTransportEntryV2 {
    pub binding: CapToken,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_incarnation: u64,
    pub virtual_start: u64,
    pub byte_len: u32,
    pub common_offset: u32,
    pub common_len: u32,
    pub notify_offset: u32,
    pub notify_len: u32,
    pub notify_multiplier: u32,
    pub isr_offset: u32,
    pub isr_len: u32,
    pub device_offset: u32,
    pub device_len: u32,
}
impl InputTransportEntryV2 {
    pub fn canonical(&self) -> bool {
        if !crate::iommu_control::dma_binding_selector_v2_canonical(self.binding)
            || self.endpoint_resource >> 28 != u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            || self.endpoint_resource == self.binding.res_id
            || self.endpoint_incarnation == 0
        {
            return false;
        }
        pci_window_geometry_is_canonical_v1(
            self.virtual_start,
            self.byte_len,
            [
                (self.common_offset, self.common_len),
                (self.notify_offset, self.notify_len),
                (self.isr_offset, self.isr_len),
                (self.device_offset, self.device_len),
            ],
            136,
        )
    }
    pub fn matches_descriptor(&self, descriptor: &crate::endpoint_mmio::Descriptor) -> bool {
        self.canonical()
            && descriptor.canonical()
            && descriptor.endpoint == self.endpoint
            && descriptor.endpoint_resource == self.endpoint_resource
            && descriptor.endpoint_incarnation == self.endpoint_incarnation
            && descriptor.virtual_start == self.virtual_start
            && descriptor.byte_len == u64::from(self.byte_len)
            && descriptor.permissions == 3
    }
}
/// Shared bounded geometry, with each typed decoder fixing its own device
/// configuration minimum. This does not interpret purpose or issue authority.
pub(crate) fn pci_window_geometry_is_canonical_v1(
    virtual_start: u64,
    byte_len: u32,
    windows: [(u32, u32); 4],
    minimum_device_len: u32,
) -> bool {
    if virtual_start == 0
        || virtual_start % 4096 != 0
        || byte_len == 0
        || byte_len % 4096 != 0
        || byte_len > crate::endpoint_mmio::MAX_PAGES as u32 * 4096
        || !crate::endpoint_mmio::canonical_virtual_range(virtual_start, u64::from(byte_len))
        || windows[0].0 % 8 != 0
        || windows[1].0 % 2 != 0
        || windows[3].0 % 4 != 0
        || windows[0].1 < 56
        || windows[1].1 < 2
        || windows[2].1 < 1
        || windows[3].1 < minimum_device_len
    {
        return false;
    }
    for (index, (start, len)) in windows.iter().copied().enumerate() {
        let Some(end) = start.checked_add(len).filter(|e| *e <= byte_len) else {
            return false;
        };
        for (other, length) in windows[index + 1..].iter().copied() {
            let Some(other_end) = other.checked_add(length) else {
                return false;
            };
            if start < other_end && other < end {
                return false;
            }
        }
    }
    true
}
const _: () = assert!(core::mem::size_of::<InputTransportsHeaderV2>() == 24);
const _: () = assert!(core::mem::size_of::<InputTransportEntryV2>() == 80);

pub struct InputTransportsViewV2<'a> {
    pub header: InputTransportsHeaderV2,
    entries: &'a [u8],
}
impl<'a> InputTransportsViewV2<'a> {
    pub fn parse(payload: &'a [u8]) -> Result<Self, BindingRecordErrorV2> {
        let header_size = core::mem::size_of::<InputTransportsHeaderV2>();
        if payload.len() < header_size {
            return Err(BindingRecordErrorV2::Header);
        }
        let header = unsafe {
            core::ptr::read_unaligned(payload.as_ptr().cast::<InputTransportsHeaderV2>())
        };
        if !header.canonical() {
            return Err(BindingRecordErrorV2::Header);
        }
        if payload.len()
            != header_size
                + header.entry_count as usize * core::mem::size_of::<InputTransportEntryV2>()
        {
            return Err(BindingRecordErrorV2::Length);
        }
        let view = Self {
            header,
            entries: &payload[header_size..],
        };
        for (index, entry) in view.iter().enumerate() {
            if !entry.canonical() {
                return Err(BindingRecordErrorV2::Entry);
            }
            if view.iter().take(index).any(|earlier| {
                earlier.endpoint == entry.endpoint
                    || earlier.endpoint_resource == entry.endpoint_resource
                    || earlier.binding.res_id == entry.binding.res_id
                    || (earlier.virtual_start < entry.virtual_start + u64::from(entry.byte_len)
                        && entry.virtual_start
                            < earlier.virtual_start + u64::from(earlier.byte_len))
            }) {
                return Err(BindingRecordErrorV2::Duplicate);
            }
        }
        Ok(view)
    }
    pub fn iter(&self) -> impl Iterator<Item = InputTransportEntryV2> + '_ {
        self.entries
            .chunks_exact(core::mem::size_of::<InputTransportEntryV2>())
            .map(|e| unsafe {
                core::ptr::read_unaligned(e.as_ptr().cast::<InputTransportEntryV2>())
            })
    }
    pub fn matches_bindings(&self, bindings: &BindingGrantsViewV2<'_>) -> bool {
        self.header.grantor_pid == bindings.header.grantor_pid
            && self.header.target_pid == bindings.header.target_pid
            && self.header.target_namespace == bindings.header.target_namespace
            && self.header.entry_count as usize
                == bindings
                    .iter()
                    .filter(|e| e.purpose == PURPOSE_INPUT)
                    .count()
            && self.iter().all(|e| {
                bindings
                    .for_endpoint(e.endpoint, PURPOSE_INPUT)
                    .is_some_and(|binding| binding.binding == e.binding)
            })
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    fn transport_entry() -> InputTransportEntryV2 {
        InputTransportEntryV2 {
            binding: CapToken {
                res_id: 0xf0000012,
                rights: 3,
                mac: 9,
            },
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_incarnation: 4,
            virtual_start: 0x0000000336000000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 12288,
            notify_len: 4096,
            notify_multiplier: 4,
            isr_offset: 4096,
            isr_len: 1,
            device_offset: 8192,
            device_len: 136,
        }
    }
    fn transport_payload(entries: &[InputTransportEntryV2]) -> alloc::vec::Vec<u8> {
        let header = InputTransportsHeaderV2::new(1, 2, 7, entries.len()).unwrap();
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(unsafe {
            core::slice::from_raw_parts(
                (&header as *const InputTransportsHeaderV2).cast::<u8>(),
                24,
            )
        });
        for entry in entries {
            bytes.extend_from_slice(unsafe {
                core::slice::from_raw_parts(
                    (entry as *const InputTransportEntryV2).cast::<u8>(),
                    80,
                )
            });
        }
        bytes
    }
    #[test]
    fn transport_record_is_exact_bounded_and_unaligned_with_binding_association() {
        let data = transport_payload(&[transport_entry()]);
        let mut unaligned = alloc::vec![0];
        unaligned.extend_from_slice(&data);
        let view = InputTransportsViewV2::parse(&unaligned[1..]).unwrap();
        assert_eq!(view.iter().next().unwrap(), transport_entry());
        let bindings = payload();
        let b = BindingGrantsViewV2::parse(&bindings).unwrap();
        assert!(view.matches_bindings(&b));
        for end in 0..data.len() {
            assert!(InputTransportsViewV2::parse(&data[..end]).is_err());
        }
        let mut padded = data.clone();
        padded.push(0);
        assert!(InputTransportsViewV2::parse(&padded).is_err());
        let mut old_shape = data.clone();
        old_shape[4..6].copy_from_slice(&40u16.to_le_bytes());
        assert!(InputTransportsViewV2::parse(&old_shape).is_err());
        assert!(InputTransportsHeaderV2::new(1, 2, 7, MAX_BINDINGS + 1).is_none());
    }
    #[test]
    fn transport_windows_reject_overflow_overlap_missing_config_and_uncanonical_target() {
        let entry = transport_entry();
        for e in [
            InputTransportEntryV2 {
                common_len: 55,
                ..entry
            },
            InputTransportEntryV2 {
                device_len: 135,
                ..entry
            },
            InputTransportEntryV2 {
                notify_len: 0,
                ..entry
            },
            InputTransportEntryV2 {
                notify_len: u32::MAX,
                ..entry
            },
            InputTransportEntryV2 {
                isr_offset: 0,
                ..entry
            },
            InputTransportEntryV2 {
                device_offset: 4096,
                ..entry
            },
            InputTransportEntryV2 {
                common_offset: 1,
                ..entry
            },
            InputTransportEntryV2 {
                notify_offset: 12289,
                ..entry
            },
            InputTransportEntryV2 {
                byte_len: 65537,
                ..entry
            },
            InputTransportEntryV2 {
                virtual_start: 14 << 30,
                ..entry
            },
            InputTransportEntryV2 {
                endpoint_resource: entry.binding.res_id,
                ..entry
            },
            InputTransportEntryV2 {
                endpoint_incarnation: 0,
                ..entry
            },
        ] {
            assert!(!e.canonical());
            assert!(InputTransportsViewV2::parse(&transport_payload(&[e])).is_err());
        }
        for e in [
            entry,
            InputTransportEntryV2 {
                binding: CapToken {
                    res_id: 0xf0000013,
                    ..entry.binding
                },
                endpoint: 25,
                endpoint_resource: 0xf0000101,
                ..entry
            },
        ] {
            assert!(InputTransportsViewV2::parse(&transport_payload(&[entry, e])).is_err());
        }
    }
    #[test]
    fn transport_data_cannot_substitute_wrong_binding_or_incomplete_descriptor() {
        let data = transport_payload(&[transport_entry()]);
        let view = InputTransportsViewV2::parse(&data).unwrap();
        let mut bindings = payload();
        bindings[32..40].copy_from_slice(&10u64.to_le_bytes());
        assert!(!view.matches_bindings(&BindingGrantsViewV2::parse(&bindings).unwrap()));
        let e = transport_entry();
        let descriptor = crate::endpoint_mmio::Descriptor {
            version: 1,
            size: 64,
            flags: crate::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: 19,
            endpoint_resource: e.endpoint_resource,
            endpoint: e.endpoint,
            virtual_start: e.virtual_start,
            byte_len: u64::from(e.byte_len),
            permissions: 3,
            page_count: 4,
            endpoint_incarnation: e.endpoint_incarnation,
            address_space_incarnation: 7,
        };
        assert!(e.matches_descriptor(&descriptor));
        for d in [
            crate::endpoint_mmio::Descriptor {
                endpoint: 25,
                ..descriptor
            },
            crate::endpoint_mmio::Descriptor {
                endpoint_incarnation: 5,
                ..descriptor
            },
            crate::endpoint_mmio::Descriptor {
                byte_len: 4096,
                page_count: 1,
                ..descriptor
            },
            crate::endpoint_mmio::Descriptor {
                permissions: 1,
                ..descriptor
            },
            crate::endpoint_mmio::Descriptor {
                generation: 0,
                ..descriptor
            },
        ] {
            assert!(!e.matches_descriptor(&d));
        }
    }
    fn payload() -> alloc::vec::Vec<u8> {
        let header = BindingGrantsHeaderV2::new(1, 2, 7, 1).unwrap();
        let entry = BindingGrantEntryV2 {
            binding: CapToken {
                res_id: 0xf000_0012,
                rights: 3,
                mac: 9,
            },
            endpoint: 24,
            hardware_domain: 7,
            binding_generation: 11,
            purpose: PURPOSE_INPUT,
            reserved0: 0,
        };
        let mut result = alloc::vec::Vec::new();
        for bytes in [
            unsafe {
                core::slice::from_raw_parts(
                    (&header as *const BindingGrantsHeaderV2).cast::<u8>(),
                    24,
                )
            },
            unsafe {
                core::slice::from_raw_parts((&entry as *const BindingGrantEntryV2).cast::<u8>(), 40)
            },
        ] {
            result.extend_from_slice(bytes);
        }
        result
    }
    #[test]
    fn record_is_bounded_exact_and_can_read_unaligned_bytes() {
        let mut bytes = alloc::vec![0];
        bytes.extend_from_slice(&payload());
        let view = BindingGrantsViewV2::parse(&bytes[1..]).unwrap();
        assert_eq!(view.header.target_pid, 2);
        let resource = view.iter().next().unwrap().binding.res_id;
        assert_eq!(resource, 0xf000_0012);
        assert_eq!(core::mem::offset_of!(BindingGrantEntryV2, purpose), 32);
        for n in 0..64 {
            assert!(BindingGrantsViewV2::parse(&bytes[1..=n]).is_err());
        }
        let mut extra = payload();
        extra.push(0);
        assert!(BindingGrantsViewV2::parse(&extra).is_err());
    }
    #[test]
    fn stale_target_and_noncanonical_tokens_never_become_projection_data() {
        assert!(BindingGrantsHeaderV2::new(1, 17, 7, 1).is_none());
        assert!(BindingGrantsHeaderV2::new(1, 2, crate::namespace::NAMESPACE_UNBOUND, 1).is_none());
        assert!(BindingGrantsHeaderV2::new(1, 1, 7, 1).is_none());
        assert!(BindingGrantsHeaderV2::new(1, 2, 7, MAX_BINDINGS + 1).is_none());
        for (offset, byte) in [
            (0, 1),
            (6, 1),
            (24, 0),
            (28, 7),
            (32, 0),
            (44, 0),
            (48, 0),
            (56, 9),
            (60, 1),
        ] {
            let mut bytes = payload();
            bytes[offset] = byte;
            assert!(
                BindingGrantsViewV2::parse(&bytes).is_err(),
                "offset {offset}"
            );
        }
        let mut bytes = payload();
        bytes[8..12].copy_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_within(24..64);
        assert!(matches!(
            BindingGrantsViewV2::parse(&bytes),
            Err(BindingRecordErrorV2::Duplicate)
        ));
    }
}
