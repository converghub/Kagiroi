#[cfg(target_arch = "aarch64")]
use abi::dev_hotload::{
    DEV_HOTLOAD_AARCH64_MAX_BYTES, DEV_HOTLOAD_AARCH64_PHYS_BASE, DEV_HOTLOAD_ARCH_AARCH64,
    DEV_HOTLOAD_HEADER_LEN, DEV_HOTLOAD_MAGIC, DEV_HOTLOAD_SERVICE_DISPLAYOS,
    DEV_HOTLOAD_SERVICE_HELLO_WORLD, DEV_HOTLOAD_SERVICE_ORCHESTRATOROS,
    dev_hotload_magic_from_prefix, parse_dev_hotload_capsule, parse_dev_hotload_header,
};
#[cfg(target_arch = "aarch64")]
use sha2::{Digest, Sha256};

#[cfg(target_arch = "aarch64")]
const fn service_name(service: u16) -> &'static str {
    match service {
        DEV_HOTLOAD_SERVICE_DISPLAYOS => "displayos",
        DEV_HOTLOAD_SERVICE_ORCHESTRATOROS => "orchestratoros",
        DEV_HOTLOAD_SERVICE_HELLO_WORLD => "hello_world",
        _ => "unknown",
    }
}

#[cfg(target_arch = "aarch64")]
pub fn service_elf_or_panic(service: u16, embedded: &'static [u8]) -> &'static [u8] {
    // Small machines cannot host the reserved capsule window.
    if abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_END > crate::arch::aarch64::entry::PHYS_LIMIT {
        return embedded;
    }
    let service_label = service_name(service);
    let base = crate::arch::aarch64::phys_to_virt(DEV_HOTLOAD_AARCH64_PHYS_BASE) as *const u8;
    let header_bytes =
        unsafe { core::slice::from_raw_parts(base, DEV_HOTLOAD_HEADER_LEN as usize) };

    match dev_hotload_magic_from_prefix(header_bytes) {
        Ok(0) => {
            crate::serial_println!(
                "[HOTLOAD] service={} state=absent fallback=embedded addr=0x{:x}",
                service_label,
                DEV_HOTLOAD_AARCH64_PHYS_BASE
            );
            return embedded;
        }
        Ok(DEV_HOTLOAD_MAGIC) => {}
        Ok(_) => {
            crate::serial_println!(
                "[HOTLOAD][ERROR] service={} reason=bad_magic addr=0x{:x}",
                service_label,
                DEV_HOTLOAD_AARCH64_PHYS_BASE
            );
            panic!("service hotload capsule malformed");
        }
        Err(err) => {
            crate::serial_println!(
                "[HOTLOAD][ERROR] service={} reason={} addr=0x{:x}",
                service_label,
                err.as_str(),
                DEV_HOTLOAD_AARCH64_PHYS_BASE
            );
            panic!("service hotload capsule unreadable");
        }
    }

    let header = match parse_dev_hotload_header(header_bytes) {
        Ok(header) => header,
        Err(err) => {
            crate::serial_println!(
                "[HOTLOAD][ERROR] service={} reason={} addr=0x{:x}",
                service_label,
                err.as_str(),
                DEV_HOTLOAD_AARCH64_PHYS_BASE
            );
            panic!("service hotload capsule malformed");
        }
    };
    if header.capsule_len == 0 || header.capsule_len > DEV_HOTLOAD_AARCH64_MAX_BYTES {
        crate::serial_println!(
            "[HOTLOAD][ERROR] service={} reason=capsule_len_out_of_range bytes={} max={}",
            service_label,
            header.capsule_len,
            DEV_HOTLOAD_AARCH64_MAX_BYTES
        );
        panic!("service hotload capsule malformed");
    }

    let capsule = unsafe { core::slice::from_raw_parts(base, header.capsule_len as usize) };
    let parsed = match parse_dev_hotload_capsule(capsule, DEV_HOTLOAD_ARCH_AARCH64, service, None) {
        Ok(parsed) => parsed,
        Err(err) => {
            crate::serial_println!(
                "[HOTLOAD][ERROR] service={} reason={} bytes={}",
                service_label,
                err.as_str(),
                header.capsule_len
            );
            panic!("service hotload capsule malformed");
        }
    };

    let digest = Sha256::digest(parsed.elf);
    let mut sha = [0u8; 32];
    sha.copy_from_slice(&digest);
    if sha != parsed.entry.sha256 {
        crate::serial_println!(
            "[HOTLOAD][ERROR] service={} reason=bad_sha256 bytes={}",
            service_label,
            parsed.entry.bytes
        );
        panic!("service hotload capsule sha mismatch");
    }

    crate::serial_println!(
        "[HOTLOAD] service={} state=external addr=0x{:x} offset={} bytes={} sha256={:02x}{:02x}{:02x}{:02x}...",
        service_label,
        DEV_HOTLOAD_AARCH64_PHYS_BASE,
        parsed.entry.offset,
        parsed.entry.bytes,
        sha[0],
        sha[1],
        sha[2],
        sha[3]
    );
    parsed.elf
}

#[cfg(target_arch = "aarch64")]
pub fn displayos_elf_or_panic(embedded: &'static [u8]) -> &'static [u8] {
    service_elf_or_panic(DEV_HOTLOAD_SERVICE_DISPLAYOS, embedded)
}

#[cfg(target_arch = "aarch64")]
pub fn orchestratoros_elf_or_panic(embedded: &'static [u8]) -> &'static [u8] {
    service_elf_or_panic(DEV_HOTLOAD_SERVICE_ORCHESTRATOROS, embedded)
}

#[cfg(target_arch = "aarch64")]
pub fn hello_world_elf_or_panic(embedded: &'static [u8]) -> &'static [u8] {
    service_elf_or_panic(DEV_HOTLOAD_SERVICE_HELLO_WORLD, embedded)
}
