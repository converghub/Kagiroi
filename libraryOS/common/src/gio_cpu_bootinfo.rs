//! Fixed diagnostic CPU/data resource consumer. This validates a private build
//! selection; bytes never select this policy or authorize device activation.
#![allow(unsafe_code)]

use crate::{
    bootinfo::BootInfo,
    cap::{Capability, Rights},
    resid::ResId,
};

pub fn data_capability(cap: Capability) -> bool {
    let allowed = (Rights::R | Rights::W | Rights::S | Rights::D).bits();
    ResId::new(cap.res_id).ty() == 0
        && cap.mac != 0
        && cap.rights & Rights::R.bits() != 0
        && cap.rights & !allowed == 0
}

/// BootInfo's readable mapping must remain valid, as for its existing getters.
/// The sealed GIO image invokes this before any hardware initialization.
pub fn valid_display(boot: &BootInfo, pid: u32) -> bool {
    use abi::bootinfo::*;
    if pid != crate::spawn_policy::DISPLAYOS_PID || !boot.is_valid_tlv() {
        return false;
    }
    let header =
        unsafe { core::ptr::read_unaligned((boot as *const BootInfo).cast::<ExoAbiHeaderV1>()) };
    let Some(records_len) = (header.bootinfo_len as usize).checked_sub(header.header_len as usize)
    else {
        return false;
    };
    let records = unsafe {
        BootRecordIter::new(
            (boot as *const BootInfo)
                .cast::<u8>()
                .add(header.header_len as usize),
            records_len,
        )
    };
    if !records
        .into_iter()
        .all(|record| cpu_record_allowed(record.header.record_type, record.payload))
    {
        return false;
    }
    unsafe {
        let h = boot.virtio_header();
        if h.device_count != 0
            || h.config_count != 0
            || !boot.virtio_devices().is_empty()
            || !boot.virtio_pci_configs().is_empty()
            || !boot.cap_array().iter().copied().all(data_capability)
            || boot.spawn_ring_cap_slices().is_none()
            || !boot.telemetry_ring_caps().is_some_and(|c| !c.is_empty())
            || !boot.log_ring_caps().is_some_and(|c| !c.is_empty())
        {
            return false;
        }
        boot.input_evidence_caps(pid, abi::input_evidence::DISPLAY)
            .ok()
            .flatten()
            .is_some_and(|(g, caps)| {
                g.source_owner == crate::spawn_policy::ORCHESTRATOROS_PID && caps.len() == 2
            })
    }
}

/// A CPU/data-only projection may describe absent legacy devices. It may
/// never carry a hardware transport proposal, even one with a valid payload.
fn cpu_record_allowed(kind: u16, payload: &[u8]) -> bool {
    use abi::bootinfo::*;
    match kind {
        BOOTREC_DMA_POOL_GRANTS
        | BOOTREC_IOMMU_BINDING_GRANTS_V2
        | BOOTREC_INPUT_TRANSPORTS_V2
        | BOOTREC_INPUT_LIFECYCLE_V1
        | BOOTREC_PCI_IRQ_GRANTS_V1
        | BOOTREC_PCI_IRQ_DISCOVERY_V1
        | BOOTREC_GRAPHICS_TRANSPORT_V1
        | BOOTREC_NETWORK_TRANSPORT_V1
        | BOOTREC_STORAGE_TRANSPORT_V1 => false,
        BOOTREC_FB | BOOTREC_INPUT_CAPS | BOOTREC_STORAGE_CAPS | BOOTREC_NET_CAPS => {
            payload.iter().all(|byte| *byte == 0)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::cpu_record_allowed;
    use abi::bootinfo::*;

    #[test]
    fn cpu_only_bootinfo_rejects_storage_transport_even_when_the_legacy_device_is_absent() {
        assert!(cpu_record_allowed(BOOTREC_STORAGE_CAPS, &[0; 8]));
        assert!(!cpu_record_allowed(BOOTREC_STORAGE_CAPS, &[1; 8]));
        assert!(!cpu_record_allowed(BOOTREC_STORAGE_TRANSPORT_V1, &[0; 104]));
        assert!(!cpu_record_allowed(
            BOOTREC_GRAPHICS_TRANSPORT_V1,
            &[0; 104]
        ));
        assert!(cpu_record_allowed(BOOTREC_END, &[]));
    }
}
