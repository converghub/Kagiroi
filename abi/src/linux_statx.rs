//! The arm64 Linux stat and statx UAPIs carry the same basic inode facts.
//! Private-mount replies and local stat results use the same conversion.
pub const BYTES: usize = 256;
pub const SYNC_TYPE: u32 = 0x6000;

pub fn valid_request(flags: u32, mask: u32) -> bool {
    const AT_FLAGS: u32 = 0x100 | 0x800 | 0x1000 | SYNC_TYPE;
    flags & !AT_FLAGS == 0 && flags & SYNC_TYPE != SYNC_TYPE && mask & 0x8000_0000 == 0
}

pub fn from_stat(stat: &[u8; 128]) -> [u8; BYTES] {
    let mut out = [0; BYTES];
    out[..4].copy_from_slice(&0x7ffu32.to_le_bytes()); // STATX_BASIC_STATS
    out[4..8].copy_from_slice(&stat[56..60]); // block size
    out[16..28].copy_from_slice(&stat[20..32]); // nlink, uid, gid
    out[28..30].copy_from_slice(&stat[16..18]); // mode
    out[32..40].copy_from_slice(&stat[8..16]); // inode
    out[40..48].copy_from_slice(&stat[48..56]); // size
    out[48..56].copy_from_slice(&stat[64..72]); // allocated blocks
    for (from, to) in [(72, 64), (104, 96), (88, 112)] {
        // Seconds are signed 64-bit, nanoseconds are 32-bit in statx.
        out[to..to + 12].copy_from_slice(&stat[from..from + 12]);
    }
    for (from, to) in [(32, 128), (0, 136)] {
        let dev = u64::from_le_bytes(stat[from..from + 8].try_into().unwrap());
        let major = ((dev >> 8) & 0xfff) as u32 | ((dev >> 32) as u32 & 0xffff_f000);
        let minor = (dev & 0xff) as u32 | ((dev >> 12) as u32 & 0xffff_ff00);
        out[to..to + 4].copy_from_slice(&major.to_le_bytes());
        out[to + 4..to + 8].copy_from_slice(&minor.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basic_inode_times_and_full_device_numbers_survive_conversion() {
        let mut raw = [0; 128];
        raw[..8].copy_from_slice(&0xfedc_ba98_7654_3210u64.to_le_bytes());
        raw[16..20].copy_from_slice(&0o100751u32.to_le_bytes());
        raw[20..24].copy_from_slice(&3u32.to_le_bytes());
        raw[48..56].copy_from_slice(&12345678901u64.to_le_bytes());
        for (i, pos) in [72, 88, 104].into_iter().enumerate() {
            raw[pos..pos + 8].copy_from_slice(&(-(i as i64) - 1).to_le_bytes());
            raw[pos + 8..pos + 16].copy_from_slice(&(100u64 + i as u64).to_le_bytes());
        }
        let s = from_stat(&raw);
        assert_eq!(&s[16..20], &3u32.to_le_bytes());
        assert_eq!(&s[28..30], &0o100751u16.to_le_bytes());
        assert_eq!(&s[40..48], &raw[48..56]);
        for (a, b) in [(72, 64), (88, 112), (104, 96)] {
            assert_eq!(&s[b..b + 12], &raw[a..a + 12]);
            assert_eq!(&s[b + 12..b + 16], &[0; 4]);
        }
        assert_eq!(&s[80..96], &[0; 16]); // birth time is unavailable.
        let major = u32::from_le_bytes(s[136..140].try_into().unwrap()) as u64;
        let minor = u32::from_le_bytes(s[140..144].try_into().unwrap()) as u64;
        let dev = ((major & 0xfff) << 8)
            | ((major & !0xfff) << 32)
            | (minor & 0xff)
            | ((minor & !0xff) << 12);
        assert_eq!(dev, 0xfedc_ba98_7654_3210);
        assert!(s[144..].iter().all(|x| *x == 0));
        assert!(valid_request(0x5100, 0x7ff));
        assert!(!valid_request(0x6000, 0));
        assert!(!valid_request(1, 0));
        assert!(!valid_request(0, 0x80000000));
    }
}
