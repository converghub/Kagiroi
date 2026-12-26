#![cfg_attr(not(feature = "std"), no_std)]

mod alloc_dump;
mod rand_helper;
mod serial_logger;

pub use alloc_dump::*;
pub use rand_helper::*;
pub use serial_logger::*;

#[cfg(test)]
mod tests {
    use core::mem::{size_of, size_of_val};
    use libos_common::Error;
    use libos_common::bootinfo::{BootInfo, schema};
    use libos_common::cap::{Capability, Rights};
    use libos_common::resid::ResId;
    use linux_compat::storage_ipc_shm_pages_from_bootinfo;
    use std::vec;
    use std::vec::Vec;

    struct CanonicalBootInfoBlob {
        words: Vec<u64>,
    }

    impl CanonicalBootInfoBlob {
        fn as_boot_info_ptr(&self) -> *const BootInfo {
            self.words.as_ptr().cast::<BootInfo>()
        }
    }

    const fn align_bootinfo(value: usize) -> usize {
        (value + schema::BOOTINFO_ALIGN - 1) & !(schema::BOOTINFO_ALIGN - 1)
    }

    unsafe fn write_boot_record(
        bytes: &mut [u8],
        cursor: &mut usize,
        record_type: u16,
        payload: &[u8],
    ) {
        unsafe {
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(*cursor)
                    .cast::<schema::BootRecordHeader>(),
                schema::BootRecordHeader {
                    record_type,
                    version: schema::BOOTREC_VERSION_V1,
                    len: u32::try_from(payload.len()).expect("BootInfo record payload length"),
                },
            );
            let payload_start = *cursor + size_of::<schema::BootRecordHeader>();
            bytes[payload_start..payload_start + payload.len()].copy_from_slice(payload);
            *cursor += align_bootinfo(size_of::<schema::BootRecordHeader>() + payload.len());
        }
    }

    fn canonical_bootinfo_blob(caps: &[Capability]) -> CanonicalBootInfoBlob {
        let header_len = size_of::<schema::ExoAbiHeaderV1>() + size_of::<u64>();
        let cap_payload_len = size_of_val(caps);
        let cap_record_len =
            align_bootinfo(size_of::<schema::BootRecordHeader>() + cap_payload_len);
        let end_record_len = size_of::<schema::BootRecordHeader>();
        let total_len = header_len + cap_record_len + end_record_len;
        assert_eq!(header_len % schema::BOOTINFO_ALIGN, 0);
        assert_eq!(total_len % schema::BOOTINFO_ALIGN, 0);

        let mut words = vec![0u64; total_len / size_of::<u64>()];
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), total_len) };
        let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
            (
                schema::EXO_ABI_ARCH_AARCH64,
                schema::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (schema::EXO_ABI_ARCH_X86_64, schema::EXO_ABI_CALLCONV_SYSV64)
        };
        let header = schema::ExoAbiHeaderV1 {
            magic: schema::EXO_ABI_MAGIC,
            abi_major: schema::EXO_ABI_MAJOR,
            abi_minor: schema::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("BootInfo header length"),
            arch_id,
            endian: schema::EXO_ABI_ENDIAN_LE,
            ptr_width: schema::EXO_ABI_PTR_WIDTH_64,
            callconv,
            feature_bits_len: schema::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
            reserved0: 0,
            bootinfo_len: u32::try_from(total_len).expect("BootInfo blob length"),
        };
        unsafe {
            core::ptr::write_unaligned(bytes.as_mut_ptr().cast::<schema::ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                bytes
                    .as_mut_ptr()
                    .add(size_of::<schema::ExoAbiHeaderV1>())
                    .cast::<u64>(),
                schema::exo_abi_feature_word_for_arch(arch_id),
            );
            let cap_bytes =
                core::slice::from_raw_parts(caps.as_ptr().cast::<u8>(), cap_payload_len);
            let mut cursor = header_len;
            write_boot_record(bytes, &mut cursor, schema::BOOTREC_CAP_ARRAY, cap_bytes);
            write_boot_record(bytes, &mut cursor, schema::BOOTREC_END, &[]);
            assert_eq!(cursor, total_len);
        }
        CanonicalBootInfoBlob { words }
    }

    fn make_cap(pfn: u32, rights: Rights) -> Capability {
        Capability {
            res_id: ResId::make(0x0, pfn).0,
            rights: rights.bits(),
            mac: 0,
        }
    }

    #[test]
    fn storage_ipc_shm_pages_requires_marker() {
        const N: usize = 8;
        let mut caps = [Capability::default(); N];
        for i in 0..N {
            caps[i] = make_cap(0x100 + i as u32, Rights::R | Rights::W | Rights::M);
        }
        let blob = canonical_bootinfo_blob(&caps);
        let boot = unsafe { BootInfo::from_ptr(blob.as_boot_info_ptr().cast::<u8>()) }
            .expect("u64-backed canonical fixture is BootInfo-aligned");
        assert!(boot.is_valid_tlv());
        let result = storage_ipc_shm_pages_from_bootinfo(blob.as_boot_info_ptr());
        assert!(matches!(result, Err(Error::NotFound)));
    }

    #[test]
    fn storage_ipc_shm_pages_selects_contiguous_marker() {
        const N: usize = 8;
        let base = 0x200u32;
        let mut caps = [Capability::default(); N];
        for i in 0..N {
            let mut rights = Rights::R | Rights::W | Rights::M;
            if (3..6).contains(&i) {
                rights |= Rights::X | Rights::D;
            }
            caps[i] = make_cap(base + i as u32, rights);
        }
        let blob = canonical_bootinfo_blob(&caps);
        let boot = unsafe { BootInfo::from_ptr(blob.as_boot_info_ptr().cast::<u8>()) }
            .expect("u64-backed canonical fixture is BootInfo-aligned");
        assert!(boot.is_valid_tlv());
        let pages = storage_ipc_shm_pages_from_bootinfo(blob.as_boot_info_ptr()).unwrap();
        let base_pfn = ResId(pages[0].res_id).payload();
        assert_eq!(base_pfn, base + 3);
    }
}
