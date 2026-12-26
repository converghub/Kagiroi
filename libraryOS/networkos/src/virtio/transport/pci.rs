use super::*;

/// Resolve the exact page selected by the producer-issued BootInfo receipt.
///
/// `cap_index` identifies the page containing the capability range. `offset`
/// remains the BAR-relative offset and only its in-page component is applied
/// after mapping. Inferring a different page from neighbouring PFNs would turn
/// the consumer back into a device-inventory policy engine and could select a
/// capability that was never issued for this range.
fn exact_cap_page_index(caps: &[Capability], cap_index: u16) -> Result<usize> {
    if cap_index == u16::MAX {
        return Err(Error::InvalidArgument);
    }
    let base_idx = cap_index as usize;
    if base_idx >= caps.len() {
        return Err(Error::InvalidArgument);
    }
    let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(caps[base_idx].res_id)) };
    let res = ResId(res_id);
    if res.ty() != 0x3 {
        return Err(Error::InvalidArgument);
    }
    let rights = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(caps[base_idx].rights)) };
    let required = Rights::R | Rights::W | Rights::M;
    let parsed_rights = Rights::from_bits(rights).ok_or(Error::InvalidArgument)?;
    if !parsed_rights.contains(required) {
        return Err(Error::PermissionDenied);
    }
    Ok(base_idx)
}

pub(super) fn map_region(
    mapped: &mut Vec<MappedCap>,
    caps: &[Capability],
    cap_index: u16,
    offset: u32,
) -> Result<usize> {
    let cap_page_idx = exact_cap_page_index(caps, cap_index)?;
    if let Some(entry) = mapped.iter().find(|m| m.cap_page_idx == cap_page_idx) {
        let page_off = (offset as usize) & 0xFFF;
        return Ok(entry.base_uva + page_off);
    }
    if mapped.len() >= MAX_MAPPED_CAPS {
        return Err(Error::IOError);
    }
    let base = PCI_MMIO_BASE + mapped.len() * PCI_MMIO_STRIDE;
    let cap = caps
        .get(cap_page_idx)
        .copied()
        .ok_or(Error::InvalidArgument)?;
    sys_exo_map_caps(
        &cap as *const Capability as usize,
        1,
        base,
        Perm::R | Perm::W | Perm::UC,
    )?;
    let res = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
    let rights = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) };
    let page_off = (offset as usize) & 0xFFF;
    serial_println!(
        "[NET] map cap idx={} res=0x{:x} rights=0x{:x} -> uva=0x{:x} off=0x{:x}",
        cap_page_idx,
        res,
        rights,
        base,
        offset
    );
    mapped.push(MappedCap {
        cap_page_idx,
        base_uva: base,
        capability: cap,
    });
    Ok(base + page_off)
}

pub(super) fn read_device_features(common: *mut VirtioPciCommonCfg) -> u64 {
    unsafe {
        ptr::write_volatile(&mut (*common).device_feature_select, 0);
        let low = ptr::read_volatile(&(*common).device_feature) as u64;
        ptr::write_volatile(&mut (*common).device_feature_select, 1);
        let high = ptr::read_volatile(&(*common).device_feature) as u64;
        (high << 32) | low
    }
}

pub(super) fn write_driver_features(common: *mut VirtioPciCommonCfg, features: u64) {
    unsafe {
        ptr::write_volatile(&mut (*common).driver_feature_select, 0);
        ptr::write_volatile(&mut (*common).driver_feature, features as u32);
        ptr::write_volatile(&mut (*common).driver_feature_select, 1);
        ptr::write_volatile(&mut (*common).driver_feature, (features >> 32) as u32);
        ptr::write_volatile(&mut (*common).driver_feature_select, 0);
    }
}

#[cfg(test)]
mod exact_cap_receipt_tests {
    use super::*;

    #[test]
    fn exact_cap_index_never_walks_neighboring_pfns_or_weak_rights() {
        let mut caps = [Capability::default(); 3];
        caps[1].res_id = ResId::try_make(0x3, 0x1234).expect("valid MMIO identity").0;
        caps[1].rights = (Rights::R | Rights::W | Rights::M).bits();
        assert_eq!(exact_cap_page_index(&caps, 1), Ok(1));
        assert_eq!(
            exact_cap_page_index(&caps, u16::MAX),
            Err(Error::InvalidArgument)
        );
        assert_eq!(exact_cap_page_index(&caps, 0), Err(Error::InvalidArgument));

        caps[1].rights = (Rights::R | Rights::W).bits();
        assert_eq!(exact_cap_page_index(&caps, 1), Err(Error::PermissionDenied));

        caps[1].rights = (Rights::R | Rights::W | Rights::M).bits() | (1 << 31);
        assert_eq!(exact_cap_page_index(&caps, 1), Err(Error::InvalidArgument));
    }
}
