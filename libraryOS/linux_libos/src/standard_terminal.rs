//! Pure ordinary Linux standard-terminal metadata values.
//!
//! This is a value model of the standard terminal's existing byte contract,
//! distinct from a LibOS-created PTY. It does not own a terminal, select a
//! caller, move state between processes, or perform any terminal operation.
//! Its inputs and outputs are plain values; the existing live standard-tty
//! and PTY paths remain unchanged.

use abi::linux_termios_defaults::{DEFAULT_STANDARD_WINSIZE, DEFAULT_TERMIOS, TERMIOS_BYTES};

// Reuse the already shared four words, line and 19 control-character slots;
// these fields describe supplied values as well as the initial defaults.
pub use abi::linux_termios_defaults::{
    TermiosDefaults as TermiosFields, WINSIZE_BYTES, WindowFields,
};

/// The ordinary termios and window-size values of one standard terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Values {
    termios: [u8; TERMIOS_BYTES],
    winsize: [u8; WINSIZE_BYTES],
}

impl Values {
    /// The established standard-terminal defaults on the supported Linux
    /// wire layouts. A new PTY has its separate 24-row default.
    pub const fn initial() -> Self {
        Self {
            termios: DEFAULT_TERMIOS.to_le_bytes(),
            winsize: DEFAULT_STANDARD_WINSIZE.to_le_bytes(),
        }
    }

    /// An already supplied pair of ordinary metadata values.
    pub const fn from_wire(termios: [u8; TERMIOS_BYTES], winsize: [u8; WINSIZE_BYTES]) -> Self {
        Self { termios, winsize }
    }

    pub const fn termios(self) -> [u8; TERMIOS_BYTES] {
        self.termios
    }

    pub const fn winsize(self) -> [u8; WINSIZE_BYTES] {
        self.winsize
    }

    /// Decode the same four words, line and control-character bytes as the
    /// existing shared encoder. This is a representation for normal display
    /// and value transformation; it does not interpret or apply a setting.
    pub const fn termios_fields(self) -> TermiosFields {
        let raw = self.termios;
        let mut cc = [0u8; 19];
        let mut i = 0;
        while i < cc.len() {
            cc[i] = raw[17 + i];
            i += 1;
        }
        TermiosFields {
            iflag: u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
            oflag: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
            cflag: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
            lflag: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
            line: raw[16],
            cc,
        }
    }

    pub const fn window_fields(self) -> WindowFields {
        WindowFields::from_le_bytes(self.winsize)
    }

    /// The typed conversion uses the same original raw-value update.
    pub const fn with_termios_fields(self, fields: TermiosFields) -> Self {
        self.with_termios(fields.to_le_bytes())
    }

    /// The typed conversion uses the same established zero-dimension policy.
    pub const fn with_window_fields(self, fields: WindowFields) -> Self {
        self.with_winsize(fields.to_le_bytes())
    }

    /// A standard-terminal settings update retains the exact supplied
    /// termios bytes and does not change the window size.
    pub const fn with_termios(self, termios: [u8; TERMIOS_BYTES]) -> Self {
        Self { termios, ..self }
    }

