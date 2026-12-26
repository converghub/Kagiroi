/// Keep serial logs ASCII-readable and strip control-byte pollution.
/// - Preserve printable ASCII and line-feed (`\n`)
/// - Replace everything else (including NUL/CR/TAB and non-ASCII) with `?`
#[inline]
pub const fn sanitize_ascii_byte(byte: u8) -> u8 {
    match byte {
        b'\n' | 0x20..=0x7E => byte,
        _ => b'?',
    }
}

/// Emit sanitized bytes in caller-provided chunks to avoid heap allocation.
pub fn for_each_sanitized_ascii_chunk(
    input: &[u8],
    scratch: &mut [u8],
    mut emit: impl FnMut(&[u8]),
) {
    if input.is_empty() || scratch.is_empty() {
        return;
    }

    let mut len = 0usize;
    for &raw in input {
        scratch[len] = sanitize_ascii_byte(raw);
        len += 1;
        if len == scratch.len() {
            emit(&scratch[..len]);
            len = 0;
        }
    }
    if len != 0 {
        emit(&scratch[..len]);
    }
}

/// Format without heap allocation, coalescing formatter fragments into bounded
/// serial writes. Sanitization and every byte (including the final newline)
/// are preserved. The caller owns routing within each emitted chunk.
pub fn format_sanitized_ascii_chunks(
    args: core::fmt::Arguments<'_>,
    newline: bool,
    emit: impl FnMut(&[u8]),
) -> core::fmt::Result {
    use core::fmt::Write;
    struct Buffered<F: FnMut(&[u8])> {
        bytes: [u8; 256],
        len: usize,
        emit: F,
    }
    impl<F: FnMut(&[u8])> Buffered<F> {
        fn flush(&mut self) {
            if self.len != 0 {
                (self.emit)(&self.bytes[..self.len]);
                self.len = 0;
            }
        }
    }
    impl<F: FnMut(&[u8])> Write for Buffered<F> {
        fn write_str(&mut self, value: &str) -> core::fmt::Result {
            for byte in value.bytes() {
                self.bytes[self.len] = sanitize_ascii_byte(byte);
                self.len += 1;
                if self.len == self.bytes.len() {
                    self.flush();
                }
            }
            Ok(())
        }
    }
    let mut writer = Buffered {
        bytes: [0; 256],
        len: 0,
        emit,
    };
    let result = core::fmt::write(&mut writer, args);
    // The previous println path emitted a newline even if Display returned Err.
    if newline {
        writer.write_char('\n')?;
    }
    writer.flush();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn collect(input: &[u8], scratch_len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut scratch = vec![0u8; scratch_len];
        for_each_sanitized_ascii_chunk(input, &mut scratch, |chunk| out.extend_from_slice(chunk));
        out
    }

    #[test]
    fn sanitize_ascii_byte_replaces_controls_and_non_ascii() {
        assert_eq!(sanitize_ascii_byte(0x00), b'?');
        assert_eq!(sanitize_ascii_byte(0x1B), b'?');
        assert_eq!(sanitize_ascii_byte(0x7F), b'?');
        assert_eq!(sanitize_ascii_byte(0x80), b'?');
    }

    #[test]
    fn sanitize_ascii_byte_preserves_newline_only() {
        assert_eq!(sanitize_ascii_byte(b'\n'), b'\n');
        assert_eq!(sanitize_ascii_byte(b'\r'), b'?');
        assert_eq!(sanitize_ascii_byte(b'\t'), b'?');
    }

    #[test]
    fn sanitize_ascii_byte_replaces_other_control_bytes() {
        for raw in 0x00u8..=0x1F {
            if matches!(raw, b'\n' | b'\r' | b'\t') {
                continue;
            }
            assert_eq!(sanitize_ascii_byte(raw), b'?');
        }
        assert_eq!(sanitize_ascii_byte(0x7F), b'?');
    }

    #[test]
    fn sanitize_ascii_byte_preserves_printable_ascii_range() {
        for raw in 0x20u8..=0x7E {
            assert_eq!(sanitize_ascii_byte(raw), raw);
        }
    }

    #[test]
    fn for_each_sanitized_ascii_chunk_sanitizes_nul_and_controls() {
        let input = b"[STORAGEOS]\0boot\x1f\x80done";
        let out = collect(input, 5);
        assert_eq!(out, b"[STORAGEOS]?boot??done");
    }

    #[test]
    fn for_each_sanitized_ascii_chunk_emits_nothing_on_empty_input() {
        let out = collect(b"", 8);
        assert!(out.is_empty());
    }
    #[test]
    fn formatted_fragments_are_coalesced_without_changing_sanitized_bytes() {
        struct Fragments;
        impl core::fmt::Display for Fragments {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                for _ in 0..80 {
                    f.write_str("trace=1 ")?;
                }
                Ok(())
            }
        }
        let mut chunks = Vec::new();
        format_sanitized_ascii_chunks(format_args!("{}", Fragments), true, |bytes| {
            chunks.push(bytes.to_vec())
        })
        .unwrap();
        assert_eq!(chunks.len(), 3); // 81 previous fragment writes -> 3 bounded writes.
        assert_eq!(
            chunks.concat(),
            ["trace=1 ".repeat(80).as_bytes(), b"\n"].concat()
        );
        assert!(
            chunks
                .iter()
                .all(|chunk| !chunk.is_empty() && chunk.len() <= 256)
        );
    }

    #[test]
    fn formatted_boundary_unicode_and_controls_keep_exact_sanitization() {
        for len in [0, 1, 255, 256, 257, 511, 512, 1024] {
            let value = "x".repeat(len) + "\0\r\t日本語";
            for newline in [false, true] {
                let mut actual = Vec::new();
                format_sanitized_ascii_chunks(format_args!("{}", value), newline, |bytes| {
                    actual.extend_from_slice(bytes)
                })
                .unwrap();
                let mut expected = collect(value.as_bytes(), 256);
                if newline {
                    expected.push(b'\n');
                }
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn formatter_error_flushes_partial_bytes_and_preserves_println_newline() {
        struct Fails;
        impl core::fmt::Display for Fails {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("partial")?;
                Err(core::fmt::Error)
            }
        }
        let mut out = Vec::new();
        assert!(
            format_sanitized_ascii_chunks(format_args!("{}", Fails), true, |bytes| out
                .extend_from_slice(bytes))
            .is_err()
        );
        assert_eq!(out, b"partial\n");
    }
}
