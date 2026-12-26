//! A64 subset used by the synchronous memory receiver. Recompute the
//! effective address; FAR alone may point into the middle of an access.
//! No register writeback, SIMD, exclusives or atomics with a second result.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Access {
    pub width: u64,
    pub store: bool,
    pub rt: usize,
}

/// A single scalar access to normal, little-endian, aligned memory.
/// LDAR/STLR get the stronger ordering of the serialized exchange.
pub fn decode(ins: u32, x: &[u64; 31], sp: u64, far: u64, write: bool) -> Option<Access> {
    let size = ins >> 30;
    let width = 1 << size;
    let rn = (ins >> 5 & 31) as usize;
    let base = if rn == 31 {
        if sp & 15 != 0 {
            return None;
        }
        sp
    } else {
        x[rn]
    };
    let store = ins & (1 << 22) == 0;
    if write != store || far & (width - 1) != 0 {
        return None;
    }
    let op = ins & 0x3fbf_ffff;
    let offset = if op & 0x3f80_0000 == 0x3900_0000 {
        u64::from(ins >> 10 & 4095) << size
    } else if op & 0x3fa0_0c00 == 0x3800_0000 {
        ((ins << 11) as i32 >> 23) as u64
    } else if op & 0x3fa0_0c00 == 0x3820_0800 {
        let rm = (ins >> 16 & 31) as usize;
        let r = x.get(rm).copied().unwrap_or(0);
        let extended = match ins >> 13 & 7 {
            2 => r as u32 as u64,
            3 | 7 => r,
            6 => r as i32 as u64,
            _ => return None,
        };
        extended << if ins & 4096 == 0 { 0 } else { size }
    } else if op & 0x3fbf_fc00 == 0x089f_fc00 {
        0
    } else {
        return None;
    };
    (base.wrapping_add(offset) == far).then_some(Access {
        width,
        store,
        rt: (ins & 31) as usize,
    })
}

pub fn overlaps(start: u64, len: u64, base: u64, size: u64) -> bool {
    len != 0 && start < base.saturating_add(size) && base < start.saturating_add(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_all_scalar_widths_and_both_directions() {
        let mut x = [0; 31];
        x[1] = 4096;
        x[2] = 3;
        for size in 0..4 {
            let width = 1 << size;
            for store in [true, false] {
                let flags = size << 30 | u32::from(!store) << 22;
                let ok = Some(Access {
                    width,
                    store,
                    rt: 5,
                });
                for (op, addr) in [
                    (0x3900_0c25, 4096 + 3 * width),
                    (0x3822_7825, 4096 + 3 * width),
                    (0x381f_8025, 4096 - 8),
                    (0x089f_fc25, 4096),
                ] {
                    assert_eq!(decode(op | flags, &x, 0, addr, store), ok);
                    assert_eq!(decode(op | flags, &x, 0, addr, !store), None);
                    assert_eq!(decode(op | flags, &x, 0, addr + 1, store), None);
                }
            }
        }
    }

    #[test]
    fn sign_extension_sp_zero_register_and_rejection() {
        let mut x = [0; 31];
        x[1] = 0x1000;
        x[2] = 0xffff_ffff;
        assert!(decode(0x3862_c820, &x, 0, 4095, false).is_some());
        assert_eq!(decode(0xf900_03ff, &x, 4096, 4096, true).unwrap().rt, 31);
        assert!(decode(0xf900_03ff, &x, 4104, 4104, true).is_none());
        for op in [
            0x3800_0420,
            0x3800_0c20,
            0x3822_0820,
            0x3d00_0020,
            0x3880_0020,
            0xc800_7c20,
            0xf820_0020,
            0xa900_0020,
        ] {
            assert_eq!(decode(op, &x, 0, 4096, true), None);
        }
        assert!(overlaps(1, u64::MAX, 4096, 4096));
        assert!(!overlaps(1, 4095, 4096, 4096));
        assert!(!overlaps(8192, 1, 4096, 4096));
    }
}
