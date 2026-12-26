use core::fmt::{self, Write};
use libos_common::log_sanitize;

pub struct Ser;
impl Write for Ser {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let _ = kagiroi_rt::io::route_set(0);
        let mut scratch = [0u8; 256];
        log_sanitize::for_each_sanitized_ascii_chunk(s.as_bytes(), &mut scratch, |chunk| {
            let _ = kagiroi_rt::io::write(1, chunk);
        });
        let _ = kagiroi_rt::io::route_set(0);
        Ok(())
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn write_bytes_filtered(bytes: &[u8]) {
    let _ = kagiroi_rt::io::route_set(0);
    let mut out = [0u8; 256];
    let mut idx = 0usize;

    let flush = |buf: &mut [u8], len: &mut usize| {
        if *len == 0 {
            return;
        }
        let _ = kagiroi_rt::io::write(1, &buf[..*len]);
        *len = 0;
    };

    enum S {
        Normal,
        AfterEsc,
        Csi,
    }
    let mut st = S::Normal;

    for &b in bytes {
        match st {
            S::Normal => {
                if b == 0x1B {
                    st = S::AfterEsc;
                    continue;
                }
                match b {
                    0x20..=0x7E | b'\n' | b'\r' | b'\t' => {
                        out[idx] = b;
                        idx += 1;
                        if idx == out.len() {
                            flush(&mut out, &mut idx);
                        }
                    }
                    0x08 => {
                        for &c in b"<BS>" {
                            out[idx] = c;
                            idx += 1;
                            if idx == out.len() {
                                flush(&mut out, &mut idx);
                            }
                        }
                    }
                    _ => {}
                }
            }
            S::AfterEsc => {
                if b == b'[' {
                    st = S::Csi;
                } else {
                    st = S::Normal;
                }
            }
            S::Csi => {
                if (0x40..=0x7E).contains(&b) {
                    st = S::Normal;
                }
            }
        }
    }
    flush(&mut out, &mut idx);
    let _ = kagiroi_rt::io::route_set(0);
}

macro_rules! serial_print {
    ($($arg:tt)*) => {
        let _ = core::fmt::write(&mut $crate::serial::Ser, format_args!($($arg)*));
    }
}
pub(crate) use serial_print;

macro_rules! serial_println {
    ($($arg:tt)*) => {
        $crate::serial::serial_print!($($arg)*);
        $crate::serial::serial_print!("\n");
    }
}
pub(crate) use serial_println;
