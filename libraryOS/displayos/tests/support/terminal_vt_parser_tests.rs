//! The reader of control sequences: what it hands on for text, controls,
//! CSI, ESC and OSC, across writes cut anywhere, and what it gives up.

use crate::vt::{Csi, MAX_OSC, MAX_PARAMS, Parser, Perform, STRING_LIMIT, Skip};

/// Everything the parser handed on, as words.
#[derive(Default)]
struct Log(Vec<String>);

impl Perform for Log {
    fn print(&mut self, ch: char) {
        match self.0.last_mut() {
            Some(last) if last.starts_with('"') => last.push(ch),
            _ => self.0.push(format!("\"{ch}")),
        }
    }
    fn execute(&mut self, control: u8) {
        self.0.push(format!("C{control:02x}"));
    }
    fn csi(&mut self, csi: &Csi<'_>) {
        let params: Vec<String> = csi
            .params
            .values()
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if csi.params.is_part(i) {
                    format!(":{v}")
                } else {
                    format!("{v}")
                }
            })
            .collect();
        self.0.push(format!(
            "CSI{}{}{}{}",
            if csi.private == 0 {
                String::new()
            } else {
                (csi.private as char).to_string()
            },
            params.join(","),
            String::from_utf8_lossy(csi.intermediates),
            csi.final_byte as char
        ));
    }
    fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
        self.0.push(format!(
            "ESC{}{}",
            String::from_utf8_lossy(intermediates),
            final_byte as char
        ));
    }
    fn osc(&mut self, data: &[u8], cut: bool) {
        self.0.push(format!(
            "OSC{}{}",
            String::from_utf8_lossy(data),
            if cut { "…" } else { "" }
        ));
    }
    fn skipped(&mut self, what: Skip) {
        self.0.push(format!("{what:?}"));
    }
}

fn read(bytes: &[u8]) -> Vec<String> {
    let mut parser = Parser::new();
    let mut log = Log::default();
    parser.advance(&mut log, bytes);
    log.0
}

/// The same bytes read in every way they can be cut in two: the result
/// does not depend on where a write ended.
fn read_cut_anywhere(bytes: &[u8]) -> Vec<String> {
    let whole = read(bytes);
    for cut in 0..=bytes.len() {
        let mut parser = Parser::new();
        let mut log = Log::default();
        parser.advance(&mut log, &bytes[..cut]);
        parser.advance(&mut log, &bytes[cut..]);
        assert_eq!(log.0, whole, "cut at {cut} of {bytes:?}");
    }
    whole
}

#[test]
fn text_and_controls_are_handed_on_as_they_come() {
    assert_eq!(
        read_cut_anywhere(b"ab\r\ncd\x07\x08\t"),
        ["\"ab", "C0d", "C0a", "\"cd", "C07", "C08", "C09"]
    );
    // DEL is not text and not a control the terminal acts on.
    assert_eq!(read(b"a\x7fb"), ["\"ab"]);
}

#[test]
fn utf8_is_read_whole_across_writes() {
    let text = "日本語 é 🙂";
    assert_eq!(read_cut_anywhere(text.as_bytes()), [format!("\"{text}")]);
}

#[test]
fn bytes_that_are_not_utf8_become_replacement_characters() {
    // A continuation byte alone, a start byte cut short by ASCII, a byte
    // no character starts with, and an overlong form.
    assert_eq!(
        read(b"a\x80b\xe3\x81c\xffd\xc0\xaf"),
        [
            "\"a",
            "BadUtf8",
            "\"\u{FFFD}b",
            "BadUtf8",
            "\"\u{FFFD}c",
            "BadUtf8",
            "\"\u{FFFD}d",
            "BadUtf8",
            "\"\u{FFFD}",
            "BadUtf8",
            "\"\u{FFFD}",
        ]
    );
    // A surrogate written in UTF-8 is not a character.
    assert_eq!(read(b"\xed\xa0\x80"), ["BadUtf8", "\"\u{FFFD}"]);
}

#[test]
fn csi_keeps_its_parameters_marker_and_intermediates() {
    assert_eq!(
        read_cut_anywhere(b"\x1b[1;2H\x1b[?1049h\x1b[>c\x1b[!p\x1b[ q\x1b[m"),
        ["CSI1,2H", "CSI?1049h", "CSI>c", "CSI!p", "CSI q", "CSIm"]
    );
    // Empty parameters count, and stay 0.
    assert_eq!(read(b"\x1b[;5H"), ["CSI0,5H"]);
    // Colons make parts of the parameter before them.
    assert_eq!(read(b"\x1b[38:2::10:20:30m"), ["CSI38,:2,:0,:10,:20,:30m"]);
}

#[test]
fn numbers_past_65535_stay_at_65535() {
    assert_eq!(read(b"\x1b[99999999;1H"), ["CSI65535,1H"]);
}

#[test]
fn too_many_parameters_or_intermediates_are_not_acted_on() {
    let many = format!("\x1b[{}m", vec!["1"; MAX_PARAMS + 1].join(";"));
    assert_eq!(read(many.as_bytes()), ["TooLong"]);
    let most = format!("\x1b[{}m", vec!["1"; MAX_PARAMS].join(";"));
    assert_eq!(read(most.as_bytes()).len(), 1);
    assert!(read(most.as_bytes())[0].starts_with("CSI1,"));
    assert_eq!(read(b"\x1b[1!!!pX"), ["TooLong", "\"X"]);
    assert_eq!(read(b"\x1b(((BX"), ["TooLong", "\"X"]);
}