    /// The established standard-terminal dimension update. A zero row or
    /// column retains that previous dimension; pixel fields are supplied
    /// verbatim. The existing PTY contract instead stores all size bytes.
    pub const fn with_winsize(self, winsize: [u8; WINSIZE_BYTES]) -> Self {
        let winsize = self
            .window_fields()
            .standard_update(WindowFields::from_le_bytes(winsize))
            .to_le_bytes();
        Self { winsize, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(fields: [u16; 4]) -> [u8; WINSIZE_BYTES] {
        let mut out = [0u8; WINSIZE_BYTES];
        for (at, value) in fields.into_iter().enumerate() {
            out[at * 2..at * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    #[test]
    fn ordinary_defaults_keep_standard_and_pty_dimensions_distinct() {
        let standard = Values::initial();
        assert_eq!(
            standard.termios(),
            [
                0, 5, 0, 0, 5, 0, 0, 0, 191, 0, 0, 0, 59, 138, 0, 0, 0, 3, 28, 127, 21, 4, 0, 1, 0,
                17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
            ]
        );
        assert_eq!(standard.termios(), crate::pty::default_termios());
        assert_eq!(standard.winsize(), window([25, 80, 0, 0]));
        assert_eq!(crate::pty::default_winsize(), window([24, 80, 0, 0]));
        assert_ne!(standard.winsize(), crate::pty::default_winsize());
    }

    #[test]
    fn ordinary_termios_updates_preserve_exact_bytes_and_other_values() {
        let previous = Values::initial().with_winsize(window([40, 132, 720, 480]));
        let mut requested = previous.termios();
        // Common ordinary changes: echo off, and backspace as erase.
        requested[12] &= !8;
        requested[19] = 8;
        let changed = previous.with_termios(requested);
        assert_eq!(changed.termios(), requested);
        assert_eq!(changed.winsize(), previous.winsize());
        assert_ne!(previous.termios(), requested);
        assert_eq!(previous.termios(), DEFAULT_TERMIOS.to_le_bytes());
        assert_eq!(previous.winsize(), window([40, 132, 720, 480]));
    }

    #[test]
    fn ordinary_window_sequence_matches_previous_dimension_policy() {
        // Independent field-level model of the old standard terminal, with
        // ordinary screen geometries and pixel dimensions. No candidate
        // encoding or update is used to calculate the expected values.
        let mut previous = [25u16, 80, 0, 0];
        let mut values = Values::initial();
        for requested in [
            [30, 100, 640, 480],
            [0, 132, 0, 0],
            [40, 0, 720, 400],
            [0, 0, 640, 480],
            [32, 300, 1024, 512],
            [0, 0, 0, 0],
        ] {
            let expected = [
                if requested[0] == 0 {
                    previous[0]
                } else {
                    requested[0]
                },
                if requested[1] == 0 {
                    previous[1]
                } else {
                    requested[1]
                },
                requested[2],
                requested[3],
            ];
            let old_termios = values.termios();
            let updated = values.with_winsize(window(requested));
            assert_eq!(updated.winsize(), window(expected));
            assert_eq!(updated.termios(), old_termios);
            assert_eq!(values.winsize(), window(previous));
            values = updated;
            previous = expected;
        }
        assert_eq!(values.winsize(), window([32, 300, 0, 0]));
    }

    #[test]
    fn supplied_ordinary_values_are_not_reinitialised_by_updates() {
        let mut termios = DEFAULT_TERMIOS.to_le_bytes();
        termios[12] &= !8;
        let supplied = Values::from_wire(termios, window([46, 120, 960, 720]));
        assert_eq!(supplied.termios(), termios);
        assert_eq!(supplied.winsize(), window([46, 120, 960, 720]));
        let updated = supplied.with_winsize(window([0, 144, 0, 0]));
        assert_eq!(updated.termios(), termios);
        assert_eq!(updated.winsize(), window([46, 144, 0, 0]));
    }

    #[test]
    fn ordinary_typed_defaults_match_the_existing_raw_values() {
        let values = Values::initial();
        assert_eq!(values.termios_fields(), DEFAULT_TERMIOS);
        assert_eq!(
            values.window_fields(),
            WindowFields {
                rows: 25,
                columns: 80,
                horizontal_pixels: 0,
                vertical_pixels: 0,
            }
        );
        assert_eq!(values.termios_fields().to_le_bytes(), values.termios());
        assert_eq!(values.window_fields().to_le_bytes(), values.winsize());

        let pty_raw = crate::pty::default_winsize();
        assert_eq!(pty_raw, [24, 0, 80, 0, 0, 0, 0, 0]);
        let pty_fields = WindowFields::from_le_bytes(pty_raw);
        assert_eq!(
            pty_fields,
            WindowFields {
                rows: 24,
                columns: 80,
                horizontal_pixels: 0,
                vertical_pixels: 0,
            }
        );
        assert_eq!(pty_fields.to_le_bytes(), pty_raw);
    }

    #[test]
    fn ordinary_received_termios_fields_roundtrip_and_transform_without_losing_bytes() {
        // An independently specified ordinary wire value: canonical
        // settings, adjusted input/control flags, and backspace as erase.
        let raw = [
            0, 69, 0, 0, 5, 0, 0, 0, 191, 0, 0, 128, 51, 138, 0, 0, 0, 3, 28, 8, 21, 4, 0, 1, 0,
            17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
        ];
        let values = Values::from_wire(raw, window([40, 132, 900, 600]));
        let decoded = values.termios_fields();
        assert_eq!(decoded.iflag, 0x4500);
        assert_eq!(decoded.oflag, 5);
        assert_eq!(decoded.cflag, 0x8000_00bf);
        assert_eq!(decoded.lflag, 0x8a33);
        assert_eq!(decoded.line, 0);
        assert_eq!(
            decoded.cc,
            [
                3, 28, 8, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0
            ]
        );
        assert_eq!(decoded.to_le_bytes(), raw);
        assert_eq!(values.with_termios_fields(decoded), values);

        let mut changed = decoded;
        changed.lflag |= 8; // show the typed transformation without applying it.
        changed.cc[2] = 127;
        let updated = values.with_termios_fields(changed);
        let mut expected = raw;
        expected[12] = 59;
        expected[19] = 127;
        assert_eq!(updated.termios(), expected);
        assert_eq!(updated.termios_fields(), changed);
        assert_eq!(updated.winsize(), values.winsize());
        assert_eq!(values.termios(), raw);
    }

    #[test]
    fn ordinary_window_fields_decode_wide_dimensions_and_pixel_words() {
        let fields = WindowFields {
            rows: 42,
            columns: 300,
            horizontal_pixels: 1920,
            vertical_pixels: 1080,
        };
        let raw = [42, 0, 44, 1, 128, 7, 56, 4];
        assert_eq!(fields.to_le_bytes(), raw);
        assert_eq!(WindowFields::from_le_bytes(raw), fields);
        assert_eq!(
            Values::from_wire(DEFAULT_TERMIOS.to_le_bytes(), raw).window_fields(),
            fields
        );

        // A read of a supplied zero dimension preserves it; zero-retention
        // belongs only to the existing update operation.
        let supplied = Values::from_wire(DEFAULT_TERMIOS.to_le_bytes(), window([0, 0, 800, 600]));
        assert_eq!(
            supplied.window_fields(),
            WindowFields {
                rows: 0,
                columns: 0,
                horizontal_pixels: 800,
                vertical_pixels: 600,
            }
        );
        assert_eq!(supplied.window_fields().to_le_bytes(), supplied.winsize());
    }

    #[test]
    fn ordinary_typed_window_updates_preserve_raw_zero_dimension_policy() {
        let original = Values::initial().with_winsize(window([45, 132, 800, 600]));
        let requested = WindowFields {
            rows: 0,
            columns: 140,
            horizontal_pixels: 0,
            vertical_pixels: 720,
        };
        let changed = original.with_window_fields(requested);
        assert_eq!(changed.winsize(), window([45, 140, 0, 720]));
        assert_eq!(changed, original.with_winsize(requested.to_le_bytes()));
        assert_eq!(
            changed.window_fields(),
            WindowFields {
                rows: 45,
                ..requested
            }
        );
        assert_eq!(changed.termios(), original.termios());

        let requested = WindowFields {
            rows: 60,
            columns: 0,
            horizontal_pixels: 1024,
            vertical_pixels: 0,
        };
        let changed = changed.with_window_fields(requested);
        assert_eq!(changed.winsize(), window([60, 140, 1024, 0]));
        assert_eq!(changed.termios(), original.termios());
        assert_eq!(original.winsize(), window([45, 132, 800, 600]));
    }
}

/// The console (stage STD): standard streams the spawner connected to
/// nothing, answered by the libOS as the Kernel's standard terminal was.
pub mod console {
    use abi::proc_self::{CONSOLE_DEVICE_MAX_V1, CONSOLE_ROUTE_MAX_V1, GroupRecordV1};

    pub const TCGETS: u64 = 0x5401;
    pub const TCSETS: u64 = 0x5402;
    pub const TCSETSW: u64 = 0x5403;
    pub const TCSETSF: u64 = 0x5404;
    pub const TIOCGPGRP: u64 = 0x540F;
    pub const TIOCSPGRP: u64 = 0x5410;
    pub const TIOCGWINSZ: u64 = 0x5413;
    pub const TIOCSWINSZ: u64 = 0x5414;
    pub const FIONREAD: u64 = 0x541B;
    pub const EPERM: i64 = 1;
    pub const ENXIO: i64 = 6;
    pub const EINVAL: i64 = 22;
    /// Bytes of one write the console device takes at most, before CR is
    /// added (the Kernel's UART budget of a call).
    pub const DEVICE_BUDGET: usize = 4096;
    const _: () = assert!(2 * DEVICE_BUDGET <= CONSOLE_DEVICE_MAX_V1);

    /// fstat of the console: the Kernel's standard terminal's stat.
    pub fn stat() -> [u8; abi::linux_stat::BYTES] {
        abi::linux_stat::Stat::new(0o020666, 1, 0, 1).to_le_bytes()
    }

    /// `src` with CR before every LF into `out` (twice `src` long at
    /// least): the bytes written.
    pub fn crlf(src: &[u8], out: &mut [u8]) -> usize {
        let mut n = 0;
        for &b in src {
            if b == b'\n' {
                out[n] = b'\r';
                n += 1;
            }
            out[n] = b;
            n += 1;
        }
        n
    }

    /// A write of `len` bytes, as the Kernel's standard output wrote them:
    /// pieces of at most `CONSOLE_ROUTE_MAX_V1` bytes go to the output route
    /// (`route(at, take)` answers the count taken or an error); a piece the
    /// route does not take (ENXIO) goes to the console device, at most
    /// `DEVICE_BUDGET` bytes of the write in all (`device(at, take)` writes
    /// them, CR before LF, and answers a count or an error). The count
    /// written, or the first error when nothing was.
    pub fn write(
        len: usize,
        mut route: impl FnMut(usize, usize) -> i64,
        mut device: impl FnMut(usize, usize) -> i64,
    ) -> i64 {
        let (mut done, mut to_device) = (0usize, 0usize);
        let partial = |done: usize, errno: i64| if done == 0 { errno } else { done as i64 };
        while done < len {
            let take = (len - done).min(CONSOLE_ROUTE_MAX_V1);
            let ret = route(done, take);
            if ret > 0 {
                done += (ret as usize).min(take);
                continue;
            }
            if ret != -ENXIO {
                return partial(done, ret.min(0));
            }
            let part = take.min(DEVICE_BUDGET - to_device);
            if part == 0 {
                break;
            }
            let ret = device(done, part);
            if ret < 0 {
                return partial(done, ret);
            }
            done += part;
            to_device += part;
            if part < take {
                break;
            }
        }
        done as i64
    }

    /// TIOCSPGRP of `requested` by a caller with ids `own`, as the Kernel's
    /// terminal answered it: `Ok(true)` makes the caller lead a group of its
    /// own id (`GROUP_LEAD_V1`), `Ok(false)` keeps its group.
    pub fn set_group(requested: i32, own: GroupRecordV1) -> Result<bool, i64> {
        if requested <= 0 {
            Err(-EINVAL)
        } else if requested as u32 == own.id {
            Ok(true)
        } else if requested as u32 == own.pgrp {
            Ok(false)
        } else {
            Err(-EPERM)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::vec::Vec;

        const ENXIO_: i64 = -ENXIO;
        const EAGAIN: i64 = -11;
        const EFAULT: i64 = -14;

        /// The Kernel's former `write_stdout_routed` over a model of its
        /// output: `push(bytes)` takes a record or not, `explicit` binding.
        fn previous(
            data: &[u8],
            explicit: bool,
            push: &mut dyn FnMut(&[u8]) -> bool,
            uart: &mut Vec<u8>,
        ) -> i64 {
            let max = if explicit { 2048 } else { 4096 };
            let (mut copied, mut uart_written) = (0usize, 0usize);
            while copied < data.len() {
                let take = max.min(data.len() - copied);
                let chunk = &data[copied..copied + take];
                if push(chunk) {
                    copied += take;
                    continue;
                }
                if explicit {
                    return if copied > 0 { copied as i64 } else { EAGAIN };
                }
                let budget = 4096 - uart_written;
                if budget == 0 {
                    return copied as i64;
                }
                let uart_take = take.min(budget);
                for &b in &chunk[..uart_take] {
                    if b == b'\n' {
                        uart.push(b'\r');
                    }
                    uart.push(b);
                }
                copied += uart_take;
                uart_written += uart_take;
                if uart_take < take {
                    return copied as i64;
                }
            }
            copied as i64
        }

        /// The same write through `write` and a model of the console op.
        fn now(
            data: &[u8],
            explicit: bool,
            push: &mut dyn FnMut(&[u8]) -> bool,
            uart: &mut Vec<u8>,
        ) -> i64 {
            let mut route = |at: usize, take: usize| {
                let take = abi::proc_self::console_route_take_v1(take, explicit);
                if push(&data[at..at + take]) {
                    take as i64
                } else if explicit {
                    EAGAIN
                } else {
                    ENXIO_
                }
            };
            let mut out = Vec::new();
            let ret = write(data.len(), &mut route, |at, take| {
                let mut buf = [0u8; CONSOLE_DEVICE_MAX_V1];
                let n = crlf(&data[at..at + take], &mut buf);
                out.extend_from_slice(&buf[..n]);
                take as i64
            });
            uart.extend_from_slice(&out);
            ret
        }

        fn sample(len: usize) -> Vec<u8> {
            (0..len)
                .map(|i| {
                    if i % 7 == 3 {
                        b'\n'
                    } else {
                        b'a' + (i % 26) as u8
                    }
                })
                .collect()
        }

        #[test]
        fn console_writes_keep_the_kernels_records_bytes_and_counts() {
            for len in [
                0, 1, 7, 2047, 2048, 2049, 4095, 4096, 4097, 6000, 8192, 9000, 20000,
            ] {
                let data = sample(len);
                // An output that takes every record up to 2048 bytes, one
                // that is full after `room` records, and none at all.
                for explicit in [false, true] {
                    for room in [usize::MAX, 0, 1, 3] {
                        let run = |f: fn(
                            &[u8],
                            bool,
                            &mut dyn FnMut(&[u8]) -> bool,
                            &mut Vec<u8>,
                        ) -> i64| {
                            let (mut records, mut uart, mut left) = (Vec::new(), Vec::new(), room);
                            let ret = f(
                                &data,
                                explicit,
                                &mut |r: &[u8]| {
                                    if r.len() > 2048 || left == 0 {
                                        return false;
                                    }
                                    left -= 1;
                                    records.push(r.to_vec());
                                    true
                                },
                                &mut uart,
                            );
                            (ret, records, uart)
                        };
                        assert_eq!(
                            run(previous),
                            run(now),
                            "len {len} explicit {explicit} room {room}"
                        );
                    }
                }
            }
        }

        #[test]
        fn a_route_error_before_any_byte_is_the_writes_error() {
            assert_eq!(write(10, |_, _| EFAULT, |_, _| 0), EFAULT);
            assert_eq!(
                write(5000, |_, t| if t == 4096 { 4096 } else { EFAULT }, |_, _| 0),
                4096
            );
            assert_eq!(write(10, |_, _| ENXIO_, |_, _| -13), -13);
            assert_eq!(write(0, |_, _| EFAULT, |_, _| EFAULT), 0);
        }

        #[test]
        fn line_ends_get_a_carriage_return() {
            let mut out = [0u8; 16];
            let n = crlf(b"a\nb\n\n", &mut out);
            assert_eq!(&out[..n], b"a\r\nb\r\n\r\n");
            assert_eq!(stat()[16..20], 0o020666u32.to_le_bytes());
        }

        #[test]
        fn the_group_request_keeps_or_leads_the_callers_own_group() {
            let own = GroupRecordV1 {
                id: 40,
                pgrp: 7,
                sid: 7,
            };
            assert_eq!(set_group(0, own), Err(-EINVAL));
            assert_eq!(set_group(-3, own), Err(-EINVAL));
            assert_eq!(set_group(40, own), Ok(true));
            assert_eq!(set_group(7, own), Ok(false));
            assert_eq!(set_group(8, own), Err(-EPERM));
        }
    }
}
