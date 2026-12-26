//! AArch64 fw_cfg values from the boot loader's reserved region.

use abi::bootchk::BootchkSpecError;
#[cfg(kagiroi_linux_personality_active)]
use alloc::{string::String, vec, vec::Vec};

use crate::serial_println;

const SPEC_HASH_LOADER_LEN: usize = crate::arch::aarch64::SPEC_HASH_LOADER_LEN as usize;
const LINUX_COMPAT_BOOT_FILE0_MAX_LEN: usize =
    crate::arch::aarch64::LINUX_COMPAT_BOOT_FILE0_MAX_LEN as usize;
const LOADER_MAGIC_KEY: &str = "kagiroi_loader";
const BOOT_FILE0_PATH_KEY: &str = "linux_compat_boot_file0_path";
const BOOT_FILE0_LEN_KEY: &str = "linux_compat_boot_file0_len";

unsafe extern "C" {
    static __kernel_image_end: u8;
}

fn read_spec_hash_loader(loader_buf: &[u8], out: &mut [u8]) -> Option<usize> {
    let raw = loader_kv_value(loader_buf, "spec_hash")?;
    let hex = parse_hex64_value(raw)?;
    let to_copy = core::cmp::min(out.len(), hex.len());
    out[..to_copy].copy_from_slice(&hex[..to_copy]);
    Some(to_copy)
}

fn parse_hex64_value(raw: &[u8]) -> Option<[u8; 64]> {
    let raw = trim_ascii(raw);
    let mut hex = [0u8; 64];
    let mut n = 0usize;
    for &b in raw {
        if !is_hex(b) {
            return None;
        }
        if n >= hex.len() {
            return None;
        }
        hex[n] = b;
        n += 1;
    }
    if n == hex.len() { Some(hex) } else { None }
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let mut start = 0usize;
    let mut end = bytes.len();
    while start < end && bytes[start] <= b' ' {
        start += 1;
    }
    while end > start && bytes[end - 1] <= b' ' {
        end -= 1;
    }
    &bytes[start..end]
}

fn loader_kv_value<'a>(buf: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let key_bytes = key.as_bytes();
    let mut i = 0usize;
    while i < buf.len() {
        while i < buf.len() && (buf[i] == 0 || buf[i] == b'\n' || buf[i] == b'\r') {
            i += 1;
        }
        if i >= buf.len() {
            break;
        }
        let start = i;
        while i < buf.len() && buf[i] != 0 && buf[i] != b'\n' && buf[i] != b'\r' {
            i += 1;
        }
        let line = &buf[start..i];
        if line.len() > key_bytes.len()
            && line.starts_with(key_bytes)
            && line[key_bytes.len()] == b'='
        {
            return Some(&line[key_bytes.len() + 1..]);
        }
        i += 1;
    }
    None
}

fn loader_present(buf: &[u8]) -> bool {
    loader_flag_enabled(buf, LOADER_MAGIC_KEY) || loader_flag_enabled(buf, "KAGIROI_LOADER")
}

fn loader_flag_enabled(buf: &[u8], key: &str) -> bool {
    let Some(raw) = loader_kv_value(buf, key) else {
        return false;
    };
    let val = trim_ascii(raw);
    matches!(val, b"1" | b"true" | b"on" | b"yes")
}

