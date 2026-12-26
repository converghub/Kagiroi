//! What `net http` shows of an answer (pure code; the host tests include it).

use alloc::string::String;

/// The body of an HTTP answer for the terminal: after the blank line that
/// ends the headers (all of it without one), control characters other than
/// line ends shown as `?`, ending with a line end. Chunked bodies are shown
/// as they came.
pub(crate) fn http_body(answer: &[u8]) -> String {
    let start = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(0, |at| at + 4);
    let text = String::from_utf8_lossy(&answer[start..]);
    let mut out = String::with_capacity(text.len() + 1);
    for ch in text.chars() {
        match ch {
            '\n' | '\t' => out.push(ch),
            '\r' => {}
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::http_body;

    #[test]
    fn the_body_follows_the_headers_and_ends_its_line() {
        let answer = b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        assert_eq!(http_body(answer), "{\"ok\":true}\n");
        assert_eq!(
            http_body(b"HTTP/1.0 404 Not Found\r\n\r\nno\r\nsuch\x1b[2Jtool\n"),
            "no\nsuch?[2Jtool\n"
        );
        // Without the blank line (cut short), all of it.
        assert_eq!(
            http_body(b"HTTP/1.0 200 OK\r\nX: y"),
            "HTTP/1.0 200 OK\nX: y\n"
        );
        assert_eq!(http_body(b"HTTP/1.0 204 No Content\r\n\r\n"), "");
        assert_eq!(
            http_body(b"HTTP/1.0 200 OK\r\n\r\n\xff\xfe"),
            "\u{fffd}\u{fffd}\n"
        );
    }
}
