//! Linux credential input and presentation formats. The types returned by
//! these decoders are requests, never authority to mutate a subject.

use core::fmt;

pub const NR_CAPGET: u64 = 90;
pub const NR_CAPSET: u64 = 91;
pub const NR_UNSHARE: u64 = 97;
pub const CLONE_NEWUSER: u64 = 0x1000_0000;

pub const NR_SETRESUID: u64 = 147;
pub const NR_SETRESGID: u64 = 149;

pub type IdUpdate = [Option<u32>; 3];

pub fn decode_setres(words: [u32; 3]) -> IdUpdate {
    words.map(|id| (id != u32::MAX).then_some(id))
}

/// Canonical native identity update, separate from Linux's -1 sentinel.
pub fn encode_id_update(ids: IdUpdate) -> (u64, [u64; 3]) {
    let mask = ids
        .iter()
        .enumerate()
        .fold(0, |mask, (i, id)| mask | (u64::from(id.is_some()) << i));
    (mask, ids.map(|id| u64::from(id.unwrap_or(0))))
}

pub fn decode_id_update(mask: u64, values: [u64; 3]) -> Option<IdUpdate> {
    if mask > 0b111 {
        return None;
    }
    let mut ids = [None; 3];
    for (i, value) in values.into_iter().enumerate() {
        if mask & (1 << i) != 0 {
            let id = u32::try_from(value).ok()?;
            if id == u32::MAX {
                return None;
            }
            ids[i] = Some(id);
        } else if value != 0 {
            return None;
        }
    }
    Some(ids)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapFile {
    Uid,
    Gid,
    Setgroups,
}

impl MapFile {
    pub fn at_self(path: &[u8]) -> Option<Self> {
        match path {
            b"/proc/self/uid_map" => Some(Self::Uid),
            b"/proc/self/gid_map" => Some(Self::Gid),
            b"/proc/self/setgroups" => Some(Self::Setgroups),
            _ => None,
        }
    }
}

/// The currently supported Linux map is one interval of length one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub inside: u32,
    pub parent: u32,
}

impl Mapping {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        if !line
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b' ' | b'\t'))
        {
            return None;
        }
        let line = core::str::from_utf8(line).ok()?;
        let mut parts = line.split_ascii_whitespace();
        let inside: u32 = parts.next()?.parse().ok()?;
        let parent: u32 = parts.next()?.parse().ok()?;
        let count: u32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || count != 1 || inside == u32::MAX || parent == u32::MAX {
            return None;
        }
        Some(Self { inside, parent })
    }
}

pub enum MapWrite {
    Groups(bool),
    Map(Mapping),
}

impl MapWrite {
    pub fn parse(file: MapFile, bytes: &[u8]) -> Option<Self> {
        if file != MapFile::Setgroups {
            return Some(Self::Map(Mapping::parse(bytes)?));
        }
        match bytes.strip_suffix(b"\n").unwrap_or(bytes) {
            b"allow" => Some(Self::Groups(true)),
            b"deny" => Some(Self::Groups(false)),
            _ => None,
        }
    }

    pub fn words(&self) -> (u64, u64) {
        match self {
            Self::Groups(allow) => (1, u64::from(*allow)),
            Self::Map(mapping) => (2, mapping_word(*mapping)),
        }
    }

    pub fn from_words(form: u64, value: u64) -> Option<Self> {
        match (form, value) {
            (1, 0 | 1) => Some(Self::Groups(value == 1)),
            (2, value) => mapping_from_word(value).map(Self::Map),
            _ => None,
        }
    }
}

fn mapping_word(map: Mapping) -> u64 {
    u64::from(map.inside) | (u64::from(map.parent) << 32)
}

fn mapping_from_word(word: u64) -> Option<Mapping> {
    let inside = word as u32;
    let parent = (word >> 32) as u32;
    (inside != u32::MAX && parent != u32::MAX).then_some(Mapping { inside, parent })
}

pub const MAP_READ_MAX_BYTES: usize = 33;
pub const MAP_WRITE_MAX_BYTES: usize = 4095;

pub enum MapRead {
    Groups(bool),
    Identity,
    Map(Option<Mapping>),
}

impl MapRead {
    pub fn words(&self) -> (u64, u64) {
        match self {
            Self::Map(None) => (0, 0),
            Self::Groups(allow) => (1, u64::from(*allow)),
            Self::Map(Some(mapping)) => (2, mapping_word(*mapping)),
            Self::Identity => (3, 0),
        }
    }

    pub fn from_words(form: u64, value: u64) -> Option<Self> {
        match (form, value) {
            (0, 0) => Some(Self::Map(None)),
            (1, 0 | 1) => Some(Self::Groups(value == 1)),
            (2, value) => mapping_from_word(value).map(|map| Self::Map(Some(map))),
            (3, 0) => Some(Self::Identity),
            _ => None,
        }
    }

