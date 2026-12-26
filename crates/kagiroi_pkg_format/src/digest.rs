//! SHA-256 の値と、その書き方。
//!
//! 説明書きや世代の中では `sha256:<小文字の 16 進 64 文字>` と書く。置き場のフォルダーの
//! 名前では `/` や `:` を避けて `sha256-<16 進>` と書く。前に算法の名前を付けるのは、
//! 後で別の算法を足すときに、同じ欄で見分けられるようにするため。
use alloc::string::String;
use core::fmt;
use sha2::{Digest as _, Sha256};

/// SHA-256 の値 32 バイト。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256Digest(pub [u8; 32]);

impl Sha256Digest {
    /// 説明書きや世代の中で使う前置き。
    pub const TEXT_PREFIX: &'static str = "sha256:";
    /// 置き場のフォルダーの名前で使う前置き。
    pub const STORE_PREFIX: &'static str = "sha256-";

    /// バイト列の SHA-256。
    pub fn of(bytes: &[u8]) -> Self {
        let mut out = [0u8; 32];
        out.copy_from_slice(&Sha256::digest(bytes));
        Self(out)
    }

    /// 小文字の 16 進 64 文字。
    pub fn to_hex(&self) -> String {
        hex_lower(&self.0)
    }

    /// `sha256:<16 進>`。
    pub fn to_text(&self) -> String {
        let mut out = String::from(Self::TEXT_PREFIX);
        out.push_str(&self.to_hex());
        out
    }

    /// `sha256-<16 進>`（置き場のフォルダーの名前）。
    pub fn to_store_name(&self) -> String {
        let mut out = String::from(Self::STORE_PREFIX);
        out.push_str(&self.to_hex());
        out
    }

    /// `sha256:<16 進>` を読む。大文字の 16 進は断る（書き方を 1 つにするため）。
    pub fn parse_text(text: &str) -> Option<Self> {
        Self::parse_hex(text.strip_prefix(Self::TEXT_PREFIX)?)
    }

    /// `sha256-<16 進>` を読む。
    pub fn parse_store_name(text: &str) -> Option<Self> {
        Self::parse_hex(text.strip_prefix(Self::STORE_PREFIX)?)
    }

    /// 小文字の 16 進 64 文字を読む。
    pub fn parse_hex(text: &str) -> Option<Self> {
        let mut out = [0u8; 32];
        decode_hex_lower(text, &mut out).then_some(Self(out))
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_text())
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_text())
    }
}

/// 小文字の 16 進に書く。
pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 小文字の 16 進を、長さがちょうど `out` に合うときだけ読む。
pub fn decode_hex_lower(text: &str, out: &mut [u8]) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != out.len() * 2 {
        return false;
    }
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        }
    }
    for (slot, pair) in out.iter_mut().zip(bytes.chunks_exact(2)) {
        let (Some(hi), Some(lo)) = (nibble(pair[0]), nibble(pair[1])) else {
            return false;
        };
        *slot = (hi << 4) | lo;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_store_names_round_trip_and_reject_other_spellings() {
        let digest = Sha256Digest::of(b"abc");
        assert_eq!(
            digest.to_text(),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(Sha256Digest::parse_text(&digest.to_text()), Some(digest));
        assert_eq!(
            Sha256Digest::parse_store_name(&digest.to_store_name()),
            Some(digest)
        );
        let upper = digest
            .to_text()
            .to_uppercase()
            .replace("SHA256:", "sha256:");
        assert_eq!(Sha256Digest::parse_text(&upper), None);
        assert_eq!(Sha256Digest::parse_text(&digest.to_hex()), None);
        assert_eq!(Sha256Digest::parse_text("sha256:abcd"), None);
    }
}
