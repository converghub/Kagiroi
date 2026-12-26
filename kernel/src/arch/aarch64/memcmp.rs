//! Freestanding AArch64 byte comparison for normal kernel memory.

/// Compare the first `len` unsigned bytes, returning the first difference.
/// The word path requires aligned inputs and never crosses the supplied range.
/// Inputs at differing alignments use byte loads throughout.
///
/// # Safety
/// Both ranges must be readable for `len` bytes.
#[unsafe(naked)]
#[cfg_attr(target_os = "none", unsafe(export_name = "memcmp"))]
unsafe extern "C" fn compare(_left: *const u8, _right: *const u8, _len: usize) -> i32 {
    core::arch::naked_asm!(
        r#"
        cbz x2, 2f
        cmp x0, x1
        b.eq 2f
        eor x3, x0, x1
        tst x3, #7
        b.ne 8f
    4:
        tst x0, #7
        b.eq 5f
        ldrb w3, [x0], #1
        ldrb w4, [x1], #1
        subs w5, w3, w4
        b.ne 3f
        subs x2, x2, #1
        b.ne 4b
        b 2f
    5:
        cmp x2, #16
        b.lo 6f
        ldp x3, x4, [x0]
        ldp x5, x6, [x1]
        cmp x3, x5
        ccmp x4, x6, #0, eq
        b.ne 8f
        add x0, x0, #16
        add x1, x1, #16
        sub x2, x2, #16
        b 5b
    6:
        tbz x2, #3, 7f
        ldr x3, [x0]
        ldr x4, [x1]
        cmp x3, x4
        b.ne 8f
        add x0, x0, #8
        add x1, x1, #8
        sub x2, x2, #8
    7:
        cbz x2, 2f
    8:
        ldrb w3, [x0], #1
        ldrb w4, [x1], #1
        subs w5, w3, w4
        b.ne 3f
        subs x2, x2, #1
        b.ne 8b
    2:
        mov w0, wzr
        ret
    3:
        mov w0, w5
        ret
    "#
    );
}

#[cfg(test)]
mod tests {
    use super::compare;

    #[test]
    fn every_alignment_and_mismatch_preserves_unsigned_byte_order() {
        let a = [0xd9u8; 144];
        let mut b = a;
        for len in [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 65, 127] {
            for left in 0..8 {
                for right in 0..8 {
                    let x = &a[left..left + len];
                    let y = &mut b[right..right + len];
                    let cmp =
                        |a: &[u8], b: &[u8]| unsafe { compare(a.as_ptr(), b.as_ptr(), a.len()) };
                    assert_eq!(cmp(x, y), 0);
                    for position in 0..len {
                        y[position] = 7;
                        assert_eq!(cmp(x, y), 210);
                        assert_eq!(cmp(y, x), -210);
                        y[position] = 0xd9;
                    }
                }
            }
        }
    }
}
