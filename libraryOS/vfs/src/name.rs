//! One directory entry name. Paths never reach a backend: the personality
//! splits them, so `/`, `\`, drive letters and `..` are its concern alone.
use crate::error::{Error, Result};

pub const MAX_NAME_BYTES: usize = 255;

/// Bytes of one name. UTF-8 is expected and WTF-8 (unpaired surrogates from a
/// UTF-16 personality) is admitted; a backend compares bytes unless asked otherwise.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Name<'a>(&'a [u8]);

impl<'a> Name<'a> {
    /// NUL and `/` are names in no personality. Other restrictions (Windows'
    /// reserved characters and device names) are checked by that personality.
    pub fn new(bytes: &'a [u8]) -> Result<Self> {
        if bytes.is_empty() || matches!(bytes, b"." | b"..") {
            return Err(Error::InvalidName);
        }
        if bytes.len() > MAX_NAME_BYTES {
            return Err(Error::NameTooLong);
        }
        if bytes.iter().any(|byte| matches!(byte, 0 | b'/')) {
            return Err(Error::InvalidName);
        }
        Ok(Self(bytes))
    }

    pub fn bytes(self) -> &'a [u8] {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseRule {
    Sensitive,
    /// Stored as written, found regardless of case.
    InsensitivePreserving,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Normalization {
    /// Stored and compared as the bytes given.
    None,
    Nfc,
    Nfd,
}

/// How a backend stores and compares names. A personality reads this to decide
/// what it must do itself (fold case, normalize, refuse a name).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NamePolicy {
    pub case: CaseRule,
    pub normalization: Normalization,
    pub max_bytes: u16,
    /// Bytes this backend cannot store in a name, beyond NUL and `/`.
    pub forbidden: &'static [u8],
}

impl NamePolicy {
    pub const BYTES: Self = Self {
        case: CaseRule::Sensitive,
        normalization: Normalization::None,
        max_bytes: MAX_NAME_BYTES as u16,
        forbidden: &[],
    };

    pub fn admits(&self, name: Name<'_>) -> bool {
        name.bytes().len() <= self.max_bytes as usize
            && !name
                .bytes()
                .iter()
                .any(|byte| self.forbidden.contains(byte))
    }
}

/// Requested per lookup, as Windows requests it per open and Linux per directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Match {
    Exact,
    /// Admitted only by a backend that declares case-insensitive lookup.
    IgnoreCase,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_nonempty_component_without_separator_or_nul() {
        for refused in [&b""[..], b".", b"..", b"a/b", b"/", b"a\0"] {
            assert_eq!(Name::new(refused), Err(Error::InvalidName), "{refused:?}");
        }
        assert_eq!(Name::new(&[b'a'; 256]), Err(Error::NameTooLong));
        assert!(Name::new(&[b'a'; 255]).is_ok());
        // Other personalities' separators and odd bytes are plain bytes here.
        for accepted in [
            &b"..."[..],
            b"a\\b",
            b"C:",
            b" ",
            "日本語".as_bytes(),
            &[0xed, 0xa0, 0x80],
        ] {
            assert_eq!(Name::new(accepted).map(Name::bytes), Ok(accepted));
        }
    }

    #[test]
    fn a_policy_reports_what_the_personality_must_refuse() {
        let fat_like = NamePolicy {
            case: CaseRule::InsensitivePreserving,
            normalization: Normalization::None,
            max_bytes: 12,
            forbidden: b"\\:*?\"<>|",
        };
        assert!(fat_like.admits(Name::new(b"README.TXT").unwrap()));
        assert!(!fat_like.admits(Name::new(b"a:b").unwrap()));
        assert!(!fat_like.admits(Name::new(b"much-too-long.txt").unwrap()));
        assert!(NamePolicy::BYTES.admits(Name::new(b"a:b*c").unwrap()));
    }
}
