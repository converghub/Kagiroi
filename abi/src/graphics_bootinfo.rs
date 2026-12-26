//! Singleton target PCI GPU transport proposal.
pub use crate::virtio_pci_bootinfo::{
    GraphicsTransportEntryV1, GraphicsTransportV1, PciTransportErrorV1 as GraphicsTransportErrorV1,
    PciTransportHeaderV1 as GraphicsTransportHeaderV1, VERSION, WIRE_BYTES,
};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{capability::CapToken, iommu_bootinfo as binding};
    extern crate alloc;
    fn entry() -> GraphicsTransportEntryV1 {
        GraphicsTransportEntryV1 {
            binding: CapToken {
                res_id: 0xf0000302,
                rights: 3,
                mac: 19,
            },
            endpoint: 40,
            endpoint_resource: 0xf0000102,
            endpoint_incarnation: 12,
            virtual_start: 0x0000000336020000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 4096,
            notify_len: 128,
            notify_multiplier: 4,
            isr_offset: 8192,
            isr_len: 1,
            device_offset: 12288,
            device_len: 16,
        }
    }
    pub(crate) fn record() -> GraphicsTransportV1 {
        GraphicsTransportV1::new(1, 2, 2, entry()).unwrap()
    }
    fn bindings(display_count: usize, purpose: u32) -> alloc::vec::Vec<u8> {
        let header = binding::BindingGrantsHeaderV2::new(1, 2, 2, 2 + display_count).unwrap();
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(unsafe {
            core::slice::from_raw_parts(&header as *const _ as *const u8, 24)
        });
        for n in 0..2 + display_count {
            let grant = binding::BindingGrantEntryV2 {
                binding: CapToken {
                    res_id: 0xf0000300 + n as u32,
                    rights: 3,
                    mac: 19,
                },
                endpoint: 24 + n as u32 * 8,
                hardware_domain: 100 + n as u32,
                binding_generation: 30 + n as u64,
                purpose: if n < 2 {
                    binding::PURPOSE_INPUT
                } else {
                    purpose
                },
                reserved0: 0,
            };
            bytes.extend_from_slice(unsafe {
                core::slice::from_raw_parts(&grant as *const _ as *const u8, 40)
            });
        }
        bytes
    }
    #[test]
    fn singleton_unaligned_roundtrip_and_display_binding_association_are_exact() {
        let record = record();
        let bytes = record.encode();
        let mut unaligned = alloc::vec![0];
        unaligned.extend_from_slice(&bytes);
        assert_eq!(GraphicsTransportV1::parse(&unaligned[1..]), Ok(record));
        let grants = bindings(1, binding::PURPOSE_DISPLAY);
        assert!(record.matches_bindings(&binding::BindingGrantsViewV2::parse(&grants).unwrap()));
        for (count, purpose) in [
            (0, binding::PURPOSE_DISPLAY),
            (2, binding::PURPOSE_DISPLAY),
            (1, binding::PURPOSE_INPUT),
        ] {
            let grants = bindings(count, purpose);
            assert!(
                !record.matches_bindings(&binding::BindingGrantsViewV2::parse(&grants).unwrap())
            );
        }
        let grants = bindings(1, binding::PURPOSE_DISPLAY);
        let view = binding::BindingGrantsViewV2::parse(&grants).unwrap();
        let mut wrong = record;
        wrong.header.target_namespace = 3;
        assert!(!wrong.matches_bindings(&view));
        wrong = record;
        wrong.entry.binding.mac += 1;
        assert!(!wrong.matches_bindings(&view));
    }
    #[test]
    fn old_input_version_non_singleton_truncation_padding_and_gpu_shape_are_rejected() {
        let record = record();
        let bytes = record.encode();
        for length in 0..WIRE_BYTES {
            assert!(GraphicsTransportV1::parse(&bytes[..length]).is_err());
        }
        let mut padded = bytes.to_vec();
        padded.push(0);
        assert!(GraphicsTransportV1::parse(&padded).is_err());
        for mutation in 0..13 {
            let mut wrong = record;
            match mutation {
                0 => wrong.header.version = 2,
                1 => wrong.header.entry_count = 0,
                2 => wrong.header.entry_count = 2,
                3 => wrong.header.flags = 1,
                4 => wrong.header.target_pid = 1,
                5 => wrong.header.target_namespace = crate::namespace::NAMESPACE_UNBOUND,
                6 => wrong.entry.device_len = 15,
                7 => wrong.entry.common_offset = 4,
                8 => wrong.entry.notify_offset = 0,
                9 => wrong.entry.byte_len = 8192,
                10 => wrong.entry.endpoint_resource = 0xf0000000,
                11 => wrong.entry.binding.mac = 0,
                12 => wrong.entry.device_offset = u32::MAX - 3,
                _ => unreachable!(),
            }
            assert!(
                GraphicsTransportV1::parse(&wrong.encode()).is_err(),
                "mutation {mutation}"
            );
        }
        let gpu = entry();
        let input = binding::InputTransportEntryV2 {
            binding: gpu.binding,
            endpoint: gpu.endpoint,
            endpoint_resource: gpu.endpoint_resource,
            endpoint_incarnation: gpu.endpoint_incarnation,
            virtual_start: gpu.virtual_start,
            byte_len: gpu.byte_len,
            common_offset: gpu.common_offset,
            common_len: gpu.common_len,
            notify_offset: gpu.notify_offset,
            notify_len: gpu.notify_len,
            notify_multiplier: gpu.notify_multiplier,
            isr_offset: gpu.isr_offset,
            isr_len: gpu.isr_len,
            device_offset: gpu.device_offset,
            device_len: gpu.device_len,
        };
        assert!(gpu.canonical());
        assert!(!input.canonical());
    }
    #[test]
    fn actual_descriptor_identity_range_generation_and_permissions_must_match() {
        let entry = entry();
        let descriptor = crate::endpoint_mmio::Descriptor {
            version: crate::endpoint_mmio::VERSION,
            size: 64,
            flags: crate::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: 9,
            endpoint_resource: entry.endpoint_resource,
            endpoint: entry.endpoint,
            virtual_start: entry.virtual_start,
            byte_len: u64::from(entry.byte_len),
            permissions: 3,
            page_count: entry.byte_len / 4096,
            endpoint_incarnation: entry.endpoint_incarnation,
            address_space_incarnation: 8,
        };
        assert!(entry.matches_descriptor(&descriptor));
        for mutation in 0..7 {
            let mut wrong = descriptor;
            match mutation {
                0 => wrong.endpoint += 8,
                1 => wrong.endpoint_resource += 1,
                2 => wrong.endpoint_incarnation += 1,
                3 => wrong.virtual_start += 4096,
                4 => wrong.permissions = 1,
                5 => wrong.generation = 0,
                6 => wrong.address_space_incarnation = 0,
                _ => unreachable!(),
            }
            assert!(!entry.matches_descriptor(&wrong));
        }
    }
}
