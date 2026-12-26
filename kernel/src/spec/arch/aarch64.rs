use crate::serial_println;

/// Enforce `SPEC_HASH` if the host provides `opt/kagiroi/spec_hash` via QEMU fw_cfg.
///
/// - dev mode: fw_cfg missing -> allow boot (compat).
/// - "prod-like" mode: fw_cfg present -> require `generated::HAS_GENERATED==true` and hash match.
pub fn enforce_spec_hash() {
    let mut buf = [0u8; 96];
    let len = crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/spec_hash", &mut buf)
        .or_else(|| crate::iommu::fw_cfg::read_fw_cfg_file("kagiroi/spec_hash", &mut buf));

    let Some(len) = len else {
        serial_println!("[SPEC] fw_cfg spec_hash missing (dev)");
        return;
    };

    let Some(actual) = parse_hex_32(&buf[..len]) else {
        let dump_len = core::cmp::min(len, 32);
        let mut hex_buf = [0u8; 64];
        serial_println!(
            "[SPEC][ERROR] invalid spec_hash format (len={}) prefix_hex={}",
            len,
            hex_lower_bytes(&buf[..dump_len], &mut hex_buf)
        );
        panic!("spec_hash invalid");
    };

    if !crate::spec::generated::HAS_GENERATED {
        serial_println!("[SPEC][ERROR] spec_hash provided but gen/* missing -> fail-closed");
        panic!("spec_hash enforcement requires gen/*");
    }

    if actual != crate::spec::generated::SPEC_HASH {
        let mut got_buf = [0u8; 64];
        serial_println!(
            "[SPEC][ERROR] spec_hash mismatch expected={} got={}",
            crate::spec::generated::SPEC_HASH_HEX,
            hex_lower_32(&actual, &mut got_buf)
        );
        panic!("spec_hash mismatch");
    }

    serial_println!(
        "[SPEC] spec_hash ok {}",
        crate::spec::generated::SPEC_HASH_HEX
    );
}

fn parse_hex_32(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut hex = [0u8; 64];
    let mut n = 0usize;
    for &b in bytes {
        if b == 0 || b <= b' ' {
            continue;
        }
        let is_hex = matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F');
        if !is_hex {
            return None;
        }
        if n >= hex.len() {
            break;
        }
        hex[n] = b;
        n += 1;
    }
    if n != 64 {
        return None;
    }

    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = from_hex(hex[i * 2])?;
        let lo = from_hex(hex[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_lower_bytes<'a>(bytes: &[u8], out: &'a mut [u8; 64]) -> &'a str {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let n = core::cmp::min(bytes.len(), 32);
    for i in 0..n {
        let b = bytes[i];
        out[i * 2] = LUT[(b >> 4) as usize];
        out[i * 2 + 1] = LUT[(b & 0x0f) as usize];
    }
    // SAFETY: LUT is ASCII, and we only write ASCII bytes into `out`.
    unsafe { core::str::from_utf8_unchecked(&out[..n * 2]) }
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + (b - b'a')),
        b'A'..=b'F' => Some(10 + (b - b'A')),
        _ => None,
    }
}

fn hex_lower_32<'a>(bytes: &[u8; 32], out: &'a mut [u8; 64]) -> &'a str {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    for (i, &b) in bytes.iter().enumerate() {
        out[i * 2] = LUT[(b >> 4) as usize];
        out[i * 2 + 1] = LUT[(b & 0x0f) as usize];
    }
    // SAFETY: LUT is ASCII, and we only write ASCII bytes into `out`.
    unsafe { core::str::from_utf8_unchecked(out) }
}
