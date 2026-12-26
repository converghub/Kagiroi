//! Canonical lexical names for private-file reservations.
//!
//! A name is not a reservation, an authority, or an object reference. Callers
//! still resolve the name in the exact mount and serialize namespace mutations
//! against reservation and publication. This module stores no payload or token.

use crate::linux_compat_ephemeral::LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1;

/// An absolute, non-root name made of complete nonempty path components.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PrivateLeafNameV1<'a>(&'a str);

impl<'a> PrivateLeafNameV1<'a> {
    /// Validate, but never normalize or resolve an alias.
    pub fn parse(path: &'a str) -> Option<Self> {
        let components = path.strip_prefix('/')?;
        if path.len() > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1
            || components.contains('\0')
            || components
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return None;
        }
        Some(Self(path))
    }

    pub fn as_str(self) -> &'a str {
        self.0
    }

    /// Enumerate prefixes in increasing depth, excluding root and the leaf.
    pub fn ancestors(self) -> impl Iterator<Item = &'a str> {
        self.0
            .match_indices('/')
            .skip(1)
            .map(move |(end, _)| &self.0[..end])
    }

    /// Component-wise prefix check only. Callers with raw names must still
    /// validate and resolve them before using a result as namespace evidence.
    pub fn is_same_or_ancestor_of(self, candidate: &str) -> bool {
        self.0 == candidate
            || candidate
                .strip_prefix(self.0)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_reject_alias_spellings_without_normalizing_them() {
        for name in [
            "", "/", "relative", "/x/", "//x", "/x//y", "/x/./y", "/x/..", "/x/\0",
        ] {
            assert!(PrivateLeafNameV1::parse(name).is_none(), "{name:?}");
        }
        for name in ["/x", "/.private", "/この/葉", "/a..b"] {
            assert!(PrivateLeafNameV1::parse(name).is_some(), "{name:?}");
        }
    }

    #[test]
    fn size_boundary_counts_bytes_including_the_first_slash() {
        let mut bytes = [b'a'; LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1 + 1];
        bytes[0] = b'/';
        let long = core::str::from_utf8(&bytes).unwrap();
        assert!(PrivateLeafNameV1::parse(long).is_none());
        assert!(PrivateLeafNameV1::parse(&long[..long.len() - 1]).is_some());
    }

    #[test]
    fn ancestors_preserve_utf8_and_never_confuse_prefix_siblings() {
        let name = PrivateLeafNameV1::parse("/甲/乙/leaf").unwrap();
        assert_eq!(name.as_str(), "/甲/乙/leaf");
        assert!(name.ancestors().eq(["/甲", "/甲/乙"]));
        assert_eq!(
            PrivateLeafNameV1::parse("/a").unwrap().ancestors().count(),
            0
        );
        assert!(name.is_same_or_ancestor_of("/甲/乙/leaf"));
        assert!(name.is_same_or_ancestor_of("/甲/乙/leaf/child"));
        assert!(!name.is_same_or_ancestor_of("/甲/乙/leaf-next"));
        assert!(!name.is_same_or_ancestor_of("/甲/乙"));
    }
}