#[test]
fn a_malformed_csi_is_read_to_its_end_and_left_out() {
    // A private marker after a digit, a digit after an intermediate.
    assert_eq!(read(b"\x1b[1?hX"), ["Malformed", "\"X"]);
    assert_eq!(read(b"\x1b[ 1qX"), ["Malformed", "\"X"]);
}

#[test]
fn controls_inside_a_sequence_act_at_once() {
    assert_eq!(read(b"\x1b[1\n2H"), ["C0a", "CSI12H"]);
    assert_eq!(read(b"\x1b\x08c"), ["C08", "ESCc"]);
}

#[test]
fn can_and_sub_give_a_sequence_up_and_esc_starts_another() {
    assert_eq!(read(b"\x1b[12\x18A"), ["Cancelled", "\"A"]);
    assert_eq!(read(b"\x1b[12\x1aA"), ["Cancelled", "\"A"]);
    assert_eq!(read(b"\x1b[12\x1b[3A"), ["CSI3A"]);
    // Outside a sequence they are nothing.
    assert_eq!(read(b"a\x18b"), ["\"ab"]);
}

#[test]
fn a_byte_that_is_not_ascii_ends_a_sequence_and_is_text() {
    assert_eq!(read("\x1b[1あ".as_bytes()), ["Cancelled", "\"あ"]);
    assert_eq!(read("\x1bé".as_bytes()), ["Cancelled", "\"é"]);
}

#[test]
fn esc_sequences_keep_their_intermediates() {
    assert_eq!(
        read_cut_anywhere(b"\x1b7\x1b8\x1b(0\x1b)B\x1b#8\x1bc"),
        ["ESC7", "ESC8", "ESC(0", "ESC)B", "ESC#8", "ESCc"]
    );
}

#[test]
fn osc_ends_with_bel_or_st() {
    assert_eq!(
        read_cut_anywhere("\x1b]0;題名\x07x\x1b]2;two\x1b\\y".as_bytes()),
        ["OSC0;題名", "\"x", "OSC2;two", "\"y"]
    );
    // ESC followed by anything else also ends it, and begins a sequence.
    assert_eq!(read(b"\x1b]0;t\x1b[1mX"), ["OSC0;t", "CSI1m", "\"X"]);
    // Controls inside are left out.
    assert_eq!(read(b"\x1b]0;a\nb\x07"), ["OSC0;ab"]);
}

#[test]
fn a_long_osc_is_kept_up_to_its_bound_and_marked_cut() {
    let mut bytes = b"\x1b]0;".to_vec();
    bytes.extend(std::iter::repeat_n(b'a', MAX_OSC * 2));
    bytes.extend_from_slice(b"\x07z");
    let log = read(&bytes);
    assert_eq!(log.len(), 2);
    assert!(log[0].ends_with('…'));
    assert_eq!(log[0].len(), "OSC".len() + MAX_OSC + '…'.len_utf8());
    assert_eq!(log[1], "\"z");
}

#[test]
fn a_string_that_never_ends_is_given_up_and_text_shows_again() {
    let mut bytes = b"\x1bPq".to_vec();
    bytes.extend(std::iter::repeat_n(b'#', STRING_LIMIT + 10));
    bytes.extend_from_slice(b"shown");
    let log = read(&bytes);
    assert_eq!(log[0], "Unended");
    assert!(log.last().unwrap().ends_with("shown"));
    // The byte past the limit is the last one the string takes: `0`, `;`
    // and the x's make one more than the limit.
    let mut bytes = b"\x1b]0;".to_vec();
    bytes.extend(std::iter::repeat_n(b'x', STRING_LIMIT - 1));
    bytes.push(b'!');
    assert_eq!(read(&bytes), ["Unended", "\"!"]);
}

#[test]
fn dcs_sos_pm_and_apc_are_read_to_their_end_and_left_out() {
    assert_eq!(
        read_cut_anywhere(b"a\x1bP1$qm\x1b\\b\x1b_apc\x1b\\c\x1b^pm\x1b\\d\x1bXsos\x1b\\e"),
        [
            "\"a", "Dcs", "\"b", "String", "\"c", "String", "\"d", "String", "\"e"
        ]
    );
}

#[test]
fn whatever_comes_the_parser_goes_on_and_reads_text_again() {
    // A fixed run of bytes from a simple generator: no panic, and after
    // CAN and some text the parser reads text again.
    let mut seed = 0x1234_5678u32;
    let mut parser = Parser::new();
    let mut log = Log::default();
    for round in 0..200 {
        let mut bytes = Vec::new();
        for _ in 0..512 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let byte = (seed >> 16) as u8;
            // Lean on the bytes sequences are made of.
            bytes.push(match byte % 4 {
                0 => 0x1B,
                1 => b"[];?0123456789:mHP\\\x07"[usize::from(byte) % 20],
                _ => byte,
            });
        }
        parser.advance(&mut log, &bytes);
        log.0.clear();
        parser.advance(&mut log, b"\x18\x1b\\ok");
        assert_eq!(
            log.0.last().map(String::as_str),
            Some("\"ok"),
            "round {round}"
        );
        assert!(parser.is_ground());
        log.0.clear();
    }
}
