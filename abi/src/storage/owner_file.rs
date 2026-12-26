//! Opaque records private to the desktop owner's authenticated application store.
//! The public file opcodes cannot address these names. The primary disk's raw
//! block boundary already protects their data and both recovery planes.

pub const SAVE: u32 = 0x105;
pub const LOAD: u32 = 0x106;
pub const CHUNK_BYTES: usize = 3072;
pub const MAX_BYTES: usize = 64 * 1024;
const PREFIX: &[u8] = b"\xffKOWNER1";
pub const NAME_BYTES: usize = 10;
pub const MANIFEST: [u8; NAME_BYTES] = *b"\xffKOWNER1MM";

pub fn chunk_name(bank: u8, index: usize) -> Option<[u8; NAME_BYTES]> {
    if bank > 1 || index >= MAX_BYTES.div_ceil(CHUNK_BYTES) {
        return None;
    }
    let mut name = MANIFEST;
    name[8] = b'A' + bank;
    name[9] = b'A' + index as u8;
    Some(name)
}

pub fn permitted_name(private: bool, name: &[u8]) -> bool {
    let reserved =
        matches!(name.first(), Some(0xfe | 0xff)) && name.get(1..8) == Some(&PREFIX[1..]);
    if !private {
        return !reserved;
    }
    if !reserved || name.len() != NAME_BYTES {
        return false;
    }
    name[8..] == MANIFEST[8..]
        || (name.len() == NAME_BYTES
            && matches!(name[8], b'A' | b'B')
            && (b'A'..b'A' + MAX_BYTES.div_ceil(CHUNK_BYTES) as u8).contains(&name[9]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_and_private_names_are_disjoint_for_both_banks() {
        for bank in 0..2 {
            for index in 0..MAX_BYTES.div_ceil(CHUNK_BYTES) {
                let n = chunk_name(bank, index).unwrap();
                assert!(permitted_name(true, &n));
                assert!(!permitted_name(false, &n));
            }
        }
        assert!(permitted_name(true, &MANIFEST));
        assert!(!permitted_name(false, &MANIFEST));
        assert!(!permitted_name(true, b"memo"));
        assert!(!permitted_name(false, b"\xffKOWNER1unknown"));
        assert!(chunk_name(2, 0).is_none());
        assert!(chunk_name(1, MAX_BYTES.div_ceil(CHUNK_BYTES)).is_none());
    }
}