    pub fn presentation_size(&self) -> usize {
        match self {
            Self::Map(None) => 0,
            Self::Groups(true) => 6,
            Self::Groups(false) => 5,
            Self::Map(Some(_)) | Self::Identity => MAP_READ_MAX_BYTES,
        }
    }

    pub fn render(self, to: &mut impl fmt::Write) -> fmt::Result {
        let mut rows = |inside, parent, count| writeln!(to, "{inside:10} {parent:10} {count:10}");
        match self {
            Self::Groups(enabled) => to.write_str(if enabled { "allow\n" } else { "deny\n" }),
            Self::Identity => rows(0, 0, u32::MAX),
            Self::Map(Some(m)) => rows(m.inside, m.parent, 1),
            Self::Map(None) => Ok(()),
        }
    }
}

pub const CAPABILITY_VERSION: u32 = 0x2008_0522;

pub fn decode_capability_words(bytes: &[u8; 24]) -> [u64; 3] {
    core::array::from_fn(|i| {
        let lo = u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        let hi = u32::from_le_bytes(bytes[12 + i * 4..16 + i * 4].try_into().unwrap());
        u64::from(lo) | (u64::from(hi) << 32)
    })
}

pub fn encode_capability_words(words: [u64; 3]) -> [u8; 24] {
    let mut bytes = [0; 24];
    for (i, word) in words.into_iter().enumerate() {
        let wire = word.to_le_bytes();
        bytes[i * 4..i * 4 + 4].copy_from_slice(&wire[..4]);
        bytes[12 + i * 4..16 + i * 4].copy_from_slice(&wire[4..]);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_update_distinguishes_an_unchanged_slot_from_id_zero() {
        let requested = [Some(0), None, Some(1000)];
        let (mask, words) = encode_id_update(requested);
        assert_eq!((mask, words), (5, [0, 0, 1000]));
        assert_eq!(decode_id_update(mask, words), Some(requested));
        assert_eq!(decode_id_update(8, words), None);
        assert_eq!(decode_id_update(mask, [0, 7, 1000]), None);
        assert_eq!(decode_id_update(mask, [0, 0, u64::from(u32::MAX)]), None);
        assert_eq!(decode_id_update(mask, [0, 0, 1 << 32]), None);
    }

    #[test]
    fn namespace_map_facts_preserve_max_width_and_empty_rows() {
        for (view, rendered) in [
            (MapRead::Map(None), ""),
            (MapRead::Groups(false), "deny\n"),
            (MapRead::Groups(true), "allow\n"),
            (MapRead::Identity, "         0          0 4294967295\n"),
            (
                MapRead::Map(Some(Mapping {
                    inside: 4_294_967_294,
                    parent: 43,
                })),
                "4294967294         43          1\n",
            ),
        ] {
            let size = view.presentation_size();
            let (form, value) = view.words();
            let mut text = std::string::String::new();
            MapRead::from_words(form, value)
                .unwrap()
                .render(&mut text)
                .unwrap();
            assert_eq!(text, rendered);
            assert_eq!(size, text.len());
        }
        assert!(MapRead::from_words(1, 2).is_none());
        assert!(MapRead::from_words(2, u64::MAX).is_none());
        assert!(MapRead::from_words(3, 1).is_none());
    }

    #[test]
    fn map_write_wire_preserves_only_typed_updates() {
        for (file, text, words) in [
            (MapFile::Uid, &b"0\t1500 1\n"[..], (2, 1500 << 32)),
            (MapFile::Gid, &b"42 1200 1"[..], (2, (1200 << 32) | 42)),
            (MapFile::Setgroups, &b"deny\n"[..], (1, 0)),
        ] {
            assert_eq!(MapWrite::parse(file, text).unwrap().words(), words);
            assert_eq!(
                MapWrite::from_words(words.0, words.1).unwrap().words(),
                words
            );
        }
        assert!(MapWrite::from_words(0, 0).is_none());
        assert!(MapWrite::from_words(1, 2).is_none());
        assert!(MapWrite::from_words(2, u64::MAX).is_none());
    }

    #[test]
    fn capability_words_keep_high_and_low_halves_in_the_correct_field() {
        let fields = [0x10_0000_0001, 0x20_0000_0002, 0x40_0000_0004];
        let mut expected = [0; 24];
        expected[0] = 1;
        expected[4] = 2;
        expected[8] = 4;
        expected[12] = 0x10;
        expected[16] = 0x20;
        expected[20] = 0x40;
        assert_eq!(encode_capability_words(fields), expected);
        assert_eq!(decode_capability_words(&expected), fields);
    }
}
