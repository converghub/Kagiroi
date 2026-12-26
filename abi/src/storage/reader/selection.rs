//! Explicit, isolated development selection. Only a fixed scalar function
//! compiled into the service is eligible. A record carries digests, never
//! executable bytes, a destination address, a credential or a capability.
use sha2::{Digest, Sha256};

pub const NAME: &[u8] = b"\xfeKREAD01";
pub const MIN_READS: u64 = 8;
pub const NOT_READY: u32 = 607;
/// The guest lab's second candidate, next(offset, remaining) = remaining.
pub const MODULE:&[u8]=b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7f\x03\x02\x01\0\x07\x08\x01\x04next\0\0\x0a\x06\x01\x04\0\x20\x01\x0b";

pub fn module_digest() -> [u8; 32] {
    Sha256::digest(MODULE).into()
}

fn tag_ok(tag: &[u8; 16]) -> bool {
    tag.iter().all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'))
}
pub fn canary_name(tag: [u8; 16]) -> [u8; 23] {
    let mut name = *b"reader-0000000000000000";
    name[7..].copy_from_slice(&tag);
    name
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub keep: bool,
    pub expected: u64,
    pub tag: [u8; 16],
}
impl Request {
    pub fn parse(command: &[u8]) -> Option<Self> {
        let mut words = core::str::from_utf8(command).ok()?.split(' ');
        let keep = match words.next()? {
            "keep" => true,
            "retire" => false,
            _ => return None,
        };
        let number = words.next()?;
        let tag = words.next()?.as_bytes().try_into().ok()?;
        if words.next().is_some()
            || !tag_ok(&tag)
            || !number.bytes().all(|b| b.is_ascii_digit())
            || (number.len() > 1 && number.starts_with('0'))
        {
            return None;
        }
        Some(Self {
            keep,
            expected: number.parse().ok()?,
            tag,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub enabled: bool,
    /// Epoch to adopt on the next boot. A retained image reserves the
    /// intervening even epoch for a possible rollback before shutdown.
    pub generation: u64,
    pub tag: [u8; 16],
    pub revision: u64,
    pub payload: [u8; 32],
    pub images: [[u8; 32]; 2],
    pub reads: u64,
    pub request_seq: u64,
}

impl Selection {
    pub const SIZE: usize = 192;
    pub fn valid(self) -> bool {
        tag_ok(&self.tag)
            && self.revision != 0
            && self.payload != [0; 32]
            && (2..u64::MAX).contains(&self.generation)
            && self.generation % 2 == u64::from(self.enabled)
            && self.images[0] != self.images[1]
            && !self.images.contains(&[0; 32])
            && self.reads >= MIN_READS
            && (1..u64::MAX).contains(&self.request_seq)
    }
    pub fn encode(self) -> Option<[u8; Self::SIZE]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::SIZE];
        b[..8].copy_from_slice(b"KGRSEL01");
        b[8] = u8::from(self.enabled);
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..40].copy_from_slice(&self.tag);
        b[40..48].copy_from_slice(&self.revision.to_le_bytes());
        b[48..80].copy_from_slice(&self.payload);
        b[80..112].copy_from_slice(&self.images[0]);
        b[112..144].copy_from_slice(&self.images[1]);
        b[144..176].copy_from_slice(&module_digest());
        b[176..184].copy_from_slice(&self.reads.to_le_bytes());
        b[184..].copy_from_slice(&self.request_seq.to_le_bytes());
        Some(b)
    }
    pub fn decode(raw: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = raw.try_into().ok()?;
        if &b[..8] != b"KGRSEL01"
            || b[8] > 1
            || b[9..16] != [0; 7]
            || b[144..176] != module_digest()
        {
            return None;
        }
        let n = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let row = Self {
            enabled: b[8] == 1,
            generation: n(16),
            tag: b[24..40].try_into().ok()?,
            revision: n(40),
            payload: b[48..80].try_into().ok()?,
            images: [b[80..112].try_into().ok()?, b[112..144].try_into().ok()?],
            reads: n(176),
            request_seq: n(184),
        };
        row.valid().then_some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_is_explicit_and_has_no_loader_argument() {
        let q = Request::parse(b"keep 1 00ddaa7722119988").unwrap();
        assert!(q.keep);
        assert_eq!(&canary_name(q.tag), b"reader-00ddaa7722119988");
        assert!(!Request::parse(b"retire 3 00ddaa7722119988").unwrap().keep);
        for bad in [
            "keep",
            "keep 1",
            "keep 1 a",
            "undo 1 00ddaa7722119988",
            "keep +1 00ddaa7722119988",
            "keep 01 00ddaa7722119988",
            "keep 1 00DDAA7722119988",
            "keep 1 00ddaa7722119988 2",
        ] {
            assert!(Request::parse(bad.as_bytes()).is_none())
        }
    }
    #[test]
    fn only_the_known_policy_can_be_restored_with_its_own_successor_epoch() {
        let row = Selection {
            enabled: true,
            generation: 3,
            tag: *b"0123456789abcdef",
            revision: 1,
            payload: [4; 32],
            images: [[1; 32], [2; 32]],
            reads: 8,
            request_seq: 37,
        };
        let raw = row.encode().unwrap();
        assert_eq!(Selection::decode(&raw), Some(row));
        for i in 0..raw.len() {
            assert_eq!(Selection::decode(&raw[..i]), None);
        }
        for i in [0, 8, 10, 16, 24, 40, 144, 175] {
            let mut bad = raw;
            bad[i] ^= if i == 24 { 0x80 } else { 1 };
            assert_eq!(Selection::decode(&bad), None, "{i}");
        }
        for bad in [
            Selection { reads: 7, ..row },
            Selection {
                generation: u64::MAX,
                ..row
            },
            Selection {
                images: [[2; 32]; 2],
                ..row
            },
            Selection {
                request_seq: 0,
                ..row
            },
        ] {
            assert!(bad.encode().is_none());
        }
        let retired = Selection {
            enabled: false,
            generation: 4,
            ..row
        };
        assert_eq!(Selection::decode(&retired.encode().unwrap()), Some(retired));
        let mut other = raw;
        other[24] ^= 1; // still a valid hex digit, but a different canary
        assert_ne!(Selection::decode(&other).unwrap().tag, row.tag);
    }
}
