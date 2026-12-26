//! Freestanding AArch64 copy for ordinary kernel memory, including early boot.

/// Copy exactly `len` bytes and return the original destination. Before
/// translation is active, or if alignment checks are enabled, use only
/// naturally aligned accesses. All paths use integer caller-saved registers.
///
/// # Safety
/// The source and destination must be valid for the supplied length and must
/// not overlap. Device memory requires its own volatile accessors.
#[unsafe(naked)]
#[cfg_attr(target_os = "none", unsafe(export_name = "memcpy"))]
unsafe extern "C" fn copy(_dst: *mut u8, _src: *const u8, _len: usize) -> *mut u8 {
    core::arch::naked_asm!(
        r#"
        mov x3, x0
        cbz x2, 9f
        orr x4, x3, x1
        tst x4, #7
        b.eq 3f
        // Normal memory permits ordinary unaligned scalar accesses under
        // this EL1 translation regime. Early boot keeps the aligned path.
        .if {kernel_mode}
        mrs x4, CurrentEL
        cmp x4, #4
        b.ne 12f
        mrs x4, SCTLR_EL1
        and x4, x4, #3
        cmp x4, #1
        b.ne 12f
        .endif
    13:
        cmp x2, #32
        b.lo 14f
        ldr x4, [x1]
        ldr x5, [x1, #8]
        ldr x6, [x1, #16]
        ldr x7, [x1, #24]
        str x4, [x3]
        str x5, [x3, #8]
        str x6, [x3, #16]
        str x7, [x3, #24]
        add x1, x1, #32
        add x3, x3, #32
        sub x2, x2, #32
        b 13b
    14:
        tbz x2, #4, 15f
        ldr x4, [x1], #8
        ldr x5, [x1], #8
        str x4, [x3], #8
        str x5, [x3], #8
    15:
        tbz x2, #3, 16f
        ldr x4, [x1], #8
        str x4, [x3], #8
    16:
        tbz x2, #2, 17f
        ldr w4, [x1], #4
        str w4, [x3], #4
    17:
        tbz x2, #1, 18f
        ldrh w4, [x1], #2
        strh w4, [x3], #2
    18:
        tbz x2, #0, 9f
        ldrb w4, [x1]
        strb w4, [x3]
        ret
    12:
        eor x4, x3, x1
        tst x4, #7
        b.eq 2f
        // Archive payloads may be word-aligned at a different offset from an
        // eight-byte-aligned frame. Use only naturally aligned word accesses.
        orr x4, x1, x3
        tst x4, #3
        b.ne 7f
    10:
        cmp x2, #16
        b.lo 11f
        ldp w4, w5, [x1]
        ldp w6, w7, [x1, #8]
        stp w4, w5, [x3]
        stp w6, w7, [x3, #8]
        add x1, x1, #16
        add x3, x3, #16
        sub x2, x2, #16
        b 10b
    11:
        cmp x2, #4
        b.lo 7f
        ldr w4, [x1], #4
        str w4, [x3], #4
        sub x2, x2, #4
        b 11b
    2:
        tst x3, #7
        b.eq 3f
        ldrb w4, [x1], #1
        strb w4, [x3], #1
        subs x2, x2, #1
        b.ne 2b
        ret
    3:
        cmp x2, #64
        b.lo 5f
    4:
        ldp x4, x5, [x1]
        ldp x6, x7, [x1, #16]
        ldp x8, x9, [x1, #32]
        ldp x10, x11, [x1, #48]
        stp x4, x5, [x3]
        stp x6, x7, [x3, #16]
        stp x8, x9, [x3, #32]
        stp x10, x11, [x3, #48]
        add x1, x1, #64
        add x3, x3, #64
        sub x2, x2, #64
        cmp x2, #64
        b.hs 4b
    5:
        tbz x2, #5, 14b
        ldp x4, x5, [x1], #16
        ldp x6, x7, [x1], #16
        stp x4, x5, [x3], #16
        stp x6, x7, [x3], #16
        b 14b
    7:
        cbz x2, 9f
    8:
        ldrb w4, [x1], #1
        strb w4, [x3], #1
        subs x2, x2, #1
        b.ne 8b
    9:
        ret
    "#,
        kernel_mode = const cfg!(target_os = "none") as u8,
    );
}

#[cfg(test)]
mod tests {
    use super::copy;

    #[test]
    fn exact_range_and_return_pointer_for_each_alignment() {
        let mut src = [0u8; 4112];
        for (i, b) in src.iter_mut().enumerate() {
            *b = (i ^ (i >> 6)) as u8;
        }
        let mut out = [0u8; 4112];
        for len in (0..=132).chain([255, 256, 257, 4095, 4096, 4097]) {
            for read in 0..8 {
                for write in 0..8 {
                    let offset = 4 + write;
                    out[..offset + len + 4].fill(0xce);
                    let dst = out[offset..].as_mut_ptr();
                    assert_eq!(unsafe { copy(dst, src[read..].as_ptr(), len) }, dst);
                    assert_eq!(&out[offset..offset + len], &src[read..read + len]);
                    assert!(out[..offset].iter().all(|&b| b == 0xce));
                    assert_eq!(&out[offset + len..offset + len + 4], &[0xce; 4]);
                }
            }
        }
    }
}
