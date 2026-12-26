#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(include_str!("blend_aarch64.S"));
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(include_str!("blend_candidate.S"));
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(include_str!("blend_proposal.S"));
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" {
    fn dawn_blend_channel_exact(bg: u8, fg: u8, alpha: u8) -> u8;
    fn dawn_blend_channel_scheduled(bg: u8, fg: u8, alpha: u8) -> u8;
    fn dawn_blend_channel_proposed(bg: u8, fg: u8, alpha: u8) -> u8;
    static dawn_blend_channel_proposed_end: u8;
    static dawn_blend_channel_exact_end: u8;
    static dawn_blend_channel_scheduled_end: u8;
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn loaded_blend_id(proposed: bool) -> Option<alloc::string::String> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"kagiroi.dawn.blend.trial.v1\0");
    for (start, end) in [
        (
            dawn_blend_channel_exact as *const u8,
            &raw const dawn_blend_channel_exact_end,
        ),
        if proposed {
            (
                dawn_blend_channel_proposed as *const u8,
                &raw const dawn_blend_channel_proposed_end,
            )
        } else {
            (
                dawn_blend_channel_scheduled as *const u8,
                &raw const dawn_blend_channel_scheduled_end,
            )
        },
    ] {
        let size = (end as usize).checked_sub(start as usize)?;
        if !(4..=128).contains(&size) || !size.is_multiple_of(4) || !start.addr().is_multiple_of(4)
        {
            return None;
        }
        // Both labels delimit the same immutable, readable RX section in this image.
        let code = unsafe { core::slice::from_raw_parts(start, size) };
        h.update((start.addr() as u64).to_le_bytes());
        h.update((size as u64).to_le_bytes());
        h.update(code);
    }
    Some(alloc::format!("{:x}", h.finalize()))
}
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
#[used]
static mut DAWN_LOAD_RECEIPT: ioos::kex::load_receipt::LoadReceipt =
    ioos::kex::load_receipt::LoadReceipt::EMPTY;
#[cfg(all(not(target_arch = "aarch64"), target_os = "none"))]
pub(crate) fn loaded_blend_id(_proposed: bool) -> Option<alloc::string::String> {
    None
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn call_witness(proposed: bool, nonce: &str) -> Option<alloc::string::String> {
    use sha2::{Digest, Sha256};
    if nonce.len() != 12 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let input = Sha256::digest(nonce.as_bytes());
    let f = if proposed {
        dawn_blend_channel_proposed
    } else {
        dawn_blend_channel_scheduled
    };
    // Loader writes the one initial data slot before entry and never updates it.
    #[cfg(not(feature = "resident-images"))]
    let receipt = unsafe { core::ptr::read_volatile(&raw const DAWN_LOAD_RECEIPT) };
    let pid = kagiroi_rt::process::getpid().ok()?;
    let end = if proposed {
        &raw const dawn_blend_channel_proposed_end
    } else {
        &raw const dawn_blend_channel_scheduled_end
    };
    let len = (end as usize).checked_sub(f as usize)?;
    #[cfg(feature = "resident-images")]
    let receipt = crate::runtime::r#loop::resident::loaded(pid, f as usize as u64, len as u64)?;
    if !(4..=128).contains(&len)
        || !len.is_multiple_of(4)
        || !receipt.covers(pid, f as usize as u64, len as u64)
    {
        return None;
    }
    use core::fmt::Write;
    let mut signed = alloc::string::String::new();
    for byte in receipt.signed_digest {
        write!(&mut signed, "{byte:02x}").ok()?;
    }
    let mut h = Sha256::new();
    for a in 0..=255u8 {
        let b = input[usize::from(a) % 32];
        let fg = input[(usize::from(a) + 13) % 32];
        // This is the same statically linked leaf used by the glyph renderer.
        let actual = unsafe { core::hint::black_box(f)(b, fg, a) };
        h.update([actual]);
    }
    Some(alloc::format!(
        "call nonce={} entry={} bytes={} calls=256 output={:x} signed={} pid={} generation={} rx={},{},{} perms={}",
        nonce,
        f as usize,
        len,
        h.finalize(),
        signed,
        pid,
        receipt.spawn_seq,
        receipt.base,
        receipt.file_bytes,
        receipt.memory_bytes,
        receipt.perm
    ))
}
#[cfg(all(not(target_arch = "aarch64"), target_os = "none"))]
pub(crate) fn call_witness(_proposed: bool, _nonce: &str) -> Option<alloc::string::String> {
    None
}

/// Identify the immutable statically linked leaf selected for a development
/// session. The default Rust product is inlined and has no single leaf entry.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn session_leaf(style: usize) -> Option<(usize, usize, [u8; 32])> {
    use sha2::{Digest, Sha256};
    let (start, end) = match style {
        1 => (
            dawn_blend_channel_exact as *const u8,
            &raw const dawn_blend_channel_exact_end,
        ),
        5 => (
            dawn_blend_channel_proposed as *const u8,
            &raw const dawn_blend_channel_proposed_end,
        ),
        _ => return None,
    };
    let size = (end as usize).checked_sub(start as usize)?;
    if !(4..=128).contains(&size) || !size.is_multiple_of(4) {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(start, size) };
    Some((start.addr(), size, Sha256::digest(bytes).into()))
}
#[cfg(all(not(target_arch = "aarch64"), target_os = "none"))]
pub(crate) fn session_leaf(_style: usize) -> Option<(usize, usize, [u8; 32])> {
    None
}

// These are total functions on byte channels, linked into the same image as
// their callers. The two bits independently select an exact quotient and a
// transparent/opaque fast path. No instructions are installed at run time.
#[inline(always)]
pub(super) fn blend<const STYLE: usize>(bg: [u8; 3], fg: [u8; 3], alpha: u8) -> u32 {
    if STYLE & 2 != 0 {
        if alpha == 0 {
            return u32::from_be_bytes([255, bg[0], bg[1], bg[2]]);
        }
        if alpha == 255 {
            return u32::from_be_bytes([255, fg[0], fg[1], fg[2]]);
        }
    }
    let channel = |b: u8, f: u8| {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if STYLE == 5 {
            return unsafe { dawn_blend_channel_proposed(b, f, alpha) };
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if STYLE == 4 {
            // The generated leaf has the same three byte arguments and return ABI.
            return unsafe { dawn_blend_channel_scheduled(b, f, alpha) };
        }
        if STYLE & 1 != 0 {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            // The linked leaf takes and returns plain byte values and touches no memory.
            return unsafe { dawn_blend_channel_exact(b, f, alpha) };
        }
        let a = u16::from(alpha);
        let n = u16::from(b) * (255 - a) + u16::from(f) * a + 127;
        if STYLE & 1 == 0 {
            (n / 255) as u8
        } else {
            let t = n + 1;
            ((t + (t >> 8)) >> 8) as u8
        }
    };
    u32::from_be_bytes([
        255,
        channel(bg[0], fg[0]),
        channel(bg[1], fg[1]),
        channel(bg[2], fg[2]),
    ])
}
