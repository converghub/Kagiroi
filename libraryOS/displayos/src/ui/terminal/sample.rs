//! The sample the shell's `ansi` command writes, and the check that the
//! terminal kept it: every character of it in the colors its escape
//! sequences ask for. The check reads the terminal's lines, not pixels, so
//! it holds on any renderer. Pure, so host tests include it by path.

use super::ansi::{Pen, Sgr};
use super::lines::Cell;
use alloc::vec::Vec;

/// Each of the sixteen colors by name, bold, backgrounds, colors of the 256
/// and of their own (words written with semicolons and with colons, then
/// grounds: the cube, the grays and a ramp of hues), and sequences the
/// terminal takes out of the text (between the brackets of the last line,
/// which shows them empty).
pub const SAMPLE: &str = match core::str::from_utf8(&SAMPLE_BYTES) {
    Ok(sample) => sample,
    Err(_) => panic!("the sample is ASCII"),
};

/// The sample's lines of the sixteen colors and bold.
const SIXTEEN: &str = concat!(
    "ansi sample: colors, bold, backgrounds, 256, 24-bit; the brackets stay empty\n",
    "normal  \x1b[30mblack\x1b[0m \x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[33myellow\x1b[0m ",
    "\x1b[34mblue\x1b[0m \x1b[35mmagenta\x1b[0m \x1b[36mcyan\x1b[0m \x1b[37mwhite\x1b[0m\n",
    "bright  \x1b[90mblack\x1b[0m \x1b[91mred\x1b[0m \x1b[92mgreen\x1b[0m \x1b[93myellow\x1b[0m ",
    "\x1b[94mblue\x1b[0m \x1b[95mmagenta\x1b[0m \x1b[96mcyan\x1b[0m \x1b[97mwhite\x1b[0m\n",
    "bold    \x1b[1mink\x1b[0m \x1b[1;31mred\x1b[22m red\x1b[0m  on \x1b[41m red \x1b[0m ",
    "\x1b[42m green \x1b[0m \x1b[44;37m blue \x1b[0m  256: \x1b[38;5;9mred\x1b[39m\n",
);

/// Words in colors of the 256 and of their own. Each orange is 208 of the
/// 256, written another way: with colons, and as the color of its own that
/// 208 is (with semicolons, with colons and a color space, with colons).
const WORDS: &str = concat!(
    "256     \x1b[38;5;208morange\x1b[39m \x1b[38;5;135mviolet\x1b[39m ",
    "\x1b[38;5;30mteal\x1b[39m \x1b[38;5;244mgray\x1b[39m  colons: ",
    "\x1b[38:5:208morange\x1b[39m \x1b[48:5:24m deep \x1b[49m\n",
    "24-bit  \x1b[38;2;255;135;0morange\x1b[39m \x1b[38:2::255:135:0morange\x1b[39m ",
    "\x1b[38:2:255:135:0morange\x1b[39m  \x1b[38;2;200;60;120mrose\x1b[39m ",
    "\x1b[48;2;0;95;135m sea \x1b[49m\n",
);

/// The sample's last line.
/// The marks a cell can carry besides its colors. Italic is read and not
/// drawn: a cell has no bit left for it.
const MARKS: &str = concat!(
    "marks   \x1b[4munder\x1b[24m \x1b[7mreverse\x1b[27m \x1b[9mthrough\x1b[29m ",
    "\x1b[2mfaint\x1b[22m \x1b[1;4;31mall\x1b[0m  \x1b[3mitalic\x1b[23m (not drawn)\n",
);

const DROPPED: &str = "dropped [\x1b[2K\x1b[?25l\x1b]0;title\x07\x1b(B\x1b[5C]\n";

const SAMPLE_LEN: usize = {
    let mut scratch = [0; 8192];
    let len = write_sample(&mut scratch);
    assert!(len <= 8192);
    len
};

const SAMPLE_BYTES: [u8; SAMPLE_LEN] = {
    let mut bytes = [0; SAMPLE_LEN];
    write_sample(&mut bytes);
    bytes
};

