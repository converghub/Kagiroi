//! Pure projection of one shell line-editor observation. No I/O, globals or
//! shell state: the caller supplies the real line buffer, cursor and query.
use abi::klog2::{
    KlogShellLineEditorV1, SHELL_LINE_EDITOR_FLAG_LINE_REDACTED, SHELL_LINE_EDITOR_FLAG_MATCH,
    SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD, SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH,
    SHELL_LINE_EDITOR_REDACTED_HASH, SHELL_LINE_EDITOR_VERSION_V1,
};

/// FNV-1a over each scalar's u32 LE bytes; identical to `ShellCommandParsed`.
pub(crate) fn hash_chars(chars: &[char]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for ch in chars {
        for byte in (*ch as u32).to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn clamp_u32(value: usize) -> u32 {
    value.min(u32::MAX as usize) as u32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SearchView {
    pub(crate) query_hash: u64,
    pub(crate) query_len: u32,
    pub(crate) line_hash: u64,
    pub(crate) line_len: u32,
    pub(crate) cursor: u32,
    pub(crate) flags: u8,
}

/// A redacted line projects to the sentinel hash with zero length and cursor.
pub(crate) fn project_view(
    query: &[char],
    line: &[char],
    cursor: usize,
    matched: bool,
    redacted: bool,
    synthetic_build: bool,
) -> SearchView {
    let mut flags = 0u8;
    if matched {
        flags |= SHELL_LINE_EDITOR_FLAG_MATCH;
    }
    if synthetic_build {
        flags |= SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD;
    }
    let (line_hash, line_len, cursor) = if redacted {
        flags |= SHELL_LINE_EDITOR_FLAG_LINE_REDACTED;
        (SHELL_LINE_EDITOR_REDACTED_HASH, 0, 0)
    } else {
        (
            hash_chars(line),
            clamp_u32(line.len()),
            clamp_u32(cursor.min(line.len())),
        )
    };
    SearchView {
        query_hash: hash_chars(query),
        query_len: clamp_u32(query.len()),
        line_hash,
        line_len,
        cursor,
        flags,
    }
}

pub(crate) fn payload(
    editor_seq: u64,
    submit_seq: u64,
    dispatch_seq: u64,
    history_len: usize,
    transition: u8,
    view: SearchView,
) -> KlogShellLineEditorV1 {
    KlogShellLineEditorV1 {
        editor_seq,
        submit_seq,
        dispatch_seq,
        line_hash: view.line_hash,
        query_hash: view.query_hash,
        line_len: view.line_len,
        cursor: view.cursor,
        query_len: view.query_len,
        history_len: clamp_u32(history_len),
        transition,
        mode: SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH,
        flags: view.flags,
        version: SHELL_LINE_EDITOR_VERSION_V1,
        reserved: 0,
    }
}
