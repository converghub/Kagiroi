//! Shared, fixed Linux terminal wire values and defaults used by the
//! standard terminal and LibOS PTYs. This is a data contract, not terminal
//! ownership or permission policy. Standard and PTY dimensions stay apart.

pub const TERMIOS_BYTES: usize = 36;
pub const WINSIZE_BYTES: usize = 8;

/// Ordinary, decoded Linux window-size fields. The wire value contains four
/// little-endian u16 words, not native padding or a display pixel policy.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowFields {
    pub rows: u16,
    pub columns: u16,
    pub horizontal_pixels: u16,
    pub vertical_pixels: u16,
}

// The retained standard-terminal state used this same C field layout.
const _: () = {
    assert!(core::mem::size_of::<WindowFields>() == WINSIZE_BYTES);
    assert!(core::mem::align_of::<WindowFields>() == core::mem::align_of::<u16>());
    assert!(core::mem::offset_of!(WindowFields, rows) == 0);
    assert!(core::mem::offset_of!(WindowFields, columns) == 2);
    assert!(core::mem::offset_of!(WindowFields, horizontal_pixels) == 4);
    assert!(core::mem::offset_of!(WindowFields, vertical_pixels) == 6);
};

impl WindowFields {
    pub const fn from_le_bytes(raw: [u8; WINSIZE_BYTES]) -> Self {
        Self {
            rows: u16::from_le_bytes([raw[0], raw[1]]),
            columns: u16::from_le_bytes([raw[2], raw[3]]),
            horizontal_pixels: u16::from_le_bytes([raw[4], raw[5]]),
            vertical_pixels: u16::from_le_bytes([raw[6], raw[7]]),
        }
    }

    pub const fn to_le_bytes(self) -> [u8; WINSIZE_BYTES] {
        let rows = self.rows.to_le_bytes();
        let columns = self.columns.to_le_bytes();
        let horizontal = self.horizontal_pixels.to_le_bytes();
        let vertical = self.vertical_pixels.to_le_bytes();
        [
            rows[0],
            rows[1],
            columns[0],
            columns[1],
            horizontal[0],
            horizontal[1],
            vertical[0],
            vertical[1],
        ]
    }

    /// Standard terminal updates retain the old row or column when the
    /// supplied value is zero. Pixels are always the supplied values.
    /// A PTY stores its requested dimensions verbatim instead.
    pub const fn standard_update(self, requested: Self) -> Self {
        Self {
            rows: if requested.rows == 0 {
                self.rows
            } else {
                requested.rows
            },
            columns: if requested.columns == 0 {
                self.columns
            } else {
                requested.columns
            },
            ..requested
        }
    }
}

/// Initial dimensions of the standard terminal, not those of a new PTY.
pub const DEFAULT_STANDARD_WINSIZE: WindowFields = WindowFields {
    rows: 25,
    columns: 80,
    horizontal_pixels: 0,
    vertical_pixels: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermiosDefaults {
    pub iflag: u32,
    pub oflag: u32,
    pub cflag: u32,
    pub lflag: u32,
    pub line: u8,
    pub cc: [u8; 19],
}

/// Canonical-mode flags and the 19 Linux control-character slots.
pub const DEFAULT_TERMIOS: TermiosDefaults = TermiosDefaults {
    iflag: 0x0000_0500,
    oflag: 0x0000_0005,
    cflag: 0x0000_00bf,
    lflag: 0x0000_8a3b,
    line: 0,
    // VINTR, VQUIT, VERASE, VKILL, VEOF, VTIME, VMIN, unused,
    // VSTART, VSTOP, VSUSP, unused, VREPRINT, VDISCARD, VWERASE,
    // VLNEXT, and the remaining three unused slots.
    cc: [
        3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
    ],
};

impl TermiosDefaults {
    /// Linux/AArch64 TCGETS layout: four little-endian words, line, and cc.
    pub const fn to_le_bytes(self) -> [u8; TERMIOS_BYTES] {
        let mut out = [0u8; TERMIOS_BYTES];
        let words = [self.iflag, self.oflag, self.cflag, self.lflag];
        let mut i = 0;
        while i < words.len() {
            let b = words[i].to_le_bytes();
            out[i * 4] = b[0];
            out[i * 4 + 1] = b[1];
            out[i * 4 + 2] = b[2];
            out[i * 4 + 3] = b[3];
            i += 1;
        }
        out[16] = self.line;
        i = 0;
        while i < self.cc.len() {
            out[17 + i] = self.cc[i];
            i += 1;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_standard_window_update_retains_only_zero_dimensions() {
        let mut expected = [25u16, 80, 0, 0];
        let mut actual = DEFAULT_STANDARD_WINSIZE;
        assert_eq!(actual.to_le_bytes(), [25, 0, 80, 0, 0, 0, 0, 0]);
        for requested in [
            [30u16, 100, 640, 480],
            [0, 132, 0, 0],
            [40, 0, 720, 400],
            [0, 0, 640, 480],
            [32, 300, 1024, 512],
            [0, 0, 0, 0],
        ] {
            let raw = core::array::from_fn(|i| requested[i / 2].to_le_bytes()[i % 2]);
            actual = actual.standard_update(WindowFields::from_le_bytes(raw));
            expected = [
                if requested[0] == 0 {
                    expected[0]
                } else {
                    requested[0]
                },
                if requested[1] == 0 {
                    expected[1]
                } else {
                    requested[1]
                },
                requested[2],
                requested[3],
            ];
            let expected_raw = core::array::from_fn(|i| expected[i / 2].to_le_bytes()[i % 2]);
            assert_eq!(actual.to_le_bytes(), expected_raw);
            // The pure wire roundtrip itself does not apply the standard-only policy.
            assert_eq!(WindowFields::from_le_bytes(raw).to_le_bytes(), raw);
        }
    }

    #[test]
    fn defaults_are_the_existing_36_linux_termios_bytes() {
        assert_eq!(
            DEFAULT_TERMIOS.to_le_bytes(),
            [
                0, 5, 0, 0, 5, 0, 0, 0, 191, 0, 0, 0, 59, 138, 0, 0, 0, 3, 28, 127, 21, 4, 0, 1, 0,
                17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
            ]
        );
    }
}