fn parse_decimal_usize(raw: &[u8]) -> Option<usize> {
    let raw = trim_ascii(raw);
    if raw.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for &b in raw {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(value)
}

fn spec_hash_loader_phys() -> u64 {
    let end = unsafe { &__kernel_image_end as *const u8 as u64 };
    let loader = align_up(end, crate::arch::aarch64::SPEC_HASH_LOADER_ALIGN);
    let reserve_end = end + crate::arch::aarch64::SPEC_HASH_LOADER_RESERVE;
    let loader_end = loader + crate::arch::aarch64::SPEC_HASH_LOADER_LEN;
    if loader_end > reserve_end {
        serial_println!(
            "{}",
            BootchkSpecError {
                id: "spec_hash_loader",
                reason: "reserve_conflict",
                expected_hash: "n/a",
                got_hash: "n/a",
                fw_cfg_present: false,
            }
        );
        serial_println!(
            "[FWCFG][ERROR] loader reserve too small end=0x{:x} reserve_end=0x{:x}",
            loader_end,
            reserve_end
        );
        panic!("spec_hash loader reserve too small");
    }
    loader
}

fn linux_compat_boot_file0_phys() -> u64 {
    align_up(
        spec_hash_loader_phys().saturating_add(crate::arch::aarch64::SPEC_HASH_LOADER_LEN),
        crate::arch::aarch64::LINUX_COMPAT_BOOT_FILE0_ALIGN,
    )
}

fn align_up(value: u64, align: u64) -> u64 {
    let mask = align - 1;
    (value + mask) & !mask
}

fn read_loader_buf() -> [u8; SPEC_HASH_LOADER_LEN] {
    let mut buf = [0u8; SPEC_HASH_LOADER_LEN];
    let base = crate::arch::aarch64::phys_to_virt(spec_hash_loader_phys()) as *const u8;
    for (i, slot) in buf.iter_mut().enumerate() {
        unsafe {
            *slot = core::ptr::read_volatile(base.add(i));
        }
    }
    buf
}

fn read_loader_kv_into(buf: &[u8], key: &str, out: &mut [u8]) -> Option<usize> {
    let raw = loader_kv_value(buf, key)?;
    let value = trim_ascii(raw);
    let to_copy = core::cmp::min(value.len(), out.len());
    out[..to_copy].copy_from_slice(&value[..to_copy]);
    Some(to_copy)
}

fn copy_linux_compat_boot_file0_data(out: &mut [u8]) {
    let base = crate::arch::aarch64::phys_to_virt(linux_compat_boot_file0_phys()) as *const u8;
    for (i, slot) in out.iter_mut().enumerate() {
        unsafe {
            *slot = core::ptr::read_volatile(base.add(i));
        }
    }
}

fn read_linux_compat_boot_file0_data(loader_buf: &[u8], out: &mut [u8]) -> Option<usize> {
    let len = parse_decimal_usize(loader_kv_value(loader_buf, BOOT_FILE0_LEN_KEY)?)?;
    if !(1..=LINUX_COMPAT_BOOT_FILE0_MAX_LEN).contains(&len) {
        return None;
    }
    let to_copy = len.min(out.len());
    copy_linux_compat_boot_file0_data(&mut out[..to_copy]);
    Some(to_copy)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn read_linux_compat_boot_file0() -> Option<(String, Vec<u8>)> {
    let loader_buf = read_loader_buf();
    if !loader_present(&loader_buf) {
        return None;
    }

    // Keep the existing path and length field widths for the boot file.
    let raw_path = trim_ascii(loader_kv_value(&loader_buf, BOOT_FILE0_PATH_KEY)?);
    let path = core::str::from_utf8(trim_ascii(&raw_path[..raw_path.len().min(256)]))
        .ok()
        .filter(|path| {
            path.starts_with('/')
                && !path.contains('\0')
                && !path.split('/').any(|part| part == "..")
        });
    let Some(path) = path else {
        serial_println!("[LINUX][BOOTFILE] reject file0 reason=invalid_path");
        return None;
    };

    let Some(raw_len) = loader_kv_value(&loader_buf, BOOT_FILE0_LEN_KEY) else {
        serial_println!("[LINUX][BOOTFILE] reject path={} reason=missing_len", path);
        return None;
    };
    let raw_len = trim_ascii(raw_len);
    let Some(len) = parse_decimal_usize(&raw_len[..raw_len.len().min(32)]) else {
        serial_println!("[LINUX][BOOTFILE] reject path={} reason=invalid_len", path);
        return None;
    };
    if !(1..=LINUX_COMPAT_BOOT_FILE0_MAX_LEN).contains(&len) {
        serial_println!(
            "[LINUX][BOOTFILE] reject path={} reason=len_out_of_range bytes={}",
            path,
            len
        );
        return None;
    }

    // The old data read also checked the full length field before copying.
    if raw_len.len() > 32
        && parse_decimal_usize(raw_len)
            .is_none_or(|full| !(len..=LINUX_COMPAT_BOOT_FILE0_MAX_LEN).contains(&full))
    {
        serial_println!("[LINUX][BOOTFILE] reject path={} reason=missing_data", path);
        return None;
    }
    let mut data = vec![0; len];
    copy_linux_compat_boot_file0_data(&mut data);
    Some((String::from(path), data))
}

/// Read fw_cfg file content into `out` (returns bytes written).
/// Returns `None` if the file is not found.
pub fn read_fw_cfg_file(name: &str, out: &mut [u8]) -> Option<usize> {
    let loader_buf = read_loader_buf();
    if !loader_present(&loader_buf) {
        return None;
    }
    let (flag, alias) = match name {
        "opt/kagiroi/spec_hash" | "kagiroi/spec_hash" => {
            return read_spec_hash_loader(&loader_buf, out);
        }
        "opt/kagiroi/iommu_on" | "kagiroi/iommu_on" => ("iommu_on", "opt/kagiroi/iommu_on"),
        "opt/kagiroi/iommu_backend_virtio" | "kagiroi/iommu_backend_virtio" => {
            ("iommu_backend_virtio", "opt/kagiroi/iommu_backend_virtio")
        }
        "opt/kagiroi/linux_compat_boot_file0_path" | "kagiroi/linux_compat_boot_file0_path" => {
            return read_loader_kv_into(&loader_buf, BOOT_FILE0_PATH_KEY, out);
        }
        "opt/kagiroi/linux_compat_boot_file0_len" | "kagiroi/linux_compat_boot_file0_len" => {
            return read_loader_kv_into(&loader_buf, BOOT_FILE0_LEN_KEY, out);
        }
        "opt/kagiroi/linux_compat_boot_file0_data" | "kagiroi/linux_compat_boot_file0_data" => {
            return read_linux_compat_boot_file0_data(&loader_buf, out);
        }
        #[cfg(feature = "aarch64-live-kernel")]
        "opt/kagiroi/live_key" => return read_loader_kv_into(&loader_buf, "live_key", out),
        "opt/kagiroi/fido_probe" => return read_loader_kv_into(&loader_buf, "fido_probe", out),
        "opt/kagiroi/fido_transport" => {
            return read_loader_kv_into(&loader_buf, "fido_transport", out);
        }
        "opt/kagiroi/unix_epoch_seconds" | "kagiroi/unix_epoch_seconds" => {
            return read_loader_kv_into(&loader_buf, "unix_epoch_seconds", out);
        }
        _ => return None,
    };
    if !loader_flag_enabled(&loader_buf, flag) && !loader_flag_enabled(&loader_buf, alias) {
        return None;
    }
    if let Some(byte) = out.first_mut() {
        *byte = b'1';
    }
    Some(1.min(out.len()))
}
