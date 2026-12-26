//! GPU-specific entry to the canonical libOS PCI metadata parser.
//! The expected GPU identity remains fixed; no input profile is accepted here.
pub(super) type Error = crate::virtio_pci_transport::Error;
pub(super) type ModernWindows = crate::virtio_pci_transport::ModernWindows;
pub(super) type Window = crate::virtio_pci_transport::Window;

pub(super) fn discover_owned_endpoint(
    root: &abi::iommu_control::Reply,
    endpoint: &abi::iommu_control::Reply,
) -> Result<ModernWindows, Error> {
    use abi::iommu_control as wire;
    if !root.canonical()
        || root.kind != wire::KIND_ROOT
        || !endpoint.canonical()
        || endpoint.kind != wire::KIND_ENDPOINT
        || endpoint.vendor_id != 0x1af4
        || endpoint.device_id != 0x1050
        || endpoint.endpoint_generation == 0
    {
        return Err(Error::WrongDevice);
    }
    discover(|offset| {
        let mut request = wire::Request::new(wire::READ_PCI_CONFIG);
        request.root = root.capability;
        request.first = endpoint.capability;
        request.index = u32::from(offset);
        let mut output = wire::PciConfigReadV2 {
            version: 0,
            size: 0,
            flags: 0,
            endpoint: 0,
            endpoint_resource: 0,
            endpoint_generation: 0,
            offset: 0,
            value: 0,
        };
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
                &request as *const wire::Request as usize,
                &mut output as *mut wire::PciConfigReadV2 as usize,
                0,
            )
        };
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let status = {
            let _ = (&request, &mut output);
            -abi::errno::ENOSYS
        };
        if status != 0
            || !output.canonical()
            || output.offset != u32::from(offset)
            || output.endpoint != endpoint.endpoint
            || output.endpoint_resource != endpoint.capability.res_id
            || output.endpoint_generation != endpoint.endpoint_generation
        {
            return Err(Error::ReadUnknown);
        }
        Ok(output.value)
    })
}

pub(super) fn discover(
    read: impl FnMut(u16) -> Result<u32, Error>,
) -> Result<ModernWindows, Error> {
    crate::virtio_pci_transport::discover(crate::virtio_pci_transport::GPU, read)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> [u32; 64] {
        let mut words = [0; 64];
        words[0] = 0x1050_1af4;
        words[1] = 0x10_0000;
        words[0x34 / 4] = 0x40;
        // First capability is PCI_CFG. Its payload must never be accessed.
        words[0x40 / 4] = 5 << 24 | 20 << 16 | 0x58 << 8 | 9;
        for (pointer, next, kind, offset, len) in [
            (0x58, 0x70, 1, 0, 56),
            (0x70, 0x88, 2, 0x3000, 0x1000),
            (0x88, 0xa0, 3, 0x1000, 1),
            (0xa0, 0, 4, 0x2000, 16),
        ] {
            words[pointer / 4] =
                kind << 24 | (if kind == 2 { 20 } else { 16 }) << 16 | next << 8 | 9;
            words[(pointer + 4) / 4] = 4;
            words[(pointer + 8) / 4] = offset;
            words[(pointer + 12) / 4] = len;
        }
        words[(0x70 + 16) / 4] = 4;
        words
    }
    #[test]
    fn actual_metadata_chain_skips_pci_cfg_and_binds_one_bar() {
        let words = config();
        let mut reads = alloc::vec::Vec::new();
        let windows = discover(|offset| {
            reads.push(offset);
            assert!(!(0x44..0x54).contains(&offset), "PCI_CFG payload read");
            Ok(words[offset as usize / 4])
        })
        .unwrap();
        assert_eq!(windows.common.bar, 4);
        assert_eq!(windows.notify.notify_multiplier, 4);
        assert_eq!(windows.device.offset, 0x2000);
        assert!(reads.len() <= 21);
        let projection = windows.projection_plan().unwrap();
        assert_eq!(projection.bar, 4);
        assert_eq!(projection.bar_offset, 0);
        assert_eq!(projection.byte_len, 0x4000);
        assert_eq!(projection.notify, 0x3000);
    }
    #[test]
    fn projection_rejects_overflow_unaligned_or_unbounded_windows() {
        let words = config();
        let original = discover(|offset| Ok(words[offset as usize / 4])).unwrap();
        for case in 0..5 {
            let mut windows = original;
            match case {
                0 => windows.common.offset = 4,
                1 => windows.notify.offset = 3,
                2 => windows.device.offset = 1,
                3 => windows.notify.offset = 16 * 4096,
                _ => windows.notify.offset = u32::MAX,
            }
            assert_eq!(windows.projection_plan(), Err(Error::Malformed));
        }
        let mut windows = original;
        for window in [
            &mut windows.common,
            &mut windows.notify,
            &mut windows.isr,
            &mut windows.device,
        ] {
            window.offset += 0x8000;
        }
        let plan = windows.projection_plan().unwrap();
        assert_eq!(plan.bar_offset, 0x8000);
        assert_eq!(plan.common, 0);
        assert_eq!(plan.byte_len, 0x4000);
    }
    #[test]
    fn malformed_cycle_short_cap_overflow_and_mixed_bar_reject() {
        for case in 0..5 {
            let mut words = config();
            match case {
                0 => words[0x40 / 4] = (words[0x40 / 4] & !0xff00) | 0x40 << 8,
                1 => words[0x58 / 4] = 1 << 24 | 12 << 16 | 0x70 << 8 | 9,
                2 => words[(0x58 + 8) / 4] = u32::MAX,
                3 => words[(0x88 + 4) / 4] = 2,
                _ => words[0] = 0x1052_1af4,
            }
            assert!(discover(|offset| Ok(words[offset as usize / 4])).is_err());
        }
    }
    #[test]
    fn unknown_read_has_no_retry_or_synthetic_metadata() {
        let mut calls = 0;
        assert_eq!(
            discover(|_| {
                calls += 1;
                Err(Error::ReadUnknown)
            }),
            Err(Error::ReadUnknown)
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn malicious_next_pointer_into_pci_cfg_data_rejects_before_read_clear() {
        let mut words = config();
        words[0x40 / 4] = (words[0x40 / 4] & !0xff00) | 0x50 << 8;
        let result = discover(|offset| {
            assert_ne!(
                offset, 0x50,
                "PCI_CFG data was reached as a fake next header"
            );
            Ok(words[offset as usize / 4])
        });
        assert_eq!(result, Err(Error::Malformed));
    }
}