/// Writes the sample into `out` as far as it fits and returns its length.
/// The grounds of the 256 are written by count, one sequence for each.
const fn write_sample(out: &mut [u8]) -> usize {
    let mut w = Writer { out, len: 0 };
    w.text(SIXTEEN);
    w.text(WORDS);
    w.text(MARKS);
    // The cube: green down the rows, red across the blocks, blue within.
    let mut g = 0;
    while g < 6 {
        w.text(if g == 0 { "cube    " } else { "        " });
        let mut r = 0;
        while r < 6 {
            if r > 0 {
                w.text(" ");
            }
            let mut b = 0;
            while b < 6 {
                w.ground(16 + 36 * r + 6 * g + b);
                b += 1;
            }
            w.text("\x1b[49m");
            r += 1;
        }
        w.text("\n");
        g += 1;
    }
    w.text("gray    ");
    let mut gray = 0;
    while gray < 24 {
        w.ground(232 + gray);
        gray += 1;
    }
    w.text("\x1b[49m\n");
    // Hues of their own: red to yellow, green, cyan, blue, magenta and
    // back, ten steps each.
    w.text("ramp    ");
    let mut step = 0;
    while step < 60 {
        let t = (step % 10 * 255 / 10) as u8;
        w.ground_of_its_own(match step / 10 {
            0 => [255, t, 0],
            1 => [255 - t, 255, 0],
            2 => [0, 255, t],
            3 => [0, 255 - t, 255],
            4 => [t, 0, 255],
            _ => [255, 0, 255 - t],
        });
        step += 1;
    }
    w.text("\x1b[49m\n");
    w.text(DROPPED);
    w.len
}

/// Bytes written at compile time; what does not fit is counted only.
struct Writer<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    const fn text(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if self.len < self.out.len() {
                self.out[self.len] = bytes[i];
            }
            self.len += 1;
            i += 1;
        }
    }

    const fn number(&mut self, n: u8) {
        let digits = [b'0' + n / 100, b'0' + n / 10 % 10, b'0' + n % 10];
        let from = if n >= 100 {
            0
        } else if n >= 10 {
            1
        } else {
            2
        };
        let mut i = from;
        while i < 3 {
            if self.len < self.out.len() {
                self.out[self.len] = digits[i];
            }
            self.len += 1;
            i += 1;
        }
    }

    /// A space on the ground of color `n` of the 256.
    const fn ground(&mut self, n: u8) {
        self.text("\x1b[48;5;");
        self.number(n);
        self.text("m ");
    }

    /// A space on a ground of its own.
    const fn ground_of_its_own(&mut self, [r, g, b]: [u8; 3]) {
        self.text("\x1b[48;2;");
        self.number(r);
        self.text(";");
        self.number(g);
        self.text(";");
        self.number(b);
        self.text("m ");
    }
}

/// What the sample's text is, line by line: each character and the pen it
/// is written in.
pub fn sample_lines() -> Vec<Vec<(char, Pen)>> {
    let mut sgr = Sgr::new();
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for byte in SAMPLE.bytes() {
        if sgr.take(byte) {
            continue;
        }
        if byte == b'\n' {
            lines.push(core::mem::take(&mut line));
        } else {
            line.push((char::from(byte), sgr.pen));
        }
    }
    lines
}

/// What the check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleCheck {
    /// Every character of the sample, in its colors: this many cells.
    Kept(usize),
    /// No line reads as the sample's first.
    NotFound,
    /// The first difference: the sample's line and column, what the sample
    /// asks for there and what the terminal has (`None`: the line ends).
    Differs {
        line: usize,
        col: usize,
        want: (char, Pen),
        got: Option<(char, Pen)>,
    },
}

/// Finds the newest copy of the sample among `lines` (the oldest first) and
/// compares it, cell by cell.
pub fn check_sample(lines: &[&[Cell]]) -> SampleCheck {
    let want = sample_lines();
    let head: Vec<char> = want[0].iter().map(|(ch, _)| *ch).collect();
    let Some(start) = lines
        .iter()
        .rposition(|line| line.iter().map(|cell| cell.ch).eq(head.iter().copied()))
    else {
        return SampleCheck::NotFound;
    };
    let mut cells = 0;
    for (i, wanted) in want.iter().enumerate() {
        let got: &[Cell] = lines.get(start + i).copied().unwrap_or(&[]);
        for (col, want) in wanted.iter().enumerate() {
            let have = got.get(col).map(|cell| (cell.ch, cell.pen()));
            if have != Some(*want) {
                return SampleCheck::Differs {
                    line: i,
                    col,
                    want: *want,
                    got: have,
                };
            }
        }
        if let Some(extra) = got.get(wanted.len()) {
            return SampleCheck::Differs {
                line: i,
                col: wanted.len(),
                want: ('\n', Pen::PLAIN),
                got: Some((extra.ch, extra.pen())),
            };
        }
        cells += wanted.len();
    }
    SampleCheck::Kept(cells)
}
