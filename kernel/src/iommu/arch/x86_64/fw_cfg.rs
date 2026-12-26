//! Minimal fw_cfg reader (x86_64 only) to detect IOMMU enable flag injected via QEMU `-fw_cfg name=opt/kagiroi/iommu_on`.

use crate::serial_println;
use x86_64::instructions::port::Port;

const PORT_SEL: u16 = 0x510;
const PORT_DATA: u16 = 0x511;
const FW_CFG_FILE_DIR: u16 = 0x0019;
const MAX_FILES: usize = 128;
const NAME_LEN: usize = 56;

fn read_bytes_4(data: &mut Port<u8>) -> [u8; 4] {
    let mut buf = [0u8; 4];
    for b in buf.iter_mut() {
        *b = unsafe { data.read() };
    }
    buf
}

fn read_bytes_2(data: &mut Port<u8>) -> [u8; 2] {
    let mut buf = [0u8; 2];
    buf[0] = unsafe { data.read() };
    buf[1] = unsafe { data.read() };
    buf
}

fn u32_be_or_le(bytes: [u8; 4], max_reasonable: u32) -> u32 {
    let be = u32::from_be_bytes(bytes);
    if be <= max_reasonable {
        return be;
    }
    let le = u32::from_le_bytes(bytes);
    if le <= max_reasonable {
        return le;
    }
    // Fall back to BE (spec), even if it looks odd.
    be
}

fn u16_be_or_le(bytes: [u8; 2], _max_reasonable: u16) -> u16 {
    let be = u16::from_be_bytes(bytes);
    let le = u16::from_le_bytes(bytes);
    match (be, le) {
        (0, 0) => 0,
        (0, x) => x,
        (x, 0) => x,
        (x, y) => x.min(y),
    }
}

fn read_entry(data: &mut Port<u8>) -> Option<(u16, u32, [u8; NAME_LEN])> {
    let mut name = [0u8; NAME_LEN];
    let size = u32_be_or_le(read_bytes_4(data), 1 << 20);
    let sel_be = u16_be_or_le(read_bytes_2(data), 0x7FFF);
    // skip reserved u16
    let _ = unsafe { data.read() };
    let _ = unsafe { data.read() };
    for b in name.iter_mut() {
        *b = unsafe { data.read() };
    }
    Some((sel_be, size, name))
}

fn sanitize_fw_cfg_name(bytes: &[u8; NAME_LEN]) -> Option<&str> {
    let mut end = NAME_LEN;
    for (i, &b) in bytes.iter().enumerate() {
        if b == 0 || b < 0x20 {
            end = i;
            break;
        }
    }
    if end == 0 {
        return None;
    }
    // fw_cfg file names are ASCII in practice; reject if not valid UTF-8.
    core::str::from_utf8(&bytes[..end]).ok()
}

fn write_sel(sel: &mut Port<u16>, idx: u16, swap: bool) {
    unsafe {
        sel.write(if swap { idx.to_be() } else { idx });
    }
}

fn read_fw_cfg_file_once(name: &str, out: &mut [u8], swap_select: bool) -> Option<(usize, u32)> {
    let mut sel: Port<u16> = Port::new(PORT_SEL);
    let mut data: Port<u8> = Port::new(PORT_DATA);

    write_sel(&mut sel, FW_CFG_FILE_DIR, swap_select);
    let count = u32_be_or_le(read_bytes_4(&mut data), 4096) as usize;
    let capped = core::cmp::min(count, MAX_FILES);

    let mut found: Option<(u16, u32)> = None;
    for _ in 0..capped {
        let Some((file_sel, size, name_bytes)) = read_entry(&mut data) else {
            continue;
        };
        let Some(file_name) = sanitize_fw_cfg_name(&name_bytes) else {
            continue;
        };
        if file_name == name {
            found = Some((file_sel, size));
            break;
        }
    }

    let (file_sel, size) = found?;
    write_sel(&mut sel, file_sel, swap_select);

    let to_copy = core::cmp::min(size as usize, out.len());
    for i in 0..(size as usize) {
        let b = unsafe { data.read() };
        if i < to_copy {
            out[i] = b;
        }
    }
    Some((to_copy, size))
}

/// Returns true if fw_cfg contains a file named "opt/kagiroi/iommu_on".
pub fn probe_fw_cfg_iommu_enabled() -> bool {
    serial_println!("[IOMMU][fw_cfg] probing opt/kagiroi/iommu_on ...");
    let mut dummy = [0u8; 1];
    read_fw_cfg_file("opt/kagiroi/iommu_on", &mut dummy).is_some()
        || read_fw_cfg_file("kagiroi/iommu_on", &mut dummy).is_some()
}

/// Returns true if fw_cfg contains a file named "opt/kagiroi/iommu_backend_virtio".
pub fn probe_fw_cfg_backend_virtio() -> bool {
    serial_println!("[IOMMU][fw_cfg] probing opt/kagiroi/iommu_backend_virtio ...");
    let mut dummy = [0u8; 1];
    read_fw_cfg_file("opt/kagiroi/iommu_backend_virtio", &mut dummy).is_some()
        || read_fw_cfg_file("kagiroi/iommu_backend_virtio", &mut dummy).is_some()
}

/// Read fw_cfg file content into `out` (returns bytes written).
/// Returns `None` if the file is not found.
pub fn read_fw_cfg_file(name: &str, out: &mut [u8]) -> Option<usize> {
    // fw_cfg selector is big-endian by spec; fall back to native order for older/odd targets.
    read_fw_cfg_file_once(name, out, true)
        .or_else(|| read_fw_cfg_file_once(name, out, false))
        .map(|(len, _size)| len)
}
