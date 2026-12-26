//! Bash `case` pattern matching for the policy tables.
//!
//! The policy only uses `*` and `?` wildcards; every other byte is literal.
//! `nocase` reproduces bash `shopt -s nocasematch` for ASCII letters.  Policy
//! loading rejects patterns with bracket expressions or escapes, so this
//! matcher never has to guess at syntax it does not implement.

/// Returns true when `pattern` uses only the wildcard syntax this matcher
/// implements.
pub fn supported(pattern: &str) -> bool {
    !pattern
        .bytes()
        .any(|byte| matches!(byte, b'[' | b']' | b'\\'))
}

fn same(left: u8, right: u8, nocase: bool) -> bool {
    if nocase {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

/// Matches `text` against a bash `case` pattern.
pub fn matches(pattern: &str, text: &[u8], nocase: bool) -> bool {
    let pattern = pattern.as_bytes();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            resume = t;
            p += 1;
        } else if p < pattern.len() && (pattern[p] == b'?' || same(pattern[p], text[t], nocase)) {
            p += 1;
            t += 1;
        } else if let Some(position) = star {
            p = position + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Matches `text` against any pattern of `patterns`.
pub fn matches_any(patterns: &[String], text: &[u8], nocase: bool) -> bool {
    patterns
        .iter()
        .any(|pattern| matches(pattern, text, nocase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_follow_bash_case_semantics() {
        assert!(matches("--*-token", b"--remote-token", false));
        assert!(!matches("--*-token", b"--token", false));
        assert!(matches("-u?*", b"-uuser", false));
        assert!(!matches("-u?*", b"-u", false));
        assert!(matches("*://*:*@*", b"https://user:pw@host/path", false));
        assert!(!matches("*://*:*@*", b"https://host/path", false));
        assert!(matches("DYLD_*", b"DYLD_INSERT_LIBRARIES", false));
        assert!(!matches("DYLD_*", b"dyld_insert", false));
        assert!(matches("*CREDENTIAL*=*", b"x_credentials_file=y", true));
        assert!(matches("*", b"", false));
        assert!(!matches("?", b"", false));
        assert!(matches("a*b*c", b"aXbYbZc", false));
        assert!(matches("*", b"*", false));
        assert!(matches("a?c", b"a*c", false));
    }

    #[test]
    fn nocase_applies_only_to_ascii_letters() {
        assert!(matches("-H", b"-h", true));
        assert!(!matches("-H", b"-h", false));
        assert!(matches("*TOKEN*", b"my_token_value", true));
        assert!(!matches("*TOKEN*", b"my_token_value", false));
    }

    #[test]
    fn unsupported_syntax_is_detected() {
        assert!(supported("--*-token-*"));
        assert!(!supported("[abc]"));
        assert!(!supported("a\\*"));
    }
}
